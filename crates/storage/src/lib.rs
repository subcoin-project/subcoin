//! One local WAL database + crash-safe flat-file segments per private chainstate directory.
#![forbid(unsafe_code)]

mod append;
mod apply;
mod barrier;
mod cache;
mod checkpoint;
mod codec;
mod commit;
mod fork;
mod handles;
mod history;
mod native_publish;
mod native_stage;
mod prune;
mod read;
mod rebuild;
mod recover;
mod rehydrate;
mod restore;
mod schema;
mod segments;
mod stream;
mod utxo;

use barrier::Gate;
pub use handles::{BranchReads, DirectReadPin, NativePin, SnapshotHandle, ValidationHandle};
pub use history::{HistoricalReads, Recovered};
pub use rehydrate::MissingHistoryRange;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Instant,
};
use subcoin_chainstate as sc;
use subcoin_primitives as btc;

#[derive(Debug)]
pub enum StoreError {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Fault(sc::Fault),
    Uncertain,
    RolledBack(Box<StoreError>),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sql(value)
    }
}
impl From<std::io::Error> for StoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<sc::Fault> for StoreError {
    fn from(value: sc::Fault) -> Self {
        Self::Fault(value)
    }
}

type Result<T> = std::result::Result<T, StoreError>;

fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(sc::Fault::Corrupt.into())
    }
}

#[derive(Clone, Copy)]
struct Meta {
    network: Option<btc::flags::Network>,
    boot: u64,
    generation: u64,
    tip: sc::Tip,
    seq: u64,
    retired: u64,
    namespace: u64,
    coins_synced: bool,
    coins_height: u32,
    coins_hash: btc::Hash,
}

const WAL_HARD_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const WAL_CEILING_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub(crate) const MAX_POOLED_READERS: usize = 4;

pub struct Store {
    network: Option<btc::flags::Network>,
    path: PathBuf,
    wal_path: PathBuf,
    wal_soft_bytes: u64,
    wal_hard_bytes: u64,
    wal_ceiling_bytes: u64,
    clock: Instant,
    boot: u64,
    writer: Mutex<Connection>,
    // Pooled verified query_only=ON connections; must drop before gate/owner.lock.
    readers: Arc<Mutex<Vec<Connection>>>,
    segments: Arc<segments::SegmentStore>,
    // Bounded write-back UTXO cache backed by durable SQLite `coins` + `rev*.dat` redo.
    coin_cache: Option<Arc<RwLock<cache::CoinCache>>>,
    interrupt: rusqlite::InterruptHandle,
    gate: Arc<Gate>,
}

/// Creates a new `0700` datadir, or claims a verified pre-created empty `0700` directory (`P-30`/`P-31`).
fn prepare_fresh_datadir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            require(meta.is_dir())?;
            segments::verify_private_dir(dir)?;
            let mut entries = fs::read_dir(dir)?;
            if entries.next().is_some() {
                return Err(StoreError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("datadir {} is not empty", dir.display()),
                )));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => segments::create_private_dir(dir),
        Err(e) => Err(StoreError::Io(e)),
    }
}

impl Store {
    /// Only a new or verified-empty private directory can be initialized.
    pub fn create(dir: &Path) -> Result<(Self, u64, sc::Image)> {
        prepare_fresh_datadir(dir)?;
        Self::start(dir, true, false, None, |db, _, m| recover::image(db, m))
    }

    /// Keep the store private until chainstate has revalidated the image
    /// and resolved any pending operation under the new boot number.
    pub fn open(dir: &Path) -> Result<(Self, u64, sc::Image)> {
        Self::start(dir, false, false, None, |db, _, m| recover::image(db, m))
    }

    pub fn create_native(dir: &Path, genesis: &sc::lineage::Lineage) -> Result<(Self, u64)> {
        require(genesis.tip().height == 0)?;
        prepare_fresh_datadir(dir)?;
        let (store, boot, ()) = Self::start(dir, true, false, Some(genesis), |_, _, m| {
            require(m.tip == genesis.tip())
        })?;
        Ok((store, boot))
    }

    /// Fresh native store with a crash-safe bounded write-back UTXO cache (`P-03`, `P-11`).
    pub fn create_native_buffered(
        dir: &Path,
        genesis: &sc::lineage::Lineage,
    ) -> Result<(Self, u64)> {
        require(genesis.tip().height == 0)?;
        prepare_fresh_datadir(dir)?;
        let (store, boot, ()) = Self::start(dir, true, true, Some(genesis), |_, _, m| {
            require(m.tip == genesis.tip())
        })?;
        Ok((store, boot))
    }

