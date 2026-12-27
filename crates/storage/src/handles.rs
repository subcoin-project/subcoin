use crate::{
    MAX_POOLED_READERS, Meta, Result, Store, StoreError,
    barrier::{Gate, Lease},
    btc, cache, codec, read, require, sc, schema, utxo,
};
use rusqlite::{Connection, OptionalExtension, params};
use sc::extension::{RequestId, Step};
use std::{
    sync::{Arc, Mutex, RwLock, Weak},
    time::Instant,
};

mod body;

pub(crate) struct Pin {
    db: Option<Connection>,
    readers: Weak<Mutex<Vec<Connection>>>,
    coin_cache: Option<Arc<RwLock<cache::CoinCache>>>,
    gate: Arc<Gate>,
    // The lease must outlive the read transaction/read-mark and any unpooled connection cleanup.
    _lease: Lease,
    meta: Meta,
    clock: Instant,
    start_ms: u64,
}

impl Pin {
    pub(crate) fn db(&self) -> &Connection {
        self.db.as_ref().expect("pin connection live until drop")
    }

    pub(crate) fn check(&self) -> Result<()> {
        self.gate.check()?;
        if self.clock.elapsed().as_millis() >= u128::from(self.start_ms) + 5000 {
            return Err(sc::Fault::Expired.into());
        }
        Ok(())
    }

    fn release(&self) -> Result<()> {
        let Some(db) = self.db.as_ref() else {
            return Ok(());
        };
        if !db.is_autocommit() && db.execute_batch("ROLLBACK").is_err() {
            self.gate.fence();
            return Err(StoreError::Uncertain);
        }
        Ok(())
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        let ok = self.release().is_ok();
        // Return clean autocommit reader before _lease drops so active_readers()==0 has no read-mark.
        if let Some(db) = self.db.take()
            && ok
            && db.is_autocommit()
            && self.gate.check().is_ok()
            && let Some(readers) = self.readers.upgrade()
            && let Ok(mut pool) = readers.lock()
            && pool.len() < MAX_POOLED_READERS
        {
            pool.push(db);
        }
    }
}

pub struct SnapshotHandle {
    pin: Pin,
    plan: sc::QueryPlan,
}

pub struct ValidationHandle {
    pin: Pin,
    plan: sc::ReadPlan,
}

fn native_fault(error: StoreError) -> sc::Fault {
    match error {
        StoreError::Fault(f) => f,
        StoreError::Uncertain => sc::Fault::Fenced,
        StoreError::Sql(e)
            if matches!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ) =>
        {
            sc::Fault::Busy
        }
        _ => sc::Fault::Unavailable,
    }
}

impl Store {
    pub(crate) fn snapshot(&self, validation: bool) -> Result<Pin> {
        if self.gate.has_wal_pressure() {
            self.clear_wal_pressure()?;
        }
        let ((db, meta, start_ms), lease) = self.gate.pin(validation, || {
            let pooled = self
                .readers
                .lock()
                .ok()
                .and_then(|mut pool| pool.pop())
                .filter(Connection::is_autocommit);
            let db = match pooled {
                Some(db) => db,
                None => schema::connect(&self.path, false, true)?,
            };
            db.execute_batch("BEGIN")?;
            let start_ms = self.now_ms();
            let meta = schema::meta(&db)?;
            let synced_ok = match &self.coin_cache {
                Some(cache) => cache
                    .read()
                    .map(|g| !meta.coins_synced || g.dirty_len() == 0)
                    .unwrap_or(false),
                None => meta.coins_synced,
            };
            if meta.boot != self.boot || meta.network != self.network || !synced_ok {
                return Err(sc::Fault::Stale.into());
            }
            Ok((db, meta, start_ms))
        })?;
        Ok(Pin {
            db: Some(db),
            readers: Arc::downgrade(&self.readers),
            coin_cache: self.coin_cache.as_ref().map(Arc::clone),
            meta,
            clock: self.clock,
            start_ms,
            gate: Arc::clone(&self.gate),
            _lease: lease,
        })
    }
    /// Capture the current WAL view before handing the query to a worker.
    pub fn pin_native(&self) -> std::result::Result<NativePin, sc::native_query::ReadFailure> {
        use sc::native_query::ReadFailure;
        let network = self
            .network
            .ok_or(ReadFailure::Before(sc::Fault::Corrupt))?;
        let pin = self
            .snapshot(false)
            .map_err(|e| ReadFailure::Before(native_fault(e)))?;
        Ok(NativePin { pin, network })
    }
    pub fn read_native(
        &self,
        plan: &sc::native_query::ReadPlan,
    ) -> std::result::Result<sc::native_query::SnapshotReply, sc::native_query::ReadFailure> {
        self.pin_native()?.read(plan)
    }
}

