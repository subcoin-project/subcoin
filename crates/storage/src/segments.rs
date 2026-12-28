//! Crash-safe append-only flat-file segment store (`blk*.dat`, `rev*.dat`).
//!
//! Frame format: `[magic(4) || len(4 LE) || payload(len) || sha256(32)]`.
//! Write order: append frame -> `file.sync_all()` (+ `dir.sync_all()` for new files)
//! -> commit SQLite metadata referencing `(id, off, len, sha256)`.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, StoreError, require, sc};

pub(crate) const SEGMENT_TARGET_BYTES: u64 = 128 * 1024 * 1024;
const FRAME_HEADER_BYTES: u64 = 8;
const FRAME_TRAILER_BYTES: u64 = 32;
pub(crate) const FRAME_OVERHEAD_BYTES: u64 = FRAME_HEADER_BYTES + FRAME_TRAILER_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i64)]
pub(crate) enum SegmentKind {
    Body = 0,
    Undo = 1,
}

impl SegmentKind {
    pub(crate) const fn magic(self) -> [u8; 4] {
        match self {
            Self::Body => *b"SBLK",
            Self::Undo => *b"SREV",
        }
    }

    pub(crate) const fn prefix(self) -> &'static str {
        match self {
            Self::Body => "blk",
            Self::Undo => "rev",
        }
    }

    pub(crate) const fn from_i64(v: i64) -> Option<Self> {
        match v {
            0 => Some(Self::Body),
            1 => Some(Self::Undo),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SegmentRef {
    pub id: u64,
    pub off: u64,
    pub len: u32,
    pub sha: [u8; 32],
}

#[derive(Clone, Debug)]
pub(crate) struct PendingSegUpdate {
    pub kind: SegmentKind,
    pub seg_ref: SegmentRef,
    pub new_committed_end: u64,
    pub created: bool,
    pub sealed: bool,
    pub prev_sealed_id: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct BatchSegDelta {
    pub id: u64,
    pub added_refs: u64,
    pub new_committed_end: u64,
    pub created: bool,
    pub sealed: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingBatchSegUpdate {
    pub kind: SegmentKind,
    pub refs: Vec<SegmentRef>,
    pub deltas: Vec<BatchSegDelta>,
    pub prev_sealed: Vec<u64>,
    pub new_next_id: Option<u64>,
}

type Sha256Fn = fn(&[u8]) -> [u8; 32];

pub(crate) struct SegmentStore {
    dir: PathBuf,
    hasher: OnceLock<Sha256Fn>,
    #[cfg(test)]
    cleanup_on_drop: bool,
}

#[cfg(test)]
impl Drop for SegmentStore {
    fn drop(&mut self) {
        if self.cleanup_on_drop {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

impl SegmentStore {
    pub(crate) fn open(root: &Path, fresh: bool) -> Result<Self> {
        let dir = root.join("segments");
        if fresh {
            create_private_dir(&dir)?;
            sync_dir(root)?;
        } else {
            if !dir.exists() {
                return Err(sc::Fault::Corrupt.into());
            }
            verify_private_dir(&dir)?;
        }
        Ok(Self {
            dir,
            hasher: OnceLock::new(),
            #[cfg(test)]
            cleanup_on_drop: false,
        })
    }

    /// Configures an accelerated SHA-256 implementation (e.g. hardware `sha2-asm`)
    /// for segment frame digests; falls back to the pure-Rust FIPS 180-4 digest.
    pub(crate) fn set_hasher(&self, f: Sha256Fn) {
        let _ = self.hasher.set(f);
    }

    fn hash_fn(&self) -> Sha256Fn {
        self.hasher.get().copied().unwrap_or(sha256)
    }

    fn hash_bytes(&self, data: &[u8]) -> [u8; 32] {
        (self.hash_fn())(data)
    }

    #[cfg(test)]
    pub(crate) fn temp() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "subcoin-seg-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            id,
        ));
        create_private_dir(&dir).expect("create temp segment dir");
        Self {
            dir,
            hasher: OnceLock::new(),
            cleanup_on_drop: true,
        }
    }

    pub(crate) fn segment_path(&self, kind: SegmentKind, id: u64) -> PathBuf {
        self.dir.join(format!("{}{:06}.dat", kind.prefix(), id))
    }

    /// Appends one framed record to disk and fsyncs it before SQLite commits.
    /// Never mutates SQLite itself; call `apply_pending_update` inside the SQLite tx.
    pub(crate) fn stage_append(
        &self,
        db: &Connection,
        kind: SegmentKind,
        payload: &[u8],
    ) -> Result<PendingSegUpdate> {
        let len_u32 = u32::try_from(payload.len()).map_err(|_| sc::Fault::Overflow)?;
        let frame_len = u64::from(len_u32)
            .checked_add(FRAME_OVERHEAD_BYTES)
            .ok_or(sc::Fault::Overflow)?;
        let sha = self.hash_bytes(payload);

        let open_head: Option<(u64, u64)> = db
            .prepare_cached(
                "SELECT id, committed_end FROM segments WHERE kind = ?1 AND sealed = 0 ORDER BY id DESC LIMIT 1",
            )?
            .query_row([kind as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)))
            .optional()?;

        let (id, off, created, prev_sealed_id) = match open_head {
            Some((cur_id, cur_end))
                if cur_end
                    .checked_add(frame_len)
                    .is_some_and(|end| end <= SEGMENT_TARGET_BYTES) =>
            {
                (cur_id, cur_end, false, None)
            }
            Some((cur_id, _)) => {
                let next_id = next_segment_id(db, kind)?;
                (next_id, 0, true, Some(cur_id))
            }
            None => {
                let next_id = next_segment_id(db, kind)?;
                (next_id, 0, true, None)
            }
        };

        let new_committed_end = off.checked_add(frame_len).ok_or(sc::Fault::Overflow)?;
        let sealed = new_committed_end >= SEGMENT_TARGET_BYTES;
        let path = self.segment_path(kind, id);

        let mut file = if created {
            open_private_file(&path, true)?
        } else {
            let f = open_private_file(&path, false)?;
            let meta_len = f.metadata()?.len();
            if meta_len < off {
                return Err(sc::Fault::Corrupt.into());
            }
            if meta_len > off {
                // Reset any uncommitted tail left by an earlier rolled-back SQLite tx.
                f.set_len(off)?;
            }
            f
        };
        file.seek(SeekFrom::Start(off))?;
        file.write_all(&kind.magic())?;
        file.write_all(&len_u32.to_le_bytes())?;
        file.write_all(payload)?;
        file.write_all(&sha)?;
        file.sync_all()?;
        if created {
            sync_dir(&self.dir)?;
        }

        Ok(PendingSegUpdate {
            kind,
            seg_ref: SegmentRef {
                id,
                off,
                len: len_u32,
                sha,
            },
            new_committed_end,
            created,
            sealed,
            prev_sealed_id,
        })
    }

    /// Appends a batch of framed records to segment files using provisional cursors
    /// across 128 MiB segment rollovers, calling `sync_all()` once per touched file
    /// and `sync_dir()` once if any new segment file was created. Never mutates SQLite.
    pub(crate) fn stage_append_batch(
        &self,
        db: &Connection,
        kind: SegmentKind,
        payloads: &[&[u8]],
    ) -> Result<PendingBatchSegUpdate> {
        if payloads.is_empty() {
            return Ok(PendingBatchSegUpdate {
                kind,
                refs: Vec::new(),
                deltas: Vec::new(),
                prev_sealed: Vec::new(),
                new_next_id: None,
            });
        }

        let open_head: Option<(u64, u64)> = db
            .prepare_cached(
                "SELECT id, committed_end FROM segments WHERE kind = ?1 AND sealed = 0 ORDER BY id DESC LIMIT 1",
            )?
            .query_row([kind as i64], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
            })
            .optional()?;

        let mut next_id = next_segment_id(db, kind)?;
        let mut cur_existing = open_head;
        let mut active_file: Option<(u64, BufWriter<File>)> = None;
        let mut refs = Vec::with_capacity(payloads.len());
        let mut deltas: Vec<BatchSegDelta> = Vec::new();
        let mut prev_sealed: Vec<u64> = Vec::new();
        let mut any_created = false;
        let mut new_next_id: Option<u64> = None;

        let hash_fn = self.hash_fn();
        let total_bytes: usize = payloads.iter().map(|p| p.len()).sum();
        let shas: Vec<[u8; 32]> = if payloads.len() >= 2 && total_bytes >= 64 * 1024 {
            let workers = std::thread::available_parallelism()
                .map_or(4, |n| n.get().clamp(1, 16))
                .min(payloads.len());
            let next = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<[u8; 32]>> = (0..payloads.len())
                .map(|_| std::sync::Mutex::new([0u8; 32]))
                .collect();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let next = &next;
                    let slots = &slots;
                    s.spawn(move || {
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= payloads.len() {
                                break;
                            }
                            *slots[i].lock().unwrap_or_else(|p| p.into_inner()) =
                                hash_fn(payloads[i]);
                        }
                    });
                }
            });
            slots
                .into_iter()
                .map(|m| m.into_inner().unwrap_or_else(|p| p.into_inner()))
                .collect()
        } else {
            payloads.iter().map(|p| hash_fn(p)).collect()
        };

        for (payload, sha) in payloads.iter().zip(shas) {
            let len_u32 = u32::try_from(payload.len()).map_err(|_| sc::Fault::Overflow)?;
            let frame_len = u64::from(len_u32)
                .checked_add(FRAME_OVERHEAD_BYTES)
                .ok_or(sc::Fault::Overflow)?;

            let can_fit_current = deltas.last().is_some_and(|d| {
                !d.sealed
                    && d.new_committed_end
                        .checked_add(frame_len)
                        .is_some_and(|end| end <= SEGMENT_TARGET_BYTES)
            });

            if !can_fit_current {
                // Flush and fsync the previously open segment before rolling over.
                if let Some((_, mut writer)) = active_file.take() {
                    writer.flush()?;
                    writer
                        .into_inner()
                        .map_err(|e| e.into_error())?
                        .sync_all()?;
                }
                if let Some(prev) = deltas.last_mut() {
                    prev.sealed = true;
                }

                let (id, off, created) = if deltas.is_empty() {
                    match cur_existing.take() {
                        Some((cur_id, cur_end))
                            if cur_end
                                .checked_add(frame_len)
                                .is_some_and(|end| end <= SEGMENT_TARGET_BYTES) =>
                        {
                            (cur_id, cur_end, false)
                        }
                        Some((cur_id, _)) => {
                            prev_sealed.push(cur_id);
                            let allocated = next_id;
                            next_id = allocated.checked_add(1).ok_or(sc::Fault::Overflow)?;
                            new_next_id = Some(next_id);
                            (allocated, 0, true)
                        }
                        None => {
                            let allocated = next_id;
                            next_id = allocated.checked_add(1).ok_or(sc::Fault::Overflow)?;
                            new_next_id = Some(next_id);
                            (allocated, 0, true)
                        }
                    }
                } else {
                    let allocated = next_id;
                    next_id = allocated.checked_add(1).ok_or(sc::Fault::Overflow)?;
                    new_next_id = Some(next_id);
                    (allocated, 0, true)
                };

                let path = self.segment_path(kind, id);
                let mut file = if created {
                    any_created = true;
                    open_private_file(&path, true)?
                } else {
                    let f = open_private_file(&path, false)?;
                    let meta_len = f.metadata()?.len();
                    if meta_len < off {
                        return Err(sc::Fault::Corrupt.into());
                    }
                    if meta_len > off {
                        f.set_len(off)?;
                    }
                    f
                };
                file.seek(SeekFrom::Start(off))?;
                active_file = Some((id, BufWriter::with_capacity(256 * 1024, file)));
                deltas.push(BatchSegDelta {
                    id,
                    added_refs: 0,
                    new_committed_end: off,
                    created,
                    sealed: false,
                });
            }

            let delta = deltas.last_mut().expect("active delta initialized above");
            let off = delta.new_committed_end;
            let new_end = off.checked_add(frame_len).ok_or(sc::Fault::Overflow)?;
            let (_, writer) = active_file
                .as_mut()
                .expect("active writer initialized above");
            writer.write_all(&kind.magic())?;
            writer.write_all(&len_u32.to_le_bytes())?;
            writer.write_all(payload)?;
            writer.write_all(&sha)?;
            delta.added_refs = delta.added_refs.checked_add(1).ok_or(sc::Fault::Overflow)?;
            delta.new_committed_end = new_end;
            if new_end >= SEGMENT_TARGET_BYTES {
                delta.sealed = true;
            }
            refs.push(SegmentRef {
                id: delta.id,
                off,
                len: len_u32,
                sha,
            });
        }

        if let Some((_, mut writer)) = active_file.take() {
            writer.flush()?;
            writer
                .into_inner()
                .map_err(|e| e.into_error())?
                .sync_all()?;
        }
        if any_created {
            sync_dir(&self.dir)?;
        }

        Ok(PendingBatchSegUpdate {
            kind,
            refs,
            deltas,
            prev_sealed,
            new_next_id,
        })
    }

    /// Reads and cryptographically verifies one segment record against `seg_ref`.
    pub(crate) fn read(&self, kind: SegmentKind, seg_ref: SegmentRef) -> Result<Vec<u8>> {
        require(seg_ref.id >= 1 && seg_ref.len > 0)?;
        let path = self.segment_path(kind, seg_ref.id);
        let mut file = File::open(&path).map_err(|_| StoreError::Fault(sc::Fault::Corrupt))?;
        let file_len = file.metadata()?.len();
        let frame_len = u64::from(seg_ref.len)
            .checked_add(FRAME_OVERHEAD_BYTES)
            .ok_or(sc::Fault::Overflow)?;
        let end = seg_ref
            .off
            .checked_add(frame_len)
            .ok_or(sc::Fault::Overflow)?;
        require(end <= file_len)?;

        file.seek(SeekFrom::Start(seg_ref.off))?;
        let mut hdr = [0u8; 8];
        file.read_exact(&mut hdr)?;
        require(hdr[..4] == kind.magic())?;
        let stored_len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        require(stored_len == seg_ref.len)?;

        let mut payload = vec![0u8; seg_ref.len as usize];
        file.read_exact(&mut payload)?;
        let mut trailer = [0u8; 32];
        file.read_exact(&mut trailer)?;
        require(trailer == seg_ref.sha && self.hash_bytes(&payload) == seg_ref.sha)?;
        Ok(payload)
    }

    /// Repeatable startup reconciliation:
    /// - Fails closed (`Fault::Corrupt`) if any committed segment file is missing or shorter than `committed_end`.
    /// - Truncates uncommitted trailing bytes past `committed_end` + `sync_all()`.
    /// - Unlinks any `.dat` segment file absent from `segments` + `dir.sync_all()`.
    pub(crate) fn reconcile(&self, db: &Connection) -> Result<()> {
        let mut expected: BTreeMap<(SegmentKind, u64), u64> = BTreeMap::new();
        {
            let mut stmt =
                db.prepare("SELECT kind, id, committed_end FROM segments ORDER BY kind, id")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let kind = SegmentKind::from_i64(row.get(0)?).ok_or(sc::Fault::Corrupt)?;
                let id_raw: i64 = row.get(1)?;
                let end_raw: i64 = row.get(2)?;
                require(id_raw >= 1 && end_raw >= 0)?;
                expected.insert((kind, id_raw as u64), end_raw as u64);
            }
        }

        for (&(kind, id), &committed_end) in &expected {
            let path = self.segment_path(kind, id);
            let meta =
                fs::symlink_metadata(&path).map_err(|_| StoreError::Fault(sc::Fault::Corrupt))?;
            require(meta.is_file())?;
            let file_len = meta.len();
            if file_len < committed_end {
                return Err(sc::Fault::Corrupt.into());
            }
            if file_len > committed_end {
                let file = open_private_file(&path, false)?;
                file.set_len(committed_end)?;
                file.sync_all()?;
            }
        }

        let mut unlinked = false;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if let Some((kind, id)) = parse_segment_filename(name_str)
                && !expected.contains_key(&(kind, id))
            {
                fs::remove_file(entry.path())?;
                unlinked = true;
            }
        }
        if unlinked {
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Best-effort post-commit unlink of unreferenced segment files.
    /// Never fails a committed SQLite transaction; `reconcile` sweeps leftovers idempotently.
    pub(crate) fn unlink_dead(&self, dead: &[(SegmentKind, u64)]) {
        if dead.is_empty() {
            return;
        }
        let mut any = false;
        for &(kind, id) in dead {
            let path = self.segment_path(kind, id);
            match fs::remove_file(&path) {
                Ok(()) => any = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    eprintln!(
                        "subcoin-storage: warning: failed to unlink {}: {e}",
                        path.display()
                    );
                }
            }
        }
        if any && let Err(e) = sync_dir(&self.dir) {
            eprintln!("subcoin-storage: warning: failed to sync segment dir: {e}");
        }
    }
}

