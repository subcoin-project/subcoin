use crate::segments::SegmentStore;
use crate::{
    Result, Store, StoreError, append, btc, codec, fork, recover, require, sc, schema, segments,
    utxo,
};
use rusqlite::{Connection, TransactionBehavior, params};
use sc::{
    extension::{Anchor, Extension},
    lineage::Lineage,
};

const MAX_REDO_BATCH_BYTES: usize = 32 * 1024 * 1024;
const TAIL_VERIFY_DEPTH: u32 = 11;

pub struct HistoricalReads<'a> {
    pub(crate) fork: Option<&'a crate::fork::Fork>,
    pub(crate) scratch: &'a Connection,
    pub(crate) history: &'a Connection,
    pub(crate) parent: u32,
    pub(crate) namespace: u64,
}

impl HistoricalReads<'_> {
    pub fn coin(&self, k: &btc::OutPoint) -> Result<Option<btc::Coin>> {
        if let Some(fork) = self.fork {
            return fork.overlay.read(k, self.scratch, self.namespace);
        }
        crate::fork::coin(self.scratch, self.namespace, k)
    }

    pub fn mtp(&self, height: u32) -> Result<u32> {
        require(height <= self.parent)?;
        if let Some(fork) = self.fork
            && height > fork.path.fork.height
        {
            let (tip, mtp) = fork
                .path
                .connect
                .get((height - fork.path.fork.height - 1) as usize)
                .ok_or(sc::Fault::Corrupt)?;
            require(tip.height == height)?;
            return Ok(*mtp);
        }
        Ok(self
            .history
            .query_row("SELECT mtp FROM active WHERE height=?1", [height], |r| {
                r.get(0)
            })?)
    }
}

pub struct Recovered {
    pub lineage: Lineage,
    pub generation: u64,
    pub journal: sc::Journal,
}

impl Store {
    /// Check a direct mainnet replay against a fresh stream, retaining the pruning boundary.
    pub fn resume_stream(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::start(dir, false, false, Some(genesis), |db, segs, m| {
            require(m.network == Some(btc::flags::Network::Mainnet) && m.coins_synced)?;
            crate::stream::audit(db, segs, m, genesis, crypto, now, &mut fetch, &mut validate)
        })
    }

    /// Production fast trusted-local recovery (`P-01`, `P-02`, `P-03`):
    /// recovers durably committed local state without genesis replay or pruned archive restore,
    /// catching up any lagged buffered coin delta (`coins_height < tip.height`) from `rev*.dat`.
    pub fn reopen_native(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        _fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        _validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::reopen_native_fast(dir, genesis, crypto, now, false)
    }

    /// Buffered production reopen: same fast local recovery + linear redo catch-up;
    /// starts the bounded `CoinCache` clean (lazy read-through to SQLite `coins`, `P-11`).
    pub fn reopen_native_buffered(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        _fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        _validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::reopen_native_fast(dir, genesis, crypto, now, true)
    }

