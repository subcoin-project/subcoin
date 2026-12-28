//! Loopback socket workers and P2P sync submit bounded jobs to the sole Replay owner.
mod inbound;
use super::{
    config::Config,
    local, now, peer,
    watch::{CHECKPOINT_DEADLINE, DEADLINE, Guarded},
};
use std::{
    io::ErrorKind,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use subcoin_node::{
    Result,
    direct::{Admission, Replay},
};
use subcoin_rpc::codec::{self, NodeStatus, RecoveryState, RpcRequest};

const PRUNE_CHECK_EVERY: usize = 64;
const DISK_CHECK_EVERY: usize = 256;
const PROGRESS_LOG_BLOCKS: usize = 100;
const PROGRESS_LOG_INTERVAL: Duration = Duration::from_secs(5);
const REFRESH: Duration = Duration::from_secs(2);
const MAINNET_VALIDATION_DEADLINE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
const TIP_POLL_INTERVAL: Duration = Duration::from_secs(30);
const PEER_ROTATE_INTERVAL: Duration = Duration::from_secs(900);
const SECONDARY_CHECK_INTERVAL: Duration = Duration::from_secs(300);
const PEERS_SAVE_INTERVAL: Duration = Duration::from_secs(300);
const PIPELINE_STALL_TIMEOUT: Duration = Duration::from_secs(peer::window::PIPELINE_STALL_SECS);
const BUSY_MAX_RETRIES: usize = 8;

fn validation_deadline(network: subcoin_p2p::session::Network) -> Duration {
    match network {
        subcoin_p2p::session::Network::Mainnet => MAINNET_VALIDATION_DEADLINE,
        subcoin_p2p::session::Network::Regtest => DEADLINE,
    }
}

fn mono_secs(epoch: Instant) -> u64 {
    epoch.elapsed().as_secs()
}

fn record_peer_error(
    pool: &mut crate::peers::PeerPool,
    addr: SocketAddr,
    mono: u64,
    err: &peer::PeerError,
) {
    match err {
        peer::PeerError::Transport(_) => pool.record_transport_failure(addr, mono),
        peer::PeerError::Refused(_) => pool.record_refusal(addr, mono),
        peer::PeerError::Misbehavior(_) => pool.record_misbehavior(addr, mono),
    }
}

fn disk_free_mib(path: &Path) -> u64 {
    let Ok(out) = Command::new("df").arg("-k").arg(path).output() else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }
    let Ok(text) = std::str::from_utf8(&out.stdout) else {
        return 0;
    };
    let Some(line) = text.lines().nth(1) else {
        return 0;
    };
    let avail_kib: u64 = line
        .split_whitespace()
        .nth(3)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    avail_kib / 1024
}

pub(crate) struct RuntimeState {
    pub stop: Arc<AtomicBool>,
    pub ibd: AtomicBool,
    pub best_header_height: AtomicU32,
    pub peers_connected: AtomicU32,
    pub unique_netgroups: AtomicU32,
    pub degraded_diversity: AtomicBool,
    pub recovery_state: AtomicU8,
    pub oneshot_done: AtomicBool,
}

impl RuntimeState {
    fn new(stop: Arc<AtomicBool>, initial_height: u32, ibd: bool) -> Self {
        Self {
            stop,
            ibd: AtomicBool::new(ibd),
            best_header_height: AtomicU32::new(initial_height),
            peers_connected: AtomicU32::new(0),
            unique_netgroups: AtomicU32::new(0),
            degraded_diversity: AtomicBool::new(false),
            recovery_state: AtomicU8::new(0),
            oneshot_done: AtomicBool::new(false),
        }
    }

    fn record_header_height(&self, height: u32) {
        self.best_header_height.fetch_max(height, Ordering::AcqRel);
    }

    fn update_pool_stats(
        &self,
        pool: &crate::peers::PeerPool,
        mono: u64,
        wall: u64,
        connected: u32,
    ) {
        self.peers_connected.store(connected, Ordering::Release);
        self.unique_netgroups.store(
            pool.unique_eligible_netgroups(mono, wall) as u32,
            Ordering::Release,
        );
        self.degraded_diversity
            .store(pool.is_diversity_degraded(mono, wall), Ordering::Release);
    }

    fn recovery_state(&self) -> RecoveryState {
        match self.recovery_state.load(Ordering::Acquire) {
            1 => RecoveryState::RedoCatchup,
            2 => RecoveryState::Reindexing,
            _ => RecoveryState::Ready,
        }
    }
}

/// Non-fatal slow-operation tracker for worker-side validation and reads.
#[derive(Default)]
struct Activity;

impl Activity {
    fn run<T>(&self, threshold: Duration, label: &'static str, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let value = f();
        let elapsed = start.elapsed();
        if elapsed >= threshold {
            eprintln!(
                "WARN slow_op op={label} elapsed_ms={} threshold_ms={}",
                elapsed.as_millis(),
                threshold.as_millis()
            );
        }
        value
    }
}

struct Live<'a> {
    stop: &'a AtomicBool,
    runtime: &'a RuntimeState,
    activity: &'a Activity,
    deadline: Duration,
    crypto: subcoin_crypto::ScriptVerifier,
}

type Job = (Instant, Box<dyn FnOnce(&mut Replay) -> Result<()> + Send>);

enum Owner<'a> {
    Running(&'a SyncSender<Job>),
}

impl Owner<'_> {
    fn call<T: Send + 'static>(
        &mut self,
        generation: Option<u64>,
        f: impl FnOnce(&mut Replay) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let execute = move |chain: &mut Replay| {
            if let Some(expected) = generation
                && chain.position()?.1 != expected
            {
                return Err("stale peer work".into());
            }
            f(chain)
        };
        let Self::Running(queue) = self;
        let (tx, rx) = mpsc::sync_channel(1);
        let start = Instant::now();
        let job: Job = (
            start,
            Box::new(move |chain| {
                let value = execute(chain)?;
                chain.position()?;
                tx.try_send(value).map_err(|_| "worker lost reply".into())
            }),
        );
        // Back off briefly if the bounded queue is full instead of failing transiently.
        let mut pending = Some(job);
        loop {
            match queue.try_send(pending.take().expect("job")) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(j)) => {
                    pending = Some(j);
                    thread::sleep(Duration::from_millis(5));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err("driver unavailable".into());
                }
            }
        }
        let value = rx.recv().map_err(|_| "driver reply: stopping")?;
        if start.elapsed() >= DEADLINE {
            eprintln!(
                "WARN slow_op op=owner_call elapsed_ms={} threshold_ms={}",
                start.elapsed().as_millis(),
                DEADLINE.as_millis()
            );
        }
        Ok(value)
    }
}

#[derive(Debug)]
enum Failure {
    Host(String),
    Peer(String),
    LocalBusy(String),
    MissingHistory(subcoin_node::MissingHistoryRange),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Host(error)
    }
}

impl From<subcoin_node::NodeError> for Failure {
    fn from(error: subcoin_node::NodeError) -> Self {
        Self::Host(error.to_string())
    }
}

pub(crate) struct PublicPeers {
    pool: crate::peers::PeerPool,
    epoch: Instant,
    save_path: Option<PathBuf>,
}

impl PublicPeers {
    #[cfg(test)]
    pub(crate) fn new(initial_seeds: Vec<SocketAddr>) -> Result<Self> {
        let epoch = Instant::now();
        Ok(Self {
            pool: crate::peers::PeerPool::new(initial_seeds, mono_secs(epoch), now()?),
            epoch,
            save_path: None,
        })
    }

    pub(crate) fn load_or_new(datadir: &Path, initial_seeds: Vec<SocketAddr>) -> Result<Self> {
        let epoch = Instant::now();
        let mono = mono_secs(epoch);
        let wall = now()?;
        let path = datadir.join("peers.json");
        let mut pool = crate::peers::PeerPool::new(Vec::new(), mono, wall);
        if path.exists()
            && let Err(e) = pool.load_from_path(&path, mono, wall)
        {
            eprintln!(
                "WARN peers_load path={} err={e}; starting fresh",
                path.display()
            );
        }
        if !initial_seeds.is_empty() {
            pool.ingest_seeds(&initial_seeds, mono, wall);
        }
        Ok(Self {
            pool,
            epoch,
            save_path: Some(path),
        })
    }

    fn save(&self) {
        let Some(path) = &self.save_path else {
            return;
        };
        let Ok(wall) = now() else {
            return;
        };
        if let Err(e) = self.pool.save_to_path(path, mono_secs(self.epoch), wall) {
            eprintln!("WARN peers_save path={} err={e}", path.display());
        }
    }

    #[cfg(test)]
    fn mono(&self) -> u64 {
        mono_secs(self.epoch)
    }
}

