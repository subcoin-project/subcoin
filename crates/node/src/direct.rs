pub mod deep;
mod pool;
mod serve;

use crate::{NodeError, Result, btc, db, sc};
use std::{path::Path, sync::Arc};
use subcoin_crypto::ScriptVerifier;

pub use pool::{BatchValidation, Checked, CheckedBatch, Snapshot, SnapshotResult, Validation};
pub use sc::{
    Fault, Tip,
    native_query::{Answer, Query, ReadFailure, Value},
};

enum ReopenMode {
    Native,
    Buffered,
    Stream,
    Audit,
}

/// Pure in-memory headers-first validation cursor anchored to a verified parent [`sc::lineage::Lineage`].
///
/// Advances across multiple 2,000-header responses via `sc::headers::check`
/// without mutating chainstate or holding storage locks.
pub struct HeaderChain {
    crypto: ScriptVerifier,
    lineage: sc::lineage::Lineage,
}

impl HeaderChain {
    /// Validates and appends one contiguous header page, returning `(hash, height)` per header.
    pub fn advance(&mut self, headers: &[[u8; 80]], now: u64) -> Result<Vec<(btc::Hash, u32)>> {
        let batch = sc::headers::check(&self.crypto, &self.lineage, now, headers)
            .map_err(|e| format!("header batch: {e:?}"))?;
        let tips = batch.tips().iter().map(|t| (t.hash, t.height)).collect();
        self.lineage = batch.into_lineage();
        Ok(tips)
    }

    /// Current validated header tip summary.
    pub fn tip(&self) -> sc::Tip {
        self.lineage.tip()
    }

    /// True iff this header chain's cumulative work strictly exceeds `other`
    /// (high-limb-first, matching `subcoin_chainstate::work::greater`).
    pub fn beats_work(&self, other: [u64; 4]) -> bool {
        chainwork_greater(self.lineage.tip().work, other)
    }
}

/// High-limb-first comparison of 256-bit chainwork arrays (limb 3 is most significant).
pub fn chainwork_greater(a: [u64; 4], b: [u64; 4]) -> bool {
    [a[3], a[2], a[1], a[0]] > [b[3], b[2], b[1], b[0]]
}

/// Sole publication authority for this store.
pub struct Replay {
    crypto: ScriptVerifier,
    store: Arc<db::Store>,
    direct: sc::append::Direct,
    boot: u64,
    fenced: bool,
}

pub enum PruneStep {
    Idle,
    Deferred,
    Applied(Box<sc::Outcome>),
}

type History<'a> = dyn FnMut(u32, btc::Hash) -> Result<Vec<u8>> + 'a;

