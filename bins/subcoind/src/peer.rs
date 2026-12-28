//! Outbound connections (loopback-only on regtest; explicit addresses on mainnet).
//! Chainstate admits each header before a body request.

pub(crate) mod window;

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use subcoin_crypto::{ScriptVerifier, StreamChecksum};
use subcoin_node::direct::{Query, Replay, Value};
use subcoin_p2p::inbound::{CompleteFrame, FeedEvent, InboundError, InboundFramer, Reservation};
use subcoin_p2p::message::{self, NetAddr};
use subcoin_p2p::packets;
use subcoin_p2p::session::{
    FatalError, HANDSHAKE_TIMEOUT_SECS, InboundMessage, MAX_PROTOCOL_MESSAGE_LENGTH, NODE_NONE,
    Network, Phase,
};
use subcoin_p2p::sync::{
    BLOCK_TIMEOUT_SECS, BlockHash, BlockReceipt, DisconnectReason, HEADERS_TIMEOUT_SECS,
    HeaderAdmission, HeaderLocator, InvReceipt, InvVector, MIN_BLOCK_LEN, MSG_BLOCK,
    MSG_WITNESS_BLOCK, OrderedBody, OutboundAction, PeerId, ReleaseOutcome, SchedulerConfig,
    SessionId, SyncScheduler, ValidatedHeader,
};
use subcoin_p2p::wire;

pub(crate) const MAX_ADDR_MSGS_PER_SESSION: usize = 16;
pub(crate) const MAX_LEARNED_PER_SESSION: usize = 1_000;

#[derive(Debug, Clone)]
pub(crate) enum PeerError {
    Transport(String),
    Refused(String),
    Misbehavior(String),
    Local(String),
}

