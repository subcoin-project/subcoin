//! Refill pruned regtest bodies without publishing a chain change.
use crate::{
    HistoricalReads, Result, Store, StoreError, btc, history, prune, recover, require, restore, sc,
    schema,
};
use btc::flags::Network;
use rusqlite::{TransactionBehavior, params};
use sc::{
    Fault,
    extension::{Anchor, Extension},
    lineage::Lineage,
};

impl Store {
    /// The active locator names a fork. A parent at the floor needs only retained undo.
    pub fn deep_prefix(
        &self,
        tip: sc::Tip,
        generation: u64,
        parent: btc::Hash,
    ) -> Result<Option<(u64, Vec<btc::Hash>)>> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(
                m.boot == self.boot
                    && m.network == Some(Network::Regtest)
                    && self.network == m.network,
            )?;
            if (m.tip, m.generation) != (tip, generation) {
                return Err(Fault::Stale.into());
            }
            let floor = prune::floor(&db)?;
            if floor == 0 || floor as usize > sc::staging::MAX_STEPS {
                return Ok(None);
            }
            let missing: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM active WHERE hash=?1 AND height<?2)",
                params![parent, floor],
                |r| r.get(0),
            )?;
            if !missing {
                return Ok(None);
            }
            let mut read = db
                .prepare("SELECT hash FROM active WHERE height BETWEEN 1 AND ?1 ORDER BY height")?;
            let hashes = read
                .query_map([floor], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            require(hashes.len() == floor as usize)?;
            Ok(Some((m.seq, hashes)))
        })
    }

    /// The caller prefetches the entire bounded prefix outside the exclusive gate.
    /// Recheck both generation and sequence because pruning does not change generation.
    pub fn rehydrate(
        &self,
        crypto: &impl btc::Crypto,
        active: &Lineage,
        revision: (u64, u64),
        now: u64,
        bodies: Vec<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<()> {
        let network = Network::Regtest;
        require(self.network == Some(network) && active.context(now).network == network)?;
        let genesis = Lineage::genesis(crypto, network, Lineage::genesis_bytes(network))
            .map_err(|_| Fault::Corrupt)?;
        self.gate.pruning(|| {
            let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            if !db.is_autocommit() {
                return Err(StoreError::Uncertain);
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = schema::meta(&tx).and_then(|m| {
                require(m.boot == self.boot && m.network == self.network)?;
                if (m.generation, m.seq) != revision || active.tip() != m.tip {
                    return Err(Fault::Stale.into());
                }
                let floor = prune::floor(&tx)?;
                if bodies.is_empty()
                    || bodies.len() != floor as usize
                    || bodies.len() > sc::staging::MAX_STEPS
                {
                    return Err(Fault::Unavailable.into());
                }
                let journal = recover::journal(&tx, m)?;
                if journal.pending.is_some() {
                    return Err(Fault::Busy.into());
                }
                let mut blocks = bodies.into_iter();
                restore::prefix(&tx, m, &genesis, crypto, now, &mut validate, &mut |_, _| {
                    blocks.next().ok_or(Fault::Unavailable.into())
                })?;
                require(blocks.next().is_none() && prune::floor(&tx)? == 0)?;
                prune::check(&tx, m)?;
                // As on cold open, audit all admissions and compare the active index and coin set.
                let audited =
                    history::audit_branches(&tx, m, &genesis, crypto, now, &mut validate, journal)
                        .map_err(|e| match e {
                            StoreError::Fault(Fault::Unavailable) => {
                                StoreError::Fault(Fault::Corrupt)
                            }
                            other => other,
                        })?;
                require(&audited.lineage == active && audited.generation == m.generation)
            });
            match result {
                Ok(()) => tx.commit().map_err(|_| StoreError::Uncertain),
                Err(error) => {
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;
                    Err(error)
                }
            }
        })
    }
}