/// An owned native query lease. Moving it never reopens a snapshot or restarts its deadline.
pub struct NativePin {
    pin: Pin,
    network: btc::flags::Network,
}
impl NativePin {
    fn release(&self) -> std::result::Result<(), sc::native_query::ReadFailure> {
        let m = self.pin.meta;
        self.pin
            .release()
            .map_err(|_| sc::native_query::ReadFailure::Pinned {
                tip: m.tip,
                generation: m.generation,
                fault: sc::Fault::Fenced,
            })
    }

    /// Surface rollback failure when a queued request is cancelled without a read.
    pub fn cancel(self) -> std::result::Result<(), sc::native_query::ReadFailure> {
        self.release()
    }
    pub fn read(
        self,
        plan: &sc::native_query::ReadPlan,
    ) -> std::result::Result<sc::native_query::SnapshotReply, sc::native_query::ReadFailure> {
        use rusqlite::OptionalExtension;
        use sc::native_query::{Query, SnapshotReply, Value};
        let pin = &self.pin;
        let network = self.network;
        let m = pin.meta;
        let result = (|| -> Result<Value> {
            if (
                plan.boot(),
                Some(plan.network()),
                plan.generation(),
                plan.tip(),
            ) != (m.boot, m.network, m.generation, m.tip)
            {
                return Err(sc::Fault::Stale.into());
            }
            pin.check()?;
            let value = match plan.query() {
                Query::Tip => Value::Tip,
                Query::ActiveHash(height) => Value::ActiveHash(
                    read::header(pin.db(), m, height)?.ok_or(sc::Fault::Unavailable)?,
                ),
                Query::Coin(k) => {
                    let coin = if let Some(ref cache) = pin.coin_cache {
                        let guard = cache.read().map_err(|_| StoreError::Uncertain)?;
                        if guard.generation() != m.generation {
                            return Err(sc::Fault::Stale.into());
                        }
                        guard
                            .get(&codec::key_bytes(&k))
                            .map(utxo::parse_coin)
                            .transpose()?
                    } else {
                        read::raw_coin(pin.db(), m.namespace, &k)?
                            .as_deref()
                            .map(utxo::parse_coin)
                            .transpose()?
                    };
                    Value::Coin(coin)
                }
                Query::Header(h) => {
                    let raw = pin.db().query_row("SELECT a.height,substr(b.body,1,80) FROM active a LEFT JOIN blocks b ON b.hash=a.hash WHERE a.hash=?1",[h.as_slice()],|r| Ok((r.get::<_,u32>(0)?,r.get::<_,Option<Vec<u8>>>(1)?))).optional()?;
                    Value::Header(match raw {
                        None => None,
                        Some((0, _)) => Some(
                            sc::lineage::Lineage::genesis_bytes(plan.network())[..80]
                                .try_into()
                                .unwrap(),
                        ),
                        Some((_, Some(bytes))) => {
                            Some(bytes.try_into().map_err(|_| sc::Fault::Corrupt)?)
                        }
                        Some((_, None)) => return Err(sc::Fault::Unavailable.into()),
                    })
                }
            };
            Ok(value)
        })();
        // Release takes precedence even when the query failed. Pin::release fences the gate.
        self.release()?;
        let result = pin.check().and(result).map_err(native_fault);
        Ok(SnapshotReply {
            boot: m.boot,
            id: plan.id(),
            generation: m.generation,
            network,
            tip: m.tip,
            query: plan.query(),
            pinned_ms: pin.start_ms,
            result,
        })
    }
}