impl std::fmt::Display for PeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(e) | Self::Refused(e) | Self::Misbehavior(e) | Self::Local(e) => {
                f.write_str(e)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ConnectOpts {
    pub(super) slot: usize,
    pub(super) ibd: bool,
    pub(super) learn_addrs: bool,
    pub(super) connect_timeout: Option<Duration>,
    pub(super) cancel: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TipEvent {
    Stop,
    PollTimeout,
    Inv,
    Headers,
}

const READ_CHUNK_LEN: usize = 65_536;
const TICK_POLL_INTERVAL: Duration = Duration::from_secs(1);
const USER_AGENT: &[u8] = b"/subcoind:0.1/";

const fn cmd(name: &[u8]) -> [u8; 12] {
    let mut out = [0u8; 12];
    let mut i = 0;
    while i < name.len() && i < 12 {
        out[i] = name[i];
        i += 1;
    }
    out
}

const CMD_VERSION: [u8; 12] = cmd(b"version");
const CMD_VERACK: [u8; 12] = cmd(b"verack");
const CMD_PING: [u8; 12] = cmd(b"ping");
const CMD_PONG: [u8; 12] = cmd(b"pong");
const CMD_GETHEADERS: [u8; 12] = cmd(b"getheaders");
const CMD_HEADERS: [u8; 12] = cmd(b"headers");
const CMD_GETDATA: [u8; 12] = cmd(b"getdata");
const CMD_BLOCK: [u8; 12] = cmd(b"block");
const CMD_NOTFOUND: [u8; 12] = cmd(b"notfound");
const CMD_INV: [u8; 12] = cmd(b"inv");
const CMD_SENDHEADERS: [u8; 12] = cmd(b"sendheaders");
const CMD_ADDR: [u8; 12] = cmd(b"addr");
const CMD_GETADDR: [u8; 12] = cmd(b"getaddr");
const CMD_SENDADDRV2: [u8; 12] = cmd(b"sendaddrv2");
const CMD_ADDRV2: [u8; 12] = cmd(b"addrv2");
const CMD_SENDCMPCT: [u8; 12] = cmd(b"sendcmpct");
const CMD_CMPCTBLOCK: [u8; 12] = cmd(b"cmpctblock");
const CMD_GETBLOCKTXN: [u8; 12] = cmd(b"getblocktxn");
const CMD_BLOCKTXN: [u8; 12] = cmd(b"blocktxn");

type Target = ([u8; 80], BlockHash, u32);

pub(crate) struct Peer {
    network: Network,
    id: PeerId,
    _nonce: crate::nonces::Nonce,
    stream: TcpStream,
    addr: SocketAddr,
    start_height: i32,
    scheduler: SyncScheduler,
    session_id: SessionId,
    framer: InboundFramer<SessionId>,
    discard_checksum: StreamChecksum,
    active_body: Option<OrderedBody>,
    locator: HeaderLocator,
    initial: bool,
    admitted: VecDeque<ValidatedHeader>,
    crypto: ScriptVerifier,
    started: Instant,
    headers_timeout: Duration,
    ibd: bool,
    learn_addrs: bool,
    learned_addrs: Vec<subcoin_p2p::addr::AddrEntry>,
    addr_msgs_seen: usize,
    addr_entries_total: usize,
    cancel: Option<Arc<AtomicBool>>,
}

impl Peer {
    pub fn connect(
        addr: SocketAddr,
        height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
    ) -> Result<Self, String> {
        Self::connect_with_options(addr, height, now, locator, network, true, false)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn connect_with_options(
        addr: SocketAddr,
        height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        ibd: bool,
        learn_addrs: bool,
    ) -> Result<Self, PeerError> {
        Self::connect_slot(
            addr,
            height,
            now,
            locator,
            network,
            ConnectOpts {
                slot: 0,
                ibd,
                learn_addrs,
                connect_timeout: None,
                cancel: None,
            },
        )
    }

    /// Race up to `max_parallel.clamp(1, 4)` candidates concurrently in a scoped
    /// thread group, returning on the first clean handshake or `stop` cancellation.
    /// All losing workers are signalled and joined before returning so no nonce
    /// leases outlive the call.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub fn connect_first_parallel(
        candidates: &[SocketAddr],
        height: u32,
        now: u64,
        locator: Vec<BlockHash>,
        network: Network,
        prefer_addrv2: bool,
        max_parallel: usize,
        stop: &AtomicBool,
    ) -> (Option<(SocketAddr, Peer)>, Vec<(SocketAddr, PeerError)>) {
        let limit = max_parallel.clamp(1, 4);
        if candidates.is_empty() || stop.load(Ordering::Acquire) {
            return (None, Vec::new());
        }
        let race_cancel = Arc::new(AtomicBool::new(false));
        let mut winner: Option<(SocketAddr, Peer)> = None;
        let mut failures = Vec::new();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel::<(SocketAddr, Result<Peer, PeerError>)>();
            let mut launched = 0usize;
            let mut in_flight = 0usize;
            let spawn_next = |launched: &mut usize,
                              in_flight: &mut usize,
                              tx: &std::sync::mpsc::Sender<(
                SocketAddr,
                Result<Peer, PeerError>,
            )>| {
                if *launched >= candidates.len() || *in_flight >= limit {
                    return;
                }
                let idx = *launched;
                let addr = candidates[idx];
                let locator = locator.clone();
                let tx = tx.clone();
                let cancel = Arc::clone(&race_cancel);
                *launched += 1;
                *in_flight += 1;
                scope.spawn(move || {
                    if cancel.load(Ordering::Acquire) {
                        let _ = tx.send((addr, Err(PeerError::Local("cancelled".into()))));
                        return;
                    }
                    let result = HeaderLocator::new(locator)
                        .map_err(|e| PeerError::Transport(format!("locator: {e:?}")))
                        .and_then(|loc| {
                            Self::connect_slot(
                                addr,
                                height,
                                now,
                                loc,
                                network,
                                ConnectOpts {
                                    slot: idx,
                                    ibd: true,
                                    learn_addrs: prefer_addrv2,
                                    connect_timeout: Some(Duration::from_secs(2)),
                                    cancel: Some(cancel),
                                },
                            )
                        });
                    let _ = tx.send((addr, result));
                });
            };
            for _ in 0..limit {
                spawn_next(&mut launched, &mut in_flight, &tx);
            }
            while in_flight > 0 {
                if stop.load(Ordering::Acquire) {
                    race_cancel.store(true, Ordering::Release);
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok((addr, result)) => {
                        in_flight -= 1;
                        match result {
                            Ok(mut peer) => {
                                peer.cancel = None;
                                race_cancel.store(true, Ordering::Release);
                                winner = Some((addr, peer));
                                break;
                            }
                            Err(e) => {
                                failures.push((addr, e));
                                spawn_next(&mut launched, &mut in_flight, &tx);
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            race_cancel.store(true, Ordering::Release);
            drop(tx);
            while let Ok((addr, res)) = rx.try_recv() {
                match res {
                    Ok(mut p) => {
                        let _ = p.fail("race cancelled");
                    }
                    Err(e) => failures.push((addr, e)),
                }
            }
        });
        (winner, failures)
    }

    pub(crate) fn set_cancel(&mut self, cancel: Option<Arc<AtomicBool>>) {
        self.cancel = cancel;
    }

    pub(crate) fn connect_tcp(
        addr: SocketAddr,
        network: Network,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<TcpStream, PeerError> {
        let t = |e: String| PeerError::Transport(e);
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(PeerError::Local("cancelled".into()));
        }
        if addr.port() == 0 {
            return Err(t("nonzero port required".into()));
        }
        if network == Network::Regtest && !addr.ip().is_loopback() {
            return Err(t("loopback peer required on regtest".into()));
        }
        let stream =
            TcpStream::connect_timeout(&addr, timeout).map_err(|e| t(format!("connect: {e}")))?;
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(PeerError::Local("cancelled".into()));
        }
        Ok(stream)
    }

    pub(crate) fn handshake_stream(
        stream: TcpStream,
        addr: SocketAddr,
        height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        opts: ConnectOpts,
    ) -> Result<Self, PeerError> {
        let ConnectOpts {
            slot,
            ibd,
            learn_addrs,
            connect_timeout,
            cancel,
        } = opts;
        let t = |e: String| PeerError::Transport(e);
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(PeerError::Local("cancelled".into()));
        }
        let start_height =
            i32::try_from(height).map_err(|_| t("start height overflow".to_string()))?;
        let wall_time = i64::try_from(now).map_err(|_| t("timestamp overflow".to_string()))?;
        let hs_timeout =
            connect_timeout.unwrap_or_else(|| Duration::from_secs(HANDSHAKE_TIMEOUT_SECS));
        let started = Instant::now();
        let deadline = started
            .checked_add(hs_timeout)
            .ok_or_else(|| t("clock overflow".to_string()))?;
        let nonce = crate::nonces::issue().map_err(PeerError::Local)?;
        let _ = stream.set_nodelay(true);
        let id = PeerId(slot as u64 + 1);
        let mut config = SchedulerConfig::new(network);
        config.online = true;
        config.ibd = ibd;
        config.sendheaders_permitted = !ibd;
        config.max_target_window = subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize;
        let mut scheduler =
            SyncScheduler::new(config).map_err(|e| t(format!("scheduler config: {e:?}")))?;
        scheduler
            .add_peer(id)
            .map_err(|e| t(format!("add peer: {e:?}")))?;
        if !ibd {
            scheduler.set_recent_header_tip(Some(height));
        }
        let connect_action = scheduler
            .connect_peer(id, 0, wall_time, nonce.value())
            .map_err(|e| t(format!("session connect: {e:?}")))?;
        let session_id = match &connect_action {
            OutboundAction::SendVersion { session_id, .. } => *session_id,
            other => return Err(t(format!("unexpected connect action: {other:?}"))),
        };

        let mut peer = Self {
            network,
            id,
            _nonce: nonce,
            stream,
            addr,
            start_height,
            scheduler,
            session_id,
            framer: InboundFramer::new(network),
            discard_checksum: StreamChecksum::default(),
            active_body: None,
            locator,
            initial: true,
            admitted: VecDeque::new(),
            crypto: ScriptVerifier::new(),
            started,
            headers_timeout: Duration::from_secs(HEADERS_TIMEOUT_SECS),
            ibd,
            learn_addrs,
            learned_addrs: Vec::new(),
            addr_msgs_seen: 0,
            addr_entries_total: 0,
            cancel,
        };
        peer.execute_action_err(connect_action, deadline)?;
        while peer.scheduler.peer_phase(id) != Some(Phase::Ready) {
            let frame = peer.read_frame_err(deadline)?;
            let elapsed = peer.elapsed_secs();
            let action = match frame.command {
                CMD_VERSION => {
                    if peer.scheduler.peer_phase(id) == Some(Phase::WaitVer)
                        && let Ok(version) = message::decode_version(&frame.payload)
                        && let Some(remote) = version.peer.nonce
                        && crate::nonces::is_local(remote).map_err(t)?
                    {
                        return Err(PeerError::Refused(peer.fail("self connection")));
                    }
                    peer.scheduler
                        .on_version_payload(id, session_id, elapsed, &frame.payload)
                }
                CMD_VERACK => peer.scheduler.on_verack_payload(
                    id,
                    session_id,
                    elapsed,
                    &frame.payload,
                    peer.locator.clone(),
                ),
                other => peer.scheduler.on_deferred_or_unknown(
                    id,
                    session_id,
                    elapsed,
                    classify_non_session(other),
                ),
            };
            if let Some(action) = action {
                peer.execute_action_err(action, deadline)?;
            }
        }
        if learn_addrs {
            peer.send_frame(CMD_GETADDR, &subcoin_p2p::addr::encode_getaddr(), deadline)
                .map_err(PeerError::Transport)?;
        }
        Ok(peer)
    }

    fn connect_slot(
        addr: SocketAddr,
        height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        opts: ConnectOpts,
    ) -> Result<Self, PeerError> {
        let hs_timeout = opts
            .connect_timeout
            .unwrap_or_else(|| Duration::from_secs(HANDSHAKE_TIMEOUT_SECS));
        let stream = Self::connect_tcp(addr, network, hs_timeout, opts.cancel.as_deref())?;
        Self::handshake_stream(stream, addr, height, now, locator, network, opts)
    }

    pub(crate) fn take_learned_addrs(&mut self) -> Vec<subcoin_p2p::addr::AddrEntry> {
        std::mem::take(&mut self.learned_addrs)
    }

    pub(crate) fn start_sweep(
        &mut self,
        locator: HeaderLocator,
        _current: BlockHash,
        validate: impl FnOnce(&[[u8; 80]]) -> Result<Vec<(BlockHash, u32)>, String>,
    ) -> Result<Vec<Target>, PeerError> {
        let deadline = self
            .request_deadline(self.headers_timeout)
            .map_err(PeerError::Transport)?;
        self.locator = locator;
        if !self.initial {
            self.drive_tick_err(deadline)?;
            let action = self
                .scheduler
                .request_headers(self.locator.clone(), [0; 32], self.elapsed_secs())
                .ok_or_else(|| {
                    PeerError::Transport(self.fail("scheduler declined headers request"))
                })?;
            self.execute_action_err(action, deadline)?;
        }
        let frame = self.next_ready_frame_err(deadline, false)?;
        let mut validated = Ok(Vec::new());
        let ibd = self.ibd;
        let action = self.scheduler.on_headers_payload(
            self.id,
            self.session_id,
            self.elapsed_secs(),
            &frame.payload,
            |raw| {
                if let Some(first) = raw.first()
                    && !self
                        .locator
                        .hashes()
                        .iter()
                        .any(|hash| hash[..] == first[4..36])
                {
                    validated = Err("headers did not extend requested ancestry".into());
                    return HeaderAdmission::Invalid;
                }
                validated = validate(raw).and_then(|targets| {
                    if raw.len() != targets.len() {
                        return Err("header admission length mismatch".into());
                    }
                    Ok(raw
                        .iter()
                        .copied()
                        .zip(targets)
                        .map(|(h, (hash, height))| (h, hash, height))
                        .collect())
                });
                if validated.is_ok() && !ibd && raw.len() < subcoin_p2p::sync::MAX_HEADERS_RESULTS {
                    HeaderAdmission::Connected {
                        locator: self.locator.clone(),
                        above_min_work: true,
                    }
                } else if validated.is_ok() {
                    HeaderAdmission::Deferred
                } else {
                    HeaderAdmission::Invalid
                }
            },
        );
        let batch = validated.map_err(|e| PeerError::Misbehavior(self.fail(e)))?;
        if let Some(action) = action {
            self.execute_action_err(action, deadline)?;
        }
        self.initial = false;
        if batch.len() == subcoin_p2p::sync::MAX_HEADERS_RESULTS {
            self.locator = continuation(&batch, &self.locator)
                .map_err(|e| PeerError::Misbehavior(self.fail(e)))?;
        }
        if let Some(&(_, _, height)) = batch.last() {
            self.scheduler.set_recent_header_tip(Some(height));
        }
        self.admitted = batch
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        Ok(batch)
    }

    pub(crate) fn next_headers_page(
        &mut self,
        current: BlockHash,
        validate: impl FnOnce(&[[u8; 80]]) -> Result<Vec<(BlockHash, u32)>, String>,
    ) -> Result<Vec<Target>, PeerError> {
        let deadline = self
            .request_deadline(self.headers_timeout)
            .map_err(PeerError::Transport)?;
        if !self.initial {
            self.drive_tick_err(deadline)?;
            let action = self
                .scheduler
                .request_headers(self.locator.clone(), [0; 32], self.elapsed_secs())
                .ok_or_else(|| {
                    PeerError::Transport(self.fail("scheduler declined headers request"))
                })?;
            self.execute_action_err(action, deadline)?;
        }
        let frame = self.next_ready_frame_err(deadline, false)?;
        let mut validated = Ok(Vec::new());
        let action = self.scheduler.on_headers_payload(
            self.id,
            self.session_id,
            self.elapsed_secs(),
            &frame.payload,
            |raw| {
                if let Some(first) = raw.first()
                    && first[4..36] != current[..]
                {
                    validated = Err("headers did not extend requested ancestry".into());
                    return HeaderAdmission::Invalid;
                }
                validated = validate(raw).and_then(|targets| {
                    if raw.len() != targets.len() {
                        return Err("header admission length mismatch".into());
                    }
                    Ok(raw
                        .iter()
                        .copied()
                        .zip(targets)
                        .map(|(h, (hash, height))| (h, hash, height))
                        .collect())
                });
                if validated.is_ok() {
                    HeaderAdmission::Deferred
                } else {
                    HeaderAdmission::Invalid
                }
            },
        );
        let batch = validated.map_err(|e| PeerError::Misbehavior(self.fail(e)))?;
        if let Some(action) = action {
            self.execute_action_err(action, deadline)?;
        }
        self.initial = false;
        if batch.len() == subcoin_p2p::sync::MAX_HEADERS_RESULTS {
            self.locator = continuation(&batch, &self.locator)
                .map_err(|e| PeerError::Misbehavior(self.fail(e)))?;
        }
        if let Some(&(_, _, height)) = batch.last() {
            self.scheduler.set_recent_header_tip(Some(height));
        }
        self.admitted = batch
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        Ok(batch)
    }

    pub(crate) fn wait_for_tip_update(
        &mut self,
        stop: &std::sync::atomic::AtomicBool,
        poll_budget: Duration,
    ) -> Result<TipEvent, PeerError> {
        use std::sync::atomic::Ordering;
        let end = Instant::now()
            .checked_add(poll_budget)
            .ok_or_else(|| PeerError::Transport("clock overflow".into()))?;
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(TipEvent::Stop);
            }
            if Instant::now() >= end {
                return Ok(TipEvent::PollTimeout);
            }
            let slice_deadline = end.min(Instant::now() + TICK_POLL_INTERVAL);
            let Some(frame) = self.read_frame_until(slice_deadline, false)? else {
                if Instant::now() >= end {
                    return Ok(TipEvent::PollTimeout);
                }
                continue;
            };
            let now = self.elapsed_secs();
            let sid = self.session_id;
            match frame.command {
                CMD_PING => {
                    if let Some(a) =
                        self.scheduler
                            .on_ping_payload(self.id, sid, now, &frame.payload)
                    {
                        self.execute_action_err(a, end)?;
                    }
                }
                CMD_PONG => {
                    if let Some(a) =
                        self.scheduler
                            .on_pong_payload(self.id, sid, now, &frame.payload)
                    {
                        self.execute_action_err(a, end)?;
                    }
                }
                CMD_VERSION => {
                    if let Some(a) =
                        self.scheduler
                            .on_version_payload(self.id, sid, now, &frame.payload)
                    {
                        self.execute_action_err(a, end)?;
                    }
                }
                CMD_VERACK => {
                    if let Some(a) = self.scheduler.on_deferred_or_unknown(
                        self.id,
                        sid,
                        now,
                        InboundMessage::Verack {
                            payload_len: frame.payload.len(),
                        },
                    ) {
                        self.execute_action_err(a, end)?;
                    }
                }
                CMD_ADDR | CMD_ADDRV2 if self.learn_addrs => {
                    self.handle_addr_frame(&frame)?;
                }
                CMD_INV => {
                    let items = packets::decode_inv(&frame.payload).map_err(|e| {
                        PeerError::Misbehavior(self.fail(format!("invalid inventory: {e:?}")))
                    })?;
                    let has_block = items
                        .iter()
                        .any(|v| matches!(v.inv_type, MSG_BLOCK | MSG_WITNESS_BLOCK));
                    if let InvReceipt::Disconnected { action } =
                        self.scheduler.on_inv(self.id, sid, now, &items)
                    {
                        self.execute_action_err(action, end)?;
                    }
                    if has_block {
                        return Ok(TipEvent::Inv);
                    }
                }
                CMD_HEADERS => {
                    let action = self.scheduler.on_headers_payload(
                        self.id,
                        sid,
                        now,
                        &frame.payload,
                        |_| HeaderAdmission::Deferred,
                    );
                    if let Some(a) = action {
                        self.execute_action_err(a, end)?;
                    }
                    return Ok(TipEvent::Headers);
                }
                other => {
                    if let Some(a) = self.scheduler.on_deferred_or_unknown(
                        self.id,
                        sid,
                        now,
                        classify_non_session(other),
                    ) {
                        self.execute_action_err(a, end)?;
                    }
                }
            }
        }
    }

    fn handle_addr_frame(&mut self, frame: &CompleteFrame<SessionId>) -> Result<(), PeerError> {
        if self.addr_msgs_seen >= MAX_ADDR_MSGS_PER_SESSION
            || self.addr_entries_total >= MAX_LEARNED_PER_SESSION
        {
            return Ok(());
        }
        self.addr_msgs_seen += 1;
        let decoded = if frame.command == CMD_ADDR {
            subcoin_p2p::addr::decode_addr(&frame.payload)
        } else {
            subcoin_p2p::addr::decode_addrv2(&frame.payload)
        };
        let entries = decoded.map_err(|e| {
            PeerError::Misbehavior(self.fail(format!("invalid addr payload: {e:?}")))
        })?;
        let room = MAX_LEARNED_PER_SESSION.saturating_sub(self.addr_entries_total);
        let take = entries.len().min(room);
        self.learned_addrs.extend(entries.into_iter().take(take));
        self.addr_entries_total += take;
        Ok(())
    }

    fn execute_action_err(
        &mut self,
        action: OutboundAction,
        deadline: Instant,
    ) -> Result<(), PeerError> {
        match action {
            OutboundAction::Disconnect { reason, .. } => Err(classify_disconnect(
                reason,
                self.fail(format!("session disconnected: {reason:?}")),
            )),
            other => self
                .execute_action(other, deadline)
                .map_err(PeerError::Transport),
        }
    }

    fn drive_tick_err(&mut self, deadline: Instant) -> Result<(), PeerError> {
        self.drive_tick(deadline).map_err(PeerError::Transport)
    }

    fn read_frame_err(&mut self, deadline: Instant) -> Result<CompleteFrame<SessionId>, PeerError> {
        self.read_frame_until(deadline, true)?
            .ok_or_else(|| PeerError::Transport(self.fail("request timed out")))
    }

    fn next_ready_frame_err(
        &mut self,
        deadline: Instant,
        accept_block: bool,
    ) -> Result<CompleteFrame<SessionId>, PeerError> {
        loop {
            let frame = self.read_frame_err(deadline)?;
            if self.learn_addrs && (frame.command == CMD_ADDR || frame.command == CMD_ADDRV2) {
                self.handle_addr_frame(&frame)?;
                continue;
            }
            if frame.command == CMD_HEADERS && !accept_block {
                return Ok(frame);
            }
            if (frame.command == CMD_BLOCK || frame.command == CMD_NOTFOUND) && accept_block {
                return Ok(frame);
            }
            // Delegate ping/pong/version/verack/inv/headers-announcements like next_ready_frame.
            let now = self.elapsed_secs();
            let sid = self.session_id;
            let action = match frame.command {
                CMD_PING => self
                    .scheduler
                    .on_ping_payload(self.id, sid, now, &frame.payload),
                CMD_PONG => self
                    .scheduler
                    .on_pong_payload(self.id, sid, now, &frame.payload),
                CMD_VERSION => self
                    .scheduler
                    .on_version_payload(self.id, sid, now, &frame.payload),
                CMD_VERACK => self.scheduler.on_deferred_or_unknown(
                    self.id,
                    sid,
                    now,
                    InboundMessage::Verack {
                        payload_len: frame.payload.len(),
                    },
                ),
                CMD_INV => {
                    let items = packets::decode_inv(&frame.payload).map_err(|e| {
                        PeerError::Misbehavior(self.fail(format!("invalid inventory: {e:?}")))
                    })?;
                    match self.scheduler.on_inv(self.id, sid, now, &items) {
                        InvReceipt::Disconnected { action } => Some(action),
                        _ => None,
                    }
                }
                CMD_HEADERS => {
                    self.scheduler
                        .on_headers_payload(self.id, sid, now, &frame.payload, |_| {
                            HeaderAdmission::Deferred
                        })
                }
                other => self.scheduler.on_deferred_or_unknown(
                    self.id,
                    sid,
                    now,
                    classify_non_session(other),
                ),
            };
            if let Some(a) = action {
                self.execute_action_err(a, deadline)?;
            }
        }
    }

    /// The validator must return one local (hash, height) per header, in wire order.
    pub fn headers(
        &mut self,
        current: BlockHash,
        validate: impl FnOnce(&[[u8; 80]]) -> Result<Vec<(BlockHash, u32)>, String>,
    ) -> Result<Vec<Target>, String> {
        let deadline = self.request_deadline(self.headers_timeout)?;
        if self.locator.hashes().first() != Some(&current) {
            return Err(self.fail("locator changed"));
        }
        if !self.initial {
            self.drive_tick(deadline)?;
            let action = self
                .scheduler
                .request_headers(self.locator.clone(), [0; 32], self.elapsed_secs())
                .ok_or_else(|| self.fail("scheduler declined headers request"))?;
            self.execute_action(action, deadline)?;
        }

        let frame = self.next_ready_frame(deadline, false)?;
        let mut validated = Ok(Vec::new());
        let action = self.scheduler.on_headers_payload(
            self.id,
            self.session_id,
            self.elapsed_secs(),
            &frame.payload,
            |raw| {
                // Only the first response may start at an older common ancestor.
                // Reconnect on a mid-download fork rather than replaying old pages.
                if let Some(first) = raw.first() {
                    let parent = &first[4..36];
                    if (!self.initial && parent != current)
                        || !self.locator.hashes().iter().any(|hash| hash == parent)
                    {
                        validated = Err("headers did not extend requested ancestry".into());
                        return HeaderAdmission::Invalid;
                    }
                }
                validated = validate(raw).and_then(|targets| {
                    if raw.len() != targets.len() {
                        return Err("header admission length mismatch".into());
                    }
                    Ok(raw
                        .iter()
                        .copied()
                        .zip(targets)
                        .map(|(header, (hash, height))| (header, hash, height))
                        .collect())
                });
                if validated.is_ok() {
                    HeaderAdmission::Deferred
                } else {
                    HeaderAdmission::Invalid
                }
            },
        );
        let batch = validated.map_err(|e| self.fail(e))?;
        if let Some(action) = action {
            self.execute_action(action, deadline)?;
        }
        self.initial = false;
        if batch.len() == subcoin_p2p::sync::MAX_HEADERS_RESULTS {
            self.locator = continuation(&batch, &self.locator).map_err(|e| self.fail(e))?;
        }
        self.admitted = batch
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        Ok(batch)
    }

    pub fn block(&mut self, hash: BlockHash, height: u32) -> Result<Vec<u8>, String> {
        let target = ValidatedHeader { height, hash };
        // Recovery may skip a known prefix, but cannot request it again.
        let Some(index) = self.admitted.iter().position(|&h| h == target) else {
            return Err("block not admitted".into());
        };
        self.ensure_ready()?;
        self.admitted.drain(..=index);
        let (body, payload) = self
            .fetch_batch(&[target])
            .map_err(|e| e.to_string())?
            .pop()
            .ok_or("missing ordered body")?;
        self.active_body = Some(body);
        Ok(payload)
    }

    /// Release credit after consuming the body or handing it to separately
    /// bounded history staging. Publication can follow the handoff.
    pub fn finish_block(&mut self) -> Result<(), String> {
        let body = self.active_body.take().ok_or("no active block to finish")?;
        self.release_ordered_body(body).map_err(|e| e.to_string())
    }

    fn ensure_ready(&self) -> Result<(), String> {
        if self.active_body.is_some() {
            return Err("previous block not finished".into());
        }
        if self.scheduler.peer_phase(self.id) != Some(Phase::Ready) {
            return Err("peer closed".into());
        }
        Ok(())
    }

    fn request_deadline(&self, timeout: Duration) -> Result<Instant, String> {
        self.ensure_ready()?;
        Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| "clock overflow".to_string())
    }

