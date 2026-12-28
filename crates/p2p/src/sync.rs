//! Pure bounded outbound Bitcoin P2P v1 request scheduler (`TASK-NET-SYNC`).
//!
//! Host interface contract:
//! - Owns peer scheduling state, session/liveness deadlines, locator generation,
//!   validated header-chain body targets, per-peer/global reservation accounting,
//!   out-of-order body buffering, ordered delivery, timeouts, and reconnect backoff.
//! - Reuses `crate::session` for handshake gating and `crate::message` for session
//!   payload decoding. Performs no socket I/O, no hashing, and no storage access.
//! - Chainstate externally authenticates candidate chains, validates headers/blocks,
//!   computes `SHA256d(header_80B)` on inbound `block` frames, and releases retained
//!   body reservations once all consumers finish. Transport never activates a chain
//!   or classifies consensus validity.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::inbound::Reservation;
use crate::message::{decode_ping, decode_pong, decode_verack, decode_version};
pub use crate::options::{MSG_BLOCK, MSG_WITNESS_BLOCK};
use crate::options::{
    SendHeadersDecision, WitnessRequestDecision, announce_headers, witness_request,
};
use crate::reservation;
pub use crate::retained::ReleaseOutcome;
use crate::retained::{MAX_CONSUMERS_PER_BODY, Token, TransferError, Transfers};
use crate::session::{
    Action, ConnectError, FatalError, FrameHeader, IDLE_PING_SECS, InboundMessage,
    LocalCapabilities, MAX_PROTOCOL_MESSAGE_LENGTH, MAX_SESSIONS, MAX_USER_AGENT_LEN,
    MIN_PEER_PROTO_VERSION, NODE_NETWORK, NODE_NETWORK_LIMITED, NODE_NONE, Network,
    OutboundVersion, PROTO_VERSION, Phase, Session,
};

pub use crate::reservation::{MAX_BLOCKS_IN_TRANSIT_PER_PEER, MAX_RECEIVE_QUEUE_BYTES};
const _: () = assert!(
    MAX_SESSIONS == reservation::MAX_OPEN_SESSIONS
        && MAX_PROTOCOL_MESSAGE_LENGTH == reservation::MAX_PROTOCOL_MESSAGE_LENGTH
        && MAX_RECEIVE_QUEUE_BYTES as usize == crate::budget::CAP
);
pub const CONTROL_RESERVE_BYTES: u32 = 1_048_576;
pub const MAX_BODY_RESERVED_BYTES: u32 = MAX_RECEIVE_QUEUE_BYTES - CONTROL_RESERVE_BYTES;
pub const MIN_BLOCK_LEN: u32 = 81;
pub const MAX_HEADERS_RESULTS: usize = 2_000;
pub const MAX_INV_SZ: usize = 50_000;
pub const MAX_GETDATA_SZ: usize = 1_000;
pub const MAX_LOCATOR_HASHES: usize = 101;
pub const MAX_CONFIGURED_PEERS: usize = 64;
pub const MAX_TARGET_WINDOW: usize = MAX_HEADERS_RESULTS;

pub const HEADERS_TIMEOUT_SECS: u64 = 30;
pub const BLOCK_TIMEOUT_SECS: u64 = 120;
pub const PONG_TIMEOUT_SECS: u64 = 60;
pub const RECONNECT_BACKOFF_SECS: [u64; 7] = [1, 2, 4, 8, 16, 32, 60];

pub const GETHEADERS_VERSION: u32 = PROTO_VERSION as u32;

