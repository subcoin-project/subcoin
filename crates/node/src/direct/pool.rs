//! Owned, single-use work. Only Replay may publish a checked result.
use super::{
    Arc, Fault, ReadErr, ReadFailure, ScriptVerifier, btc, complete_materialized, db,
    materialize_branch, sc,
};
use sc::native_query::{ReadPlan, SnapshotReply};

pub struct Snapshot {
    pub(super) store: Arc<db::Store>,
    pub(super) plan: ReadPlan,
    pub(super) pin: db::NativePin,
}

pub struct SnapshotResult {
    pub(super) store: Arc<db::Store>,
    pub(super) plan: ReadPlan,
    pub(super) read: std::result::Result<SnapshotReply, ReadFailure>,
}

impl Snapshot {
    pub fn read(self) -> SnapshotResult {
        let read = self.pin.read(&self.plan);
        SnapshotResult {
            store: self.store,
            plan: self.plan,
            read,
        }
    }
}

#[must_use = "complete validation before starting another publication"]
pub struct Validation {
    pub(super) store: Arc<db::Store>,
    pub(super) anchor: sc::extension::Anchor,
    pub(super) lineage: sc::lineage::Lineage,
    pub(super) raw: Vec<u8>,
}

pub struct Checked {
    pub(super) job: Validation,
    pub(super) validated:
        std::result::Result<(sc::extension::Extension, Option<sc::append::Branch>), ReadErr>,
}

impl Validation {
    pub fn verify(self, crypto: &ScriptVerifier) -> Checked {
        let anchor = self.anchor;
        let raw = self.raw.as_slice();
        let prev_tip = self.lineage.tip();
        let parent = raw.get(4..36).and_then(|b| btc::Hash::try_from(b).ok());
        let validated = match parent {
            Some(hash) if hash != prev_tip.hash => {
                // Snapshot lease: materialize only (start, coins, probe.coins, MTPs)
                // and return owned data; `with_branch` releases the snapshot with
                // checked rollback before Script verification below.
                let branch_result = self
                    .store
                    .with_branch(crypto, prev_tip, anchor, hash, |view, lineage| {
                        let material = materialize_branch(crypto, view, lineage, anchor, raw)?;
                        let header: [u8; 80] = raw
                            .get(..80)
                            .and_then(|h| h.try_into().ok())
                            .ok_or_else(|| ReadErr::Local("branch: short header".into()))?;
                        let child = lineage
                            .advance(crypto, &header, anchor.now)
                            .map_err(|e| ReadErr::Local(format!("admission: {e:?}")))?
                            .tip();
                        view.check_candidate(child).map_err(|e| match e {
                            db::StoreError::Fault(Fault::Unavailable) => {
                                ReadErr::Local(format!("branch unavailable: {e}"))
                            }
                            _ => ReadErr::Host(format!("retention check: {e}")),
                        })?;
                        Ok(material)
                    })
                    .map_err(|e| match e {
                        db::StoreError::Fault(Fault::Expired) => {
                            ReadErr::Busy("snapshot expired".into())
                        }
                        db::StoreError::Fault(Fault::Busy) => ReadErr::Busy("snapshot busy".into()),
                        db::StoreError::Uncertain
                        | db::StoreError::Fault(Fault::Corrupt | Fault::Fenced) => {
                            ReadErr::Host(format!("branch: {e}"))
                        }
                        db::StoreError::Fault(Fault::Unsupported | Fault::Unavailable) => {
                            ReadErr::Local(format!("branch unavailable: {e}"))
                        }
                        e => ReadErr::Host(format!("branch: {e}")),
                    });
                let (material, path) = match branch_result {
                    Ok(v) => v,
                    Err(e) => {
                        return Checked {
                            job: self,
                            validated: Err(e),
                        };
                    }
                };
                let (parent_lineage, coins, times) = match material {
                    Ok(m) => m,
                    Err(e) => {
                        return Checked {
                            job: self,
                            validated: Err(e),
                        };
                    }
                };
                // Full Script verification outside the snapshot lease.
                complete_materialized(crypto, &parent_lineage, anchor, raw, coins, times)
                    .map(|ext| (ext, Some(path)))
            }
            _ => validate(crypto, &self.store, &self.lineage, anchor, raw).map(|ext| (ext, None)),
        };
        Checked {
            job: self,
            validated,
        }
    }
}

pub(super) fn validate(
    crypto: &ScriptVerifier,
    store: &db::Store,
    parent: &sc::lineage::Lineage,
    anchor: sc::extension::Anchor,
    raw: &[u8],
) -> std::result::Result<sc::extension::Extension, ReadErr> {
    let probe = sc::extension::start(crypto, parent, anchor, raw)
        .map_err(|e| ReadErr::Local(format!("admission: {e:?}")))?;
    let cid = probe.id();
    let mut snap = store.pin_extension(cid).map_err(|e| match e {
        db::StoreError::Fault(Fault::Busy) => ReadErr::Busy(format!("pin busy: {e}")),
        db::StoreError::Fault(Fault::Expired) => ReadErr::Busy("snapshot expired".into()),
        _ => ReadErr::Host(format!("pin: {e:?}")),
    })?;
    let coins = match snap.coins(cid, probe.keys()) {
        Ok(coins) => coins,
        Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
            snap.cancel()
                .map_err(|e| ReadErr::Host(format!("coin snapshot: {e:?}")))?;
            return Err(ReadErr::Busy("snapshot expired".into()));
        }
        Err(e) => return Err(ReadErr::Host(format!("coins: {e:?}"))),
    };
    let await_mtp = match probe.coins(cid, coins) {
        Ok(next) => next,
        Err(error) => {
            snap.cancel()
                .map_err(|e| ReadErr::Host(format!("coin snapshot: {e:?}")))?;
            return Err(ReadErr::Local(format!("admission: {error:?}")));
        }
    };
    let mid = await_mtp.id();
    let mtps = match snap.mtps(mid, await_mtp.heights()) {
        Ok(mtps) => mtps,
        Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
            return Err(ReadErr::Busy("snapshot expired".into()));
        }
        Err(e) => return Err(ReadErr::Host(format!("mtps: {e:?}"))),
    };
    await_mtp
        .complete(crypto, mid, mtps)
        .map_err(|e| ReadErr::Local(format!("admission: {e:?}")))
}