    fn execute_action(&mut self, action: OutboundAction, deadline: Instant) -> Result<(), String> {
        match action {
            OutboundAction::SendVersion { mut version, .. } => {
                version.start_height = self.start_height;
                let payload = message::encode_version(
                    version,
                    net_addr(self.addr),
                    NetAddr::ipv4(NODE_NONE, [0; 4], 0),
                    USER_AGENT,
                )
                .map_err(|e| self.fail(format!("encode version: {e:?}")))?;
                self.send_frame(CMD_VERSION, &payload, deadline)
            }
            OutboundAction::SendVerack { .. } => {
                if self.learn_addrs {
                    self.send_frame(
                        CMD_SENDADDRV2,
                        &subcoin_p2p::addr::encode_sendaddrv2(),
                        deadline,
                    )?;
                }
                self.send_frame(CMD_VERACK, &message::encode_verack(), deadline)
            }
            OutboundAction::SendSendHeaders { .. } => {
                self.send_frame(CMD_SENDHEADERS, &message::encode_sendheaders(), deadline)
            }
            OutboundAction::SendPing { nonce, .. } => {
                self.send_frame(CMD_PING, &message::encode_ping(nonce), deadline)
            }
            OutboundAction::SendPong { nonce, .. } => {
                self.send_frame(CMD_PONG, &message::encode_pong(nonce), deadline)
            }
            OutboundAction::SendGetHeaders {
                version,
                locator,
                hash_stop,
                ..
            } => {
                let payload = packets::encode_getheaders(version, &locator, &hash_stop)
                    .map_err(|e| self.fail(format!("encode getheaders: {e:?}")))?;
                self.send_frame(CMD_GETHEADERS, &payload, deadline)
            }
            OutboundAction::SendGetData { items, .. } => {
                let payload = packets::encode_getdata(&items)
                    .map_err(|e| self.fail(format!("encode getdata: {e:?}")))?;
                self.send_frame(CMD_GETDATA, &payload, deadline)
            }
            OutboundAction::Disconnect { reason, .. } => {
                Err(self.fail(format!("session disconnected: {reason:?}")))
            }
        }
    }

    fn send_frame(
        &mut self,
        command: [u8; 12],
        payload: &[u8],
        deadline: Instant,
    ) -> Result<(), String> {
        let frame = wire::encode_frame(self.network, command, payload, &self.crypto)
            .map_err(|e| self.fail(format!("encode frame: {e:?}")))?;
        self.write_all(&frame, deadline)
    }

    fn drive_tick(&mut self, deadline: Instant) -> Result<(), String> {
        let tick = self.scheduler.on_tick(self.elapsed_secs());
        for action in tick.actions {
            self.execute_action(action, deadline)?;
        }
        if let Some(event) = tick.events.first() {
            return Err(self.fail(format!("timeout: {event:?}")));
        }
        Ok(())
    }