fn classify_outcome(
    failure: Option<Failure>,
    failed_source: Option<(SocketAddr, peer::PeerError)>,
    incomplete: bool,
) -> Option<Failure> {
    if let Some(f) = failure {
        return Some(f);
    }
    if let Some((_, err)) = failed_source {
        return Some(Failure::Peer(err.to_string()));
    }
    if incomplete {
        return Some(Failure::Host("incomplete download".into()));
    }
    None
}

fn call_with_busy_retry<T>(
    stop: &AtomicBool,
    mut f: impl FnMut() -> Result<Admission<T>>,
) -> std::result::Result<Admission<T>, Failure> {
    for attempt in 0..=BUSY_MAX_RETRIES {
        if stop.load(Ordering::Acquire) {
            return Err(Failure::Host("stopping".into()));
        }
        match f()? {
            Admission::Busy(reason) if attempt < BUSY_MAX_RETRIES => {
                let wait = Duration::from_millis((50u64 << attempt.min(2)).min(200));
                thread::park_timeout(wait);
                if stop.load(Ordering::Acquire) {
                    return Err(Failure::Host("stopping".into()));
                }
                let _ = reason;
            }
            other => return Ok(other),
        }
    }
    Ok(Admission::Busy("local storage busy".into()))
}

type HeaderTargets = std::result::Result<Vec<(subcoin_p2p::sync::BlockHash, u32)>, String>;

/// Validate headers through `owner`, returning targets + known-prefix skip.
fn validate_public_headers<'a>(
    owner: &'a mut Owner<'_>,
    generation: u64,
    cfg: &'a Config,
    live: &'a Live<'_>,
    validation: &'a mut Option<Failure>,
    skip: &'a mut usize,
) -> impl FnOnce(&[[u8; 80]]) -> HeaderTargets + 'a {
    move |raw: &[[u8; 80]]| {
        if let (Some(addr), Some(first)) = (cfg.history, raw.first())
            && let Err(e) = ensure_history(owner, generation, addr, first, cfg)
        {
            *validation = Some(e);
            return Err("history unavailable".into());
        }
        let raw_vec = raw.to_vec();
        let outcome = call_with_busy_retry(live.stop, || {
            let raw_clone = raw_vec.clone();
            owner.call(Some(generation), move |chain| {
                let tips = match chain.try_download_headers(&raw_clone, now()?)? {
                    Admission::Accepted(tips) => tips,
                    Admission::Refused(reason) => return Ok(Admission::Refused(reason)),
                    Admission::Busy(reason) => return Ok(Admission::Busy(reason)),
                    Admission::MissingHistory(r) => return Ok(Admission::MissingHistory(r)),
                };
                let mut known = 0;
                for tip in &tips {
                    if !chain.known(tip.hash)? {
                        break;
                    }
                    known += 1;
                }
                Ok(Admission::Accepted((
                    tips.into_iter()
                        .map(|t| (t.hash, t.height))
                        .collect::<Vec<_>>(),
                    known,
                )))
            })
        });
        match outcome {
            Ok(Admission::Accepted((targets, known))) => {
                if let Some(&(_, max_h)) = targets.last() {
                    live.runtime.record_header_height(max_h);
                }
                *skip = known;
                Ok(targets)
            }
            Ok(Admission::Refused(e)) => {
                *validation = Some(Failure::Peer(e));
                Err("header validation failed".into())
            }
            Ok(Admission::Busy(e)) => {
                *validation = Some(Failure::LocalBusy(e));
                Err("local storage busy".into())
            }
            Ok(Admission::MissingHistory(r)) => {
                *validation = Some(Failure::MissingHistory(r));
                Err("missing pruned history".into())
            }
            Err(f) => {
                *validation = Some(f);
                Err("header validation failed".into())
            }
        }
    }
}

fn ensure_history(
    owner: &mut Owner<'_>,
    generation: u64,
    addr: SocketAddr,
    header: &[u8; 80],
    cfg: &Config,
) -> std::result::Result<(), Failure> {
    let mut parent = [0; 32];
    parent.copy_from_slice(&header[4..36]);
    if let Some(plan) = owner.call(Some(generation), move |c| c.deep_plan(parent))? {
        let batch = super::history::fetch(addr, now()?, plan, cfg.network)
            .map_err(|e| Failure::Peer(e.to_string()))?;
        match owner.call(Some(generation), move |c| c.restore_deep(batch, now()?))? {
            Admission::Accepted(()) => {}
            Admission::Refused(e) => return Err(Failure::Peer(e)),
            Admission::Busy(e) => return Err(Failure::LocalBusy(e)),
            Admission::MissingHistory(r) => return Err(Failure::MissingHistory(r)),
        }
    }
    Ok(())
}

fn recover_missing_history(
    owner: &mut Owner<'_>,
    generation: u64,
    cfg: &Config,
    range: subcoin_node::MissingHistoryRange,
) -> std::result::Result<bool, Failure> {
    let Some(addr) = cfg.history else {
        eprintln!(
            "WARN missing_history floor={} fork_height={} seq={}; configure --history-peer to reorg below prune floor",
            range.floor, range.fork_height, range.seq
        );
        return Ok(false);
    };
    let net = cfg.network;
    match owner.call(Some(generation), move |c| {
        super::history::restore_streaming(c, addr, now()?, net)
    })? {
        Admission::Accepted(()) => Ok(true),
        Admission::Refused(e) => Err(Failure::Peer(e)),
        Admission::Busy(e) => Err(Failure::LocalBusy(e)),
        Admission::MissingHistory(r) => Err(Failure::MissingHistory(r)),
    }
}

fn admit_batch(
    owner: &mut Owner<'_>,
    live: &Live<'_>,
    cfg: &Config,
    mut generation: u64,
    items: Vec<(SocketAddr, [u8; 32], Vec<u8>)>,
) -> std::result::Result<(u64, u32, bool), (SocketAddr, Failure)> {
    if items.is_empty() {
        let (tip, cur_gen) = owner
            .call(Some(generation), |c| c.position())
            .map_err(|e| (SocketAddr::from(([0, 0, 0, 0], 0)), Failure::from(e)))?;
        return Ok((cur_gen, tip.height, false));
    }
    let (cur_tip, _) = owner
        .call(Some(generation), |c| c.position())
        .map_err(|e| (items[0].0, Failure::from(e)))?;
    // Use fast cross-block ExtendBatch ONLY when all blocks form a direct chain
    // extending the active tip; fall back to single-block admit on any fork/side-branch.
    let mut is_direct_chain = items[0].2.get(4..36) == Some(cur_tip.hash.as_slice());
    if is_direct_chain {
        for pair in items.windows(2) {
            if pair[1].2.get(4..36) != Some(pair[0].1.as_slice()) {
                is_direct_chain = false;
                break;
            }
        }
    }
    if is_direct_chain && !items.is_empty() {
        let mut sources: Vec<SocketAddr> = Vec::with_capacity(items.len());
        let mut raws: Vec<Vec<u8>> = Vec::with_capacity(items.len());
        for (src, _, body) in items {
            sources.push(src);
            raws.push(body);
        }
        let mut offset = 0usize;
        let mut last_height = cur_tip.height;
        while !raws.is_empty() {
            let start_offset = offset;
            let wall = now().map_err(|e| (sources[start_offset], Failure::from(e)))?;
            let batch_res = call_with_busy_retry_batch(live.stop, raws, |raws_attempt| {
                let job = owner.call(Some(generation), move |c| {
                    c.prepare_batch(raws_attempt, wall)
                })?;
                let checked = live
                    .activity
                    .run(live.deadline, "verify_batch", || job.verify(&live.crypto));
                Ok(owner.call(Some(generation), move |c| c.publish_batch(checked))?)
            })
            .map_err(|e| (sources[start_offset], e))?;

            let committed_n = batch_res.committed.len();
            if let Some(last) = batch_res.committed.last() {
                generation = last.generation;
                last_height = last.tip.height;
            }
            offset += committed_n;
            raws = batch_res.uncommitted_raws;

            match batch_res.failed {
                None => break,
                Some((rel_idx, Admission::Refused(reason))) => {
                    let bad_src = attribute_batch_source(&sources, start_offset, rel_idx);
                    return Err((bad_src, Failure::Peer(reason)));
                }
                Some((rel_idx, Admission::Busy(reason))) => {
                    if committed_n > 0 && !raws.is_empty() {
                        continue;
                    }
                    let bad_src = attribute_batch_source(&sources, start_offset, rel_idx);
                    return Err((bad_src, Failure::LocalBusy(reason)));
                }
                Some((rel_idx, Admission::MissingHistory(range))) => {
                    let bad_src = attribute_batch_source(&sources, start_offset, rel_idx);
                    return Err((bad_src, Failure::MissingHistory(range)));
                }
                Some((_, Admission::Accepted(()))) => break,
            }
        }
        return Ok((generation, last_height, true));
    }

    let mut last_h = cur_tip.height;
    let mut any_active = false;
    for (src, hash, block) in items {
        let (next, tip_h, active) =
            admit(owner, live, cfg, generation, hash, block).map_err(|e| (src, e))?;
        generation = next;
        last_h = tip_h;
        any_active |= active;
    }
    Ok((generation, last_h, any_active))
}

