//! Bounded parallel downloads of one locally admitted header page.
//!
//! `DownloadPool` keeps helper sessions alive across pages. Its pipelined
//! downloader shares one global in-flight window instead of a wave barrier:
//! per-peer workers prefetch while the consumer admits consecutive blocks.

use super::{
    BLOCK_TIMEOUT_SECS, BlockHash, BlockReceipt, CMD_NOTFOUND, Duration, HeaderAdmission,
    HeaderLocator, MSG_BLOCK, MSG_WITNESS_BLOCK, Network, OrderedBody, Peer, PeerError, Phase,
    ReleaseOutcome, SocketAddr, Target, ValidatedHeader, packets,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use subcoin_p2p::session::{MAX_PROTOCOL_MESSAGE_LENGTH, MAX_SESSIONS};
use subcoin_p2p::sync::{InvVector, MAX_BODY_RESERVED_BYTES, MAX_INV_SZ, MIN_BLOCK_LEN};

const FRAME: usize = MAX_PROTOCOL_MESSAGE_LENGTH as usize;
const SERVE_OVERHEAD: usize =
    subcoin_p2p::inbound::HEADER_LEN + MAX_INV_SZ * size_of::<InvVector>();
const _: () = assert!(
    (MAX_BODY_RESERVED_BYTES as usize - SERVE_OVERHEAD) / FRAME - MAX_SESSIONS as usize
        <= subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize
);

/// Persistent helper sessions retained by `DownloadPool`.
pub const MAX_HELPERS: usize = 6;
/// Global in-flight block window, bounded by reservation credits below.
pub const MAX_IN_FLIGHT_BLOCKS: usize = 12;
/// Per-peer in-flight cap (tighter than the 16-block protocol cap).
pub const MAX_IN_FLIGHT_PER_PEER: usize = 4;
/// Default per-block stall timeout for `download_pipelined`.
pub const PIPELINE_STALL_SECS: u64 = 15;

type Batch = Vec<(OrderedBody, Vec<u8>)>;

/// In-flight blocks that fit in the remaining body reservation, capped at
/// `MAX_IN_FLIGHT_BLOCKS`. A 4 MiB frame each: 12 * 4 MiB < 66 MiB cap.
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

pub(crate) type FetchFn<'a> =
    Box<dyn FnMut(&[usize]) -> Result<Vec<(usize, Vec<u8>)>, PeerError> + Send + 'a>;

pub(crate) struct Source<'a> {
    addr: SocketAddr,
    fetch: FetchFn<'a>,
}

pub(crate) struct PipelineOutcome {
    failures: Vec<(SocketAddr, PeerError)>,
    failed_source: Option<(SocketAddr, PeerError)>,
    admit_error: Option<String>,
}