    fn reopen_native_fast(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        buffered: bool,
    ) -> Result<(Self, u64, Recovered)> {
        let (store, boot, recovered) =
            Self::start(dir, false, buffered, Some(genesis), |db, _segs, m| {
                let network = m.network.ok_or(sc::Fault::Corrupt)?;
                let journal = recover::journal(db, m)?;
                journal.check(m.generation, m.tip)?;

                // Verify active chain endpoints and bounded tail header linkage in O(1).
                let active_count: i64 =
                    db.query_row("SELECT count(*) FROM active", [], |r| r.get(0))?;
                require(active_count == i64::from(m.tip.height) + 1)?;
                let (g_hash, g_mtp): (btc::Hash, u32) =
                    db.query_row("SELECT hash, mtp FROM active WHERE height = 0", [], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?;
                require(g_hash == genesis.tip().hash && g_mtp == genesis.context(now).parent_mtp)?;

                let lineage = if m.tip.height == 0 {
                    require(m.tip == genesis.tip())?;
                    genesis.clone()
                } else {
                    let (tip_h_hash, tip_mtp): (btc::Hash, u32) = db.query_row(
                        "SELECT hash, mtp FROM active WHERE height = ?1",
                        [m.tip.height],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?;
                    require(tip_h_hash == m.tip.hash)?;
                    let lin = fork::load_lineage_at(db, network, crypto, m.tip)?;
                    require(lin.tip() == m.tip && lin.context(now).parent_mtp == tip_mtp)?;

                    // Verify the recent tail headers (<= 11 blocks) link cleanly and match active hashes.
                    let start_h = m.tip.height.saturating_sub(TAIL_VERIFY_DEPTH - 1).max(1);
                    let mut stmt = db.prepare_cached(
                        "SELECT a.height, a.hash, b.parent, b.header, p.hash
                         FROM active a
                         JOIN blocks b ON b.hash = a.hash
                         JOIN active p ON p.height = a.height - 1
                         WHERE a.height BETWEEN ?1 AND ?2
                         ORDER BY a.height",
                    )?;
                    let mut rows = stmt.query(params![start_h, m.tip.height])?;
                    let mut expect_h = start_h;
                    while let Some(row) = rows.next()? {
                        let h: u32 = row.get(0)?;
                        let hash: btc::Hash = row.get(1)?;
                        let parent: btc::Hash = row.get(2)?;
                        let header: [u8; 80] = row.get(3)?;
                        let prev_active: btc::Hash = row.get(4)?;
                        require(
                            h == expect_h
                                && parent == prev_active
                                && header[4..36] == prev_active
                                && crypto.sha256d(&header) == hash,
                        )?;
                        expect_h = expect_h.checked_add(1).ok_or(sc::Fault::Overflow)?;
                    }
                    require(expect_h == m.tip.height + 1)?;
                    lin
                };

                // Verify checkpoint anchor is on active chain and undo is retained for any redo tail.
                let ckpt_hash: btc::Hash = db.query_row(
                    "SELECT hash FROM active WHERE height = ?1",
                    [m.coins_height],
                    |r| r.get(0),
                )?;
                require(ckpt_hash == m.coins_hash)?;
                if m.coins_height < m.tip.height {
                    let missing_undo: bool = db.query_row(
                        "SELECT EXISTS(
                             SELECT 1 FROM active a JOIN blocks b ON b.hash = a.hash
                             WHERE a.height BETWEEN ?1 AND ?2 AND b.pruned != 0
                         )",
                        params![m.coins_height + 1, m.tip.height],
                        |r| r.get(0),
                    )?;
                    require(!missing_undo)?;
                }

                Ok(Recovered {
                    lineage,
                    journal,
                    generation: m.generation,
                })
            })?;

        // Run byte-bounded crash-idempotent linear redo catch-up if coins lagged behind tip.
        store.catch_up_coins_redo()?;
        Ok((store, boot, recovered))
    }

    /// Replays verified active-chain undo from `rev*.dat` for heights `(coins_height + 1)..=tip.height`
    /// in byte-bounded atomic SQLite transactions until `coins_synced == true`.
    fn catch_up_coins_redo(&self) -> Result<()> {
        loop {
            let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network == self.network)?;
            if m.coins_synced && m.coins_height == m.tip.height && m.coins_hash == m.tip.hash {
                if let Some(ref cache_arc) = self.coin_cache {
                    let mut guard = cache_arc.write().map_err(|_| StoreError::Uncertain)?;
                    guard.set_generation(m.generation);
                    if guard.disk_filter_needs_rebuild() {
                        let _ = self.rebuild_disk_filter_locked(&db, m.namespace, &mut guard);
                    }
                }
                return Ok(());
            }
            if let Some(ref cache_arc) = self.coin_cache {
                let mut guard = cache_arc.write().map_err(|_| StoreError::Uncertain)?;
                guard.disable_disk_filter();
            }
            require(m.coins_height <= m.tip.height)?;
            if m.coins_height == m.tip.height {
                require(m.coins_hash == m.tip.hash)?;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                require(tx.execute("UPDATE meta SET coins_synced = 1 WHERE id = 1", [])? == 1)?;
                tx.commit().map_err(|_| StoreError::Uncertain)?;
                continue;
            }

            let mut batch: Vec<(u32, btc::Hash, Vec<btc::Change>)> = Vec::new();
            let mut batch_bytes = 0usize;
            let mut h = m.coins_height + 1;
            while h <= m.tip.height {
                let hash: btc::Hash =
                    db.query_row("SELECT hash FROM active WHERE height = ?1", [h], |r| {
                        r.get(0)
                    })?;
                let raw = segments::read_block_undo(&db, &self.segments, &hash)?;
                let add_len = raw.len();
                let changes = utxo::parse_changes(&raw)?;
                if !batch.is_empty() && batch_bytes.saturating_add(add_len) > MAX_REDO_BATCH_BYTES {
                    break;
                }
                batch_bytes = batch_bytes.saturating_add(add_len);
                batch.push((h, hash, changes));
                h += 1;
            }
            require(!batch.is_empty())?;
            let (last_h, last_hash, _) = batch.last().expect("non-empty redo batch");
            let last_h = *last_h;
            let last_hash = *last_hash;
            let reached_tip = last_h == m.tip.height && last_hash == m.tip.hash;

            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let apply_res = (|| -> Result<()> {
                for (_, _, changes) in &batch {
                    append::write_changes(&tx, m.namespace, changes)?;
                }
                require(
                    tx.execute(
                        "UPDATE meta SET coins_height = ?1, coins_hash = ?2, coins_synced = ?3 WHERE id = 1",
                        params![i64::from(last_h), last_hash.as_slice(), i64::from(reached_tip)],
                    )? == 1,
                )?;
                Ok(())
            })();
            match apply_res {
                Ok(()) => tx.commit().map_err(|_| StoreError::Uncertain)?,
                Err(e) => {
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;
                    return Err(e);
                }
            }
            self.maintain_wal(&db);
        }
    }

