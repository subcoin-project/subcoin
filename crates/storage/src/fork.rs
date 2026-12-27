use crate::segments::SegmentStore;
use crate::{Meta, Result, btc, codec, read, require, sc, segments, utxo};
use rusqlite::{Connection, OptionalExtension, params};
use sc::{Fault, Tip, append::Branch, lineage::Lineage, native_overlay::Delta};
use std::path::PathBuf;

const IN_MEMORY_OVERLAY_LIMIT_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) enum ForkOverlay {
    Memory(Delta),
    Disk { db: Connection, path: PathBuf },
}

impl Drop for ForkOverlay {
    fn drop(&mut self) {
        if let Self::Disk { path, .. } = self {
            let _ = std::fs::remove_file(&*path);
        }
    }
}

impl ForkOverlay {
    pub(crate) fn read(
        &self,
        key: &btc::OutPoint,
        base: &Connection,
        namespace: u64,
    ) -> Result<Option<btc::Coin>> {
        match self {
            Self::Memory(delta) => Ok(delta.read(key, &mut |k| {
                coin(base, namespace, k).map_err(|_| Fault::Corrupt)
            })?),
            Self::Disk { db, .. } => {
                let k = codec::key_bytes(key);
                let row: Option<Option<Vec<u8>>> = db
                    .prepare_cached("SELECT v FROM overlay WHERE k = ?1")?
                    .query_row([k.as_slice()], |r| r.get(0))
                    .optional()?;
                match row {
                    Some(Some(bytes)) => Ok(Some(utxo::parse_coin(&bytes)?)),
                    Some(None) => Ok(None),
                    None => coin(base, namespace, key),
                }
            }
        }
    }

    fn spill_to_disk(&mut self, active: &Connection, namespace: u64) -> Result<()> {
        if matches!(self, Self::Disk { .. }) {
            return Ok(());
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "subcoin-reorg-overlay-{}-{}.sqlite",
            std::process::id(),
            id
        ));
        let _ = segments::open_private_file(&path, true)?;
        let db = Connection::open(&path)?;
        db.execute_batch(
            "PRAGMA journal_mode = OFF;
             PRAGMA synchronous = OFF;
             PRAGMA temp_store = FILE;
             PRAGMA cache_size = -16384;
             CREATE TABLE overlay (k BLOB PRIMARY KEY NOT NULL, v BLOB) STRICT, WITHOUT ROWID;",
        )?;
        let _ = (active, namespace);
        *self = Self::Disk { db, path };
        Ok(())
    }
}

pub(crate) struct Fork {
    pub parent: Lineage,
    pub path: Branch,
    pub overlay: ForkOverlay,
}

impl crate::HistoricalReads<'_> {
    /// Check retention on the same pinned branch before authorizing any staging writes.
    pub fn check_candidate(&self, child: Tip) -> Result<()> {
        let path = &self.fork.ok_or(Fault::Unsupported)?.path;
        let active = *path.disconnect.first().ok_or(Fault::Corrupt)?;
        if sc::native_route::wins(active, child) {
            check_retained(self.history, path.fork, child)?;
        }
        Ok(())
    }
}

/// Activation eligibility requires only that all disconnect undo (`fork.height + 1 ..= active`)
/// is unpruned (`fork.height >= floor`). Desired serving retention never vetoes a heavier chain.
pub(crate) fn check_retained(db: &Connection, fork: Tip, _child: Tip) -> Result<()> {
    let floor = crate::prune::floor(db)?;
    if fork.height < floor {
        return Err(Fault::Unavailable.into());
    }
    Ok(())
}

fn lookup(db: &Connection, genesis: Tip, hash: btc::Hash, limit: u64) -> Result<Tip> {
    if hash == genesis.hash {
        return Ok(genesis);
    }
    let bytes: Vec<u8> = db
        .query_row(
            "SELECT tip FROM blocks WHERE hash=?1 AND admission<?2",
            params![hash.as_slice(), limit],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Fault::Unavailable)?;
    let tip = codec::parse_tip(&bytes)?;
    require(tip.hash == hash && tip.height > 0)?;
    Ok(tip)
}

