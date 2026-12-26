//! Owned, single-use work. Only Replay may publish a checked result.
use super::{Arc, Fault, ReadErr, ReadFailure, ScriptVerifier, btc, db, sc, validate_branch};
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
            Some(hash) if hash != prev_tip.hash => self
                .store
                .with_branch(crypto, prev_tip, anchor, hash, |view, lineage| {
                    let ext = validate_branch(crypto, view, lineage, anchor, raw)?;
                    view.check_candidate(ext.next().tip())
                        .map_err(|e| match e {
                            db::StoreError::Fault(Fault::Unavailable) => {
                                ReadErr::Local(format!("branch unavailable: {e}"))
                            }
                            _ => ReadErr::Host(format!("retention check: {e}")),
                        })?;
                    Ok(ext)
                })
                .map_err(|e| match e {
                    db::StoreError::Fault(
                        Fault::Unsupported | Fault::Unavailable | Fault::Expired | Fault::Busy,
                    ) => ReadErr::Local(format!("branch unavailable: {e}")),
                    _ => ReadErr::Host(format!("branch: {e}")),
                })
                .and_then(|(result, path)| result.map(|ext| (ext, Some(path)))),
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
        db::StoreError::Fault(Fault::Busy) => ReadErr::Local(format!("pin busy: {e}")),
        _ => ReadErr::Host(format!("pin: {e:?}")),
    })?;
    let coins = snap
        .coins(cid, probe.keys())
        .map_err(|e| ReadErr::Host(format!("coins: {e:?}")))?;
    let await_mtp = match probe.coins(cid, coins) {
        Ok(next) => next,
        Err(error) => {
            snap.cancel()
                .map_err(|e| ReadErr::Host(format!("coin snapshot: {e:?}")))?;
            return Err(ReadErr::Local(format!("admission: {error:?}")));
        }
    };
    let mid = await_mtp.id();
    let mtps = snap
        .mtps(mid, await_mtp.heights())
        .map_err(|e| ReadErr::Host(format!("mtps: {e:?}")))?;
    await_mtp
        .complete(crypto, mid, mtps)
        .map_err(|e| ReadErr::Local(format!("admission: {e:?}")))
}