fn attribute_batch_source(
    sources: &[SocketAddr],
    start_offset: usize,
    rel_idx: usize,
) -> SocketAddr {
    sources
        .get(start_offset.saturating_add(rel_idx))
        .copied()
        .unwrap_or(sources[0])
}

fn call_with_busy_retry_batch<F>(
    stop: &AtomicBool,
    mut raws: Vec<Vec<u8>>,
    mut f: F,
) -> std::result::Result<subcoin_node::direct::BatchAdmission, Failure>
where
    F: FnMut(Vec<Vec<u8>>) -> std::result::Result<subcoin_node::direct::BatchAdmission, Failure>,
{
    let mut backoff = Duration::from_millis(50);
    for attempt in 0..=BUSY_MAX_RETRIES {
        let res = f(raws)?;
        let is_pure_busy =
            res.committed.is_empty() && matches!(res.failed, Some((_, Admission::Busy(_))));
        if !is_pure_busy {
            return Ok(res);
        }
        if attempt == BUSY_MAX_RETRIES
            || stop.load(Ordering::Acquire)
            || res.uncommitted_raws.is_empty()
        {
            return Ok(res);
        }
        raws = res.uncommitted_raws;
        thread::park_timeout(backoff);
        backoff = (backoff * 2).min(Duration::from_millis(400));
    }
    unreachable!("loop returns on final attempt")
}

fn admit(
    owner: &mut Owner<'_>,
    live: &Live<'_>,
    cfg: &Config,
    generation: u64,
    hash: [u8; 32],
    block: Vec<u8>,
) -> std::result::Result<(u64, u32, bool), Failure> {
    let mut restored_once = false;
    loop {
        let wall = now()?;
        let block_for_attempt = block.clone();
        let admitted = call_with_busy_retry(live.stop, || {
            let raw = block_for_attempt.clone();
            let job = owner.call(Some(generation), move |c| c.prepare(raw, wall))?;
            let checked = live
                .activity
                .run(live.deadline, "verify_block", || job.verify(&live.crypto));
            owner.call(Some(generation), move |c| c.publish(checked))
        })?;
        match admitted {
            Admission::Accepted(receipt) => {
                let (tip, next) = owner.call(Some(receipt.generation), |c| c.position())?;
                if receipt.tip != tip || generation.checked_add(1) != Some(next) {
                    return Err(Failure::Host("publication mismatch".into()));
                }
                let active = tip.hash == hash;
                return Ok((next, tip.height, active));
            }
            Admission::Refused(reason) => return Err(Failure::Peer(reason)),
            Admission::Busy(reason) => return Err(Failure::LocalBusy(reason)),
            Admission::MissingHistory(range) => {
                if !restored_once && recover_missing_history(owner, generation, cfg, range)? {
                    restored_once = true;
                    continue;
                }
                return Err(Failure::MissingHistory(range));
            }
        }
    }
}

#[cfg(test)]
fn prune_live(
    queue: &SyncSender<Job>,
    generation: u64,
    stop: &AtomicBool,
) -> std::result::Result<(), Failure> {
    use subcoin_node::direct::PruneStep;
    let until = Instant::now() + DEADLINE;
    while !stop.load(Ordering::Acquire) {
        match Owner::Running(queue).call(Some(generation), Replay::prune_step)? {
            PruneStep::Idle => break,
            PruneStep::Deferred if Instant::now() >= until => break,
            PruneStep::Deferred => thread::park_timeout(POLL),
            PruneStep::Applied(_) => {}
        }
    }
    Ok(())
}

fn segments_total_bytes(datadir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(datadir.join("segments")) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok()?.metadata().ok().map(|m| m.len()))
        .sum()
}