fn parent(db: &Connection, genesis: Tip, tip: Tip, limit: u64) -> Result<Tip> {
    let hash: Vec<u8> = db.query_row(
        "SELECT parent FROM blocks WHERE hash=?1 AND admission<?2",
        params![tip.hash.as_slice(), limit],
        |r| r.get(0),
    )?;
    lookup(
        db,
        genesis,
        hash.try_into().map_err(|_| Fault::Corrupt)?,
        limit,
    )
}

fn advance(
    db: &Connection,
    crypto: &impl btc::Crypto,
    prev: &Lineage,
    tip: Tip,
    now: u64,
) -> Result<Lineage> {
    let raw: Vec<u8> = db.query_row(
        "SELECT header FROM blocks WHERE hash=?1",
        [tip.hash.as_slice()],
        |r| r.get(0),
    )?;
    let next = prev
        .advance(
            crypto,
            raw.as_slice().try_into().map_err(|_| Fault::Corrupt)?,
            now,
        )
        .map_err(|_| Fault::Corrupt)?;
    require(next.tip() == tip)?;
    Ok(next)
}

pub(crate) fn load_lineage_at(
    db: &Connection,
    network: btc::flags::Network,
    crypto: &impl btc::Crypto,
    tip: Tip,
) -> Result<Lineage> {
    if tip.height == 0 {
        let g = Lineage::genesis(crypto, network, Lineage::genesis_bytes(network))
            .map_err(|_| Fault::Corrupt)?;
        require(g.tip() == tip)?;
        return Ok(g);
    }
    let ctx_raw: Vec<u8> = db
        .prepare_cached("SELECT lineage_ctx FROM blocks WHERE hash = ?1")?
        .query_row([tip.hash.as_slice()], |r| r.get(0))
        .optional()?
        .ok_or(Fault::Corrupt)?;
    let ctx: [u8; sc::lineage::CONTEXT_BYTES] = ctx_raw.try_into().map_err(|_| Fault::Corrupt)?;
    Ok(Lineage::from_persisted(network, tip, &ctx)?)
}

pub(crate) fn coin(db: &Connection, ns: u64, k: &btc::OutPoint) -> Result<Option<btc::Coin>> {
    read::raw_coin(db, ns, k)?
        .as_deref()
        .map(utxo::parse_coin)
        .transpose()
}