pub(crate) fn apply_pending_update(db: &Connection, upd: &PendingSegUpdate) -> Result<()> {
    require(!db.is_autocommit())?;
    let kind_i = upd.kind as i64;
    let id_i = i64::try_from(upd.seg_ref.id).map_err(|_| sc::Fault::Overflow)?;
    let end_i = i64::try_from(upd.new_committed_end).map_err(|_| sc::Fault::Overflow)?;
    if let Some(prev_id) = upd.prev_sealed_id {
        let prev_i = i64::try_from(prev_id).map_err(|_| sc::Fault::Overflow)?;
        db.prepare_cached("UPDATE segments SET sealed = 1 WHERE kind = ?1 AND id = ?2")?
            .execute(params![kind_i, prev_i])?;
    }
    if upd.created {
        require(
            db.prepare_cached(
                "INSERT INTO segments (kind, id, live_refs, committed_end, sealed) VALUES (?1, ?2, 1, ?3, ?4)",
            )?
            .execute(params![kind_i, id_i, end_i, i64::from(upd.sealed)])?
                == 1,
        )?;
        let next_id = upd.seg_ref.id.checked_add(1).ok_or(sc::Fault::Overflow)?;
        let next_i = i64::try_from(next_id).map_err(|_| sc::Fault::Overflow)?;
        let sql = match upd.kind {
            SegmentKind::Body => "UPDATE meta SET next_body_seg = ?1 WHERE id = 1",
            SegmentKind::Undo => "UPDATE meta SET next_undo_seg = ?1 WHERE id = 1",
        };
        require(db.prepare_cached(sql)?.execute([next_i])? == 1)?;
    } else {
        require(
            db.prepare_cached(
                "UPDATE segments SET live_refs = live_refs + 1, committed_end = ?3, sealed = ?4 WHERE kind = ?1 AND id = ?2",
            )?
            .execute(params![kind_i, id_i, end_i, i64::from(upd.sealed)])?
                == 1,
        )?;
    }
    Ok(())
}