/// Incremental prune and low-disk guard during IBD and steady state.
/// In `--ibd-cache` mode, UTXO flushes are driven by `CoinCache::needs_flush()`
/// (resident dirty memory >= 50% `--dbcache` or `max_redo_lag`), disk-target
/// pressure (`--prune-target-mib`), low free space, or clean shutdown.
#[allow(clippy::too_many_arguments)]
fn maintain_storage(
    owner: &mut Owner<'_>,
    cfg: &Config,
    generation: u64,
    tip_height: u32,
    since_checkpoint: &mut usize,
    since_prune_check: &mut usize,
    since_disk_check: &mut usize,
    stop: &AtomicBool,
) -> std::result::Result<(), Failure> {
    const PRUNE_WINDOW: u32 = 64;
    let _ = since_checkpoint;
    if cfg.prune {
        *since_prune_check += 1;
        if *since_prune_check >= PRUNE_CHECK_EVERY && tip_height >= cfg.prune_retain {
            *since_prune_check = 0;
            let over_target_bytes = cfg.prune_target_mib.is_some_and(|target_mib| {
                segments_total_bytes(&cfg.datadir) > target_mib.saturating_mul(1024 * 1024)
            });
            let need_target_prune = cfg.prune_target_mib.is_none() || over_target_bytes;
            if need_target_prune {
                let safe_retain = tip_height.saturating_sub(cfg.prune_retain);
                let (mut coins_h, floor) = owner.call(Some(generation), |c| {
                    Ok((c.coins_height()?, c.current_floor()?))
                })?;
                // Force a CoinCache flush ONLY when `--prune-target-mib` disk
                // pressure requires reclaiming segments beyond `coins_height`.
                if cfg.ibd_cache && over_target_bytes && coins_h < safe_retain {
                    match owner.call(Some(generation), |c| c.checkpoint_coins()) {
                        Ok(()) => {
                            coins_h = owner.call(Some(generation), |c| c.coins_height())?;
                        }
                        Err(subcoin_node::NodeError::Fault(subcoin_node::direct::Fault::Busy)) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                let cutoff = safe_retain.min(coins_h);
                if floor.saturating_add(PRUNE_WINDOW) <= cutoff {
                    for _ in 0..8 {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if let Some(target_mib) = cfg.prune_target_mib
                            && segments_total_bytes(&cfg.datadir)
                                <= target_mib.saturating_mul(1024 * 1024)
                        {
                            break;
                        }
                        let cur_floor = owner.call(Some(generation), |c| c.current_floor())?;
                        if cur_floor.saturating_add(PRUNE_WINDOW) > cutoff {
                            break;
                        }
                        match owner.call(Some(generation), Replay::prune_step)? {
                            subcoin_node::direct::PruneStep::Applied(_) => {}
                            subcoin_node::direct::PruneStep::Idle
                            | subcoin_node::direct::PruneStep::Deferred => break,
                        }
                    }
                }
            }
        }
    }
    *since_disk_check += 1;
    if *since_disk_check >= DISK_CHECK_EVERY {
        *since_disk_check = 0;
        let free_mib = disk_free_mib(&cfg.datadir);
        if free_mib > 0 && free_mib < cfg.min_free_mib {
            eprintln!(
                "WARN low_disk_space free_mib={free_mib} min_free_mib={}",
                cfg.min_free_mib
            );
            if cfg.ibd_cache {
                match owner.call(Some(generation), |c| c.checkpoint_coins()) {
                    Ok(()) => *since_checkpoint = 0,
                    Err(subcoin_node::NodeError::Fault(subcoin_node::direct::Fault::Busy)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            if cfg.prune {
                let (coins_h, floor) = owner.call(Some(generation), |c| {
                    Ok((c.coins_height()?, c.current_floor()?))
                })?;
                let cutoff = tip_height.saturating_sub(cfg.prune_retain).min(coins_h);
                if floor.saturating_add(PRUNE_WINDOW) <= cutoff {
                    let _ = owner.call(Some(generation), Replay::prune_step)?;
                }
            }
        }
    }
    Ok(())
}

struct ProgressLogger {
    blocks_since: usize,
    last_log: Instant,
}

impl ProgressLogger {
    fn new() -> Self {
        Self {
            blocks_since: 0,
            last_log: Instant::now(),
        }
    }

    fn maybe_log(
        &mut self,
        owner: &mut Owner<'_>,
        runtime: &RuntimeState,
        height: u32,
        force: bool,
    ) {
        self.blocks_since += 1;
        if !force
            && self.blocks_since < PROGRESS_LOG_BLOCKS
            && self.last_log.elapsed() < PROGRESS_LOG_INTERVAL
        {
            return;
        }
        self.blocks_since = 0;
        self.last_log = Instant::now();
        if let Ok((coins_h, floor, wal, dbcache)) = owner.call(None, |c| {
            Ok((
                c.coins_height()?,
                c.current_floor()?,
                c.wal_bytes(),
                c.dbcache_bytes(),
            ))
        }) {
            eprintln!(
                "INFO sync height={height} best_header={} coins_height={coins_h} prune_floor={floor} peers={} netgroups={} wal_mib={} dbcache_mib={}",
                runtime.best_header_height.load(Ordering::Acquire),
                runtime.peers_connected.load(Ordering::Acquire),
                runtime.unique_netgroups.load(Ordering::Acquire),
                wal / (1024 * 1024),
                dbcache / (1024 * 1024),
            );
        }
    }
}

fn round(
    owner: &mut Owner<'_>,
    cfg: &Config,
    live: &Live<'_>,
    since_checkpoint: &mut usize,
    since_prune: &mut usize,
    since_disk: &mut usize,
    progress: &mut ProgressLogger,
) -> std::result::Result<(), Failure> {
    let mut available = false;
    let mut last = String::from("no configured peers");
    for &addr in &cfg.peers {
        if live.stop.load(Ordering::Acquire) {
            break;
        }
        match session(
            owner,
            addr,
            cfg,
            live,
            since_checkpoint,
            since_prune,
            since_disk,
            progress,
        ) {
            Ok(()) => available = true,
            Err(Failure::Peer(e)) => last = e,
            Err(Failure::LocalBusy(e)) => {
                eprintln!("WARN local_busy err={e}; retrying later");
                thread::park_timeout(Duration::from_millis(200));
            }
            Err(Failure::MissingHistory(_)) => {}
            Err(error) => return Err(error),
        }
    }
    if available {
        Ok(())
    } else {
        Err(Failure::Peer(last))
    }
}

#[allow(clippy::too_many_arguments)]
fn session(
    owner: &mut Owner<'_>,
    addr: SocketAddr,
    cfg: &Config,
    live: &Live<'_>,
    since_checkpoint: &mut usize,
    since_prune: &mut usize,
    since_disk: &mut usize,
    progress: &mut ProgressLogger,
) -> std::result::Result<(), Failure> {
    let (tip, mut generation, locator) = owner.call(None, |chain| {
        let (tip, generation) = chain.position()?;
        Ok((tip, generation, peer::active_locator(chain)?))
    })?;
    let mut current = tip.hash;
    let mut peer = peer::Peer::connect(addr, tip.height, now()?, locator, cfg.network)
        .map_err(Failure::Peer)?;
    let mut download_pool = peer::window::DownloadPool::new();
    live.runtime.peers_connected.store(1, Ordering::Release);
    loop {
        if live.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut validation = Ok(());
        let mut skip = 0;
        let result = peer.headers(current, |raw| {
            if let (Some(addr), Some(first)) = (cfg.history, raw.first())
                && let Err(e) = ensure_history(owner, generation, addr, first, cfg)
            {
                validation = Err(e);
                return Err("history unavailable".into());
            }
            let raw_vec = raw.to_vec();
            let checked = call_with_busy_retry(live.stop, || {
                let raw_clone = raw_vec.clone();
                owner.call(Some(generation), move |chain| {
                    let tips = match chain.try_download_headers(&raw_clone, now()?)? {
                        Admission::Accepted(tips) => tips,
                        Admission::Refused(reason) => return Ok(Admission::Refused(reason)),
                        Admission::Busy(reason) => return Ok(Admission::Busy(reason)),
                        Admission::MissingHistory(r) => return Ok(Admission::MissingHistory(r)),
                    };
                    let mut known = 0;
                    for tip in &tips {
                        if !chain.known(tip.hash)? {
                            break;
                        }
                        known += 1;
                    }
                    Ok(Admission::Accepted((
                        tips.into_iter()
                            .map(|t| (t.hash, t.height))
                            .collect::<Vec<_>>(),
                        known,
                    )))
                })
            });
            match checked {
                Ok(Admission::Accepted((targets, known))) => {
                    if let Some(&(_, max_h)) = targets.last() {
                        live.runtime.record_header_height(max_h);
                    }
                    skip = known;
                    Ok(targets)
                }
                Ok(Admission::Refused(e)) => {
                    validation = Err(Failure::Peer(e));
                    Err("header validation failed".into())
                }
                Ok(Admission::Busy(e)) => {
                    validation = Err(Failure::LocalBusy(e));
                    Err("local storage busy".into())
                }
                Ok(Admission::MissingHistory(r)) => {
                    validation = Err(Failure::MissingHistory(r));
                    Err("missing pruned history".into())
                }
                Err(f) => {
                    validation = Err(f);
                    Err("header validation failed".into())
                }
            }
        });
        validation?;
        let headers = result.map_err(Failure::Peer)?;
        let Some(&(_, last, _)) = headers.last() else {
            return Ok(());
        };
        if last == current {
            return Err(Failure::Peer("header response did not advance".into()));
        }
        current = last;
        let pending = &headers[skip..];
        let mut expected = pending.iter();
        let mut failure = None;
        if !pending.is_empty() {
            let outcome = download_pool.download_pipelined_batched(
                &mut peer,
                &cfg.peers,
                tip.height,
                now()?,
                pending,
                PIPELINE_STALL_TIMEOUT,
                |batch| {
                    let apply = || -> std::result::Result<(), Failure> {
                        if live.stop.load(Ordering::Acquire) {
                            return Err(Failure::Host("stopping".into()));
                        }
                        let mut validated_items = Vec::with_capacity(batch.len());
                        for (src, _hdr, hash, height, block) in batch {
                            let Some(&(header, wanted, h)) = expected.next() else {
                                return Err(Failure::Host("unrequested completion".into()));
                            };
                            if hash != wanted || height != h || !block.starts_with(&header) {
                                return Err(Failure::Peer(
                                    "unexpected block header or order".into(),
                                ));
                            }
                            validated_items.push((src, hash, block));
                        }
                        let n = validated_items.len();
                        let (next, tip_h, active) =
                            admit_batch(owner, live, cfg, generation, validated_items)
                                .map_err(|(_, e)| e)?;
                        generation = next;
                        if active {
                            *since_prune = since_prune.saturating_add(n.saturating_sub(1));
                            *since_disk = since_disk.saturating_add(n.saturating_sub(1));
                            progress.blocks_since =
                                progress.blocks_since.saturating_add(n.saturating_sub(1));
                            maintain_storage(
                                owner,
                                cfg,
                                generation,
                                tip_h,
                                since_checkpoint,
                                since_prune,
                                since_disk,
                                live.stop,
                            )?;
                            progress.maybe_log(
                                owner,
                                live.runtime,
                                tip_h,
                                !live.runtime.ibd.load(Ordering::Acquire),
                            );
                        }
                        Ok(())
                    };
                    apply().map_err(|e| {
                        failure = Some(e);
                        String::from("body admission stopped")
                    })
                },
            );
            if let Some(err) = failure {
                return Err(err);
            }
            if let Some((_, err)) = outcome.failed_source {
                return Err(Failure::Peer(err.to_string()));
            }
            if expected.next().is_some() {
                return Err(Failure::Host("incomplete download".into()));
            }
        }
        if headers.len() < subcoin_p2p::sync::MAX_HEADERS_RESULTS {
            return Ok(());
        }
    }
}

/// Decide whether a secondary sweep returned new valid headers that should promote it to lead.
fn should_promote_secondary(headers_len: usize, known_prefix: usize) -> bool {
    known_prefix < headers_len
}

fn sync_and_refresh_public(
    cfg: &Config,
    queue: &SyncSender<Job>,
    live: &Live<'_>,
    mut public_peers: PublicPeers,
) -> Result<()> {
    struct SaveGuard<'a>(&'a PublicPeers);
    impl Drop for SaveGuard<'_> {
        fn drop(&mut self) {
            self.0.save();
        }
    }
    let epoch = public_peers.epoch;
    let mut active: Option<(SocketAddr, peer::Peer, Instant)> = None;
    let mut download_pool = peer::window::DownloadPool::new();
    let mut last_secondary_check = Instant::now();
    let mut last_peers_save = Instant::now();
    let mut rotate_prefer_untried = false;
    let mut use_rotation_candidates = false;
    let mut since_checkpoint = 0usize;
    let mut since_prune = 0usize;
    let mut since_disk = 0usize;
    let mut progress = ProgressLogger::new();

    let result: Result<()> = (|| {
        'outer: loop {
            if live.stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let ibd = live.runtime.ibd.load(Ordering::Acquire);
            let mono = mono_secs(epoch);
            let wall = now()?;
            if public_peers.pool.needs_reseed(mono, wall, ibd) {
                public_peers.pool.mark_reseed_attempt(mono);
                match crate::discovery::resolve_mainnet_seeds(64) {
                    Ok(addrs) => {
                        public_peers
                            .pool
                            .ingest_seeds(&addrs, mono_secs(epoch), now()?);
                    }
                    Err(e) => {
                        eprintln!("WARN dns_seed err={e}");
                    }
                }
            }
            if last_peers_save.elapsed() >= PEERS_SAVE_INTERVAL {
                last_peers_save = Instant::now();
                public_peers.save();
            }
            if active.is_none() {
                let candidates = if use_rotation_candidates {
                    use_rotation_candidates = false;
                    public_peers.pool.select_rotation_candidates(
                        rotate_prefer_untried,
                        mono_secs(epoch),
                        now()?,
                        ibd,
                        crate::peers::TARGET_ACTIVE,
                    )
                } else {
                    public_peers.pool.select_candidates(
                        mono_secs(epoch),
                        now()?,
                        ibd,
                        crate::peers::TARGET_ACTIVE,
                    )
                };
                if candidates.is_empty() {
                    live.runtime
                        .update_pool_stats(&public_peers.pool, mono_secs(epoch), now()?, 0);
                    thread::park_timeout(REFRESH);
                    continue;
                }
                let (tip, locator) = match Owner::Running(queue)
                    .call(None, |c| Ok((c.position()?.0, peer::active_locator(c)?)))
                {
                    Ok(v) => v,
                    Err(_) if live.stop.load(Ordering::Acquire) => return Ok(()),
                    Err(e) => return Err(e),
                };
                let loc_hashes: Vec<_> = locator.hashes().to_vec();
                let (connected, failures) = peer::Peer::connect_first_parallel(
                    &candidates,
                    tip.height,
                    now()?,
                    loc_hashes,
                    cfg.network,
                    true,
                    4,
                );
                for (addr, err) in failures {
                    record_peer_error(&mut public_peers.pool, addr, mono_secs(epoch), &err);
                }
                match connected {
                    Some((addr, p)) => active = Some((addr, p, Instant::now())),
                    None => {
                        live.runtime.update_pool_stats(
                            &public_peers.pool,
                            mono_secs(epoch),
                            now()?,
                            0,
                        );
                        thread::park_timeout(REFRESH);
                        continue;
                    }
                }
            }
            let Some((lead, mut peer, connected_at)) = active.take() else {
                continue;
            };
            let (tip, mut generation, locator) = match Owner::Running(queue).call(None, |c| {
                let (tip, generation) = c.position()?;
                Ok((tip, generation, peer::active_locator(c)?))
            }) {
                Ok(v) => v,
                Err(_) if live.stop.load(Ordering::Acquire) => return Ok(()),
                Err(e) => return Err(e),
            };
            let mut current = tip.hash;
            let mut first_page = true;
            let mut lead_failed = false;
            loop {
                if live.stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let mut validation: Option<Failure> = None;
                let mut skip = 0usize;
                let headers = if first_page {
                    peer.start_sweep(
                        locator.clone(),
                        current,
                        validate_public_headers(
                            &mut Owner::Running(queue),
                            generation,
                            cfg,
                            live,
                            &mut validation,
                            &mut skip,
                        ),
                    )
                } else {
                    peer.next_headers_page(
                        current,
                        validate_public_headers(
                            &mut Owner::Running(queue),
                            generation,
                            cfg,
                            live,
                            &mut validation,
                            &mut skip,
                        ),
                    )
                };
                first_page = false;
                if let Some(v) = validation {
                    match v {
                        Failure::Host(e) => {
                            if live.stop.load(Ordering::Acquire) {
                                return Ok(());
                            }
                            return Err(e.into());
                        }
                        Failure::LocalBusy(e) => {
                            eprintln!("WARN local_busy err={e}; backing off");
                            active = Some((lead, peer, connected_at));
                            thread::park_timeout(Duration::from_millis(200));
                            continue 'outer;
                        }
                        Failure::MissingHistory(range) => {
                            let _ = recover_missing_history(
                                &mut Owner::Running(queue),
                                generation,
                                cfg,
                                range,
                            );
                            active = Some((lead, peer, connected_at));
                            thread::park_timeout(REFRESH);
                            continue 'outer;
                        }
                        Failure::Peer(_) => {
                            public_peers.pool.record_refusal(lead, mono_secs(epoch));
                            active = None;
                            continue 'outer;
                        }
                    }
                }
                let headers = match headers {
                    Ok(h) => h,
                    Err(e) => {
                        record_peer_error(&mut public_peers.pool, lead, mono_secs(epoch), &e);
                        active = None;
                        continue 'outer;
                    }
                };
                let learned = peer.take_learned_addrs();
                if !learned.is_empty() {
                    public_peers
                        .pool
                        .ingest_learned(lead.ip(), &learned, mono_secs(epoch), now()?);
                }
                let Some(&(_, last, _)) = headers.last() else {
                    break;
                };
                if last == current {
                    break;
                }
                current = last;
                let pending = &headers[skip..];
                if !pending.is_empty() {
                    let ibd_now = live.runtime.ibd.load(Ordering::Acquire);
                    let mut pool_addrs = vec![lead];
                    for h in
                        public_peers
                            .pool
                            .select_helpers(lead, mono_secs(epoch), now()?, ibd_now, 7)
                    {
                        if h != lead && !pool_addrs.contains(&h) {
                            pool_addrs.push(h);
                        }
                    }
                    let connected_count = 1 + download_pool.helper_addrs().len() as u32;
                    live.runtime.update_pool_stats(
                        &public_peers.pool,
                        mono_secs(epoch),
                        now()?,
                        connected_count,
                    );
                    let mut expected = pending.iter();
                    let mut failure: Option<Failure> = None;
                    let mut failure_src: Option<SocketAddr> = None;
                    let outcome = download_pool.download_pipelined_batched(
                        &mut peer,
                        &pool_addrs,
                        tip.height,
                        now()?,
                        pending,
                        PIPELINE_STALL_TIMEOUT,
                        |batch| {
                            let apply = || -> std::result::Result<(), (SocketAddr, Failure)> {
                                if live.stop.load(Ordering::Acquire) {
                                    let src = batch.first().map_or(lead, |b| b.0);
                                    return Err((src, Failure::Host("stopping".into())));
                                }
                                let mut validated_items = Vec::with_capacity(batch.len());
                                for (src, _hdr, hash, height, block) in batch {
                                    let Some(&(header, wanted, h)) = expected.next() else {
                                        return Err((
                                            src,
                                            Failure::Host("unrequested completion".into()),
                                        ));
                                    };
                                    if hash != wanted || height != h || !block.starts_with(&header)
                                    {
                                        return Err((
                                            src,
                                            Failure::Peer(
                                                "unexpected block header or order".into(),
                                            ),
                                        ));
                                    }
                                    validated_items.push((src, hash, block));
                                }
                                let n = validated_items.len();
                                let first_src = validated_items.first().map_or(lead, |x| x.0);
                                let (next, tip_h, active_flag) = admit_batch(
                                    &mut Owner::Running(queue),
                                    live,
                                    cfg,
                                    generation,
                                    validated_items,
                                )?;
                                generation = next;
                                if active_flag {
                                    since_prune = since_prune.saturating_add(n.saturating_sub(1));
                                    since_disk = since_disk.saturating_add(n.saturating_sub(1));
                                    progress.blocks_since =
                                        progress.blocks_since.saturating_add(n.saturating_sub(1));
                                    maintain_storage(
                                        &mut Owner::Running(queue),
                                        cfg,
                                        generation,
                                        tip_h,
                                        &mut since_checkpoint,
                                        &mut since_prune,
                                        &mut since_disk,
                                        live.stop,
                                    )
                                    .map_err(|e| (first_src, e))?;
                                    progress.maybe_log(
                                        &mut Owner::Running(queue),
                                        live.runtime,
                                        tip_h,
                                        !live.runtime.ibd.load(Ordering::Acquire),
                                    );
                                }
                                Ok(())
                            };
                            apply().map_err(|(src, e)| {
                                failure_src = Some(src);
                                failure = Some(e);
                                "body admission stopped".to_string()
                            })
                        },
                    );
                    for s in &outcome.helper_successes {
                        if !outcome.peer_failures.iter().any(|(a, _)| a == s) {
                            public_peers
                                .pool
                                .record_success(*s, mono_secs(epoch), now()?);
                        }
                    }
                    for (f, err) in &outcome.peer_failures {
                        if *f == lead {
                            lead_failed = true;
                        }
                        record_peer_error(&mut public_peers.pool, *f, mono_secs(epoch), err);
                    }
                    if let Some((src, err)) = &outcome.failed_source {
                        if *src == lead {
                            lead_failed = true;
                        }
                        if !outcome.peer_failures.iter().any(|(a, _)| a == src) {
                            record_peer_error(&mut public_peers.pool, *src, mono_secs(epoch), err);
                        }
                    }
                    if let Some(Failure::Peer(e)) = &failure
                        && *e == "unexpected block header or order"
                    {
                        public_peers
                            .pool
                            .record_misbehavior(failure_src.unwrap_or(lead), mono_secs(epoch));
                    } else if let Some(Failure::Peer(_)) = &failure {
                        public_peers
                            .pool
                            .record_refusal(failure_src.unwrap_or(lead), mono_secs(epoch));
                    }
                    if let Some(f) =
                        classify_outcome(failure, outcome.failed_source, expected.next().is_some())
                    {
                        match f {
                            Failure::Host(e) => {
                                if live.stop.load(Ordering::Acquire) {
                                    return Ok(());
                                }
                                return Err(e.into());
                            }
                            Failure::LocalBusy(e) => {
                                eprintln!("WARN local_busy err={e}; retrying");
                                active = Some((lead, peer, connected_at));
                                thread::park_timeout(Duration::from_millis(200));
                                continue 'outer;
                            }
                            Failure::MissingHistory(_) => {
                                active = Some((lead, peer, connected_at));
                                thread::park_timeout(REFRESH);
                                continue 'outer;
                            }
                            Failure::Peer(_) => {
                                active = None;
                                continue 'outer;
                            }
                        }
                    }
                }
                if headers.len() < subcoin_p2p::sync::MAX_HEADERS_RESULTS {
                    break;
                }
            }
            if lead_failed {
                continue;
            }
            public_peers
                .pool
                .record_success(lead, mono_secs(epoch), now()?);
            let connected_count = 1 + download_pool.helper_addrs().len() as u32;
            live.runtime.update_pool_stats(
                &public_peers.pool,
                mono_secs(epoch),
                now()?,
                connected_count,
            );
            if live.runtime.ibd.swap(false, Ordering::AcqRel) {
                if let Ok((cur_tip, _)) = Owner::Running(queue).call(None, |c| c.position()) {
                    progress.maybe_log(
                        &mut Owner::Running(queue),
                        live.runtime,
                        cur_tip.height,
                        true,
                    );
                }
                if cfg.oneshot {
                    live.runtime.oneshot_done.store(true, Ordering::Release);
                    live.stop.store(true, Ordering::Release);
                    return Ok(());
                }
            }
            // Secondary peer sweep: promote any peer offering new valid headers.
            if last_secondary_check.elapsed() >= SECONDARY_CHECK_INTERVAL {
                last_secondary_check = Instant::now();
                let lead_group = crate::discovery::netgroup(lead.ip());
                if let Some(other) = public_peers.pool.select_exploration_candidate(
                    lead_group,
                    mono_secs(epoch),
                    now()?,
                    false,
                ) && let Ok((tip2, gen2, loc2)) = Owner::Running(queue).call(None, |c| {
                    let (tip, generation) = c.position()?;
                    Ok((tip, generation, peer::active_locator(c)?))
                }) {
                    match peer::Peer::connect_with_options(
                        other,
                        tip2.height,
                        now()?,
                        loc2.clone(),
                        cfg.network,
                        false,
                        true,
                    ) {
                        Ok(mut secondary) => {
                            let mut v: Option<Failure> = None;
                            let mut sk = 0usize;
                            let sweep = secondary.start_sweep(
                                loc2.clone(),
                                tip2.hash,
                                validate_public_headers(
                                    &mut Owner::Running(queue),
                                    gen2,
                                    cfg,
                                    live,
                                    &mut v,
                                    &mut sk,
                                ),
                            );
                            match v {
                                Some(Failure::Host(e)) => {
                                    if live.stop.load(Ordering::Acquire) {
                                        return Ok(());
                                    }
                                    return Err(e.into());
                                }
                                Some(Failure::Peer(_)) => {
                                    public_peers.pool.record_refusal(other, mono_secs(epoch));
                                }
                                Some(Failure::LocalBusy(_) | Failure::MissingHistory(_)) => {}
                                None => match sweep {
                                    Ok(sec_headers) => {
                                        let l = secondary.take_learned_addrs();
                                        if !l.is_empty() {
                                            public_peers.pool.ingest_learned(
                                                other.ip(),
                                                &l,
                                                mono_secs(epoch),
                                                now()?,
                                            );
                                        }
                                        public_peers.pool.record_success(
                                            other,
                                            mono_secs(epoch),
                                            now()?,
                                        );
                                        if should_promote_secondary(sec_headers.len(), sk) {
                                            eprintln!(
                                                "INFO peer_promote peer={other} new_headers={}",
                                                sec_headers.len() - sk
                                            );
                                            active = Some((other, secondary, Instant::now()));
                                            continue 'outer;
                                        }
                                    }
                                    Err(e) => record_peer_error(
                                        &mut public_peers.pool,
                                        other,
                                        mono_secs(epoch),
                                        &e,
                                    ),
                                },
                            }
                        }
                        Err(e) => {
                            record_peer_error(&mut public_peers.pool, other, mono_secs(epoch), &e)
                        }
                    }
                }
            }
            if connected_at.elapsed() >= PEER_ROTATE_INTERVAL {
                rotate_prefer_untried = !rotate_prefer_untried;
                use_rotation_candidates = true;
                continue;
            }
            match peer.wait_for_tip_update(live.stop, TIP_POLL_INTERVAL) {
                Ok(peer::TipEvent::Stop) => return Ok(()),
                Ok(peer::TipEvent::Inv | peer::TipEvent::Headers | peer::TipEvent::PollTimeout) => {
                    let learned = peer.take_learned_addrs();
                    if !learned.is_empty() {
                        public_peers.pool.ingest_learned(
                            lead.ip(),
                            &learned,
                            mono_secs(epoch),
                            now()?,
                        );
                    }
                    active = Some((lead, peer, connected_at));
                }
                Err(e) => {
                    record_peer_error(&mut public_peers.pool, lead, mono_secs(epoch), &e);
                }
            }
        }
    })();
    let _save = SaveGuard(&public_peers);
    result
}

fn rpc(
    listener: &TcpListener,
    queue: &SyncSender<Job>,
    cfg: &Config,
    runtime: &RuntimeState,
    activity: &Activity,
) -> Result<()> {
    while !runtime.stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let result = local::serve_request(stream, codec::decode_request, |req| match req {
                    RpcRequest::Read(read_req) => {
                        let mut owner = Owner::Running(queue);
                        let outcome = match owner
                            .call(None, move |c| Ok(c.begin_query(super::query(read_req))))?
                        {
                            Ok(pin) => {
                                let res = activity.run(DEADLINE, "rpc_read", || pin.read());
                                owner.call(None, move |c| Ok(c.complete_query(res)))?
                            }
                            Err(e) => Err(e),
                        };
                        super::encode(read_req, outcome)
                    }
                    RpcRequest::Status { id } => {
                        let mut owner = Owner::Running(queue);
                        let (tip, coins_height, prune_floor, wal_bytes, dbcache_bytes) = owner
                            .call(None, |c| {
                                let (tip, _) = c.position()?;
                                Ok((
                                    tip,
                                    c.coins_height()?,
                                    c.current_floor()?,
                                    c.wal_bytes(),
                                    c.dbcache_bytes(),
                                ))
                            })?;
                        let best_header = runtime
                            .best_header_height
                            .load(Ordering::Acquire)
                            .max(tip.height);
                        let status = NodeStatus {
                            height: tip.height,
                            hash: tip.hash,
                            work: tip.work,
                            best_header_height: best_header,
                            ibd: runtime.ibd.load(Ordering::Acquire),
                            pruned: cfg.prune || prune_floor > 0,
                            prune_floor,
                            coins_height,
                            peers_connected: runtime.peers_connected.load(Ordering::Acquire),
                            unique_netgroups: runtime.unique_netgroups.load(Ordering::Acquire),
                            degraded_diversity: runtime.degraded_diversity.load(Ordering::Acquire),
                            dbcache_bytes,
                            wal_bytes,
                            disk_free_mib: disk_free_mib(&cfg.datadir),
                            recovery_state: runtime.recovery_state(),
                        };
                        codec::encode_status(id, &status).map_err(|e| e.to_string().into())
                    }
                    RpcRequest::Stop { id } => {
                        runtime.stop.store(true, Ordering::Release);
                        codec::encode_stop(id, true).map_err(|e| e.to_string().into())
                    }
                });
                match result {
                    Err(local::FrameError::Service(error)) => {
                        if runtime.stop.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        return Err(error);
                    }
                    Err(local::FrameError::Io(err)) if err.kind() == ErrorKind::Interrupted => {
                        continue;
                    }
                    _ => {}
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::park_timeout(POLL),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::Interrupted
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                ) => {}
            Err(e) => return Err(format!("rpc accept: {e}").into()),
        }
    }
    Ok(())
}