/// Reconstructs branch `Lineage` and `Overlay` in O(reorg depth) using persisted `lineage_ctx`
/// at the fork point, spilling to a disk-backed SQLite overlay if changes exceed RAM threshold.
pub(crate) fn reconstruct(
    active: &Connection,
    history: &Connection,
    segs: &SegmentStore,
    m: Meta,
    crypto: &impl btc::Crypto,
    hash: btc::Hash,
    now: u64,
) -> Result<Fork> {
    let network = m.network.ok_or(Fault::Unsupported)?;
    let genesis_lin = Lineage::genesis(crypto, network, Lineage::genesis_bytes(network))
        .map_err(|_| Fault::Corrupt)?;
    let genesis = genesis_lin.tip();
    let target = lookup(history, genesis, hash, m.generation)?;
    let floor = crate::prune::floor(history)?;
    let mut hops = 0usize;
    let route = sc::native_route::route(m.tip, target, genesis.hash, |tip| {
        if tip.height <= floor {
            return Err(Fault::Unavailable);
        }
        hops += 1;
        if hops > sc::staging::MAX_STEPS {
            return Err(Fault::Unsupported);
        }
        parent(history, genesis, tip, m.generation).map_err(|_| Fault::Corrupt)
    })?;
    if route.disconnect.is_empty() {
        return Err(Fault::Unsupported.into());
    }

    // O(1) fork-point Lineage reconstruction from persisted context (no genesis scan).
    let active_fork_hash: Vec<u8> = active.query_row(
        "SELECT hash FROM active WHERE height = ?1",
        [route.fork.height],
        |r| r.get(0),
    )?;
    require(active_fork_hash.as_slice() == route.fork.hash.as_slice())?;
    let mut lineage = load_lineage_at(history, network, crypto, route.fork)?;
    require(lineage.tip() == route.fork)?;

    let mut total_undo_bytes = 0u64;
    for tip in route.disconnect.iter().chain(route.connect.iter()) {
        let (undo_len, pruned): (i64, bool) = history.query_row(
            "SELECT undo_len, pruned FROM blocks WHERE hash=?1",
            [tip.hash.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if pruned {
            return Err(Fault::Unavailable.into());
        }
        let ulen = u64::try_from(undo_len).map_err(|_| Fault::Corrupt)?;
        total_undo_bytes = total_undo_bytes.saturating_add(ulen);
    }

    let use_disk = total_undo_bytes > IN_MEMORY_OVERLAY_LIMIT_BYTES;
    let mut overlay = ForkOverlay::Memory(Delta::default());
    if use_disk {
        overlay.spill_to_disk(active, m.namespace)?;
    }

    let mut connect = Vec::with_capacity(route.connect.len());
    for (undo, tip) in route
        .disconnect
        .iter()
        .map(|t| (true, *t))
        .chain(route.connect.iter().map(|t| (false, *t)))
    {
        let raw = segments::read_block_undo(history, segs, &tip.hash)?;
        let changes = utxo::parse_changes(&raw)?;
        if undo {
            let h: Vec<u8> = active.query_row(
                "SELECT hash FROM active WHERE height=?1",
                [tip.height],
                |r| r.get(0),
            )?;
            require(h.as_slice() == tip.hash.as_slice())?;
        } else {
            lineage = advance(history, crypto, &lineage, tip, now)?;
            connect.push((tip, lineage.context(now).parent_mtp));
        }

        match &mut overlay {
            ForkOverlay::Memory(delta) => {
                let mut base = |key: &btc::OutPoint| {
                    coin(active, m.namespace, key).map_err(|_| Fault::Corrupt)
                };
                if undo {
                    delta.disconnect(&changes, &mut base)?;
                } else {
                    delta.connect(&changes, &mut base)?;
                }
            }
            ForkOverlay::Disk { db, .. } => {
                apply_disk_overlay(db, active, m.namespace, &changes, undo)?;
            }
        }
    }

    require(lineage.tip() == target)?;
    Ok(Fork {
        parent: lineage,
        path: Branch {
            fork: route.fork,
            disconnect: route.disconnect,
            connect,
        },
        overlay,
    })
}

fn apply_disk_overlay(
    overlay_db: &Connection,
    active: &Connection,
    namespace: u64,
    changes: &[btc::Change],
    undo: bool,
) -> Result<()> {
    let mut get_ov = overlay_db.prepare_cached("SELECT v FROM overlay WHERE k = ?1")?;
    let mut put_ov =
        overlay_db.prepare_cached("INSERT OR REPLACE INTO overlay (k, v) VALUES (?1, ?2)")?;
    let iter_changes: Vec<btc::Change> = if undo {
        let mut rev = changes.to_vec();
        rev.reverse();
        for c in &mut rev {
            std::mem::swap(&mut c.before, &mut c.after);
        }
        rev
    } else {
        changes.to_vec()
    };

    for ch in &iter_changes {
        let k = codec::key_bytes(&ch.key);
        let cur: Option<Vec<u8>> = match get_ov
            .query_row([k.as_slice()], |r| r.get::<_, Option<Vec<u8>>>(0))
            .optional()?
        {
            Some(v) => v,
            None => read::raw_coin(active, namespace, &ch.key)?,
        };
        match (&ch.before, &ch.after) {
            (Some(b), None) => {
                let want = utxo::coin(b);
                require(!want.is_empty() && cur.as_deref() == Some(want.as_slice()))?;
                put_ov.execute(params![k.as_slice(), Option::<&[u8]>::None])?;
            }
            (None, Some(a)) => {
                let raw = utxo::coin(a);
                require(!raw.is_empty() && cur.is_none())?;
                put_ov.execute(params![k.as_slice(), Some(raw.as_slice())])?;
            }
            _ => return Err(Fault::Corrupt.into()),
        }
    }
    Ok(())
}