pub(crate) fn apply_pending_batch_update(
    db: &Connection,
    upd: &PendingBatchSegUpdate,
) -> Result<()> {
    require(!db.is_autocommit())?;
    let kind_i = upd.kind as i64;
    for &prev_id in &upd.prev_sealed {
        let prev_i = i64::try_from(prev_id).map_err(|_| sc::Fault::Overflow)?;
        db.prepare_cached("UPDATE segments SET sealed = 1 WHERE kind = ?1 AND id = ?2")?
            .execute(params![kind_i, prev_i])?;
    }
    for delta in &upd.deltas {
        let id_i = i64::try_from(delta.id).map_err(|_| sc::Fault::Overflow)?;
        let refs_i = i64::try_from(delta.added_refs).map_err(|_| sc::Fault::Overflow)?;
        let end_i = i64::try_from(delta.new_committed_end).map_err(|_| sc::Fault::Overflow)?;
        if delta.created {
            require(
                db.prepare_cached(
                    "INSERT INTO segments (kind, id, live_refs, committed_end, sealed) VALUES (?1, ?2, ?3, ?4, ?5)",
                )?
                .execute(params![kind_i, id_i, refs_i, end_i, i64::from(delta.sealed)])?
                    == 1,
            )?;
        } else {
            require(
                db.prepare_cached(
                    "UPDATE segments SET live_refs = live_refs + ?3, committed_end = ?4, sealed = ?5 WHERE kind = ?1 AND id = ?2",
                )?
                .execute(params![kind_i, id_i, refs_i, end_i, i64::from(delta.sealed)])?
                    == 1,
            )?;
        }
    }
    if let Some(next_id) = upd.new_next_id {
        let next_i = i64::try_from(next_id).map_err(|_| sc::Fault::Overflow)?;
        let sql = match upd.kind {
            SegmentKind::Body => "UPDATE meta SET next_body_seg = ?1 WHERE id = 1",
            SegmentKind::Undo => "UPDATE meta SET next_undo_seg = ?1 WHERE id = 1",
        };
        require(db.prepare_cached(sql)?.execute([next_i])? == 1)?;
    }
    Ok(())
}