/// Continuous, credit-bounded pipelined downloader over `sources` (indices `0..count`).
/// Workers fetch assigned mini-batches (`1..=per_peer_max` blocks per `getdata` RTT) while
/// the consumer admits consecutive completions from the ordered `BTreeMap` buffer concurrently.
/// Stalled or failed blocks are reassigned to healthy peers without blocking fast peers.
fn run_continuous_pipeline<'a, A>(
    mut sources: Vec<Source<'a>>,
    count: usize,
    max_in_flight: usize,
    per_peer_max: usize,
    stall: Duration,
    mut admit: A,
) -> (Vec<Source<'a>>, PipelineOutcome)
where
    A: FnMut(SocketAddr, usize, Vec<u8>) -> Result<(), String>,
{
    let mut outcome = PipelineOutcome {
        failures: Vec::new(),
        failed_source: None,
        admit_error: None,
    };
    if count == 0 || sources.is_empty() || max_in_flight == 0 || per_peer_max == 0 {
        return (sources, outcome);
    }
    let num_sources = sources.len();
    let first_addr = sources[0].addr;
    thread::scope(|scope| {
        let (comp_tx, comp_rx) = mpsc::channel::<(
            usize,
            usize,
            Vec<usize>,
            SocketAddr,
            Result<Vec<(usize, Vec<u8>)>, PeerError>,
        )>();
        let mut assign_txs = Vec::new();
        for (src_idx, source) in sources.iter_mut().enumerate() {
            let (tx, rx) = mpsc::channel::<(usize, Vec<usize>)>();
            assign_txs.push(tx);
            let comp_tx = comp_tx.clone();
            let fetch = &mut source.fetch;
            let addr = source.addr;
            scope.spawn(move || {
                while let Ok((attempt, idxs)) = rx.recv() {
                    let result = fetch(&idxs);
                    if comp_tx
                        .send((src_idx, attempt, idxs, addr, result))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(comp_tx);

        let mut buffer: BTreeMap<usize, (SocketAddr, Vec<u8>)> = BTreeMap::new();
        // idx -> (attempt, deadline, src_idx)
        let mut in_flight: BTreeMap<usize, (usize, Instant, usize)> = BTreeMap::new();
        let mut gens: BTreeMap<usize, usize> = BTreeMap::new();
        let mut pending: Vec<usize> = (0..count).collect();
        let mut busy_src = vec![false; num_sources];
        let mut worker_in_flight = vec![0usize; num_sources];
        let mut dead = vec![false; num_sources];
        let mut next_admit = 0usize;
        let mut rr = 0usize;

        let pick_idle = |rr: &mut usize,
                         dead: &[bool],
                         busy: &[bool],
                         exclude: Option<usize>|
         -> Option<usize> {
            for step in 0..num_sources {
                let i = (*rr + step) % num_sources;
                if Some(i) == exclude || dead[i] || busy[i] {
                    continue;
                }
                *rr = (i + 1) % num_sources;
                return Some(i);
            }
            None
        };

        let dispatch = |pending: &mut Vec<usize>,
                        in_flight: &mut BTreeMap<usize, (usize, Instant, usize)>,
                        gens: &mut BTreeMap<usize, usize>,
                        busy_src: &mut [bool],
                        worker_in_flight: &mut [usize],
                        buffered_count: usize,
                        dead: &[bool],
                        rr: &mut usize,
                        assign_txs: &[mpsc::Sender<(usize, Vec<usize>)>]| {
            loop {
                // Retain global credits for in-flight worker batches (including stalled
                // attempts still held by workers) and out-of-order buffered payloads.
                let active_credits = worker_in_flight.iter().sum::<usize>() + buffered_count;
                if active_credits >= max_in_flight || pending.is_empty() {
                    break;
                }
                let Some(src) = pick_idle(rr, dead, busy_src, None) else {
                    break;
                };
                let room = (max_in_flight - active_credits).min(per_peer_max);
                let idle_peers = dead
                    .iter()
                    .zip(busy_src.iter())
                    .filter(|&(&d, &b)| !d && !b)
                    .count()
                    .max(1);
                let chunk_len = room
                    .min(pending.len().div_ceil(idle_peers))
                    .min(pending.len())
                    .max(1);
                let batch: Vec<usize> = pending.drain(..chunk_len).collect();
                let mut batch_attempt = 0usize;
                let deadline = Instant::now() + stall;
                for &idx in &batch {
                    let g = *gens.get(&idx).unwrap_or(&0);
                    batch_attempt = batch_attempt.max(g);
                    gens.insert(idx, g);
                    in_flight.insert(idx, (g, deadline, src));
                }
                if assign_txs[src].send((batch_attempt, batch.clone())).is_ok() {
                    busy_src[src] = true;
                    worker_in_flight[src] = batch.len();
                } else {
                    for idx in batch {
                        in_flight.remove(&idx);
                        pending.insert(0, idx);
                    }
                    break;
                }
            }
        };

        dispatch(
            &mut pending,
            &mut in_flight,
            &mut gens,
            &mut busy_src,
            &mut worker_in_flight,
            buffer.len(),
            &dead,
            &mut rr,
            &assign_txs,
        );

        'outer: loop {
            if next_admit >= count {
                break;
            }
            if in_flight.is_empty() {
                if !pending.is_empty() {
                    dispatch(
                        &mut pending,
                        &mut in_flight,
                        &mut gens,
                        &mut busy_src,
                        &mut worker_in_flight,
                        buffer.len(),
                        &dead,
                        &mut rr,
                        &assign_txs,
                    );
                    if in_flight.is_empty() {
                        if worker_in_flight.iter().sum::<usize>() == 0 {
                            outcome.failed_source =
                                Some((first_addr, PeerError::Transport("no healthy peer".into())));
                            break;
                        }
                    } else {
                        continue;
                    }
                } else {
                    break;
                }
            }
            let wait = in_flight
                .values()
                .map(|(_, deadline, _)| deadline.saturating_duration_since(Instant::now()))
                .min()
                .unwrap_or(stall);
            match comp_rx.recv_timeout(wait.max(Duration::from_micros(1))) {
                Ok((src, attempt, idxs, addr, result)) => {
                    busy_src[src] = false;
                    worker_in_flight[src] = 0;
                    match result {
                        Ok(items) => {
                            let mut delivered = BTreeSet::new();
                            for (idx, payload) in items {
                                if let Some(&(cur_g, _, cur_src)) = in_flight.get(&idx)
                                    && cur_src == src
                                    && cur_g <= attempt
                                {
                                    in_flight.remove(&idx);
                                    buffer.insert(idx, (addr, payload));
                                    delivered.insert(idx);
                                }
                            }
                            for idx in idxs {
                                if !delivered.contains(&idx)
                                    && in_flight.get(&idx).is_some_and(|&(_, _, s)| s == src)
                                {
                                    in_flight.remove(&idx);
                                    let ng = gens.get(&idx).copied().unwrap_or(0) + 1;
                                    gens.insert(idx, ng);
                                    pending.push(idx);
                                }
                            }
                        }
                        Err(e) => {
                            dead[src] = true;
                            outcome.failures.push((addr, e.clone()));
                            let mut requeued = Vec::new();
                            for idx in idxs {
                                if in_flight.get(&idx).is_some_and(|&(_, _, s)| s == src) {
                                    in_flight.remove(&idx);
                                    let ng = gens.get(&idx).copied().unwrap_or(0) + 1;
                                    gens.insert(idx, ng);
                                    requeued.push(idx);
                                }
                            }
                            requeued.extend(std::mem::take(&mut pending));
                            pending = requeued;
                            pending.sort_unstable();
                            pending.dedup();
                            if dead.iter().all(|&d| d) {
                                outcome.failed_source = Some((addr, e));
                                break;
                            }
                        }
                    }
                    // Admit contiguous buffered items BEFORE dispatching so freed slots re-arm credits.
                    while let Some((src_addr, payload)) = buffer.remove(&next_admit) {
                        if let Err(e) = admit(src_addr, next_admit, payload) {
                            outcome.admit_error = Some(e);
                            break 'outer;
                        }
                        next_admit += 1;
                    }
                    pending.sort_unstable();
                    dispatch(
                        &mut pending,
                        &mut in_flight,
                        &mut gens,
                        &mut busy_src,
                        &mut worker_in_flight,
                        buffer.len(),
                        &dead,
                        &mut rr,
                        &assign_txs,
                    );
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let now = Instant::now();
                    let expired: Vec<usize> = in_flight
                        .iter()
                        .filter(|(_, (_, deadline, _))| *deadline <= now)
                        .map(|(&idx, _)| idx)
                        .collect();
                    for idx in expired {
                        if let Some((cur_g, _, _old_src)) = in_flight.remove(&idx) {
                            gens.insert(idx, cur_g + 1);
                            pending.push(idx);
                        }
                    }
                    pending.sort_unstable();
                    pending.dedup();
                    // If the head-of-line index is waiting for reassignment while the
                    // global credit window is saturated by out-of-order buffered blocks,
                    // evict highest-index buffered blocks back to pending so `next_admit`
                    // can progress without exceeding `max_in_flight`.
                    while pending.first() == Some(&next_admit)
                        && worker_in_flight.iter().sum::<usize>() + buffer.len() >= max_in_flight
                        && let Some((evicted_idx, _)) = buffer.pop_last()
                    {
                        pending.push(evicted_idx);
                    }
                    pending.sort_unstable();
                    pending.dedup();
                    dispatch(
                        &mut pending,
                        &mut in_flight,
                        &mut gens,
                        &mut busy_src,
                        &mut worker_in_flight,
                        buffer.len(),
                        &dead,
                        &mut rr,
                        &assign_txs,
                    );
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(assign_txs);
    });
    (sources, outcome)
}

/// Reusable pool of persistent helper `Peer` sessions (max `MAX_HELPERS`).
pub struct DownloadPool {
    helpers: Vec<Peer>,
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
        }
    }

    pub fn helper_addrs(&self) -> Vec<SocketAddr> {
        self.helpers.iter().map(|p| p.addr).collect()
    }

    /// Connect new helpers (parallel, capped at `MAX_HELPERS`) and re-prepare
    /// retained ones for `targets`. Returns failures; successes stay pooled.
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        ibd: bool,
        targets: &[Target],
    ) -> Vec<(SocketAddr, PeerError)> {
        let mut failures = Vec::new();
        let mut retained = Vec::new();
        for peer in self.helpers.drain(..) {
            // Retained Ready helpers skip redundant per-page header re-fetches.
            if peer.scheduler.peer_phase(peer.id) == Some(Phase::Ready) {
                retained.push(peer);
            }
        }
        self.helpers = retained;
        let mut new_addrs: Vec<SocketAddr> = addrs
            .iter()
            .copied()
            .filter(|a| !self.helpers.iter().any(|p| p.addr == *a))
            .collect();
        new_addrs.truncate(MAX_HELPERS.saturating_sub(self.helpers.len()));
        if !new_addrs.is_empty() {
            let joined = thread::scope(|scope| {
                let mut handles = Vec::new();
                for (index, &addr) in new_addrs.iter().enumerate() {
                    let locator = locator.clone();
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
                                },
                            )?;
                            peer.require_page(targets)?;
                            Ok::<_, PeerError>(peer)
                        }),
                    ));
                }
                handles
                    .into_iter()
                    .map(|(addr, h)| {
                        (
                            addr,
                            h.join().unwrap_or_else(|_| {
                                Err(PeerError::Transport("reader failed".into()))
                            }),
                        )
                    })
                    .collect::<Vec<_>>()
            });
            for (addr, result) in joined {
                match result {
                    Ok(peer) => self.helpers.push(peer),
                    Err(e) => failures.push((addr, e)),
                }
            }
        }
        failures
    }

    /// Download `targets` with the lead plus pooled helpers, pipelined.
    /// `stall_timeout` is the per-block deadline; `admit` runs in order.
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
        A: FnMut(SocketAddr, BlockHash, u32, Vec<u8>) -> Result<(), String>,
    {
        let mut result = DownloadOutcome::default();
        let network = lead.network;
        let lead_addr = lead.addr;
        let ibd = lead.ibd;
        let fail = |result: &mut DownloadOutcome, err: String| {
            result.failed_source = Some((lead_addr, PeerError::Transport(err)));
        };
        if let Err(e) = validate_addrs(addrs, network) {
            fail(&mut result, e);
            return result;
        }
        if !addrs.contains(&lead_addr) {
            fail(&mut result, "missing lead peer".into());
            return result;
        }
        if let Err(e) = lead.ensure_ready() {
            fail(&mut result, e);
            return result;
        }
        if targets.len() > lead.admitted.len() {
            fail(&mut result, "unadmitted targets".into());
            return result;
        }
        let headers: Vec<_> = targets
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        if !lead.admitted.make_contiguous().ends_with(&headers) {
            fail(&mut result, "targets must be the admitted suffix".into());
            return result;
        }
        if let Err(e) = validate_targets(targets) {
            fail(&mut result, e);
            return result;
        }
        lead.admitted.clear();
        if headers.is_empty() {
            return result;
        }
        let header_tip = targets.last().map(|t| t.2).unwrap_or(tip_height);
        lead.scheduler.set_recent_header_tip(Some(header_tip));
        let mut parent = [0; 32];
        parent.copy_from_slice(&targets[0].0[4..36]);
        let Ok(start) = HeaderLocator::new(vec![parent]) else {
            fail(&mut result, "page start".into());
            return result;
        };
        let helper_addrs: Vec<SocketAddr> =
            addrs.iter().copied().filter(|a| *a != lead_addr).collect();
        for (addr, e) in self.attach(&helper_addrs, tip_height, now, start, network, ibd, targets) {
            record_peer_failure(&mut result, addr, e);
        }
        // Build sources: lead borrows `lead`; helpers live in shared cells.
        let mut sources: Vec<Source> = Vec::new();
        let lead_headers = headers.clone();
        let lead_peer: &mut Peer = lead;
        sources.push(Source {
            addr: lead_addr,
            fetch: Box::new(move |idxs: &[usize]| {
                fetch_many_timeout(lead_peer, &lead_headers, idxs, stall_timeout)
            }),
        });
        let mut cells: Vec<Arc<Mutex<Option<Peer>>>> = Vec::new();
        for peer in std::mem::take(&mut self.helpers) {
            let cell: Arc<Mutex<Option<Peer>>> = Arc::new(Mutex::new(Some(peer)));
            let shared = cell.clone();
            let addr = cell
                .lock()
                .unwrap()
                .as_ref()
                .map(|p| p.addr)
                .unwrap_or(lead_addr);
            let h = headers.clone();
            cells.push(cell);
            sources.push(Source {
                addr,
                fetch: Box::new(move |idxs: &[usize]| {
                    let mut guard = shared.lock().unwrap();
                    match guard.as_mut() {
                        Some(p) => fetch_many_timeout(p, &h, idxs, stall_timeout),
                        None => Err(PeerError::Transport("helper closed".into())),
                    }
                }),
            });
        }
        let max_in_flight = credit_bounded_max_in_flight(0);
        let per_peer_max =
            MAX_IN_FLIGHT_PER_PEER.min(subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize);
        let admit_headers = headers.clone();
        let count = headers.len();
        let mut helper_successes: Vec<SocketAddr> = Vec::new();
        let (_, pipeline) = run_continuous_pipeline(
            sources,
            count,
            max_in_flight,
            per_peer_max,
            stall_timeout,
            |src, idx, payload| {
                if src != lead_addr {
                    push_unique(&mut helper_successes, src);
                }
                admit(
                    src,
                    admit_headers[idx].hash,
                    admit_headers[idx].height,
                    payload,
                )
            },
        );
        result.helper_successes = helper_successes;
        for (addr, e) in pipeline.failures {
            record_peer_failure(&mut result, addr, e);
        }
        // Restore surviving helpers to the pool.
        for cell in cells {
            if let Some(peer) = cell.lock().unwrap().take()
                && peer.scheduler.peer_phase(peer.id) == Some(Phase::Ready)
                && !result.peer_failures.iter().any(|(a, _)| *a == peer.addr)
            {
                self.helpers.push(peer);
            }
        }
        // Local admission errors are classified by the caller via its own `failure`
        // state, so never blame a peer by populating `failed_source`.
        if pipeline.admit_error.is_none()
            && let Some(f) = pipeline.failed_source
        {
            result.failed_source = Some(f);
        }
        result
    }
}