impl Store {
    pub fn pin(&self, plan: sc::QueryPlan) -> Result<SnapshotHandle> {
        require(self.network.is_none())?;
        let pin = self.snapshot(false)?;
        if (plan.boot(), plan.generation(), plan.tip())
            != (pin.meta.boot, pin.meta.generation, pin.meta.tip)
        {
            return Err(sc::Fault::Stale.into());
        }
        Ok(SnapshotHandle { pin, plan })
    }
    pub fn pin_validation(&self, plan: sc::ReadPlan) -> Result<ValidationHandle> {
        require(self.network.is_none())?;
        let pin = self.snapshot(true)?;
        let req = plan.need();
        if (req.boot, req.view.generation, req.view.active)
            != (pin.meta.boot, pin.meta.generation, pin.meta.tip.hash)
        {
            return Err(sc::Fault::Stale.into());
        }
        Ok(ValidationHandle { pin, plan })
    }
}

impl SnapshotHandle {
    pub fn finish(self) -> Result<(sc::QueryPlan, sc::SnapshotReply)> {
        let Self { pin, plan } = self;
        pin.check()?;
        let value = read::answer(pin.db(), pin.meta, plan.query())?;
        pin.release()?;
        pin.check()?;
        let reply = sc::SnapshotReply {
            boot: pin.meta.boot,
            id: plan.id(),
            generation: pin.meta.generation,
            tip: pin.meta.tip,
            rules: plan.rules(),
            query: plan.query().clone(),
            pinned_ms: pin.start_ms,
            result: Ok(value),
        };
        Ok((plan, reply))
    }
}

impl ValidationHandle {
    pub fn finish(self) -> Result<sc::ActiveRead> {
        let Self { pin, plan } = self;
        pin.check()?;
        let reply = read::validation(pin.db(), pin.meta, &plan)?;
        pin.release()?;
        pin.check()?;
        Ok(reply)
    }
}

/// Coins and ancestor times for one block share a single WAL snapshot.
pub struct BranchReads {
    pin: Pin,
    id: RequestId,
    read_coins: bool,
}
impl Store {
    pub fn has_block(&self, tip: sc::Tip, generation: u64, hash: btc::Hash) -> Result<bool> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(
                m.network.is_some()
                    && m.boot == self.boot
                    && m.network == self.network
                    && (m.tip, m.generation) == (tip, generation),
            )?;
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM blocks WHERE hash=?1)",
                [hash.as_slice()],
                |r| r.get(0),
            )?)
        })
    }

    pub fn with_branch<T>(
        &self,
        crypto: &impl btc::Crypto,
        base: sc::Tip,
        anchor: sc::extension::Anchor,
        parent: btc::Hash,
        read: impl FnOnce(&crate::HistoricalReads<'_>, &sc::lineage::Lineage) -> T,
    ) -> Result<(T, sc::append::Branch)> {
        if self.coin_cache.is_some() {
            return Err(sc::Fault::Unsupported.into());
        }
        let pin = self.snapshot(true)?;
        let result = (|| {
            let m = pin.meta;
            if (m.boot, m.generation, m.tip) != (anchor.boot, anchor.generation, base) {
                return Err(sc::Fault::Stale.into());
            }
            let fork = crate::fork::reconstruct(pin.db(), pin.db(), m, crypto, parent, anchor.now)?;
            pin.check()?;
            let view = crate::HistoricalReads {
                fork: Some(&fork),
                scratch: pin.db(),
                history: pin.db(),
                parent: fork.parent.tip().height,
                namespace: m.namespace,
            };
            let output = read(&view, &fork.parent);
            pin.check()?;
            Ok((output, fork.path))
        })();
        // A rollback failure must take precedence over an unavailable branch.
        pin.release()?;
        pin.gate.check()?;
        result
    }

    pub fn pin_extension(&self, id: RequestId) -> Result<BranchReads> {
        let pin = self.snapshot(true)?;
        let a = id.anchor();
        if id.step() != Step::Coins
            || Some(id.network()) != pin.meta.network
            || (a.boot, a.generation, id.parent())
                != (pin.meta.boot, pin.meta.generation, pin.meta.tip.hash)
        {
            return Err(sc::Fault::Stale.into());
        }
        Ok(BranchReads {
            pin,
            id,
            read_coins: false,
        })
    }
}