/// Decrements segment `live_refs` inside an active SQLite transaction and removes zero-ref
/// rows from `segments`, returning `(kind, id)` pairs to unlink *after* commit succeeds.
pub(crate) fn release_refs(
    db: &Connection,
    refs: &[(SegmentKind, u64)],
) -> Result<Vec<(SegmentKind, u64)>> {
    require(!db.is_autocommit())?;
    let mut counts: BTreeMap<(SegmentKind, u64), i64> = BTreeMap::new();
    for &(kind, id) in refs {
        if id >= 1 {
            *counts.entry((kind, id)).or_insert(0) += 1;
        }
    }
    let mut dead = Vec::new();
    for ((kind, id), dec) in counts {
        let kind_i = kind as i64;
        let id_i = i64::try_from(id).map_err(|_| sc::Fault::Overflow)?;
        let live: i64 = db
            .prepare_cached("SELECT live_refs FROM segments WHERE kind = ?1 AND id = ?2")?
            .query_row(params![kind_i, id_i], |r| r.get(0))?;
        require(live >= dec)?;
        let rem = live - dec;
        if rem == 0 {
            require(
                db.prepare_cached("DELETE FROM segments WHERE kind = ?1 AND id = ?2")?
                    .execute(params![kind_i, id_i])?
                    == 1,
            )?;
            dead.push((kind, id));
        } else {
            require(
                db.prepare_cached(
                    "UPDATE segments SET live_refs = ?3 WHERE kind = ?1 AND id = ?2",
                )?
                .execute(params![kind_i, id_i, rem])?
                    == 1,
            )?;
        }
    }
    Ok(dead)
}