    /// Explicit operator `--reindex` / full-history verification mode:
    /// runs `PRAGMA integrity_check` and revalidates all retained/restored history from genesis
    /// into a scratch UTXO DB, comparing the entire persisted coin set.
    pub fn reopen_native_audited(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::start(dir, false, false, Some(genesis), |db, segs, m| {
            let check: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
            require(check == "ok")?;
            let m = if !m.coins_synced {
                require(m.coins_height <= m.tip.height)?;
                for h in (m.coins_height + 1)..=m.tip.height {
                    let hash: btc::Hash =
                        db.query_row("SELECT hash FROM active WHERE height = ?1", [h], |r| {
                            r.get(0)
                        })?;
                    let raw = segments::read_block_undo(db, segs, &hash)?;
                    let changes = utxo::parse_changes(&raw)?;
                    append::write_changes(db, m.namespace, &changes)?;
                }
                require(
                    db.execute(
                        "UPDATE meta SET coins_height = ?1, coins_hash = ?2, coins_synced = 1 WHERE id = 1",
                        params![i64::from(m.tip.height), m.tip.hash.as_slice()],
                    )? == 1,
                )?;
                let updated = schema::meta(db)?;
                require(updated.coins_synced)?;
                updated
            } else {
                m
            };
            let journal = recover::journal(db, m)?;
            crate::restore::prefix(db, segs, m, genesis, crypto, now, &mut validate, &mut fetch)?;
            let network = m.network.ok_or(sc::Fault::Corrupt)?;
            if m.generation != u64::from(m.tip.height) + 1
                || journal.pending.is_some_and(|r| {
                    matches!(
                        r.kind,
                        sc::Kind::Catalog | sc::Kind::Stage | sc::Kind::Prune
                    )
                })
                || journal.outcomes.iter().any(|o| {
                    matches!(
                        o.request.kind,
                        sc::Kind::Catalog | sc::Kind::Stage | sc::Kind::Prune
                    )
                })
            {
                return audit_branches(db, segs, m, genesis, crypto, now, &mut validate, journal);
            }
            let mut audit = sc::resume::begin(genesis.clone(), m.generation, m.tip, journal)?;
            let h = m.tip.height;
            let valid: bool = db.query_row(
                "SELECT (SELECT count(*) FROM active)=?1+1 AND (SELECT count(*) FROM blocks)=?1
                 AND (SELECT mtp FROM active WHERE height=0)=?2 AND NOT EXISTS(SELECT 1 FROM staging)",
                params![h, genesis.context(now).parent_mtp],
                |r| r.get(0),
            )?;
            require(valid)?;
            let scratch = Connection::open("")?;
            scratch.execute_batch(
                "BEGIN; CREATE TABLE coins(namespace BLOB NOT NULL, k BLOB NOT NULL, v BLOB NOT NULL, PRIMARY KEY(namespace,k)) STRICT, WITHOUT ROWID;",
            )?;
            let mut stmt = db.prepare(
                "SELECT a.height,a.hash,a.mtp,b.parent,b.tip,b.overwrite,b.admission,b.rebuilt,b.lineage_ctx
                 FROM active a JOIN blocks b ON b.hash=a.hash ORDER BY a.height",
            )?;
            let mut rows = stmt.query([])?;
            for height in 1..=h {
                let r = rows.next()?.ok_or(sc::Fault::Corrupt)?;
                let tip = codec::parse_tip(&r.get::<_, Vec<u8>>(4)?)?;
                let hash: btc::Hash = r.get(1)?;
                let stored_ctx: Vec<u8> = r.get(8)?;
                let parent = audit.parent();
                require(
                    tip.height == height
                        && r.get::<_, u32>(0)? == height
                        && hash == tip.hash
                        && r.get::<_, Vec<u8>>(3)? == parent.tip().hash
                        && r.get::<_, u32>(6)? == height
                        && !r.get::<_, bool>(7)?,
                )?;
                let raw = segments::read_block_body(db, segs, &hash)?;
                let undo = segments::read_block_undo(db, segs, &hash)?;
                let id = u64::from(height);
                let anchor = Anchor {
                    boot: m.boot,
                    generation: id,
                    snapshot: id,
                    job: id,
                    now,
                };
                let view = HistoricalReads {
                    fork: None,
                    scratch: &scratch,
                    history: db,
                    parent: height - 1,
                    namespace: m.namespace,
                };
                let ext = validate(&view, parent, anchor, &raw)?;
                let expected_ctx = ext.next().encode_context();
                require(stored_ctx.as_slice() == expected_ctx.as_slice())?;
                let block = sc::append::Append {
                    staged: None,
                    branch: None,
                    network,
                    tip,
                    mtp: r.get(2)?,
                    raw,
                    changes: utxo::parse_changes(&undo)?,
                    overwrite: r.get(5)?,
                    lineage_ctx: expected_ctx,
                };
                audit.verify_block(crypto, &block, &ext, now)?;
                append::write_changes(&scratch, m.namespace, &block.changes)?;
            }
            require(rows.next()?.is_none())?;
            compare(db, &scratch)?;
            let (lineage, journal) = audit.finish()?;
            Ok(Recovered {
                lineage,
                journal,
                generation: m.generation,
            })
        })
    }
}

