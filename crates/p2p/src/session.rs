//! Pure Bitcoin P2P v1 outbound `version`/`verack` handshake state machine.
//! Operates on parsed messages/headers only; owns handshake phase and deadlines.

pub use crate::options::{NODE_WITNESS, SENDHEADERS_VERSION};

pub const PROTO_VERSION: i32 = 70016;
pub const MIN_PEER_PROTO_VERSION: i32 = 31800;
pub const BIP31_MIN_VERSION: u32 = 60001;
pub const MAX_PROTOCOL_MESSAGE_LENGTH: u32 = 4_000_000;
pub const MAX_USER_AGENT_LEN: usize = 256;
pub const MAX_SESSIONS: u8 = 8;
pub const HANDSHAKE_TIMEOUT_SECS: u64 = 10;
pub const IDLE_PING_SECS: u64 = 120;

pub const NODE_NONE: u64 = 0x0;
pub const NODE_NETWORK: u64 = 0x1;
pub const NODE_NETWORK_LIMITED: u64 = 0x400;
pub const NODE_P2P_V2: u64 = 0x800;
pub const LOCAL_SERVE_SERVICES: u64 = NODE_WITNESS | NODE_NETWORK_LIMITED;

const PROTO_VERSION_U32: u32 = 70016;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Regtest,
}