fn next_segment_id(db: &Connection, kind: SegmentKind) -> Result<u64> {
    let sql = match kind {
        SegmentKind::Body => "SELECT next_body_seg FROM meta WHERE id = 1",
        SegmentKind::Undo => "SELECT next_undo_seg FROM meta WHERE id = 1",
    };
    let next: i64 = db.prepare_cached(sql)?.query_row([], |r| r.get(0))?;
    require(next >= 1)?;
    Ok(next as u64)
}

fn parse_segment_filename(name: &str) -> Option<(SegmentKind, u64)> {
    let stem = name.strip_suffix(".dat")?;
    let (kind, rest) = if let Some(r) = stem.strip_prefix("blk") {
        (SegmentKind::Body, r)
    } else {
        (SegmentKind::Undo, stem.strip_prefix("rev")?)
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = rest.parse::<u64>().ok()?;
    (id >= 1).then_some((kind, id))
}

pub(crate) fn create_private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)?;
    }
    Ok(())
}

pub(crate) fn open_private_file(path: &Path, create_new: bool) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    if create_new {
        opts.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    Ok(opts.open(path)?)
}

pub(crate) fn tighten_file_mode(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.is_file()
            && (meta.mode() & 0o077) != 0
        {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Verifies `dir` is a real directory (not a symlink) owned by the current effective UID
/// with private permissions `(mode & 0o077) == 0`.
pub(crate) fn verify_private_dir(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    require(meta.is_dir())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.mode() & 0o077) != 0 {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "datadir {} must have private 0700 permissions",
                    dir.display()
                ),
            )));
        }
        let my_uid = current_euid()?;
        if meta.uid() != my_uid {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("datadir {} is not owned by current user", dir.display()),
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn current_euid() -> Result<u32> {
    use std::os::unix::fs::MetadataExt;
    use std::sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    };
    static EUID: OnceLock<u32> = OnceLock::new();
    static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(&uid) = EUID.get() {
        return Ok(uid);
    }
    let tmp = std::env::temp_dir().join(format!(
        ".subcoin-uid-probe-{}-{}-{}",
        std::process::id(),
        PROBE_SEQ.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let f = open_private_file(&tmp, true)?;
    let uid = f.metadata()?.uid();
    drop(f);
    let _ = fs::remove_file(&tmp);
    let _ = EUID.set(uid);
    Ok(uid)
}

pub(crate) fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

/// Reads a native block's raw body bytes from its flat-file segment, verifying SHA-256.
pub(crate) fn read_block_body(
    db: &Connection,
    segs: &SegmentStore,
    hash: &crate::btc::Hash,
) -> Result<Vec<u8>> {
    let (seg, off, len, sha, pruned): (i64, i64, i64, Vec<u8>, bool) = db
        .prepare_cached(
            "SELECT body_seg, body_off, body_len, body_sha, pruned FROM blocks WHERE hash = ?1",
        )?
        .query_row([hash.as_slice()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    if pruned {
        return Err(sc::Fault::Unavailable.into());
    }
    require(seg >= 1 && off >= 0 && len > 0)?;
    let sha: [u8; 32] = sha.try_into().map_err(|_| sc::Fault::Corrupt)?;
    segs.read(
        SegmentKind::Body,
        SegmentRef {
            id: seg as u64,
            off: off as u64,
            len: u32::try_from(len).map_err(|_| sc::Fault::Corrupt)?,
            sha,
        },
    )
}

/// Reads a native block's encoded undo bytes from its flat-file segment, verifying SHA-256.
pub(crate) fn read_block_undo(
    db: &Connection,
    segs: &SegmentStore,
    hash: &crate::btc::Hash,
) -> Result<Vec<u8>> {
    let (seg, off, len, sha, pruned): (i64, i64, i64, Vec<u8>, bool) = db
        .prepare_cached(
            "SELECT undo_seg, undo_off, undo_len, undo_sha, pruned FROM blocks WHERE hash = ?1",
        )?
        .query_row([hash.as_slice()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    if pruned {
        return Err(sc::Fault::Unavailable.into());
    }
    require(seg >= 1 && off >= 0 && len > 0)?;
    let sha: [u8; 32] = sha.try_into().map_err(|_| sc::Fault::Corrupt)?;
    segs.read(
        SegmentKind::Undo,
        SegmentRef {
            id: seg as u64,
            off: off as u64,
            len: u32::try_from(len).map_err(|_| sc::Fault::Corrupt)?,
            sha,
        },
    )
}

pub(crate) struct NativeBlockInsert<'a> {
    pub hash: &'a crate::btc::Hash,
    pub admission: i64,
    pub height: u32,
    pub parent: &'a crate::btc::Hash,
    pub tip_blob: &'a [u8],
    pub header: &'a [u8; 80],
    pub lineage_ctx: &'a [u8; sc::lineage::CONTEXT_BYTES],
    pub body: &'a [u8],
    pub undo: &'a [u8],
    pub overwrite: bool,
}

/// Appends native block body & undo to segment files (fsynced), then inserts the SQLite
/// `blocks` row and updates `segments` refcounts inside the active SQLite transaction.
pub(crate) fn insert_native_block(
    db: &Connection,
    segs: &SegmentStore,
    blk: &NativeBlockInsert<'_>,
) -> Result<()> {
    require(!db.is_autocommit())?;
    let body_upd = segs.stage_append(db, SegmentKind::Body, blk.body)?;
    let undo_upd = segs.stage_append(db, SegmentKind::Undo, blk.undo)?;
    apply_pending_update(db, &body_upd)?;
    apply_pending_update(db, &undo_upd)?;
    require(
        db.prepare_cached(
            "INSERT INTO blocks (\
                 hash, admission, height, parent, tip, header, lineage_ctx, \
                 body, undo, \
                 body_seg, body_off, body_len, body_sha, \
                 undo_seg, undo_off, undo_len, undo_sha, \
                 rebuilt, overwrite, pruned\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, X'', X'', ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 0, ?16, 0)",
        )?
        .execute(params![
            blk.hash.as_slice(),
            blk.admission,
            i64::from(blk.height),
            blk.parent.as_slice(),
            blk.tip_blob,
            blk.header.as_slice(),
            blk.lineage_ctx.as_slice(),
            i64::try_from(body_upd.seg_ref.id).map_err(|_| sc::Fault::Overflow)?,
            i64::try_from(body_upd.seg_ref.off).map_err(|_| sc::Fault::Overflow)?,
            i64::from(body_upd.seg_ref.len),
            body_upd.seg_ref.sha.as_slice(),
            i64::try_from(undo_upd.seg_ref.id).map_err(|_| sc::Fault::Overflow)?,
            i64::try_from(undo_upd.seg_ref.off).map_err(|_| sc::Fault::Overflow)?,
            i64::from(undo_upd.seg_ref.len),
            undo_upd.seg_ref.sha.as_slice(),
            i64::from(blk.overwrite),
        ])? == 1,
    )?;
    Ok(())
}

/// Appends a batch of native block bodies and undos to segments (one `sync_all()` per
/// touched file), then inserts all `blocks` rows and applies aggregated segment updates.
pub(crate) fn insert_native_block_batch(
    db: &Connection,
    segs: &SegmentStore,
    blocks: &[NativeBlockInsert<'_>],
) -> Result<()> {
    require(!db.is_autocommit())?;
    if blocks.is_empty() {
        return Ok(());
    }
    let bodies: Vec<&[u8]> = blocks.iter().map(|b| b.body).collect();
    let undos: Vec<&[u8]> = blocks.iter().map(|b| b.undo).collect();
    let body_upd = segs.stage_append_batch(db, SegmentKind::Body, &bodies)?;
    let undo_upd = segs.stage_append_batch(db, SegmentKind::Undo, &undos)?;
    apply_pending_batch_update(db, &body_upd)?;
    apply_pending_batch_update(db, &undo_upd)?;
    let mut stmt = db.prepare_cached(
        "INSERT INTO blocks (\
             hash, admission, height, parent, tip, header, lineage_ctx, \
             body, undo, \
             body_seg, body_off, body_len, body_sha, \
             undo_seg, undo_off, undo_len, undo_sha, \
             rebuilt, overwrite, pruned\
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, X'', X'', ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 0, ?16, 0)",
    )?;
    for ((blk, bref), uref) in blocks.iter().zip(&body_upd.refs).zip(&undo_upd.refs) {
        require(
            stmt.execute(params![
                blk.hash.as_slice(),
                blk.admission,
                i64::from(blk.height),
                blk.parent.as_slice(),
                blk.tip_blob,
                blk.header.as_slice(),
                blk.lineage_ctx.as_slice(),
                i64::try_from(bref.id).map_err(|_| sc::Fault::Overflow)?,
                i64::try_from(bref.off).map_err(|_| sc::Fault::Overflow)?,
                i64::from(bref.len),
                bref.sha.as_slice(),
                i64::try_from(uref.id).map_err(|_| sc::Fault::Overflow)?,
                i64::try_from(uref.off).map_err(|_| sc::Fault::Overflow)?,
                i64::from(uref.len),
                uref.sha.as_slice(),
                i64::from(blk.overwrite),
            ])? == 1,
        )?;
    }
    Ok(())
}

/// Restores a previously pruned native block row's body & undo into segment files inside `db` tx.
pub(crate) fn restore_native_block(
    db: &Connection,
    segs: &SegmentStore,
    hash: &crate::btc::Hash,
    body: &[u8],
    undo: &[u8],
) -> Result<()> {
    require(!db.is_autocommit())?;
    let body_upd = segs.stage_append(db, SegmentKind::Body, body)?;
    let undo_upd = segs.stage_append(db, SegmentKind::Undo, undo)?;
    apply_pending_update(db, &body_upd)?;
    apply_pending_update(db, &undo_upd)?;
    require(
        db.prepare_cached(
            "UPDATE blocks SET \
                 body_seg = ?1, body_off = ?2, body_len = ?3, body_sha = ?4, \
                 undo_seg = ?5, undo_off = ?6, undo_len = ?7, undo_sha = ?8, \
                 pruned = 0 \
             WHERE hash = ?9 AND pruned = 1",
        )?
        .execute(params![
            i64::try_from(body_upd.seg_ref.id).map_err(|_| sc::Fault::Overflow)?,
            i64::try_from(body_upd.seg_ref.off).map_err(|_| sc::Fault::Overflow)?,
            i64::from(body_upd.seg_ref.len),
            body_upd.seg_ref.sha.as_slice(),
            i64::try_from(undo_upd.seg_ref.id).map_err(|_| sc::Fault::Overflow)?,
            i64::try_from(undo_upd.seg_ref.off).map_err(|_| sc::Fault::Overflow)?,
            i64::from(undo_upd.seg_ref.len),
            undo_upd.seg_ref.sha.as_slice(),
            hash.as_slice(),
        ])? == 1,
    )?;
    Ok(())
}

/// Pure-Rust FIPS 180-4 SHA-256 (zero external dependencies, `#![forbid(unsafe_code)]`).
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let compress = |state: &mut [u32; 8], block: &[u8; 64]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        let delta = [a, b, c, d, e, f, g, hh];
        for i in 0..8 {
            state[i] = state[i].wrapping_add(delta[i]);
        }
    };

    let (chunks, rem) = data.as_chunks::<64>();
    for block in chunks {
        compress(&mut h, block);
    }
    let mut pad = [0u8; 128];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;
    let total_len = if rem.len() + 9 <= 64 { 64 } else { 128 };
    let bit_len = (data.len() as u64).wrapping_mul(8);
    pad[total_len - 8..total_len].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut h, pad[..64].try_into().expect("first pad block"));
    if total_len == 128 {
        compress(&mut h, pad[64..128].try_into().expect("second pad block"));
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        assert_eq!(
            sha256(b""),
            [
                0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
                0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
                0x78, 0x52, 0xb8, 0x55
            ]
        );
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );
    }

    #[test]
    fn reconcile_truncates_orphan_tail_and_rejects_short_file() {
        let segs = SegmentStore::temp();
        let mut db = Connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        let genesis = sc::Tip {
            hash: crate::btc::genesis_hash(crate::btc::flags::Network::Regtest),
            height: 0,
            work: [2, 0, 0, 0],
        };
        crate::schema::initialize(&tx, genesis, Some(crate::btc::flags::Network::Regtest), 0)
            .unwrap();
        let upd = segs
            .stage_append(&tx, SegmentKind::Body, b"hello-block")
            .unwrap();
        apply_pending_update(&tx, &upd).unwrap();
        tx.commit().unwrap();

        assert_eq!(
            segs.read(SegmentKind::Body, upd.seg_ref).unwrap(),
            b"hello-block"
        );

        // Append uncommitted orphan tail and stray segment file; reconcile cleans both.
        let path = segs.segment_path(SegmentKind::Body, upd.seg_ref.id);
        let mut f = open_private_file(&path, false).unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        f.write_all(b"uncommitted-tail").unwrap();
        f.sync_all().unwrap();
        let stray = segs.segment_path(SegmentKind::Body, 99);
        fs::write(&stray, b"stray").unwrap();

        segs.reconcile(&db).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), upd.new_committed_end);
        assert!(!stray.exists());

        // Shortening committed file must fail closed (never zero-extend).
        f.set_len(upd.new_committed_end - 1).unwrap();
        assert!(matches!(
            segs.reconcile(&db),
            Err(StoreError::Fault(sc::Fault::Corrupt))
        ));
    }

    #[test]
    fn stage_append_batch_rolls_over_and_reconcile_recovers_uncommitted_rollover() {
        let segs = SegmentStore::temp();
        let mut db = Connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        let genesis = sc::Tip {
            hash: crate::btc::genesis_hash(crate::btc::flags::Network::Regtest),
            height: 0,
            work: [2, 0, 0, 0],
        };
        crate::schema::initialize(&tx, genesis, Some(crate::btc::flags::Network::Regtest), 0)
            .unwrap();
        // Seed segment 1 near the 128 MiB target so a batch forces rollover into segment 2.
        let near_end = SEGMENT_TARGET_BYTES - 100;
        let path1 = segs.segment_path(SegmentKind::Body, 1);
        let f1 = open_private_file(&path1, true).unwrap();
        f1.set_len(near_end).unwrap();
        f1.sync_all().unwrap();
        tx.execute(
            "INSERT INTO segments (kind, id, live_refs, committed_end, sealed) VALUES (0, 1, 1, ?1, 0)",
            [near_end as i64],
        )
        .unwrap();
        tx.execute("UPDATE meta SET next_body_seg = 2 WHERE id = 1", [])
            .unwrap();
        tx.commit().unwrap();

        // Stage a 3-record batch across segment 1 -> segment 2, then ROLLBACK SQLite tx
        // to simulate a crash right after stage_append_batch fsyncs both segments.
        let p0 = b"fits-in-seg-1";
        let p1 =
            b"rolls-into-seg-2-first-record-exceeding-100-bytes-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
        let p2 = b"also-in-seg-2";
        {
            let tx = db.transaction().unwrap();
            let upd = segs
                .stage_append_batch(&tx, SegmentKind::Body, &[p0, p1, p2])
                .unwrap();
            assert_eq!(upd.refs.len(), 3);
            assert_eq!(upd.refs[0].id, 1);
            assert_eq!(upd.refs[1].id, 2);
            assert_eq!(upd.refs[2].id, 2);
            assert_eq!(upd.deltas.len(), 2);
            assert!(upd.deltas[0].sealed);
            assert!(upd.deltas[1].created);
            assert_eq!(upd.new_next_id, Some(3));
            // Drop without commit -> rollback!
        }

        // Crash recovery: reconcile truncates seg 1 back to `near_end` and unlinks seg 2.
        segs.reconcile(&db).unwrap();
        assert_eq!(fs::metadata(&path1).unwrap().len(), near_end);
        assert!(!segs.segment_path(SegmentKind::Body, 2).exists());

        // Now retry and COMMIT: all 3 records verify and read back identically.
        let upd = {
            let tx = db.transaction().unwrap();
            let upd = segs
                .stage_append_batch(&tx, SegmentKind::Body, &[p0, p1, p2])
                .unwrap();
            apply_pending_batch_update(&tx, &upd).unwrap();
            tx.commit().unwrap();
            upd
        };
        assert_eq!(segs.read(SegmentKind::Body, upd.refs[0]).unwrap(), p0);
        assert_eq!(segs.read(SegmentKind::Body, upd.refs[1]).unwrap(), p1);
        assert_eq!(segs.read(SegmentKind::Body, upd.refs[2]).unwrap(), p2);
        segs.reconcile(&db).unwrap();
    }
}