fn sync_and_refresh(
    cfg: &Config,
    queue: &SyncSender<Job>,
    runtime: &RuntimeState,
    activity: &Activity,
    public_peers: Option<PublicPeers>,
) -> Result<()> {
    let live = Live {
        stop: &runtime.stop,
        runtime,
        activity,
        deadline: validation_deadline(cfg.network),
        crypto: subcoin_crypto::ScriptVerifier::new(),
    };
    if cfg.dns_seeds {
        let Some(public_peers) = public_peers else {
            return Err("missing public peers".into());
        };
        return sync_and_refresh_public(cfg, queue, &live, public_peers);
    }
    let mut since_checkpoint = 0usize;
    let mut since_prune = 0usize;
    let mut since_disk = 0usize;
    let mut progress = ProgressLogger::new();
    let mut first = true;
    loop {
        if runtime.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        match round(
            &mut Owner::Running(queue),
            cfg,
            &live,
            &mut since_checkpoint,
            &mut since_prune,
            &mut since_disk,
            &mut progress,
        ) {
            Ok(()) => {
                if first {
                    first = false;
                    runtime.ibd.store(false, Ordering::Release);
                    if cfg.oneshot {
                        runtime.oneshot_done.store(true, Ordering::Release);
                        runtime.stop.store(true, Ordering::Release);
                        return Ok(());
                    }
                }
            }
            Err(Failure::Peer(e)) => {
                if first && cfg.oneshot {
                    return Err(e.into());
                }
                if first {
                    eprintln!("WARN startup_peer_sync err={e}; retrying");
                }
            }
            Err(Failure::LocalBusy(_) | Failure::MissingHistory(_)) => {}
            Err(Failure::Host(e)) => {
                if runtime.stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                return Err(e.into());
            }
        }
        thread::park_timeout(REFRESH);
    }
}