    fn next_ready_frame(
        &mut self,
        deadline: Instant,
        accept_block: bool,
    ) -> Result<CompleteFrame<SessionId>, String> {
        loop {
            let frame = self.read_frame(deadline)?;
            if self.learn_addrs && (frame.command == CMD_ADDR || frame.command == CMD_ADDRV2) {
                self.handle_addr_frame(&frame).map_err(|e| e.to_string())?;
                continue;
            }
            let now = self.elapsed_secs();
            let sid = self.session_id;
            let action = match frame.command {
                CMD_PING => self
                    .scheduler
                    .on_ping_payload(self.id, sid, now, &frame.payload),
                CMD_PONG => self
                    .scheduler
                    .on_pong_payload(self.id, sid, now, &frame.payload),
                CMD_VERSION => self
                    .scheduler
                    .on_version_payload(self.id, sid, now, &frame.payload),
                CMD_VERACK => self.scheduler.on_deferred_or_unknown(
                    self.id,
                    sid,
                    now,
                    InboundMessage::Verack {
                        payload_len: frame.payload.len(),
                    },
                ),
                CMD_INV => {
                    let items = packets::decode_inv(&frame.payload)
                        .map_err(|e| self.fail(format!("invalid inventory: {e:?}")))?;
                    match self.scheduler.on_inv(self.id, sid, now, &items) {
                        InvReceipt::Disconnected { action } => Some(action),
                        _ => None,
                    }
                }
                CMD_HEADERS if !accept_block => return Ok(frame),
                // Announcements during a body transfer cannot change the admitted page.
                CMD_HEADERS => {
                    self.scheduler
                        .on_headers_payload(self.id, sid, now, &frame.payload, |_| {
                            HeaderAdmission::Deferred
                        })
                }
                CMD_BLOCK | CMD_NOTFOUND if accept_block => return Ok(frame),
                other => self.scheduler.on_deferred_or_unknown(
                    self.id,
                    sid,
                    now,
                    classify_non_session(other),
                ),
            };
            if let Some(action) = action {
                self.execute_action(action, deadline)?;
            }
        }
    }

    fn read_frame(&mut self, deadline: Instant) -> Result<CompleteFrame<SessionId>, String> {
        self.read_frame_until(deadline, true)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| self.fail("request timed out"))
    }

    fn read_frame_until(
        &mut self,
        deadline: Instant,
        fatal_on_timeout: bool,
    ) -> Result<Option<CompleteFrame<SessionId>>, PeerError> {
        let mut buf = [0; READ_CHUNK_LEN];
        let poll_slice = if self.cancel.is_some() {
            Duration::from_millis(250)
        } else {
            TICK_POLL_INTERVAL
        };
        loop {
            if self
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Acquire))
            {
                return Err(PeerError::Local(self.fail("cancelled")));
            }
            if !fatal_on_timeout && Instant::now() >= deadline {
                return Ok(None);
            }
            self.drive_tick_err(deadline)?;
            let rem = match remaining(deadline) {
                Ok(r) => r,
                Err(_) if !fatal_on_timeout => return Ok(None),
                Err(e) => return Err(PeerError::Transport(self.fail(e))),
            };
            self.stream
                .set_read_timeout(Some(rem.min(poll_slice)))
                .map_err(|e| PeerError::Transport(self.fail(format!("read timeout: {e}"))))?;
            // Stop at the next framing boundary, including the block prefix before allocation.
            let outside = self.scheduler.effective_reserved_bytes() as usize;
            let take = self.framer.read_allowance(outside, buf.len());
            if take == 0 {
                return Err(PeerError::Transport(
                    self.fail("inbound read allowance exhausted"),
                ));
            }
            let n = match self.stream.read(&mut buf[..take]) {
                Ok(0) => return Err(PeerError::Transport(self.fail("peer disconnected"))),
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted | ErrorKind::TimedOut | ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(PeerError::Transport(self.fail(format!("read failed: {e}")))),
            };
            let now = self.elapsed_secs();
            let fed = self
                .framer
                .feed_scheduled(
                    outside,
                    &buf[..n],
                    &self.crypto,
                    |prefix| {
                        self.scheduler.lookup_block_reservation(
                            self.id,
                            self.session_id,
                            now,
                            prefix.hash,
                            prefix.payload_len,
                        )
                    },
                    |chunk, last| self.discard_checksum.update(chunk, last),
                )
                .map_err(|err| self.handle_inbound_error_err(err, now))?;
            if fed.consumed != n {
                return Err(PeerError::Transport(self.fail("partial frame consumption")));
            }
            match fed.event {
                FeedEvent::Frame(frame) => return Ok(Some(frame)),
                FeedEvent::DiscardedBlock => {
                    if let Some(action) = self.scheduler.on_deferred_or_unknown(
                        self.id,
                        self.session_id,
                        now,
                        InboundMessage::Block,
                    ) {
                        self.execute_action_err(action, deadline)?;
                    }
                }
                FeedEvent::Backpressure(reason) => {
                    return Err(PeerError::Transport(
                        self.fail(format!("inbound backpressure: {reason:?}")),
                    ));
                }
                FeedEvent::NeedMore => {}
            }
            if !fatal_on_timeout && Instant::now() >= deadline {
                return Ok(None);
            }
            remaining(deadline).map_err(|e| PeerError::Transport(self.fail(e)))?;
            self.drive_tick_err(deadline)?;
        }
    }

    fn handle_inbound_error_err(&mut self, err: InboundError, now: u64) -> PeerError {
        if matches!(err, InboundError::BadChecksum) {
            let _ = self
                .scheduler
                .on_bad_checksum(self.id, self.session_id, now);
        }
        if err.is_peer_misbehavior() {
            PeerError::Misbehavior(self.fail(format!("inbound frame error: {err:?}")))
        } else {
            PeerError::Transport(self.fail(format!("inbound frame error: {err:?}")))
        }
    }

    pub(super) fn is_witness_block_eligible(
        &mut self,
        recent_header_tip: Option<u32>,
        min_height: u32,
    ) -> bool {
        if let Some(tip) = recent_header_tip {
            self.scheduler.set_recent_header_tip(Some(tip));
        }
        self.scheduler.is_peer_witness_eligible(self.id, min_height)
    }

    pub(super) fn clone_stream(&self) -> Result<TcpStream, PeerError> {
        self.stream
            .try_clone()
            .map_err(|e| PeerError::Transport(format!("clone stream: {e}")))
    }

    pub(super) fn encode_getdata_frame(
        network: Network,
        hashes: &[BlockHash],
    ) -> Result<Vec<u8>, PeerError> {
        let items: Vec<InvVector> = hashes
            .iter()
            .map(|&hash| InvVector {
                inv_type: MSG_WITNESS_BLOCK,
                hash,
            })
            .collect();
        let payload = packets::encode_getdata(&items)
            .map_err(|e| PeerError::Transport(format!("encode getdata: {e:?}")))?;
        let crypto = ScriptVerifier::new();
        wire::encode_frame(network, CMD_GETDATA, &payload, &crypto)
            .map_err(|e| PeerError::Transport(format!("encode frame: {e:?}")))
    }

    pub(super) fn write_all_stream(
        stream: &Mutex<TcpStream>,
        mut buf: &[u8],
        timeout: Duration,
    ) -> Result<(), PeerError> {
        let deadline = Instant::now() + timeout;
        let mut guard = stream
            .lock()
            .map_err(|_| PeerError::Transport("writer mutex poisoned".into()))?;
        while !buf.is_empty() {
            let rem = remaining(deadline).map_err(PeerError::Transport)?;
            guard
                .set_write_timeout(Some(rem))
                .map_err(|e| PeerError::Transport(format!("write timeout: {e}")))?;
            match guard.write(buf) {
                Ok(0) => return Err(PeerError::Transport("peer disconnected".into())),
                Ok(n) => {
                    buf = buf
                        .get(n..)
                        .ok_or_else(|| PeerError::Transport("write length overflow".into()))?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    return Err(PeerError::Transport("write timed out".into()));
                }
                Err(e) => return Err(PeerError::Transport(format!("write failed: {e}"))),
            }
        }
        Ok(())
    }

    fn execute_action_via_writer(
        &mut self,
        action: OutboundAction,
        writer: &Mutex<TcpStream>,
    ) -> Result<(), PeerError> {
        let write_timeout = Duration::from_secs(5);
        match action {
            OutboundAction::Disconnect { reason, .. } => Err(classify_disconnect(
                reason,
                self.fail(format!("session disconnected: {reason:?}")),
            )),
            OutboundAction::SendPing { nonce, .. } => {
                let payload = message::encode_ping(nonce);
                let frame = wire::encode_frame(self.network, CMD_PING, &payload, &self.crypto)
                    .map_err(|e| PeerError::Transport(self.fail(format!("encode ping: {e:?}"))))?;
                Self::write_all_stream(writer, &frame, write_timeout)
                    .map_err(|e| PeerError::Transport(self.fail(e.to_string())))
            }
            OutboundAction::SendPong { nonce, .. } => {
                let payload = message::encode_pong(nonce);
                let frame = wire::encode_frame(self.network, CMD_PONG, &payload, &self.crypto)
                    .map_err(|e| PeerError::Transport(self.fail(format!("encode pong: {e:?}"))))?;
                Self::write_all_stream(writer, &frame, write_timeout)
                    .map_err(|e| PeerError::Transport(self.fail(e.to_string())))
            }
            other => {
                let deadline = Instant::now() + write_timeout;
                self.execute_action_err(other, deadline)
            }
        }
    }

    /// Reads the next streaming `block` or `notfound` frame using a synchronized
    /// snapshot of `(global_reserved + control_reserve, allowed_hashes)` from `in_flight`
    /// so `outside` covers every matched reservation plus worst-case peer/probe control
    /// buffers within the 512 MiB aggregate cap. Returns `Ok(None)` on clean/requested stop.
    pub(super) fn next_streaming_frame<T>(
        &mut self,
        global_reserved: &AtomicUsize,
        control_reserve: usize,
        in_flight: &Mutex<HashMap<BlockHash, T>>,
        writer: &Mutex<TcpStream>,
        stop_peer: &AtomicBool,
        clean_stop: &AtomicBool,
    ) -> Result<Option<CompleteFrame<SessionId>>, PeerError> {
        const STREAM_POLL: Duration = Duration::from_millis(250);
        let frame_cap = MAX_PROTOCOL_MESSAGE_LENGTH as usize;
        let mut buf = [0u8; READ_CHUNK_LEN];
        loop {
            if stop_peer.load(Ordering::Acquire) {
                return Ok(None);
            }
            let (outside, allowed_hashes): (usize, Vec<BlockHash>) = {
                let map = in_flight
                    .lock()
                    .map_err(|_| PeerError::Transport(self.fail("in_flight mutex poisoned")))?;
                if clean_stop.load(Ordering::Acquire) && map.is_empty() {
                    if self.framer.is_idle() {
                        return Ok(None);
                    }
                    // Do not wait on a partial or discarding inbound frame during teardown; close the socket.
                    return Err(PeerError::Transport(
                        self.fail("partial frame buffered during teardown"),
                    ));
                }
                let hashes = map.keys().copied().collect();
                let reserved = global_reserved
                    .load(Ordering::Acquire)
                    .saturating_add(control_reserve);
                (reserved, hashes)
            };
            let tick = self.scheduler.on_tick(self.elapsed_secs());
            for action in tick.actions {
                self.execute_action_via_writer(action, writer)?;
            }
            if let Some(event) = tick.events.first() {
                return Err(PeerError::Transport(
                    self.fail(format!("timeout: {event:?}")),
                ));
            }
            self.stream
                .set_read_timeout(Some(STREAM_POLL))
                .map_err(|e| PeerError::Transport(self.fail(format!("read timeout: {e}"))))?;
            let take = self.framer.read_allowance(outside, buf.len());
            if take == 0 {
                return Err(PeerError::Transport(
                    self.fail("inbound read allowance exhausted"),
                ));
            }
            let n = match self.stream.read(&mut buf[..take]) {
                Ok(0) => return Err(PeerError::Transport(self.fail("peer disconnected"))),
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted | ErrorKind::TimedOut | ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(PeerError::Transport(self.fail(format!("read failed: {e}")))),
            };
            let now = self.elapsed_secs();
            let sid = self.session_id;
            let fed = self
                .framer
                .feed_scheduled(
                    outside,
                    &buf[..n],
                    &self.crypto,
                    |prefix| {
                        if prefix.payload_len >= MIN_BLOCK_LEN
                            && prefix.payload_len <= MAX_PROTOCOL_MESSAGE_LENGTH
                            && allowed_hashes.contains(&prefix.hash)
                        {
                            Some(Reservation {
                                reserved_bytes: frame_cap,
                                meta: sid,
                            })
                        } else {
                            None
                        }
                    },
                    |chunk, last| self.discard_checksum.update(chunk, last),
                )
                .map_err(|err| self.handle_inbound_error_err(err, now))?;
            if fed.consumed != n {
                return Err(PeerError::Transport(self.fail("partial frame consumption")));
            }
            match fed.event {
                FeedEvent::Frame(frame) => {
                    if self.learn_addrs
                        && (frame.command == CMD_ADDR || frame.command == CMD_ADDRV2)
                    {
                        self.handle_addr_frame(&frame)?;
                        continue;
                    }
                    if frame.command == CMD_BLOCK || frame.command == CMD_NOTFOUND {
                        if frame.command == CMD_BLOCK {
                            self.scheduler.record_peer_activity(self.id, sid, now);
                        }
                        return Ok(Some(frame));
                    }
                    let action = match frame.command {
                        CMD_PING => {
                            self.scheduler
                                .on_ping_payload(self.id, sid, now, &frame.payload)
                        }
                        CMD_PONG => {
                            self.scheduler
                                .on_pong_payload(self.id, sid, now, &frame.payload)
                        }
                        CMD_VERSION => {
                            self.scheduler
                                .on_version_payload(self.id, sid, now, &frame.payload)
                        }
                        CMD_VERACK => self.scheduler.on_deferred_or_unknown(
                            self.id,
                            sid,
                            now,
                            InboundMessage::Verack {
                                payload_len: frame.payload.len(),
                            },
                        ),
                        CMD_INV => {
                            let items = packets::decode_inv(&frame.payload).map_err(|e| {
                                PeerError::Misbehavior(
                                    self.fail(format!("invalid inventory: {e:?}")),
                                )
                            })?;
                            match self.scheduler.on_inv(self.id, sid, now, &items) {
                                InvReceipt::Disconnected { action } => Some(action),
                                _ => None,
                            }
                        }
                        CMD_HEADERS => self.scheduler.on_headers_payload(
                            self.id,
                            sid,
                            now,
                            &frame.payload,
                            |_| HeaderAdmission::Deferred,
                        ),
                        other => self.scheduler.on_deferred_or_unknown(
                            self.id,
                            sid,
                            now,
                            classify_non_session(other),
                        ),
                    };
                    if let Some(a) = action {
                        self.execute_action_via_writer(a, writer)?;
                    }
                }
                FeedEvent::DiscardedBlock => {
                    if let Some(action) = self.scheduler.on_deferred_or_unknown(
                        self.id,
                        sid,
                        now,
                        InboundMessage::Block,
                    ) {
                        self.execute_action_via_writer(action, writer)?;
                    }
                }
                FeedEvent::Backpressure(reason) => {
                    return Err(PeerError::Transport(
                        self.fail(format!("inbound backpressure: {reason:?}")),
                    ));
                }
                FeedEvent::NeedMore => {}
            }
        }
    }

    fn write_all(&mut self, mut buf: &[u8], deadline: Instant) -> Result<(), String> {
        while !buf.is_empty() {
            let rem = remaining(deadline).map_err(|e| self.fail(e))?;
            self.stream
                .set_write_timeout(Some(rem))
                .map_err(|e| self.fail(format!("write timeout: {e}")))?;
            match self.stream.write(buf) {
                Ok(0) => {
                    let _ = self.scheduler.disconnect_peer(
                        self.id,
                        self.session_id,
                        DisconnectReason::TransportClosed,
                        self.elapsed_secs(),
                    );
                    return Err(self.fail("peer disconnected"));
                }
                Ok(n) => {
                    buf = buf
                        .get(n..)
                        .ok_or_else(|| self.fail("write length overflow"))?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    return Err(self.fail("request timed out"));
                }
                Err(e) => return Err(self.fail(format!("write failed: {e}"))),
            }
        }
        Ok(())
    }

    fn elapsed_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    fn fail(&mut self, msg: impl Into<String>) -> String {
        self.framer.close();
        let _ = self.scheduler.disconnect_peer(
            self.id,
            self.session_id,
            DisconnectReason::HostRequested,
            self.elapsed_secs(),
        );
        let _ = self.stream.shutdown(Shutdown::Both);
        msg.into()
    }
}