    fn start<T>(
        dir: &Path,
        fresh: bool,
        buffered: bool,
        genesis: Option<&sc::lineage::Lineage>,
        load: impl FnOnce(&Connection, &segments::SegmentStore, Meta) -> Result<T>,
    ) -> Result<(Self, u64, T)> {
        let context = genesis.map(|g| g.context(0));
        let network = context.as_ref().map(|c| c.network);
        segments::verify_private_dir(dir)?;
        let root = dir.canonicalize()?;
        let owner = root.join("owner.lock");
        let path = root.join("state.sqlite");
        let wal_path = root.join("state.sqlite-wal");
        let shm_path = root.join("state.sqlite-shm");
        if !fresh {
            require(owner.symlink_metadata()?.is_file() && path.symlink_metadata()?.is_file())?;
        }
        let lock = segments::open_private_file(&owner, fresh)?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => StoreError::Fault(sc::Fault::Busy),
            std::fs::TryLockError::Error(e) => StoreError::Io(e),
        })?;
        let gate = Arc::new(Gate::new(lock));
        let segs = Arc::new(segments::SegmentStore::open(&root, fresh)?);
        let mut db = schema::connect(&path, fresh, false)?;
        segments::tighten_file_mode(&path)?;
        segments::tighten_file_mode(&wal_path)?;
        segments::tighten_file_mode(&shm_path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let (true, Some(g), Some(ctx)) = (fresh, genesis, context) {
            schema::initialize(&tx, g.tip(), network, ctx.parent_mtp)?;
        } else if fresh {
            schema::create(
                &tx,
                sc::Tip {
                    hash: btc::REGTEST_GENESIS_HASH,
                    height: 0,
                    work: [2, 0, 0, 0],
                },
            )?;
        }
        schema::verify(&tx)?;
        let m = schema::meta(&tx)?;
        require((m.boot == 0) == fresh)?;
        require(m.network == network)?;
        let mut abandoned_restore_segs = Vec::new();
        if !fresh && m.network.is_some() {
            native_stage::discard(&tx, m)?;
            segs.reconcile(&tx)?;
            abandoned_restore_segs = prune::normalize_abandoned_restore(&tx, m)?;
        }
        let image = load(&tx, &segs, m)?;
        let boot = m.boot.checked_add(1).ok_or(sc::Fault::Overflow)?;
        require(tx.execute("UPDATE meta SET boot=?1 WHERE id=1", [boot.to_be_bytes()])? == 1)?;
        // An abandoned private delta can never be resumed from its digest alone.
        tx.execute("DELETE FROM staging", [])?;
        tx.commit().map_err(|_| StoreError::Uncertain)?;
        segs.unlink_dead(&abandoned_restore_segs);
        if fresh {
            File::open(&root)?.sync_all()?;
            if let Some(parent) = root.parent() {
                File::open(parent)?.sync_all()?;
            }
        }
        let coin_cache =
            buffered.then(|| Arc::new(RwLock::new(cache::CoinCache::new(m.generation))));
        Ok((
            Self {
                network,
                path,
                wal_path,
                wal_soft_bytes: schema::sqlite_wal_soft_bytes(),
                wal_hard_bytes: WAL_HARD_BYTES,
                wal_ceiling_bytes: WAL_CEILING_BYTES,
                clock: Instant::now(),
                boot,
                interrupt: db.get_interrupt_handle(),
                writer: Mutex::new(db),
                readers: Arc::new(Mutex::new(Vec::with_capacity(MAX_POOLED_READERS))),
                segments: segs,
                coin_cache,
                gate,
            },
            boot,
            image,
        ))
    }

    /// Best effort. An interrupted commit still needs exclusive recovery.
    pub fn interrupt_writer(&self) {
        self.interrupt.interrupt()
    }

    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Uncertain completion fences new pins and writes until exclusive reopen.
    pub fn persist(&self, write: sc::Write) -> Result<sc::Receipt> {
        let ticket = write.ticket();
        let is_new_reservation = matches!(
            write,
            sc::Write::Reserve(_) | sc::Write::ReserveExtension(_)
        );

        // Pre-flush buffered CoinCache ONLY on new reservations for operations
        // that require SQLite `coins` to be synchronized (`Stage`/`Catalog`).
        // `Prune` does NOT force a flush: `prune::apply` already refuses windows
        // past `meta.coins_height`, allowing pruning up to the existing checkpoint.
        let needs_pre_flush = matches!(
            &write,
            sc::Write::Reserve(p) if matches!(
                p.ticket().request.kind,
                sc::Kind::Stage | sc::Kind::Catalog
            )
        ) || matches!(
            &write,
            sc::Write::ReserveExtension(p) if matches!(
                p.ticket().request.kind,
                sc::Kind::Stage | sc::Kind::Catalog
            )
        );
        if needs_pre_flush && self.coin_cache.is_some() && !self.coins_synced()? {
            self.checkpoint_coins()?;
        }

        let mut should_auto_checkpoint = false;
        let commit = || {
            let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            if self.gate.has_wal_pressure() || self.wal_len() >= self.wal_ceiling_bytes {
                self.maintain_wal(&db);
                if is_new_reservation && self.wal_len() >= self.wal_ceiling_bytes {
                    return Err(sc::Fault::Busy.into());
                }
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let cache_guard = if let Some(cache) = &self.coin_cache {
                match &write {
                    sc::Write::Extend(_) | sc::Write::ExtendBatch(_) => {
                        Some(cache.write().map_err(|_| StoreError::Uncertain)?)
                    }
                    _ => None,
                }
            } else {
                None
            };
            let result = schema::meta(&tx).and_then(|m| {
                require(m.boot == self.boot && m.network == self.network)?;
                let is_direct_extend =
                    matches!(&write, sc::Write::Extend(p) if p.payload().branch.is_none());
                let is_branch_extend =
                    matches!(&write, sc::Write::Extend(p) if p.payload().branch.is_some());
                // If an incoming direct write alone exceeds the cache budget on a
                // clean cache, write through directly into SQLite `coins` so
                // resident dirty memory never exceeds `budget_bytes`.
                let mut write_through_override = false;
                if let Some(guard) = cache_guard.as_ref() {
                    let direct_est = match &write {
                        sc::Write::Extend(p) if p.payload().branch.is_none() => Some((
                            cache::CoinCache::estimate_changes_bytes(&p.payload().changes),
                            p.payload().tip.height,
                        )),
                        sc::Write::ExtendBatch(p) => {
                            let est = p.payload().items.iter().fold(0usize, |acc, item| {
                                acc.saturating_add(cache::CoinCache::estimate_changes_bytes(
                                    &item.changes,
                                ))
                            });
                            let last_h = p
                                .payload()
                                .items
                                .last()
                                .ok_or(sc::Fault::Corrupt)?
                                .tip
                                .height;
                            Some((est, last_h))
                        }
                        _ => None,
                    };
                    if let Some((est_bytes, last_h)) = direct_est
                        && guard.hard_bound_exceeded(est_bytes, last_h, m.coins_height)
                    {
                        if guard.dirty_len() == 0 && m.coins_synced {
                            write_through_override = true;
                        } else {
                            return Err(sc::Fault::Busy.into());
                        }
                    }
                }
                let skip_coins = self.coin_cache.is_some() && !write_through_override;
                if !skip_coins {
                    require(m.coins_synced)?;
                }
                let (res, dead_segs) = commit::execute(&tx, &self.segments, m, &write, skip_coins)?;
                let prepared = if !write_through_override
                    && is_direct_extend
                    && let (Some(guard), sc::Write::Extend(p)) = (cache_guard.as_ref(), &write)
                {
                    require(guard.generation() == m.generation)?;
                    let next_gen = match &res {
                        sc::ResultKind::Terminal(o) => o.generation,
                        _ => return Err(sc::Fault::Corrupt.into()),
                    };
                    let ns = m.namespace.to_be_bytes();
                    let prep = guard.prepare_changes(&p.payload().changes, |raw_key| {
                        let v: Option<Vec<u8>> = tx
                            .prepare_cached("SELECT v FROM coins WHERE namespace = ?1 AND k = ?2")?
                            .query_row(params![ns.as_slice(), raw_key.as_slice()], |r| r.get(0))
                            .optional()?;
                        Ok(v)
                    })?;
                    Some((prep, next_gen, p.payload().tip.height, m.coins_height))
                } else if !write_through_override
                    && let (Some(guard), sc::Write::ExtendBatch(p)) = (cache_guard.as_ref(), &write)
                {
                    require(guard.generation() == m.generation)?;
                    let next_gen = match &res {
                        sc::ResultKind::TerminalBatch(outcomes) => {
                            outcomes.last().ok_or(sc::Fault::Corrupt)?.generation
                        }
                        _ => return Err(sc::Fault::Corrupt.into()),
                    };
                    let last_height = p
                        .payload()
                        .items
                        .last()
                        .ok_or(sc::Fault::Corrupt)?
                        .tip
                        .height;
                    let ns = m.namespace.to_be_bytes();
                    let slices: Vec<&[btc::Change]> = p
                        .payload()
                        .items
                        .iter()
                        .map(|item| item.changes.as_slice())
                        .collect();
                    let prep = guard.prepare_batch_changes(&slices, |raw_key| {
                        let v: Option<Vec<u8>> = tx
                            .prepare_cached("SELECT v FROM coins WHERE namespace = ?1 AND k = ?2")?
                            .query_row(params![ns.as_slice(), raw_key.as_slice()], |r| r.get(0))
                            .optional()?;
                        Ok(v)
                    })?;
                    Some((prep, next_gen, last_height, m.coins_height))
                } else {
                    None
                };
                let branch_next_gen =
                    if (is_branch_extend || write_through_override) && cache_guard.is_some() {
                        match &res {
                            sc::ResultKind::Terminal(o) => Some(o.generation),
                            sc::ResultKind::TerminalBatch(outcomes) => {
                                outcomes.last().map(|o| o.generation)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                Ok((res, dead_segs, prepared, branch_next_gen))
            });
            match result {
                Ok((result, dead_segs, prepared, branch_next_gen)) => {
                    tx.commit().map_err(|_| StoreError::Uncertain)?;
                    // Post-commit best-effort segment unlink (idempotent via reconcile on reopen).
                    self.segments.unlink_dead(&dead_segs);
                    if let Some(mut guard) = cache_guard {
                        if let Some((prepared, next_gen, tip_h, ckpt_h)) = prepared {
                            guard.apply_prepared(prepared, next_gen);
                            should_auto_checkpoint = guard.needs_flush(tip_h, ckpt_h);
                        } else if let Some(next_gen) = branch_next_gen {
                            // Invalidate cached entries after write-through publication.
                            guard.invalidate_all(next_gen);
                        }
                    }
                    self.maintain_wal(&db);
                    Ok(sc::Receipt { ticket, result })
                }
                Err(error) => {
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;
                    if matches!(write, sc::Write::Extend(_) | sc::Write::ExtendBatch(_)) {
                        Err(StoreError::RolledBack(Box::new(error)))
                    } else {
                        Err(error)
                    }
                }
            }
        };
        let receipt = if matches!(write, sc::Write::Prune(_)) {
            self.gate.pruning(commit)
        } else {
            self.gate.writer(commit)
        }?;
        if should_auto_checkpoint {
            // Best-effort automatic flush when dirty cache hits watermark; never fails already-committed block.
            let _ = self.checkpoint_coins();
        }
        Ok(receipt)
    }

    /// Conservative upper bound on resident dirty bytes added by `changes`.
    pub fn estimate_changes_bytes(changes: &[btc::Change]) -> usize {
        cache::CoinCache::estimate_changes_bytes(changes)
    }

    /// Preflights `CoinCache` memory and redo-lag bounds before a direct write.
    /// Triggers `checkpoint_coins()` when dirty memory or redo lag would hit the
    /// watermark or hard ceiling; propagates `Fault::Busy` when a required hard-bound
    /// checkpoint cannot acquire reader exclusion so publication never exceeds
    /// `budget_bytes` or `max_redo_lag`.
    pub fn ensure_cache_headroom(&self, delta_bytes: usize, next_tip_height: u32) -> Result<()> {
        let Some(cache_arc) = self.coin_cache.as_ref() else {
            return Ok(());
        };
        let coins_h = self.coins_height()?;
        let (dirty, hard_over, soft_over) = {
            let guard = cache_arc.read().map_err(|_| StoreError::Uncertain)?;
            (
                guard.dirty_len(),
                guard.hard_bound_exceeded(delta_bytes, next_tip_height, coins_h),
                guard.needs_flush(next_tip_height, coins_h),
            )
        };
        if dirty == 0 || (!hard_over && !soft_over) {
            return Ok(());
        }
        match self.checkpoint_coins() {
            Ok(()) => Ok(()),
            Err(StoreError::Fault(sc::Fault::Busy)) if !hard_over => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Final flush: checkpoint dirty deltas, then drop the warm cache (write-through mode).
    pub fn flush_coins(&mut self) -> Result<()> {
        self.checkpoint_coins()?;
        self.coin_cache = None;
        Ok(())
    }

    /// Atomically flushes all dirty `CoinCache` deltas into SQLite `coins` and advances
    /// `(meta.coins_height, meta.coins_hash, meta.coins_synced = 1)` in one SQLite tx.
    /// Takes `&self` and coordinates reader exclusion via `Gate::pruning`.
    pub fn checkpoint_coins(&self) -> Result<()> {
        let Some(cache_arc) = self.coin_cache.as_ref() else {
            return self.gate.check();
        };
        let cache_arc = Arc::clone(cache_arc);
        let result = self.gate.pruning(|| {
            let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let mut cache = cache_arc.write().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(
                m.boot == self.boot
                    && m.network == self.network
                    && cache.generation() == m.generation,
            )?;
            require(recover::journal(&db, m)?.pending.is_none())?;
            if cache.dirty_len() == 0 && m.coins_synced {
                return Ok(());
            }
            let ns = m.namespace.to_be_bytes();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut inserted_keys: Vec<[u8; 36]> = Vec::new();
            let res = (|| -> Result<()> {
                {
                    let mut ins = tx.prepare_cached(
                        "INSERT OR REPLACE INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)",
                    )?;
                    let mut del =
                        tx.prepare_cached("DELETE FROM coins WHERE namespace = ?1 AND k = ?2")?;
                    cache.for_each_dirty_sorted(|k, v| -> Result<()> {
                        match v {
                            Some(v) => {
                                require(
                                    ins.execute(params![ns.as_slice(), k.as_slice(), v])? == 1,
                                )?;
                                inserted_keys.push(*k);
                            }
                            None => require(
                                del.execute(params![ns.as_slice(), k.as_slice()])? <= 1,
                            )?,
                        }
                        Ok(())
                    })?;
                }
                require(
                    tx.execute(
                        "UPDATE meta SET coins_synced = 1, coins_height = ?1, coins_hash = ?2 WHERE id = 1",
                        params![i64::from(m.tip.height), m.tip.hash.as_slice()],
                    )? == 1,
                )?;
                Ok(())
            })();
            match res {
                Ok(()) => {
                    // Mark inserted keys monotonically BEFORE commit clears dirty entries.
                    for k in &inserted_keys {
                        cache.mark_disk_inserted(k);
                    }
                    tx.commit().map_err(|_| StoreError::Uncertain)?;
                    // Clear dirty state ONLY after SQLite commit is durable.
                    cache.clear_dirty_after_commit();
                    if cache.disk_filter_needs_rebuild() {
                        let _ = self.rebuild_disk_filter_locked(&db, m.namespace, &mut cache);
                    }
                    self.maintain_wal(&db);
                    Ok(())
                }
                Err(err) => {
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;
                    Err(err)
                }
            }
        });
        if matches!(result, Err(StoreError::Uncertain)) {
            self.gate.fence();
        }
        result
    }

    /// Configures an accelerated SHA-256 function (such as hardware `sha2-asm`)
    /// for flat-file segment framing digests.
    pub fn set_segment_sha256(&self, f: fn(&[u8]) -> [u8; 32]) {
        self.segments.set_hasher(f);
    }

    /// Check reader exclusion before reserving. Persist checks it again.
    pub fn prune_floor(&self, tip: sc::Tip, generation: u64) -> Result<u32> {
        self.gate.pruning(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.network.is_some() && m.boot == self.boot && m.network == self.network)?;
            if m.tip != tip || m.generation != generation {
                return Err(sc::Fault::Stale.into());
            }
            prune::floor(&db)
        })
    }

    pub fn resolve(&self, sequence: u64, digest: btc::Hash) -> Result<sc::Recovery> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network == self.network)?;
            Ok(recover::journal(&db, m)?.resolve(sequence, digest, m.generation, m.tip)?)
        })
    }

    pub fn coins_synced(&self) -> Result<bool> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network == self.network)?;
            Ok(m.coins_synced)
        })
    }

    pub fn coins_height(&self) -> Result<u32> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network == self.network)?;
            Ok(m.coins_height)
        })
    }

    pub fn current_floor(&self) -> Result<u32> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network == self.network)?;
            prune::floor(&db)
        })
    }

    pub fn wal_bytes(&self) -> u64 {
        self.wal_len()
    }

    pub fn dbcache_bytes(&self) -> u64 {
        self.coin_cache
            .as_ref()
            .and_then(|c| c.read().ok().map(|g| g.total_resident_bytes() as u64))
            .unwrap_or(0)
    }

    pub fn set_dbcache_bytes(&self, budget_bytes: usize) {
        let Some(cache) = self.coin_cache.as_ref() else {
            return;
        };
        let target = budget_bytes.max(cache::MIN_CACHE_BUDGET_BYTES);
        let desired_entry_budget = target.saturating_sub(cache::DiskFilter::desired_bytes(target));
        let needs_flush = cache
            .read()
            .is_ok_and(|g| g.dirty_bytes() > desired_entry_budget);
        if needs_flush {
            // Flush dirty entries before shrinking so the reduced budget takes effect
            // without leaving unflushed dirty bytes above the entry budget.
            let _ = self.checkpoint_coins();
        }
        // Follow global writer -> cache lock order.
        let Ok(db) = self.writer.lock() else {
            return;
        };
        let Ok(mut guard) = cache.write() else {
            return;
        };
        guard.set_budget_bytes(budget_bytes);
        if let Ok(m) = schema::meta(&db)
            && m.boot == self.boot
            && m.network == self.network
            && m.coins_synced
            && guard.disk_filter_needs_rebuild()
        {
            let _ = self.rebuild_disk_filter_locked(&db, m.namespace, &mut guard);
        }
    }

    pub(crate) fn rebuild_disk_filter_locked(
        &self,
        db: &Connection,
        namespace: u64,
        guard: &mut cache::CoinCache,
    ) -> Result<()> {
        let desired = cache::DiskFilter::desired_bytes(guard.budget_bytes());
        // Drop any old filter and evict clean entries to the post-filter entry budget
        // before allocating the new filter so accounted cache memory stays bounded.
        guard.disable_disk_filter();
        if desired == 0 || guard.dirty_bytes() > guard.budget_bytes().saturating_sub(desired) {
            return Ok(());
        }
        guard.reserve_filter_space(desired);
        let mut filter = cache::DiskFilter::new_bytes(desired);
        let ns = namespace.to_be_bytes();
        let mut stmt = db.prepare_cached("SELECT k FROM coins WHERE namespace = ?1")?;
        let mut rows = stmt.query([ns.as_slice()])?;
        while let Some(row) = rows.next()? {
            let bytes = row.get_ref(0)?.as_bytes().map_err(|_| sc::Fault::Corrupt)?;
            if let Ok(arr) = <[u8; 36]>::try_from(bytes) {
                filter.insert(&arr);
            }
        }
        filter.finish_build();
        guard.install_disk_filter(filter);
        Ok(())
    }

    pub fn wal_at_ceiling(&self) -> Result<bool> {
        if self.wal_len() < self.wal_ceiling_bytes {
            return Ok(false);
        }
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            self.maintain_wal(&db);
            Ok(self.wal_len() >= self.wal_ceiling_bytes)
        })
    }

    fn wal_len(&self) -> u64 {
        fs::metadata(&self.wal_path).map(|m| m.len()).unwrap_or(0)
    }

    fn maintain_wal(&self, db: &Connection) {
        let wal_len = self.wal_len();
        if wal_len < self.wal_soft_bytes {
            self.gate.set_wal_pressure(false);
            return;
        }
        if self.gate.active_readers() == 0 {
            let truncated = db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .is_ok_and(|(busy, log, ckpt)| busy == 0 && log >= 0 && ckpt == log);
            if truncated {
                self.gate.set_wal_pressure(false);
                return;
            }
        }
        if wal_len >= self.wal_hard_bytes {
            self.gate.set_wal_pressure(true);
        }
    }

    pub(crate) fn clear_wal_pressure(&self) -> Result<()> {
        if !self.gate.has_wal_pressure() || self.gate.active_readers() > 0 {
            return Ok(());
        }
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            self.maintain_wal(&db);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