pub(crate) enum ReadErr {
    Local(String),
    Host(String),
    Busy(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchAdmission {
    pub committed: Vec<sc::Outcome>,
    pub failed: Option<(usize, Admission<()>)>,
    /// Uncommitted raw block bodies returned when `failed` is `Admission::Busy`,
    /// allowing callers to retry without cloning raw payloads up front.
    pub uncommitted_raws: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission<T> {
    Accepted(T),
    Refused(String),
    Busy(String),
    MissingHistory(db::MissingHistoryRange),
}

impl<T> Admission<T> {
    fn into_result(self) -> Result<T> {
        match self {
            Self::Accepted(value) => Ok(value),
            Self::Refused(reason) => Err(NodeError::Refused(reason)),
            Self::Busy(reason) => Err(NodeError::Refused(format!("busy: {reason}"))),
            Self::MissingHistory(range) => Err(NodeError::Refused(format!(
                "missing history below floor {} (fork height {})",
                range.floor, range.fork_height
            ))),
        }
    }
}

/// Snapshot-local work only: `start`, coin reads, `probe.coins`, MTP reads.
pub(crate) type MaterializedBranch = (
    sc::lineage::Lineage,
    Vec<(btc::OutPoint, Option<btc::Coin>)>,
    Vec<(u32, u32)>,
);

/// Returns owned material so the snapshot lease can release before Script
/// verification (`pending.complete`) runs outside `with_branch`.
pub(crate) fn materialize_branch(
    crypto: &ScriptVerifier,
    view: &db::HistoricalReads<'_>,
    parent: &sc::lineage::Lineage,
    anchor: sc::extension::Anchor,
    raw: &[u8],
) -> std::result::Result<MaterializedBranch, ReadErr> {
    let invalid = |e| ReadErr::Local(format!("admission: {e:?}"));
    let host = |e| ReadErr::Host(format!("branch read: {e:?}"));
    let probe = sc::extension::start(crypto, parent, anchor, raw).map_err(invalid)?;
    let id = probe.id();
    let coins: Vec<(btc::OutPoint, Option<btc::Coin>)> = probe
        .keys()
        .iter()
        .map(|k| view.coin(k).map(|v| (*k, v)))
        .collect::<std::result::Result<_, _>>()
        .map_err(host)?;
    let pending = probe.coins(id, coins.clone()).map_err(invalid)?;
    let times: Vec<(u32, u32)> = pending
        .heights()
        .iter()
        .map(|h| view.mtp(*h).map(|v| (*h, v)))
        .collect::<std::result::Result<_, _>>()
        .map_err(host)?;
    Ok((parent.clone(), coins, times))
}

/// Full Script verification (`pending.complete`) on materialized reads.
/// Must run outside any snapshot lease.
pub(crate) fn complete_materialized(
    crypto: &ScriptVerifier,
    parent: &sc::lineage::Lineage,
    anchor: sc::extension::Anchor,
    raw: &[u8],
    coins: Vec<(btc::OutPoint, Option<btc::Coin>)>,
    times: Vec<(u32, u32)>,
) -> std::result::Result<sc::extension::Extension, ReadErr> {
    let invalid = |e| ReadErr::Local(format!("admission: {e:?}"));
    let probe = sc::extension::start(crypto, parent, anchor, raw).map_err(invalid)?;
    let id = probe.id();
    let pending = probe.coins(id, coins).map_err(invalid)?;
    let mid = pending.id();
    pending.complete(crypto, mid, times).map_err(invalid)
}

fn validate_branch(
    crypto: &ScriptVerifier,
    view: &db::HistoricalReads<'_>,
    parent: &sc::lineage::Lineage,
    anchor: sc::extension::Anchor,
    raw: &[u8],
) -> std::result::Result<sc::extension::Extension, ReadErr> {
    let (parent, coins, times) = materialize_branch(crypto, view, parent, anchor, raw)?;
    complete_materialized(crypto, &parent, anchor, raw, coins, times)
}

/// Header-only cursor for an untrusted recovery peer. No publication authority.
pub struct RecoveryHeaders {
    crypto: ScriptVerifier,
    lineage: sc::lineage::Lineage,
}

impl RecoveryHeaders {
    pub fn for_network(network: btc::flags::Network) -> Result<Self> {
        let crypto = ScriptVerifier::new();
        let lineage = sc::lineage::Lineage::genesis(
            &crypto,
            network,
            sc::lineage::Lineage::genesis_bytes(network),
        )
        .map_err(|e| format!("genesis: {e:?}"))?;
        Ok(Self { crypto, lineage })
    }

    pub fn regtest() -> Result<Self> {
        Self::for_network(btc::flags::Network::Regtest)
    }

    pub fn mainnet() -> Result<Self> {
        Self::for_network(btc::flags::Network::Mainnet)
    }

    pub fn tip(&self) -> (btc::Hash, u32) {
        let tip = self.lineage.tip();
        (tip.hash, tip.height)
    }

    pub fn advance(&mut self, now: u64, raw: &[[u8; 80]]) -> Result<Vec<(btc::Hash, u32)>> {
        let batch = sc::headers::check(&self.crypto, &self.lineage, now, raw)
            .map_err(|e| format!("recovery headers: {e:?}"))?;
        let tips = batch.tips().iter().map(|t| (t.hash, t.height)).collect();
        self.lineage = batch.into_lineage();
        Ok(tips)
    }
}

impl Replay {
    pub fn query(&mut self, query: Query) -> std::result::Result<(Answer, btc::Hash), ReadFailure> {
        let snapshot = self.begin_query(query)?;
        self.complete_query(snapshot.read())
    }

    pub fn begin_query(&mut self, query: Query) -> std::result::Result<Snapshot, ReadFailure> {
        if self.fenced {
            return Err(ReadFailure::Before(Fault::Fenced));
        }
        let plan = self.direct.plan_query(query).map_err(ReadFailure::Before)?;
        let pin = self.store.pin_native().inspect_err(|e| {
            if matches!(e, ReadFailure::Before(Fault::Fenced)) {
                self.fence("native snapshot fenced");
            }
        })?;
        Ok(Snapshot {
            store: self.store.clone(),
            plan,
            pin,
        })
    }

    pub fn complete_query(
        &mut self,
        result: SnapshotResult,
    ) -> std::result::Result<(Answer, btc::Hash), ReadFailure> {
        if self.fenced {
            return Err(ReadFailure::Before(Fault::Fenced));
        }
        if !Arc::ptr_eq(&self.store, &result.store) {
            return Err(ReadFailure::Before(Fault::Stale));
        }
        let answer = self.finish_read(result.plan, result.read)?;
        let tag: &[u8] = match answer.network {
            btc::flags::Network::Regtest => b"regtest-v31",
            btc::flags::Network::Mainnet => b"mainnet-v31",
        };
        let genesis = btc::Crypto::sha256d(
            &self.crypto,
            &sc::lineage::Lineage::genesis_bytes(answer.network)[..80],
        );
        let rules_id = btc::Crypto::sha256d(
            &self.crypto,
            &[
                b"subcoin/rules-id/1\0",
                tag,
                b"\0",
                &genesis,
                b"6574cb40869b96b9ffc79c19dc8f4e467d60f321",
            ]
            .concat(),
        );
        Ok((answer, rules_id))
    }

    fn finish_read(
        &mut self,
        plan: sc::native_query::ReadPlan,
        read: std::result::Result<sc::native_query::SnapshotReply, ReadFailure>,
    ) -> std::result::Result<Answer, ReadFailure> {
        let result = read.and_then(|reply| {
            let (tip, generation) = (reply.tip, reply.generation);
            plan.finish(&self.crypto, &self.direct, reply, self.store.now_ms())
                .map_err(|fault| ReadFailure::Pinned {
                    tip,
                    generation,
                    fault,
                })
        });
        if matches!(
            result,
            Err(ReadFailure::Before(Fault::Fenced)
                | ReadFailure::Pinned {
                    fault: Fault::Fenced,
                    ..
                })
        ) {
            self.fence("native snapshot fenced");
        }
        result
    }

    fn should_reopen_dir(dir: &Path) -> Result<bool> {
        if !dir.try_exists().map_err(|e| e.to_string())? {
            return Ok(false);
        }
        let meta = std::fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
        if !meta.is_dir() {
            return Ok(true);
        }
        let mut entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
        Ok(entries
            .next()
            .transpose()
            .map_err(|e| e.to_string())?
            .is_some())
    }

    pub fn open_network(dir: &Path, network: btc::flags::Network, now: u64) -> Result<Self> {
        Self::open_network_with_progress(dir, network, now, || {})
    }

    pub fn open_network_with_progress(
        dir: &Path,
        network: btc::flags::Network,
        now: u64,
        mut on_block: impl FnMut(),
    ) -> Result<Self> {
        let genesis = sc::lineage::Lineage::genesis_bytes(network);
        if Self::should_reopen_dir(dir)? {
            Self::reopen(
                dir,
                network,
                genesis,
                now,
                None,
                ReopenMode::Native,
                &mut on_block,
            )
        } else {
            Self::create(dir, network, genesis)
        }
    }

    /// Buffered IBD: reopen via `reopen_native_buffered` (replaying any `rev*.dat`
    /// redo tail) or create with `create_native_buffered`.
    pub fn open_buffered_network_with_progress(
        dir: &Path,
        network: btc::flags::Network,
        now: u64,
        mut on_block: impl FnMut(),
    ) -> Result<Self> {
        let genesis = sc::lineage::Lineage::genesis_bytes(network);
        if Self::should_reopen_dir(dir)? {
            Self::reopen(
                dir,
                network,
                genesis,
                now,
                None,
                ReopenMode::Buffered,
                &mut on_block,
            )
        } else {
            Self::create_inner(dir, network, genesis, true)
        }
    }

    pub fn mainnet(dir: &Path, now: u64) -> Result<Self> {
        Self::open_network(dir, btc::flags::Network::Mainnet, now)
    }

    pub fn regtest(dir: &Path, now: u64) -> Result<Self> {
        Self::open_network(dir, btc::flags::Network::Regtest, now)
    }

    /// Anchors an in-memory [`HeaderChain`] cursor at `parent` for multi-page
    /// headers-first validation without holding the storage owner across pages.
    pub fn start_header_chain(
        &mut self,
        parent: btc::Hash,
        now: u64,
    ) -> Result<Admission<HeaderChain>> {
        let (tip, _) = self.position()?;
        if let Some(range) = self.missing_history(parent)? {
            return Ok(Admission::MissingHistory(range));
        }
        let lineage = if parent == tip.hash {
            self.direct.parent().clone()
        } else {
            match self.store.wal_at_ceiling() {
                Ok(true) => {
                    return Ok(Admission::Busy(
                        "storage busy: WAL checkpoint pending".into(),
                    ));
                }
                Ok(false) => {}
                Err(db::StoreError::Fault(Fault::Expired)) => {
                    return Ok(Admission::Busy("snapshot expired".into()));
                }
                Err(db::StoreError::Fault(Fault::Busy)) => {
                    return Ok(Admission::Busy("storage busy".into()));
                }
                Err(e) => return Err(self.fence(format!("wal ceiling: {e}"))),
            }
            let anchor = self
                .direct
                .issue(now)
                .map_err(|e| format!("header: {e:?}"))?;
            let side = self
                .store
                .with_branch(&self.crypto, tip, anchor, parent, |_, p| {
                    Ok::<_, String>(p.clone())
                });
            self.direct
                .abandon(anchor)
                .map_err(|e| self.fence(format!("header abandon: {e:?}")))?;
            match side {
                Ok((Ok(lineage), _)) => lineage,
                Ok((Err(e), _)) => return Ok(Admission::Refused(format!("header parent: {e}"))),
                Err(db::StoreError::Fault(Fault::Expired)) => {
                    return Ok(Admission::Busy("snapshot expired".into()));
                }
                Err(db::StoreError::Fault(Fault::Busy)) => {
                    return Ok(Admission::Busy("snapshot busy".into()));
                }
                Err(e @ db::StoreError::Fault(Fault::Unsupported | Fault::Unavailable)) => {
                    return Ok(Admission::Refused(format!("header parent: {e}")));
                }
                Err(e) => return Err(self.fence(format!("header parent: {e}"))),
            }
        };
        Ok(Admission::Accepted(HeaderChain {
            crypto: ScriptVerifier::new(),
            lineage,
        }))
    }

    /// Header acceptance permits only a download. Each body still goes through connect.
    pub fn download_headers(&mut self, headers: &[[u8; 80]], now: u64) -> Result<Vec<sc::Tip>> {
        self.try_download_headers(headers, now)?.into_result()
    }

    /// Typed header admission: outer Err is fatal host/anchor/storage failure.
    pub fn try_download_headers(
        &mut self,
        headers: &[[u8; 80]],
        now: u64,
    ) -> Result<Admission<Vec<sc::Tip>>> {
        let (tip, _) = self.position()?;
        let Some(first) = headers.first() else {
            return Ok(Admission::Accepted(Vec::new()));
        };
        let hash = first[4..36].try_into().map_err(|_| "parent")?;
        let check =
            |parent: &sc::lineage::Lineage| sc::headers::check(&self.crypto, parent, now, headers);
        if let Some(range) = self.missing_history(hash)? {
            return Ok(Admission::MissingHistory(range));
        }
        let batch = if hash == tip.hash {
            check(self.direct.parent())
        } else {
            match self.store.wal_at_ceiling() {
                Ok(true) => {
                    return Ok(Admission::Busy(
                        "storage busy: WAL checkpoint pending".into(),
                    ));
                }
                Ok(false) => {}
                Err(db::StoreError::Fault(Fault::Expired)) => {
                    return Ok(Admission::Busy("snapshot expired".into()));
                }
                Err(db::StoreError::Fault(Fault::Busy)) => {
                    return Ok(Admission::Busy("storage busy".into()));
                }
                Err(e) => return Err(self.fence(format!("wal ceiling: {e}"))),
            }
            let anchor = self
                .direct
                .issue(now)
                .map_err(|e| format!("header: {e:?}"))?;
            let side = self
                .store
                .with_branch(&self.crypto, tip, anchor, hash, |_, p| check(p));
            self.direct
                .abandon(anchor)
                .map_err(|e| self.fence(format!("header abandon: {e:?}")))?;
            match side {
                Ok((batch, _)) => batch,
                Err(db::StoreError::Fault(Fault::Expired)) => {
                    return Ok(Admission::Busy("snapshot expired".into()));
                }
                Err(db::StoreError::Fault(Fault::Busy)) => {
                    return Ok(Admission::Busy("snapshot busy".into()));
                }
                Err(e @ db::StoreError::Fault(Fault::Unsupported | Fault::Unavailable)) => {
                    return Ok(Admission::Refused(format!("header parent: {e}")));
                }
                Err(e) => return Err(self.fence(format!("header parent: {e}"))),
            }
        };
        match batch {
            Ok(batch) => Ok(Admission::Accepted(batch.tips().to_vec())),
            Err(e @ sc::headers::BatchError::Unavailable) => {
                Err(format!("header batch: {e:?}").into())
            }
            Err(e) => Ok(Admission::Refused(format!("header batch: {e:?}"))),
        }
    }

    pub fn known(&self, hash: btc::Hash) -> Result<bool> {
        let (tip, generation) = self.position()?;
        self.store
            .has_block(tip, generation, hash)
            .map_err(|e| format!("block lookup: {e}").into())
    }

    pub fn create(dir: &Path, network: btc::flags::Network, genesis: &[u8]) -> Result<Self> {
        Self::create_inner(dir, network, genesis, false)
    }

    pub(crate) fn create_buffered(
        dir: &Path,
        network: btc::flags::Network,
        genesis: &[u8],
    ) -> Result<Self> {
        Self::create_inner(dir, network, genesis, true)
    }

    fn create_inner(
        dir: &Path,
        network: btc::flags::Network,
        genesis: &[u8],
        buffered: bool,
    ) -> Result<Self> {
        let crypto = ScriptVerifier::new();
        let lineage = sc::lineage::Lineage::genesis(&crypto, network, genesis)
            .map_err(|e| format!("admission: genesis: {e:?}"))?;
        let (store, boot) = if buffered {
            db::Store::create_native_buffered(dir, &lineage)
        } else {
            db::Store::create_native(dir, &lineage)
        }
        .map_err(|e| format!("host: store: {e:?}"))?;
        store.set_segment_sha256(subcoin_crypto::sha256);
        let direct = sc::append::Direct::open(boot, 1, lineage, Default::default())
            .map_err(|e| format!("host: direct: {e:?}"))?;
        Ok(Self {
            crypto,
            store: Arc::new(store),
            direct,
            boot,
            fenced: false,
        })
    }
    pub fn open(
        dir: &Path,
        network: btc::flags::Network,
        genesis: &[u8],
        now: u64,
    ) -> Result<Self> {
        Self::reopen(
            dir,
            network,
            genesis,
            now,
            None,
            ReopenMode::Native,
            &mut || {},
        )
    }

    /// Reopen a buffered regtest store via the audited `reopen_native_buffered`;
    /// fails closed unless `meta.coins_synced == 1`.
    pub fn reopen_buffered_regtest(dir: &Path, now: u64) -> Result<Self> {
        let network = btc::flags::Network::Regtest;
        Self::reopen(
            dir,
            network,
            sc::lineage::Lineage::genesis_bytes(network),
            now,
            None,
            ReopenMode::Buffered,
            &mut || {},
        )
    }

    /// Branch-capable daemon recovery for any network, including mainnet.
    pub fn recover_network(
        dir: &Path,
        network: btc::flags::Network,
        now: u64,
        fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        Self::recover_network_with_progress(dir, network, now, fetch, || {})
    }

    /// Branch-capable daemon recovery invoking `on_block` on each revalidated block.
    pub fn recover_network_with_progress(
        dir: &Path,
        network: btc::flags::Network,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        mut on_block: impl FnMut(),
    ) -> Result<Self> {
        Self::reopen(
            dir,
            network,
            sc::lineage::Lineage::genesis_bytes(network),
            now,
            Some(&mut fetch),
            ReopenMode::Native,
            &mut on_block,
        )
    }

    pub fn recover_regtest(
        dir: &Path,
        now: u64,
        fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        Self::recover_network(dir, btc::flags::Network::Regtest, now, fetch)
    }

    pub fn recover_mainnet(
        dir: &Path,
        now: u64,
        fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        Self::recover_network(dir, btc::flags::Network::Mainnet, now, fetch)
    }

    /// Archive-only mainnet resume: rechecks the entire prefix without
    /// persisting deleted history. Used by `archive::replay`, not daemons.
    pub(crate) fn resume_mainnet(
        dir: &Path,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let network = btc::flags::Network::Mainnet;
        Self::reopen(
            dir,
            network,
            sc::lineage::Lineage::genesis_bytes(network),
            now,
            Some(&mut fetch),
            ReopenMode::Stream,
            &mut || {},
        )
    }

    fn reopen(
        dir: &Path,
        network: btc::flags::Network,
        genesis: &[u8],
        now: u64,
        mut fetch: Option<&mut History<'_>>,
        mode: ReopenMode,
        on_block: &mut dyn FnMut(),
    ) -> Result<Self> {
        let crypto = ScriptVerifier::new();
        let initial = sc::lineage::Lineage::genesis(&crypto, network, genesis)
            .map_err(|e| format!("genesis: {e:?}"))?;
        let open = match mode {
            ReopenMode::Native => db::Store::reopen_native,
            ReopenMode::Buffered => db::Store::reopen_native_buffered,
            ReopenMode::Stream => db::Store::resume_stream,
            ReopenMode::Audit => db::Store::reopen_native_audited,
        };
        let (store, boot, reopened) = open(
            dir,
            &initial,
            &crypto,
            now,
            |height, hash| {
                let source = fetch.as_mut().ok_or(sc::Fault::Unavailable)?;
                source(height, hash).map_err(|_| db::StoreError::Fault(sc::Fault::Unavailable))
            },
            |view: &db::HistoricalReads<'_>, lineage: &sc::lineage::Lineage, anchor, raw: &[u8]| {
                on_block();
                validate_branch(&crypto, view, lineage, anchor, raw)
                    .map_err(|_| db::StoreError::Fault(sc::Fault::Corrupt))
            },
        )
        .map_err(|e| format!("host: recovery: {e}"))?;
        let db::Recovered {
            lineage: parent,
            generation,
            journal,
        } = reopened;
        let (direct, cancel) = sc::append::Direct::recover(boot, generation, parent, journal)
            .map_err(|e| format!("open: {e:?}"))?;
        store.set_segment_sha256(subcoin_crypto::sha256);
        let mut replay = Self {
            crypto,
            store: Arc::new(store),
            direct,
            boot,
            fenced: true,
        };
        if let Some(write) = cancel {
            let receipt = replay.persist(write)?;
            if !matches!(replay.direct.durable(&replay.crypto,receipt),Ok(sc::Effect::Reply(sc::Reply::Committed(o))) if o.kind==sc::Kind::Cancel)
            {
                return Err(replay.fence("failed recovery cancellation"));
            }
        }
        replay.fenced = false;
        Ok(replay)
    }

    /// A fresh request still requires authorization before publication.
    pub fn resolve(
        &mut self,
        sequence: u64,
        digest: btc::Hash,
    ) -> std::result::Result<sc::Recovery, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        match self.store.resolve(sequence, digest) {
            Ok(answer) => Ok(answer),
            Err(db::StoreError::Fault(f @ (Fault::Conflict | Fault::Retired))) => Err(f),
            Err(_) => {
                self.fence("resolve failed");
                Err(Fault::Fenced)
            }
        }
    }

    pub fn position(&self) -> Result<(sc::Tip, u64)> {
        if self.fenced {
            return Err(NodeError::Fenced("host: fenced".into()));
        }
        Ok((self.direct.parent().tip(), self.direct.generation()))
    }

    pub fn write_checkpoint(&mut self, out: &mut impl std::io::Write) -> Result<u64> {
        if self.fenced {
            return Err(NodeError::Fenced("host: fenced".into()));
        }
        let (tip, generation) = self.position()?;
        Arc::get_mut(&mut self.store)
            .ok_or("checkpoint: worker active")?
            .write_checkpoint(tip, generation, out)
            .map_err(|e| self.fence(format!("checkpoint: {e}")))
    }

    pub fn flush_coins(&mut self) -> Result<()> {
        if self.fenced {
            return Err(NodeError::Fenced("host: fenced".into()));
        }
        Arc::get_mut(&mut self.store)
            .ok_or("flush_coins: worker active")?
            .flush_coins()
            .map_err(|e| self.fence(format!("flush_coins: {e}")))
    }

    /// `&self`: `Store::checkpoint_coins` coordinates reader draining via
    /// `Gate::pruning`. Clean reader contention returns `NodeError::Fault(Fault::Busy)`
    /// without fencing the writer.
    pub fn checkpoint_coins(&self) -> Result<()> {
        if self.fenced {
            return Err(NodeError::Fenced("host: fenced".into()));
        }
        match self.store.checkpoint_coins() {
            Ok(()) => Ok(()),
            Err(db::StoreError::Fault(Fault::Busy)) => Err(NodeError::Fault(Fault::Busy)),
            Err(e) => Err(NodeError::Fenced(format!("host: checkpoint_coins: {e}"))),
        }
    }

    pub fn wal_bytes(&self) -> u64 {
        self.store.wal_bytes()
    }

    pub fn dbcache_bytes(&self) -> u64 {
        self.store.dbcache_bytes()
    }

    pub fn set_dbcache_bytes(&self, budget_bytes: usize) {
        self.store.set_dbcache_bytes(budget_bytes);
    }

    pub fn coins_height(&self) -> Result<u32> {
        self.store
            .coins_height()
            .map_err(|e| format!("coins_height: {e}").into())
    }

    pub fn current_floor(&self) -> Result<u32> {
        self.store
            .current_floor()
            .map_err(|e| format!("current_floor: {e}").into())
    }

    /// `--reindex` full-history audited reopen via `reopen_native_audited`.
    pub fn reopen_audited(
        dir: &Path,
        network: btc::flags::Network,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        Self::reopen(
            dir,
            network,
            sc::lineage::Lineage::genesis_bytes(network),
            now,
            Some(&mut fetch),
            ReopenMode::Audit,
            &mut || {},
        )
    }

    #[cfg(test)]
    pub(crate) fn coins_synced(&self) -> Result<bool> {
        self.store
            .coins_synced()
            .map_err(|e| format!("coins_synced: {e}").into())
    }

    /// Delete at most one eligible batch. Reopening requires a verified history source.
    pub fn prune(&mut self) -> Result<Option<sc::Outcome>> {
        Ok(match self.prune_step()? {
            PruneStep::Applied(o) => Some(*o),
            PruneStep::Deferred | PruneStep::Idle => None,
        })
    }

    pub fn prune_step(&mut self) -> Result<PruneStep> {
        let (tip, generation) = self.position()?;
        let coins_h = self
            .store
            .coins_height()
            .map_err(|e| self.fence(format!("prune coins_height: {e}")))?;
        let floor = match self.store.prune_floor(tip, generation) {
            Ok(floor) => floor,
            Err(db::StoreError::Fault(Fault::Busy)) => return Ok(PruneStep::Deferred),
            Err(e) => return Err(self.fence(format!("prune floor: {e}"))),
        };
        if floor > 0 && floor >= sc::retention::oldest_required(tip.height) {
            return Ok(PruneStep::Idle);
        }
        let Some(window) =
            sc::prune::plan(tip.height, floor, 0, true).map_err(|_| self.fence("prune plan"))?
        else {
            return Ok(PruneStep::Idle);
        };
        // Never force a full CoinCache checkpoint just to prune; wait until
        // `coins_height` naturally catches up or caller explicitly flushes.
        if window.last > coins_h {
            return Ok(PruneStep::Deferred);
        }
        let reserve = match self.direct.propose_prune(&self.crypto, floor) {
            Ok(Some(reserve)) => reserve,
            Ok(None) => return Ok(PruneStep::Idle),
            Err(Fault::Busy) => return Ok(PruneStep::Deferred),
            Err(e) => return Err(self.fence(format!("prune plan: {e:?}"))),
        };
        self.fenced = true;
        let request = reserve.ticket().request;
        let write = self.round(reserve)?;
        if !matches!(write, sc::Write::Prune(_)) || write.ticket().request != request {
            return Err(self.fence("missing prune permit"));
        }
        let receipt = self.persist(write)?;
        match self.direct.durable(&self.crypto, receipt) {
            Ok(sc::Effect::Reply(sc::Reply::Committed(o)))
                if o.request == request
                    && o.kind == sc::Kind::Prune
                    && o.tip == tip
                    && o.generation == generation
                    && self.direct.generation() == generation
                    && self.direct.parent().tip() == tip =>
            {
                self.fenced = false;
                Ok(PruneStep::Applied(Box::new(o)))
            }
            _ => Err(self.fence("unexpected prune receipt")),
        }
    }

    pub fn connect(&mut self, raw: Vec<u8>, now: u64) -> Result<sc::Outcome> {
        if raw.get(4..36) != Some(self.position()?.0.hash.as_slice()) {
            return Err("admission: expected direct child".into());
        }
        self.admit(raw, now)
    }

    /// Validates and commits a contiguous direct-tip batch of `1..=MAX_DIRECT_BATCH_BLOCKS`
    /// blocks in one cross-block verification pass and one atomic `ExtendBatch` commit.
    pub fn connect_batch(&mut self, raws: Vec<Vec<u8>>, now: u64) -> Result<Vec<sc::Outcome>> {
        let res = self.try_admit_batch(raws, now)?;
        if let Some((idx, fail)) = res.failed {
            return Err(format!("batch block {idx}: {:?}", fail).into());
        }
        Ok(res.committed)
    }

    pub fn try_admit_batch(&mut self, raws: Vec<Vec<u8>>, now: u64) -> Result<BatchAdmission> {
        if raws.is_empty() {
            return Ok(BatchAdmission {
                committed: Vec::new(),
                failed: None,
                uncommitted_raws: Vec::new(),
            });
        }
        let job = self.prepare_batch(raws, now)?;
        let checked = job.verify(&self.crypto);
        self.publish_batch(checked)
    }

    pub fn prepare_batch(&mut self, raws: Vec<Vec<u8>>, now: u64) -> Result<BatchValidation> {
        let (_, generation) = self.position()?;
        generation
            .checked_add(u64::try_from(raws.len()).map_err(|_| self.fence("batch-overflow"))?)
            .ok_or_else(|| self.fence("generation-overflow"))?;
        let anchor = self
            .direct
            .issue(now)
            .map_err(|e| format!("issue: {e:?}"))?;
        if anchor.boot != self.boot || anchor.generation != generation {
            return Err(self.fence("anchor-mismatch"));
        }
        Ok(BatchValidation {
            store: self.store.clone(),
            anchor,
            lineage: self.direct.parent().clone(),
            raws,
        })
    }

    pub fn publish_batch(&mut self, checked: CheckedBatch) -> Result<BatchAdmission> {
        let (prev_tip, prev_gen) = self.position()?;
        let CheckedBatch {
            job,
            extensions,
            failed,
        } = checked;
        let BatchValidation {
            store,
            anchor,
            lineage,
            raws,
        } = job;
        if !Arc::ptr_eq(&self.store, &store)
            || lineage != *self.direct.parent()
            || anchor.generation != prev_gen
            || anchor.boot != self.boot
        {
            return Err("wrong batch validation owner or generation".into());
        }
        self.fenced = true;

        let map_failed = |f: Option<(usize, ReadErr)>| -> Result<Option<(usize, Admission<()>)>> {
            match f {
                None => Ok(None),
                Some((idx, ReadErr::Local(err))) => Ok(Some((idx, Admission::Refused(err)))),
                Some((idx, ReadErr::Busy(err))) => Ok(Some((idx, Admission::Busy(err)))),
                Some((_, ReadErr::Host(err))) => Err(NodeError::Fenced(err)),
            }
        };

        if extensions.is_empty() {
            self.direct
                .abandon(anchor)
                .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
            let mapped = match map_failed(failed) {
                Ok(m) => m,
                Err(e) => return Err(self.fence(e.to_string())),
            };
            let uncommitted_raws = if matches!(mapped, Some((_, Admission::Busy(_)))) {
                raws
            } else {
                Vec::new()
            };
            self.fenced = false;
            return Ok(BatchAdmission {
                committed: Vec::new(),
                failed: mapped,
                uncommitted_raws,
            });
        }

        match self.store.wal_at_ceiling() {
            Ok(true) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(BatchAdmission {
                    committed: Vec::new(),
                    failed: Some((
                        0,
                        Admission::Busy("storage busy: WAL checkpoint pending".into()),
                    )),
                    uncommitted_raws: raws,
                });
            }
            Ok(false) => {}
            Err(db::StoreError::Fault(Fault::Expired | Fault::Busy)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(BatchAdmission {
                    committed: Vec::new(),
                    failed: Some((0, Admission::Busy("storage busy".into()))),
                    uncommitted_raws: raws,
                });
            }
            Err(e) => {
                let _ = self.direct.abandon(anchor);
                return Err(self.fence(format!("wal ceiling: {e}")));
            }
        }

        let valid_len = extensions.len();
        let next_gen = prev_gen
            .checked_add(u64::try_from(valid_len).map_err(|_| self.fence("batch-overflow"))?)
            .ok_or_else(|| self.fence("generation-overflow"))?;
        let final_tip = extensions
            .last()
            .ok_or_else(|| self.fence("empty-batch"))?
            .next()
            .tip();
        let est_dirty_bytes = extensions.iter().fold(0usize, |acc, ext| {
            acc.saturating_add(db::Store::estimate_changes_bytes(ext.changes()))
        });
        match self
            .store
            .ensure_cache_headroom(est_dirty_bytes, final_tip.height)
        {
            Ok(()) => {}
            Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(BatchAdmission {
                    committed: Vec::new(),
                    failed: Some((
                        0,
                        Admission::Busy("storage busy: checkpoint pending".into()),
                    )),
                    uncommitted_raws: raws,
                });
            }
            Err(e) => {
                let _ = self.direct.abandon(anchor);
                return Err(self.fence(format!("cache preflight: {e}")));
            }
        }
        let mut raws_iter = raws.into_iter();
        let entries: Vec<(Vec<u8>, sc::extension::Extension)> =
            raws_iter.by_ref().take(valid_len).zip(extensions).collect();
        let tail_raws: Vec<Vec<u8>> = raws_iter.collect();