fn fetch_many_timeout(
    peer: &mut Peer,
    headers: &[ValidatedHeader],
    idxs: &[usize],
    timeout: Duration,
) -> Result<Vec<(usize, Vec<u8>)>, PeerError> {
    let slice: Vec<ValidatedHeader> = idxs.iter().map(|&i| headers[i]).collect();
    let batch = peer.fetch_batch_timeout(&slice, timeout)?;
    let mut out = Vec::with_capacity(batch.len());
    for (&idx, (body, payload)) in idxs.iter().zip(batch) {
        peer.release_ordered_body(body)?;
        out.push((idx, payload));
    }
    Ok(out)
}

impl Peer {
    /// Pass the admitted suffix returned by headers().
    pub(crate) fn download(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        mut consume: impl FnMut(BlockHash, u32, Vec<u8>) -> Result<(), String>,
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

    pub(crate) fn download_attributed(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        admit: impl FnMut(SocketAddr, BlockHash, u32, Vec<u8>) -> Result<(), String>,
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
                matched =
                    raw.len() >= targets.len() && raw.iter().zip(targets).all(|(h, t)| *h == t.0);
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
        let deadline = self
            .request_deadline(timeout)
            .map_err(PeerError::Transport)?;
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
    fn pipeline_reassigns_stalled_index_to_fast_peer() {
        let slow: SocketAddr = "127.0.0.1:1111".parse().unwrap();
        let fast: SocketAddr = "127.0.0.1:2222".parse().unwrap();
        let sources = vec![
            Source {
                addr: slow,
                fetch: Box::new(|idxs| {
                    thread::sleep(Duration::from_millis(350));
                    Ok(idxs.iter().map(|&i| (i, vec![i as u8])).collect())
                }),
            },
            Source {
                addr: fast,
                fetch: Box::new(|idxs| Ok(idxs.iter().map(|&i| (i, vec![i as u8])).collect())),
            },
        ];
        let mut admitted = Vec::new();
        let start = Instant::now();
        let mut delivered_elapsed = Duration::ZERO;
        let (_, outcome) = run_continuous_pipeline(
            sources,
            2,
            2,
            1,
            Duration::from_millis(80),
            |_src, idx, payload| {
                admitted.push((idx, payload));
                if admitted.len() == 2 {
                    delivered_elapsed = start.elapsed();
                }
                Ok(())
            },
        );
        assert!(
            delivered_elapsed < Duration::from_millis(300),
            "stalled peer blocked delivery: {delivered_elapsed:?}"
        );
        assert_eq!(admitted, vec![(0usize, vec![0u8]), (1, vec![1])]);
        assert!(outcome.admit_error.is_none());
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
            // Initial handshake getheaders -> single headers reply; 2nd attach reuses helper without reconnect or re-fetch.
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
                &targets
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
                &targets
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
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let make = |in_flight: &Arc<AtomicUsize>, peak: &Arc<AtomicUsize>| {
            let in_flight = in_flight.clone();
            let peak = peak.clone();
            Box::new(move |idxs: &[usize]| {
                let cur = in_flight.fetch_add(idxs.len(), Ordering::SeqCst) + idxs.len();
                peak.fetch_max(cur, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(30));
                in_flight.fetch_sub(idxs.len(), Ordering::SeqCst);
                Ok(idxs.iter().map(|&i| (i, vec![i as u8])).collect())
            })
                as Box<dyn FnMut(&[usize]) -> Result<Vec<(usize, Vec<u8>)>, PeerError> + Send>
        };
        let sources = vec![
            Source {
                addr: "127.0.0.1:1".parse().unwrap(),
                fetch: make(&in_flight, &peak),
            },
            Source {
                addr: "127.0.0.1:2".parse().unwrap(),
                fetch: make(&in_flight, &peak),
            },
            Source {
                addr: "127.0.0.1:3".parse().unwrap(),
                fetch: make(&in_flight, &peak),
            },
        ];
        let (_, outcome) =
            run_continuous_pipeline(sources, 6, 2, 2, Duration::from_secs(1), |_, _, _| Ok(()));
        assert!(
            peak.load(Ordering::SeqCst) <= 2,
            "peak {}",
            peak.load(Ordering::SeqCst)
        );
        assert!(outcome.failed_source.is_none());
    }

    #[test]
    fn pipeline_out_of_order_buffer_respects_global_credit_cap() {
        // Source 0 holds idx 0 until released; source 1 delivers immediately.
        // With max_in_flight = 3, source 1 must never fetch beyond the 2 remaining
        // slots while idx 0 is still blocking ordered admission.
        let dispatched = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let d0 = dispatched.clone();
        let d1 = dispatched.clone();
        let sources = vec![
            Source {
                addr: "127.0.0.1:1".parse().unwrap(),
                fetch: Box::new(move |idxs: &[usize]| {
                    d0.fetch_add(idxs.len(), Ordering::SeqCst);
                    if idxs.contains(&0) {
                        let _ = release_rx.recv_timeout(Duration::from_millis(80));
                    }
                    Ok(idxs.iter().map(|&i| (i, vec![i as u8])).collect())
                }),
            },
            Source {
                addr: "127.0.0.1:2".parse().unwrap(),
                fetch: Box::new(move |idxs: &[usize]| {
                    let total = d1.fetch_add(idxs.len(), Ordering::SeqCst) + idxs.len();
                    if total >= 3 {
                        let _ = release_tx.send(());
                    }
                    Ok(idxs.iter().map(|&i| (i, vec![i as u8])).collect())
                }),
            },
        ];
        let mut admitted = Vec::new();
        let (_, outcome) =
            run_continuous_pipeline(sources, 5, 3, 1, Duration::from_secs(2), |_, idx, _| {
                admitted.push(idx);
                Ok(())
            });
        assert!(outcome.failed_source.is_none());
        assert_eq!(admitted, vec![0, 1, 2, 3, 4]);
    }
}
