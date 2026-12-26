//! Private regtest only. Restore the committed history before normal branch validation.
use super::{Admission, Fault, ReadErr, Replay, Result, btc, db, sc, validate_branch};
use btc::flags::Network;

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
    /// The first header's parent must be an active locator below the prune floor.
    pub fn deep_plan(&mut self, parent: btc::Hash) -> Result<Option<DeepPlan>> {
        let (tip, generation) = self.position()?;
        if parent == tip.hash || self.direct.parent().context(0).network != Network::Regtest {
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
                    })
                })
            },
        );
        match result {
            Ok(()) => Ok(Admission::Accepted(())),
            Err(db::StoreError::Fault(Fault::Unavailable | Fault::Stale | Fault::Busy)) => {
                Ok(Admission::Refused("unavailable history".into()))
            }
            Err(e) => Err(self.fence(format!("history restore: {e}"))),
        }
    }
}