impl BranchReads {
    /// Finish a rejected probe before returning a recoverable block refusal.
    pub fn cancel(self) -> Result<()> {
        self.pin.release()?;
        self.pin.gate.check()
    }

    pub fn coins(
        &mut self,
        id: RequestId,
        keys: &[btc::OutPoint],
    ) -> Result<Vec<(btc::OutPoint, Option<btc::Coin>)>> {
        if self.read_coins || id != self.id {
            return Err(sc::Fault::Stale.into());
        }
        require(keys.len() <= 120_000 && keys.is_sorted_by(|a, b| a < b))?;
        self.pin.check()?;
        let mut reply = Vec::with_capacity(keys.len());
        let m = self.pin.meta;
        if let Some(ref cache) = self.pin.coin_cache {
            let guard = cache.read().map_err(|_| StoreError::Uncertain)?;
            if guard.generation() != m.generation {
                return Err(sc::Fault::Stale.into());
            }
            for (idx, key) in keys.iter().enumerate() {
                if (idx & 255) == 0 {
                    self.pin.check()?;
                }
                let raw_key = codec::key_bytes(key);
                let value = guard.get(&raw_key).map(utxo::parse_coin).transpose()?;
                require(value.as_ref().is_none_or(|c| c.height <= m.tip.height))?;
                reply.push((*key, value));
            }
        } else {
            let ns = m.namespace.to_be_bytes();
            let mut stmt = self
                .pin
                .db()
                .prepare_cached("SELECT v FROM coins WHERE namespace = ?1 AND k = ?2")?;
            for (idx, key) in keys.iter().enumerate() {
                if (idx & 63) == 0 {
                    self.pin.check()?;
                }
                let raw_key = codec::key_bytes(key);
                let value = stmt
                    .query_row(params![ns.as_slice(), raw_key.as_slice()], |row| {
                        Ok(utxo::parse_coin(row.get_ref(0)?.as_blob().map_err(
                            |_| {
                                rusqlite::Error::InvalidColumnType(
                                    0,
                                    "v".into(),
                                    rusqlite::types::Type::Blob,
                                )
                            },
                        )?))
                    })
                    .optional()?
                    .transpose()?;
                require(value.as_ref().is_none_or(|c| c.height <= m.tip.height))?;
                reply.push((*key, value));
            }
        }
        self.pin.check()?;
        self.read_coins = true;
        Ok(reply)
    }

    pub fn mtps(self, id: RequestId, heights: &[u32]) -> Result<Vec<(u32, u32)>> {
        let first = self.id;
        if !self.read_coins
            || id.step() != Step::Mtp
            || id.anchor() != first.anchor()
            || id.network() != first.network()
            || id.parent() != first.parent()
            || id.digest() != first.digest()
        {
            return Err(sc::Fault::Stale.into());
        }
        require(heights.len() <= 120_000 && heights.is_sorted_by(|a, b| a < b))?;
        let mut reply = Vec::with_capacity(heights.len());
        let mut q = self
            .pin
            .db()
            .prepare_cached("SELECT mtp FROM active WHERE height=?1")?;
        for &height in heights {
            self.pin.check()?;
            require(height <= self.pin.meta.tip.height)?;
            reply.push((height, q.query_row([height], |r| r.get(0))?));
        }
        drop(q);
        self.pin.release()?;
        self.pin.check()?;
        Ok(reply)
    }
}