/// Each short-lived pin must refer to exactly the same published view.
pub fn active_locator(chain: &mut Replay) -> Result<HeaderLocator, String> {
    let (tip, generation) = chain.position().map_err(|e| e.to_string())?;
    HeaderLocator::build(tip.height, |height| {
        let (answer, _) = chain.query(Query::ActiveHash(height)).ok()?;
        match answer.value {
            Value::ActiveHash(hash) if (answer.tip, answer.generation) == (tip, generation) => {
                Some(hash)
            }
            _ => None,
        }
    })
    .map_err(|e| format!("active locator: {e:?}"))
}

// A downloaded branch may still be off the active chain. Sample its checked
// page back to its parent and keep the pinned genesis as the final anchor.
fn continuation(batch: &[Target], previous: &HeaderLocator) -> Result<HeaderLocator, String> {
    let genesis = *previous.hashes().last().ok_or("missing genesis")?;
    let first = batch.first().ok_or("empty page")?;
    let parent = first.0[4..36].try_into().map_err(|_| "page parent")?;
    let page = HeaderLocator::build(batch.len() as u32, |height| match height {
        0 => Some(parent),
        h => batch.get((h - 1) as usize).map(|t| t.1),
    })
    .map_err(|e| format!("page locator: {e:?}"))?;
    if parent == genesis {
        return Ok(page);
    }
    let mut hashes = page.hashes().to_vec();
    hashes.push(genesis);
    HeaderLocator::new(hashes).map_err(|e| format!("continuation: {e:?}"))
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InboundClass {
    Misbehavior,
    Transport,
}

#[cfg(test)]
pub(crate) fn classify_inbound_error(err: InboundError) -> InboundClass {
    if err.is_peer_misbehavior() {
        InboundClass::Misbehavior
    } else {
        InboundClass::Transport
    }
}

fn classify_disconnect(reason: DisconnectReason, msg: String) -> PeerError {
    match reason {
        DisconnectReason::Fatal(
            FatalError::BadServices | FatalError::SelfNonce | FatalError::ProtoTooOld,
        ) => PeerError::Refused(msg),
        DisconnectReason::Fatal(
            FatalError::BadChecksum
            | FatalError::BadVersionFrame
            | FatalError::BadVerack
            | FatalError::OooVerack,
        )
        | DisconnectReason::InvalidHeaders
        | DisconnectReason::OversizeHeaders => PeerError::Misbehavior(msg),
        _ => PeerError::Transport(msg),
    }
}

fn remaining(deadline: Instant) -> Result<Duration, String> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err("request timed out".into());
    }
    Ok(rem.max(Duration::from_micros(1)))
}

fn net_addr(addr: SocketAddr) -> NetAddr {
    match addr {
        SocketAddr::V4(v4) => NetAddr::ipv4(NODE_NONE, v4.ip().octets(), v4.port()),
        SocketAddr::V6(v6) => NetAddr {
            services: NODE_NONE,
            ip: v6.ip().octets(),
            port: v6.port(),
        },
    }
}