pub(crate) fn compare(db: &Connection, scratch: &Connection) -> Result<()> {
    compare_rows(
        db,
        scratch,
        "SELECT namespace,k,v FROM coins ORDER BY namespace,k",
    )
}
fn compare_rows(db: &Connection, scratch: &Connection, query: &str) -> Result<()> {
    let mut expected = scratch.prepare(query)?;
    let mut actual = db.prepare(query)?;
    let (mut a, mut b) = (expected.query([])?, actual.query([])?);
    while let Some(row) = a.next()? {
        let other = b.next()?.ok_or(sc::Fault::Corrupt)?;
        for i in 0..3 {
            require(row.get_ref(i)? == other.get_ref(i)?)?
        }
    }
    require(b.next()?.is_none())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn audit_branches(
    db: &Connection,
    segs: &SegmentStore,
    m: crate::Meta,
    genesis: &Lineage,
    crypto: &impl btc::Crypto,
    now: u64,
    validate: &mut impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    journal: sc::Journal,
) -> Result<Recovered> {
    let network = m.network.ok_or(sc::Fault::Corrupt)?;
    let scratch = Connection::open("")?;
    scratch.execute_batch("BEGIN")?;
    schema::initialize(
        &scratch,
        genesis.tip(),
        m.network,
        genesis.context(now).parent_mtp,
    )?;
    let mut sm = schema::meta(&scratch)?;
    sm.boot = m.boot;
    let mut active = genesis.clone();
    let mut audited_lineages =
        std::collections::HashMap::from([(genesis.tip().hash, genesis.clone())]);
    let mut audit =
        sc::native_audit::Admissions::begin(genesis.tip(), m.generation, m.tip, journal)?;
    let mut stmt = db.prepare(
        "SELECT hash,admission,parent,tip,overwrite,rebuilt,lineage_ctx FROM blocks ORDER BY admission",
    )?;
    let mut rows = stmt.query([])?;
    let mut expected_admission = 1u64;
    while let Some(row) = rows.next()? {
        let (hash, adm, parent, tip_b, overwrite, rebuilt, stored_ctx): (
            btc::Hash,
            u64,
            btc::Hash,
            [u8; 68],
            bool,
            bool,
            Vec<u8>,
        ) = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
        );
        require(adm == expected_admission && !rebuilt)?;
        expected_admission = expected_admission
            .checked_add(1)
            .ok_or(sc::Fault::Overflow)?;
        let tip = codec::parse_tip(&tip_b)?;
        require(tip.hash == hash)?;
        let raw = segments::read_block_body(db, segs, &hash)?;
        let undo = segments::read_block_undo(db, segs, &hash)?;
        let changes = utxo::parse_changes(&undo)?;
        let anchor = Anchor {
            boot: m.boot,
            generation: sm.generation,
            snapshot: sm.generation,
            job: sm.generation,
            now,
        };
        let (ext, branch) = if parent == active.tip().hash {
            let view = HistoricalReads {
                fork: None,
                scratch: &scratch,
                history: db,
                parent: active.tip().height,
                namespace: sm.namespace,
            };
            (validate(&view, &active, anchor, &raw)?, None)
        } else {
            let parent_lin = audited_lineages
                .get(&parent)
                .ok_or(sc::Fault::Corrupt)?
                .clone();
            let f = fork::reconstruct(&scratch, db, segs, sm, crypto, parent, now)?;
            require(f.parent == parent_lin)?;
            let view = HistoricalReads {
                fork: Some(&f),
                scratch: &scratch,
                history: db,
                parent: parent_lin.tip().height,
                namespace: sm.namespace,
            };
            (validate(&view, &parent_lin, anchor, &raw)?, Some(f.path))
        };
        require(
            ext.anchor() == anchor
                && ext.next().tip() == tip
                && ext.changes() == changes
                && ext.overwrite() == overwrite
                && ext.digest() == crypto.sha256d(&raw),
        )?;
        let mtp = ext.next().context(now).parent_mtp;
        let next_lin = ext.next().clone();
        let lineage_ctx = next_lin.encode_context();
        require(stored_ctx.as_slice() == lineage_ctx.as_slice())?;
        audited_lineages.insert(tip.hash, next_lin.clone());
        let block = sc::append::Append {
            staged: None,
            branch: branch.clone(),
            network,
            tip,
            raw,
            changes,
            overwrite,
            mtp,
            lineage_ctx,
        };
        audit.accept(&block, crypto)?;
        if branch.is_some() {
            if sc::native_route::wins(active.tip(), tip) {
                crate::native_publish::switch(&scratch, db, segs, sm, &block)?;
                active = next_lin;
                sm.tip = tip;
            }
            sm.generation = sm.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
        } else {
            append::write_changes(&scratch, sm.namespace, &block.changes)?;
            require(
                scratch.execute(
                    "INSERT INTO active (height, hash, mtp) VALUES (?1, ?2, ?3)",
                    params![i64::from(tip.height), tip.hash.as_slice(), i64::from(mtp)],
                )? == 1,
            )?;
            active = next_lin;
            sm.tip = tip;
            sm.generation = sm.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
        }
    }
    require(sm.generation == m.generation && active.tip() == m.tip)?;
    let journal = audit.finish()?;
    compare(db, &scratch)?;
    compare_rows(
        db,
        &scratch,
        "SELECT height,hash,mtp FROM active ORDER BY height",
    )?;
    Ok(Recovered {
        lineage: active,
        generation: m.generation,
        journal,
    })
}
