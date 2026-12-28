//! Continuous streaming multi-peer block downloader over a validated header sweep.
//!
//! `DownloadPool` keeps clean helper sessions alive across sweeps. During download,
//! each live peer runs full-duplex (separate writer and reader threads) with a
//! sliding `getdata` window (`<= 16` in flight), delivering each block as soon as
//! its frame finishes while replacing dead or slow peers mid-stream.

use super::{
    BLOCK_TIMEOUT_SECS, BlockHash, BlockReceipt, CMD_NOTFOUND, Duration, HeaderAdmission,
    HeaderLocator, MSG_BLOCK, MSG_WITNESS_BLOCK, Network, OrderedBody, Peer, PeerError, Phase,
    ReleaseOutcome, SocketAddr, Target, ValidatedHeader, packets,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::{IpAddr, Shutdown};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use subcoin_p2p::session::{MAX_PROTOCOL_MESSAGE_LENGTH, MAX_SESSIONS};
use subcoin_p2p::sync::{
    InvVector, MAX_BODY_RESERVED_BYTES, MAX_HEADERS_RESULTS, MAX_INV_SZ, MIN_BLOCK_LEN,
};

const FRAME: usize = MAX_PROTOCOL_MESSAGE_LENGTH as usize;
const SERVE_OVERHEAD: usize =
    subcoin_p2p::inbound::HEADER_LEN + MAX_INV_SZ * size_of::<InvVector>();
const _: () = assert!(
    (MAX_BODY_RESERVED_BYTES as usize - SERVE_OVERHEAD) / FRAME - MAX_SESSIONS as usize
        <= (MAX_SESSIONS as usize) * (subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize)
);

/// Persistent helper sessions retained by `DownloadPool` (`1 lead + 7 helpers = 8 = MAX_SESSIONS`).
pub const MAX_HELPERS: usize = 7;
/// Global in-flight block window across all 8 sessions (`128 * 4,000,000 = 512,000,000 <= 511 MiB`).
pub const MAX_IN_FLIGHT_BLOCKS: usize = 128;
/// Per-peer in-flight cap matching `MAX_BLOCKS_IN_TRANSIT_PER_PEER`.
pub const MAX_IN_FLIGHT_PER_PEER: usize = 16;
/// Refill threshold per peer so active sockets maintain `13..=15` normal in-flight blocks
/// (reserving slot #16 on Tier-0 peers for head-of-line dispatch and hedging).
const REFILL_LOW_WATER: usize = 13;
/// Slow-start / slow-tier window cap so unproven or slow peers never lock 16 slots.
const PROBE_WINDOW: usize = 4;
/// Minimum delivered blocks before a peer graduates out of slow-start probing.
const PROBE_BLOCKS_REQUIRED: usize = 4;
/// Minimum observed rate after slow-start to graduate to a full 16-block window
/// (separate from Tier 0 head priority so ramping datacenter peers open TCP cwnd
/// without stealing `next_admit` from faster incumbents).
const PROBE_GRADUATE_BPS: u64 = 256 * 1_024;
/// Pending-queue front offset reserved for fast proven peers when `pending.len() > 32`
/// (sized for ~1-3 s of headroom ahead of a 70 bps frontier).
const PROBE_HEAD_OFFSET: usize = 64;
/// Maximum height distance ahead of `next_admit` for probe assignments.
const PROBE_MAX_DISTANCE: usize = 256;
/// Out-of-order received block cap (jointly bounded with `MAX_BODY_RESERVED_BYTES`).
const MAX_OOO_BUFFERED_BLOCKS: usize = 512;
/// Default peer idle-stall timeout before eviction and mid-stream replacement.
pub const PIPELINE_STALL_SECS: u64 = 12;
/// Delay before speculatively hedging a head-of-line block onto a second peer.
const HEAD_HEDGE_MS: u64 = 1_000;
/// Interval, warmup, active-time gate, and thresholds for two-regime slow-peer eviction.
const SLOW_CHECK_INTERVAL: Duration = Duration::from_secs(8);
const FAST_EVICT_WARMUP: Duration = Duration::from_secs(8);
const FAST_EVICT_FLOOR_BPS: u64 = 128 * 1_024;
const MAX_FAST_EVICTS_PER_TICK: usize = 4;
const SLOW_WARMUP: Duration = Duration::from_secs(20);
const SLOW_MIN_ACTIVE_MS: u64 = 5_000;
const SLOW_FLOOR_BPS: u64 = 256 * 1_024;
const SLOW_TOP_MIN_BPS: u64 = 512 * 1_024;
const SLOW_TOP_DIVISOR: u64 = 4;
/// Ceiling for full-pool relative eviction so `>= 4 MiB/s` peers are never rotated.
const SLOW_FULL_EVICT_CAP_BPS: u64 = 4 * 1024 * 1024;
/// Lower ceiling for periodic exploration eviction so homogeneous `>= 1.5 MiB/s` residential
/// pools are never churned.
const SLOW_EXPLORE_CAP_BPS: u64 = 1_536 * 1_024;
const FULL_EXPLORE_INTERVAL: Duration = Duration::from_secs(60);
const MAX_SLOW_EVICTS_PER_TICK: usize = 2;
/// Coordinator poll interval for ticks, stall checks, and non-blocking consumer pumping.
const COORD_TICK: Duration = Duration::from_millis(100);
/// Bounded connect and header-check budgets for two-stage helper probes.
const HELPER_CONNECT_TIMEOUT: Duration = Duration::from_millis(1_500);
const HELPER_HEADERS_TIMEOUT: Duration = Duration::from_secs(3);
const PROBE_COOLDOWN: Duration = Duration::from_secs(2);
const LOCAL_DEFER_DURATION: Duration = Duration::from_secs(5);
/// Maximum concurrent Stage-1 TCP dials (pre-framer, zero nonce/framer memory).
const MAX_TCP_DIALS: usize = 24;
const TARGET_TOTAL_PEERS: usize = 1 + MAX_HELPERS;
/// Hard ceiling on simultaneous `InboundFramer` instances (active + exiting + handshaking),
/// enforced by RAII `FramerPermit`.
const MAX_CONCURRENT_FRAMERS: usize = 12;
const _: () = assert!(MAX_CONCURRENT_FRAMERS >= TARGET_TOTAL_PEERS + 4);
/// Reserve `1 * FRAME` per other concurrent framer so `STREAM_BODY_CAP_BYTES + 12 * FRAME <= MAX_BODY_RESERVED_BYTES < 512 MiB`.
const OTHER_FRAMERS_CONTROL_RESERVE: usize = (MAX_CONCURRENT_FRAMERS - 1) * FRAME;
const STREAM_BODY_CAP_BYTES: usize =
    (MAX_BODY_RESERVED_BYTES as usize) - MAX_CONCURRENT_FRAMERS * FRAME;
const _: () = assert!(
    STREAM_BODY_CAP_BYTES + MAX_CONCURRENT_FRAMERS * FRAME <= MAX_BODY_RESERVED_BYTES as usize
);

type Batch = Vec<(OrderedBody, Vec<u8>)>;
type BlockItem = (SocketAddr, [u8; 80], BlockHash, u32, Vec<u8>);
type QueuedBlock = (SocketAddr, [u8; 80], BlockHash, u32, Vec<u8>, ByteCharge);
type AssignItem = (usize, BlockHash, usize, ByteCharge);
type InFlightMap = Arc<Mutex<HashMap<BlockHash, (usize, usize, ByteCharge)>>>;
type ShutdownFn = Box<dyn Fn() + Send>;

/// Validated contiguous header sweep produced by `HeaderChain` (independent of `Peer::admitted`).
#[derive(Debug, Clone)]
pub(crate) struct ValidatedSweep {
    pub targets: Vec<Target>,
    pub tip_height: u32,
    pub parent: BlockHash,
}

/// Live pool integration callbacks invoked by the streaming coordinator mid-sweep.
pub(crate) trait PoolCallbacks {
    fn select_candidates(&mut self, exclude: &[SocketAddr], need: usize) -> Vec<SocketAddr>;
    fn on_peer_failure(&mut self, addr: SocketAddr, err: &PeerError);
    fn on_peer_success(&mut self, addr: SocketAddr);
    fn on_connected_count(&mut self, count: u32);
    fn on_peer_slow(&mut self, _addr: SocketAddr, _bps: u64) {}
    fn on_peer_throughput(&mut self, _addr: SocketAddr, _bps: u64) {}
    fn on_learned_addrs(&mut self, _from: IpAddr, _addrs: &[subcoin_p2p::addr::AddrEntry]) {}
    fn wants_learned_addrs(&self) -> bool {
        false
    }
}

pub(crate) struct NoopCallbacks;

impl PoolCallbacks for NoopCallbacks {
    fn select_candidates(&mut self, _exclude: &[SocketAddr], _need: usize) -> Vec<SocketAddr> {
        Vec::new()
    }
    fn on_peer_failure(&mut self, _addr: SocketAddr, _err: &PeerError) {}
    fn on_peer_success(&mut self, _addr: SocketAddr) {}
    fn on_connected_count(&mut self, _count: u32) {}
}

/// In-flight blocks that fit in the remaining body reservation, capped at
/// `MAX_IN_FLIGHT_BLOCKS`.
pub fn credit_bounded_max_in_flight(reserved_bytes: u32) -> usize {
    let cap = MAX_BODY_RESERVED_BYTES as usize;
    if reserved_bytes as usize >= cap {
        return 0;
    }
    ((cap - reserved_bytes as usize) / FRAME).min(MAX_IN_FLIGHT_BLOCKS)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DownloadOutcome {
    pub helper_successes: Vec<SocketAddr>,
    pub peer_failures: Vec<(SocketAddr, PeerError)>,
    pub failed_source: Option<(SocketAddr, PeerError)>,
}

fn push_unique(v: &mut Vec<SocketAddr>, addr: SocketAddr) {
    if !v.contains(&addr) {
        v.push(addr);
    }
}

fn record_peer_failure(result: &mut DownloadOutcome, addr: SocketAddr, err: PeerError) {
    result.helper_successes.retain(|a| *a != addr);
    if !result.peer_failures.iter().any(|(a, _)| *a == addr) {
        result.peer_failures.push((addr, err));
    }
}

/// Single-owner RAII charge against the global `MAX_BODY_RESERVED_BYTES` receive budget.
///
/// Created on assignment, shrunk from `FRAME` to `payload.len()` on block completion,
/// moved through the OOO buffer and consumer handoff, and released only on commit or
/// after the owning peer's socket and `InboundFramer` are dropped.
pub(crate) struct ByteCharge {
    global: Arc<AtomicUsize>,
    bytes: usize,
}

impl ByteCharge {
    fn try_new(global: &Arc<AtomicUsize>, bytes: usize, cap: usize) -> Option<Self> {
        let mut cur = global.load(Ordering::Acquire);
        loop {
            let next = cur.checked_add(bytes)?;
            if next > cap {
                return None;
            }
            match global.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    return Some(Self {
                        global: Arc::clone(global),
                        bytes,
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }

    fn shrink_to(&mut self, new_bytes: usize) {
        if new_bytes < self.bytes {
            let freed = self.bytes - new_bytes;
            self.bytes = new_bytes;
            self.global.fetch_sub(freed, Ordering::AcqRel);
        }
    }
}

impl Drop for ByteCharge {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.global.fetch_sub(self.bytes, Ordering::AcqRel);
            self.bytes = 0;
        }
    }
}

/// RAII lease bounding simultaneous live `InboundFramer` instances to `MAX_CONCURRENT_FRAMERS`.
/// Owned alongside `Peer` so eviction or teardown never releases the slot before `Peer` drops.
struct FramerPermit {
    live: Arc<AtomicUsize>,
}

impl FramerPermit {
    fn try_acquire(live: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let mut cur = live.load(Ordering::Acquire);
        loop {
            if cur >= max {
                return None;
            }
            match live.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    return Some(Self {
                        live: Arc::clone(live),
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for FramerPermit {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ConsumerExitGuard(Arc<AtomicBool>);

impl Drop for ConsumerExitGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Clone)]
struct StreamConfig {
    max_in_flight: usize,
    per_peer_max: usize,
    refill_low_water: usize,
    max_ooo_buffered: usize,
    cap_bytes: usize,
    stall_timeout: Duration,
    hedge_timeout: Duration,
    slow_check_interval: Duration,
    fast_evict_warmup: Duration,
    slow_warmup: Duration,
    slow_min_active_ms: u64,
    full_explore_interval: Duration,
    last_explore_evict: Instant,
    ibd: bool,
    target_peers: usize,
    live_framers: Arc<AtomicUsize>,
}

/// Time-weighted active-work throughput estimator shared by dispatch, hedging,
/// slow-peer eviction, and `PeerPool` ranking. Only accumulates time while the
/// peer has assigned blocks so consumer backpressure cannot deflate its score.
struct PeerRate {
    active_since: Option<Instant>,
    window_bytes: usize,
    window_active_ms: u64,
    smoothed_bps: u64,
    blocks_delivered: usize,
}

impl PeerRate {
    fn new() -> Self {
        Self {
            active_since: None,
            window_bytes: 0,
            window_active_ms: 0,
            smoothed_bps: 0,
            blocks_delivered: 0,
        }
    }

    fn on_assign_nonempty(&mut self, now: Instant) {
        if self.active_since.is_none() {
            self.active_since = Some(now);
        }
    }

    fn on_assign_empty(&mut self, now: Instant) {
        if let Some(since) = self.active_since.take() {
            let dt = now.duration_since(since).as_millis() as u64;
            self.window_active_ms = self.window_active_ms.saturating_add(dt);
        }
    }

    fn on_block(&mut self, bytes: usize) {
        self.window_bytes = self.window_bytes.saturating_add(bytes);
        self.blocks_delivered = self.blocks_delivered.saturating_add(1);
    }

    fn current_window_active_ms(&self, now: Instant) -> u64 {
        let extra = self
            .active_since
            .map_or(0, |s| now.duration_since(s).as_millis() as u64);
        self.window_active_ms.saturating_add(extra)
    }

    /// Current effective bytes/sec, aging smoothly if an active peer stalls.
    fn effective_bps(&self, now: Instant) -> u64 {
        let w_ms = self.current_window_active_ms(now);
        let cur_bps = if w_ms >= 500 || self.window_bytes >= 256 * 1024 {
            ((self.window_bytes as u128).saturating_mul(1_000) / u128::from(w_ms.max(1))) as u64
        } else {
            0
        };
        if self.smoothed_bps > 0 {
            if w_ms >= 2_000 {
                (self.smoothed_bps.saturating_add(cur_bps)) / 2
            } else {
                self.smoothed_bps
            }
        } else if self.blocks_delivered >= PROBE_BLOCKS_REQUIRED || w_ms >= 1_000 {
            cur_bps
        } else {
            0
        }
    }

    /// Rolls the measurement window if the peer accumulated at least `min_active_ms`
    /// of active assigned work; returns `None` when starved by backpressure.
    fn roll_window(&mut self, now: Instant, min_active_ms: u64) -> Option<u64> {
        if let Some(since) = self.active_since {
            let dt = now.duration_since(since).as_millis() as u64;
            self.window_active_ms = self.window_active_ms.saturating_add(dt);
            self.active_since = Some(now);
        }
        if self.window_active_ms < min_active_ms {
            return None;
        }
        let w_bps = ((self.window_bytes as u128).saturating_mul(1_000)
            / u128::from(self.window_active_ms.max(1))) as u64;
        self.smoothed_bps = if self.smoothed_bps == 0 {
            w_bps
        } else {
            (self.smoothed_bps.saturating_mul(3).saturating_add(w_bps)) / 4
        };
        self.window_bytes = 0;
        self.window_active_ms = 0;
        Some(w_bps)
    }
}

struct ActiveWorker<'scope> {
    slot: usize,
    addr: SocketAddr,
    cmd_tx: Option<mpsc::Sender<Vec<AssignItem>>>,
    writer_handle: Option<thread::ScopedJoinHandle<'scope, ()>>,
    stop_peer: Arc<AtomicBool>,
    clean_stop: Arc<AtomicBool>,
    shutdown: ShutdownFn,
    assigned: BTreeMap<usize, (usize, Instant)>,
    last_block_at: Instant,
    joined_at: Instant,
    rate: PeerRate,
    is_lead: bool,
    evicted: bool,
}

#[derive(Clone, Copy)]
struct InFlightAttempt {
    slot: usize,
    attempt: usize,
    sent_at: Instant,
}

enum WorkerEvent {
    Block {
        slot: usize,
        idx: usize,
        attempt: usize,
        addr: SocketAddr,
        payload: Vec<u8>,
        charge: ByteCharge,
    },
    LearnedAddrs {
        from: IpAddr,
        addrs: Vec<subcoin_p2p::addr::AddrEntry>,
    },
    Dead {
        slot: usize,
        addr: SocketAddr,
        err: Option<PeerError>,
    },
    Stopped {
        slot: usize,
        peer: Box<Peer>,
        permit: FramerPermit,
    },
    ProbeOk {
        addr: SocketAddr,
        peer: Box<Peer>,
        permit: FramerPermit,
    },
    ProbeErr {
        addr: SocketAddr,
        err: PeerError,
    },
}

struct StreamOutcome {
    failures: Vec<(SocketAddr, PeerError)>,
    failed_source: Option<(SocketAddr, PeerError)>,
    admit_error: Option<String>,
    helper_successes: Vec<SocketAddr>,
    returned_peers: Vec<(bool, Peer, FramerPermit)>,
    last_explore_evict: Instant,
}

fn spawn_real_peer<'scope, 'env>(
    scope: &'scope thread::Scope<'scope, 'env>,
    slot: usize,
    peer: Peer,
    permit: FramerPermit,
    is_lead: bool,
    ev_tx: mpsc::Sender<WorkerEvent>,
    global_reserved: Arc<AtomicUsize>,
) -> Result<ActiveWorker<'scope>, Box<(Peer, PeerError, FramerPermit)>> {
    let addr = peer.addr;
    let network = peer.network;
    // Preserve session age across sweeps so retained helpers do not reset slow warmup.
    let peer_started = peer.started;
    let writer_stream = match peer.clone_stream() {
        Ok(s) => s,
        Err(e) => return Err(Box::new((peer, e, permit))),
    };
    let shutdown_stream = match peer.clone_stream() {
        Ok(s) => s,
        Err(e) => return Err(Box::new((peer, e, permit))),
    };
    let shutdown_for_writer = match peer.clone_stream() {
        Ok(s) => s,
        Err(e) => return Err(Box::new((peer, e, permit))),
    };

    let writer_arc = Arc::new(Mutex::new(writer_stream));
    let writer_for_reader = Arc::clone(&writer_arc);
    let in_flight: InFlightMap = Arc::new(Mutex::new(HashMap::new()));
    let in_flight_writer = Arc::clone(&in_flight);
    let stop_peer = Arc::new(AtomicBool::new(false));
    let stop_writer = Arc::clone(&stop_peer);
    let stop_reader = Arc::clone(&stop_peer);
    let clean_stop = Arc::new(AtomicBool::new(false));
    let clean_reader = Arc::clone(&clean_stop);
    let (cmd_tx, cmd_rx) = mpsc::channel::<Vec<AssignItem>>();

    let writer_handle = scope.spawn(move || {
        while let Ok(items) = cmd_rx.recv() {
            if stop_writer.load(Ordering::Acquire) {
                drop(items);
                break;
            }
            if items.is_empty() {
                continue;
            }
            let mut hashes = Vec::with_capacity(items.len());
            {
                let Ok(mut map) = in_flight_writer.lock() else {
                    break;
                };
                for (idx, hash, attempt, charge) in items {
                    hashes.push(hash);
                    map.insert(hash, (idx, attempt, charge));
                }
            }
            let frame = match Peer::encode_getdata_frame(network, &hashes) {
                Ok(f) => f,
                Err(_) => {
                    stop_writer.store(true, Ordering::Release);
                    let _ = shutdown_for_writer.shutdown(Shutdown::Both);
                    break;
                }
            };
            if Peer::write_all_stream(&writer_arc, &frame, Duration::from_secs(5)).is_err() {
                stop_writer.store(true, Ordering::Release);
                let _ = shutdown_for_writer.shutdown(Shutdown::Both);
                break;
            }
        }
    });

    scope.spawn(move || {
        let mut peer = peer;
        let exit_err: Option<PeerError>;
        loop {
            match peer.next_streaming_frame(
                &global_reserved,
                OTHER_FRAMERS_CONTROL_RESERVE,
                &in_flight,
                &writer_for_reader,
                &stop_reader,
                &clean_reader,
            ) {
                Ok(Some(frame)) => {
                    let learned = peer.take_learned_addrs();
                    if !learned.is_empty() {
                        let _ = ev_tx.send(WorkerEvent::LearnedAddrs {
                            from: addr.ip(),
                            addrs: learned,
                        });
                    }
                    if frame.command == CMD_NOTFOUND {
                        match packets::decode_inv(&frame.payload) {
                            Ok(items) => {
                                let matched = {
                                    let Ok(map) = in_flight.lock() else {
                                        exit_err =
                                            Some(PeerError::Transport("in_flight poisoned".into()));
                                        break;
                                    };
                                    items.iter().any(|v| {
                                        matches!(v.inv_type, MSG_WITNESS_BLOCK | MSG_BLOCK)
                                            && map.contains_key(&v.hash)
                                    })
                                };
                                if matched {
                                    exit_err =
                                        Some(PeerError::Transport(peer.fail("block not found")));
                                    break;
                                }
                            }
                            Err(e) => {
                                exit_err = Some(PeerError::Misbehavior(
                                    peer.fail(format!("invalid notfound: {e:?}")),
                                ));
                                break;
                            }
                        }
                        continue;
                    }
                    let Some(info) = frame.block else {
                        exit_err = Some(PeerError::Transport(peer.fail("missing block metadata")));
                        break;
                    };
                    let entry = {
                        let Ok(mut map) = in_flight.lock() else {
                            exit_err = Some(PeerError::Transport("in_flight poisoned".into()));
                            break;
                        };
                        map.remove(&info.hash)
                    };
                    if let Some((idx, attempt, mut charge)) = entry {
                        charge.shrink_to(frame.payload.len());
                        if ev_tx
                            .send(WorkerEvent::Block {
                                slot,
                                idx,
                                attempt,
                                addr,
                                payload: frame.payload,
                                charge,
                            })
                            .is_err()
                        {
                            exit_err = None;
                            break;
                        }
                    }
                }
                Ok(None) => {
                    exit_err = None;
                    break;
                }
                Err(e) => {
                    exit_err = Some(e);
                    break;
                }
            }
        }

        let is_clean = exit_err.is_none()
            && clean_reader.load(Ordering::Acquire)
            && !stop_reader.load(Ordering::Acquire)
            && in_flight.lock().is_ok_and(|m| m.is_empty())
            && peer.scheduler.peer_phase(peer.id) == Some(Phase::Ready);
        if is_clean {
            let _ = ev_tx.send(WorkerEvent::Stopped {
                slot,
                peer: Box::new(peer),
                permit,
            });
        } else {
            stop_reader.store(true, Ordering::Release);
            let _ = peer.fail("streaming worker closed");
            // Drop socket, framer, and in-flight charges BEFORE releasing FramerPermit
            // and reporting Dead so freed nonces, framers, and credits reflect destruction.
            drop(peer);
            if let Ok(mut map) = in_flight.lock() {
                map.clear();
            }
            drop(in_flight);
            drop(permit);
            let _ = ev_tx.send(WorkerEvent::Dead {
                slot,
                addr,
                err: exit_err,
            });
        }
    });

    let now = Instant::now();
    Ok(ActiveWorker {
        slot,
        addr,
        cmd_tx: Some(cmd_tx),
        writer_handle: Some(writer_handle),
        stop_peer,
        clean_stop,
        shutdown: Box::new(move || {
            let _ = shutdown_stream.shutdown(Shutdown::Both);
        }),
        assigned: BTreeMap::new(),
        last_block_at: now,
        joined_at: peer_started,
        rate: PeerRate::new(),
        is_lead,
        evicted: false,
    })
}

fn select_probe_indices(
    pending: &mut BTreeSet<usize>,
    next_admit: usize,
    head_pending: bool,
    slot: usize,
    active_count: usize,
    avoid_peer: &HashMap<usize, usize>,
    want: usize,
) -> Vec<usize> {
    let mut chosen = Vec::with_capacity(want);
    // Override offset skipping if the head block is still pending after all
    // Tier 0 fast peers ran, so head progress is never stranded.
    if head_pending
        && (active_count <= 1 || avoid_peer.get(&next_admit) != Some(&slot))
        && pending.remove(&next_admit)
    {
        chosen.push(next_admit);
    }
    if chosen.len() < want {
        let skip_n = if pending.len() > 32 {
            PROBE_HEAD_OFFSET.min(pending.len() / 2)
        } else {
            0
        };
        let max_idx = next_admit.saturating_add(PROBE_MAX_DISTANCE);
        let candidates: Vec<usize> = pending
            .iter()
            .skip(skip_n)
            .copied()
            .take_while(|&idx| idx <= max_idx)
            .filter(|idx| active_count <= 1 || avoid_peer.get(idx) != Some(&slot))
            .take(want - chosen.len())
            .collect();
        for idx in candidates {
            if pending.remove(&idx) {
                chosen.push(idx);
            }
        }
    }
    chosen
}

#[allow(clippy::too_many_arguments)]
fn run_streaming_coordinator<'scope, 'env, C, F>(
    scope: &'scope thread::Scope<'scope, 'env>,
    targets: &'env [Target],
    initial_workers: Vec<ActiveWorker<'scope>>,
    initial_next_slot: usize,
    ev_tx: mpsc::Sender<WorkerEvent>,
    ev_rx: mpsc::Receiver<WorkerEvent>,
    global_reserved: Arc<AtomicUsize>,
    consumer_tx: mpsc::SyncSender<QueuedBlock>,
    consumer_stopped: &Arc<AtomicBool>,
    stop: &AtomicBool,
    cfg: StreamConfig,
    callbacks: &mut C,
    mut spawn_probe: F,
) -> StreamOutcome
where
    C: PoolCallbacks,
    F: FnMut(
        &'scope thread::Scope<'scope, 'env>,
        SocketAddr,
        usize,
        bool,
        mpsc::Sender<WorkerEvent>,
        Arc<AtomicBool>,
    ),
{
    let count = targets.len();
    let mut outcome = StreamOutcome {
        failures: Vec::new(),
        failed_source: None,
        admit_error: None,
        helper_successes: Vec::new(),
        returned_peers: Vec::new(),
        last_explore_evict: cfg.last_explore_evict,
    };
    if count == 0 {
        return outcome;
    }

    let first_addr = initial_workers
        .first()
        .map(|w| w.addr)
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    let lead_slot = initial_workers.iter().find(|w| w.is_lead).map(|w| w.slot);
    let max_seen_slot = initial_workers
        .iter()
        .map(|w| w.slot.saturating_add(1))
        .max()
        .unwrap_or(0);
    let mut next_slot = initial_next_slot.max(max_seen_slot);
    let mut active: BTreeMap<usize, ActiveWorker<'scope>> =
        initial_workers.into_iter().map(|w| (w.slot, w)).collect();
    let mut exiting_slots = 0usize;
    let mut probing: BTreeSet<SocketAddr> = BTreeSet::new();
    let mut local_defer: HashMap<SocketAddr, Instant> = HashMap::new();
    let probe_cancel = Arc::new(AtomicBool::new(false));
    let mut last_probe_attempt: Option<Instant> = None;
    let mut last_slow_check = Instant::now();
    let mut last_explore_evict = cfg.last_explore_evict;

    let mut pending: BTreeSet<usize> = (0..count).collect();
    let mut avoid_peer: HashMap<usize, usize> = HashMap::new();
    let mut in_flight_global: HashMap<usize, Vec<InFlightAttempt>> = HashMap::new();
    let mut gens: HashMap<usize, usize> = HashMap::new();
    let mut buffer: BTreeMap<usize, (SocketAddr, Vec<u8>, ByteCharge)> = BTreeMap::new();
    let mut pending_handoff: VecDeque<QueuedBlock> = VecDeque::new();
    let mut next_admit = 0usize;

    callbacks.on_connected_count(active.len() as u32);

    let pump_handoff = |pending_handoff: &mut VecDeque<QueuedBlock>,
                        consumer_tx: &mpsc::SyncSender<QueuedBlock>,
                        consumer_stopped: &Arc<AtomicBool>|
     -> Result<(), String> {
        while let Some(item) = pending_handoff.pop_front() {
            match consumer_tx.try_send(item) {
                Ok(()) => {}
                Err(TrySendError::Full(item)) => {
                    pending_handoff.push_front(item);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Err("batch consumer stopped".into());
                }
            }
        }
        if consumer_stopped.load(Ordering::Acquire) {
            return Err("batch consumer stopped".into());
        }
        Ok(())
    };

    let evict_worker = |slot: usize,
                        reason: PeerError,
                        slow_bps: Option<u64>,
                        active: &mut BTreeMap<usize, ActiveWorker<'scope>>,
                        exiting_slots: &mut usize,
                        in_flight_global: &mut HashMap<usize, Vec<InFlightAttempt>>,
                        pending: &mut BTreeSet<usize>,
                        avoid_peer: &mut HashMap<usize, usize>,
                        buffer: &BTreeMap<usize, (SocketAddr, Vec<u8>, ByteCharge)>,
                        next_admit: usize,
                        outcome: &mut StreamOutcome,
                        callbacks: &mut C| {
        let Some(mut worker) = active.remove(&slot) else {
            return;
        };
        worker.evicted = true;
        worker.stop_peer.store(true, Ordering::Release);
        (worker.shutdown)();
        // Drop cmd_tx immediately so writer thread wakes and exits.
        drop(worker.cmd_tx.take());
        if let Some(wh) = worker.writer_handle.take() {
            let _ = wh.join();
        }
        *exiting_slots += 1;
        if let Some(bps) = slow_bps {
            callbacks.on_peer_slow(worker.addr, bps);
        } else {
            outcome.failures.push((worker.addr, reason.clone()));
            callbacks.on_peer_failure(worker.addr, &reason);
        }
        callbacks.on_connected_count(active.len() as u32);
        for &idx in worker.assigned.keys() {
            if let Some(attempts) = in_flight_global.get_mut(&idx) {
                attempts.retain(|a| a.slot != slot);
                if attempts.is_empty() {
                    in_flight_global.remove(&idx);
                }
            }
            if idx >= next_admit
                && !buffer.contains_key(&idx)
                && !in_flight_global.contains_key(&idx)
            {
                avoid_peer.insert(idx, slot);
                pending.insert(idx);
            }
        }
    };

    let dispatch = |active: &mut BTreeMap<usize, ActiveWorker<'scope>>,
                    pending: &mut BTreeSet<usize>,
                    avoid_peer: &mut HashMap<usize, usize>,
                    in_flight_global: &mut HashMap<usize, Vec<InFlightAttempt>>,
                    gens: &mut HashMap<usize, usize>,
                    buffer_len: usize,
                    next_admit: usize,
                    global_reserved: &Arc<AtomicUsize>| {
        if pending.is_empty() || active.is_empty() || buffer_len >= cfg.max_ooo_buffered {
            return;
        }
        let now = Instant::now();
        let max_proven_bps = active
            .values()
            .filter(|w| {
                !w.evicted && w.cmd_tx.is_some() && w.rate.blocks_delivered >= PROBE_BLOCKS_REQUIRED
            })
            .map(|w| w.rate.effective_bps(now))
            .max()
            .unwrap_or(0);
        let head_cutoff = max_proven_bps / 4;
        let window_cutoff = head_cutoff.min(PROBE_GRADUATE_BPS);

        // Separate full-window graduation (tier 1) from head priority (tier 0)
        // so ramping peers open TCP cwnd without blocking `next_admit`.
        let mut order: Vec<(usize, u8, bool, u64, usize)> = active
            .iter()
            .filter(|(_, w)| !w.evicted && w.cmd_tx.is_some())
            .map(|(&slot, w)| {
                let bps = w.rate.effective_bps(now);
                let tier = if max_proven_bps == 0
                    || (w.rate.blocks_delivered >= PROBE_BLOCKS_REQUIRED && bps >= head_cutoff)
                {
                    0
                } else if w.rate.blocks_delivered >= PROBE_BLOCKS_REQUIRED && bps >= window_cutoff {
                    1
                } else {
                    2
                };
                (slot, tier, w.assigned.is_empty(), bps, w.assigned.len())
            })
            .collect();

        if max_proven_bps == 0 {
            order.sort_by(|a, b| {
                b.2.cmp(&a.2)
                    .then_with(|| b.3.cmp(&a.3))
                    .then_with(|| a.4.cmp(&b.4))
                    .then_with(|| a.0.cmp(&b.0))
            });
        } else {
            order.sort_by(|a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| b.3.cmp(&a.3))
                    .then_with(|| a.4.cmp(&b.4))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }

        let mut remaining_idle = order.iter().filter(|x| x.2).count().max(1);
        let active_count = order.len();
        let reserve_hedge = active_count > 1 && cfg.per_peer_max > 2 && cfg.max_in_flight > 2;
        let normal_global_cap = if reserve_hedge {
            cfg.max_in_flight - 1
        } else {
            cfg.max_in_flight
        };

        for (slot, tier, was_idle, _, _) in order {
            if pending.is_empty() {
                break;
            }
            let head_pending = pending.first() == Some(&next_admit);
            let global_in_flight: usize = active.values().map(|w| w.assigned.len()).sum();
            let allow_head_slot = head_pending && tier == 0;
            let eff_global_cap = if allow_head_slot {
                cfg.max_in_flight
            } else {
                normal_global_cap
            };
            let slot_room = eff_global_cap.saturating_sub(global_in_flight);
            let reserved = global_reserved.load(Ordering::Acquire);
            let byte_slots = cfg.cap_bytes.saturating_sub(reserved) / FRAME;
            if slot_room == 0 || byte_slots == 0 {
                break;
            }
            let Some(worker) = active.get_mut(&slot) else {
                continue;
            };
            let use_offset_probe = max_proven_bps > 0 && tier > 0;
            let use_small_window = max_proven_bps > 0 && tier >= 2;
            let normal_peer_cap = if use_small_window {
                PROBE_WINDOW.min(cfg.per_peer_max)
            } else if reserve_hedge && tier == 0 {
                cfg.per_peer_max - 1
            } else {
                cfg.per_peer_max
            };
            let peer_cap = if allow_head_slot {
                cfg.per_peer_max
            } else {
                normal_peer_cap
            };
            let low_water = if use_small_window {
                normal_peer_cap / 2
            } else {
                cfg.refill_low_water.min(normal_peer_cap)
            };
            let need_refill = worker.assigned.is_empty()
                || worker.assigned.len() <= low_water
                || (allow_head_slot && worker.assigned.len() < peer_cap);
            if !need_refill {
                continue;
            }
            // Reserve slot #16 on Tier-0 peers strictly for `next_admit` (direct or hedge):
            // if `next_admit` is pending and this peer is already at normal_peer_cap (15),
            // allow only the single head block; otherwise stop non-head refills at 15.
            let mut want = if allow_head_slot && worker.assigned.len() >= normal_peer_cap {
                1
            } else {
                normal_peer_cap
                    .saturating_sub(worker.assigned.len())
                    .min(normal_global_cap.saturating_sub(global_in_flight))
                    .max(usize::from(allow_head_slot))
            };
            want = want.min(slot_room).min(byte_slots).min(pending.len());
            if want == 0 {
                continue;
            }
            if max_proven_bps == 0 && was_idle {
                if pending.len() < normal_peer_cap.saturating_mul(remaining_idle) {
                    want = want.min(pending.len().div_ceil(remaining_idle)).max(1);
                }
                remaining_idle = remaining_idle.saturating_sub(1).max(1);
            }

            let mut chosen: Vec<usize> = Vec::with_capacity(want);
            if !use_offset_probe {
                let mut skipped: Vec<usize> = Vec::new();
                while chosen.len() < want {
                    let Some(idx) = pending.pop_first() else {
                        break;
                    };
                    if active_count > 1 && avoid_peer.get(&idx) == Some(&slot) {
                        skipped.push(idx);
                        continue;
                    }
                    chosen.push(idx);
                }
                for idx in skipped {
                    pending.insert(idx);
                }
            } else {
                chosen = select_probe_indices(
                    pending,
                    next_admit,
                    head_pending,
                    slot,
                    active_count,
                    avoid_peer,
                    want,
                );
            }
            if chosen.is_empty() {
                continue;
            }
            let mut assign_items: Vec<AssignItem> = Vec::with_capacity(chosen.len());
            let mut committed: Vec<(usize, usize)> = Vec::with_capacity(chosen.len());
            for idx in chosen {
                let Some(charge) = ByteCharge::try_new(global_reserved, FRAME, cfg.cap_bytes)
                else {
                    pending.insert(idx);
                    break;
                };
                let g = gens.get(&idx).copied().unwrap_or(0);
                gens.insert(idx, g);
                assign_items.push((idx, targets[idx].1, g, charge));
                committed.push((idx, g));
            }
            if assign_items.is_empty() {
                continue;
            }
            if worker
                .cmd_tx
                .as_ref()
                .is_some_and(|tx| tx.send(assign_items).is_ok())
            {
                if worker.assigned.is_empty() {
                    worker.last_block_at = now;
                }
                worker.rate.on_assign_nonempty(now);
                for (idx, g) in committed {
                    avoid_peer.remove(&idx);
                    worker.assigned.insert(idx, (g, now));
                    in_flight_global
                        .entry(idx)
                        .or_default()
                        .push(InFlightAttempt {
                            slot,
                            attempt: g,
                            sent_at: now,
                        });
                }
            } else {
                for (idx, _) in committed {
                    pending.insert(idx);
                }
            }
        }
    };

    dispatch(
        &mut active,
        &mut pending,
        &mut avoid_peer,
        &mut in_flight_global,
        &mut gens,
        buffer.len(),
        next_admit,
        &global_reserved,
    );

    'coord: loop {
        if let Err(e) = pump_handoff(&mut pending_handoff, &consumer_tx, consumer_stopped) {
            outcome.admit_error = Some(e);
            break;
        }
        if next_admit >= count && pending_handoff.is_empty() {
            break;
        }
        if stop.load(Ordering::Acquire) {
            outcome.admit_error = Some("stopping".into());
            break;
        }
        if active.is_empty() && probing.is_empty() && next_admit < count {
            // Try one refill before declaring total peer loss (Stage-1 TCP dials bounded by MAX_TCP_DIALS).
            local_defer.retain(|_, until| *until > Instant::now());
            let framer_room =
                MAX_CONCURRENT_FRAMERS.saturating_sub(cfg.live_framers.load(Ordering::Acquire));
            let need = if framer_room > 0 {
                cfg.target_peers.saturating_mul(2).min(MAX_TCP_DIALS)
            } else {
                0
            };
            if need > 0 {
                let deferred: Vec<SocketAddr> = local_defer.keys().copied().collect();
                let want_addrs = callbacks.wants_learned_addrs();
                let candidates = callbacks.select_candidates(&deferred, need);
                for addr in candidates.into_iter().take(need) {
                    if probing.insert(addr) {
                        spawn_probe(
                            scope,
                            addr,
                            next_admit,
                            want_addrs,
                            ev_tx.clone(),
                            Arc::clone(&probe_cancel),
                        );
                    }
                }
            }
            if active.is_empty() && probing.is_empty() && local_defer.is_empty() {
                if outcome.failed_source.is_none() {
                    let err = outcome
                        .failures
                        .last()
                        .map(|(a, e)| (*a, e.clone()))
                        .unwrap_or_else(|| {
                            (first_addr, PeerError::Transport("no healthy peer".into()))
                        });
                    outcome.failed_source = Some(err);
                }
                break;
            }
        }

        match ev_rx.recv_timeout(COORD_TICK) {
            Ok(WorkerEvent::Block {
                slot,
                idx,
                attempt,
                addr,
                payload,
                charge,
            }) => {
                let now = Instant::now();
                let len = payload.len();
                if let Some(worker) = active.get_mut(&slot) {
                    worker.assigned.remove(&idx);
                    worker.last_block_at = now;
                    worker.rate.on_block(len);
                    if worker.assigned.is_empty() {
                        worker.rate.on_assign_empty(now);
                    }
                    if !worker.is_lead {
                        push_unique(&mut outcome.helper_successes, addr);
                        callbacks.on_peer_success(addr);
                    }
                }
                if let Some(attempts) = in_flight_global.get_mut(&idx) {
                    attempts.retain(|a| !(a.slot == slot && a.attempt == attempt));
                    if attempts.is_empty() {
                        in_flight_global.remove(&idx);
                    }
                }
                if idx >= next_admit && !buffer.contains_key(&idx) {
                    buffer.insert(idx, (addr, payload, charge));
                } else {
                    drop((payload, charge));
                }

                // Drain all newly contiguous blocks into non-blocking pending_handoff.
                while let Some((src_addr, bytes, ch)) = buffer.remove(&next_admit) {
                    let (hdr, hash, height) = targets[next_admit];
                    pending_handoff.push_back((src_addr, hdr, hash, height, bytes, ch));
                    next_admit += 1;
                }
                if let Err(e) = pump_handoff(&mut pending_handoff, &consumer_tx, consumer_stopped) {
                    outcome.admit_error = Some(e);
                    break 'coord;
                }
                dispatch(
                    &mut active,
                    &mut pending,
                    &mut avoid_peer,
                    &mut in_flight_global,
                    &mut gens,
                    buffer.len(),
                    next_admit,
                    &global_reserved,
                );
            }
            Ok(WorkerEvent::LearnedAddrs { from, addrs }) => {
                callbacks.on_learned_addrs(from, &addrs);
            }
            Ok(WorkerEvent::Dead { slot, addr, err }) => {
                if let Some(mut worker) = active.remove(&slot) {
                    drop(worker.cmd_tx.take());
                    if let Some(wh) = worker.writer_handle.take() {
                        let _ = wh.join();
                    }
                    let peer_err =
                        err.unwrap_or_else(|| PeerError::Transport("peer disconnected".into()));
                    outcome.failures.push((addr, peer_err.clone()));
                    callbacks.on_peer_failure(addr, &peer_err);
                    callbacks.on_connected_count(active.len() as u32);
                    for &idx in worker.assigned.keys() {
                        if let Some(attempts) = in_flight_global.get_mut(&idx) {
                            attempts.retain(|a| a.slot != slot);
                            if attempts.is_empty() {
                                in_flight_global.remove(&idx);
                            }
                        }
                        if idx >= next_admit
                            && !buffer.contains_key(&idx)
                            && !in_flight_global.contains_key(&idx)
                        {
                            avoid_peer.insert(idx, slot);
                            pending.insert(idx);
                        }
                    }
                } else {
                    exiting_slots = exiting_slots.saturating_sub(1);
                }
                dispatch(
                    &mut active,
                    &mut pending,
                    &mut avoid_peer,
                    &mut in_flight_global,
                    &mut gens,
                    buffer.len(),
                    next_admit,
                    &global_reserved,
                );
            }
            Ok(WorkerEvent::Stopped { slot, peer, permit }) => {
                exiting_slots = exiting_slots.saturating_sub(1);
                outcome
                    .returned_peers
                    .push((Some(slot) == lead_slot, *peer, permit));
            }
            Ok(WorkerEvent::ProbeOk {
                addr,
                mut peer,
                permit,
            }) => {
                probing.remove(&addr);
                let learned = peer.take_learned_addrs();
                if !learned.is_empty() {
                    callbacks.on_learned_addrs(addr.ip(), &learned);
                }
                if next_admit >= count
                    || stop.load(Ordering::Acquire)
                    || active.len() >= cfg.target_peers
                    || active.values().any(|w| w.addr == addr)
                {
                    let _ = peer.fail("probe unneeded");
                    drop(peer);
                    drop(permit);
                    continue;
                }
                peer.cancel = None;
                let slot = next_slot;
                next_slot += 1;
                match spawn_real_peer(
                    scope,
                    slot,
                    *peer,
                    permit,
                    false,
                    ev_tx.clone(),
                    Arc::clone(&global_reserved),
                ) {
                    Ok(worker) => {
                        active.insert(slot, worker);
                        callbacks.on_connected_count(active.len() as u32);
                        dispatch(
                            &mut active,
                            &mut pending,
                            &mut avoid_peer,
                            &mut in_flight_global,
                            &mut gens,
                            buffer.len(),
                            next_admit,
                            &global_reserved,
                        );
                    }
                    Err(boxed) => {
                        let (mut p, err, permit) = *boxed;
                        let _ = p.fail("spawn failed");
                        drop(p);
                        drop(permit);
                        outcome.failures.push((addr, err.clone()));
                        callbacks.on_peer_failure(addr, &err);
                    }
                }
            }
            Ok(WorkerEvent::ProbeErr { addr, err }) => {
                probing.remove(&addr);
                if matches!(err, PeerError::Local(_)) {
                    local_defer.insert(addr, Instant::now() + LOCAL_DEFER_DURATION);
                } else {
                    outcome.failures.push((addr, err.clone()));
                }
                callbacks.on_peer_failure(addr, &err);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // Periodic tick: stalls, head-of-line hedge, slow-peer eviction, OOO valve, refill.
        let now = Instant::now();

        // 1. Peer idle-stall eviction.
        let stalled: Vec<usize> = active
            .iter()
            .filter(|(_, w)| {
                !w.assigned.is_empty() && now.duration_since(w.last_block_at) >= cfg.stall_timeout
            })
            .map(|(&slot, _)| slot)
            .collect();
        for slot in stalled {
            evict_worker(
                slot,
                PeerError::Transport("peer stalled".into()),
                None,
                &mut active,
                &mut exiting_slots,
                &mut in_flight_global,
                &mut pending,
                &mut avoid_peer,
                &buffer,
                next_admit,
                &mut outcome,
                callbacks,
            );
        }

        // 2. Head-of-line speculative hedge onto a second peer without killing the first yet.
        // Enforces both global `max_in_flight` and per-peer `per_peer_max` bounds; Tier-0
        // peers reserve slot #16 on normal dispatch so fast peers stay eligible to hedge.
        let global_in_flight_now: usize = active.values().map(|w| w.assigned.len()).sum();
        if next_admit < count
            && global_in_flight_now < cfg.max_in_flight
            && !buffer.contains_key(&next_admit)
            && !pending.contains(&next_admit)
            && let Some(attempts) = in_flight_global.get(&next_admit)
            && attempts.len() == 1
        {
            let orig = attempts[0];
            let elapsed = now.duration_since(orig.sent_at);
            if elapsed >= cfg.hedge_timeout {
                let orig_bps = active
                    .get(&orig.slot)
                    .map_or(0, |w| w.rate.effective_bps(now));
                let allow_slower_fallback = elapsed >= cfg.hedge_timeout.saturating_mul(2);
                let best_other = active
                    .iter()
                    .filter(|&(&slot, w)| {
                        slot != orig.slot
                            && !w.evicted
                            && w.cmd_tx.is_some()
                            && w.assigned.len() < cfg.per_peer_max
                            && (allow_slower_fallback || w.rate.effective_bps(now) >= orig_bps)
                    })
                    .max_by_key(|(_, w)| w.rate.effective_bps(now))
                    .map(|(&slot, _)| slot);
                if let Some(hedge_slot) = best_other {
                    if global_reserved
                        .load(Ordering::Acquire)
                        .saturating_add(FRAME)
                        > cfg.cap_bytes
                        && let Some((ev_idx, _)) = buffer.pop_last()
                    {
                        pending.insert(ev_idx);
                    }
                    if let Some(charge) =
                        ByteCharge::try_new(&global_reserved, FRAME, cfg.cap_bytes)
                    {
                        let next_g = gens.get(&next_admit).copied().unwrap_or(0) + 1;
                        gens.insert(next_admit, next_g);
                        if let Some(w) = active.get_mut(&hedge_slot)
                            && w.cmd_tx.as_ref().is_some_and(|tx| {
                                tx.send(vec![(next_admit, targets[next_admit].1, next_g, charge)])
                                    .is_ok()
                            })
                        {
                            if w.assigned.is_empty() {
                                w.last_block_at = now;
                            }
                            w.rate.on_assign_nonempty(now);
                            w.assigned.insert(next_admit, (next_g, now));
                            in_flight_global
                                .entry(next_admit)
                                .or_default()
                                .push(InFlightAttempt {
                                    slot: hedge_slot,
                                    attempt: next_g,
                                    sent_at: now,
                                });
                        }
                    }
                }
            }
        }

        // 3. Two-regime mid-stream slow-peer eviction during IBD.
        // Always protects the top 2 measured incumbents across both tiers.
        // Fast-evicts obviously-slow residential peers (< FAST_EVICT_FLOOR_BPS)
        // after fast_evict_warmup once >= 1 block completed; ramping peers get
        // full slow_warmup before under-full (< SLOW_FLOOR_BPS) or full-pool rotation.
        if cfg.ibd && now.duration_since(last_slow_check) >= cfg.slow_check_interval {
            last_slow_check = now;
            let mut measured: Vec<(u64, usize, bool)> = Vec::new();
            for (&slot, w) in active.iter_mut() {
                let age = now.duration_since(w.joined_at);
                let is_mature = age >= cfg.slow_warmup;
                let fast_eligible = age >= cfg.fast_evict_warmup && w.rate.blocks_delivered >= 1;
                if !is_mature && !fast_eligible {
                    continue;
                }
                if let Some(w_bps) = w.rate.roll_window(now, cfg.slow_min_active_ms) {
                    callbacks.on_peer_throughput(w.addr, w_bps);
                    measured.push((w.rate.smoothed_bps, slot, is_mature));
                }
            }
            if measured.len() >= 3 {
                measured.sort_unstable_by_key(|&(bps, _, _)| bps);
                let top_bps = measured.last().map_or(0, |&(bps, _, _)| bps);
                let candidates = &measured[..measured.len() - 2];
                let mut to_evict: Vec<(u64, usize)> = candidates
                    .iter()
                    .copied()
                    .filter(|&(bps, _, _)| bps < FAST_EVICT_FLOOR_BPS)
                    .take(MAX_FAST_EVICTS_PER_TICK)
                    .map(|(bps, slot, _)| (bps, slot))
                    .collect();
                if to_evict.is_empty() {
                    to_evict = candidates
                        .iter()
                        .copied()
                        .filter(|&(bps, _, is_mature)| is_mature && bps < SLOW_FLOOR_BPS)
                        .take(MAX_SLOW_EVICTS_PER_TICK)
                        .map(|(bps, slot, _)| (bps, slot))
                        .collect();
                }
                if to_evict.is_empty() && active.len() >= cfg.target_peers {
                    let rel_threshold = if top_bps >= SLOW_TOP_MIN_BPS {
                        (top_bps / SLOW_TOP_DIVISOR).clamp(SLOW_FLOOR_BPS, SLOW_FULL_EVICT_CAP_BPS)
                    } else {
                        SLOW_FLOOR_BPS
                    };
                    to_evict = candidates
                        .iter()
                        .copied()
                        .filter(|&(bps, _, is_mature)| is_mature && bps < rel_threshold)
                        .take(MAX_SLOW_EVICTS_PER_TICK)
                        .map(|(bps, slot, _)| (bps, slot))
                        .collect();
                    if to_evict.is_empty()
                        && top_bps < SLOW_EXPLORE_CAP_BPS
                        && now.duration_since(last_explore_evict) >= cfg.full_explore_interval
                        && let Some(&(bps, slot, _)) = candidates
                            .iter()
                            .find(|&&(bps, _, is_mature)| is_mature && bps < SLOW_EXPLORE_CAP_BPS)
                    {
                        last_explore_evict = now;
                        to_evict.push((bps, slot));
                    }
                }
                for (bps, slow_slot) in to_evict {
                    evict_worker(
                        slow_slot,
                        PeerError::Transport("slow peer evicted".into()),
                        Some(bps),
                        &mut active,
                        &mut exiting_slots,
                        &mut in_flight_global,
                        &mut pending,
                        &mut avoid_peer,
                        &buffer,
                        next_admit,
                        &mut outcome,
                        callbacks,
                    );
                }
            }
        }

        // 4. OOO buffer eviction valve if head-of-line is pending under credit pressure.
        while pending.first() == Some(&next_admit)
            && (global_reserved
                .load(Ordering::Acquire)
                .saturating_add(FRAME)
                > cfg.cap_bytes
                || buffer.len() >= cfg.max_ooo_buffered)
            && let Some((evicted_idx, _)) = buffer.pop_last()
        {
            pending.insert(evicted_idx);
        }

        // 5. Mid-stream two-stage background peer replacement.
        // Stage-1 TCP dials run up to MAX_TCP_DIALS without consuming FramerPermits or nonces;
        // Stage-2 handshakes acquire RAII FramerPermits bounded by MAX_CONCURRENT_FRAMERS.
        local_defer.retain(|_, until| *until > now);
        let missing_active = cfg.target_peers.saturating_sub(active.len());
        let desired_probing = missing_active.saturating_mul(4).min(MAX_TCP_DIALS);
        let max_launch = desired_probing
            .saturating_sub(probing.len())
            .min(MAX_TCP_DIALS.saturating_sub(probing.len()));
        let framer_available = cfg.live_framers.load(Ordering::Acquire) < MAX_CONCURRENT_FRAMERS;
        let cooldown_ok =
            last_probe_attempt.is_none_or(|t| now.duration_since(t) >= PROBE_COOLDOWN);
        if missing_active > 0
            && max_launch > 0
            && next_admit < count
            && framer_available
            && cooldown_ok
        {
            let mut exclude: Vec<SocketAddr> = active.values().map(|w| w.addr).collect();
            exclude.extend(probing.iter().copied());
            exclude.extend(local_defer.keys().copied());
            let want_addrs = callbacks.wants_learned_addrs();
            let candidates = callbacks.select_candidates(&exclude, max_launch);
            if candidates.is_empty() {
                last_probe_attempt = Some(now);
            } else {
                for addr in candidates.into_iter().take(max_launch) {
                    if probing.insert(addr) {
                        spawn_probe(
                            scope,
                            addr,
                            next_admit,
                            want_addrs,
                            ev_tx.clone(),
                            Arc::clone(&probe_cancel),
                        );
                    }
                }
            }
        }

        dispatch(
            &mut active,
            &mut pending,
            &mut avoid_peer,
            &mut in_flight_global,
            &mut gens,
            buffer.len(),
            next_admit,
            &global_reserved,
        );
    }

    // Teardown: cancel in-flight probes, cleanly return idle ready peers or close dirty ones.
    probe_cancel.store(true, Ordering::Release);
    let clean_exit = outcome.admit_error.is_none()
        && outcome.failed_source.is_none()
        && next_admit >= count
        && pending_handoff.is_empty()
        && !stop.load(Ordering::Acquire);

    // Drop any unconsumed local charges first.
    buffer.clear();
    pending_handoff.clear();

    let mut waiting_events = exiting_slots + probing.len();
    let mut clean_handles: HashMap<usize, (Arc<AtomicBool>, ShutdownFn)> = HashMap::new();
    let teardown_now = Instant::now();
    for (slot, mut worker) in active {
        if !worker.evicted && worker.rate.blocks_delivered >= PROBE_BLOCKS_REQUIRED {
            let bps = worker.rate.effective_bps(teardown_now);
            if bps > 0 {
                callbacks.on_peer_throughput(worker.addr, bps);
            }
        }
        drop(worker.cmd_tx.take());
        if let Some(wh) = worker.writer_handle.take() {
            let _ = wh.join();
        }
        if clean_exit && worker.assigned.is_empty() {
            worker.clean_stop.store(true, Ordering::Release);
            clean_handles.insert(slot, (worker.stop_peer, worker.shutdown));
        } else {
            worker.stop_peer.store(true, Ordering::Release);
            (worker.shutdown)();
        }
        waiting_events += 1;
    }
    drop(ev_tx);
    let teardown_start = Instant::now();
    let mut forced_teardown = false;
    while waiting_events > 0 {
        if !forced_teardown
            && (stop.load(Ordering::Acquire) || teardown_start.elapsed() >= Duration::from_secs(2))
        {
            forced_teardown = true;
            for (_, (flag, shutdown)) in clean_handles.drain() {
                flag.store(true, Ordering::Release);
                shutdown();
            }
        }
        match ev_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(WorkerEvent::Stopped { slot, peer, permit }) => {
                clean_handles.remove(&slot);
                waiting_events = waiting_events.saturating_sub(1);
                outcome
                    .returned_peers
                    .push((Some(slot) == lead_slot, *peer, permit));
            }
            Ok(WorkerEvent::Dead { slot, .. }) => {
                clean_handles.remove(&slot);
                waiting_events = waiting_events.saturating_sub(1);
            }
            Ok(WorkerEvent::ProbeOk {
                mut peer, permit, ..
            }) => {
                waiting_events = waiting_events.saturating_sub(1);
                let _ = peer.fail("shutdown");
                drop(peer);
                drop(permit);
            }
            Ok(WorkerEvent::ProbeErr { .. }) => {
                waiting_events = waiting_events.saturating_sub(1);
            }
            Ok(WorkerEvent::Block { .. } | WorkerEvent::LearnedAddrs { .. }) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    outcome.last_explore_evict = last_explore_evict;
    outcome
}

/// Reusable pool of persistent helper `Peer` sessions (max `MAX_HELPERS`).
pub struct DownloadPool {
    helpers: Vec<Peer>,
    last_explore_evict: Instant,
}

impl Default for DownloadPool {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadPool {
    pub fn new() -> Self {
        Self {
            helpers: Vec::new(),
            last_explore_evict: Instant::now(),
        }
    }

    pub fn helper_addrs(&self) -> Vec<SocketAddr> {
        self.helpers.iter().map(|p| p.addr).collect()
    }

    /// Race up to `min(need * 2, MAX_CONCURRENT_FRAMERS - (1 + self.helpers.len()))`
    /// helper candidates in parallel (staying within both `MAX_CONCURRENT_FRAMERS` and
    /// `nonces::SLOTS = 16`) and keep up to `need` clean helpers (capped at `MAX_HELPERS`).
    #[allow(clippy::too_many_arguments)]
    pub fn attach_candidates(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        ibd: bool,
        targets: &[Target],
        stop: Option<Arc<AtomicBool>>,
    ) -> Vec<(SocketAddr, PeerError)> {
        self.helpers
            .retain(|p| p.scheduler.peer_phase(p.id) == Some(Phase::Ready));
        let need = MAX_HELPERS.saturating_sub(self.helpers.len());
        if need == 0 || stop.as_ref().is_some_and(|s| s.load(Ordering::Acquire)) {
            return Vec::new();
        }
        let mut candidate_addrs: Vec<SocketAddr> = Vec::new();
        for &addr in addrs {
            if self.helpers.iter().any(|p| p.addr == addr) || candidate_addrs.contains(&addr) {
                continue;
            }
            candidate_addrs.push(addr);
        }
        let avail = crate::nonces::available_slots().saturating_sub(2);
        // Reserve 1 framer slot for the lead peer plus existing retained helpers so
        // pre-streaming attachment also stays within MAX_CONCURRENT_FRAMERS.
        let framer_headroom = MAX_CONCURRENT_FRAMERS.saturating_sub(1 + self.helpers.len());
        let max_race = need.saturating_mul(2).min(framer_headroom).min(avail);
        candidate_addrs.truncate(max_race);
        self.connect_helpers(
            candidate_addrs,
            tip_height,
            now,
            locator,
            network,
            ibd,
            targets,
            stop,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn attach(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        ibd: bool,
        targets: &[Target],
        stop: Option<Arc<AtomicBool>>,
    ) -> Vec<(SocketAddr, PeerError)> {
        self.helpers
            .retain(|p| p.scheduler.peer_phase(p.id) == Some(Phase::Ready));
        let need = MAX_HELPERS.saturating_sub(self.helpers.len());
        if need == 0 || stop.as_ref().is_some_and(|s| s.load(Ordering::Acquire)) {
            return Vec::new();
        }
        let mut missing: Vec<SocketAddr> = Vec::new();
        for &addr in addrs {
            if missing.len() >= need {
                break;
            }
            if self.helpers.iter().any(|p| p.addr == addr) || missing.contains(&addr) {
                continue;
            }
            missing.push(addr);
        }
        self.connect_helpers(
            missing, tip_height, now, locator, network, ibd, targets, stop,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn connect_helpers(
        &mut self,
        addrs: Vec<SocketAddr>,
        tip_height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        ibd: bool,
        targets: &[Target],
        stop: Option<Arc<AtomicBool>>,
    ) -> Vec<(SocketAddr, PeerError)> {
        let mut failures = Vec::new();
        if addrs.is_empty() {
            return failures;
        }
        let check_slice = &targets[..targets.len().min(MAX_HEADERS_RESULTS)];
        let header_tip = targets.last().map(|t| t.2);
        let min_height = targets.first().map_or(tip_height, |t| t.2);
        let joined = thread::scope(|scope| {
            let mut handles = Vec::with_capacity(addrs.len());
            for (index, addr) in addrs.into_iter().enumerate() {
                let locator = locator.clone();
                let cancel = stop.clone();
                handles.push((
                    addr,
                    scope.spawn(move || {
                        let mut peer = Peer::connect_slot(
                            addr,
                            tip_height,
                            now,
                            locator,
                            network,
                            super::ConnectOpts {
                                slot: index + 1,
                                ibd,
                                learn_addrs: false,
                                connect_timeout: Some(HELPER_CONNECT_TIMEOUT),
                                cancel,
                            },
                        )?;
                        let saved_timeout = peer.headers_timeout;
                        peer.headers_timeout = HELPER_HEADERS_TIMEOUT;
                        peer.require_page(check_slice)?;
                        peer.headers_timeout = saved_timeout;
                        peer.set_cancel(None);
                        if !peer.is_witness_block_eligible(header_tip, min_height) {
                            return Err(PeerError::Refused(
                                peer.fail("peer not eligible for witness block download"),
                            ));
                        }
                        Ok::<_, PeerError>(peer)
                    }),
                ));
            }
            handles
                .into_iter()
                .map(|(addr, h)| {
                    (
                        addr,
                        h.join()
                            .unwrap_or_else(|_| Err(PeerError::Transport("reader failed".into()))),
                    )
                })
                .collect::<Vec<_>>()
        });
        for (addr, result) in joined {
            match result {
                Ok(peer) if self.helpers.len() < MAX_HELPERS => self.helpers.push(peer),
                Ok(mut peer) => {
                    let _ = peer.fail("helper pool full");
                }
                Err(e) => failures.push((addr, e)),
            }
        }
        failures
    }

    /// Download `targets` via the production streaming pipeline, adapting each block
    /// to the per-block callback (used by unit/protocol tests).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn download_pipelined<A>(
        &mut self,
        lead: &mut Peer,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        stall_timeout: Duration,
        mut admit: A,
    ) -> DownloadOutcome
    where
        A: FnMut(SocketAddr, BlockHash, u32, Vec<u8>) -> Result<(), String> + Send,
    {
        let mut parent = [0u8; 32];
        if let Some(first) = targets.first() {
            parent.copy_from_slice(&first.0[4..36]);
        }
        let sweep = ValidatedSweep {
            targets: targets.to_vec(),
            tip_height: targets.last().map_or(tip_height, |t| t.2),
            parent,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let mut callbacks = NoopCallbacks;
        let lead_addr = lead.addr;
        let network = lead.network;
        let mut result = DownloadOutcome::default();
        if let Err(e) = validate_addrs(addrs, network) {
            result.failed_source = Some((lead_addr, PeerError::Transport(e)));
            return result;
        }
        if !addrs.contains(&lead_addr) {
            result.failed_source =
                Some((lead_addr, PeerError::Transport("missing lead peer".into())));
            return result;
        }
        if let Err(e) = lead.ensure_ready() {
            result.failed_source = Some((lead_addr, PeerError::Transport(e)));
            return result;
        }
        let headers: Vec<_> = targets
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        if targets.len() > lead.admitted.len()
            || !lead.admitted.make_contiguous().ends_with(&headers)
        {
            result.failed_source = Some((
                lead_addr,
                PeerError::Transport("targets must be the admitted suffix".into()),
            ));
            return result;
        }
        lead.admitted.clear();
        let helper_addrs: Vec<SocketAddr> =
            addrs.iter().copied().filter(|a| *a != lead_addr).collect();
        self.download_streaming_lead_ref(
            lead,
            &helper_addrs,
            tip_height,
            now,
            &sweep,
            stall_timeout,
            &stop,
            &mut callbacks,
            move |batch| {
                for (src, _hdr, hash, height, payload) in batch {
                    admit(src, hash, height, payload)?;
                }
                Ok(())
            },
        )
    }

    /// Production streaming downloader accepting an optional owned `lead` peer (returned
    /// if it finishes cleanly with empty in-flight) plus live `PoolCallbacks` for
    /// mid-stream dead/slow peer replacement.
    #[allow(clippy::too_many_arguments)]
    pub fn download_streaming_batched<C, A>(
        &mut self,
        lead: Option<Peer>,
        explicit_helpers: &[SocketAddr],
        tip_height: u32,
        now: u64,
        sweep: &ValidatedSweep,
        network: Network,
        ibd: bool,
        stall_timeout: Duration,
        stop: &Arc<AtomicBool>,
        callbacks: &mut C,
        mut admit_batch: A,
    ) -> (Option<Peer>, DownloadOutcome)
    where
        C: PoolCallbacks,
        A: FnMut(Vec<BlockItem>) -> Result<(), String> + Send,
    {
        let mut result = DownloadOutcome::default();
        let targets = &sweep.targets;
        if targets.is_empty() {
            return (lead, result);
        }
        if let Err(e) = validate_targets(targets) {
            let addr = lead
                .as_ref()
                .map(|p| p.addr)
                .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
            result.failed_source = Some((addr, PeerError::Transport(e)));
            return (lead, result);
        }
        if !explicit_helpers.is_empty()
            && let Err(e) = validate_addrs(explicit_helpers, network)
        {
            let addr = lead.as_ref().map(|p| p.addr).unwrap_or(explicit_helpers[0]);
            result.failed_source = Some((addr, PeerError::Transport(e)));
            return (lead, result);
        }

        let header_tip = sweep.tip_height;
        let min_height = targets[0].2;

        // Attach any explicit helpers (used by `--peer` mode and tests).
        if !explicit_helpers.is_empty()
            && let Ok(start) = HeaderLocator::new(vec![sweep.parent])
        {
            for (addr, e) in self.attach(
                explicit_helpers,
                tip_height,
                now,
                start,
                network,
                ibd,
                targets,
                Some(Arc::clone(stop)),
            ) {
                record_peer_failure(&mut result, addr, e);
            }
        }

        // Gather initial ready, witness-eligible peers: lead (if present) + pooled helpers.
        let mut initial_peers: Vec<(bool, Peer)> = Vec::new();
        if let Some(mut lead_peer) = lead {
            lead_peer.scheduler.set_recent_header_tip(Some(header_tip));
            if lead_peer.ensure_ready().is_ok()
                && lead_peer.is_witness_block_eligible(Some(header_tip), min_height)
            {
                initial_peers.push((true, lead_peer));
            } else {
                let addr = lead_peer.addr;
                let err = PeerError::Refused(
                    lead_peer.fail("lead peer not eligible for witness block download"),
                );
                record_peer_failure(&mut result, addr, err.clone());
                callbacks.on_peer_failure(addr, &err);
            }
        }
        for mut helper in std::mem::take(&mut self.helpers) {
            helper.scheduler.set_recent_header_tip(Some(header_tip));
            if helper.ensure_ready().is_ok()
                && helper.is_witness_block_eligible(Some(header_tip), min_height)
                && !initial_peers.iter().any(|(_, p)| p.addr == helper.addr)
            {
                initial_peers.push((false, helper));
            } else {
                let _ = helper.fail("helper not ready");
            }
        }

        let global_reserved = Arc::new(AtomicUsize::new(0));
        let live_framers = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(512);
        let consumer_stopped_flag = Arc::clone(&consumer_stopped);
        let consumer_err: Mutex<Option<String>> = Mutex::new(None);

        let stream_cfg = StreamConfig {
            max_in_flight: credit_bounded_max_in_flight((MAX_CONCURRENT_FRAMERS * FRAME) as u32),
            per_peer_max: MAX_IN_FLIGHT_PER_PEER
                .min(subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize),
            refill_low_water: REFILL_LOW_WATER,
            max_ooo_buffered: MAX_OOO_BUFFERED_BLOCKS,
            cap_bytes: STREAM_BODY_CAP_BYTES,
            stall_timeout,
            hedge_timeout: Duration::from_millis(HEAD_HEDGE_MS).min(stall_timeout),
            slow_check_interval: SLOW_CHECK_INTERVAL,
            fast_evict_warmup: FAST_EVICT_WARMUP,
            slow_warmup: SLOW_WARMUP,
            slow_min_active_ms: SLOW_MIN_ACTIVE_MS,
            full_explore_interval: FULL_EXPLORE_INTERVAL,
            last_explore_evict: self.last_explore_evict,
            ibd,
            target_peers: TARGET_TOTAL_PEERS,
            live_framers: Arc::clone(&live_framers),
        };

        let pipe_out = thread::scope(|scope| {
            let consumer_err_ref = &consumer_err;
            let consumer = scope.spawn(move || {
                let _exit_guard = ConsumerExitGuard(consumer_stopped_flag);
                const MAX_BATCH_BLKS: usize = 256;
                const MAX_BATCH_BYTES: usize = 32 * 1024 * 1024;
                const COALESCE_TARGET_BLKS: usize = 128;
                const COALESCE_TARGET_BYTES: usize = 4 * 1024 * 1024;
                const COALESCE_WINDOW: Duration = Duration::from_millis(25);
                while let Ok((s, h, hash, ht, body, guard)) = rx.recv() {
                    let mut batch = Vec::with_capacity(64);
                    let mut guards = Vec::with_capacity(64);
                    let mut batch_bytes = body.len();
                    batch.push((s, h, hash, ht, body));
                    guards.push(guard);
                    let coalesce_deadline = Instant::now() + COALESCE_WINDOW;
                    while batch.len() < MAX_BATCH_BLKS && batch_bytes < MAX_BATCH_BYTES {
                        let next_item = match rx.try_recv() {
                            Ok(item) => Some(item),
                            Err(mpsc::TryRecvError::Disconnected) => break,
                            Err(mpsc::TryRecvError::Empty) => {
                                if batch.len() < COALESCE_TARGET_BLKS
                                    && batch_bytes < COALESCE_TARGET_BYTES
                                {
                                    let rem =
                                        coalesce_deadline.saturating_duration_since(Instant::now());
                                    if rem.is_zero() {
                                        break;
                                    }
                                    match rx.recv_timeout(rem) {
                                        Ok(item) => Some(item),
                                        Err(
                                            mpsc::RecvTimeoutError::Timeout
                                            | mpsc::RecvTimeoutError::Disconnected,
                                        ) => break,
                                    }
                                } else {
                                    break;
                                }
                            }
                        };
                        let Some((s, h, hash, ht, body, guard)) = next_item else {
                            break;
                        };
                        let len = body.len();
                        if batch_bytes + len > MAX_BATCH_BYTES {
                            let res = admit_batch(std::mem::take(&mut batch));
                            guards.clear();
                            if let Err(e) = res {
                                *consumer_err_ref.lock().unwrap() = Some(e);
                                return;
                            }
                            batch_bytes = len;
                            batch.push((s, h, hash, ht, body));
                            guards.push(guard);
                        } else {
                            batch_bytes += len;
                            batch.push((s, h, hash, ht, body));
                            guards.push(guard);
                        }
                    }
                    let res = admit_batch(batch);
                    guards.clear();
                    if let Err(e) = res {
                        *consumer_err_ref.lock().unwrap() = Some(e);
                        return;
                    }
                }
            });

            let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();
            let initial_next_slot = initial_peers.len();
            let mut initial_workers = Vec::with_capacity(initial_peers.len());
            for (slot, (is_lead, mut peer)) in initial_peers.into_iter().enumerate() {
                let Some(permit) = FramerPermit::try_acquire(&live_framers, MAX_CONCURRENT_FRAMERS)
                else {
                    let _ = peer.fail("framer budget full");
                    continue;
                };
                match spawn_real_peer(
                    scope,
                    slot,
                    peer,
                    permit,
                    is_lead,
                    ev_tx.clone(),
                    Arc::clone(&global_reserved),
                ) {
                    Ok(w) => initial_workers.push(w),
                    Err(boxed) => {
                        let (mut p, e, permit) = *boxed;
                        let addr = p.addr;
                        let _ = p.fail("spawn failed");
                        drop(p);
                        drop(permit);
                        record_peer_failure(&mut result, addr, e.clone());
                        callbacks.on_peer_failure(addr, &e);
                    }
                }
            }

            let probe_framers = Arc::clone(&live_framers);
            let out = run_streaming_coordinator(
                scope,
                targets,
                initial_workers,
                initial_next_slot,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                stop,
                stream_cfg,
                callbacks,
                |scope, addr, frontier_idx, want_addrs, ev_tx, probe_cancel| {
                    let check_end = frontier_idx
                        .saturating_add(MAX_HEADERS_RESULTS)
                        .min(targets.len());
                    let check_slice: Vec<Target> = targets[frontier_idx..check_end].to_vec();
                    let frontier_height = check_slice.first().map_or(tip_height, |t| t.2);
                    let mut parent = [0u8; 32];
                    if let Some(first) = check_slice.first() {
                        parent.copy_from_slice(&first.0[4..36]);
                    }
                    let framers = Arc::clone(&probe_framers);
                    scope.spawn(move || {
                        if probe_cancel.load(Ordering::Acquire) {
                            let _ = ev_tx.send(WorkerEvent::ProbeErr {
                                addr,
                                err: PeerError::Local("cancelled".into()),
                            });
                            return;
                        }
                        let loc = match HeaderLocator::new(vec![parent]) {
                            Ok(l) => l,
                            Err(e) => {
                                let _ = ev_tx.send(WorkerEvent::ProbeErr {
                                    addr,
                                    err: PeerError::Transport(format!("locator: {e:?}")),
                                });
                                return;
                            }
                        };
                        // Stage 1: TCP connect without consuming FramerPermit or nonce.
                        let stream = match Peer::connect_tcp(
                            addr,
                            network,
                            HELPER_CONNECT_TIMEOUT,
                            Some(&probe_cancel),
                        ) {
                            Ok(s) => s,
                            Err(err) => {
                                let _ = ev_tx.send(WorkerEvent::ProbeErr { addr, err });
                                return;
                            }
                        };
                        // Stage 2: acquire FramerPermit before allocating InboundFramer or nonce.
                        let Some(permit) =
                            FramerPermit::try_acquire(&framers, MAX_CONCURRENT_FRAMERS)
                        else {
                            drop(stream);
                            let _ = ev_tx.send(WorkerEvent::ProbeErr {
                                addr,
                                err: PeerError::Local("framer budget full".into()),
                            });
                            return;
                        };
                        let res = Peer::handshake_stream(
                            stream,
                            addr,
                            tip_height,
                            now,
                            loc,
                            network,
                            super::ConnectOpts {
                                slot: 1,
                                ibd,
                                learn_addrs: want_addrs,
                                connect_timeout: Some(HELPER_CONNECT_TIMEOUT),
                                cancel: Some(probe_cancel),
                            },
                        )
                        .and_then(|mut peer| {
                            let saved = peer.headers_timeout;
                            peer.headers_timeout = HELPER_HEADERS_TIMEOUT;
                            if let Err(err) = peer.require_page(&check_slice) {
                                drop(peer);
                                return Err(err);
                            }
                            peer.headers_timeout = saved;
                            peer.scheduler.set_recent_header_tip(Some(header_tip));
                            if !peer.is_witness_block_eligible(Some(header_tip), frontier_height) {
                                let msg = peer.fail("peer not eligible for witness block download");
                                drop(peer);
                                return Err(PeerError::Refused(msg));
                            }
                            Ok(peer)
                        });
                        match res {
                            Ok(peer) => {
                                let _ = ev_tx.send(WorkerEvent::ProbeOk {
                                    addr,
                                    peer: Box::new(peer),
                                    permit,
                                });
                            }
                            Err(err) => {
                                drop(permit);
                                let _ = ev_tx.send(WorkerEvent::ProbeErr { addr, err });
                            }
                        }
                    });
                },
            );
            let _ = consumer.join();
            out
        });

        self.last_explore_evict = pipe_out.last_explore_evict;
        let admit_failed =
            pipe_out.admit_error.is_some() || consumer_err.into_inner().unwrap().is_some();
        result.helper_successes = pipe_out.helper_successes;
        for (addr, e) in pipe_out.failures {
            record_peer_failure(&mut result, addr, e);
        }
        let mut returned_lead: Option<Peer> = None;
        for (is_lead, peer, _permit) in pipe_out.returned_peers {
            if is_lead && returned_lead.is_none() {
                returned_lead = Some(peer);
            } else if self.helpers.len() < MAX_HELPERS {
                self.helpers.push(peer);
            }
        }
        if !admit_failed && let Some(f) = pipe_out.failed_source {
            result.failed_source = Some(f);
        }
        (returned_lead, result)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn download_streaming_lead_ref<C, A>(
        &mut self,
        lead: &mut Peer,
        explicit_helpers: &[SocketAddr],
        tip_height: u32,
        now: u64,
        sweep: &ValidatedSweep,
        stall_timeout: Duration,
        stop: &Arc<AtomicBool>,
        callbacks: &mut C,
        admit_batch: A,
    ) -> DownloadOutcome
    where
        C: PoolCallbacks,
        A: FnMut(Vec<BlockItem>) -> Result<(), String> + Send,
    {
        let network = lead.network;
        let ibd = lead.ibd;
        // Temporarily swap `lead` out with a closed placeholder so tests passing `&mut Peer`
        // exercise the owned-peer production pipeline.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let laddr = listener.local_addr().unwrap();
        let dummy_stream = std::net::TcpStream::connect(laddr).unwrap();
        drop(listener);
        let dummy_nonce = crate::nonces::issue().unwrap();
        let mut dummy_sched =
            subcoin_p2p::sync::SyncScheduler::new(subcoin_p2p::sync::SchedulerConfig::new(network))
                .unwrap();
        let _ = dummy_sched.add_peer(lead.id);
        let dummy = Peer {
            network,
            id: lead.id,
            _nonce: dummy_nonce,
            stream: dummy_stream,
            addr: lead.addr,
            start_height: lead.start_height,
            scheduler: dummy_sched,
            session_id: lead.session_id,
            framer: subcoin_p2p::inbound::InboundFramer::new(network),
            discard_checksum: subcoin_crypto::StreamChecksum::default(),
            active_body: None,
            locator: lead.locator.clone(),
            initial: lead.initial,
            admitted: std::collections::VecDeque::new(),
            crypto: subcoin_crypto::ScriptVerifier::new(),
            started: lead.started,
            headers_timeout: lead.headers_timeout,
            ibd,
            learn_addrs: false,
            learned_addrs: Vec::new(),
            addr_msgs_seen: 0,
            addr_entries_total: 0,
            cancel: None,
        };
        let owned_lead = std::mem::replace(lead, dummy);
        let (ret, outcome) = self.download_streaming_batched(
            Some(owned_lead),
            explicit_helpers,
            tip_height,
            now,
            sweep,
            network,
            ibd,
            stall_timeout,
            stop,
            callbacks,
            admit_batch,
        );
        if let Some(p) = ret {
            *lead = p;
        }
        outcome
    }
}

impl Peer {
    /// Pass the admitted suffix returned by headers().
    #[cfg(test)]
    pub(crate) fn download(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        mut consume: impl FnMut(BlockHash, u32, Vec<u8>) -> Result<(), String> + Send,
    ) -> Result<(), String> {
        let outcome = self.download_attributed(
            addrs,
            tip_height,
            now,
            targets,
            |_, hash, height, payload| consume(hash, height, payload),
        );
        match outcome.failed_source {
            Some((_, err)) => Err(err.to_string()),
            None => Ok(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn download_attributed(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        admit: impl FnMut(SocketAddr, BlockHash, u32, Vec<u8>) -> Result<(), String> + Send,
    ) -> DownloadOutcome {
        DownloadPool::new().download_pipelined(
            self,
            addrs,
            tip_height,
            now,
            targets,
            Duration::from_secs(PIPELINE_STALL_SECS),
            admit,
        )
    }

    fn require_page(&mut self, targets: &[Target]) -> Result<(), PeerError> {
        let check = &targets[..targets.len().min(MAX_HEADERS_RESULTS)];
        let deadline = self
            .request_deadline(self.headers_timeout)
            .map_err(PeerError::Transport)?;
        let frame = self.next_ready_frame_err(deadline, false)?;
        let mut matched = false;
        if let Some(action) = self.scheduler.on_headers_payload(
            self.id,
            self.session_id,
            self.elapsed_secs(),
            &frame.payload,
            |raw| {
                matched = raw.len() >= check.len() && raw.iter().zip(check).all(|(h, t)| *h == t.0);
                HeaderAdmission::Deferred
            },
        ) {
            self.execute_action_err(action, deadline)?;
        }
        if !matched {
            return Err(PeerError::Refused(
                "peer does not advertise this page".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn fetch_batch(&mut self, headers: &[ValidatedHeader]) -> Result<Batch, PeerError> {
        self.fetch_batch_timeout(headers, Duration::from_secs(BLOCK_TIMEOUT_SECS))
    }

    fn fetch_batch_timeout(
        &mut self,
        headers: &[ValidatedHeader],
        timeout: Duration,
    ) -> Result<Batch, PeerError> {
        let mut ordered = Vec::with_capacity(headers.len());
        let mut payloads = BTreeMap::new();
        let result = self.receive_batch(headers, timeout, &mut ordered, &mut payloads);
        if let Err(error) = result {
            drop(payloads);
            self.fail("body batch failed");
            let mut cleanup = self
                .scheduler
                .replace_candidate_window(&[])
                .map(|_| ())
                .map_err(|e| PeerError::Transport(format!("cancel wave: {e:?}")));
            for body in ordered {
                cleanup = cleanup.and(self.release_ordered_body(body));
            }
            return cleanup.and(Err(error));
        }
        Ok(ordered
            .into_iter()
            .map(|body| {
                let bytes = payloads
                    .remove(&body.hash)
                    .expect("checked ordered payload");
                (body, bytes)
            })
            .collect())
    }

    fn receive_batch(
        &mut self,
        headers: &[ValidatedHeader],
        timeout: Duration,
        ordered: &mut Vec<OrderedBody>,
        payloads: &mut BTreeMap<BlockHash, Vec<u8>>,
    ) -> Result<(), PeerError> {
        let max_deadline = self
            .request_deadline(timeout.saturating_mul(4))
            .map_err(PeerError::Transport)?;
        let mut deadline = self
            .request_deadline(timeout)
            .map_err(PeerError::Transport)?
            .min(max_deadline);
        self.drive_tick_err(deadline)?;
        self.scheduler
            .enqueue_validated_headers(headers)
            .map_err(|e| PeerError::Transport(format!("enqueue wave: {e:?}")))?;
        let actions = self
            .scheduler
            .schedule_blocks(self.elapsed_secs())
            .map_err(|e| PeerError::Transport(format!("schedule wave: {e:?}")))?;
        if self.scheduler.in_flight_target_count() != headers.len() {
            return Err(PeerError::Refused(
                "peer not eligible for witness block download".into(),
            ));
        }
        for action in actions {
            self.execute_action_err(action, deadline)?;
        }
        while payloads.len() < headers.len() {
            let frame = self.next_ready_frame_err(deadline, true)?;
            let now = self.elapsed_secs();
            if frame.command == CMD_NOTFOUND {
                let items = packets::decode_inv(&frame.payload)
                    .map_err(|e| PeerError::Misbehavior(format!("invalid notfound: {e:?}")))?;
                let matched_in_flight = items.iter().any(|v| {
                    matches!(v.inv_type, MSG_WITNESS_BLOCK | MSG_BLOCK)
                        && self
                            .scheduler
                            .lookup_block_reservation(
                                self.id,
                                self.session_id,
                                now,
                                v.hash,
                                MIN_BLOCK_LEN,
                            )
                            .is_some()
                });
                if matched_in_flight {
                    return Err(PeerError::Transport("block not found".into()));
                }
                continue;
            }
            let info = frame
                .block
                .ok_or_else(|| PeerError::Transport("missing block metadata".into()))?;
            let len = frame.payload.len() as u32;
            let BlockReceipt::Accepted { ordered_ready, .. } =
                self.scheduler
                    .on_block_received(self.id, self.session_id, now, info.hash, len)
            else {
                return Err(PeerError::Transport(
                    "block reservation expired or rejected".into(),
                ));
            };
            ordered.extend(ordered_ready);
            payloads.insert(info.hash, frame.payload);
            deadline = self
                .request_deadline(timeout)
                .map_err(PeerError::Transport)?
                .min(max_deadline);
        }
        if ordered.len() != headers.len()
            || ordered.iter().zip(headers).any(|(body, header)| {
                body.hash != header.hash
                    || body.height != header.height
                    || body.tokens.len() != 1
                    || payloads.get(&body.hash).map(Vec::len) != Some(body.actual_len as usize)
            })
        {
            return Err(PeerError::Misbehavior("ordered body mismatch".into()));
        }
        Ok(())
    }

    pub(super) fn release_ordered_body(&mut self, body: OrderedBody) -> Result<(), PeerError> {
        if body.tokens.len() != 1 {
            for token in body.tokens {
                let _ = self.scheduler.release_body(token, body.actual_len);
            }
            return Err(PeerError::Transport("unexpected token count".into()));
        }
        for token in body.tokens {
            if self.scheduler.release_body(token, body.actual_len)
                != ReleaseOutcome::Freed(body.actual_len)
            {
                return Err(PeerError::Transport("block release failed".into()));
            }
        }
        Ok(())
    }
}

fn validate_addrs(addrs: &[SocketAddr], network: Network) -> Result<(), String> {
    if addrs.is_empty() || addrs.len() > usize::from(MAX_SESSIONS) {
        return Err(format!("expected 1..={MAX_SESSIONS} peer addresses"));
    }
    let mut seen = BTreeSet::new();
    for &addr in addrs {
        if addr.port() == 0 || (network == Network::Regtest && !addr.ip().is_loopback()) {
            return Err("peer with nonzero port required".into());
        }
        if !seen.insert(addr) {
            return Err("duplicate peer address".into());
        }
    }
    Ok(())
}

fn validate_targets(targets: &[Target]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for &(_, hash, _) in targets {
        if !seen.insert(hash) {
            return Err("duplicate target hash".into());
        }
    }
    if targets
        .windows(2)
        .any(|pair| pair[0].2.checked_add(1) != Some(pair[1].2))
    {
        return Err("non-contiguous target heights".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn make_targets(n: usize) -> Vec<Target> {
        (0..n)
            .map(|i| {
                let mut hdr = [0u8; 80];
                hdr[0..4].copy_from_slice(&(i as u32).to_le_bytes());
                let mut hash = [0u8; 32];
                hash[0..4].copy_from_slice(&(i as u32).to_le_bytes());
                hash[31] = 0x5a;
                (hdr, hash, (i + 1) as u32)
            })
            .collect()
    }

    fn test_cfg() -> StreamConfig {
        StreamConfig {
            max_in_flight: MAX_IN_FLIGHT_BLOCKS,
            per_peer_max: MAX_IN_FLIGHT_PER_PEER,
            refill_low_water: REFILL_LOW_WATER,
            max_ooo_buffered: MAX_OOO_BUFFERED_BLOCKS,
            cap_bytes: MAX_BODY_RESERVED_BYTES as usize,
            stall_timeout: Duration::from_secs(2),
            hedge_timeout: Duration::from_millis(120),
            slow_check_interval: Duration::from_secs(30),
            fast_evict_warmup: FAST_EVICT_WARMUP,
            slow_warmup: Duration::from_secs(15),
            slow_min_active_ms: SLOW_MIN_ACTIVE_MS,
            full_explore_interval: FULL_EXPLORE_INTERVAL,
            last_explore_evict: Instant::now(),
            ibd: true,
            target_peers: 8,
            live_framers: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn spawn_mock_worker<'scope, 'env, F>(
        scope: &'scope thread::Scope<'scope, 'env>,
        slot: usize,
        addr: SocketAddr,
        ev_tx: mpsc::Sender<WorkerEvent>,
        mut handler: F,
    ) -> ActiveWorker<'scope>
    where
        F: FnMut(Vec<AssignItem>, &mpsc::Sender<WorkerEvent>, &AtomicBool) -> Result<(), PeerError>
            + Send
            + 'scope,
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Vec<AssignItem>>();
        let stop_peer = Arc::new(AtomicBool::new(false));
        let clean_stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_peer);
        scope.spawn(move || {
            let mut exit_err = None;
            while let Ok(items) = cmd_rx.recv() {
                if stop_bg.load(Ordering::Acquire) {
                    drop(items);
                    break;
                }
                if let Err(e) = handler(items, &ev_tx, &stop_bg) {
                    exit_err = Some(e);
                    break;
                }
            }
            let _ = ev_tx.send(WorkerEvent::Dead {
                slot,
                addr,
                err: exit_err,
            });
        });
        let now = Instant::now();
        ActiveWorker {
            slot,
            addr,
            cmd_tx: Some(cmd_tx),
            writer_handle: None,
            stop_peer,
            clean_stop,
            shutdown: Box::new(|| {}),
            assigned: BTreeMap::new(),
            last_block_at: now,
            joined_at: now,
            rate: PeerRate::new(),
            is_lead: slot == 0,
            evicted: false,
        }
    }

    #[test]
    fn record_peer_failure_removes_prior_wave_success() {
        let mut outcome = DownloadOutcome::default();
        let helper: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let other: SocketAddr = "9.9.9.9:8333".parse().unwrap();
        push_unique(&mut outcome.helper_successes, helper);
        push_unique(&mut outcome.helper_successes, other);
        record_peer_failure(
            &mut outcome,
            helper,
            PeerError::Misbehavior("bad block".into()),
        );
        assert_eq!(outcome.helper_successes, vec![other]);
        assert_eq!(outcome.peer_failures.len(), 1);
        assert_eq!(outcome.peer_failures[0].0, helper);
        assert!(matches!(
            outcome.peer_failures[0].1,
            PeerError::Misbehavior(_)
        ));
    }

    #[test]
    fn credit_bound_never_exceeds_reservation() {
        assert_eq!(credit_bounded_max_in_flight(0), MAX_IN_FLIGHT_BLOCKS);
        assert!(credit_bounded_max_in_flight(0) * FRAME <= MAX_BODY_RESERVED_BYTES as usize);
        assert_eq!(credit_bounded_max_in_flight(MAX_BODY_RESERVED_BYTES), 0);
        assert!(credit_bounded_max_in_flight(MAX_BODY_RESERVED_BYTES - 1) <= 1);
    }

    #[test]
    fn streaming_delivers_block_zero_without_waiting_for_full_16_block_batch() {
        let targets = make_targets(16);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(32);
        let first_delivered = Arc::new(Mutex::new(None::<Instant>));
        let first_delivered_bg = Arc::clone(&first_delivered);
        let start = Instant::now();

        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let mut count = 0usize;
                while let Ok((_, _, _, ht, _, _guard)) = rx.recv() {
                    if ht == 1 {
                        *first_delivered_bg.lock().unwrap() = Some(Instant::now());
                    }
                    count += 1;
                }
                count
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            let addr: SocketAddr = "127.0.0.1:1111".parse().unwrap();
            let worker = spawn_mock_worker(scope, 0, addr, ev_tx.clone(), move |items, ev, _| {
                for (idx, _hash, attempt, mut charge) in items {
                    if idx > 0 {
                        thread::sleep(Duration::from_millis(25));
                    }
                    let payload = vec![idx as u8; 64];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 0,
                        idx,
                        attempt,
                        addr,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![worker],
                1,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.admit_error.is_none());
            assert!(out.failed_source.is_none());
            assert_eq!(consumer.join().unwrap(), 16);
        });
        let block0_latency = first_delivered
            .lock()
            .unwrap()
            .unwrap()
            .duration_since(start);
        assert!(
            block0_latency < Duration::from_millis(200),
            "block 0 waited for the 16-block batch: {block0_latency:?}"
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn sliding_window_refills_peer_before_all_16_blocks_drain() {
        let targets = make_targets(32);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(64);
        let refilled_while_in_flight = Arc::new(AtomicBool::new(false));
        let refilled_bg = Arc::clone(&refilled_while_in_flight);

        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let mut got = Vec::new();
                while let Ok((_, _, _, ht, _, _g)) = rx.recv() {
                    got.push(ht);
                }
                got
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            let addr: SocketAddr = "127.0.0.1:1112".parse().unwrap();
            let (cmd_tx, cmd_rx) = mpsc::channel::<Vec<AssignItem>>();
            let stop_peer = Arc::new(AtomicBool::new(false));
            let clean_stop = Arc::new(AtomicBool::new(false));
            let ev_bg = ev_tx.clone();
            scope.spawn(move || {
                let mut queue: VecDeque<AssignItem> = VecDeque::new();
                while let Ok(first_batch) = cmd_rx.recv() {
                    queue.extend(first_batch);
                    while let Some((idx, _hash, attempt, mut charge)) = queue.pop_front() {
                        let payload = vec![idx as u8; 64];
                        charge.shrink_to(payload.len());
                        let _ = ev_bg.send(WorkerEvent::Block {
                            slot: 0,
                            idx,
                            attempt,
                            addr,
                            payload,
                            charge,
                        });
                        // Give coordinator a chance to refill while items remain in `queue`.
                        thread::sleep(Duration::from_millis(2));
                        while let Ok(more) = cmd_rx.try_recv() {
                            if !queue.is_empty() {
                                refilled_bg.store(true, Ordering::Release);
                            }
                            queue.extend(more);
                        }
                    }
                }
                let _ = ev_bg.send(WorkerEvent::Dead {
                    slot: 0,
                    addr,
                    err: None,
                });
            });
            let now = Instant::now();
            let worker = ActiveWorker {
                slot: 0,
                addr,
                cmd_tx: Some(cmd_tx),
                writer_handle: None,
                stop_peer,
                clean_stop,
                shutdown: Box::new(|| {}),
                assigned: BTreeMap::new(),
                last_block_at: now,
                joined_at: now,
                rate: PeerRate::new(),
                is_lead: true,
                evicted: false,
            };
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![worker],
                1,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.failed_source.is_none());
            assert_eq!(consumer.join().unwrap().len(), 32);
        });
        assert!(
            refilled_while_in_flight.load(Ordering::Acquire),
            "expected continuous sliding refill while prior blocks were still in flight"
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn head_of_line_hedge_unblocks_stalled_peer_and_reclaims_credits() {
        let targets = make_targets(2);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(16);
        let start = Instant::now();
        let mut cfg = test_cfg();
        cfg.per_peer_max = 1;
        cfg.max_in_flight = 2;
        cfg.hedge_timeout = Duration::from_millis(80);
        cfg.stall_timeout = Duration::from_millis(600);

        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let mut got = Vec::new();
                while let Ok((_, _, _, ht, _, _g)) = rx.recv() {
                    got.push(ht);
                }
                got
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            let slow: SocketAddr = "127.0.0.1:2111".parse().unwrap();
            let fast: SocketAddr = "127.0.0.1:2222".parse().unwrap();
            let w0 = spawn_mock_worker(scope, 0, slow, ev_tx.clone(), move |items, ev, stop_p| {
                for (idx, _, attempt, mut charge) in items {
                    let until = Instant::now() + Duration::from_millis(350);
                    while Instant::now() < until {
                        if stop_p.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    let payload = vec![idx as u8; 32];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 0,
                        idx,
                        attempt,
                        addr: slow,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let w1 = spawn_mock_worker(scope, 1, fast, ev_tx.clone(), move |items, ev, _| {
                for (idx, _, attempt, mut charge) in items {
                    let payload = vec![idx as u8; 32];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 1,
                        idx,
                        attempt,
                        addr: fast,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0, w1],
                2,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                cfg,
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.admit_error.is_none());
            assert_eq!(consumer.join().unwrap(), vec![1, 2]);
        });
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "hedged head-of-line took too long: {:?}",
            start.elapsed()
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn stalled_consumer_with_512_queued_blocks_does_not_block_coordinator_stop() {
        let targets = make_targets(600);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(512);
        let stop_trigger = Arc::clone(&stop);

        let start = Instant::now();
        thread::scope(|scope| {
            // Consumer intentionally never drains rx until stop fires, filling all 512 slots.
            let consumer = scope.spawn(move || {
                thread::sleep(Duration::from_millis(120));
                stop_trigger.store(true, Ordering::Release);
                thread::sleep(Duration::from_millis(20));
                drop(rx);
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            let addr: SocketAddr = "127.0.0.1:3111".parse().unwrap();
            let w0 = spawn_mock_worker(scope, 0, addr, ev_tx.clone(), move |items, ev, stop_p| {
                for (idx, _, attempt, mut charge) in items {
                    if stop_p.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let payload = vec![0u8; 64];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 0,
                        idx,
                        attempt,
                        addr,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0],
                1,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.admit_error.is_some());
            consumer.join().unwrap();
        });
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "coordinator blocked on full consumer channel: {:?}",
            start.elapsed()
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn pool_reuses_helper_across_two_pages_without_reconnect() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use subcoin_crypto::ScriptVerifier;
        use subcoin_p2p::message;
        use subcoin_p2p::session::{NODE_NETWORK, NODE_WITNESS, OutboundVersion, PROTO_VERSION};
        use subcoin_p2p::wire;
        const BLOCK: &[u8] = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
        let recv = |s: &mut TcpStream, crypto: &ScriptVerifier| -> ([u8; 12], Vec<u8>) {
            let mut hdr = [0u8; 24];
            s.read_exact(&mut hdr).unwrap();
            let parsed = wire::parse_header(Network::Regtest, &hdr).unwrap();
            let mut buf = hdr.to_vec();
            buf.resize(24 + parsed.payload_len as usize, 0);
            s.read_exact(&mut buf[24..]).unwrap();
            let cmd = wire::decode(Network::Regtest, &buf, crypto)
                .unwrap()
                .unwrap()
                .command;
            (cmd, buf.split_off(24))
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let (c, p) = recv(&mut s, &crypto);
            assert_eq!(c, *b"version\0\0\0\0\0");
            let cli = message::decode_version(&p).unwrap();
            let lo = subcoin_p2p::message::NetAddr::ipv4(
                NODE_NETWORK | NODE_WITNESS,
                [127, 0, 0, 1],
                18444,
            );
            let ver = message::encode_version(
                OutboundVersion {
                    version: PROTO_VERSION,
                    services: NODE_NETWORK | NODE_WITNESS,
                    timestamp: 1_700_000_000,
                    nonce: cli.peer.nonce.unwrap_or(0) ^ (1 << 63),
                    start_height: 10,
                    relay: false,
                },
                lo,
                lo,
                b"/Satoshi:31.0.0/",
            )
            .unwrap();
            let send = |s: &mut TcpStream, cmd: [u8; 12], payload: &[u8]| {
                s.write_all(&wire::encode_frame(Network::Regtest, cmd, payload, &crypto).unwrap())
                    .unwrap();
            };
            send(&mut s, *b"version\0\0\0\0\0", &ver);
            send(&mut s, *b"wtxidrelay\0\0", &[]);
            send(&mut s, *b"sendaddrv2\0\0", &[]);
            loop {
                let (cmd, _) = recv(&mut s, &crypto);
                if cmd == *b"verack\0\0\0\0\0\0" {
                    break;
                }
            }
            send(&mut s, *b"verack\0\0\0\0\0\0", &[]);
            loop {
                let (cmd, _) = recv(&mut s, &crypto);
                if cmd == *b"getheaders\0\0" {
                    break;
                }
            }
            let mut hdrs = vec![1u8];
            hdrs.extend_from_slice(&BLOCK[..80]);
            hdrs.push(0);
            send(&mut s, *b"headers\0\0\0\0\0", &hdrs);
            let _ = s.read(&mut [0u8; 1]);
        });
        let hash = packets::block_hash(&ScriptVerifier::new(), BLOCK).unwrap();
        let mut raw = [0u8; 80];
        raw.copy_from_slice(&BLOCK[..80]);
        let targets = vec![(raw, hash, 1u32)];
        let loc = HeaderLocator::new(vec![[0; 32]]).unwrap();
        let mut pool = DownloadPool::new();
        assert!(
            pool.attach(
                &[addr],
                0,
                1_700_000_000,
                loc.clone(),
                Network::Regtest,
                true,
                &targets,
                None,
            )
            .is_empty()
        );
        assert_eq!(pool.helper_addrs(), vec![addr]);
        assert!(
            pool.attach(
                &[addr],
                0,
                1_700_000_000,
                loc,
                Network::Regtest,
                true,
                &targets,
                None,
            )
            .is_empty()
        );
        assert_eq!(
            pool.helper_addrs(),
            vec![addr],
            "reconnect would need a second accept"
        );
        drop(pool);
        srv.join().unwrap();
    }

    #[test]
    fn pipeline_global_in_flight_never_exceeds_cap() {
        let targets = make_targets(6);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(16);
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut cfg = test_cfg();
        cfg.max_in_flight = 2;
        cfg.per_peer_max = 2;

        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let mut n = 0;
                while rx.recv().is_ok() {
                    n += 1;
                }
                n
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            let mut workers = Vec::new();
            for slot in 0..3 {
                let addr: SocketAddr = format!("127.0.0.1:{}", 4100 + slot).parse().unwrap();
                let inf = Arc::clone(&in_flight);
                let pk = Arc::clone(&peak);
                workers.push(spawn_mock_worker(
                    scope,
                    slot,
                    addr,
                    ev_tx.clone(),
                    move |items, ev, _| {
                        let cur = inf.fetch_add(items.len(), Ordering::SeqCst) + items.len();
                        pk.fetch_max(cur, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(20));
                        for (idx, _, attempt, mut charge) in items {
                            let payload = vec![idx as u8; 32];
                            charge.shrink_to(payload.len());
                            inf.fetch_sub(1, Ordering::SeqCst);
                            let _ = ev.send(WorkerEvent::Block {
                                slot,
                                idx,
                                attempt,
                                addr,
                                payload,
                                charge,
                            });
                        }
                        Ok(())
                    },
                ));
            }
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                workers,
                3,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                cfg,
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.failed_source.is_none());
            assert_eq!(consumer.join().unwrap(), 6);
        });
        assert!(
            peak.load(Ordering::SeqCst) <= 2,
            "peak {}",
            peak.load(Ordering::SeqCst)
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn pipeline_consumer_error_under_credit_pressure_terminates_and_releases_credits() {
        let targets = make_targets(4);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(4);

        let big_charge = (MAX_BODY_RESERVED_BYTES as usize).saturating_sub(FRAME / 2);
        let pre_guard = ByteCharge::try_new(
            &global_reserved,
            big_charge,
            MAX_BODY_RESERVED_BYTES as usize,
        )
        .unwrap();

        let stopped_bg = Arc::clone(&consumer_stopped);
        let start = Instant::now();
        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let _exit = ConsumerExitGuard(stopped_bg);
                let _hold = pre_guard;
                thread::sleep(Duration::from_millis(30));
                drop(rx);
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            let addr: SocketAddr = "127.0.0.1:5111".parse().unwrap();
            let w0 = spawn_mock_worker(scope, 0, addr, ev_tx.clone(), move |items, ev, _| {
                for (idx, _, attempt, mut charge) in items {
                    let payload = vec![0u8; 64];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 0,
                        idx,
                        attempt,
                        addr,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0],
                1,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            consumer.join().unwrap();
            assert!(out.admit_error.is_some());
        });
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "producer hung after consumer exit: {:?}",
            start.elapsed()
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn stall_eviction_requeues_and_triggers_mid_stream_replacement_probe() {
        struct OnceCandidate {
            cand: Option<SocketAddr>,
            failures: Vec<SocketAddr>,
            counts: Vec<u32>,
        }
        impl PoolCallbacks for OnceCandidate {
            fn select_candidates(
                &mut self,
                _exclude: &[SocketAddr],
                _need: usize,
            ) -> Vec<SocketAddr> {
                self.cand.take().into_iter().collect()
            }
            fn on_peer_failure(&mut self, addr: SocketAddr, _err: &PeerError) {
                self.failures.push(addr);
            }
            fn on_peer_success(&mut self, _addr: SocketAddr) {}
            fn on_connected_count(&mut self, count: u32) {
                self.counts.push(count);
            }
        }

        let targets = make_targets(2);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(8);
        let mut cfg = test_cfg();
        cfg.stall_timeout = Duration::from_millis(150);
        cfg.hedge_timeout = Duration::from_secs(5);
        cfg.target_peers = 2;

        let stalled_addr: SocketAddr = "127.0.0.1:6111".parse().unwrap();
        let repl_addr: SocketAddr = "127.0.0.1:6222".parse().unwrap();
        let probe_launched = Arc::new(AtomicBool::new(false));
        let probe_launched_bg = Arc::clone(&probe_launched);
        let mut cb = OnceCandidate {
            cand: Some(repl_addr),
            failures: Vec::new(),
            counts: Vec::new(),
        };

        thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            // Worker 0 stalls indefinitely until evicted via stop_peer.
            let w0 = spawn_mock_worker(
                scope,
                0,
                stalled_addr,
                ev_tx.clone(),
                move |_items, _, stop_p| {
                    while !stop_p.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                },
            );
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0],
                1,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                cfg,
                &mut cb,
                |scope, addr, _frontier, _want_addrs, ev_tx, _cancel| {
                    probe_launched_bg.store(true, Ordering::Release);
                    scope.spawn(move || {
                        let _ = ev_tx.send(WorkerEvent::ProbeErr {
                            addr,
                            err: PeerError::Transport("mock probe done".into()),
                        });
                    });
                },
            );
            consumer.join().unwrap();
            assert!(out.failed_source.is_some());
        });
        assert!(
            probe_launched.load(Ordering::Acquire),
            "expected mid-stream probe launch"
        );
        assert!(
            cb.failures.contains(&stalled_addr),
            "expected stalled peer evicted"
        );
        assert!(
            cb.failures.contains(&repl_addr),
            "expected probe failure recorded"
        );
        assert!(
            cb.counts.contains(&0),
            "expected live connected count to drop to 0"
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn non_zero_initial_slot_preserves_event_identity_when_slot_zero_failed() {
        let targets = make_targets(2);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(8);
        let addr: SocketAddr = "127.0.0.1:7111".parse().unwrap();

        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let mut got = Vec::new();
                while let Ok((_, _, _, ht, _, _)) = rx.recv() {
                    got.push(ht);
                }
                got
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            // Simulate slot 0 failing to spawn: only slot 1 enters the coordinator.
            let w1 = spawn_mock_worker(scope, 1, addr, ev_tx.clone(), move |items, ev, _| {
                for (idx, _, attempt, mut charge) in items {
                    let payload = vec![idx as u8; 32];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 1,
                        idx,
                        attempt,
                        addr,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w1],
                2,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.failed_source.is_none());
            assert!(out.admit_error.is_none());
            assert_eq!(consumer.join().unwrap(), vec![1, 2]);
        });
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn unproven_peer_probes_at_offset_and_does_not_steal_head_from_fast_peer() {
        let targets = make_targets(64);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(128);
        let fast_addr: SocketAddr = "127.0.0.1:8101".parse().unwrap();
        let probe_addr: SocketAddr = "127.0.0.1:8102".parse().unwrap();
        let probe_first_batch: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let probe_first_bg = Arc::clone(&probe_first_batch);

        thread::scope(|scope| {
            let consumer = scope.spawn(move || {
                let mut got = Vec::new();
                while let Ok((_, _, _, ht, _, _)) = rx.recv() {
                    got.push(ht);
                }
                got
            });
            let (ev_tx, ev_rx) = mpsc::channel();
            // Worker 0 is already proven fast (`smoothed_bps = 3 MB/s`, 8 blocks delivered).
            let mut w0 =
                spawn_mock_worker(scope, 0, fast_addr, ev_tx.clone(), move |items, ev, _| {
                    for (idx, _, attempt, mut charge) in items {
                        let payload = vec![idx as u8; 64];
                        charge.shrink_to(payload.len());
                        let _ = ev.send(WorkerEvent::Block {
                            slot: 0,
                            idx,
                            attempt,
                            addr: fast_addr,
                            payload,
                            charge,
                        });
                    }
                    Ok(())
                });
            w0.rate.blocks_delivered = 8;
            w0.rate.smoothed_bps = 3 * 1024 * 1024;

            // Worker 1 is unproven (`blocks_delivered = 0`).
            let w1 = spawn_mock_worker(scope, 1, probe_addr, ev_tx.clone(), move |items, ev, _| {
                {
                    let mut rec = probe_first_bg.lock().unwrap();
                    if rec.is_empty() {
                        rec.extend(items.iter().map(|x| x.0));
                    }
                }
                for (idx, _, attempt, mut charge) in items {
                    let payload = vec![idx as u8; 64];
                    charge.shrink_to(payload.len());
                    let _ = ev.send(WorkerEvent::Block {
                        slot: 1,
                        idx,
                        attempt,
                        addr: probe_addr,
                        payload,
                        charge,
                    });
                }
                Ok(())
            });
            let mut cb = NoopCallbacks;
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0, w1],
                2,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            assert!(out.failed_source.is_none());
            assert_eq!(consumer.join().unwrap().len(), 64);
        });
        let first = probe_first_batch.lock().unwrap();
        assert!(
            !first.is_empty(),
            "expected unproven peer to receive probe batch"
        );
        assert!(
            first.len() <= PROBE_WINDOW,
            "unproven peer exceeded PROBE_WINDOW: {:?}",
            *first
        );
        assert!(
            !first.contains(&0),
            "unproven peer stole head block 0 from proven fast peer: {:?}",
            *first
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn top_anchored_slow_eviction_clears_slow_majority_and_protects_top_two_and_starved() {
        struct SlowTracker {
            slow_evicted: Vec<(SocketAddr, u64)>,
            learned: usize,
        }
        impl PoolCallbacks for SlowTracker {
            fn select_candidates(&mut self, _: &[SocketAddr], _: usize) -> Vec<SocketAddr> {
                Vec::new()
            }
            fn on_peer_failure(&mut self, _: SocketAddr, _: &PeerError) {}
            fn on_peer_success(&mut self, _: SocketAddr) {}
            fn on_connected_count(&mut self, _: u32) {}
            fn on_peer_slow(&mut self, addr: SocketAddr, bps: u64) {
                self.slow_evicted.push((addr, bps));
            }
            fn on_learned_addrs(&mut self, _: IpAddr, addrs: &[subcoin_p2p::addr::AddrEntry]) {
                self.learned += addrs.len();
            }
        }

        // 1 fast peer (3 MB/s) + 1 medium peer (500 KB/s) + 3 slow peers (40 KB/s) -> median is 40 KB/s!
        // Top-anchored eviction must evict up to 2 slow peers while protecting the top 2 incumbents,
        // and PeerRate::roll_window must return None when active_ms < min_active_ms (starved).
        let now = Instant::now();
        let mut starved = PeerRate::new();
        starved.on_assign_nonempty(now);
        starved.on_block(4096);
        assert_eq!(starved.roll_window(now, 5_000), None);

        let targets = make_targets(12);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(32);
        let mut cfg = test_cfg();
        cfg.slow_check_interval = Duration::from_millis(80);
        cfg.slow_warmup = Duration::from_millis(1);
        cfg.slow_min_active_ms = 50;
        cfg.stall_timeout = Duration::from_secs(5);
        cfg.hedge_timeout = Duration::from_secs(5);

        let fast_addr: SocketAddr = "127.0.0.1:9100".parse().unwrap();
        let med_addr: SocketAddr = "127.0.0.1:9101".parse().unwrap();
        let slow_addrs: [SocketAddr; 3] = [
            "127.0.0.1:9102".parse().unwrap(),
            "127.0.0.1:9103".parse().unwrap(),
            "127.0.0.1:9104".parse().unwrap(),
        ];
        let mut cb = SlowTracker {
            slow_evicted: Vec::new(),
            learned: 0,
        };
        let stop_bg = Arc::clone(&stop);

        thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            // Emit one LearnedAddrs event to verify mid-stream forwarding.
            let _ = ev_tx.send(WorkerEvent::LearnedAddrs {
                from: fast_addr.ip(),
                addrs: vec![subcoin_p2p::addr::AddrEntry {
                    time: 1_700_000_000,
                    services: subcoin_p2p::session::NODE_NETWORK
                        | subcoin_p2p::session::NODE_WITNESS,
                    addr: "8.8.8.8:8333".parse().unwrap(),
                }],
            });
            let mut workers = Vec::new();
            for (slot, addr, pre_bytes) in [
                (0usize, fast_addr, 300_000usize),
                (1, med_addr, 60_000),
                (2, slow_addrs[0], 2_000),
                (3, slow_addrs[1], 2_500),
                (4, slow_addrs[2], 3_000),
            ] {
                let mut w =
                    spawn_mock_worker(scope, slot, addr, ev_tx.clone(), move |_items, _, sp| {
                        while !sp.load(Ordering::Acquire) {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    });
                w.rate.window_bytes = pre_bytes;
                w.rate.window_active_ms = 100;
                workers.push(w);
            }
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(250));
                stop_bg.store(true, Ordering::Release);
            });
            let _ = run_streaming_coordinator(
                scope,
                &targets,
                workers,
                5,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                cfg,
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            consumer.join().unwrap();
        });
        assert_eq!(cb.learned, 1, "expected mid-stream LearnedAddrs forwarded");
        assert!(
            !cb.slow_evicted.is_empty(),
            "expected slow-majority peers evicted despite slow median"
        );
        assert!(
            !cb.slow_evicted
                .iter()
                .any(|(a, _)| *a == fast_addr || *a == med_addr),
            "top 2 measured incumbents must be protected: {:?}",
            cb.slow_evicted
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn peer_rate_excludes_unassigned_backpressure_and_normalizes_bursts() {
        let t0 = Instant::now();
        // Peer A: 2 s active, 18 s unassigned backpressure pause, 4 s active (= 6 s active, 24 s wall).
        let mut paused = PeerRate::new();
        paused.on_assign_nonempty(t0);
        paused.on_block(1_000_000);
        paused.on_assign_empty(t0 + Duration::from_secs(2));
        // 18 s unassigned pause: must still return None with only 2 s active (< 5 s gate).
        assert_eq!(
            paused.roll_window(t0 + Duration::from_secs(20), 5_000),
            None
        );
        paused.on_assign_nonempty(t0 + Duration::from_secs(20));
        paused.on_block(2_000_000);
        let paused_bps = paused
            .roll_window(t0 + Duration::from_secs(24), 5_000)
            .expect("6 s active meets 5 s gate");

        // Peer B: continuous 6 s active with identical 3,000,000 bytes delivered in 30 rapid burst chunks.
        let mut bursty = PeerRate::new();
        bursty.on_assign_nonempty(t0);
        for _ in 0..30 {
            bursty.on_block(100_000);
        }
        let bursty_bps = bursty
            .roll_window(t0 + Duration::from_secs(6), 5_000)
            .expect("6 s continuous active");

        // Both must measure ~500,000 B/s (3 MB / 6 s active), NOT 125,000 B/s (3 MB / 24 s wall).
        assert_eq!(paused_bps, 500_000);
        assert_eq!(bursty_bps, 500_000);
    }

    #[test]
    fn probe_tier_enforces_max_distance_even_when_pending_at_most_32() {
        let avoid = HashMap::new();
        // Sparse tail (<= 32 pending entries, all > PROBE_MAX_DISTANCE beyond next_admit = 0):
        // must pick nothing and leave pending intact.
        let mut sparse: BTreeSet<usize> = [295, 296, 297, 298, 299].into_iter().collect();
        let picked = select_probe_indices(&mut sparse, 0, false, 1, 2, &avoid, PROBE_WINDOW);
        assert!(
            picked.is_empty(),
            "probe must not pick sparse tail beyond PROBE_MAX_DISTANCE: {picked:?}"
        );
        assert_eq!(sparse.len(), 5);

        // Head override still fires when next_admit is pending, without pulling the far tail.
        let mut with_head: BTreeSet<usize> = [0, 295, 296, 297].into_iter().collect();
        let picked = select_probe_indices(&mut with_head, 0, true, 1, 2, &avoid, PROBE_WINDOW);
        assert_eq!(picked, vec![0]);
        assert_eq!(with_head, [295, 296, 297].into_iter().collect());

        // Dense pending (> 128 entries, head already assigned): skips PROBE_HEAD_OFFSET
        // and stays within PROBE_MAX_DISTANCE.
        let mut dense: BTreeSet<usize> = (1..300).collect();
        let picked = select_probe_indices(&mut dense, 0, false, 1, 2, &avoid, PROBE_WINDOW);
        assert_eq!(picked, vec![65, 66, 67, 68]);
        assert!(picked.iter().all(|&i| i <= PROBE_MAX_DISTANCE));
    }

    #[test]
    fn ramping_tier_gets_full_window_without_stealing_head_from_fast_peer() {
        // Worker 0 (10 MB/s, Tier 0) takes 15 head blocks (0..15, reserving slot #16 for hedge).
        // Worker 1 (500 KB/s >= PROBE_GRADUATE_BPS, < 2.5 MB/s, Tier 1) must receive
        // a full 16-block window at offset >= PROBE_HEAD_OFFSET without stealing head.
        // Worker 2 (40 KB/s < PROBE_GRADUATE_BPS, Tier 2) must stay capped at PROBE_WINDOW (4).
        let targets = make_targets(256);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(128);
        let fast_addr: SocketAddr = "127.0.0.1:9200".parse().unwrap();
        let ramp_addr: SocketAddr = "127.0.0.1:9201".parse().unwrap();
        let slow_addr: SocketAddr = "127.0.0.1:9202".parse().unwrap();
        let ramp_first: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let slow_first: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let ramp_bg = Arc::clone(&ramp_first);
        let slow_bg = Arc::clone(&slow_first);
        let stop_bg = Arc::clone(&stop);

        thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            // Hold all initial assignments so windows stay saturated during inspection.
            let mut w0 =
                spawn_mock_worker(scope, 0, fast_addr, ev_tx.clone(), move |_items, _, sp| {
                    while !sp.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                });
            w0.rate.blocks_delivered = 8;
            w0.rate.smoothed_bps = 10 * 1024 * 1024;

            let mut w1 =
                spawn_mock_worker(scope, 1, ramp_addr, ev_tx.clone(), move |items, _, sp| {
                    let mut rec = ramp_bg.lock().unwrap();
                    if rec.is_empty() {
                        rec.extend(items.iter().map(|x| x.0));
                    }
                    drop(rec);
                    while !sp.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                });
            w1.rate.blocks_delivered = PROBE_BLOCKS_REQUIRED;
            w1.rate.smoothed_bps = 500 * 1024;

            let mut w2 =
                spawn_mock_worker(scope, 2, slow_addr, ev_tx.clone(), move |items, _, sp| {
                    let mut rec = slow_bg.lock().unwrap();
                    if rec.is_empty() {
                        rec.extend(items.iter().map(|x| x.0));
                    }
                    drop(rec);
                    while !sp.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                });
            w2.rate.blocks_delivered = PROBE_BLOCKS_REQUIRED;
            w2.rate.smoothed_bps = 40 * 1024;

            scope.spawn(move || {
                thread::sleep(Duration::from_millis(120));
                stop_bg.store(true, Ordering::Release);
            });
            let mut cb = NoopCallbacks;
            let _ = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0, w1, w2],
                3,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            consumer.join().unwrap();
        });

        let ramp = ramp_first.lock().unwrap();
        assert_eq!(
            ramp.len(),
            MAX_IN_FLIGHT_PER_PEER,
            "ramping 500 KB/s peer must graduate to full 16-block window: {ramp:?}"
        );
        // Fast worker 0 claims 0..15 (reserving slot #16 for hedge), leaving pending starting at 15;
        // offset scheduling must skip PROBE_HEAD_OFFSET (64) further so ramping starts at >= 79.
        assert!(
            ramp.iter()
                .all(|&i| i >= (MAX_IN_FLIGHT_PER_PEER - 1) + PROBE_HEAD_OFFSET),
            "ramping peer must skip PROBE_HEAD_OFFSET past head peer's 0..15: {ramp:?}"
        );
        let slow = slow_first.lock().unwrap();
        assert_eq!(
            slow.len(),
            PROBE_WINDOW,
            "slow 40 KB/s peer must stay capped at PROBE_WINDOW: {slow:?}"
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
    }

    #[test]
    fn two_regime_slow_eviction_keeps_productive_underfull_and_explores_across_short_sweeps() {
        struct EvictTracker(Vec<(SocketAddr, u64)>);
        impl PoolCallbacks for EvictTracker {
            fn select_candidates(&mut self, _: &[SocketAddr], _: usize) -> Vec<SocketAddr> {
                Vec::new()
            }
            fn on_peer_failure(&mut self, _: SocketAddr, _: &PeerError) {}
            fn on_peer_success(&mut self, _: SocketAddr) {}
            fn on_connected_count(&mut self, _: u32) {}
            fn on_peer_slow(&mut self, addr: SocketAddr, bps: u64) {
                self.0.push((addr, bps));
            }
        }

        let run_case = |target_peers: usize,
                        speeds_kib: &[u64],
                        age: Duration,
                        warmup: Duration,
                        explore_interval: Duration,
                        last_explore_evict: Instant|
         -> (Vec<SocketAddr>, Instant) {
            let targets = make_targets(32);
            let global_reserved = Arc::new(AtomicUsize::new(0));
            let consumer_stopped = Arc::new(AtomicBool::new(false));
            let stop = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(32);
            let mut cfg = test_cfg();
            cfg.target_peers = target_peers;
            cfg.slow_check_interval = Duration::from_millis(60);
            cfg.slow_warmup = warmup;
            cfg.slow_min_active_ms = 50;
            cfg.full_explore_interval = explore_interval;
            cfg.last_explore_evict = last_explore_evict;
            cfg.stall_timeout = Duration::from_secs(5);
            cfg.hedge_timeout = Duration::from_secs(5);
            let mut cb = EvictTracker(Vec::new());
            let stop_bg = Arc::clone(&stop);

            let out_explore = thread::scope(|scope| {
                let consumer = scope.spawn(move || while rx.recv().is_ok() {});
                let (ev_tx, ev_rx) = mpsc::channel();
                let mut workers = Vec::new();
                for (slot, &kib) in speeds_kib.iter().enumerate() {
                    let addr: SocketAddr = format!("127.0.0.1:{}", 9300 + slot).parse().unwrap();
                    let mut w = spawn_mock_worker(
                        scope,
                        slot,
                        addr,
                        ev_tx.clone(),
                        move |_items, _, sp| {
                            while !sp.load(Ordering::Acquire) {
                                thread::sleep(Duration::from_millis(10));
                            }
                            Ok(())
                        },
                    );
                    w.joined_at = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
                    w.rate.smoothed_bps = kib * 1024;
                    w.rate.window_bytes = ((kib * 1024 * 16) / 100) as usize;
                    w.rate.window_active_ms = 100;
                    workers.push(w);
                }
                scope.spawn(move || {
                    thread::sleep(Duration::from_millis(100));
                    stop_bg.store(true, Ordering::Release);
                });
                let out = run_streaming_coordinator(
                    scope,
                    &targets,
                    workers,
                    speeds_kib.len(),
                    ev_tx,
                    ev_rx,
                    Arc::clone(&global_reserved),
                    tx,
                    &consumer_stopped,
                    &stop,
                    cfg,
                    &mut cb,
                    |_, _, _, _, _, _| {},
                );
                consumer.join().unwrap();
                out.last_explore_evict
            });
            assert_eq!(global_reserved.load(Ordering::Acquire), 0);
            (cb.0.into_iter().map(|(a, _)| a).collect(), out_explore)
        };

        // Case A: Under-full pool (3 active < target_peers 8) keeps productive 500 KiB/s peer.
        let (evicted_underfull, _) = run_case(
            8,
            &[10_240, 3_072, 500],
            Duration::from_secs(30),
            Duration::from_secs(20),
            Duration::from_secs(60),
            Instant::now(),
        );
        assert!(
            evicted_underfull.is_empty(),
            "under-full pool must not evict productive 500 KiB/s peer: {evicted_underfull:?}"
        );

        // Case B: Full moderate-speed pool across two short sweeps (100 ms + 180 ms vs 220 ms interval).
        // Sweep 1 does not explore yet; preserving `last_explore_evict` into sweep 2 triggers
        // rotation of only the slowest peer once cumulative elapsed time crosses 220 ms.
        let t0 = Instant::now();
        let (ev1, carried) = run_case(
            4,
            &[700, 600, 500, 400],
            Duration::from_secs(30),
            Duration::from_secs(20),
            Duration::from_millis(220),
            t0,
        );
        assert!(
            ev1.is_empty(),
            "sweep 1 must not explore before interval: {ev1:?}"
        );
        assert_eq!(carried, t0);
        thread::sleep(Duration::from_millis(140));
        let (ev2, updated) = run_case(
            4,
            &[700, 600, 500, 400],
            Duration::from_secs(30),
            Duration::from_secs(20),
            Duration::from_millis(220),
            carried,
        );
        assert_eq!(
            ev2,
            vec!["127.0.0.1:9303".parse::<SocketAddr>().unwrap()],
            "sweep 2 must rotate only the slowest peer across short sweeps: {ev2:?}"
        );
        assert!(updated > carried);
    }

    #[test]
    fn post_connect_cancel_returns_local_error_and_spawn_real_peer_preserves_started_age() {
        use std::net::TcpListener;

        let regtest_frame = |cmd: [u8; 12], payload: &[u8]| -> Vec<u8> {
            let chk = subcoin_crypto::sha256d(payload);
            let mut out = Vec::with_capacity(24 + payload.len());
            out.extend_from_slice(&Network::Regtest.magic());
            out.extend_from_slice(&cmd);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&chk[..4]);
            out.extend_from_slice(payload);
            out
        };

        // 1. Post-connect cancellation during handshake read returns PeerError::Local
        // (never penalizing the remote peer as a transport failure).
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let accepted = Arc::new(AtomicBool::new(false));
        let accepted_bg = Arc::clone(&accepted);
        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Wait until the client sends `version`, guaranteeing it passed
                // post-connect checks and entered `read_frame_until` before cancel.
                let mut buf = [0u8; 256];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                accepted_bg.store(true, Ordering::Release);
                thread::sleep(Duration::from_millis(500));
            }
        });
        let canceller = thread::spawn(move || {
            while !accepted.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            cancel_bg.store(true, Ordering::Release);
        });
        let loc = HeaderLocator::new(vec![[0u8; 32]]).unwrap();
        let err = Peer::connect_slot(
            addr,
            0,
            1_700_000_000,
            loc,
            Network::Regtest,
            crate::peer::ConnectOpts {
                slot: 1,
                ibd: true,
                learn_addrs: false,
                connect_timeout: Some(Duration::from_secs(2)),
                cancel: Some(cancel),
            },
        )
        .err()
        .expect("cancelled handshake must fail");
        let _ = canceller.join();
        let _ = srv.join();
        assert!(
            matches!(err, PeerError::Local(_)),
            "post-connect cancellation must return PeerError::Local, got: {err:?}"
        );

        // 2. Production `spawn_real_peer` preserves `peer.started` on `ActiveWorker::joined_at`
        // and keeps `FramerPermit` alive until the reader thread drops `Peer`.
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let srv2_done = Arc::new(AtomicBool::new(false));
        let srv2_done_bg = Arc::clone(&srv2_done);
        let srv2 = thread::spawn(move || {
            let (mut s, _) = listener2.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = std::io::Read::read(&mut s, &mut buf);
            let lo = subcoin_p2p::message::NetAddr::ipv4(0, [127, 0, 0, 1], 8333);
            let ver = subcoin_p2p::message::encode_version(
                subcoin_p2p::session::OutboundVersion {
                    version: 70016,
                    services: subcoin_p2p::session::NODE_NETWORK
                        | subcoin_p2p::session::NODE_WITNESS,
                    timestamp: 1_700_000_000,
                    nonce: 0xfeed_beef_u64,
                    start_height: 100,
                    relay: false,
                },
                lo,
                lo,
                b"/test/",
            )
            .unwrap();
            let _ = std::io::Write::write_all(&mut s, &regtest_frame(*b"version\0\0\0\0\0", &ver));
            let _ = std::io::Write::write_all(&mut s, &regtest_frame(*b"verack\0\0\0\0\0\0", &[]));
            while !srv2_done_bg.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
        });
        let loc2 = HeaderLocator::new(vec![[0u8; 32]]).unwrap();
        let mut peer = Peer::connect_slot(
            addr2,
            0,
            1_700_000_000,
            loc2,
            Network::Regtest,
            crate::peer::ConnectOpts {
                slot: 1,
                ibd: true,
                learn_addrs: false,
                connect_timeout: Some(Duration::from_secs(2)),
                cancel: None,
            },
        )
        .expect("handshake succeeds");
        let aged = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
        peer.started = aged;
        thread::scope(|scope| {
            let (ev_tx, ev_rx) = mpsc::channel();
            let reserved = Arc::new(AtomicUsize::new(0));
            let framers = Arc::new(AtomicUsize::new(0));
            let permit = FramerPermit::try_acquire(&framers, MAX_CONCURRENT_FRAMERS).unwrap();
            assert_eq!(framers.load(Ordering::Acquire), 1);
            let mut w = spawn_real_peer(scope, 0, peer, permit, false, ev_tx, reserved)
                .map_err(|b| b.1)
                .expect("spawn_real_peer succeeds");
            assert_eq!(w.joined_at, aged);
            // Drop writer/ActiveWorker handles while socket is still open: FramerPermit
            // must remain held (= 1) until the reader thread closes and drops `Peer`.
            let stop_peer = Arc::clone(&w.stop_peer);
            let shutdown = w.shutdown;
            drop(w.cmd_tx.take());
            if let Some(wh) = w.writer_handle.take() {
                let _ = wh.join();
            }
            thread::sleep(Duration::from_millis(30));
            assert_eq!(
                framers.load(Ordering::Acquire),
                1,
                "FramerPermit must stay held while reader still owns Peer"
            );
            stop_peer.store(true, Ordering::Release);
            shutdown();
            let ev = ev_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(matches!(ev, WorkerEvent::Dead { .. }));
            assert_eq!(
                framers.load(Ordering::Acquire),
                0,
                "FramerPermit must release only after reader drops Peer"
            );
        });
        srv2_done.store(true, Ordering::Release);
        let _ = srv2.join();
    }

    #[test]
    fn fast_evict_clears_sub_128kib_completed_peers_while_sparing_zero_block_and_ramping() {
        struct EvictTracker(Vec<SocketAddr>);
        impl PoolCallbacks for EvictTracker {
            fn select_candidates(&mut self, _: &[SocketAddr], _: usize) -> Vec<SocketAddr> {
                Vec::new()
            }
            fn on_peer_failure(&mut self, _: SocketAddr, _: &PeerError) {}
            fn on_peer_success(&mut self, _: SocketAddr) {}
            fn on_connected_count(&mut self, _: u32) {}
            fn on_peer_slow(&mut self, addr: SocketAddr, _: u64) {
                self.0.push(addr);
            }
        }

        let targets = make_targets(32);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(32);
        let mut cfg = test_cfg();
        cfg.target_peers = 8;
        cfg.slow_check_interval = Duration::from_millis(60);
        cfg.fast_evict_warmup = Duration::from_secs(8);
        cfg.slow_warmup = Duration::from_secs(20);
        cfg.slow_min_active_ms = 50;
        cfg.stall_timeout = Duration::from_secs(5);
        cfg.hedge_timeout = Duration::from_secs(5);
        let mut cb = EvictTracker(Vec::new());
        let stop_bg = Arc::clone(&stop);

        // Slots 0..1: top-2 fast incumbents (3 MB/s, 1 MB/s, age 30 s).
        // Slot 2: 0-block peer mid-transfer (age 10 s < 20 s) -> MUST be spared.
        // Slot 3: ramping 200 KiB/s peer (age 10 s, 1 block) -> MUST be spared until 20 s.
        // Slots 4..6: 40 KiB/s residential peers (age 10 s, 1 block) -> ALL 3 fast-evicted in 1 tick.
        let specs: [(u64, u64, usize); 7] = [
            (3_072, 30, 8),
            (1_024, 30, 8),
            (0, 10, 0),
            (200, 10, 1),
            (40, 10, 1),
            (35, 10, 1),
            (30, 10, 1),
        ];

        thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            let mut workers = Vec::new();
            for (slot, &(kib, age_s, blks)) in specs.iter().enumerate() {
                let addr: SocketAddr = format!("127.0.0.1:{}", 9400 + slot).parse().unwrap();
                let mut w =
                    spawn_mock_worker(scope, slot, addr, ev_tx.clone(), move |_items, _, sp| {
                        while !sp.load(Ordering::Acquire) {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    });
                w.joined_at = Instant::now()
                    .checked_sub(Duration::from_secs(age_s))
                    .unwrap();
                w.rate.blocks_delivered = blks;
                w.rate.smoothed_bps = kib * 1024;
                w.rate.window_bytes = ((kib * 1024 * 16) / 100) as usize;
                w.rate.window_active_ms = 100;
                workers.push(w);
            }
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(100));
                stop_bg.store(true, Ordering::Release);
            });
            let _ = run_streaming_coordinator(
                scope,
                &targets,
                workers,
                specs.len(),
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                cfg,
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            consumer.join().unwrap();
        });
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);
        let evicted: BTreeSet<SocketAddr> = cb.0.into_iter().collect();
        let expected: BTreeSet<SocketAddr> = [
            "127.0.0.1:9404".parse().unwrap(),
            "127.0.0.1:9405".parse().unwrap(),
            "127.0.0.1:9406".parse().unwrap(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            evicted, expected,
            "fast-evict must clear only >=1-block <128 KiB/s peers while sparing 0-block, ramping, and top-2"
        );
    }

    #[test]
    fn framer_permit_bounds_concurrency_and_local_defer_prevents_spin() {
        // 1. FramerPermit strictly enforces MAX_CONCURRENT_FRAMERS and releases on drop.
        let live = Arc::new(AtomicUsize::new(0));
        let mut held: Vec<FramerPermit> = (0..MAX_CONCURRENT_FRAMERS)
            .map(|_| FramerPermit::try_acquire(&live, MAX_CONCURRENT_FRAMERS).unwrap())
            .collect();
        assert_eq!(live.load(Ordering::Acquire), MAX_CONCURRENT_FRAMERS);
        assert!(FramerPermit::try_acquire(&live, MAX_CONCURRENT_FRAMERS).is_none());
        held.pop();
        assert_eq!(live.load(Ordering::Acquire), MAX_CONCURRENT_FRAMERS - 1);
        let re = FramerPermit::try_acquire(&live, MAX_CONCURRENT_FRAMERS).unwrap();
        drop(re);
        held.clear();
        assert_eq!(live.load(Ordering::Acquire), 0);

        // 2. PeerError::Local defers immediate redial without recording a transport failure.
        struct ProbeTracker {
            cand: SocketAddr,
            dials: usize,
            transport_failures: usize,
        }
        impl PoolCallbacks for ProbeTracker {
            fn select_candidates(&mut self, exclude: &[SocketAddr], _: usize) -> Vec<SocketAddr> {
                if exclude.contains(&self.cand) {
                    Vec::new()
                } else {
                    self.dials += 1;
                    vec![self.cand]
                }
            }
            fn on_peer_failure(&mut self, _: SocketAddr, err: &PeerError) {
                if !matches!(err, PeerError::Local(_)) {
                    self.transport_failures += 1;
                }
            }
            fn on_peer_success(&mut self, _: SocketAddr) {}
            fn on_connected_count(&mut self, _: u32) {}
        }

        let targets = make_targets(16);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(16);
        let cand: SocketAddr = "127.0.0.1:9501".parse().unwrap();
        let mut cb = ProbeTracker {
            cand,
            dials: 0,
            transport_failures: 0,
        };
        let stop_bg = Arc::clone(&stop);
        let out = thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            let w0 = spawn_mock_worker(
                scope,
                0,
                "127.0.0.1:9500".parse().unwrap(),
                ev_tx.clone(),
                |_items, _, sp| {
                    while !sp.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                },
            );
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(250));
                stop_bg.store(true, Ordering::Release);
            });
            let out = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0],
                1,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                test_cfg(),
                &mut cb,
                |scope, addr, _, _, ev_tx, _| {
                    scope.spawn(move || {
                        let _ = ev_tx.send(WorkerEvent::ProbeErr {
                            addr,
                            err: PeerError::Local("framer budget full".into()),
                        });
                    });
                },
            );
            consumer.join().unwrap();
            out
        });
        assert_eq!(cb.dials, 1, "local_defer must suppress spin-loop redials");
        assert_eq!(cb.transport_failures, 0);
        assert!(out.failures.is_empty());
    }

    #[test]
    fn reserved_hedge_slot_allows_full_fast_peer_to_hedge_head_of_line() {
        // Equal-speed Tier-0 peers (both 5 MB/s): Worker 0 holds block 0 (next_admit) and
        // stalls, while Worker 1 saturates normal work at 15/16 (leaving slot #16 free).
        // After hedge_timeout, Worker 1 must hedge block 0 onto slot #16 without exceeding
        // MAX_IN_FLIGHT_PER_PEER (16).
        let targets = make_targets(64);
        let global_reserved = Arc::new(AtomicUsize::new(0));
        let consumer_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<QueuedBlock>(64);
        let slow_addr: SocketAddr = "127.0.0.1:9600".parse().unwrap();
        let fast_addr: SocketAddr = "127.0.0.1:9601".parse().unwrap();
        let fast_hedged_zero = Arc::new(AtomicBool::new(false));
        let fast_hedged_bg = Arc::clone(&fast_hedged_zero);
        let fast_hedged_watch = Arc::clone(&fast_hedged_zero);
        let fast_max_assigned = Arc::new(AtomicUsize::new(0));
        let fast_max_bg = Arc::clone(&fast_max_assigned);
        let stop_bg = Arc::clone(&stop);

        let mut cfg = test_cfg();
        cfg.hedge_timeout = Duration::from_millis(80);
        cfg.stall_timeout = Duration::from_secs(5);
        cfg.target_peers = 2;

        thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            // Worker 0 holds block 0 and stalls; equal-speed Worker 1 must still hedge it.
            let mut w0 =
                spawn_mock_worker(scope, 0, slow_addr, ev_tx.clone(), move |_items, _, sp| {
                    while !sp.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                });
            w0.rate.blocks_delivered = PROBE_BLOCKS_REQUIRED;
            w0.rate.smoothed_bps = 5_000_000;

            let mut w1 =
                spawn_mock_worker(scope, 1, fast_addr, ev_tx.clone(), move |items, _, sp| {
                    let prev = fast_max_bg.fetch_add(items.len(), Ordering::AcqRel);
                    let cur = prev + items.len();
                    assert!(
                        cur <= MAX_IN_FLIGHT_PER_PEER,
                        "fast peer must never exceed MAX_IN_FLIGHT_PER_PEER: {cur}"
                    );
                    if items.iter().any(|x| x.0 == 0) {
                        fast_hedged_bg.store(true, Ordering::Release);
                        sp.store(true, Ordering::Release);
                    }
                    Ok(())
                });
            w1.rate.blocks_delivered = PROBE_BLOCKS_REQUIRED;
            w1.rate.smoothed_bps = 5_000_000;

            scope.spawn(move || {
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline && !fast_hedged_watch.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(10));
                }
                stop_bg.store(true, Ordering::Release);
            });
            let mut cb = NoopCallbacks;
            let _ = run_streaming_coordinator(
                scope,
                &targets,
                vec![w0, w1],
                2,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved),
                tx,
                &consumer_stopped,
                &stop,
                cfg,
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            consumer.join().unwrap();
        });
        assert!(
            fast_hedged_zero.load(Ordering::Acquire),
            "saturated Tier-0 peer must hedge block 0 using reserved slot #16"
        );
        assert_eq!(
            fast_max_assigned.load(Ordering::Acquire),
            MAX_IN_FLIGHT_PER_PEER
        );
        assert_eq!(global_reserved.load(Ordering::Acquire), 0);

        // Saturated global cap (`max_in_flight = 2`, 2 peers each holding 1 block):
        // speculative hedge must NOT fire and exceed `cfg.max_in_flight`.
        let global_reserved2 = Arc::new(AtomicUsize::new(0));
        let consumer_stopped2 = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::new(AtomicBool::new(false));
        let (tx2, rx2) = mpsc::sync_channel::<QueuedBlock>(16);
        let total_assigned = Arc::new(AtomicUsize::new(0));
        let total_bg0 = Arc::clone(&total_assigned);
        let total_bg1 = Arc::clone(&total_assigned);
        let stop2_bg = Arc::clone(&stop2);
        let mut cfg2 = test_cfg();
        cfg2.max_in_flight = 2;
        cfg2.per_peer_max = 4;
        cfg2.hedge_timeout = Duration::from_millis(40);
        cfg2.stall_timeout = Duration::from_secs(5);
        cfg2.target_peers = 2;
        thread::scope(|scope| {
            let consumer = scope.spawn(move || while rx2.recv().is_ok() {});
            let (ev_tx, ev_rx) = mpsc::channel();
            let w0 = spawn_mock_worker(scope, 0, slow_addr, ev_tx.clone(), move |items, _, sp| {
                total_bg0.fetch_add(items.len(), Ordering::AcqRel);
                while !sp.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            });
            let w1 = spawn_mock_worker(scope, 1, fast_addr, ev_tx.clone(), move |items, _, sp| {
                total_bg1.fetch_add(items.len(), Ordering::AcqRel);
                while !sp.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            });
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(220));
                stop2_bg.store(true, Ordering::Release);
            });
            let mut cb = NoopCallbacks;
            let _ = run_streaming_coordinator(
                scope,
                &targets[..16],
                vec![w0, w1],
                2,
                ev_tx,
                ev_rx,
                Arc::clone(&global_reserved2),
                tx2,
                &consumer_stopped2,
                &stop2,
                cfg2,
                &mut cb,
                |_, _, _, _, _, _| {},
            );
            consumer.join().unwrap();
        });
        assert_eq!(
            total_assigned.load(Ordering::Acquire),
            2,
            "hedge must not exceed global max_in_flight"
        );
        assert_eq!(global_reserved2.load(Ordering::Acquire), 0);
    }
}