fn classify_non_session(command: [u8; 12]) -> InboundMessage {
    match command {
        CMD_SENDADDRV2 | CMD_ADDRV2 => InboundMessage::DeferredBip155,
        CMD_SENDCMPCT | CMD_CMPCTBLOCK | CMD_GETBLOCKTXN | CMD_BLOCKTXN => {
            InboundMessage::DeferredBip152
        }
        CMD_BLOCK => InboundMessage::Block,
        CMD_PING | CMD_PONG | CMD_HEADERS | CMD_GETHEADERS | CMD_GETDATA | CMD_INV
        | CMD_SENDHEADERS | CMD_NOTFOUND => InboundMessage::Operational,
        _ => InboundMessage::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;
    use subcoin_p2p::session::{
        MAX_PROTOCOL_MESSAGE_LENGTH, NODE_NETWORK, NODE_WITNESS, OutboundVersion, PROTO_VERSION,
    };
    use subcoin_p2p::sync::{InvVector, MSG_WITNESS_BLOCK};
    const FRAME_HEADER_LEN: usize = 24;
    const BLOCK: &[u8] = include_bytes!("../../../fixtures/regtest/plain/c001.bin");

    fn locator(hash: BlockHash) -> HeaderLocator {
        HeaderLocator::new(vec![hash]).unwrap()
    }

    fn recv_frame(s: &mut TcpStream, crypto: &ScriptVerifier) -> ([u8; 12], Vec<u8>) {
        let mut hdr = [0u8; FRAME_HEADER_LEN];
        s.read_exact(&mut hdr).unwrap();
        let parsed = wire::parse_header(Network::Regtest, &hdr).unwrap();
        let mut buf = hdr.to_vec();
        buf.resize(FRAME_HEADER_LEN + parsed.payload_len as usize, 0);
        s.read_exact(&mut buf[FRAME_HEADER_LEN..]).unwrap();
        let cmd = wire::decode(Network::Regtest, &buf, crypto)
            .unwrap()
            .unwrap()
            .command;
        (cmd, buf.split_off(FRAME_HEADER_LEN))
    }

    fn send_raw(s: &mut TcpStream, command: [u8; 12], payload: &[u8], crypto: &ScriptVerifier) {
        let frame = wire::encode_frame(Network::Regtest, command, payload, crypto).unwrap();
        s.write_all(&frame).unwrap();
    }

    fn server_handshake(s: &mut TcpStream, services: u64, crypto: &ScriptVerifier) {
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        let (c, p) = recv_frame(s, crypto);
        assert_eq!(c, CMD_VERSION);
        let cli = message::decode_version(&p).unwrap();
        assert_eq!((cli.peer.services, cli.peer.relay), (NODE_NONE, false));
        let lo = NetAddr::ipv4(services, [127, 0, 0, 1], 18444);
        let ver = message::encode_version(
            OutboundVersion {
                version: PROTO_VERSION,
                services,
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
        send_raw(s, CMD_VERSION, &ver, crypto);
        if services == 0 {
            return;
        }
        send_raw(s, *b"wtxidrelay\0\0", &[], crypto);
        send_raw(s, *b"sendaddrv2\0\0", &[], crypto);
        assert_eq!(recv_frame(s, crypto), (CMD_VERACK, vec![]));
        send_raw(s, CMD_VERACK, &[], crypto);
    }

    #[test]
    fn rejects_non_loopback_and_zero_port() {
        assert!(
            Peer::connect(
                SocketAddr::from(([192, 0, 2, 1], 18444)),
                0,
                1,
                locator([0; 32]),
                Network::Regtest,
            )
            .is_err()
        );
        assert!(
            Peer::connect(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                0,
                1,
                locator([0; 32]),
                Network::Regtest,
            )
            .is_err()
        );
        assert!(
            Peer::connect(
                SocketAddr::from(([192, 0, 2, 1], 0)),
                0,
                1,
                locator([0; 32]),
                Network::Mainnet,
            )
            .is_err()
        );
    }

    #[test]
    fn handshake_headers_block_ping_extensions_and_disconnect() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let crypto = ScriptVerifier::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let parent: [u8; 32] = BLOCK[4..36].try_into().unwrap();
        let good_block = BLOCK;
        let bad_block = vec![0x22; 131_153];
        let want_hash = packets::block_hash(&crypto, good_block).unwrap();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            let (c, p) = recv_frame(&mut s, &crypto);
            assert_eq!(
                (c, &p[5..37], &p[37..69]),
                (CMD_GETHEADERS, &parent[..], &[0; 32][..])
            );
            send_raw(&mut s, *b"sendcmpct\0\0\0", &[0; 9], &crypto);
            send_raw(&mut s, *b"feefilter\0\0\0", &[0; 8], &crypto);
            send_raw(
                &mut s,
                CMD_PING,
                &message::encode_ping(Some(0x1122_3344_5566_7788)),
                &crypto,
            );
            assert_eq!(
                recv_frame(&mut s, &crypto),
                (
                    CMD_PONG,
                    message::encode_pong(0x1122_3344_5566_7788).to_vec()
                )
            );
            let mut hdrs = vec![1u8];
            hdrs.extend_from_slice(&BLOCK[..80]);
            hdrs.push(0);
            send_raw(&mut s, CMD_HEADERS, &hdrs, &crypto);
            let (c, p) = recv_frame(&mut s, &crypto);
            assert_eq!(c, CMD_GETDATA);
            assert_eq!(
                packets::decode_inv(&p).unwrap(),
                vec![InvVector {
                    inv_type: MSG_WITNESS_BLOCK,
                    hash: want_hash
                }]
            );
            send_raw(&mut s, CMD_BLOCK, &bad_block, &crypto);
            send_raw(&mut s, CMD_BLOCK, &bad_block[..82], &crypto);
            send_raw(&mut s, CMD_BLOCK, BLOCK, &crypto);
        });
        let mut peer =
            Peer::connect(addr, 0, 1_700_000_000, locator(parent), Network::Regtest).unwrap();
        let expected: [u8; 80] = BLOCK[..80].try_into().unwrap();
        assert_eq!(
            peer.headers(parent, |headers| {
                assert_eq!(headers, &[expected]);
                Ok(vec![(want_hash, 1)])
            })
            .unwrap(),
            vec![(expected, want_hash, 1)]
        );
        assert!(peer.block(want_hash, 2).is_err());
        assert_eq!(peer.scheduler.body_reserved_bytes(), 0);
        assert_eq!(peer.block(want_hash, 1).unwrap(), good_block);
        assert_eq!(peer.scheduler.body_reserved_bytes(), BLOCK.len() as u32);
        assert!(peer.headers(parent, |_| panic!()).is_err());
        peer.finish_block().unwrap();
        assert_eq!(peer.scheduler.body_reserved_bytes(), 0);
        assert!(peer.finish_block().is_err());
        srv.join().unwrap();
        assert!(peer.headers(parent, |_| panic!()).is_err());
    }

    #[test]
    fn rejects_bad_services_oversize_and_enforces_timeout() {
        let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a1 = l1.local_addr().unwrap();
        let t1 = thread::spawn(move || {
            let (mut s, _) = l1.accept().unwrap();
            server_handshake(&mut s, 0, &ScriptVerifier::new());
        });
        assert!(Peer::connect(a1, 0, 1_700_000_000, locator([0; 32]), Network::Regtest).is_err());
        t1.join().unwrap();

        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a2 = l2.local_addr().unwrap();
        let t2 = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = l2.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            let _ = recv_frame(&mut s, &crypto);
            let _ = s.read(&mut [0u8; 1]);
        });
        let mut peer =
            Peer::connect(a2, 0, 1_700_000_000, locator([0; 32]), Network::Regtest).unwrap();
        peer.headers_timeout = Duration::from_millis(50);
        assert!(peer.headers([0; 32], |_| panic!()).is_err());
        assert!(peer.block([0; 32], 1).is_err());
        t2.join().unwrap();

        let l3 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a3 = l3.local_addr().unwrap();
        let t3 = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = l3.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            let _ = recv_frame(&mut s, &crypto);
            let mut hdr = [0u8; FRAME_HEADER_LEN];
            hdr[..4].copy_from_slice(&Network::Regtest.magic());
            hdr[4..16].copy_from_slice(&CMD_BLOCK);
            hdr[16..20].copy_from_slice(&(MAX_PROTOCOL_MESSAGE_LENGTH + 1).to_le_bytes());
            let _ = s.write_all(&hdr);
        });
        let mut peer =
            Peer::connect(a3, 0, 1_700_000_000, locator([0; 32]), Network::Regtest).unwrap();
        assert!(peer.headers([0; 32], |_| panic!()).is_err());
        t3.join().unwrap();
    }

    #[test]
    fn rejected_headers_do_not_schedule_bodies() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            let mut payload = vec![1];
            payload.extend_from_slice(&BLOCK[..80]);
            payload.push(0);
            send_raw(&mut s, CMD_HEADERS, &payload, &crypto);
            assert_eq!(s.read(&mut [0u8; 1]).unwrap(), 0);
        });
        let parent = BLOCK[4..36].try_into().unwrap();
        let mut peer =
            Peer::connect(addr, 0, 1_700_000_000, locator(parent), Network::Regtest).unwrap();
        assert_eq!(
            peer.headers(parent, |_| Err("not admitted".into()))
                .unwrap_err(),
            "not admitted"
        );
        assert_eq!(peer.scheduler.body_reserved_bytes(), 0);
        drop(peer);
        srv.join().unwrap();
    }

    #[test]
    fn discarded_body_checksum_cannot_be_skipped() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            let mut wire = wire::encode_frame(Network::Regtest, CMD_BLOCK, BLOCK, &crypto).unwrap();
            wire[20] ^= 1;
            s.write_all(&wire).unwrap();
        });
        let mut peer =
            Peer::connect(addr, 0, 1_700_000_000, locator([1; 32]), Network::Regtest).unwrap();
        let error = peer.headers([1; 32], |_| panic!()).unwrap_err();
        assert!(error.to_ascii_lowercase().contains("checksum"), "{error}");
        srv.join().unwrap();
    }

    #[test]
    fn full_batch_defers_next_locator_until_after_body_release() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let crypto = ScriptVerifier::new();
        let want = packets::block_hash(&crypto, BLOCK).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            let mut batch = vec![253, 208, 7];
            for n in 1..2000u32 {
                batch.extend_from_slice(&n.to_le_bytes());
                batch.extend_from_slice(&[0; 77]);
            }
            batch[7..39].fill(1);
            batch.extend_from_slice(&BLOCK[..80]);
            batch.push(0);
            send_raw(&mut s, CMD_HEADERS, &batch, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETDATA);
            send_raw(&mut s, CMD_BLOCK, BLOCK, &crypto);
            let (cmd, req) = recv_frame(&mut s, &crypto);
            assert_eq!((cmd, &req[5..37]), (CMD_GETHEADERS, &want[..]));
            send_raw(&mut s, CMD_HEADERS, &[0], &crypto);
        });
        let mut peer =
            Peer::connect(addr, 0, 1_700_000_000, locator([1; 32]), Network::Regtest).unwrap();
        // This test injects prior header admission to exercise the transport limit only.
        let batch = peer
            .headers([1; 32], |headers| {
                let mut admitted = Vec::new();
                assert_eq!(headers.len(), 2000);
                for n in 1..2000u32 {
                    let mut hash = [0; 32];
                    hash[..4].copy_from_slice(&n.to_le_bytes());
                    admitted.push((hash, n));
                }
                admitted.push((want, 2000));
                Ok(admitted)
            })
            .unwrap();
        assert_eq!(batch.len(), 2000);
        assert_eq!(peer.block(want, 2000).unwrap(), BLOCK);
        peer.finish_block().unwrap();
        assert!(peer.headers(want, |_| panic!()).unwrap().is_empty());
        srv.join().unwrap();
    }

    #[test]
    fn locator_reads_the_published_active_heights() {
        let dir = std::env::temp_dir().join(format!(
            "subcoind-locator-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!dir.exists());
        let now = 1_780_000_000;
        let mut chain = Replay::regtest(&dir, now).unwrap();
        let genesis = chain.position().unwrap().0.hash;
        assert_eq!(active_locator(&mut chain).unwrap().hashes(), &[genesis]);
        let first = chain.admit(BLOCK.to_vec(), now).unwrap().tip;
        let second = chain
            .admit(
                include_bytes!("../../../fixtures/regtest/plain/c002.bin").to_vec(),
                now,
            )
            .unwrap()
            .tip;
        assert_eq!(
            active_locator(&mut chain).unwrap().hashes(),
            &[second.hash, first.hash, genesis]
        );
        assert!(chain.query(Query::ActiveHash(3)).is_err());
        drop(chain);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn long_competing_fork_continues_at_validated_tail_or_stops_on_rewind() {
        fn local(height: u32) -> BlockHash {
            let mut hash = [0x11; 32];
            hash[..4].copy_from_slice(&height.to_le_bytes());
            hash
        }
        fn other(height: u32) -> BlockHash {
            let mut hash = local(height);
            hash[4] = 0x22;
            hash
        }
        for rewind in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let initial = HeaderLocator::build(6_000, |h| Some(local(h))).unwrap();
            let common = initial.hashes()[initial.hashes().len() - 2];
            let fork = u32::from_le_bytes(common[..4].try_into().unwrap());
            let srv = thread::spawn(move || {
                let crypto = ScriptVerifier::new();
                let (mut s, _) = listener.accept().unwrap();
                server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
                let mut previous = common;
                let mut height = fork;
                for (page, count) in [2000, 2000, 1].into_iter().enumerate() {
                    let (cmd, p) = recv_frame(&mut s, &crypto);
                    assert_eq!(cmd, CMD_GETHEADERS);
                    let n = p[4] as usize;
                    assert!((2..=subcoin_p2p::sync::MAX_LOCATOR_HASHES).contains(&n));
                    assert_eq!(p.len(), 5 + 32 * n + 32);
                    let hashes = p[5..5 + 32 * n].as_chunks::<32>().0;
                    assert_eq!(hashes.last(), Some(&local(0)));
                    if page == 0 {
                        assert!(hashes.contains(&common));
                        assert_eq!(hashes[0], local(6_000));
                    } else {
                        assert_eq!(hashes[0], previous);
                        assert_eq!(hashes[1], other(height - 1));
                    }
                    let mut payload = if count == 1 {
                        vec![1]
                    } else {
                        vec![253, 208, 7]
                    };
                    if page == 2 && rewind {
                        previous = common;
                    }
                    for _ in 0..count {
                        height += 1;
                        payload.extend_from_slice(&height.to_le_bytes());
                        payload.extend_from_slice(&previous);
                        payload.extend_from_slice(&[0; 45]);
                        previous = other(height);
                    }
                    send_raw(&mut s, CMD_HEADERS, &payload, &crypto);
                }
            });
            let mut peer =
                Peer::connect(addr, 6_000, 1_700_000_000, initial, Network::Regtest).unwrap();
            let mut current = local(6_000);
            // Inject checked targets to isolate pagination from proof-of-work and body validation.
            for (page, count) in [2000, 2000, 1].into_iter().enumerate() {
                let batch = peer.headers(current, |raw| {
                    assert!(!(rewind && page == 2));
                    Ok(raw
                        .iter()
                        .map(|h| {
                            let height = u32::from_le_bytes(h[..4].try_into().unwrap());
                            (other(height), height)
                        })
                        .collect())
                });
                if rewind && page == 2 {
                    assert_eq!(
                        batch.unwrap_err(),
                        "headers did not extend requested ancestry"
                    );
                } else {
                    let batch = batch.unwrap();
                    assert_eq!(batch.len(), count);
                    current = batch.last().unwrap().1;
                }
            }
            srv.join().unwrap();
        }
    }

    fn window_blocks() -> [&'static [u8]; 5] {
        [
            BLOCK,
            include_bytes!("../../../fixtures/regtest/plain/c002.bin"),
            include_bytes!("../../../fixtures/regtest/plain/c003.bin"),
            include_bytes!("../../../fixtures/regtest/plain/c004.bin"),
            include_bytes!("../../../fixtures/regtest/plain/c005.bin"),
        ]
    }

    fn window_page(advertise: usize, divergent: bool) {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let addrs = [a.local_addr().unwrap(), b.local_addr().unwrap()];
        let lead = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = a.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            let mut raw = vec![253, 208, 7];
            // A synthetic prefix moves the lead locator to the end of a full page.
            for _ in 0..1995 {
                raw.extend_from_slice(&BLOCK[..80]);
                raw.push(0);
            }
            for block in window_blocks() {
                raw.extend_from_slice(&block[..80]);
                raw.push(0);
            }
            send_raw(&mut s, CMD_HEADERS, &raw, &crypto);
            let mut hashes = vec![];
            while hashes.len() < 4 {
                let (cmd, data) = recv_frame(&mut s, &crypto);
                assert_eq!(cmd, CMD_GETDATA);
                let requests = packets::decode_inv(&data).unwrap();
                assert!(requests.len() > 1);
                for req in requests.into_iter().rev() {
                    assert_eq!(req.inv_type, MSG_WITNESS_BLOCK);
                    let block = window_blocks()
                        .into_iter()
                        .find(|raw| packets::block_hash(&crypto, raw).unwrap() == req.hash)
                        .unwrap();
                    hashes.push(req.hash);
                    send_raw(&mut s, CMD_BLOCK, block, &crypto);
                }
            }
            hashes
        });
        let other = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = b.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            let (cmd, req) = recv_frame(&mut s, &crypto);
            assert_eq!(
                (cmd, &req[5..37]),
                (CMD_GETHEADERS, &window_blocks()[1][4..36])
            );
            let mut raw = vec![advertise as u8];
            for block in &window_blocks()[1..=advertise] {
                raw.extend_from_slice(&block[..80]);
                raw.push(0);
            }
            if divergent {
                raw[80] ^= 1;
            }
            send_raw(&mut s, CMD_HEADERS, &raw, &crypto);
            if divergent || advertise < 4 {
                assert_eq!(s.read(&mut [0]).unwrap(), 0, "requested unsupported branch");
                return vec![];
            }
            let (cmd, data) = recv_frame(&mut s, &crypto);
            assert_eq!(cmd, CMD_GETDATA);
            send_raw(&mut s, CMD_NOTFOUND, &data, &crypto);
            packets::decode_inv(&data).unwrap()
        });
        let parent = BLOCK[4..36].try_into().unwrap();
        let now = 1_700_000_000;
        let mut peer = Peer::connect(addrs[0], 0, now, locator(parent), Network::Regtest).unwrap();
        let crypto = ScriptVerifier::new();
        let page = peer
            .headers(parent, |headers| {
                assert_eq!(headers.len(), 2000);
                let mut tips = vec![([0; 32], 1); 1995];
                tips.extend(
                    window_blocks().into_iter().enumerate().map(|(i, raw)| {
                        (packets::block_hash(&crypto, raw).unwrap(), i as u32 + 1996)
                    }),
                );
                Ok(tips)
            })
            .unwrap();
        let targets = &page[1995..];
        assert!(
            peer.download(&addrs, 0, now, &targets[..2], |_, _, _| panic!())
                .is_err()
        );
        let mut got = vec![];
        peer.download(&addrs, 0, now, &targets[1..], |hash, height, block| {
            assert_eq!(block, window_blocks()[height as usize - 1996]);
            got.push((block[..80].try_into().unwrap(), hash, height));
            Ok(())
        })
        .unwrap();
        assert_eq!(got, targets[1..]);
        assert_eq!(peer.scheduler.body_reserved_bytes(), 0);
        assert!(
            peer.download(&addrs, 0, now, &targets[1..], |_, _, _| panic!())
                .is_err()
        );
        drop(peer);
        let served = lead.join().unwrap();
        let missed = other.join().unwrap();
        assert_eq!(served.len(), 4);
        assert_eq!(missed.len(), if divergent || advertise < 4 { 0 } else { 2 });
        assert!(missed.iter().all(|req| served.contains(&req.hash)));
    }

    #[test]
    fn window_reassigns_notfound_and_delivers_only_admitted_suffix() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        window_page(4, false);
    }

    #[test]
    fn window_ignores_empty_short_and_divergent_peers_after_full_page() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        window_page(0, false);
        window_page(2, false);
        window_page(4, true);
    }

    fn addr_payload(entries: &[(u32, u64, [u8; 4])]) -> Vec<u8> {
        let mut out = vec![entries.len() as u8];
        for (time, services, ip) in entries {
            out.extend_from_slice(&time.to_le_bytes());
            out.extend_from_slice(&NetAddr::ipv4(*services, *ip, 8333).to_bytes());
        }
        out
    }

    fn learn_handshake(s: &mut TcpStream, crypto: &ScriptVerifier) {
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        let (c, p) = recv_frame(s, crypto);
        assert_eq!(c, CMD_VERSION);
        let cli = message::decode_version(&p).unwrap();
        let lo = NetAddr::ipv4(NODE_NETWORK | NODE_WITNESS, [127, 0, 0, 1], 18444);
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
        send_raw(s, CMD_VERSION, &ver, crypto);
        send_raw(s, *b"wtxidrelay\0\0", &[], crypto);
        send_raw(s, *b"sendaddrv2\0\0", &[], crypto);
        // Client must send sendaddrv2 strictly before verack, then getheaders + getaddr after Ready.
        assert_eq!(recv_frame(s, crypto).0, CMD_SENDADDRV2);
        assert_eq!(recv_frame(s, crypto).0, CMD_VERACK);
        send_raw(s, CMD_VERACK, &[], crypto);
        assert_eq!(recv_frame(s, crypto).0, CMD_GETHEADERS);
        assert_eq!(recv_frame(s, crypto).0, CMD_GETADDR);
    }

    static PEER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn learn_addrs_decodes_caps_and_rejects_malformed_addrv2() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let crypto = ScriptVerifier::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            learn_handshake(&mut s, &crypto);
            send_raw(
                &mut s,
                CMD_ADDR,
                &addr_payload(&[(100, 1 | 512, [8, 8, 8, 8])]),
                &crypto,
            );
            let mut mixed = vec![3u8];
            mixed.extend_from_slice(&300u32.to_le_bytes());
            mixed.push(0xFD);
            mixed.extend_from_slice(&513u16.to_le_bytes());
            mixed.push(0x04);
            mixed.push(32);
            mixed.extend_from_slice(&[0xAB; 32]);
            mixed.extend_from_slice(&8333u16.to_be_bytes());
            mixed.extend_from_slice(&200u32.to_le_bytes());
            mixed.push(0xFD);
            mixed.extend_from_slice(&513u16.to_le_bytes());
            mixed.push(0x01);
            mixed.push(4);
            mixed.extend_from_slice(&[9, 9, 9, 9]);
            mixed.extend_from_slice(&8333u16.to_be_bytes());
            mixed.extend_from_slice(&400u32.to_le_bytes());
            mixed.push(0xFD);
            mixed.extend_from_slice(&513u16.to_le_bytes());
            mixed.push(0x02);
            mixed.push(16);
            let mut v6 = [0u8; 16];
            v6[0] = 0x20;
            v6[1] = 0x01;
            v6[2] = 0x0d;
            v6[3] = 0xb8;
            v6[15] = 1;
            mixed.extend_from_slice(&v6);
            mixed.extend_from_slice(&8333u16.to_be_bytes());
            send_raw(&mut s, CMD_ADDRV2, &mixed, &crypto);
            let mut inv = vec![1u8];
            inv.extend_from_slice(&MSG_WITNESS_BLOCK.to_le_bytes());
            inv.extend_from_slice(&[7u8; 32]);
            send_raw(&mut s, CMD_INV, &inv, &crypto);
            let _ = done_rx.recv_timeout(Duration::from_secs(3));
        });
        let mut peer = Peer::connect_with_options(
            addr,
            0,
            1_700_000_000,
            locator([0; 32]),
            Network::Regtest,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            peer.wait_for_tip_update(
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_secs(3)
            )
            .unwrap(),
            TipEvent::Inv
        );
        let learned = peer.take_learned_addrs();
        assert_eq!(learned.len(), 3, "TorV3 entry skipped, IPv4/IPv6 kept");
        assert_eq!(learned[0].addr.ip().to_string(), "8.8.8.8");
        assert_eq!(learned[1].addr.ip().to_string(), "9.9.9.9");
        assert!(matches!(learned[2].addr.ip(), std::net::IpAddr::V6(_)));
        let _ = done_tx.send(());
        drop(peer);
        srv.join().unwrap();

        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a2 = l2.local_addr().unwrap();
        let (done2_tx, done2_rx) = std::sync::mpsc::channel::<()>();
        let t2 = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = l2.accept().unwrap();
            learn_handshake(&mut s, &crypto);
            send_raw(&mut s, CMD_ADDRV2, &[0x01], &crypto);
            let _ = done2_rx.recv_timeout(Duration::from_secs(3));
        });
        let mut peer2 = Peer::connect_with_options(
            a2,
            0,
            1_700_000_000,
            locator([0; 32]),
            Network::Regtest,
            true,
            true,
        )
        .unwrap();
        assert!(matches!(
            peer2.wait_for_tip_update(
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_secs(3)
            ),
            Err(PeerError::Misbehavior(_))
        ));
        let _ = done2_tx.send(());
        drop(peer2);
        t2.join().unwrap();
        // 17 addr messages (2 entries each), draining mid-way: the 17th is
        // ignored and the cumulative cap survives the drain.
        let l3 = TcpListener::bind("127.0.0.1:0").unwrap();
        let a3 = l3.local_addr().unwrap();
        let (first_tx, first_rx) = std::sync::mpsc::channel::<()>();
        let (second_tx, second_rx) = std::sync::mpsc::channel::<()>();
        let t3 = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = l3.accept().unwrap();
            learn_handshake(&mut s, &crypto);
            let inv = |s: &mut TcpStream, crypto: &ScriptVerifier| {
                let mut inv = vec![1u8];
                inv.extend_from_slice(&MSG_WITNESS_BLOCK.to_le_bytes());
                inv.extend_from_slice(&[7u8; 32]);
                send_raw(s, CMD_INV, &inv, crypto);
            };
            for i in 0..8u8 {
                send_raw(
                    &mut s,
                    CMD_ADDR,
                    &addr_payload(&[
                        (100 + i as u32, 1 | 512, [11, 0, i, 1]),
                        (100 + i as u32, 1 | 512, [11, 0, i, 2]),
                    ]),
                    &crypto,
                );
            }
            inv(&mut s, &crypto);
            let _ = first_rx.recv_timeout(Duration::from_secs(3));
            for i in 8..17u8 {
                send_raw(
                    &mut s,
                    CMD_ADDR,
                    &addr_payload(&[
                        (100 + i as u32, 1 | 512, [11, 0, i, 1]),
                        (100 + i as u32, 1 | 512, [11, 0, i, 2]),
                    ]),
                    &crypto,
                );
            }
            inv(&mut s, &crypto);
            let _ = second_rx.recv_timeout(Duration::from_secs(3));
        });
        let mut peer3 = Peer::connect_with_options(
            a3,
            0,
            1_700_000_000,
            locator([0; 32]),
            Network::Regtest,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            peer3
                .wait_for_tip_update(
                    &std::sync::atomic::AtomicBool::new(false),
                    Duration::from_secs(3)
                )
                .unwrap(),
            TipEvent::Inv
        );
        assert_eq!(peer3.take_learned_addrs().len(), 16);
        let _ = first_tx.send(());
        assert_eq!(
            peer3
                .wait_for_tip_update(
                    &std::sync::atomic::AtomicBool::new(false),
                    Duration::from_secs(3)
                )
                .unwrap(),
            TipEvent::Inv
        );
        let rest = peer3.take_learned_addrs();
        assert_eq!(rest.len(), 16, "17th addr message ignored after drain");
        assert!(!rest.iter().any(|e| e.addr.ip().to_string() == "11.0.16.1"));
        let _ = second_tx.send(());
        drop(peer3);
        t3.join().unwrap();
        let _ = crypto;
    }

    #[test]
    fn learn_addrs_enforces_cumulative_entry_cap_across_drains() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (mid_tx, mid_rx) = std::sync::mpsc::channel::<()>();
        let (end_tx, end_rx) = std::sync::mpsc::channel::<()>();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            learn_handshake(&mut s, &crypto);
            let make_batch = |base: u16, count: usize| {
                let mut out = Vec::new();
                if count < 0xfd {
                    out.push(count as u8);
                } else {
                    out.push(0xfd);
                    out.extend_from_slice(&(count as u16).to_le_bytes());
                }
                for i in 0..count {
                    let n = base + i as u16;
                    out.extend_from_slice(&100u32.to_le_bytes());
                    let ip = [20 + (n / 256) as u8, (n % 256) as u8, 1, 1];
                    out.extend_from_slice(&NetAddr::ipv4(1 | 512, ip, 8333).to_bytes());
                }
                out
            };
            let mut inv = vec![1u8];
            inv.extend_from_slice(&MSG_WITNESS_BLOCK.to_le_bytes());
            inv.extend_from_slice(&[9u8; 32]);
            // 2 messages * 400 = 800 entries (well below 16-message cap).
            send_raw(&mut s, CMD_ADDR, &make_batch(0, 400), &crypto);
            send_raw(&mut s, CMD_ADDR, &make_batch(400, 400), &crypto);
            send_raw(&mut s, CMD_INV, &inv, &crypto);
            let _ = mid_rx.recv_timeout(Duration::from_secs(3));
            // 2 more messages (400 + 50): cumulative 1000-entry cap admits only 200 more.
            send_raw(&mut s, CMD_ADDR, &make_batch(800, 400), &crypto);
            send_raw(&mut s, CMD_ADDR, &make_batch(1200, 50), &crypto);
            send_raw(&mut s, CMD_INV, &inv, &crypto);
            let _ = end_rx.recv_timeout(Duration::from_secs(3));
        });
        let mut peer = Peer::connect_with_options(
            addr,
            0,
            1_700_000_000,
            locator([0; 32]),
            Network::Regtest,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            peer.wait_for_tip_update(
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_secs(3),
            )
            .unwrap(),
            TipEvent::Inv
        );
        assert_eq!(peer.take_learned_addrs().len(), 800);
        let _ = mid_tx.send(());
        assert_eq!(
            peer.wait_for_tip_update(
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_secs(3),
            )
            .unwrap(),
            TipEvent::Inv
        );
        assert_eq!(
            peer.take_learned_addrs().len(),
            200,
            "cumulative entry cap must hold at MAX_LEARNED_PER_SESSION across drains"
        );
        let _ = end_tx.send(());
        drop(peer);
        srv.join().unwrap();
    }

    #[test]
    fn wait_tip_poll_timeout_preserves_partial_frame_and_stop() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            let mut inv = vec![1u8];
            inv.extend_from_slice(&MSG_WITNESS_BLOCK.to_le_bytes());
            inv.extend_from_slice(&[7u8; 32]);
            let frame = wire::encode_frame(Network::Regtest, CMD_INV, &inv, &crypto).unwrap();
            s.write_all(&frame[..10]).unwrap();
            thread::sleep(Duration::from_millis(300));
            s.write_all(&frame[10..]).unwrap();
            let _ = done_rx.recv_timeout(Duration::from_secs(3));
        });
        let mut peer =
            Peer::connect(addr, 0, 1_700_000_000, locator([0; 32]), Network::Regtest).unwrap();
        assert_eq!(
            peer.wait_for_tip_update(
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_millis(150)
            )
            .unwrap(),
            TipEvent::PollTimeout
        );
        assert_eq!(
            peer.wait_for_tip_update(
                &std::sync::atomic::AtomicBool::new(false),
                Duration::from_secs(3)
            )
            .unwrap(),
            TipEvent::Inv
        );
        let stop = std::sync::atomic::AtomicBool::new(true);
        assert_eq!(
            peer.wait_for_tip_update(&stop, Duration::from_secs(3))
                .unwrap(),
            TipEvent::Stop
        );
        let _ = done_tx.send(());
        drop(peer);
        srv.join().unwrap();
    }

    #[test]
    fn start_sweep_sends_sendheaders_once_when_not_ibd() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let parent: [u8; 32] = BLOCK[4..36].try_into().unwrap();
        let srv = thread::spawn(move || {
            let crypto = ScriptVerifier::new();
            let (mut s, _) = listener.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            let mut hdrs = vec![1u8];
            hdrs.extend_from_slice(&BLOCK[..80]);
            hdrs.push(0);
            send_raw(&mut s, CMD_HEADERS, &hdrs, &crypto);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_SENDHEADERS);
            assert_eq!(recv_frame(&mut s, &crypto).0, CMD_GETHEADERS);
            send_raw(&mut s, CMD_HEADERS, &hdrs, &crypto);
            s.set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            let mut hdr = [0u8; FRAME_HEADER_LEN];
            if s.read_exact(&mut hdr).is_ok() {
                assert_ne!(
                    &hdr[4..16],
                    &CMD_SENDHEADERS,
                    "second sweep must not re-send sendheaders"
                );
            }
        });
        let mut peer = Peer::connect_with_options(
            addr,
            0,
            1_700_000_000,
            locator(parent),
            Network::Regtest,
            false,
            false,
        )
        .unwrap();
        let want = packets::block_hash(&ScriptVerifier::new(), BLOCK).unwrap();
        let batch = peer
            .start_sweep(locator(parent), parent, |headers| {
                assert_eq!(headers.len(), 1);
                Ok(vec![(want, 1)])
            })
            .unwrap();
        assert_eq!(batch.len(), 1);
        let batch2 = peer
            .start_sweep(locator(parent), parent, |headers| {
                assert_eq!(headers.len(), 1);
                Ok(vec![(want, 1)])
            })
            .unwrap();
        assert_eq!(batch2.len(), 1);
        srv.join().unwrap();
    }

    #[test]
    fn classify_inbound_error_covers_every_variant() {
        for err in [
            InboundError::BadMagic,
            InboundError::BadCommand,
            InboundError::Oversize,
            InboundError::ShortBlock,
            InboundError::BadChecksum,
            InboundError::BlockHashMismatch,
        ] {
            assert_eq!(
                classify_inbound_error(err),
                InboundClass::Misbehavior,
                "{err:?}"
            );
        }
        for err in [
            InboundError::AllocFailed,
            InboundError::InvalidReservation,
            InboundError::Closed,
        ] {
            assert_eq!(
                classify_inbound_error(err),
                InboundClass::Transport,
                "{err:?}"
            );
        }
    }

    #[test]
    fn connect_first_parallel_returns_fast_peer_before_slow() {
        let _guard = PEER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Unreachable: bind then drop listener -> ECONNREFUSED.
        let mut dead = Vec::new();
        for _ in 0..2 {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            dead.push(l.local_addr().unwrap());
            drop(l);
        }
        // Slow: accepts, sleeps 2s, then drains until client cancels/closes.
        let slow_l = TcpListener::bind("127.0.0.1:0").unwrap();
        let slow_addr = slow_l.local_addr().unwrap();
        let slow_srv = thread::spawn(move || {
            let (mut s, _) = slow_l.accept().unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            thread::sleep(Duration::from_secs(2));
            let mut buf = [0u8; 256];
            while s.read(&mut buf).unwrap_or(0) > 0 {}
        });
        // Fast loopback mock.
        let fast_l = TcpListener::bind("127.0.0.1:0").unwrap();
        let fast_addr = fast_l.local_addr().unwrap();
        let fast_srv = thread::spawn(move || {
            let (mut s, _) = fast_l.accept().unwrap();
            server_handshake(&mut s, NODE_NETWORK | NODE_WITNESS, &ScriptVerifier::new());
            let _ = s.read(&mut [0u8; 1]);
        });
        let mut candidates = dead.clone();
        candidates.push(slow_addr);
        candidates.push(fast_addr);
        let start = Instant::now();
        let stop = AtomicBool::new(false);
        let (winner, failures) = Peer::connect_first_parallel(
            &candidates,
            0,
            1_700_000_000,
            vec![[0; 32]],
            Network::Regtest,
            false,
            4,
            &stop,
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "waited for slow peer"
        );
        let (addr, _peer) = winner.expect("fast peer wins");
        assert_eq!(addr, fast_addr);
        assert!(failures.iter().any(|(a, _)| dead.contains(a)));
        drop(_peer);
        fast_srv.join().unwrap();
        slow_srv.join().unwrap(); // slow client may still finish handshake; join returns after its read
    }
}
