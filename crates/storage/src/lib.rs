//! One local WAL database per private chainstate directory.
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
mod stream;
mod utxo;

use barrier::Gate;
pub use handles::{BranchReads, NativePin, SnapshotHandle, ValidationHandle};
pub use history::{HistoricalReads, Recovered};
use rusqlite::{Connection, TransactionBehavior, params};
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
}

// Truncate WAL in reader-free gaps at configured soft limit (default 512 MiB, max 2 GiB);
// engage non-blocking reader backpressure at 4 GiB; refuse new write reservations at 16 GiB.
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
    // Opt-in in-memory UTXO cache for fresh linear archive replay; fail-closed via meta.coins_synced=0.
    coin_cache: Option<Arc<RwLock<cache::CoinCache>>>,
    interrupt: rusqlite::InterruptHandle,
    gate: Arc<Gate>,
}

impl Store {
    /// Only a new directory can be initialized. A failed creation must be inspected.
    pub fn create(dir: &Path) -> Result<(Self, u64, sc::Image)> {
        fs::create_dir(dir)?;
        Self::start(dir, true, false, None, recover::image)
    }

    /// Keep the store private until chainstate has revalidated the image
    /// and resolved any pending operation under the new boot number.
    pub fn open(dir: &Path) -> Result<(Self, u64, sc::Image)> {
        Self::start(dir, false, false, None, recover::image)
    }

    pub fn create_native(dir: &Path, genesis: &sc::lineage::Lineage) -> Result<(Self, u64)> {
        require(genesis.tip().height == 0)?;
        fs::create_dir(dir)?;
        let (store, boot, ()) = Self::start(dir, true, false, Some(genesis), |_, m| {
            require(m.tip == genesis.tip())
        })?;
        Ok((store, boot))
    }

    /// Fresh linear archive replay store that buffers UTXO mutations in RAM until `flush_coins()`.
    /// Marks `meta.coins_synced = 0` so reopening an unflushed store fails closed.
    pub fn create_native_buffered(
        dir: &Path,
        genesis: &sc::lineage::Lineage,
    ) -> Result<(Self, u64)> {
        require(genesis.tip().height == 0)?;
        fs::create_dir(dir)?;
        let (store, boot, ()) = Self::start(dir, true, true, Some(genesis), |_, m| {
            require(m.tip == genesis.tip())
        })?;
        Ok((store, boot))
    }