pub(super) fn run_daemon(
    chain: &mut Guarded,
    cfg: &Config,
    listener: Option<TcpListener>,
    public_peers: Option<PublicPeers>,
    stop: Arc<AtomicBool>,
    initial_height: u32,
) -> Result<()> {
    let listener = match listener {
        Some(ln) => {
            let bind = ln.local_addr().map_err(|e| e.to_string())?;
            if !bind.ip().is_loopback()
                || cfg.peers.contains(&bind)
                || cfg.history == Some(bind)
                || cfg.serve_peer == Some(bind)
            {
                return Err("invalid RPC listener".into());
            }
            ln.set_nonblocking(true).map_err(|e| e.to_string())?;
            println!("rpc {bind}");
            Some(Arc::new(ln))
        }
        None => None,
    };
    let has_sync = !cfg.peers.is_empty() || cfg.dns_seeds;
    let runtime = Arc::new(RuntimeState::new(stop.clone(), initial_height, has_sync));
    let rpc_count = if listener.is_some() {
        cfg.rpc_workers
    } else {
        0
    };
    let capacity =
        (rpc_count + usize::from(has_sync) + usize::from(cfg.serve_peer.is_some())).max(1);
    let (queue, rx) = mpsc::sync_channel::<Job>(capacity * 2);
    let mut workers: Vec<thread::JoinHandle<Result<()>>> = Vec::new();

    let mut spawn_err: Option<subcoin_node::NodeError> = None;
    let mut public_peers = public_peers;
    if let Some(ln) = listener {
        for i in 0..rpc_count {
            let queue = queue.clone();
            let cfg = cfg.clone();
            let runtime = runtime.clone();
            let ln = ln.clone();
            let activity = Activity;
            match thread::Builder::new()
                .name(format!("subcoind-rpc-{i}"))
                .spawn(move || rpc(&ln, &queue, &cfg, &runtime, &activity))
            {
                Ok(h) => workers.push(h),
                Err(e) => {
                    spawn_err = Some(format!("service startup: {e}").into());
                    break;
                }
            }
        }
    }
    if spawn_err.is_none() && has_sync {
        let queue = queue.clone();
        let cfg = cfg.clone();
        let runtime = runtime.clone();
        let worker_peers = public_peers.take();
        let activity = Activity;
        match thread::Builder::new()
            .name("subcoind-sync".into())
            .spawn(move || sync_and_refresh(&cfg, &queue, &runtime, &activity, worker_peers))
        {
            Ok(h) => workers.push(h),
            Err(e) => spawn_err = Some(format!("service startup: {e}").into()),
        }
    }
    if spawn_err.is_none()
        && let Some(addr) = cfg.serve_peer
    {
        let queue = queue.clone();
        let stop_flag = stop.clone();
        let net = cfg.network;
        match thread::Builder::new()
            .name("subcoind-serve".into())
            .spawn(move || inbound::run(addr, &queue, &stop_flag, net))
        {
            Ok(h) => workers.push(h),
            Err(e) => spawn_err = Some(format!("service startup: {e}").into()),
        }
    }
    drop(queue);

    let mut owner_result: Result<()> = match spawn_err {
        Some(e) => Err(e),
        None => (|| {
            loop {
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                if workers.iter().any(thread::JoinHandle::is_finished) {
                    if stop.load(Ordering::Acquire) || runtime.oneshot_done.load(Ordering::Acquire)
                    {
                        return Ok(());
                    }
                    return Err("worker exited unexpectedly".into());
                }
                match rx.recv_timeout(POLL) {
                    Ok((start, job)) => chain.call(start, job)?,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        })(),
    };

    // Graceful shutdown (P-13, B-11): signal stop, drop rx to unblock any queued
    // owner waiters BEFORE joining workers, then flush dirty coins checkpoint.
    let shutdown_requested = stop.load(Ordering::Acquire);
    stop.store(true, Ordering::Release);
    drop(rx);
    for worker in &workers {
        worker.thread().unpark();
    }
    for worker in workers {
        match worker.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if owner_result.is_ok() && !shutdown_requested {
                    owner_result = Err(e);
                }
            }
            Err(_) => {
                if owner_result.is_ok() {
                    owner_result = Err("worker thread panicked".into());
                }
            }
        }
    }
    if owner_result.is_ok()
        && cfg.ibd_cache
        && let Err(e) =
            chain.call_with_deadline(Instant::now(), CHECKPOINT_DEADLINE, Replay::flush_coins)
    {
        owner_result = Err(e);
    }
    chain.shutdown();
    owner_result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use subcoin_rpc::codec::{Method, RpcRead};

    fn tip(chain: &mut Replay) -> Result<Vec<u8>> {
        reply(
            chain,
            RpcRead {
                id: 1,
                method: Method::Tip,
            },
        )
    }

    #[test]
    fn refresh_and_rpc_share_one_owner_and_reject_stale_jobs() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-service-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let mut chain = Replay::regtest(&path, now().unwrap()).unwrap();
        let before = tip(&mut chain).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Job>(4);
        let (release, gate) = mpsc::sync_channel(1);
        let (ready, paused) = mpsc::sync_channel(1);
        let peer_tx = tx.clone();
        let peer = thread::spawn(move || {
            let mut owner = Owner::Running(&peer_tx);
            let g = owner.call(None, |c| Ok(c.position()?.1)).unwrap();
            ready.send(()).unwrap();
            gate.recv_timeout(DEADLINE).unwrap();
            let next = owner
                .call(Some(g), |c| {
                    let bytes = include_bytes!("../../../fixtures/regtest/plain/c001.bin");
                    Ok(c.admit(bytes.to_vec(), now()?)?.generation)
                })
                .unwrap();
            assert_eq!(next, g + 1);
        });
        let drive = |chain: &mut Replay| rx.recv_timeout(DEADLINE).unwrap().1(chain);
        drive(&mut chain).unwrap();
        paused.recv_timeout(DEADLINE).unwrap();
        let read = |chain: &mut Replay| {
            let tx = tx.clone();
            let worker = thread::spawn(move || Owner::Running(&tx).call(None, tip));
            drive(chain).unwrap();
            worker.join().unwrap().unwrap()
        };
        assert_eq!(read(&mut chain), before);
        release.send(()).unwrap();
        drive(&mut chain).unwrap();
        peer.join().unwrap();
        let after = read(&mut chain);
        assert_ne!(after, before);
        assert_eq!(after, tip(&mut chain).unwrap());

        let stale = thread::spawn(move || Owner::Running(&tx).call(Some(1), tip));
        assert_eq!(
            drive(&mut chain).unwrap_err().to_string(),
            "stale peer work"
        );
        assert!(stale.join().unwrap().is_err());
        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn queued_refusals_keep_rpc_and_generation_healthy_before_valid_c001() {
        fn submit<T: Send + 'static>(
            tx: &SyncSender<Job>,
            rx: &mpsc::Receiver<Job>,
            chain: &mut Replay,
            generation: Option<u64>,
            f: impl FnOnce(&mut Replay) -> Result<T> + Send + 'static,
        ) -> T {
            let tx = tx.clone();
            let worker = thread::spawn(move || Owner::Running(&tx).call(generation, f));
            rx.recv_timeout(DEADLINE).unwrap().1(chain).unwrap();
            worker.join().unwrap().unwrap()
        }

        let path = std::env::temp_dir().join(format!(
            "subcoind-service-refusal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let mut chain = Replay::regtest(&path, now().unwrap()).unwrap();
        let before_pos = chain.position().unwrap();
        let g = before_pos.1;
        let before = tip(&mut chain).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Job>(4);

        let mut bad_header = [0u8; 80];
        bad_header[4..36].copy_from_slice(&before_pos.0.hash);
        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_download_headers(&[bad_header], now()?)
            }),
            Admission::Refused(_)
        ));
        assert_eq!(chain.position().unwrap(), before_pos);
        assert_eq!(submit(&tx, &rx, &mut chain, None, tip), before);

        let valid = include_bytes!("../../../fixtures/regtest/plain/c001.bin");
        let mut bad_body = valid.to_vec();
        *bad_body.last_mut().unwrap() ^= 0xff;
        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_admit(bad_body, now()?)
            }),
            Admission::Refused(_)
        ));
        assert_eq!(chain.position().unwrap(), before_pos);

        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_admit(valid.to_vec(), now()?)
            }),
            Admission::Accepted(o) if o.generation == g + 1
        ));
        assert_eq!(chain.position().unwrap().1, g + 1);
        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn live_prune_checks_generation_cancellation_and_queue_limits() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-service-prune-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let mut chain = Replay::regtest(&path, now().unwrap()).unwrap();
        let _g = chain.position().unwrap().1;
        let valid = include_bytes!("../../../fixtures/regtest/plain/c001.bin");
        let next = chain
            .admit(valid.to_vec(), now().unwrap())
            .unwrap()
            .generation;
        let (tx, rx) = mpsc::sync_channel::<Job>(4);

        let stop = AtomicBool::new(true);
        prune_live(&tx, next, &stop).unwrap();
        assert!(rx.try_recv().is_err());

        let stop = Arc::new(AtomicBool::new(false));
        let worker_tx = tx.clone();
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || prune_live(&worker_tx, next, &worker_stop));
        rx.recv_timeout(DEADLINE).unwrap().1(&mut chain).unwrap();
        worker.join().unwrap().unwrap();

        let (closed_tx, closed_rx) = mpsc::sync_channel::<Job>(1);
        drop(closed_rx);
        assert!(matches!(
            prune_live(&closed_tx, next, &stop),
            Err(Failure::Host(_))
        ));

        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn rpc_get_status_and_stop_shut_down_daemon_cleanly() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-rpc-status-stop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let cfg = crate::config::parse(
            [
                "--datadir",
                path.to_str().unwrap(),
                "--rpc-bind",
                &addr.to_string(),
                "--ibd-cache",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = stop.clone();
        let daemon_path = path.clone();
        let handle = thread::spawn(move || {
            crate::watch::run(
                || Replay::regtest(&daemon_path, now()?),
                |guard| run_daemon(guard, &cfg, Some(listener), None, daemon_stop, 0),
            )
        });
        // Query get_status immediately (no EOF half-close needed).
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(b"{\"id\":\"1\",\"method\":\"get_status\"}\n")
            .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).unwrap();
        assert!(buf.contains("\"status\":\"ok\""), "status reply: {buf}");
        assert!(buf.contains("\"height\":\"0\""), "status reply: {buf}");
        assert!(
            buf.contains("\"recovery_state\":\"ready\""),
            "status reply: {buf}"
        );

        // Send RPC stop and confirm clean daemon exit.
        let mut s2 = TcpStream::connect(addr).unwrap();
        s2.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s2.write_all(b"{\"id\":\"2\",\"method\":\"stop\"}\n")
            .unwrap();
        let mut stop_reply = String::new();
        s2.read_to_string(&mut stop_reply).unwrap();
        assert!(
            stop_reply.contains("\"stopped\":true"),
            "stop reply: {stop_reply}"
        );

        let res = handle.join().unwrap();
        assert!(res.is_ok(), "daemon clean stop failed: {res:?}");
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn secondary_sweep_promotion_logic() {
        assert!(should_promote_secondary(10, 0));
        assert!(should_promote_secondary(10, 9));
        assert!(!should_promote_secondary(10, 10));
        assert!(!should_promote_secondary(0, 0));
    }

    #[test]
    fn busy_retry_succeeds_without_peer_penalty() {
        let stop = AtomicBool::new(false);
        let mut calls = 0usize;
        let res = call_with_busy_retry(&stop, || {
            calls += 1;
            if calls < 3 {
                Ok(Admission::Busy("snapshot expired".into()))
            } else {
                Ok(Admission::Accepted(42u32))
            }
        });
        assert!(matches!(res, Ok(Admission::Accepted(42))));
        assert_eq!(calls, 3);
    }

    #[test]
    fn rpc_stop_during_sync_with_unreachable_peer_exits_cleanly() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-rpc-stop-sync-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Reserve an unused loopback port so sync worker is actively dialing/retrying when stop arrives.
        let closed_peer = TcpListener::bind("127.0.0.1:0").unwrap();
        let peer_addr = closed_peer.local_addr().unwrap();
        drop(closed_peer);
        let cfg = crate::config::parse(
            [
                "--datadir",
                path.to_str().unwrap(),
                "--rpc-bind",
                &addr.to_string(),
                "--connect",
                &peer_addr.to_string(),
                "--ibd-cache",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let daemon_stop = stop.clone();
        let daemon_path = path.clone();
        let handle = thread::spawn(move || {
            crate::watch::run(
                || Replay::regtest(&daemon_path, now()?),
                |guard| run_daemon(guard, &cfg, Some(listener), None, daemon_stop, 0),
            )
        });
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(b"{\"id\":\"1\",\"method\":\"stop\"}\n")
            .unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).unwrap();
        assert!(reply.contains("\"stopped\":true"), "stop reply: {reply}");
        let res = handle.join().unwrap();
        assert!(
            res.is_ok(),
            "clean RPC stop during sync must return Ok: {res:?}"
        );
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn public_peers_preserves_ban_and_reseed_cooldown() {
        let addr: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let mut peers = PublicPeers::new(vec![addr]).unwrap();
        peers.pool.record_misbehavior(addr, peers.mono());
        assert!(peers.pool.is_banned(addr.ip(), peers.mono()));
        assert!(
            peers
                .pool
                .select_candidates(peers.mono(), now().unwrap(), false, 8)
                .is_empty()
        );
        let mut empty = PublicPeers::new(vec![]).unwrap();
        assert!(empty.pool.needs_reseed(empty.mono(), now().unwrap(), false));
        empty.pool.mark_reseed_attempt(empty.mono());
        assert!(!empty.pool.needs_reseed(
            empty.mono() + crate::peers::DNS_RESEED_COOLDOWN_SECS - 1,
            now().unwrap(),
            false
        ));
    }

    #[test]
    fn classify_outcome_failed_source_is_peer_not_host() {
        let addr: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let failed = Some((addr, peer::PeerError::Transport("reader failed".into())));
        assert!(matches!(
            classify_outcome(None, failed.clone(), true),
            Some(Failure::Peer(_))
        ));
        assert!(matches!(
            classify_outcome(None, None, true),
            Some(Failure::Host(_))
        ));
        assert!(classify_outcome(None, None, false).is_none());
        assert!(matches!(
            classify_outcome(Some(Failure::Host("x".into())), failed, true),
            Some(Failure::Host(_))
        ));
    }

    #[test]
    fn public_peers_load_or_new_roundtrips_saved_peers_and_bans() {
        let dir = std::env::temp_dir().join(format!(
            "subcoind-public-peers-rt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let seed: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let bad: SocketAddr = "7.7.7.7:8333".parse().unwrap();
        let mut pp = PublicPeers::load_or_new(&dir, vec![seed]).unwrap();
        pp.pool.record_misbehavior(bad, pp.mono());
        pp.save();

        let reloaded = PublicPeers::load_or_new(&dir, vec![]).unwrap();
        assert_eq!(reloaded.pool.known_count(), 1);
        assert!(reloaded.pool.is_banned(bad.ip(), reloaded.mono()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mono_secs_is_zero_at_epoch() {
        assert_eq!(mono_secs(Instant::now()), 0);
    }

    #[test]
    fn attribute_batch_source_uses_attempt_start_not_post_commit_offset() {
        let p0: SocketAddr = "1.1.1.1:8333".parse().unwrap();
        let p1: SocketAddr = "2.2.2.2:8333".parse().unwrap();
        let p2: SocketAddr = "3.3.3.3:8333".parse().unwrap();
        let p3: SocketAddr = "4.4.4.4:8333".parse().unwrap();
        let sources = [p0, p1, p2, p3];
        // Attempt starting at index 0 commits [0, 1] and rejects rel_idx = 2 -> p2 (not p0/out-of-bounds).
        assert_eq!(attribute_batch_source(&sources, 0, 2), p2);
        // Second attempt starting at index 2 rejects rel_idx = 1 -> p3.
        assert_eq!(attribute_batch_source(&sources, 2, 1), p3);
    }
}
