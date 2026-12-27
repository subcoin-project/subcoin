//! Restore the committed history before normal branch validation (any network).
use super::{Admission, Fault, ReadErr, Replay, Result, btc, db, sc, validate_branch};

pub struct DeepPlan {
    boot: u64,
    generation: u64,
    tip: sc::Tip,
    sequence: u64,
    hashes: Vec<btc::Hash>,
}

pub struct DeepBatch {
    plan: DeepPlan,
    bodies: Vec<Vec<u8>>,
}

impl DeepPlan {
    /// No pin or writer lock survives the call that created this plan.
    pub fn fetch(
        self,
        mut read: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    ) -> Result<DeepBatch> {
        let mut bodies = Vec::with_capacity(self.hashes.len());
        let mut remaining = 32 * 1024 * 1024usize;
        for (i, &hash) in self.hashes.iter().enumerate() {
            let body = read(i as u32 + 1, hash)?;
            if !(81..=4_000_000).contains(&body.len())
                || btc::Crypto::sha256d(&subcoin_crypto::Sha256d, &body[..80]) != hash
            {
                return Err("wrong recovery block".into());
            }
            remaining = remaining
                .checked_sub(body.capacity())
                .ok_or("history byte limit")?;
            bodies.push(body);
        }
        Ok(DeepBatch { plan: self, bodies })
    }
}

impl Replay {
    /// `Some` when `parent` is on the active chain strictly below the prune floor.
    pub fn missing_history(&self, parent: btc::Hash) -> Result<Option<db::MissingHistoryRange>> {
        let (tip, generation) = self.position()?;
        self.store
            .missing_history_for_parent(tip, generation, parent)
            .map_err(|e| format!("missing history: {e}").into())
    }

    /// The first header's parent must be an active locator below the prune floor.
    pub fn deep_plan(&mut self, parent: btc::Hash) -> Result<Option<DeepPlan>> {
        let (tip, generation) = self.position()?;
        if parent == tip.hash {
            return Ok(None);
        }
        let prefix = self
            .store
            .deep_prefix(tip, generation, parent)
            .map_err(|e| self.fence(format!("history plan: {e}")))?;
        Ok(prefix.map(|(sequence, hashes)| DeepPlan {
            boot: self.boot,
            generation,
            tip,
            sequence,
            hashes,
        }))
    }

    /// Restoring local data must not advance the active generation, tip or journal.
    pub fn restore_deep(&mut self, batch: DeepBatch, now: u64) -> Result<Admission<()>> {
        let DeepBatch { plan, bodies } = batch;
        if (plan.tip, plan.generation) != self.position()? || plan.boot != self.boot {
            return Ok(Admission::Refused("stale history".into()));
        }
        let result = self.store.rehydrate(
            &self.crypto,
            self.direct.parent(),
            (plan.generation, plan.sequence),
            now,
            bodies,
            |view, lineage, anchor, raw| {
                validate_branch(&self.crypto, view, lineage, anchor, raw).map_err(|e| {
                    db::StoreError::Fault(match e {
                        ReadErr::Local(_) => Fault::Unavailable,
                        ReadErr::Host(_) => Fault::Corrupt,
                        ReadErr::Busy(_) => Fault::Busy,
                    })
                })
            },
        );
        match result {
            Ok(()) => Ok(Admission::Accepted(())),
            Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
                Ok(Admission::Busy("history busy".into()))
            }
            Err(db::StoreError::Fault(Fault::Unavailable | Fault::Stale)) => {
                Ok(Admission::Refused("unavailable history".into()))
            }
            Err(e) => Err(self.fence(format!("history restore: {e}"))),
        }
    }

    /// Chunked, bounded streaming rehydration of pruned blocks `1..=floor`
    /// via `Store::rehydrate_streaming` (Mainnet and Regtest). No single
    /// giant WAL transaction; the active tip/generation do not advance.
    pub fn restore_streaming(
        &mut self,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        now: u64,
    ) -> Result<Admission<()>> {
        let (tip, generation) = self.position()?;
        if self
            .store
            .current_floor()
            .map_err(|e| self.fence(format!("floor: {e}")))?
            == 0
        {
            return Ok(Admission::Accepted(()));
        }
        let network = self.direct.parent().context(0).network;
        let genesis_hash = btc::Crypto::sha256d(
            &self.crypto,
            &sc::lineage::Lineage::genesis_bytes(network)[..80],
        );
        let Some(range) = self
            .store
            .missing_history_for_parent(tip, generation, genesis_hash)
            .map_err(|e| self.fence(format!("missing history: {e}")))?
        else {
            return Err(self.fence("streaming restore: no pruned floor"));
        };
        let result = self.store.rehydrate_streaming(
            &self.crypto,
            self.direct.parent(),
            (generation, range.seq),
            now,
            move |h, hash| fetch(h, hash).map_err(|_| db::StoreError::Fault(Fault::Unavailable)),
            |view, lineage, anchor, raw| {
                validate_branch(&self.crypto, view, lineage, anchor, raw).map_err(|e| {
                    db::StoreError::Fault(match e {
                        ReadErr::Local(_) => Fault::Unavailable,
                        ReadErr::Host(_) => Fault::Corrupt,
                        ReadErr::Busy(_) => Fault::Busy,
                    })
                })
            },
        );
        match result {
            Ok(()) => Ok(Admission::Accepted(())),
            Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
                Ok(Admission::Busy("history busy".into()))
            }
            Err(db::StoreError::Fault(Fault::Unavailable | Fault::Stale)) => {
                Ok(Admission::Refused("unavailable history".into()))
            }
            Err(e) => Err(self.fence(format!("history restore: {e}"))),
        }
    }
}