impl Network {
    pub const fn magic(self) -> [u8; 4] {
        match self {
            Self::Mainnet => [0xf9, 0xbe, 0xb4, 0xd9],
            Self::Regtest => [0xfa, 0xbf, 0xb5, 0xda],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    WaitVer,
    WaitAck,
    Ready,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalCapabilities {
    pub network: Network,
    pub online: bool,
    pub configured_peer: bool,
    pub ibd: bool,
    pub local_services: u64,
    pub serve_fixture_enabled: bool,
    pub retained_window_ok: bool,
    pub host_ok: bool,
    pub open_sessions: u8,
    pub retry_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboundVersion {
    pub version: i32,
    pub services: u64,
    pub timestamp: i64,
    pub nonce: u64,
    pub start_height: i32,
    pub relay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub magic: [u8; 4],
    pub command: [u8; 12],
    pub payload_len: u32,
}

/// Validates a 12-byte v1 command: non-empty printable ASCII (`0x20..=0x7e`) then all NULs.
pub fn is_valid_command(command: &[u8; 12]) -> bool {
    if command[0] == 0 {
        return false;
    }
    let mut seen_nul = false;
    for &b in command {
        if seen_nul {
            if b != 0 {
                return false;
            }
        } else if b == 0 {
            seen_nul = true;
        } else if !(0x20..=0x7e).contains(&b) {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerVersion {
    pub version: i32,
    pub services: u64,
    pub timestamp: i64,
    pub nonce: Option<u64>,
    pub user_agent_len: usize,
    pub start_height: i32,
    pub relay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundMessage {
    Version(PeerVersion),
    MalformedVersion,
    Verack { payload_len: usize },
    DeferredBip155,
    DeferredBip152,
    Block,
    Operational,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectError {
    Offline,
    Unconfigured,
    BadLocalSvc,
    SvcUnavailable,
    AlreadyActive,
    SessionLimit,
    BackoffWait,
    ClockOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatalError {
    BadMagic,
    BadCmd,
    Oversize02,
    BadChecksum,
    BadVersionFrame,
    ProtoTooOld,
    SelfNonce,
    BadServices,
    OooVerack,
    BadVerack,
    HsTimeout,
    ClockOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IgnoreReason {
    Closed,
    PreReady,
    DupVersion,
    DupVerack,
    DeferredBip155,
    DeferredBip152,
    UnreqBlock05,
    UnknownCmd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    SendVerack,
    HandshakeReady,
    PassToReady,
    Ignore(IgnoreReason),
    Disconnect(FatalError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitVer {
    network: Network,
    local_services: u64,
    local_nonce: u64,
    ibd: bool,
    handshake_deadline: u64,
}

impl WaitVer {
    pub const fn network(&self) -> Network {
        self.network
    }
    pub const fn local_services(&self) -> u64 {
        self.local_services
    }
    pub const fn local_nonce(&self) -> u64 {
        self.local_nonce
    }
    pub const fn handshake_deadline(&self) -> u64 {
        self.handshake_deadline
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitAck {
    network: Network,
    local_services: u64,
    negotiated_version: u32,
    peer_services: u64,
    peer_timestamp: u64,
    peer_start_height: i32,
    peer_relay: bool,
    handshake_deadline: u64,
}

impl WaitAck {
    pub const fn network(&self) -> Network {
        self.network
    }
    pub const fn local_services(&self) -> u64 {
        self.local_services
    }
    pub const fn negotiated_version(&self) -> u32 {
        self.negotiated_version
    }
    pub const fn peer_services(&self) -> u64 {
        self.peer_services
    }
    pub const fn peer_timestamp(&self) -> u64 {
        self.peer_timestamp
    }
    pub const fn handshake_deadline(&self) -> u64 {
        self.handshake_deadline
    }
}

/// Type-level proof that outbound v1 `version` and empty `verack` completed before timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ready {
    network: Network,
    local_services: u64,
    negotiated_version: u32,
    peer_services: u64,
    peer_timestamp: u64,
    peer_start_height: i32,
    peer_relay: bool,
    idle_deadline: u64,
}

impl Ready {
    pub const fn network(&self) -> Network {
        self.network
    }
    pub const fn local_services(&self) -> u64 {
        self.local_services
    }
    pub const fn negotiated_version(&self) -> u32 {
        self.negotiated_version
    }
    pub const fn peer_services(&self) -> u64 {
        self.peer_services
    }
    pub const fn peer_timestamp(&self) -> u64 {
        self.peer_timestamp
    }
    pub const fn peer_start_height(&self) -> i32 {
        self.peer_start_height
    }
    pub const fn peer_relay(&self) -> bool {
        self.peer_relay
    }
    pub const fn idle_deadline(&self) -> u64 {
        self.idle_deadline
    }
    pub const fn supports_bip31(&self) -> bool {
        self.negotiated_version >= BIP31_MIN_VERSION
    }
    pub const fn supports_sendheaders(&self) -> bool {
        self.negotiated_version >= SENDHEADERS_VERSION
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed {
    reason: FatalError,
}

impl Closed {
    pub const fn reason(&self) -> FatalError {
        self.reason
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Session {
    #[default]
    Idle,
    WaitVer(WaitVer),
    WaitAck(WaitAck),
    Ready(Ready),
    Closed(Closed),
}

impl Session {
    pub const fn new() -> Self {
        Self::Idle
    }

    pub const fn phase(&self) -> Phase {
        match self {
            Self::Idle => Phase::Idle,
            Self::WaitVer(_) => Phase::WaitVer,
            Self::WaitAck(_) => Phase::WaitAck,
            Self::Ready(_) => Phase::Ready,
            Self::Closed(_) => Phase::Closed,
        }
    }

    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    pub const fn as_ready(&self) -> Option<&Ready> {
        match self {
            Self::Ready(r) => Some(r),
            _ => None,
        }
    }

    pub const fn handshake_deadline(&self) -> Option<u64> {
        match self {
            Self::WaitVer(s) => Some(s.handshake_deadline),
            Self::WaitAck(s) => Some(s.handshake_deadline),
            Self::Idle | Self::Ready(_) | Self::Closed(_) => None,
        }
    }

    /// PE-00/PE-01/PE-11 outbound entry gate; leaves state unchanged on rejection.
    pub fn connect(
        &mut self,
        caps: LocalCapabilities,
        now: u64,
        wall_time: i64,
        local_nonce: u64,
    ) -> Result<OutboundVersion, ConnectError> {
        if !caps.online {
            return Err(ConnectError::Offline);
        }
        if !caps.configured_peer {
            return Err(ConnectError::Unconfigured);
        }
        match caps.local_services {
            NODE_NONE => {}
            LOCAL_SERVE_SERVICES => {
                if caps.network != Network::Regtest || !caps.serve_fixture_enabled {
                    return Err(ConnectError::BadLocalSvc);
                }
                if !caps.retained_window_ok || !caps.host_ok {
                    return Err(ConnectError::SvcUnavailable);
                }
            }
            _ => return Err(ConnectError::BadLocalSvc),
        }
        if !matches!(self, Self::Idle | Self::Closed(_)) {
            return Err(ConnectError::AlreadyActive);
        }
        if caps.open_sessions >= MAX_SESSIONS {
            return Err(ConnectError::SessionLimit);
        }
        if now < caps.retry_at {
            return Err(ConnectError::BackoffWait);
        }
        let Some(handshake_deadline) = now.checked_add(HANDSHAKE_TIMEOUT_SECS) else {
            return Err(ConnectError::ClockOverflow);
        };
        *self = Self::WaitVer(WaitVer {
            network: caps.network,
            local_services: caps.local_services,
            local_nonce,
            ibd: caps.ibd,
            handshake_deadline,
        });
        Ok(OutboundVersion {
            version: PROTO_VERSION,
            services: caps.local_services,
            timestamp: wall_time,
            nonce: local_nonce,
            start_height: 0,
            relay: false,
        })
    }

    pub fn on_tick(&mut self, now: u64) -> Action {
        if let Some(hsd) = self.handshake_deadline()
            && now >= hsd
        {
            return self.close(FatalError::HsTimeout);
        }
        Action::None
    }

    /// PE-02 header gate in PE-00 precedence: closed -> tick -> magic -> command -> length.
    pub fn on_frame_header(&mut self, now: u64, header: FrameHeader) -> Action {
        let Some(net) = self.active_network() else {
            return Action::Ignore(IgnoreReason::Closed);
        };
        if let Action::Disconnect(err) = self.on_tick(now) {
            return Action::Disconnect(err);
        }
        if header.magic != net.magic() {
            return self.close(FatalError::BadMagic);
        }
        if !is_valid_command(&header.command) {
            return self.close(FatalError::BadCmd);
        }
        if header.payload_len > MAX_PROTOCOL_MESSAGE_LENGTH {
            return self.close(FatalError::Oversize02);
        }
        Action::None
    }

    pub fn on_bad_checksum(&mut self, now: u64) -> Action {
        if self.active_network().is_none() {
            return Action::Ignore(IgnoreReason::Closed);
        }
        if let Action::Disconnect(err) = self.on_tick(now) {
            return Action::Disconnect(err);
        }
        self.close(FatalError::BadChecksum)
    }

    /// Dispatches a parsed inbound message after PE-12 tick-before-input enforcement.
    pub fn on_message(&mut self, now: u64, msg: InboundMessage) -> Action {
        if self.active_network().is_none() {
            return Action::Ignore(IgnoreReason::Closed);
        }
        if let Action::Disconnect(err) = self.on_tick(now) {
            return Action::Disconnect(err);
        }
        match msg {
            InboundMessage::DeferredBip155 => return Action::Ignore(IgnoreReason::DeferredBip155),
            InboundMessage::DeferredBip152 => return Action::Ignore(IgnoreReason::DeferredBip152),
            InboundMessage::Unknown => return Action::Ignore(IgnoreReason::UnknownCmd),
            _ => {}
        }
        match *self {
            Self::WaitVer(st) => match msg {
                InboundMessage::Version(pv) => self.accept_version(st, pv),
                InboundMessage::MalformedVersion => self.close(FatalError::BadVersionFrame),
                InboundMessage::Verack { .. } => self.close(FatalError::OooVerack),
                InboundMessage::Block => Action::Ignore(IgnoreReason::UnreqBlock05),
                InboundMessage::Operational => Action::Ignore(IgnoreReason::PreReady),
                InboundMessage::DeferredBip155
                | InboundMessage::DeferredBip152
                | InboundMessage::Unknown => Action::None,
            },
            Self::WaitAck(st) => match msg {
                InboundMessage::Version(_) | InboundMessage::MalformedVersion => {
                    Action::Ignore(IgnoreReason::DupVersion)
                }
                InboundMessage::Verack { payload_len } => self.accept_verack(st, now, payload_len),
                InboundMessage::Block => Action::Ignore(IgnoreReason::UnreqBlock05),
                InboundMessage::Operational => Action::Ignore(IgnoreReason::PreReady),
                InboundMessage::DeferredBip155
                | InboundMessage::DeferredBip152
                | InboundMessage::Unknown => Action::None,
            },
            Self::Ready(_) => match msg {
                InboundMessage::Version(_) | InboundMessage::MalformedVersion => {
                    Action::Ignore(IgnoreReason::DupVersion)
                }
                InboundMessage::Verack { .. } => Action::Ignore(IgnoreReason::DupVerack),
                InboundMessage::Block | InboundMessage::Operational => Action::PassToReady,
                InboundMessage::DeferredBip155
                | InboundMessage::DeferredBip152
                | InboundMessage::Unknown => Action::None,
            },
            Self::Idle | Self::Closed(_) => Action::Ignore(IgnoreReason::Closed),
        }
    }

    const fn active_network(&self) -> Option<Network> {
        match self {
            Self::WaitVer(s) => Some(s.network),
            Self::WaitAck(s) => Some(s.network),
            Self::Ready(s) => Some(s.network),
            Self::Idle | Self::Closed(_) => None,
        }
    }

    fn accept_version(&mut self, st: WaitVer, pv: PeerVersion) -> Action {
        if pv.user_agent_len > MAX_USER_AGENT_LEN {
            return self.close(FatalError::BadVersionFrame);
        }
        if pv.version < MIN_PEER_PROTO_VERSION {
            return self.close(FatalError::ProtoTooOld);
        }
        if pv.nonce == Some(st.local_nonce) {
            return self.close(FatalError::SelfNonce);
        }
        let has_witness = (pv.services & NODE_WITNESS) != 0;
        let has_network = (pv.services & NODE_NETWORK) != 0;
        let has_limited = (pv.services & NODE_NETWORK_LIMITED) != 0;
        let svc_ok = if st.ibd {
            has_witness && has_network
        } else {
            has_witness && (has_network || has_limited)
        };
        if !svc_ok {
            return self.close(FatalError::BadServices);
        }
        let negotiated_version = PROTO_VERSION_U32.min(pv.version as u32);
        let peer_timestamp = if pv.timestamp < 0 {
            0
        } else {
            pv.timestamp as u64
        };
        *self = Self::WaitAck(WaitAck {
            network: st.network,
            local_services: st.local_services,
            negotiated_version,
            peer_services: pv.services,
            peer_timestamp,
            peer_start_height: pv.start_height,
            peer_relay: pv.relay,
            handshake_deadline: st.handshake_deadline,
        });
        Action::SendVerack
    }

    fn accept_verack(&mut self, st: WaitAck, now: u64, payload_len: usize) -> Action {
        if payload_len != 0 {
            return self.close(FatalError::BadVerack);
        }
        let Some(idle_deadline) = now.checked_add(IDLE_PING_SECS) else {
            return self.close(FatalError::ClockOverflow);
        };
        *self = Self::Ready(Ready {
            network: st.network,
            local_services: st.local_services,
            negotiated_version: st.negotiated_version,
            peer_services: st.peer_services,
            peer_timestamp: st.peer_timestamp,
            peer_start_height: st.peer_start_height,
            peer_relay: st.peer_relay,
            idle_deadline,
        });
        Action::HandshakeReady
    }

    fn close(&mut self, reason: FatalError) -> Action {
        *self = Self::Closed(Closed { reason });
        Action::Disconnect(reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL_NONCE: u64 = 0x0102_0304_0506_0708;

    fn caps(network: Network, ibd: bool) -> LocalCapabilities {
        LocalCapabilities {
            network,
            online: true,
            configured_peer: true,
            ibd,
            local_services: NODE_NONE,
            serve_fixture_enabled: false,
            retained_window_ok: false,
            host_ok: true,
            open_sessions: 0,
            retry_at: 0,
        }
    }

    fn pv(version: i32, services: u64, timestamp: i64, nonce: Option<u64>) -> PeerVersion {
        PeerVersion {
            version,
            services,
            timestamp,
            nonce,
            user_agent_len: 16,
            start_height: 100,
            relay: false,
        }
    }

    #[test]
    fn t01_t02_t03_t04_entry_and_profile_gating() {
        let mut s = Session::new();
        let mut c = caps(Network::Mainnet, true);
        c.online = false;
        assert_eq!(s.connect(c, 10, 0, LOCAL_NONCE), Err(ConnectError::Offline));
        assert_eq!(s.phase(), Phase::Idle);

        c.online = true;
        c.configured_peer = false;
        assert_eq!(
            s.connect(c, 10, 0, LOCAL_NONCE),
            Err(ConnectError::Unconfigured)
        );

        c.configured_peer = true;
        for bad in [NODE_NETWORK, NODE_P2P_V2, LOCAL_SERVE_SERVICES, 0x10] {
            c.local_services = bad;
            assert_eq!(
                s.connect(c, 10, 0, LOCAL_NONCE),
                Err(ConnectError::BadLocalSvc)
            );
        }

        let mut r = caps(Network::Regtest, false);
        r.local_services = LOCAL_SERVE_SERVICES;
        assert_eq!(
            s.connect(r, 10, 0, LOCAL_NONCE),
            Err(ConnectError::BadLocalSvc)
        );
        r.serve_fixture_enabled = true;
        assert_eq!(
            s.connect(r, 10, 0, LOCAL_NONCE),
            Err(ConnectError::SvcUnavailable)
        );
        r.retained_window_ok = true;
        r.open_sessions = MAX_SESSIONS;
        assert_eq!(
            s.connect(r, 10, 0, LOCAL_NONCE),
            Err(ConnectError::SessionLimit)
        );
        r.open_sessions = 0;
        r.retry_at = 11;
        assert_eq!(
            s.connect(r, 10, 0, LOCAL_NONCE),
            Err(ConnectError::BackoffWait)
        );
        r.retry_at = 10;
        assert_eq!(
            s.connect(r, u64::MAX - 5, 0, LOCAL_NONCE),
            Err(ConnectError::ClockOverflow)
        );

        let out = s.connect(r, 10, 1_700_000_000, LOCAL_NONCE);
        assert_eq!(
            out,
            Ok(OutboundVersion {
                version: PROTO_VERSION,
                services: LOCAL_SERVE_SERVICES,
                timestamp: 1_700_000_000,
                nonce: LOCAL_NONCE,
                start_height: 0,
                relay: false,
            })
        );
        assert_eq!(s.phase(), Phase::WaitVer);
        assert_eq!(s.handshake_deadline(), Some(20));
    }

    #[test]
    fn t07_t08_t09_t10_framing_header_and_checksum() {
        let mut s = Session::new();
        let ok_hdr = FrameHeader {
            magic: Network::Mainnet.magic(),
            command: *b"version\0\0\0\0\0",
            payload_len: 0,
        };
        assert_eq!(
            s.on_frame_header(0, ok_hdr),
            Action::Ignore(IgnoreReason::Closed)
        );
        assert_eq!(s.on_bad_checksum(0), Action::Ignore(IgnoreReason::Closed));

        assert!(
            s.connect(caps(Network::Mainnet, true), 1, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_frame_header(
                2,
                FrameHeader {
                    magic: Network::Regtest.magic(),
                    ..ok_hdr
                }
            ),
            Action::Disconnect(FatalError::BadMagic)
        );
        assert_eq!(s.phase(), Phase::Closed);

        for bad_cmd in [
            *b"\0\0\0\0\0\0\0\0\0\0\0\0",
            *b"ver\x1f\0\0\0\0\0\0\0\0",
            *b"ver\0a\0\0\0\0\0\0\0",
        ] {
            assert!(
                s.connect(caps(Network::Mainnet, true), 2, 0, LOCAL_NONCE)
                    .is_ok()
            );
            assert_eq!(
                s.on_frame_header(
                    3,
                    FrameHeader {
                        command: bad_cmd,
                        ..ok_hdr
                    }
                ),
                Action::Disconnect(FatalError::BadCmd)
            );
        }

        assert!(
            s.connect(caps(Network::Mainnet, true), 3, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_frame_header(
                4,
                FrameHeader {
                    payload_len: MAX_PROTOCOL_MESSAGE_LENGTH,
                    ..ok_hdr
                }
            ),
            Action::None
        );
        assert_eq!(
            s.on_frame_header(
                4,
                FrameHeader {
                    payload_len: MAX_PROTOCOL_MESSAGE_LENGTH + 1,
                    ..ok_hdr
                }
            ),
            Action::Disconnect(FatalError::Oversize02)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 4, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_bad_checksum(5),
            Action::Disconnect(FatalError::BadChecksum)
        );
        assert_eq!(
            s.on_message(5, InboundMessage::Operational),
            Action::Ignore(IgnoreReason::Closed)
        );
    }

    #[test]
    fn t11_t12_t13_t14_t15_t36_version_rules() {
        let mut s = Session::new();
        assert!(
            s.connect(caps(Network::Mainnet, true), 1, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(2, InboundMessage::Version(pv(31799, 0x9, 10, Some(9)))),
            Action::Disconnect(FatalError::ProtoTooOld)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 2, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(
                3,
                InboundMessage::Version(pv(70016, 0x9, 10, Some(LOCAL_NONCE)))
            ),
            Action::Disconnect(FatalError::SelfNonce)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 3, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(
                4,
                InboundMessage::Version(pv(70016, LOCAL_SERVE_SERVICES, 10, Some(9)))
            ),
            Action::Disconnect(FatalError::BadServices)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 4, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(5, InboundMessage::MalformedVersion),
            Action::Disconnect(FatalError::BadVersionFrame)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 5, 0, LOCAL_NONCE)
                .is_ok()
        );
        let mut overlong_ua = pv(70016, 0x9, 10, None);
        overlong_ua.user_agent_len = MAX_USER_AGENT_LEN + 1;
        assert_eq!(
            s.on_message(6, InboundMessage::Version(overlong_ua)),
            Action::Disconnect(FatalError::BadVersionFrame)
        );

        // T12: ver==31800, negative ts clamped to 0, NODE_P2P_V2 (0x809) stays on v1.
        assert!(
            s.connect(caps(Network::Mainnet, true), 10, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(
                11,
                InboundMessage::Version(pv(31800, 0x809, i64::MIN, None))
            ),
            Action::SendVerack
        );
        assert_eq!(s.phase(), Phase::WaitAck);
        assert_eq!(
            s.on_message(12, InboundMessage::Verack { payload_len: 0 }),
            Action::HandshakeReady
        );
        let Some(rdy) = s.as_ready() else {
            panic!("expected Ready")
        };
        assert_eq!(
            (
                rdy.negotiated_version(),
                rdy.peer_timestamp(),
                rdy.idle_deadline()
            ),
            (31800, 0, 132)
        );
        assert!(!rdy.supports_bip31() && !rdy.supports_sendheaders());

        // T15: catch-up (ibd=false) accepts 0x408; caps negotiated version at 70016.
        let mut s2 = Session::new();
        assert!(
            s2.connect(caps(Network::Mainnet, false), 10, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s2.on_message(
                11,
                InboundMessage::Version(pv(80000, LOCAL_SERVE_SERVICES, 5, Some(7)))
            ),
            Action::SendVerack
        );
        assert_eq!(
            s2.on_message(12, InboundMessage::Verack { payload_len: 0 }),
            Action::HandshakeReady
        );
        let Some(rdy2) = s2.as_ready() else {
            panic!("expected Ready")
        };
        assert_eq!(rdy2.negotiated_version(), 70016);
        assert!(rdy2.supports_bip31() && rdy2.supports_sendheaders());
    }

    #[test]
    fn t16_t17_t32_t37_order_duplicates_and_deferred() {
        let mut s = Session::new();
        assert!(
            s.connect(caps(Network::Mainnet, true), 0, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(1, InboundMessage::Verack { payload_len: 0 }),
            Action::Disconnect(FatalError::OooVerack)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 1, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(2, InboundMessage::DeferredBip155),
            Action::Ignore(IgnoreReason::DeferredBip155)
        );
        assert_eq!(
            s.on_message(2, InboundMessage::DeferredBip152),
            Action::Ignore(IgnoreReason::DeferredBip152)
        );
        assert_eq!(
            s.on_message(2, InboundMessage::Operational),
            Action::Ignore(IgnoreReason::PreReady)
        );
        assert_eq!(
            s.on_message(2, InboundMessage::Block),
            Action::Ignore(IgnoreReason::UnreqBlock05)
        );
        assert_eq!(
            s.on_message(2, InboundMessage::Unknown),
            Action::Ignore(IgnoreReason::UnknownCmd)
        );
        assert_eq!(
            s.on_message(2, InboundMessage::Version(pv(70012, 0x9, 1, Some(2)))),
            Action::SendVerack
        );
        assert_eq!(
            s.on_message(3, InboundMessage::Version(pv(70012, 0x9, 1, Some(2)))),
            Action::Ignore(IgnoreReason::DupVersion)
        );
        assert_eq!(
            s.on_message(3, InboundMessage::Verack { payload_len: 1 }),
            Action::Disconnect(FatalError::BadVerack)
        );

        assert!(
            s.connect(caps(Network::Mainnet, true), 4, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(5, InboundMessage::Version(pv(70011, 0x9, 1, Some(2)))),
            Action::SendVerack
        );
        assert_eq!(
            s.on_message(6, InboundMessage::Verack { payload_len: 0 }),
            Action::HandshakeReady
        );
        assert!(!s.as_ready().is_none_or(Ready::supports_sendheaders));
        assert_eq!(
            s.on_message(7, InboundMessage::Version(pv(70011, 0x9, 1, Some(2)))),
            Action::Ignore(IgnoreReason::DupVersion)
        );
        assert_eq!(
            s.on_message(7, InboundMessage::Verack { payload_len: 0 }),
            Action::Ignore(IgnoreReason::DupVerack)
        );
        assert_eq!(s.on_message(7, InboundMessage::Block), Action::PassToReady);
    }

    #[test]
    fn t31_handshake_timeout_and_overflow() {
        let mut s = Session::new();
        assert!(
            s.connect(caps(Network::Mainnet, true), 100, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(s.on_tick(109), Action::None);
        assert_eq!(
            s.on_message(110, InboundMessage::Version(pv(70016, 0x9, 0, Some(2)))),
            Action::Disconnect(FatalError::HsTimeout)
        );

        // Simultaneous verack at exact deadline equality fails with HS_TIMEOUT (PE-12).
        assert!(
            s.connect(caps(Network::Mainnet, true), 200, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(205, InboundMessage::Version(pv(70016, 0x9, 0, Some(2)))),
            Action::SendVerack
        );
        assert_eq!(
            s.on_message(210, InboundMessage::Verack { payload_len: 0 }),
            Action::Disconnect(FatalError::HsTimeout)
        );
        assert!(!s.is_ready());

        // Ready disarms handshake timeout; idle deadline checked-add overflow closes cleanly.
        assert!(
            s.connect(caps(Network::Mainnet, true), 300, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s.on_message(301, InboundMessage::Version(pv(70016, 0x9, 0, Some(2)))),
            Action::SendVerack
        );
        assert_eq!(
            s.on_message(302, InboundMessage::Verack { payload_len: 0 }),
            Action::HandshakeReady
        );
        assert_eq!(s.on_tick(1000), Action::None);

        let mut s2 = Session::new();
        assert!(
            s2.connect(caps(Network::Mainnet, true), u64::MAX - 50, 0, LOCAL_NONCE)
                .is_ok()
        );
        assert_eq!(
            s2.on_message(
                u64::MAX - 45,
                InboundMessage::Version(pv(70016, 0x9, 0, Some(2)))
            ),
            Action::SendVerack
        );
        assert_eq!(
            s2.on_message(u64::MAX - 44, InboundMessage::Verack { payload_len: 0 }),
            Action::Disconnect(FatalError::ClockOverflow)
        );
    }
}