pub type BlockHash = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeerId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedHeader {
    pub height: u32,
    pub hash: BlockHash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvVector {
    pub inv_type: u32,
    pub hash: BlockHash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocatorError {
    Empty,
    TooManyHashes,
    MissingHeader { height: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderLocator {
    hashes: Vec<BlockHash>,
}

impl HeaderLocator {
    pub fn new(hashes: Vec<BlockHash>) -> Result<Self, LocatorError> {
        if hashes.is_empty() {
            return Err(LocatorError::Empty);
        }
        if hashes.len() > MAX_LOCATOR_HASHES {
            return Err(LocatorError::TooManyHashes);
        }
        Ok(Self { hashes })
    }

    /// Builds a Core v31.0 block locator from `tip_height` to genesis (height 0):
    /// 10 single-step entries, then doubling steps, always ending at genesis.
    pub fn build<F>(tip_height: u32, mut hash_at: F) -> Result<Self, LocatorError>
    where
        F: FnMut(u32) -> Option<BlockHash>,
    {
        let mut hashes = Vec::new();
        let mut height = tip_height;
        let mut step: u32 = 1;
        for _ in 0..MAX_LOCATOR_HASHES {
            let Some(hash) = hash_at(height) else {
                return Err(LocatorError::MissingHeader { height });
            };
            hashes.push(hash);
            if height == 0 {
                return Ok(Self { hashes });
            }
            height = height.saturating_sub(step);
            if hashes.len() > 10 {
                step = step.saturating_mul(2);
            }
        }
        Err(LocatorError::TooManyHashes)
    }

    pub fn hashes(&self) -> &[BlockHash] {
        &self.hashes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub network: Network,
    pub online: bool,
    pub ibd: bool,
    pub local_services: u64,
    pub serve_fixture_enabled: bool,
    pub retained_window_ok: bool,
    pub host_ok: bool,
    pub sendheaders_permitted: bool,
    pub max_target_window: usize,
}

impl SchedulerConfig {
    /// Offline-by-default outbound block-only profile (`R-NET-SYNC-16`).
    pub const fn new(network: Network) -> Self {
        Self {
            network,
            online: false,
            ibd: true,
            local_services: NODE_NONE,
            serve_fixture_enabled: false,
            retained_window_ok: false,
            host_ok: true,
            sendheaders_permitted: false,
            max_target_window: MAX_TARGET_WINDOW,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncError {
    InvalidConfig,
    DuplicatePeer,
    PeerLimitExceeded,
    Connect(ConnectError),
    SessionIdExhausted,
    ClockOverflow,
    ReceiveCapExceeded,
    TargetWindowExceeded,
    NonContiguousHeaders,
    DuplicateHeader,
    UnknownReservation,
    ConsumerCountOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    Fatal(FatalError),
    PongTimeout,
    HeadersTimeout,
    InvalidHeaders,
    OversizeHeaders,
    OversizeInv,
    TransportClosed,
    HostRequested,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboundAction {
    SendVersion {
        peer_id: PeerId,
        session_id: SessionId,
        version: OutboundVersion,
    },
    SendVerack {
        peer_id: PeerId,
        session_id: SessionId,
    },
    SendSendHeaders {
        peer_id: PeerId,
        session_id: SessionId,
    },
    SendPing {
        peer_id: PeerId,
        session_id: SessionId,
        nonce: Option<u64>,
    },
    SendPong {
        peer_id: PeerId,
        session_id: SessionId,
        nonce: u64,
    },
    SendGetHeaders {
        peer_id: PeerId,
        session_id: SessionId,
        version: u32,
        locator: HeaderLocator,
        hash_stop: BlockHash,
    },
    SendGetData {
        peer_id: PeerId,
        session_id: SessionId,
        items: Vec<InvVector>,
    },
    Disconnect {
        peer_id: PeerId,
        session_id: SessionId,
        reason: DisconnectReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedBody {
    pub height: u32,
    pub hash: BlockHash,
    pub actual_len: u32,
    pub tokens: Vec<Token>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockIgnoreReason {
    StaleOrNotReady,
    UnrequestedOrStale,
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockReceipt {
    Accepted {
        freed_slack: u32,
        ordered_ready: Vec<OrderedBody>,
    },
    Ignored(BlockIgnoreReason),
    RejectedTooShort,
    Disconnected {
        action: OutboundAction,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvReceipt {
    TriggerGetHeaders { announced_blocks: usize },
    Ignored,
    Disconnected { action: OutboundAction },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderAdmission {
    Connected {
        locator: HeaderLocator,
        above_min_work: bool,
    },
    /// A validated batch whose continuation waits for body processing.
    Deferred,
    UnknownParent(HeaderLocator),
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    NotFound,
    DecrementedConsumers {
        remaining_consumers: u32,
    },
    Cancelled {
        freed_bytes: u32,
        ordered_ready: Vec<OrderedBody>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickEvent {
    HeadersTimedOut {
        peer_id: PeerId,
        session_id: SessionId,
    },
    BlockTimedOut {
        peer_id: PeerId,
        session_id: SessionId,
        hash: BlockHash,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickOutput {
    pub actions: Vec<OutboundAction>,
    pub events: Vec<TickEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingPing {
    nonce: u64,
    deadline: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PeerEntry {
    id: PeerId,
    session: Session,
    session_id: Option<SessionId>,
    local_nonce: Option<u64>,
    in_flight: u8,
    idle_deadline: u64,
    pending_ping: Option<PendingPing>,
    pending_headers: Option<u64>,
    sent_sendheaders: bool,
    needs_headers_sync: bool,
    backoff_failures: u8,
    retry_at: u64,
    last_disconnect: Option<DisconnectReason>,
}

impl PeerEntry {
    const fn new(id: PeerId) -> Self {
        Self {
            id,
            session: Session::new(),
            session_id: None,
            local_nonce: None,
            in_flight: 0,
            idle_deadline: 0,
            pending_ping: None,
            pending_headers: None,
            sent_sendheaders: false,
            needs_headers_sync: false,
            backoff_failures: 0,
            retry_at: 0,
            last_disconnect: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetState {
    Pending {
        avoid_peer: Option<PeerId>,
    },
    InFlight {
        peer_id: PeerId,
        session_id: SessionId,
        deadline: u64,
        reserved_bytes: u32,
    },
    Received {
        actual_len: u32,
        origin: SessionId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TargetEntry {
    height: u32,
    hash: BlockHash,
    state: TargetState,
    consumers: u32,
}

impl TargetEntry {
    fn pending(h: &ValidatedHeader) -> Self {
        Self {
            height: h.height,
            hash: h.hash,
            state: TargetState::Pending { avoid_peer: None },
            consumers: 1,
        }
    }
}

enum BlockRejection {
    Short,
    Ignore(BlockIgnoreReason),
    Disconnect(usize, DisconnectReason),
    Expired { target: usize, reserved: u32 },
}

#[derive(Debug)]
pub struct SyncScheduler {
    config: SchedulerConfig,
    recent_header_tip: Option<u32>,
    peers: Vec<PeerEntry>,
    targets: VecDeque<TargetEntry>,
    transfers: Transfers,
    queued_bytes: u32,
    control_bytes: u32,
    next_session_id: u64,
    next_ping_nonce: u64,
    block_rr_cursor: usize,
    headers_rr_cursor: usize,
    last_headers_timeout_peer: Option<PeerId>,
}

impl SyncScheduler {
    pub fn new(config: SchedulerConfig) -> Result<Self, SyncError> {
        if config.max_target_window == 0 || config.max_target_window > MAX_TARGET_WINDOW {
            return Err(SyncError::InvalidConfig);
        }
        Ok(Self {
            config,
            recent_header_tip: None,
            peers: Vec::new(),
            targets: VecDeque::new(),
            transfers: Transfers::new(),
            queued_bytes: 0,
            control_bytes: 0,
            next_session_id: 1,
            next_ping_nonce: 1,
            block_rr_cursor: 0,
            headers_rr_cursor: 0,
            last_headers_timeout_peer: None,
        })
    }

    pub const fn config(&self) -> SchedulerConfig {
        self.config
    }

    pub fn set_online(&mut self, online: bool) {
        self.config.online = online;
    }

    pub fn set_ibd(&mut self, ibd: bool) {
        self.config.ibd = ibd;
    }

    /// Supply only a locally verified recent header tip. Clear it when stale.
    pub fn set_recent_header_tip(&mut self, tip: Option<u32>) {
        self.recent_header_tip = tip;
    }

    /// Accounts for host framing/control buffers inside the 512 MiB global cap.
    pub fn set_control_bytes(&mut self, bytes: u32) -> Result<(), SyncError> {
        if !reservation::capacity(self.body_reserved_bytes(), bytes) {
            return Err(SyncError::ReceiveCapExceeded);
        }
        self.control_bytes = bytes;
        Ok(())
    }

    pub fn open_session_count(&self) -> u8 {
        let count = self
            .peers
            .iter()
            .filter(|p| {
                matches!(
                    p.session.phase(),
                    Phase::WaitVer | Phase::WaitAck | Phase::Ready
                )
            })
            .count();
        u8::try_from(count).unwrap_or(u8::MAX)
    }

    pub fn body_reserved_bytes(&self) -> u32 {
        self.queued_bytes + self.transfers.charged()
    }

    pub const fn control_bytes(&self) -> u32 {
        self.control_bytes
    }

    pub fn effective_reserved_bytes(&self) -> u32 {
        let control = self.control_bytes.max(CONTROL_RESERVE_BYTES);
        self.body_reserved_bytes().saturating_add(control)
    }

    pub fn peer_in_flight(&self, peer_id: PeerId) -> Option<u8> {
        self.peers
            .iter()
            .find(|p| p.id == peer_id)
            .map(|p| p.in_flight)
    }

    pub fn peer_retry_at(&self, peer_id: PeerId) -> Option<u64> {
        self.peers
            .iter()
            .find(|p| p.id == peer_id)
            .map(|p| p.retry_at)
    }

    pub fn peer_phase(&self, peer_id: PeerId) -> Option<Phase> {
        self.peers
            .iter()
            .find(|p| p.id == peer_id)
            .map(|p| p.session.phase())
    }

    pub fn peer_session_id(&self, peer_id: PeerId) -> Option<SessionId> {
        self.peers
            .iter()
            .find(|p| p.id == peer_id)
            .and_then(|p| p.session_id)
    }

    pub fn peer_session(&self, peer_id: PeerId) -> Option<&Session> {
        self.peers
            .iter()
            .find(|p| p.id == peer_id)
            .map(|p| &p.session)
    }

    pub fn pending_target_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|t| matches!(t.state, TargetState::Pending { .. }))
            .count()
    }

    pub fn in_flight_target_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|t| matches!(t.state, TargetState::InFlight { .. }))
            .count()
    }

    pub fn retained_body_count(&self) -> usize {
        let in_window = self
            .targets
            .iter()
            .filter(|t| matches!(t.state, TargetState::Received { .. }))
            .count();
        in_window + self.transfers.active_bodies()
    }

    pub fn add_peer(&mut self, peer_id: PeerId) -> Result<(), SyncError> {
        if self.peers.iter().any(|p| p.id == peer_id) {
            return Err(SyncError::DuplicatePeer);
        }
        if self.peers.len() >= MAX_CONFIGURED_PEERS {
            return Err(SyncError::PeerLimitExceeded);
        }
        self.peers.push(PeerEntry::new(peer_id));
        Ok(())
    }

    pub fn remove_peer(&mut self, peer_id: PeerId, now: u64) -> Option<OutboundAction> {
        let idx = self.peers.iter().position(|p| p.id == peer_id)?;
        let action = self
            .peers
            .get(idx)
            .and_then(|p| p.session_id)
            .map(|sid| self.finish_disconnect(idx, sid, DisconnectReason::HostRequested, now));
        self.peers.remove(idx);
        if self.peers.is_empty() {
            self.block_rr_cursor = 0;
            self.headers_rr_cursor = 0;
        } else {
            self.block_rr_cursor %= self.peers.len();
            self.headers_rr_cursor %= self.peers.len();
        }
        if self.last_headers_timeout_peer == Some(peer_id) {
            self.last_headers_timeout_peer = None;
        }
        action
    }

    /// Returns configured idle peers whose backoff expired, capped to remaining session slots.
    pub fn peers_ready_to_connect(&self, now: u64) -> Vec<PeerId> {
        if !self.config.online {
            return Vec::new();
        }
        let open = self.open_session_count();
        let Some(headroom) = MAX_SESSIONS.checked_sub(open) else {
            return Vec::new();
        };
        self.peers
            .iter()
            .filter(|p| {
                matches!(p.session.phase(), Phase::Idle | Phase::Closed) && now >= p.retry_at
            })
            .take(usize::from(headroom))
            .map(|p| p.id)
            .collect()
    }

    pub fn connect_peer(
        &mut self,
        peer_id: PeerId,
        now: u64,
        wall_time: i64,
        local_nonce: u64,
    ) -> Result<OutboundAction, SyncError> {
        let Some(idx) = self.peers.iter().position(|p| p.id == peer_id) else {
            return Err(SyncError::Connect(ConnectError::Unconfigured));
        };
        let next_sid = self
            .next_session_id
            .checked_add(1)
            .ok_or(SyncError::SessionIdExhausted)?;
        let open_sessions = self.open_session_count();
        let retry_at = self.peers.get(idx).map_or(0, |p| p.retry_at);
        let caps = LocalCapabilities {
            network: self.config.network,
            online: self.config.online,
            configured_peer: true,
            ibd: self.config.ibd,
            local_services: self.config.local_services,
            serve_fixture_enabled: self.config.serve_fixture_enabled,
            retained_window_ok: self.config.retained_window_ok,
            host_ok: self.config.host_ok,
            open_sessions,
            retry_at,
        };
        let Some(peer) = self.peers.get_mut(idx) else {
            return Err(SyncError::Connect(ConnectError::Unconfigured));
        };
        let version = peer
            .session
            .connect(caps, now, wall_time, local_nonce)
            .map_err(SyncError::Connect)?;
        let session_id = SessionId(self.next_session_id);
        self.next_session_id = next_sid;
        peer.session_id = Some(session_id);
        peer.local_nonce = Some(local_nonce);
        peer.in_flight = 0;
        peer.idle_deadline = 0;
        peer.pending_ping = None;
        peer.pending_headers = None;
        peer.sent_sendheaders = false;
        peer.needs_headers_sync = false;
        Ok(OutboundAction::SendVersion {
            peer_id,
            session_id,
            version,
        })
    }

    pub fn disconnect_peer(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        reason: DisconnectReason,
        now: u64,
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        Some(self.finish_disconnect(idx, session_id, reason, now))
    }

    pub fn on_frame_header(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        header: FrameHeader,
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let action = self
            .peers
            .get_mut(idx)?
            .session
            .on_frame_header(now, header);
        match action {
            Action::Disconnect(err) => {
                Some(self.finish_disconnect(idx, session_id, DisconnectReason::Fatal(err), now))
            }
            _ => None,
        }
    }

    pub fn on_bad_checksum(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let action = self.peers.get_mut(idx)?.session.on_bad_checksum(now);
        match action {
            Action::Disconnect(err) => {
                Some(self.finish_disconnect(idx, session_id, DisconnectReason::Fatal(err), now))
            }
            _ => None,
        }
    }

    pub fn on_version_payload(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        payload: &[u8],
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let phase = self.peers.get(idx)?.session.phase();
        let msg = match decode_version(payload) {
            Ok(decoded) => {
                if phase == Phase::WaitVer {
                    let tick_action = self.peers.get_mut(idx)?.session.on_tick(now);
                    if let Action::Disconnect(err) = tick_action {
                        return Some(self.finish_disconnect(
                            idx,
                            session_id,
                            DisconnectReason::Fatal(err),
                            now,
                        ));
                    }
                    let pv = decoded.peer;
                    if pv.user_agent_len <= MAX_USER_AGENT_LEN
                        && pv.version >= MIN_PEER_PROTO_VERSION
                        && let Some(nonce) = pv.nonce
                        && self.matches_other_active_nonce(idx, nonce)
                    {
                        return Some(self.finish_disconnect(
                            idx,
                            session_id,
                            DisconnectReason::Fatal(FatalError::SelfNonce),
                            now,
                        ));
                    }
                }
                InboundMessage::Version(decoded.peer)
            }
            Err(_) => InboundMessage::MalformedVersion,
        };
        let action = self.peers.get_mut(idx)?.session.on_message(now, msg);
        match action {
            Action::SendVerack => Some(OutboundAction::SendVerack {
                peer_id,
                session_id,
            }),
            Action::Disconnect(err) => {
                Some(self.finish_disconnect(idx, session_id, DisconnectReason::Fatal(err), now))
            }
            _ => None,
        }
    }

    pub fn on_verack_payload(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        payload: &[u8],
        locator: HeaderLocator,
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let payload_len = match decode_verack(payload) {
            Ok(()) => 0,
            Err(_) => payload.len().max(1),
        };
        let peer = self.peers.get_mut(idx)?;
        match peer
            .session
            .on_message(now, InboundMessage::Verack { payload_len })
        {
            Action::HandshakeReady => {
                peer.idle_deadline = peer.session.as_ready()?.idle_deadline();
                self.issue_headers(idx, locator, [0; 32], now)
            }
            Action::Disconnect(err) => {
                Some(self.finish_disconnect(idx, session_id, DisconnectReason::Fatal(err), now))
            }
            _ => None,
        }
    }

    pub fn on_deferred_or_unknown(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        msg: InboundMessage,
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let action = self.peers.get_mut(idx)?.session.on_message(now, msg);
        match action {
            Action::Disconnect(err) => {
                Some(self.finish_disconnect(idx, session_id, DisconnectReason::Fatal(err), now))
            }
            _ => None,
        }
    }

    pub fn on_ping_payload(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        payload: &[u8],
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let negotiated = self
            .peers
            .get(idx)?
            .session
            .as_ready()?
            .negotiated_version();
        let decoded = decode_ping(payload, negotiated).ok()?;
        if let Some(peer) = self.peers.get_mut(idx) {
            peer.idle_deadline = now.saturating_add(IDLE_PING_SECS);
        }
        decoded.map(|nonce| OutboundAction::SendPong {
            peer_id,
            session_id,
            nonce,
        })
    }

    pub fn on_pong_payload(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        payload: &[u8],
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        if !self.peers.get(idx)?.session.is_ready() {
            return None;
        }
        let Ok(nonce) = decode_pong(payload) else {
            return None;
        };
        if let Some(peer) = self.peers.get_mut(idx)
            && peer.pending_ping.is_some_and(|pp| pp.nonce == nonce)
        {
            peer.pending_ping = None;
            peer.idle_deadline = now.saturating_add(IDLE_PING_SECS);
        }
        None
    }

    /// Processes inbound `inv`; only `MSG_BLOCK` triggers `getheaders` (never blind `getdata`).
    pub fn on_inv(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        items: &[InvVector],
    ) -> InvReceipt {
        let Some(idx) = self.active_peer_index(peer_id, session_id) else {
            return InvReceipt::Ignored;
        };
        if let Some(action) = self.check_timeouts(idx, now) {
            return InvReceipt::Disconnected { action };
        }
        if !self.peers.get(idx).is_some_and(|p| p.session.is_ready()) {
            return InvReceipt::Ignored;
        }
        if items.len() > MAX_INV_SZ {
            let action =
                self.finish_disconnect(idx, session_id, DisconnectReason::OversizeInv, now);
            return InvReceipt::Disconnected { action };
        }
        let announced_blocks = items.iter().filter(|v| v.inv_type == MSG_BLOCK).count();
        if let Some(peer) = self.peers.get_mut(idx) {
            peer.idle_deadline = now.saturating_add(IDLE_PING_SECS);
            if announced_blocks > 0 && peer.pending_headers.is_none() && !peer.needs_headers_sync {
                peer.needs_headers_sync = true;
                return InvReceipt::TriggerGetHeaders { announced_blocks };
            }
        }
        InvReceipt::Ignored
    }

    /// Schedules one outbound `getheaders` on an available ready peer (30 s deadline).
    pub fn request_headers(
        &mut self,
        locator: HeaderLocator,
        hash_stop: BlockHash,
        now: u64,
    ) -> Option<OutboundAction> {
        let idx = self.pick_peer_for_headers()?;
        self.issue_headers(idx, locator, hash_stop, now)
    }

    fn issue_headers(
        &mut self,
        idx: usize,
        locator: HeaderLocator,
        hash_stop: BlockHash,
        now: u64,
    ) -> Option<OutboundAction> {
        let peer = self.peers.get_mut(idx)?;
        let session_id = peer.session_id?;
        let Some(deadline) = now.checked_add(HEADERS_TIMEOUT_SECS) else {
            return Some(self.finish_disconnect(
                idx,
                session_id,
                DisconnectReason::Fatal(FatalError::ClockOverflow),
                now,
            ));
        };
        peer.pending_headers = Some(deadline);
        peer.needs_headers_sync = false;
        Some(OutboundAction::SendGetHeaders {
            peer_id: peer.id,
            session_id,
            version: GETHEADERS_VERSION,
            locator,
            hash_stop,
        })
    }

    /// The caller derives the next locator and work threshold from local validation.
    pub fn on_headers_payload(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        payload: &[u8],
        validate: impl FnOnce(&[[u8; 80]]) -> HeaderAdmission,
    ) -> Option<OutboundAction> {
        let idx = self.active_peer_index(peer_id, session_id)?;
        if let Some(action) = self.check_timeouts(idx, now) {
            return Some(action);
        }
        let peer = self.peers.get_mut(idx)?;
        let ready = peer.session.as_ready()?;
        let headers = match crate::packets::decode_headers(payload) {
            Ok(h) => h,
            Err(e) => {
                let reason = match e {
                    crate::packets::PacketError::CompactSize(
                        subcoin_primitives::compact::CompactSizeError::LimitExceeded,
                    ) => DisconnectReason::OversizeHeaders,
                    _ => DisconnectReason::InvalidHeaders,
                };
                return Some(self.finish_disconnect(idx, session_id, reason, now));
            }
        };
        peer.idle_deadline = now.saturating_add(IDLE_PING_SECS);
        peer.pending_headers = None;
        if headers.is_empty() {
            return None;
        }
        match validate(&headers) {
            HeaderAdmission::Invalid => {
                Some(self.finish_disconnect(idx, session_id, DisconnectReason::InvalidHeaders, now))
            }
            HeaderAdmission::UnknownParent(locator) => {
                self.issue_headers(idx, locator, [0; 32], now)
            }
            accepted @ (HeaderAdmission::Deferred | HeaderAdmission::Connected { .. }) => {
                peer.backoff_failures = 0;
                peer.retry_at = 0;
                let HeaderAdmission::Connected {
                    locator,
                    above_min_work,
                } = accepted
                else {
                    return None;
                };
                if headers.len() == MAX_HEADERS_RESULTS {
                    self.issue_headers(idx, locator, [0; 32], now)
                } else if announce_headers(
                    ready.negotiated_version(),
                    above_min_work,
                    self.config.sendheaders_permitted,
                    peer.sent_sendheaders,
                ) == SendHeadersDecision::Send
                {
                    peer.sent_sendheaders = true;
                    Some(OutboundAction::SendSendHeaders {
                        peer_id,
                        session_id,
                    })
                } else {
                    None
                }
            }
        }
    }

    /// Appends consecutive externally validated headers to the active target window.
    pub fn enqueue_validated_headers(
        &mut self,
        headers: &[ValidatedHeader],
    ) -> Result<usize, SyncError> {
        if headers.is_empty() {
            return Ok(0);
        }
        let new_len = self
            .targets
            .len()
            .checked_add(headers.len())
            .ok_or(SyncError::TargetWindowExceeded)?;
        if new_len > self.config.max_target_window {
            return Err(SyncError::TargetWindowExceeded);
        }
        if let Some(back) = self.targets.back()
            && let Some(first) = headers.first()
            && back.height.checked_add(1) != Some(first.height)
        {
            return Err(SyncError::NonContiguousHeaders);
        }
        for pair in headers.windows(2) {
            if pair[0].height.checked_add(1) != Some(pair[1].height) {
                return Err(SyncError::NonContiguousHeaders);
            }
        }
        let mut seen: BTreeSet<BlockHash> = self.targets.iter().map(|t| t.hash).collect();
        for h in headers {
            if !seen.insert(h.hash) {
                return Err(SyncError::DuplicateHeader);
            }
        }
        self.targets
            .extend(headers.iter().map(TargetEntry::pending));
        Ok(headers.len())
    }

    /// Atomically replaces the target window with chainstate's authenticated candidate segment.
    /// Preserves matching work, retires abandoned in-flight requests, and retains detached
    /// delivered bodies until their consumers release them.
    pub fn replace_candidate_window(
        &mut self,
        headers: &[ValidatedHeader],
    ) -> Result<Vec<OrderedBody>, SyncError> {
        if headers.len() > self.config.max_target_window {
            return Err(SyncError::TargetWindowExceeded);
        }
        for pair in headers.windows(2) {
            if pair[0].height.checked_add(1) != Some(pair[1].height) {
                return Err(SyncError::NonContiguousHeaders);
            }
        }
        let mut new_map = BTreeMap::new();
        for h in headers {
            if new_map.insert(h.hash, h.height).is_some() {
                return Err(SyncError::DuplicateHeader);
            }
        }
        let old_targets = core::mem::take(&mut self.targets);
        let mut kept = BTreeMap::new();
        for entry in old_targets {
            if new_map.get(&entry.hash) == Some(&entry.height) {
                kept.insert(entry.hash, entry);
            } else {
                match entry.state {
                    TargetState::Pending { .. } => {}
                    TargetState::InFlight {
                        peer_id,
                        session_id,
                        reserved_bytes,
                        ..
                    } => {
                        self.release_in_flight_slot(peer_id, session_id, reserved_bytes);
                    }
                    TargetState::Received { actual_len, .. } => self.queued_bytes -= actual_len,
                }
            }
        }
        for h in headers {
            self.targets.push_back(
                kept.remove(&h.hash)
                    .unwrap_or_else(|| TargetEntry::pending(h)),
            );
        }
        Ok(self.drain_or_defer())
    }

    /// Joins an additional consumer onto an existing reservation without double-counting (`R-NET-SYNC-07`).
    pub fn join_block(&mut self, hash: BlockHash) -> Result<u32, SyncError> {
        let entry = self
            .targets
            .iter_mut()
            .find(|t| t.hash == hash)
            .ok_or(SyncError::UnknownReservation)?;
        if entry.consumers as usize >= MAX_CONSUMERS_PER_BODY {
            return Err(SyncError::ConsumerCountOverflow);
        }
        entry.consumers += 1;
        Ok(entry.consumers)
    }

    /// Schedules pending validated header targets across diverse ready peers using `MSG_WITNESS_BLOCK`.
    /// Reserves `MAX_PROTOCOL_MESSAGE_LENGTH` bytes and one slot per request; backpressure defers work
    /// without releasing any live reservations.
    pub fn schedule_blocks(&mut self, now: u64) -> Result<Vec<OutboundAction>, SyncError> {
        let mut batches: BTreeMap<(PeerId, SessionId), Vec<InvVector>> = BTreeMap::new();
        for t_idx in 0..self.targets.len() {
            let Some(TargetEntry {
                hash,
                height,
                state: TargetState::Pending { avoid_peer },
                ..
            }) = self.targets.get(t_idx).copied()
            else {
                continue;
            };
            if !self.can_reserve_block() {
                break;
            }
            let Some(p_idx) = self.pick_peer_for_block(avoid_peer, height) else {
                break;
            };
            let deadline = now
                .checked_add(BLOCK_TIMEOUT_SECS)
                .ok_or(SyncError::ClockOverflow)?;
            let new_reserved = self
                .queued_bytes
                .checked_add(MAX_PROTOCOL_MESSAGE_LENGTH)
                .ok_or(SyncError::ReceiveCapExceeded)?;
            let Some((peer_id, session_id)) = self.peers.get_mut(p_idx).and_then(|peer| {
                let sid = peer.session_id?;
                peer.in_flight = peer.in_flight.checked_add(1)?;
                Some((peer.id, sid))
            }) else {
                continue;
            };
            self.queued_bytes = new_reserved;
            if let Some(target) = self.targets.get_mut(t_idx) {
                target.state = TargetState::InFlight {
                    peer_id,
                    session_id,
                    deadline,
                    reserved_bytes: MAX_PROTOCOL_MESSAGE_LENGTH,
                };
            }
            batches
                .entry((peer_id, session_id))
                .or_default()
                .push(InvVector {
                    inv_type: MSG_WITNESS_BLOCK,
                    hash,
                });
        }

        let mut actions = Vec::new();
        for ((peer_id, session_id), items) in batches {
            for chunk in items.chunks(MAX_GETDATA_SZ) {
                if !chunk.is_empty() {
                    actions.push(OutboundAction::SendGetData {
                        peer_id,
                        session_id,
                        items: chunk.to_vec(),
                    });
                }
            }
        }
        Ok(actions)
    }

    /// Prefix matching may borrow only this session's existing reservation. Recheck on completion.
    pub fn lookup_block_reservation(
        &self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        hash: BlockHash,
        len: u32,
    ) -> Option<Reservation<SessionId>> {
        let (_, _, reserved) = self
            .match_in_flight_block(peer_id, session_id, now, hash, len)
            .ok()?;
        Some(Reservation {
            reserved_bytes: reserved as usize,
            meta: session_id,
        })
    }

    fn match_in_flight_block(
        &self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        hash: BlockHash,
        len: u32,
    ) -> Result<(usize, usize, u32), BlockRejection> {
        use BlockRejection::{Disconnect, Expired, Ignore, Short};
        if len < MIN_BLOCK_LEN {
            return Err(Short);
        }
        let peer = self
            .active_peer_index(peer_id, session_id)
            .ok_or(Ignore(BlockIgnoreReason::StaleOrNotReady))?;
        if len > MAX_PROTOCOL_MESSAGE_LENGTH {
            return Err(Disconnect(
                peer,
                DisconnectReason::Fatal(FatalError::Oversize02),
            ));
        }
        if let Some(reason) = self.peer_timeout_reason(peer, now) {
            return Err(Disconnect(peer, reason));
        }
        if !self.peers[peer].session.is_ready() {
            return Err(Ignore(BlockIgnoreReason::StaleOrNotReady));
        }
        let (target, entry) = self
            .targets
            .iter()
            .enumerate()
            .find(|(_, t)| t.hash == hash)
            .ok_or(Ignore(BlockIgnoreReason::UnrequestedOrStale))?;
        let TargetState::InFlight {
            peer_id: req_peer,
            session_id: req_session,
            deadline,
            reserved_bytes,
        } = entry.state
        else {
            return Err(Ignore(BlockIgnoreReason::UnrequestedOrStale));
        };
        if req_peer != peer_id || req_session != session_id || len > reserved_bytes {
            return Err(Ignore(BlockIgnoreReason::UnrequestedOrStale));
        }
        if now >= deadline {
            return Err(Expired {
                target,
                reserved: reserved_bytes,
            });
        }
        Ok((peer, target, reserved_bytes))
    }

    /// Matches an inbound `block` using the host's locally computed `SHA256d(header_80B)` (`R-NET-SYNC-12`).
    /// Frees slot and slack (`4_000_000 - actual_len`) on match; ignores stale/unrequested frames without
    /// releasing any active reservation.
    pub fn on_block_received(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        now: u64,
        actual_hash: BlockHash,
        actual_len: u32,
    ) -> BlockReceipt {
        let (p_idx, t_idx, reserved) =
            match self.match_in_flight_block(peer_id, session_id, now, actual_hash, actual_len) {
                Ok(matched) => matched,
                Err(BlockRejection::Short) => return BlockReceipt::RejectedTooShort,
                Err(BlockRejection::Ignore(reason)) => return BlockReceipt::Ignored(reason),
                Err(BlockRejection::Disconnect(peer, reason)) => {
                    return BlockReceipt::Disconnected {
                        action: self.finish_disconnect(peer, session_id, reason, now),
                    };
                }
                Err(BlockRejection::Expired { target, reserved }) => {
                    self.release_in_flight_slot(peer_id, session_id, reserved);
                    self.targets[target].state = TargetState::Pending {
                        avoid_peer: Some(peer_id),
                    };
                    return BlockReceipt::Ignored(BlockIgnoreReason::TimedOut);
                }
            };
        let slack = reserved - actual_len;
        self.queued_bytes -= slack;
        if let Some(peer) = self.peers.get_mut(p_idx) {
            peer.in_flight = peer.in_flight.saturating_sub(1);
            peer.backoff_failures = 0;
            peer.retry_at = 0;
            peer.idle_deadline = now.saturating_add(IDLE_PING_SECS);
        }
        if let Some(target) = self.targets.get_mut(t_idx) {
            target.state = TargetState::Received {
                actual_len,
                origin: session_id,
            };
        }
        let ordered_ready = self.drain_or_defer();
        BlockReceipt::Accepted {
            freed_slack: slack,
            ordered_ready,
        }
    }

    /// Refreshes a ready peer's idle-ping deadline after validated streaming activity
    /// without clearing any already-outstanding `pending_ping` deadline.
    pub fn record_peer_activity(&mut self, peer_id: PeerId, session_id: SessionId, now: u64) {
        if let Some(p_idx) = self.active_peer_index(peer_id, session_id)
            && let Some(peer) = self.peers.get_mut(p_idx)
            && peer.session.is_ready()
        {
            peer.idle_deadline = now.saturating_add(IDLE_PING_SECS);
        }
    }

    /// True iff `peer_id` is `Ready` and passes the verified witness/history eligibility
    /// predicate (`crate::budget::eligible`) for block `height`.
    pub fn is_peer_witness_eligible(&self, peer_id: PeerId, height: u32) -> bool {
        let Some(peer) = self.peers.iter().find(|p| p.id == peer_id) else {
            return false;
        };
        let Some(ready) = peer.session.as_ready() else {
            return false;
        };
        let services = ready.peer_services();
        crate::budget::eligible(
            witness_request(services, true, true)
                == WitnessRequestDecision::RequestInvType(MSG_WITNESS_BLOCK),
            services & NODE_NETWORK != 0,
            services & NODE_NETWORK_LIMITED != 0,
            self.config.ibd,
            self.recent_header_tip,
            height,
        )
    }

    /// One token per consumer. The last matching release frees the shared payload.
    pub fn release_body(&mut self, token: Token, bytes: u32) -> ReleaseOutcome {
        self.transfers.release(token, bytes)
    }

    /// Cancels one consumer's claim on a tracked target; when the last consumer cancels,
    /// retires any in-flight slot and frees its bytes once without rescheduling.
    pub fn cancel_target(&mut self, hash: BlockHash) -> CancelOutcome {
        if let Some(t_idx) = self.targets.iter().position(|t| t.hash == hash) {
            let Some(entry) = self.targets.get_mut(t_idx) else {
                return CancelOutcome::NotFound;
            };
            if entry.consumers > 1 {
                entry.consumers -= 1;
                return CancelOutcome::DecrementedConsumers {
                    remaining_consumers: entry.consumers,
                };
            }
            let state = entry.state;
            let freed_bytes = match state {
                TargetState::Pending { .. } => 0,
                TargetState::InFlight {
                    peer_id,
                    session_id,
                    reserved_bytes,
                    ..
                } => {
                    self.release_in_flight_slot(peer_id, session_id, reserved_bytes);
                    reserved_bytes
                }
                TargetState::Received { actual_len, .. } => {
                    self.queued_bytes -= actual_len;
                    actual_len
                }
            };
            self.targets.remove(t_idx);
            let ordered_ready = self.drain_or_defer();
            return CancelOutcome::Cancelled {
                freed_bytes,
                ordered_ready,
            };
        }

        CancelOutcome::NotFound
    }

    /// Evaluates handshake, idle ping, pong, header, and block deadlines at monotonic `now`.
    pub fn on_tick(&mut self, now: u64) -> TickOutput {
        let mut actions = Vec::new();
        let mut events = Vec::new();

        for idx in 0..self.peers.len() {
            let Some((peer_id, session_id)) = self
                .peers
                .get(idx)
                .and_then(|p| p.session_id.map(|sid| (p.id, sid)))
            else {
                continue;
            };
            let hs_action = match self.peers.get_mut(idx) {
                Some(peer) => peer.session.on_tick(now),
                None => continue,
            };
            if let Action::Disconnect(err) = hs_action {
                actions.push(self.finish_disconnect(
                    idx,
                    session_id,
                    DisconnectReason::Fatal(err),
                    now,
                ));
                continue;
            }
            let Some((supports_bip31, idle_deadline, pending_ping)) =
                self.peers.get(idx).and_then(|p| {
                    let ready = p.session.as_ready()?;
                    Some((ready.supports_bip31(), p.idle_deadline, p.pending_ping))
                })
            else {
                continue;
            };

            if let Some(action) = self.check_timeouts(idx, now) {
                if matches!(
                    action,
                    OutboundAction::Disconnect {
                        reason: DisconnectReason::HeadersTimeout,
                        ..
                    }
                ) {
                    events.push(TickEvent::HeadersTimedOut {
                        peer_id,
                        session_id,
                    });
                }
                actions.push(action);
                continue;
            }
            if pending_ping.is_none() && now >= idle_deadline {
                if supports_bip31 {
                    match now.checked_add(PONG_TIMEOUT_SECS) {
                        Some(pong_deadline) => {
                            let nonce = self.allocate_ping_nonce();
                            if let Some(peer) = self.peers.get_mut(idx) {
                                peer.pending_ping = Some(PendingPing {
                                    nonce,
                                    deadline: pong_deadline,
                                });
                            }
                            actions.push(OutboundAction::SendPing {
                                peer_id,
                                session_id,
                                nonce: Some(nonce),
                            });
                        }
                        None => {
                            actions.push(self.finish_disconnect(
                                idx,
                                session_id,
                                DisconnectReason::Fatal(FatalError::ClockOverflow),
                                now,
                            ));
                            continue;
                        }
                    }
                } else {
                    match now.checked_add(IDLE_PING_SECS) {
                        Some(next_idle) => {
                            if let Some(peer) = self.peers.get_mut(idx) {
                                peer.idle_deadline = next_idle;
                            }
                            actions.push(OutboundAction::SendPing {
                                peer_id,
                                session_id,
                                nonce: None,
                            });
                        }
                        None => {
                            actions.push(self.finish_disconnect(
                                idx,
                                session_id,
                                DisconnectReason::Fatal(FatalError::ClockOverflow),
                                now,
                            ));
                            continue;
                        }
                    }
                }
            }
        }

        for t_idx in 0..self.targets.len() {
            let Some((hash, peer_id, session_id, deadline, reserved_bytes)) =
                self.targets.get(t_idx).and_then(|t| match t.state {
                    TargetState::InFlight {
                        peer_id,
                        session_id,
                        deadline,
                        reserved_bytes,
                    } => Some((t.hash, peer_id, session_id, deadline, reserved_bytes)),
                    _ => None,
                })
            else {
                continue;
            };
            if now >= deadline {
                self.release_in_flight_slot(peer_id, session_id, reserved_bytes);
                if let Some(target) = self.targets.get_mut(t_idx) {
                    target.state = TargetState::Pending {
                        avoid_peer: Some(peer_id),
                    };
                }
                events.push(TickEvent::BlockTimedOut {
                    peer_id,
                    session_id,
                    hash,
                });
            }
        }

        TickOutput { actions, events }
    }

    fn active_peer_index(&self, peer_id: PeerId, session_id: SessionId) -> Option<usize> {
        self.peers
            .iter()
            .position(|p| p.id == peer_id && p.session_id == Some(session_id))
    }

    fn matches_other_active_nonce(&self, skip_idx: usize, nonce: u64) -> bool {
        self.peers
            .iter()
            .enumerate()
            .any(|(i, p)| i != skip_idx && p.session_id.is_some() && p.local_nonce == Some(nonce))
    }

    fn peer_timeout_reason(&self, idx: usize, now: u64) -> Option<DisconnectReason> {
        let peer = self.peers.get(idx)?;
        if peer.pending_ping.is_some_and(|p| now >= p.deadline) {
            Some(DisconnectReason::PongTimeout)
        } else if peer.pending_headers.is_some_and(|deadline| now >= deadline) {
            Some(DisconnectReason::HeadersTimeout)
        } else {
            None
        }
    }

    fn check_timeouts(&mut self, idx: usize, now: u64) -> Option<OutboundAction> {
        let sid = self.peers.get(idx)?.session_id?;
        let reason = self.peer_timeout_reason(idx, now)?;
        Some(self.finish_disconnect(idx, sid, reason, now))
    }

    fn finish_disconnect(
        &mut self,
        idx: usize,
        session_id: SessionId,
        reason: DisconnectReason,
        now: u64,
    ) -> OutboundAction {
        let peer_id = self.peers.get(idx).map_or(PeerId(0), |p| p.id);
        if reason == DisconnectReason::HeadersTimeout {
            self.last_headers_timeout_peer = Some(peer_id);
        }
        for target in &mut self.targets {
            if let TargetState::InFlight {
                peer_id: req_peer,
                session_id: req_sid,
                reserved_bytes,
                ..
            } = target.state
                && req_peer == peer_id
                && req_sid == session_id
            {
                self.queued_bytes -= reserved_bytes;
                target.state = TargetState::Pending { avoid_peer: None };
            }
        }
        if let Some(peer) = self.peers.get_mut(idx) {
            peer.session = Session::new();
            peer.session_id = None;
            peer.local_nonce = None;
            peer.in_flight = 0;
            peer.idle_deadline = 0;
            peer.pending_ping = None;
            peer.pending_headers = None;
            peer.sent_sendheaders = false;
            peer.needs_headers_sync = false;
            peer.last_disconnect = Some(reason);
            let max_step = u8::try_from(RECONNECT_BACKOFF_SECS.len()).unwrap_or(7);
            peer.backoff_failures = peer.backoff_failures.saturating_add(1).min(max_step);
            let delay_idx = usize::from(peer.backoff_failures.saturating_sub(1));
            let delay = RECONNECT_BACKOFF_SECS.get(delay_idx).copied().unwrap_or(60);
            peer.retry_at = now.saturating_add(delay);
        }
        OutboundAction::Disconnect {
            peer_id,
            session_id,
            reason,
        }
    }

    fn release_in_flight_slot(
        &mut self,
        peer_id: PeerId,
        session_id: SessionId,
        reserved_bytes: u32,
    ) {
        self.queued_bytes -= reserved_bytes;
        if let Some(peer) = self
            .peers
            .iter_mut()
            .find(|p| p.id == peer_id && p.session_id == Some(session_id))
        {
            peer.in_flight = peer.in_flight.saturating_sub(1);
        }
    }

    fn can_reserve_block(&self) -> bool {
        reservation::capacity(self.effective_reserved_bytes(), MAX_PROTOCOL_MESSAGE_LENGTH)
    }

    fn pick_peer_for_block(&mut self, avoid_peer: Option<PeerId>, height: u32) -> Option<usize> {
        let len = self.peers.len();
        if len == 0 {
            return None;
        }
        let start = self.block_rr_cursor % len;
        let find_best = |skip: Option<PeerId>| -> Option<usize> {
            let mut best: Option<(usize, u8)> = None;
            for offset in 0..len {
                let idx = (start + offset) % len;
                let Some(peer) = self.peers.get(idx) else {
                    continue;
                };
                if skip == Some(peer.id) {
                    continue;
                }
                let Some(ready) = peer.session.as_ready() else {
                    continue;
                };
                let services = ready.peer_services();
                if !reservation::available(peer.in_flight)
                    || !crate::budget::eligible(
                        witness_request(services, true, true)
                            == WitnessRequestDecision::RequestInvType(MSG_WITNESS_BLOCK),
                        services & NODE_NETWORK != 0,
                        services & NODE_NETWORK_LIMITED != 0,
                        self.config.ibd,
                        self.recent_header_tip,
                        height,
                    )
                {
                    continue;
                }
                if best.is_none_or(|(_, best_load)| peer.in_flight < best_load) {
                    best = Some((idx, peer.in_flight));
                }
            }
            best.map(|(idx, _)| idx)
        };
        let chosen = find_best(avoid_peer).or_else(|| {
            if avoid_peer.is_some() {
                find_best(None)
            } else {
                None
            }
        })?;
        self.block_rr_cursor = (chosen + 1) % len;
        Some(chosen)
    }

    fn pick_peer_for_headers(&mut self) -> Option<usize> {
        let len = self.peers.len();
        if len == 0 {
            return None;
        }
        let start = self.headers_rr_cursor % len;
        let avoid = self.last_headers_timeout_peer;
        let mut best: Option<(usize, u8)> = None;
        for offset in 0..len {
            let idx = (start + offset) % len;
            let Some(peer) = self.peers.get(idx) else {
                continue;
            };
            if !peer.session.is_ready() || peer.pending_headers.is_some() {
                continue;
            }
            let tier = match (peer.needs_headers_sync, avoid == Some(peer.id)) {
                (true, false) => 0,
                (true, true) => 1,
                (false, false) => 2,
                (false, true) => 3,
            };
            if best.is_none_or(|(_, best_tier)| tier < best_tier) {
                best = Some((idx, tier));
                if tier == 0 {
                    break;
                }
            }
        }
        let (chosen, _) = best?;
        self.headers_rr_cursor = (chosen + 1) % len;
        Some(chosen)
    }

    fn drain_or_defer(&mut self) -> Vec<OrderedBody> {
        // An accepted body stays charged at the head until the driver retries handoff.
        self.drain_ordered_bodies().unwrap_or_default()
    }

    /// Retry after releasing tokens. Never lose tokens minted before a later handoff stalled.
    pub fn drain_ordered_bodies(&mut self) -> Result<Vec<OrderedBody>, TransferError> {
        let mut ready = Vec::new();
        while let Some(entry) = self.targets.front() {
            let TargetState::Received { origin, actual_len } = entry.state else {
                break;
            };
            let tokens =
                match self
                    .transfers
                    .handoff_queued(origin, entry.hash, actual_len, entry.consumers)
                {
                    Ok(tokens) => tokens,
                    Err(e) if ready.is_empty() => return Err(e),
                    Err(_) => break,
                };
            self.queued_bytes -= actual_len;
            ready.push(OrderedBody {
                height: entry.height,
                hash: entry.hash,
                actual_len,
                tokens,
            });
            self.targets.pop_front();
        }
        Ok(ready)
    }

    fn allocate_ping_nonce(&mut self) -> u64 {
        let nonce = self.next_ping_nonce;
        self.next_ping_nonce = self.next_ping_nonce.checked_add(1).unwrap_or(1);
        nonce
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{NetAddr, encode_ping, encode_pong, encode_verack, encode_version};
    use crate::session::{HANDSHAKE_TIMEOUT_SECS, NODE_WITNESS};

    fn hash_for(n: u32) -> BlockHash {
        let mut h = [0u8; 32];
        h[0..4].copy_from_slice(&n.to_le_bytes());
        h[31] = 0xab;
        h
    }

    fn header(height: u32, tag: u32) -> ValidatedHeader {
        ValidatedHeader {
            height,
            hash: hash_for(tag),
        }
    }

    fn peer_version_bytes(version: i32, services: u64, nonce: u64) -> Vec<u8> {
        let lo = NetAddr::ipv4(services, [127, 0, 0, 1], 18444);
        encode_version(
            OutboundVersion {
                version,
                services,
                timestamp: 1_700_000_000,
                nonce,
                start_height: 100,
                relay: false,
            },
            lo,
            lo,
            b"/core/",
        )
        .expect("encode version")
    }

    fn assert_invariants(sched: &SyncScheduler) {
        let open = sched.open_session_count();
        assert!(
            open <= MAX_SESSIONS,
            "open sessions {open} > {MAX_SESSIONS}"
        );

        let mut expected_bytes: u64 = 0;
        let mut expected_in_flight: BTreeMap<(PeerId, SessionId), u8> = BTreeMap::new();
        for t in &sched.targets {
            match t.state {
                TargetState::Pending { .. } => {}
                TargetState::InFlight {
                    peer_id,
                    session_id,
                    reserved_bytes,
                    ..
                } => {
                    expected_bytes += u64::from(reserved_bytes);
                    *expected_in_flight.entry((peer_id, session_id)).or_insert(0) += 1;
                }
                TargetState::Received { actual_len, .. } => {
                    assert!(t.consumers >= 1);
                    expected_bytes += u64::from(actual_len);
                }
            }
        }
        assert_eq!(u64::from(sched.queued_bytes), expected_bytes);
        assert_eq!(
            u64::from(sched.body_reserved_bytes()),
            expected_bytes + u64::from(sched.transfers.charged())
        );
        assert!(sched.effective_reserved_bytes() <= MAX_RECEIVE_QUEUE_BYTES);
        for p in &sched.peers {
            assert!(p.in_flight <= MAX_BLOCKS_IN_TRANSIT_PER_PEER);
            let actual_for_peer = p
                .session_id
                .and_then(|sid| expected_in_flight.get(&(p.id, sid)).copied())
                .unwrap_or(0);
            assert_eq!(p.in_flight, actual_for_peer);
        }
    }

    fn locator() -> HeaderLocator {
        HeaderLocator::build(0, |h| Some(hash_for(h))).unwrap()
    }

    fn connect_ready_peer(
        sched: &mut SyncScheduler,
        peer_id: PeerId,
        now: u64,
        local_nonce: u64,
        peer_ver: i32,
    ) -> SessionId {
        let act = sched
            .connect_peer(peer_id, now, 1_700_000_000, local_nonce)
            .expect("connect");
        let OutboundAction::SendVersion { session_id, .. } = act else {
            panic!("expected SendVersion");
        };
        let pv = peer_version_bytes(peer_ver, NODE_NETWORK | NODE_WITNESS, local_nonce + 10_000);
        assert_eq!(
            sched.on_version_payload(peer_id, session_id, now + 1, &pv),
            Some(OutboundAction::SendVerack {
                peer_id,
                session_id
            })
        );
        assert!(matches!(
            sched.on_verack_payload(peer_id, session_id, now + 2, &encode_verack(), locator()),
            Some(OutboundAction::SendGetHeaders { .. })
        ));
        assert_eq!(
            sched.on_headers_payload(peer_id, session_id, now + 2, &[0], |_| panic!()),
            None
        );
        assert_eq!(sched.peer_phase(peer_id), Some(Phase::Ready));
        assert_invariants(sched);
        session_id
    }

    fn online_scheduler(sendheaders_permitted: bool) -> SyncScheduler {
        let mut cfg = SchedulerConfig::new(Network::Regtest);
        cfg.online = true;
        cfg.sendheaders_permitted = sendheaders_permitted;
        SyncScheduler::new(cfg).expect("scheduler")
    }

    #[test]
    fn prefix_and_completion_share_exclusive_deadlines() {
        let p = PeerId(1);
        let block = header(1, 11);
        for reason in [
            None,
            Some(DisconnectReason::HeadersTimeout),
            Some(DisconnectReason::PongTimeout),
        ] {
            let mut s = online_scheduler(false);
            s.add_peer(p).unwrap();
            let sid = connect_ready_peer(&mut s, p, 0, 10, PROTO_VERSION);
            let now = 130;
            let deadline = now
                + match reason {
                    None => BLOCK_TIMEOUT_SECS,
                    Some(DisconnectReason::HeadersTimeout) => {
                        s.request_headers(locator(), [0; 32], now).unwrap();
                        HEADERS_TIMEOUT_SECS
                    }
                    _ => {
                        assert!(matches!(
                            s.on_tick(now).actions.as_slice(),
                            [OutboundAction::SendPing { .. }]
                        ));
                        PONG_TIMEOUT_SECS
                    }
                };
            s.enqueue_validated_headers(&[block]).unwrap();
            assert!(
                s.lookup_block_reservation(p, sid, now, block.hash, 81)
                    .is_none()
            );
            s.schedule_blocks(now).unwrap();
            for (peer, id, hash, len) in [
                (PeerId(2), sid, block.hash, 81),
                (p, SessionId(99), block.hash, 81),
                (p, sid, hash_for(12), 81),
                (p, sid, block.hash, 80),
                (p, sid, block.hash, MAX_PROTOCOL_MESSAGE_LENGTH + 1),
            ] {
                assert_eq!(s.lookup_block_reservation(peer, id, now, hash, len), None);
            }
            assert_eq!(
                s.lookup_block_reservation(p, sid, deadline - 1, block.hash, 81),
                Some(Reservation {
                    reserved_bytes: MAX_PROTOCOL_MESSAGE_LENGTH as usize,
                    meta: sid
                })
            );
            assert_eq!(
                s.lookup_block_reservation(p, sid, deadline, block.hash, 81),
                None
            );
            assert_eq!(s.body_reserved_bytes(), MAX_PROTOCOL_MESSAGE_LENGTH);
            let receipt = s.on_block_received(p, sid, deadline, block.hash, 81);
            match reason {
                None => assert_eq!(receipt, BlockReceipt::Ignored(BlockIgnoreReason::TimedOut)),
                Some(reason) => assert_eq!(
                    receipt,
                    BlockReceipt::Disconnected {
                        action: OutboundAction::Disconnect {
                            peer_id: p,
                            session_id: sid,
                            reason
                        }
                    }
                ),
            }
            assert_eq!(s.body_reserved_bytes(), 0);
            assert_invariants(&s);
        }
    }

    #[test]
    fn old_transfer_cannot_release_same_hash_on_another_peer() {
        let mut s = online_scheduler(false);
        let block = header(1, 13);
        let mut tokens = Vec::new();
        for i in 1..=2 {
            let p = PeerId(i);
            let start = i * 10;
            s.add_peer(p).unwrap();
            let sid = connect_ready_peer(&mut s, p, start, i, PROTO_VERSION);
            s.enqueue_validated_headers(&[block]).unwrap();
            for n in 2..=MAX_CONSUMERS_PER_BODY {
                assert_eq!(s.join_block(block.hash), Ok(n as u32));
            }
            assert_eq!(
                s.join_block(block.hash),
                Err(SyncError::ConsumerCountOverflow)
            );
            for _ in 1..MAX_CONSUMERS_PER_BODY {
                assert!(matches!(
                    s.cancel_target(block.hash),
                    CancelOutcome::DecrementedConsumers { .. }
                ));
            }
            s.schedule_blocks(start + 3).unwrap();
            let BlockReceipt::Accepted { ordered_ready, .. } =
                s.on_block_received(p, sid, start + 4, block.hash, 500)
            else {
                panic!()
            };
            tokens.push(ordered_ready[0].tokens[0]);
            assert!(
                s.lookup_block_reservation(p, sid, start + 4, block.hash, 500)
                    .is_none()
            );
            assert_eq!(s.join_block(block.hash), Err(SyncError::UnknownReservation));
            assert_eq!(s.cancel_target(block.hash), CancelOutcome::NotFound);
            s.disconnect_peer(p, sid, DisconnectReason::TransportClosed, start + 5)
                .unwrap();
            assert_eq!(s.body_reserved_bytes(), i as u32 * 500);
        }
        assert_ne!(tokens[0].origin(), tokens[1].origin());
        assert_ne!(tokens[0].job(), tokens[1].job());
        assert_eq!(s.release_body(tokens[0], 500), ReleaseOutcome::Freed(500));
        assert_eq!(s.release_body(tokens[0], 500), ReleaseOutcome::Stale);
        assert_eq!(s.body_reserved_bytes(), 500);
        assert_eq!(s.release_body(tokens[1], 500), ReleaseOutcome::Freed(500));
        assert_eq!(s.body_reserved_bytes(), 0);
    }

    #[test]
    fn partial_handoff_retries_without_losing_tokens() {
        use crate::retained::MAX_RETAINED_BODIES;
        let mut s = online_scheduler(false);
        let p = PeerId(1);
        s.add_peer(p).unwrap();
        let sid = connect_ready_peer(&mut s, p, 0, 10, PROTO_VERSION);
        let mut tokens = Vec::new();
        for i in 1..MAX_RETAINED_BODIES as u32 {
            s.enqueue_validated_headers(&[header(i, i)]).unwrap();
            s.schedule_blocks(3).unwrap();
            let BlockReceipt::Accepted { ordered_ready, .. } =
                s.on_block_received(p, sid, 3, hash_for(i), 81)
            else {
                panic!()
            };
            tokens.push(ordered_ready[0].tokens[0]);
        }
        let n = MAX_RETAINED_BODIES as u32;
        s.enqueue_validated_headers(&[header(n, n), header(n + 1, n + 1)])
            .unwrap();
        s.schedule_blocks(4).unwrap();
        for h in [n + 1, n] {
            let BlockReceipt::Accepted { ordered_ready, .. } =
                s.on_block_received(p, sid, 4, hash_for(h), 81)
            else {
                panic!()
            };
            tokens.extend(ordered_ready.into_iter().flat_map(|body| body.tokens));
        }
        assert_eq!(tokens.len(), MAX_RETAINED_BODIES);
        assert_eq!(s.drain_ordered_bodies(), Err(TransferError::TooManyBodies));
        assert_eq!(s.body_reserved_bytes(), (n + 1) * 81);
        assert_eq!(
            s.release_body(tokens.pop().unwrap(), 81),
            ReleaseOutcome::Freed(81)
        );
        let ready = s.drain_ordered_bodies().unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].hash, hash_for(n + 1));
        tokens.push(ready[0].tokens[0]);
        assert_eq!(s.body_reserved_bytes(), n * 81);
        for token in tokens {
            assert_eq!(s.release_body(token, 81), ReleaseOutcome::Freed(81));
        }
        assert_eq!(s.body_reserved_bytes(), 0);
    }

    #[test]
    fn limited_peer_needs_recent_history_at_dispatch() {
        for (tip, height, ibd, permitted) in [
            (Some(500), 357, false, true),
            (Some(500), 356, false, false),
            (None, 500, false, false),
            (Some(500), 501, false, false),
            (Some(500), 500, true, false),
        ] {
            let mut s = online_scheduler(false);
            s.set_ibd(false);
            let peer = PeerId(1);
            s.add_peer(peer).unwrap();
            let OutboundAction::SendVersion { session_id, .. } =
                s.connect_peer(peer, 0, 0, 123).unwrap()
            else {
                panic!()
            };
            let pv = peer_version_bytes(
                PROTO_VERSION,
                crate::session::NODE_NETWORK_LIMITED | NODE_WITNESS,
                321,
            );
            s.on_version_payload(peer, session_id, 1, &pv);
            s.on_verack_payload(peer, session_id, 2, &encode_verack(), locator());
            s.set_ibd(ibd);
            s.set_recent_header_tip(tip);
            s.enqueue_validated_headers(&[ValidatedHeader {
                height,
                hash: hash_for(height),
            }])
            .unwrap();
            assert_eq!(
                s.schedule_blocks(3).unwrap().len(),
                usize::from(permitted),
                "tip {tip:?} height {height} ibd {ibd}"
            );
            assert_invariants(&s);
        }
    }

    #[test]
    fn deferred_full_batch_arms_no_deadline_until_requested() {
        let mut s = online_scheduler(false);
        let p = PeerId(1);
        s.add_peer(p).unwrap();
        let sid = connect_ready_peer(&mut s, p, 0, 10, PROTO_VERSION);
        s.request_headers(locator(), [0; 32], 3).unwrap();
        let mut full = vec![253, 208, 7];
        full.resize(3 + MAX_HEADERS_RESULTS * 81, 0);
        assert_eq!(
            s.on_headers_payload(p, sid, 4, &full, |headers| {
                assert_eq!(headers.len(), MAX_HEADERS_RESULTS);
                HeaderAdmission::Deferred
            }),
            None
        );
        assert!(s.on_tick(4 + HEADERS_TIMEOUT_SECS).actions.is_empty());
        assert!(matches!(
            s.request_headers(locator(), [0; 32], 35),
            Some(OutboundAction::SendGetHeaders { .. })
        ));
        assert!(matches!(
            s.on_tick(35 + HEADERS_TIMEOUT_SECS).events.as_slice(),
            [TickEvent::HeadersTimedOut { .. }]
        ));
    }

    #[test]
    fn header_deadline_precedes_inbound_data_and_stale_callbacks() {
        let mut s = online_scheduler(true);
        let peer = PeerId(1);
        s.add_peer(peer).unwrap();
        let first = connect_ready_peer(&mut s, peer, 0, 42, PROTO_VERSION);
        s.request_headers(locator(), [0; 32], 3).unwrap();
        let mut raw = vec![0; 82];
        raw[0] = 1;
        assert!(matches!(
            s.on_headers_payload(peer, first, 33, &raw, |_| panic!()),
            Some(OutboundAction::Disconnect {
                reason: DisconnectReason::HeadersTimeout,
                ..
            })
        ));
        let next = connect_ready_peer(&mut s, peer, 34, 43, PROTO_VERSION);
        assert_eq!(
            s.on_headers_payload(peer, first, 37, &raw, |_| panic!()),
            None
        );
        assert!(matches!(
            s.on_headers_payload(peer, next, 38, &raw, |_| HeaderAdmission::UnknownParent(
                locator()
            )),
            Some(OutboundAction::SendGetHeaders { .. })
        ));
        assert!(matches!(
            s.on_headers_payload(peer, next, 39, &raw, |_| HeaderAdmission::Invalid),
            Some(OutboundAction::Disconnect {
                reason: DisconnectReason::InvalidHeaders,
                ..
            })
        ));
    }

    #[test]
    fn locator_matches_core_v31_steps_and_bounds() {
        let l0 = HeaderLocator::build(0, |h| Some(hash_for(h))).expect("genesis");
        assert_eq!(l0.hashes(), &[hash_for(0)]);

        let l20 = HeaderLocator::build(20, |h| Some(hash_for(h))).expect("h20");
        let expected_heights = [20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 7, 3, 0];
        let expected: Vec<BlockHash> = expected_heights.into_iter().map(hash_for).collect();
        assert_eq!(l20.hashes(), expected.as_slice());

        let lmax = HeaderLocator::build(u32::MAX, |h| Some(hash_for(h))).expect("u32 max");
        assert!(lmax.hashes().len() <= MAX_LOCATOR_HASHES);
        assert_eq!(lmax.hashes().first(), Some(&hash_for(u32::MAX)));
        assert_eq!(lmax.hashes().last(), Some(&hash_for(0)));

        assert_eq!(
            HeaderLocator::build(5, |h| if h == 3 { None } else { Some(hash_for(h)) }),
            Err(LocatorError::MissingHeader { height: 3 })
        );
        assert_eq!(HeaderLocator::new(vec![]), Err(LocatorError::Empty));
        assert_eq!(
            HeaderLocator::new(vec![hash_for(0); MAX_LOCATOR_HASHES + 1]),
            Err(LocatorError::TooManyHashes)
        );
    }

    #[test]
    fn handshake_liveness_inv_and_headers_protocol_rules() {
        // Offline default and unconfigured peer rejection.
        let mut sched = SyncScheduler::new(SchedulerConfig::new(Network::Mainnet)).expect("init");
        assert_eq!(
            sched.connect_peer(PeerId(1), 0, 0, 11),
            Err(SyncError::Connect(ConnectError::Unconfigured))
        );
        sched.add_peer(PeerId(1)).expect("add 1");
        assert_eq!(
            sched.connect_peer(PeerId(1), 0, 0, 11),
            Err(SyncError::Connect(ConnectError::Offline))
        );

        let mut sched = online_scheduler(true);
        sched.add_peer(PeerId(1)).expect("add 1");
        sched.add_peer(PeerId(2)).expect("add 2");
        sched.add_peer(PeerId(3)).expect("add 3");

        // Peer 1 completes handshake with sendheaders permitted (>= 70012).
        let OutboundAction::SendVersion { session_id: s1, .. } =
            sched.connect_peer(PeerId(1), 10, 100, 111).expect("p1")
        else {
            panic!("SendVersion");
        };
        let pv1 = peer_version_bytes(PROTO_VERSION, NODE_NETWORK | NODE_WITNESS, 999);
        assert_eq!(
            sched.on_version_payload(PeerId(1), s1, 11, &pv1),
            Some(OutboundAction::SendVerack {
                peer_id: PeerId(1),
                session_id: s1
            })
        );
        assert_eq!(
            sched.on_verack_payload(PeerId(1), s1, 12, &encode_verack(), locator()),
            Some(OutboundAction::SendGetHeaders {
                peer_id: PeerId(1),
                session_id: s1,
                version: GETHEADERS_VERSION,
                locator: locator(),
                hash_stop: [0; 32]
            })
        );
        assert_eq!(
            sched.on_inv(
                PeerId(1),
                s1,
                12,
                &[InvVector {
                    inv_type: MSG_BLOCK,
                    hash: hash_for(1)
                }]
            ),
            InvReceipt::Ignored
        );
        let mut raw = vec![0; 82];
        raw[0] = 1;
        for (work, send) in [(false, false), (true, true), (true, false)] {
            assert_eq!(
                sched.on_headers_payload(PeerId(1), s1, 12, &raw, |batch| {
                    assert_eq!(batch, &[[0; 80]]);
                    HeaderAdmission::Connected {
                        locator: locator(),
                        above_min_work: work,
                    }
                }),
                send.then_some(OutboundAction::SendSendHeaders {
                    peer_id: PeerId(1),
                    session_id: s1
                })
            );
        }

        // Cross-session self-nonce: Peer 2 echoes Peer 1's active local nonce (111).
        let OutboundAction::SendVersion { session_id: s2, .. } =
            sched.connect_peer(PeerId(2), 12, 100, 222).expect("p2")
        else {
            panic!("SendVersion");
        };
        let pv_echo = peer_version_bytes(PROTO_VERSION, NODE_NETWORK | NODE_WITNESS, 111);
        assert_eq!(
            sched.on_version_payload(PeerId(2), s2, 13, &pv_echo),
            Some(OutboundAction::Disconnect {
                peer_id: PeerId(2),
                session_id: s2,
                reason: DisconnectReason::Fatal(FatalError::SelfNonce),
            })
        );
        assert_eq!(sched.peer_retry_at(PeerId(2)), Some(14));

        // Pre-BIP31 peer (version 31800) gets empty ping with no pong expectation.
        let s3 = connect_ready_peer(&mut sched, PeerId(3), 12, 333, MIN_PEER_PROTO_VERSION);

        // `inv`: only MSG_BLOCK triggers getheaders; MSG_WITNESS_BLOCK is ignored.
        assert_eq!(
            sched.on_inv(
                PeerId(1),
                s1,
                15,
                &[InvVector {
                    inv_type: MSG_WITNESS_BLOCK,
                    hash: hash_for(1)
                }]
            ),
            InvReceipt::Ignored
        );
        assert_eq!(
            sched.on_inv(
                PeerId(1),
                s1,
                16,
                &[InvVector {
                    inv_type: MSG_BLOCK,
                    hash: hash_for(1)
                }]
            ),
            InvReceipt::TriggerGetHeaders {
                announced_blocks: 1
            }
        );

        // `getheaders` sent to Peer 1, times out after 30 s, switches to Peer 3.
        let loc = HeaderLocator::build(0, |h| Some(hash_for(h))).expect("loc");
        let gh1 = sched.request_headers(loc.clone(), [0u8; 32], 20);
        assert!(matches!(
            gh1,
            Some(OutboundAction::SendGetHeaders {
                peer_id: PeerId(1),
                ..
            })
        ));
        let tick_gh = sched.on_tick(20 + HEADERS_TIMEOUT_SECS);
        assert_eq!(
            tick_gh.events,
            vec![TickEvent::HeadersTimedOut {
                peer_id: PeerId(1),
                session_id: s1
            }]
        );
        assert!(tick_gh.actions.contains(&OutboundAction::Disconnect {
            peer_id: PeerId(1),
            session_id: s1,
            reason: DisconnectReason::HeadersTimeout
        }));
        let gh2 = sched.request_headers(loc, [0u8; 32], 51);
        assert!(matches!(
            gh2,
            Some(OutboundAction::SendGetHeaders {
                peer_id: PeerId(3),
                ..
            })
        ));
        let s1 = connect_ready_peer(&mut sched, PeerId(1), 52, 115, PROTO_VERSION);
        let mut full = vec![253, 208, 7];
        full.resize(3 + MAX_HEADERS_RESULTS * 81, 0);
        let next = HeaderLocator::build(2000, |h| Some(hash_for(h))).unwrap();
        assert_eq!(
            sched.on_headers_payload(PeerId(3), s3, 55, &full, |batch| {
                assert_eq!(batch.len(), MAX_HEADERS_RESULTS);
                HeaderAdmission::Connected {
                    locator: next.clone(),
                    above_min_work: true,
                }
            }),
            Some(OutboundAction::SendGetHeaders {
                peer_id: PeerId(3),
                session_id: s3,
                version: GETHEADERS_VERSION,
                locator: next,
                hash_stop: [0; 32]
            })
        );

        // Oversized `headers` (> 2000) disconnects Peer 3.
        assert!(matches!(
            sched.on_headers_payload(PeerId(3), s3, 56, &[253, 209, 7], |_| panic!()),
            Some(OutboundAction::Disconnect {
                peer_id: PeerId(3),
                reason: DisconnectReason::OversizeHeaders,
                ..
            })
        ));

        // Reconnect Peer 3 (pre-BIP31) after 1 s backoff and verify empty ping without pong timeout.
        let s3b = connect_ready_peer(&mut sched, PeerId(3), 57, 334, MIN_PEER_PROTO_VERSION);
        let t_ping = sched.on_tick(59 + IDLE_PING_SECS);
        assert!(t_ping.actions.contains(&OutboundAction::SendPing {
            peer_id: PeerId(3),
            session_id: s3b,
            nonce: None,
        }));
        assert!(t_ping.actions.iter().any(|a| matches!(
            a,
            OutboundAction::SendPing { peer_id: PeerId(1), session_id, nonce: Some(_) }
                if *session_id == s1
        )));

        // Peer 1 receives a peer ping and replies with same nonce; wrong pong does not clear timer.
        assert_eq!(
            sched.on_ping_payload(PeerId(1), s1, 180, &encode_ping(Some(0x55aa))),
            Some(OutboundAction::SendPong {
                peer_id: PeerId(1),
                session_id: s1,
                nonce: 0x55aa
            })
        );
        let _ = sched.on_pong_payload(PeerId(1), s1, 181, &encode_pong(0xdead_beef));

        // 60 s after BIP31 ping (at 179 + 60 = 239), Peer 1 disconnects; pre-BIP31 Peer 3 stays Ready.
        let t_pong_timeout = sched.on_tick(59 + IDLE_PING_SECS + PONG_TIMEOUT_SECS);
        assert!(
            t_pong_timeout
                .actions
                .contains(&OutboundAction::Disconnect {
                    peer_id: PeerId(1),
                    session_id: s1,
                    reason: DisconnectReason::PongTimeout,
                })
        );
        assert_eq!(sched.peer_phase(PeerId(3)), Some(Phase::Ready));

        // Oversized `inv` (> 50_000) disconnects Peer 3.
        let big_inv = vec![
            InvVector {
                inv_type: MSG_BLOCK,
                hash: hash_for(9)
            };
            MAX_INV_SZ + 1
        ];
        assert!(matches!(
            sched.on_inv(PeerId(3), s3b, 240, &big_inv),
            InvReceipt::Disconnected {
                action: OutboundAction::Disconnect {
                    peer_id: PeerId(3),
                    reason: DisconnectReason::OversizeInv,
                    ..
                }
            }
        ));
        assert_invariants(&sched);
    }

    #[test]
    fn out_of_order_delivery_ordering_release_and_joined_consumers() {
        let mut sched = online_scheduler(false);
        sched.add_peer(PeerId(1)).expect("p1");
        sched.add_peer(PeerId(2)).expect("p2");
        let s1 = connect_ready_peer(&mut sched, PeerId(1), 0, 10, PROTO_VERSION);
        let s2 = connect_ready_peer(&mut sched, PeerId(2), 0, 20, PROTO_VERSION);

        let chain = [
            header(101, 101),
            header(102, 102),
            header(103, 103),
            header(104, 104),
        ];
        assert_eq!(sched.enqueue_validated_headers(&chain), Ok(4));

        // Diverse split across both ready peers (2 each).
        let actions = sched.schedule_blocks(10).expect("sched");
        assert_eq!(actions.len(), 2);
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(2));
        assert_eq!(sched.peer_in_flight(PeerId(2)), Some(2));
        assert_eq!(sched.body_reserved_bytes(), 4 * MAX_PROTOCOL_MESSAGE_LENGTH);
        assert_invariants(&sched);

        // Locate which peer owns each hash.
        let mut owner = BTreeMap::new();
        for a in actions {
            if let OutboundAction::SendGetData {
                peer_id,
                session_id,
                items,
            } = a
            {
                for iv in items {
                    assert_eq!(iv.inv_type, MSG_WITNESS_BLOCK);
                    owner.insert(iv.hash, (peer_id, session_id));
                }
            }
        }
        let (p101, s101) = owner[&hash_for(101)];
        let (p102, s102) = owner[&hash_for(102)];
        let (p103, s103) = owner[&hash_for(103)];
        let (p104, s104) = owner[&hash_for(104)];

        // Body < 81 bytes rejected without touching reservation.
        assert_eq!(
            sched.on_block_received(p102, s102, 15, hash_for(102), MIN_BLOCK_LEN - 1),
            BlockReceipt::RejectedTooShort
        );
        assert_eq!(sched.body_reserved_bytes(), 4 * MAX_PROTOCOL_MESSAGE_LENGTH);

        // Deliver 102 and 104 out of order: slack freed, no ordered delivery yet.
        assert_eq!(
            sched.on_block_received(p102, s102, 16, hash_for(102), 2_000),
            BlockReceipt::Accepted {
                freed_slack: MAX_PROTOCOL_MESSAGE_LENGTH - 2_000,
                ordered_ready: vec![],
            }
        );
        assert_eq!(
            sched.on_block_received(p104, s104, 17, hash_for(104), 4_000),
            BlockReceipt::Accepted {
                freed_slack: MAX_PROTOCOL_MESSAGE_LENGTH - 4_000,
                ordered_ready: vec![],
            }
        );
        assert_eq!(
            sched.body_reserved_bytes(),
            2 * MAX_PROTOCOL_MESSAGE_LENGTH + 6_000
        );

        // Join a second consumer onto 102: zero extra bytes or slots (`R-NET-SYNC-07`).
        assert_eq!(sched.join_block(hash_for(102)), Ok(2));
        assert_eq!(
            sched.body_reserved_bytes(),
            2 * MAX_PROTOCOL_MESSAGE_LENGTH + 6_000
        );

        let mut tokens = Vec::new();
        for (peer, session, time, h, len) in
            [(p101, s101, 18, 101, 1_000), (p103, s103, 19, 103, 3_000)]
        {
            let BlockReceipt::Accepted {
                freed_slack,
                ordered_ready,
            } = sched.on_block_received(peer, session, time, hash_for(h), len)
            else {
                panic!("expected accepted")
            };
            assert_eq!(freed_slack, MAX_PROTOCOL_MESSAGE_LENGTH - len);
            assert_eq!(ordered_ready.len(), 2);
            for (offset, body) in ordered_ready.into_iter().enumerate() {
                let n = h + offset as u32;
                assert_eq!(
                    (body.height, body.hash, body.actual_len),
                    (n, hash_for(n), (n - 100) * 1_000)
                );
                assert_eq!(body.tokens.len(), if n == 102 { 2 } else { 1 });
                for token in &body.tokens {
                    assert_eq!(
                        (token.origin(), token.hash(), token.bytes()),
                        (owner[&body.hash].1, body.hash, body.actual_len)
                    );
                }
                tokens.extend(body.tokens);
            }
            assert_invariants(&sched);
        }
        assert_eq!(sched.body_reserved_bytes(), 10_000);
        assert_eq!(sched.retained_body_count(), 4);
        assert_eq!(sched.in_flight_target_count(), 0);
        assert_eq!(tokens[1].job(), tokens[2].job());
        assert_ne!(tokens[1].consumer(), tokens[2].consumer());
        assert_eq!(sched.release_body(tokens[1], 2_000), ReleaseOutcome::Held);
        assert_eq!(sched.release_body(tokens[1], 2_000), ReleaseOutcome::Stale);
        assert_eq!(sched.release_body(tokens[2], 1_999), ReleaseOutcome::Stale);
        assert_eq!(sched.body_reserved_bytes(), 10_000);
        assert_eq!(
            sched.release_body(tokens[2], 2_000),
            ReleaseOutcome::Freed(2_000)
        );
        assert_eq!(sched.body_reserved_bytes(), 8_000);
        for i in [0, 3, 4] {
            let token = tokens[i];
            assert_eq!(
                sched.release_body(token, token.bytes()),
                ReleaseOutcome::Freed(token.bytes())
            );
        }
        assert_eq!(sched.body_reserved_bytes(), 0);
        assert_eq!(sched.retained_body_count(), 0);

        // Oversize block > 4_000_000 disconnects peer with Oversize02.
        assert!(matches!(
            sched.on_block_received(
                PeerId(1),
                s1,
                20,
                hash_for(999),
                MAX_PROTOCOL_MESSAGE_LENGTH + 1
            ),
            BlockReceipt::Disconnected {
                action: OutboundAction::Disconnect {
                    peer_id: PeerId(1),
                    reason: DisconnectReason::Fatal(FatalError::Oversize02),
                    ..
                }
            }
        ));
        let _ = s2;
        assert_invariants(&sched);
    }

    #[test]
    fn retry_on_block_timeout_and_stale_completion_isolation() {
        let mut sched = online_scheduler(false);
        sched.add_peer(PeerId(1)).expect("p1");
        sched.add_peer(PeerId(2)).expect("p2");
        let s1 = connect_ready_peer(&mut sched, PeerId(1), 0, 1, PROTO_VERSION);

        // Schedule 101 at t=10 and 102 at t=20 on Peer 1 so deadlines differ.
        assert_eq!(sched.enqueue_validated_headers(&[header(101, 101)]), Ok(1));
        assert_eq!(sched.schedule_blocks(10).expect("s10").len(), 1);
        assert_eq!(sched.enqueue_validated_headers(&[header(102, 102)]), Ok(1));
        assert_eq!(sched.schedule_blocks(20).expect("s20").len(), 1);
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(2));

        // Bring Peer 2 online before 101 times out.
        let s2 = connect_ready_peer(&mut sched, PeerId(2), 50, 2, PROTO_VERSION);

        // At t=130 (10 + 120), ONLY 101 times out; 102 remains live on Peer 1.
        let tick = sched.on_tick(10 + BLOCK_TIMEOUT_SECS);
        assert_eq!(
            tick.events,
            vec![TickEvent::BlockTimedOut {
                peer_id: PeerId(1),
                session_id: s1,
                hash: hash_for(101),
            }]
        );
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(1));
        assert_eq!(sched.body_reserved_bytes(), MAX_PROTOCOL_MESSAGE_LENGTH);

        // Reschedule assigns 101 to Peer 2 (avoiding Peer 1).
        let retry = sched.schedule_blocks(131).expect("retry");
        assert_eq!(
            retry,
            vec![OutboundAction::SendGetData {
                peer_id: PeerId(2),
                session_id: s2,
                items: vec![InvVector {
                    inv_type: MSG_WITNESS_BLOCK,
                    hash: hash_for(101)
                }],
            }]
        );

        // Stale completion of 101 from Peer 1 is ignored without touching Peer 2's reservation.
        assert_eq!(
            sched.on_block_received(PeerId(1), s1, 132, hash_for(101), 500),
            BlockReceipt::Ignored(BlockIgnoreReason::UnrequestedOrStale)
        );
        assert_eq!(sched.peer_in_flight(PeerId(2)), Some(1));
        assert_eq!(sched.body_reserved_bytes(), 2 * MAX_PROTOCOL_MESSAGE_LENGTH);

        for (peer, sid, time, h, len) in [
            (PeerId(2), s2, 133, 101, 500),
            (PeerId(1), s1, 134, 102, 600),
        ] {
            let BlockReceipt::Accepted { ordered_ready, .. } =
                sched.on_block_received(peer, sid, time, hash_for(h), len)
            else {
                panic!("expected accepted")
            };
            assert_eq!(
                sched.release_body(ordered_ready[0].tokens[0], len),
                ReleaseOutcome::Freed(len)
            );
        }

        // Stale SessionId isolation across disconnect + reconnect on the SAME peer and hash.
        assert_eq!(sched.enqueue_validated_headers(&[header(103, 103)]), Ok(1));
        let _ = sched.disconnect_peer(PeerId(2), s2, DisconnectReason::HostRequested, 135);
        assert_eq!(sched.schedule_blocks(136).expect("s136").len(), 1);
        let _ = sched.disconnect_peer(PeerId(1), s1, DisconnectReason::TransportClosed, 137);
        let s1_new = connect_ready_peer(&mut sched, PeerId(1), 138, 99, PROTO_VERSION);
        assert_ne!(s1, s1_new);
        assert_eq!(sched.schedule_blocks(141).expect("s141").len(), 1);

        // Old session s1 delivering 103 is ignored; s1_new succeeds.
        assert_eq!(
            sched.on_block_received(PeerId(1), s1, 142, hash_for(103), 700),
            BlockReceipt::Ignored(BlockIgnoreReason::StaleOrNotReady)
        );
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(1));
        assert!(matches!(
            sched.on_block_received(PeerId(1), s1_new, 143, hash_for(103), 700),
            BlockReceipt::Accepted { .. }
        ));

        // Explicit cancel frees slot & bytes once; subsequent stale delivery ignored.
        assert_eq!(sched.enqueue_validated_headers(&[header(104, 104)]), Ok(1));
        assert_eq!(sched.schedule_blocks(144).expect("s144").len(), 1);
        assert_eq!(
            sched.cancel_target(hash_for(104)),
            CancelOutcome::Cancelled {
                freed_bytes: MAX_PROTOCOL_MESSAGE_LENGTH,
                ordered_ready: vec![]
            }
        );
        assert_eq!(
            sched.on_block_received(PeerId(1), s1_new, 145, hash_for(104), 800),
            BlockReceipt::Ignored(BlockIgnoreReason::UnrequestedOrStale)
        );
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(0));
        assert_invariants(&sched);
    }

    #[test]
    fn exact_control_boundary_preserves_pending_and_live_requests() {
        let mut sched = online_scheduler(false);
        sched.add_peer(PeerId(1)).unwrap();
        connect_ready_peer(&mut sched, PeerId(1), 0, 1, PROTO_VERSION);
        let control = MAX_RECEIVE_QUEUE_BYTES - 2 * MAX_PROTOCOL_MESSAGE_LENGTH;
        sched.set_control_bytes(control + 1).unwrap();
        sched
            .enqueue_validated_headers(&[header(1, 1), header(2, 2)])
            .unwrap();
        sched.schedule_blocks(3).unwrap();
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(1));
        assert_eq!(sched.pending_target_count(), 1);
        assert_invariants(&sched);

        sched.set_control_bytes(control).unwrap();
        sched.schedule_blocks(4).unwrap();
        assert_eq!(sched.effective_reserved_bytes(), MAX_RECEIVE_QUEUE_BYTES);
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(2));
        assert_eq!(sched.pending_target_count(), 0);
        assert_invariants(&sched);
    }

    #[test]
    fn per_peer_global_session_and_receive_cap_limits() {
        let mut sched = online_scheduler(false);
        for i in 1..=9u64 {
            sched.add_peer(PeerId(i)).expect("add");
        }
        // Session cap = 8.
        for i in 1..=8u64 {
            assert!(sched.connect_peer(PeerId(i), 0, 0, i).is_ok());
        }
        assert_eq!(sched.open_session_count(), MAX_SESSIONS);
        assert_eq!(
            sched.connect_peer(PeerId(9), 0, 0, 9),
            Err(SyncError::Connect(ConnectError::SessionLimit))
        );

        // Handshake timeout at 10 s frees slots.
        let t = sched.on_tick(HANDSHAKE_TIMEOUT_SECS);
        assert_eq!(t.actions.len(), usize::from(MAX_SESSIONS));
        assert_eq!(sched.open_session_count(), 0);

        // Test 16-block / shared receive-cap backpressure with control bytes occupying
        // all headroom except 16 full blocks + slack.
        let mut sched = online_scheduler(false);
        sched.add_peer(PeerId(1)).expect("p1");
        sched.add_peer(PeerId(2)).expect("p2");
        let s1 = connect_ready_peer(&mut sched, PeerId(1), 0, 1, PROTO_VERSION);
        let s2 = connect_ready_peer(&mut sched, PeerId(2), 0, 2, PROTO_VERSION);
        let base_control = MAX_RECEIVE_QUEUE_BYTES - 16 * MAX_PROTOCOL_MESSAGE_LENGTH - 2_000_000;
        assert_eq!(sched.set_control_bytes(base_control), Ok(()));

        let headers: Vec<ValidatedHeader> = (1..=20u32).map(|h| header(h, h)).collect();
        assert_eq!(sched.enqueue_validated_headers(&headers), Ok(20));

        // 16 * 4_000_000 fits in remaining receive cap; 17th deferred by backpressure.
        let acts = sched.schedule_blocks(10).expect("sched");
        assert_eq!(sched.in_flight_target_count(), 16);
        assert_eq!(sched.pending_target_count(), 4);
        assert_eq!(sched.peer_in_flight(PeerId(1)), Some(8));
        assert_eq!(sched.peer_in_flight(PeerId(2)), Some(8));
        assert_eq!(
            sched.body_reserved_bytes(),
            16 * MAX_PROTOCOL_MESSAGE_LENGTH
        );

        // Backpressure defers work without releasing live reservations.
        assert!(sched.schedule_blocks(11).expect("bp").is_empty());
        assert_eq!(sched.in_flight_target_count(), 16);

        // Control bytes exceeding remaining 512 MiB cap are rejected.
        assert_eq!(
            sched.set_control_bytes(MAX_RECEIVE_QUEUE_BYTES - 16 * MAX_PROTOCOL_MESSAGE_LENGTH + 1),
            Err(SyncError::ReceiveCapExceeded)
        );

        // Receiving one small block frees 3_999_000 slack and admits the 17th block.
        let first_hash = match &acts[0] {
            OutboundAction::SendGetData {
                peer_id,
                session_id,
                items,
            } => {
                assert!(
                    (*peer_id == PeerId(1) && *session_id == s1)
                        || (*peer_id == PeerId(2) && *session_id == s2)
                );
                let h = items[0].hash;
                assert!(matches!(
                    sched.on_block_received(*peer_id, *session_id, 12, h, 1_000),
                    BlockReceipt::Accepted {
                        freed_slack: 3_999_000,
                        ..
                    }
                ));
                h
            }
            _ => panic!("expected SendGetData"),
        };
        let _ = first_hash;
        let more = sched.schedule_blocks(13).expect("schedule next block");
        assert_eq!(more.len(), 1);
        assert_eq!(sched.in_flight_target_count(), 16);
        assert_eq!(sched.pending_target_count(), 3);

        // Single-peer per-peer limit of 16 enforced cleanly.
        let mut single = online_scheduler(false);
        single.add_peer(PeerId(1)).expect("p1");
        let _ = connect_ready_peer(&mut single, PeerId(1), 0, 1, PROTO_VERSION);
        assert_eq!(single.enqueue_validated_headers(&headers), Ok(20));
        let single_acts = single.schedule_blocks(10).expect("single");
        assert_eq!(single_acts.len(), 1);
        assert_eq!(
            single.peer_in_flight(PeerId(1)),
            Some(MAX_BLOCKS_IN_TRANSIT_PER_PEER)
        );
        assert_invariants(&sched);
        assert_invariants(&single);
    }

    #[test]
    fn peer_churn_backoff_progression_and_reorg_window_replacement() {
        let mut sched = online_scheduler(false);
        sched.add_peer(PeerId(1)).expect("p1");
        sched.add_peer(PeerId(2)).expect("p2");

        // Backoff progression: 1, 2, 4, 8, 16, 32, 60, 60 s.
        let mut now = 100u64;
        for &expected_delay in &[1u64, 2, 4, 8, 16, 32, 60, 60] {
            let OutboundAction::SendVersion { session_id, .. } =
                sched.connect_peer(PeerId(1), now, 0, now).expect("dial")
            else {
                panic!("SendVersion");
            };
            assert!(
                sched
                    .disconnect_peer(
                        PeerId(1),
                        session_id,
                        DisconnectReason::TransportClosed,
                        now
                    )
                    .is_some()
            );
            assert_eq!(sched.peer_retry_at(PeerId(1)), Some(now + expected_delay));
            assert_eq!(
                sched.connect_peer(PeerId(1), now + expected_delay - 1, 0, now + 1),
                Err(SyncError::Connect(ConnectError::BackoffWait))
            );
            now += expected_delay;
        }

        // Useful delivery resets backoff so next disconnect waits 1 s.
        let s1 = connect_ready_peer(&mut sched, PeerId(1), now, 500, PROTO_VERSION);
        now += 3;
        assert_eq!(
            sched.enqueue_validated_headers(&[header(10, 10), header(11, 11)]),
            Ok(2)
        );
        let _ = sched.schedule_blocks(now).expect("sched");
        let BlockReceipt::Accepted { ordered_ready, .. } =
            sched.on_block_received(PeerId(1), s1, now + 1, hash_for(10), 1_500)
        else {
            panic!("expected accepted")
        };
        assert_eq!(ordered_ready.len(), 1);
        let old_token = ordered_ready[0].tokens[0];
        assert_eq!(sched.peer_retry_at(PeerId(1)), Some(0));

        // Disconnect Peer 1 while 10 is still retained by host and 11 is in-flight:
        // 11's 4 MB is freed and reassigned to Peer 2; 10's 1_500 bytes stay charged!
        let s2 = connect_ready_peer(&mut sched, PeerId(2), now + 2, 600, PROTO_VERSION);
        let _ = sched.disconnect_peer(PeerId(1), s1, DisconnectReason::TransportClosed, now + 5);
        assert_eq!(sched.peer_retry_at(PeerId(1)), Some(now + 6)); // reset to 1 s!
        assert_eq!(sched.body_reserved_bytes(), 1_500);
        assert_eq!(sched.pending_target_count(), 1);

        // Stale disconnect for old s1 does NOT disturb reconnected Peer 1.
        let s1_reconn = connect_ready_peer(&mut sched, PeerId(1), now + 6, 501, PROTO_VERSION);
        assert!(
            sched
                .disconnect_peer(PeerId(1), s1, DisconnectReason::TransportClosed, now + 9)
                .is_none()
        );
        assert_eq!(sched.peer_phase(PeerId(1)), Some(Phase::Ready));
        let _ = s1_reconn;

        // Peer 2 picks up 11.
        let reassign = sched.schedule_blocks(now + 10).expect("reassign");
        assert_eq!(
            reassign,
            vec![OutboundAction::SendGetData {
                peer_id: PeerId(2),
                session_id: s2,
                items: vec![InvVector {
                    inv_type: MSG_WITNESS_BLOCK,
                    hash: hash_for(11)
                }],
            }]
        );

        // External candidate chain switch (reorg): 10 (already delivered!) and 11 (in-flight) replaced by 10', 11'.
        // The accepted payload stays charged when the window moves.
        let ready = sched
            .replace_candidate_window(&[header(10, 1010), header(11, 1011)])
            .expect("reorg");
        assert!(ready.is_empty());
        assert_eq!(sched.body_reserved_bytes(), 1_500);
        assert_eq!(sched.peer_in_flight(PeerId(2)), Some(0));
        assert_eq!(sched.pending_target_count(), 2);

        // Stale completion of abandoned 11 from Peer 2 is ignored.
        assert_eq!(
            sched.on_block_received(PeerId(2), s2, now + 11, hash_for(11), 2_000),
            BlockReceipt::Ignored(BlockIgnoreReason::UnrequestedOrStale)
        );
        // Host releases detached old block 10 -> frees final 1_500 bytes.
        assert_eq!(
            sched.release_body(old_token, 1_500),
            ReleaseOutcome::Freed(1_500)
        );
        assert_eq!(sched.body_reserved_bytes(), 0);

        // Removing an active peer retires its in-flight requests cleanly.
        let _ = sched.schedule_blocks(now + 12).expect("sched fork");
        assert_eq!(sched.in_flight_target_count(), 2);
        assert!(sched.remove_peer(PeerId(2), now + 13).is_some());
        assert!(sched.remove_peer(PeerId(1), now + 13).is_some());
        assert_eq!(sched.body_reserved_bytes(), 0);
        assert_eq!(sched.pending_target_count(), 2);
        assert_invariants(&sched);
    }

    #[test]
    fn record_peer_activity_prevents_idle_ping_during_sustained_stream_without_clearing_pong() {
        let mut sched = online_scheduler(true);
        let p = PeerId(1);
        sched.add_peer(p).unwrap();
        let now = 1_000;
        let sid = connect_ready_peer(&mut sched, p, now, 10, PROTO_VERSION);

        // Sustained activity every 30s past 240s (> 2 * IDLE_PING_SECS) must not trigger ping.
        for step in 1..=8 {
            let t = now + step * 30;
            sched.record_peer_activity(p, sid, t);
            let tick = sched.on_tick(t);
            assert!(
                tick.actions.is_empty(),
                "unexpected idle ping during active stream at t={t}: {:?}",
                tick.actions
            );
        }

        // Once genuinely idle past IDLE_PING_SECS, ping fires and later activity does NOT clear pending_ping.
        let idle_at = now + 240 + IDLE_PING_SECS;
        let ping_tick = sched.on_tick(idle_at);
        assert!(matches!(
            ping_tick.actions.as_slice(),
            [OutboundAction::SendPing { .. }]
        ));
        sched.record_peer_activity(p, sid, idle_at + 10);
        let timeout_tick = sched.on_tick(idle_at + PONG_TIMEOUT_SECS);
        assert!(matches!(
            timeout_tick.actions.as_slice(),
            [OutboundAction::Disconnect {
                reason: DisconnectReason::PongTimeout,
                ..
            }]
        ));
    }
}
