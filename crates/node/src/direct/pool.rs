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

/// Owned, single-use cross-block direct-extension batch validation job.
#[must_use = "complete batch validation before starting another publication"]
pub struct BatchValidation {
    pub(super) store: Arc<db::Store>,
    pub(super) anchor: sc::extension::Anchor,
    pub(super) lineage: sc::lineage::Lineage,
    pub(super) raws: Vec<Vec<u8>>,
}

/// Result of `BatchValidation::verify`: longest valid contiguous prefix plus first error (if any).
pub struct CheckedBatch {
    pub(super) job: BatchValidation,
    pub(super) extensions: Vec<sc::extension::Extension>,
    pub(super) failed: Option<(usize, ReadErr)>,
}

struct DirectPinView<'a> {
    pin: &'a db::DirectReadPin,
    host_err: std::cell::RefCell<Option<ReadErr>>,
}

impl<'a> DirectPinView<'a> {
    fn new(pin: &'a db::DirectReadPin) -> Self {
        Self {
            pin,
            host_err: std::cell::RefCell::new(None),
        }
    }

    fn record_err(&self, e: db::StoreError) -> btc::Error {
        match e {
            db::StoreError::Fault(Fault::Busy | Fault::Expired) => {
                *self.host_err.borrow_mut() = Some(ReadErr::Busy(format!("direct pin: {e:?}")));
                btc::Error::Deferred("snapshot-expired")
            }
            other => {
                *self.host_err.borrow_mut() = Some(ReadErr::Host(format!("direct pin: {other:?}")));
                btc::Error::Unsupported("direct-pin-host")
            }
        }
    }
}

impl subcoin_consensus::native::UtxoView for DirectPinView<'_> {
    fn coin(&self, key: &btc::OutPoint) -> std::result::Result<Option<btc::Coin>, btc::Error> {
        self.pin.coin(key).map_err(|e| self.record_err(e))
    }

    fn mtp(&self, height: u32) -> std::result::Result<u32, btc::Error> {
        self.pin.mtp(height).map_err(|e| self.record_err(e))
    }
}

impl BatchValidation {
    pub fn verify(self, crypto: &ScriptVerifier) -> CheckedBatch {
        let slices: Vec<&[u8]> = self.raws.iter().map(Vec::as_slice).collect();
        let network = self.lineage.context(self.anchor.now).network;
        type PrecheckItem<'a> = std::result::Result<
            (subcoin_consensus::precheck::Block<'a>, btc::Hash),
            subcoin_consensus::precheck::PrecheckError,
        >;
        let prechecked: Vec<PrecheckItem<'_>> = if slices.len() >= 2 {
            let workers = std::thread::available_parallelism()
                .map_or(8, |n| n.get().clamp(1, 16))
                .min(slices.len());
            let next = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<PrecheckItem<'_>>>> = (0..slices.len())
                .map(|_| std::sync::Mutex::new(None))
                .collect();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let next = &next;
                    let slices = &slices;
                    let slots = &slots;
                    s.spawn(move || {
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= slices.len() {
                                break;
                            }
                            let raw = slices[i];
                            let res =
                                subcoin_consensus::precheck::Block::check(crypto, raw, network)
                                    .map(|b| (b, btc::Crypto::sha256d(crypto, raw)));
                            *slots[i].lock().unwrap_or_else(|p| p.into_inner()) = Some(res);
                        }
                    });
                }
            });
            slots
                .into_iter()
                .map(|m| {
                    m.into_inner()
                        .unwrap_or_else(|p| p.into_inner())
                        .expect("every batch slot populated")
                })
                .collect()
        } else {
            slices
                .iter()
                .map(|&raw| {
                    subcoin_consensus::precheck::Block::check(crypto, raw, network)
                        .map(|b| (b, btc::Crypto::sha256d(crypto, raw)))
                })
                .collect()
        };

        // Acquire the 5-second snapshot lease ONLY for UTXO/MTP lookup scanning,
        // then release it before CPU-bound parallel script verification.
        let pin = match self
            .store
            .pin_direct(self.lineage.tip(), self.anchor.generation)
        {
            Ok(pin) => pin,
            Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
                return CheckedBatch {
                    job: self,
                    extensions: Vec::new(),
                    failed: Some((0, ReadErr::Busy("direct batch pin busy".into()))),
                };
            }
            Err(e) => {
                return CheckedBatch {
                    job: self,
                    extensions: Vec::new(),
                    failed: Some((0, ReadErr::Host(format!("direct batch pin: {e:?}")))),
                };
            }
        };
        let view = DirectPinView::new(&pin);
        let prepared_res = sc::extension::prepare_batch_prechecked(
            crypto,
            &self.lineage,
            self.anchor,
            &prechecked,
            &view,
        );
        let host_err = view.host_err.into_inner();
        let release_res = pin.finish();
        if let Err(e) = release_res {
            let err = match e {
                db::StoreError::Fault(Fault::Busy | Fault::Expired) => {
                    ReadErr::Busy("direct batch snapshot expired".into())
                }
                _ => ReadErr::Host(format!("direct batch pin finish: {e:?}")),
            };
            return CheckedBatch {
                job: self,
                extensions: Vec::new(),
                failed: Some((0, err)),
            };
        }
        if let Some(err) = host_err {
            return CheckedBatch {
                job: self,
                extensions: Vec::new(),
                failed: Some((0, err)),
            };
        }
        let prepared = match prepared_res {
            Ok(p) => p,
            Err(e) => {
                return CheckedBatch {
                    job: self,
                    extensions: Vec::new(),
                    failed: Some((0, ReadErr::Local(format!("admission: {e:?}")))),
                };
            }
        };
        let res = prepared.verify_scripts(crypto);
        let extensions = res.extensions;
        let failed = res.failed.map(|(idx, e)| {
            let re = match e {
                subcoin_consensus::precheck::PrecheckError::Deferred(msg) => {
                    ReadErr::Busy(format!("admission deferred: {msg}"))
                }
                other => ReadErr::Local(format!("admission: {other:?}")),
            };
            (idx, re)
        });
        drop(prechecked);
        CheckedBatch {
            job: self,
            extensions,
            failed,
        }
    }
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