        let reserve = self
            .direct
            .propose_batch(&self.crypto, entries)
            .map_err(|e| self.fence(format!("propose_batch: {e:?}")))?;
        let t1 = reserve.ticket();
        if !matches!(reserve, sc::Write::ReserveExtension(_))
            || t1.boot != self.boot
            || t1.dispatch == 0
            || t1.request.generation != prev_gen
            || t1.request.base != prev_tip
        {
            return Err(self.fence("reserve-batch-mismatch"));
        }
        let r1 = self.persist(reserve)?;
        let extend = match &r1.result {
            sc::ResultKind::Reserved => match self.direct.durable(&self.crypto, r1) {
                Ok(sc::Effect::Persist(w)) if matches!(&*w, sc::Write::ExtendBatch(_)) => *w,
                Ok(_) => return Err(self.fence("expected-extend-batch")),
                Err(e) => return Err(self.fence(format!("durable-reserve-batch: {e:?}"))),
            },
            sc::ResultKind::RolledBack => {
                let _ = self.direct.durable(&self.crypto, r1);
                return Err(self.fence("reserve-batch-rolled-back"));
            }
            sc::ResultKind::Terminal(_) | sc::ResultKind::TerminalBatch(_) => {
                return Err(self.fence("unexpected-reserve-batch-terminal"));
            }
        };
        let t2 = extend.ticket();
        if t2.boot != self.boot || t2.dispatch <= t1.dispatch || t2.request != t1.request {
            return Err(self.fence("extend-batch-write-mismatch"));
        }
        let r2 = match self.store.persist(extend) {
            Ok(receipt) if receipt.ticket == t2 => receipt,
            Ok(_) => return Err(self.fence("extend-batch-ticket-mismatch")),
            Err(db::StoreError::RolledBack(cause)) => {
                let rollback = sc::Receipt {
                    ticket: t2,
                    result: sc::ResultKind::RolledBack,
                };
                return self
                    .cancel_and_fence(rollback, t2, prev_gen, prev_tip)
                    .map(|_| unreachable!("cancel_and_fence always returns Err"))
                    .map_err(|e| NodeError::Fenced(format!("{e}: {cause}")));
            }
            Err(e) => return Err(self.fence(format!("persist-batch: {e}"))),
        };
        match &r2.result {
            sc::ResultKind::TerminalBatch(outcomes)
                if outcomes.len() == valid_len
                    && outcomes
                        .last()
                        .is_some_and(|o| o.generation == next_gen && o.tip == final_tip) => {}
            sc::ResultKind::RolledBack => {
                return self
                    .cancel_and_fence(r2, t2, prev_gen, prev_tip)
                    .map(|_| unreachable!("cancel_and_fence always returns Err"));
            }
            _ => return Err(self.fence("unexpected-extend-batch-receipt")),
        }
        let committed = match self.direct.durable(&self.crypto, r2) {
            Ok(sc::Effect::Reply(sc::Reply::CommittedBatch(outcomes)))
                if outcomes.len() == valid_len
                    && self.direct.generation() == next_gen
                    && self.direct.parent().tip() == final_tip =>
            {
                outcomes
            }
            Ok(_) => return Err(self.fence("unexpected-extend-batch-effect")),
            Err(e) => return Err(self.fence(format!("durable-extend-batch: {e:?}"))),
        };
        let mapped = match map_failed(failed) {
            Ok(m) => m,
            Err(e) => return Err(self.fence(e.to_string())),
        };
        let uncommitted_raws = if matches!(mapped, Some((_, Admission::Busy(_)))) {
            tail_raws
        } else {
            Vec::new()
        };
        self.fenced = false;
        Ok(BatchAdmission {
            committed,
            failed: mapped,
            uncommitted_raws,
        })
    }

    pub fn admit(&mut self, raw: Vec<u8>, now: u64) -> Result<sc::Outcome> {
        self.try_admit(raw, now)?.into_result()
    }

    /// Typed block admission: outer Err is fatal host/anchor/storage failure.
    pub fn try_admit(&mut self, raw: Vec<u8>, now: u64) -> Result<Admission<sc::Outcome>> {
        if let Some(hash) = raw.get(4..36).and_then(|b| btc::Hash::try_from(b).ok())
            && let Some(range) = self.missing_history(hash)?
        {
            return Ok(Admission::MissingHistory(range));
        }
        let job = self.prepare(raw, now)?;
        let checked = job.verify(&self.crypto);
        self.publish(checked)
    }

    pub fn prepare(&mut self, raw: Vec<u8>, now: u64) -> Result<Validation> {
        let (_, generation) = self.position()?;
        generation
            .checked_add(1)
            .ok_or_else(|| self.fence("generation-overflow"))?;
        let anchor = self
            .direct
            .issue(now)
            .map_err(|e| format!("issue: {e:?}"))?;
        if anchor.boot != self.boot || anchor.generation != generation {
            return Err(self.fence("anchor-mismatch"));
        }
        Ok(Validation {
            store: self.store.clone(),
            anchor,
            lineage: self.direct.parent().clone(),
            raw,
        })
    }

    pub fn publish(&mut self, checked: Checked) -> Result<Admission<sc::Outcome>> {
        let (prev_tip, prev_gen) = self.position()?;
        let Checked { job, validated } = checked;
        let Validation {
            store,
            anchor,
            lineage,
            raw,
        } = job;
        if !Arc::ptr_eq(&self.store, &store)
            || lineage != *self.direct.parent()
            || anchor.generation != prev_gen
            || anchor.boot != self.boot
        {
            return Err("wrong validation owner or generation".into());
        }
        let next_gen = prev_gen
            .checked_add(1)
            .ok_or_else(|| self.fence("generation-overflow"))?;
        self.fenced = true;
        let parent = raw.get(4..36).and_then(|b| btc::Hash::try_from(b).ok());
        let (ext, branch) = match validated {
            Ok(ext) => ext,
            Err(ReadErr::Local(err)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(Admission::Refused(err));
            }
            Err(ReadErr::Busy(err)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(Admission::Busy(err));
            }
            Err(ReadErr::Host(err)) => {
                let _ = self.direct.abandon(anchor);
                return Err(self.fence(err));
            }
        };
        let child_tip = ext.next().tip();
        if ext.anchor() != anchor
            || Some(ext.parent().hash) != parent
            || ext.parent().height.checked_add(1) != Some(child_tip.height)
        {
            let _ = self.direct.abandon(anchor);
            return Err(self.fence("extension-mismatch"));
        }
        match self.store.wal_at_ceiling() {
            Ok(true) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(Admission::Busy(
                    "storage busy: WAL checkpoint pending".into(),
                ));
            }
            Ok(false) => {}
            Err(db::StoreError::Fault(Fault::Expired)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(Admission::Busy("snapshot expired".into()));
            }
            Err(db::StoreError::Fault(Fault::Busy)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(Admission::Busy("storage busy".into()));
            }
            Err(e) => {
                let _ = self.direct.abandon(anchor);
                return Err(self.fence(format!("wal ceiling: {e}")));
            }
        }
        if branch.is_some() {
            let synced = self.store.coins_synced().map_err(|e| {
                let _ = self.direct.abandon(anchor);
                self.fence(format!("coins_synced: {e}"))
            })?;
            if !synced {
                match self.store.checkpoint_coins() {
                    Ok(()) => {}
                    Err(db::StoreError::Fault(Fault::Busy)) => {
                        self.direct
                            .abandon(anchor)
                            .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                        self.fenced = false;
                        return Ok(Admission::Busy("storage busy: checkpoint pending".into()));
                    }
                    Err(e) => {
                        let _ = self.direct.abandon(anchor);
                        return Err(self.fence(format!("branch pre-flush: {e}")));
                    }
                }
            }
        } else {
            let est_bytes = db::Store::estimate_changes_bytes(ext.changes());
            match self
                .store
                .ensure_cache_headroom(est_bytes, child_tip.height)
            {
                Ok(()) => {}
                Err(db::StoreError::Fault(Fault::Busy | Fault::Expired)) => {
                    self.direct
                        .abandon(anchor)
                        .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                    self.fenced = false;
                    return Ok(Admission::Busy("storage busy: checkpoint pending".into()));
                }
                Err(e) => {
                    let _ = self.direct.abandon(anchor);
                    return Err(self.fence(format!("cache preflight: {e}")));
                }
            }
        }
        let mut reserve = self
            .direct
            .propose_from(&self.crypto, raw, ext, branch)
            .map_err(|e| self.fence(format!("propose: {e:?}")))?;
        while reserve.ticket().request.kind == sc::Kind::Stage {
            let stage = self.round(reserve)?;
            if !matches!(stage, sc::Write::AdvanceBranch(_)) {
                return Err(self.fence("missing stage permit"));
            }
            reserve = self.round(stage)?;
            if !matches!(reserve, sc::Write::ReserveExtension(_))
                || self.direct.generation() != prev_gen
                || self.direct.parent().tip() != prev_tip
            {
                return Err(self.fence("stage changed active view"));
            }
        }
        let t1 = reserve.ticket();
        let published = match t1.request.kind {
            sc::Kind::Apply => child_tip,
            sc::Kind::Catalog => prev_tip,
            _ => return Err(self.fence("invalid disposition")),
        };
        if !matches!(reserve, sc::Write::ReserveExtension(_))
            || t1.boot != self.boot
            || t1.dispatch == 0
            || t1.request.generation != prev_gen
            || t1.request.base != prev_tip
        {
            return Err(self.fence("reserve-write-mismatch"));
        }
        let r1 = self.persist(reserve)?;
        let extend = match &r1.result {
            sc::ResultKind::Reserved => match self.direct.durable(&self.crypto, r1) {
                Ok(sc::Effect::Persist(w)) if matches!(&*w, sc::Write::Extend(_)) => *w,
                Ok(_) => return Err(self.fence("expected-extend")),
                Err(e) => return Err(self.fence(format!("durable-reserve: {e:?}"))),
            },
            sc::ResultKind::RolledBack => {
                let _ = self.direct.durable(&self.crypto, r1);
                return Err(self.fence("reserve-rolled-back"));
            }
            sc::ResultKind::Terminal(_) | sc::ResultKind::TerminalBatch(_) => {
                return Err(self.fence("unexpected-reserve-terminal"));
            }
        };
        let t2 = extend.ticket();
        if t2.boot != self.boot || t2.dispatch <= t1.dispatch || t2.request != t1.request {
            return Err(self.fence("extend-write-mismatch"));
        }
        let r2 = match self.store.persist(extend) {
            Ok(receipt) if receipt.ticket == t2 => receipt,
            Ok(_) => return Err(self.fence("extend-ticket-mismatch")),
            Err(db::StoreError::Fault(Fault::Expired)) => {
                self.direct
                    .abandon(anchor)
                    .map_err(|e| self.fence(format!("abandon: {e:?}")))?;
                self.fenced = false;
                return Ok(Admission::Busy("snapshot expired".into()));
            }
            Err(db::StoreError::RolledBack(cause)) => {
                let rollback = sc::Receipt {
                    ticket: t2,
                    result: sc::ResultKind::RolledBack,
                };
                return self
                    .cancel_and_fence(rollback, t2, prev_gen, prev_tip)
                    .map_err(|e| NodeError::Fenced(format!("{e}: {cause}")));
            }
            Err(e) => return Err(self.fence(format!("persist: {e}"))),
        };
        let expected = match &r2.result {
            sc::ResultKind::Terminal(o)
                if o.request == t1.request
                    && o.kind == t1.request.kind
                    && o.generation == next_gen
                    && o.tip == published =>
            {
                **o
            }
            sc::ResultKind::RolledBack => return self.cancel_and_fence(r2, t2, prev_gen, prev_tip),
            _ => return Err(self.fence("unexpected-extend-receipt")),
        };
        match self.direct.durable(&self.crypto, r2) {
            Ok(sc::Effect::Reply(sc::Reply::Committed(o)))
                if o == expected
                    && self.direct.generation() == next_gen
                    && self.direct.parent().tip() == published =>
            {
                self.fenced = false;
                Ok(Admission::Accepted(o))
            }
            Ok(_) => Err(self.fence("unexpected-extend-effect")),
            Err(e) => Err(self.fence(format!("durable-extend: {e:?}"))),
        }
    }

    fn round(&mut self, write: sc::Write) -> Result<sc::Write> {
        let receipt = self.persist(write)?;
        match self.direct.durable(&self.crypto, receipt) {
            Ok(sc::Effect::Persist(next)) => Ok(*next),
            _ => Err(self.fence("missing write permit, reopen required")),
        }
    }

    fn cancel_and_fence(
        &mut self,
        r2: sc::Receipt,
        t2: sc::Ticket,
        prev_gen: u64,
        prev_tip: sc::Tip,
    ) -> Result<Admission<sc::Outcome>> {
        if let Ok(sc::Effect::Persist(w)) = self.direct.durable(&self.crypto, r2) {
            let t3 = w.ticket();
            if !matches!(&*w, sc::Write::Cancel(_))
                || t3.boot != self.boot
                || t3.dispatch <= t2.dispatch
                || t3.request != t2.request
            {
                return Err(self.fence("cancel-write-mismatch"));
            }
            let r3 = self.persist(*w)?;
            if !matches!(&r3.result, sc::ResultKind::Terminal(o) if o.request == t2.request && o.kind != t2.request.kind && o.generation == prev_gen && o.tip == prev_tip)
            {
                return Err(self.fence("unexpected-cancel-receipt"));
            }
            if !matches!(
                self.direct.durable(&self.crypto, r3),
                Ok(sc::Effect::Reply(_) | sc::Effect::Idle)
            ) || self.direct.generation() != prev_gen
                || self.direct.parent().tip() != prev_tip
            {
                return Err(self.fence("cancel-state-mismatch"));
            }
        }
        Err(self.fence("extend-rolled-back"))
    }

    fn persist(&mut self, write: sc::Write) -> Result<sc::Receipt> {
        let expected = write.ticket();
        let receipt = self
            .store
            .persist(write)
            .map_err(|e| self.fence(format!("persist: {e:?}")))?;
        if receipt.ticket != expected {
            return Err(self.fence("receipt-ticket-mismatch"));
        }
        Ok(receipt)
    }

    fn fence(&mut self, reason: impl std::fmt::Display) -> NodeError {
        self.fenced = true;
        self.store.interrupt_writer();
        NodeError::Fenced(format!("host: {reason}"))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[test]
    fn typed_admission_refuses_recoverable_inputs_without_fencing() {
        let path = std::env::temp_dir().join(format!(
            "subcoin-direct-admission-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut chain = Replay::regtest(&path, now).unwrap();
        let before = chain.position().unwrap();

        let mut bad_header = [0u8; 80];
        bad_header[4..36].copy_from_slice(&before.0.hash);
        assert!(matches!(
            chain.try_download_headers(&[bad_header], now),
            Ok(Admission::Refused(_))
        ));
        assert_eq!(chain.position().unwrap(), before);

        let unknown_parent = [0u8; 80];
        assert!(matches!(
            chain.try_download_headers(&[unknown_parent], now),
            Ok(Admission::Refused(_))
        ));
        assert_eq!(chain.position().unwrap(), before);

        let mut bad_block = bad_header.to_vec();
        bad_block.push(0);
        assert!(matches!(
            chain.try_admit(bad_block.clone(), now),
            Ok(Admission::Refused(_))
        ));
        assert_eq!(chain.position().unwrap(), before);

        assert!(chain.download_headers(&[bad_header], now).is_err());
        assert!(chain.admit(bad_block, now).is_err());
        assert_eq!(chain.position().unwrap(), before);

        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn mainnet_opens_at_mainnet_genesis() {
        const MAINNET_GENESIS_HASH: btc::Hash = [
            0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63,
            0xf7, 0x4f, 0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        let path = std::env::temp_dir().join(format!(
            "subcoin-direct-mainnet-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let chain = Replay::mainnet(&path, now).unwrap();
        let (tip, _) = chain.position().unwrap();
        assert_eq!((tip.hash, tip.height), (MAINNET_GENESIS_HASH, 0));
        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
        assert_eq!(
            RecoveryHeaders::mainnet().unwrap().tip(),
            (MAINNET_GENESIS_HASH, 0)
        );
        assert_eq!(
            RecoveryHeaders::for_network(btc::flags::Network::Mainnet)
                .unwrap()
                .tip(),
            (MAINNET_GENESIS_HASH, 0)
        );
    }
}