    fn start<T>(
        dir: &Path,
        fresh: bool,
        buffered: bool,
        genesis: Option<&sc::lineage::Lineage>,
        load: impl FnOnce(&Connection, Meta) -> Result<T>,
    ) -> Result<(Self, u64, T)> {
        let context = genesis.map(|g| g.context(0));
        let network = context.as_ref().map(|c| c.network);
        require(dir.symlink_metadata()?.is_dir())?;
        let root = dir.canonicalize()?;
        let owner = root.join("owner.lock");
        let path = root.join("state.sqlite");
        let wal_path = root.join("state.sqlite-wal");
        if !fresh {
            require(owner.symlink_metadata()?.is_file() && path.symlink_metadata()?.is_file())?;
        }
        let lock = File::options()
            .read(true)
            .write(true)
            .create_new(fresh)
            .open(owner)?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => StoreError::Fault(sc::Fault::Busy),
            std::fs::TryLockError::Error(e) => StoreError::Io(e),
        })?;
        let gate = Arc::new(Gate::new(lock));
        let mut db = schema::connect(&path, fresh, false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let (true, Some(g), Some(ctx)) = (fresh, genesis, context) {
            schema::initialize(&tx, g.tip(), network, ctx.parent_mtp)?;
            if buffered {
                require(tx.execute("UPDATE meta SET coins_synced = 0 WHERE id = 1", [])? == 1)?;
            }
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
        let check: String = tx.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        require(check == "ok")?;
        let m = schema::meta(&tx)?;
        require((m.boot == 0) == fresh)?;
        require(m.network == network)?;
        require(m.coins_synced == !(fresh && buffered))?;
        if !fresh && m.network.is_some() {
            native_stage::discard(&tx, m)?;
        }
        let image = load(&tx, m)?;
        let boot = m.boot.checked_add(1).ok_or(sc::Fault::Overflow)?;
        require(tx.execute("UPDATE meta SET boot=?1 WHERE id=1", [boot.to_be_bytes()])? == 1)?;
        // An abandoned private delta can never be resumed from its digest alone.
        tx.execute("DELETE FROM staging", [])?;
        tx.commit().map_err(|_| StoreError::Uncertain)?;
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
        let commit = || {
            let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            if self.gate.has_wal_pressure() || self.wal_len() >= self.wal_ceiling_bytes {
                self.maintain_wal(&db);
                if is_new_reservation && self.wal_len() >= self.wal_ceiling_bytes {
                    return Err(sc::Fault::Busy.into());
                }
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let skip_coins = self.coin_cache.is_some();
            let cache_guard = if let (Some(cache), sc::Write::Extend(p)) =
                (&self.coin_cache, &write)
                && p.payload().branch.is_none()
            {
                Some(cache.write().map_err(|_| StoreError::Uncertain)?)
            } else {
                None
            };
            let result = schema::meta(&tx).and_then(|m| {
                let synced_ok = if skip_coins {
                    let dirty_clean = match (&cache_guard, &self.coin_cache) {
                        (Some(guard), _) => guard.dirty_len() == 0,
                        (None, Some(cache)) => {
                            cache.read().map(|g| g.dirty_len() == 0).unwrap_or(false)
                        }
                        (None, None) => true,
                    };
                    !m.coins_synced || dirty_clean
                } else {
                    m.coins_synced
                };
                require(m.boot == self.boot && m.network == self.network && synced_ok)?;
                let res = commit::execute(&tx, m, &write, skip_coins)?;
                let prepared =
                    if let (Some(guard), sc::Write::Extend(p)) = (cache_guard.as_ref(), &write) {
                        require(guard.generation() == m.generation)?;
                        let next_gen = match &res {
                            sc::ResultKind::Terminal(o) => o.generation,
                            _ => return Err(sc::Fault::Corrupt.into()),
                        };
                        Some((guard.prepare_changes(&p.payload().changes)?, next_gen))
                    } else {
                        None
                    };
                // A buffered Extend dirties the cache; fail closed in the same tx.
                if let Some((prep, _)) = &prepared
                    && !prep.is_empty()
                {
                    require(tx.execute("UPDATE meta SET coins_synced = 0 WHERE id = 1", [])? == 1)?;
                }
                Ok((res, prepared))
            });
            match result {
                Ok((result, prepared)) => {
                    tx.commit().map_err(|_| StoreError::Uncertain)?;
                    if let (Some(mut guard), Some((prepared, next_gen))) = (cache_guard, prepared) {
                        guard.apply_prepared(prepared, next_gen);
                    }
                    self.maintain_wal(&db);
                    Ok(sc::Receipt { ticket, result })
                }
                Err(error) => {
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;
                    if matches!(write, sc::Write::Extend(_)) {
                        Err(StoreError::RolledBack(Box::new(error)))
                    } else {
                        Err(error)
                    }
                }
            }
        };
        if matches!(write, sc::Write::Prune(_)) {
            self.gate.pruning(commit)
        } else {
            self.gate.writer(commit)
        }
    }

    /// Final flush: checkpoint dirty deltas, then drop the warm cache (write-through mode).
    pub fn flush_coins(&mut self) -> Result<()> {
        self.checkpoint_coins()?;
        self.coin_cache = None;
        Ok(())
    }

    pub fn checkpoint_coins(&mut self) -> Result<()> {
        let Some(cache_arc) = self.coin_cache.as_ref() else {
            return self.gate.check();
        };
        let cache_arc = Arc::clone(cache_arc);
        let mut started = false;
        let result = self.gate.pruning(|| {
            const BATCH_ROWS: usize = 65_536;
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
            if m.coins_synced {
                started = true;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                require(tx.execute("UPDATE meta SET coins_synced = 0 WHERE id = 1", [])? == 1)?;
                tx.commit().map_err(|_| StoreError::Uncertain)?;
            }
            let ns = m.namespace.to_be_bytes();
            for shard in 0..cache::SHARDS {
                let shard_entries = cache.take_dirty_shard(shard);
                if shard_entries.is_empty() {
                    continue;
                }
                started = true;
                for chunk in shard_entries.chunks(BATCH_ROWS) {
                    if self.wal_len() >= self.wal_soft_bytes {
                        self.truncate_wal_strict(&db)?;
                    }
                    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    {
                        let mut ins = tx.prepare_cached(
                            "INSERT OR REPLACE INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)",
                        )?;
                        let mut del =
                            tx.prepare_cached("DELETE FROM coins WHERE namespace = ?1 AND k = ?2")?;
                        for (k, v) in chunk {
                            match v {
                                Some(v) => require(
                                    ins.execute(params![
                                        ns.as_slice(),
                                        k.as_slice(),
                                        v.as_slice()
                                    ])? == 1,
                                )?,
                                None => require(
                                    del.execute(params![ns.as_slice(), k.as_slice()])? <= 1,
                                )?,
                            }
                        }
                    }
                    tx.commit().map_err(|_| StoreError::Uncertain)?;
                    if self.wal_len() >= self.wal_soft_bytes {
                        self.truncate_wal_strict(&db)?;
                    }
                }
            }
            started = true;
            self.truncate_wal_strict(&db)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let post = schema::meta(&tx)?;
            require(
                post.boot == self.boot
                    && post.network == self.network
                    && post.generation == m.generation
                    && post.tip == m.tip
                    && !post.coins_synced,
            )?;
            require(tx.execute("UPDATE meta SET coins_synced = 1 WHERE id = 1", [])? == 1)?;
            tx.commit().map_err(|_| StoreError::Uncertain)?;
            self.truncate_wal_strict(&db)?;
            self.gate.set_wal_pressure(false);
            Ok(())
        });
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                if started || matches!(err, StoreError::Uncertain) {
                    self.gate.fence();
                }
                Err(err)
            }
        }
    }

    fn truncate_wal_strict(&self, db: &Connection) -> Result<()> {
        let (busy, log, ckpt): (i64, i64, i64) = db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|_| StoreError::Uncertain)?;
        if busy != 0 || log < 0 || ckpt != log || self.wal_len() >= self.wal_ceiling_bytes {
            return Err(StoreError::Uncertain);
        }
        self.gate.set_wal_pressure(false);
        Ok(())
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

    /// Non-blocking check before reserving a new write: attempts WAL truncation if readers are
    /// idle and reports whether the WAL is still at or above the hard write ceiling.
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

    // Must run under gate.writer() with writer locked so no new reader pin can race active_readers().
    // Never blocks on active readers so owner-thread calls stay within subcoind's watchdog budget.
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

    // Non-blocking recovery under the standard gate -> writer lock order once readers have drained.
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
