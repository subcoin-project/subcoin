//! Receive getdata on one configured outbound regtest connection.
use super::{
    AtomicBool, Duration, ErrorKind, Failure, Instant, Job, Ordering, Owner, Result, SocketAddr,
    SyncSender, now, thread,
};
use std::{
    io::{Read, Write},
    net::TcpStream,
};
use subcoin_crypto::ScriptVerifier;
use subcoin_p2p::{
    message::{self, NetAddr},
    packets,
    serving::{self, AdvertiseDecision},
    session::{
        Action, HANDSHAKE_TIMEOUT_SECS, InboundMessage, LOCAL_SERVE_SERVICES, LocalCapabilities,
        NODE_NETWORK_LIMITED, NODE_NONE, Network, Session,
    },
    sync::{MSG_BLOCK, MSG_WITNESS_BLOCK},
    wire,
};

type SessionResult<T> = std::result::Result<T, Failure>;
const MAX_ITEMS: usize = 16;
const USER_AGENT: &[u8] = b"/subcoin:0.1/";

const CMD_VERSION: [u8; 12] = *b"version\0\0\0\0\0";
const CMD_VERACK: [u8; 12] = *b"verack\0\0\0\0\0\0";
const CMD_PING: [u8; 12] = *b"ping\0\0\0\0\0\0\0\0";
const CMD_PONG: [u8; 12] = *b"pong\0\0\0\0\0\0\0\0";
const CMD_GETDATA: [u8; 12] = *b"getdata\0\0\0\0\0";
const CMD_BLOCK: [u8; 12] = *b"block\0\0\0\0\0\0\0";
const CMD_NOTFOUND: [u8; 12] = *b"notfound\0\0\0\0";

fn advertised_services(active_height: u32, consecutive_count: u32) -> Result<u64> {
    match serving::advertise_window(active_height, consecutive_count, true, true, true) {
        AdvertiseDecision::InvalidInput => Err(format!(
            "invalid retained window: height={active_height} count={consecutive_count}"
        )
        .into()),
        AdvertiseDecision::Valid(bits) if bits == NODE_NETWORK_LIMITED => Ok(LOCAL_SERVE_SERVICES),
        AdvertiseDecision::Valid(0) => Ok(NODE_NONE),
        AdvertiseDecision::Valid(other) => {
            Err(format!("unexpected advertise_window bits: {other:#x}").into())
        }
    }
}

fn net_addr(services: u64, addr: SocketAddr) -> NetAddr {
    match addr {
        SocketAddr::V4(v4) => NetAddr::ipv4(services, v4.ip().octets(), v4.port()),
        SocketAddr::V6(v6) => NetAddr {
            services,
            ip: v6.ip().octets(),
            port: v6.port(),
        },
    }
}

fn malformed(_: impl std::fmt::Debug) -> Failure {
    Failure::Peer("bad serving frame".into())
}

struct Link<'a> {
    network: Network,
    stream: TcpStream,
    stop: &'a AtomicBool,
    crypto: ScriptVerifier,
    until: Instant,
}

impl Link<'_> {
    fn transfer(
        &mut self,
        len: usize,
        deadline: Instant,
        mut part: impl FnMut(&mut TcpStream, usize) -> std::io::Result<usize>,
    ) -> SessionResult<()> {
        let mut pos = 0;
        while pos < len && !self.stop.load(Ordering::Acquire) && Instant::now() < deadline {
            match part(&mut self.stream, pos) {
                Ok(0) => break,
                Ok(n) => pos += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(_) => break,
            }
        }
        if pos != len || Instant::now() >= deadline || self.stop.load(Ordering::Acquire) {
            return Err(Failure::Peer(
                "serving transport closed or timed out".into(),
            ));
        }
        Ok(())
    }

    fn send(&mut self, command: [u8; 12], payload: &[u8]) -> SessionResult<()> {
        let end = self.until.min(Instant::now() + Duration::from_secs(30));
        let header = wire::encode_header(self.network, command, payload, &self.crypto)
            .map_err(|e| format!("outbound framing: {e:?}"))?;
        self.transfer(header.len(), end, |s, i| s.write(&header[i..]))?;
        self.transfer(payload.len(), end, |s, i| s.write(&payload[i..]))
    }

    fn receive<'a>(&mut self, bytes: &'a mut Vec<u8>) -> SessionResult<wire::Frame<'a>> {
        bytes.resize(24, 0);
        self.transfer(24, self.until, |s, i| s.read(&mut bytes[i..]))?;
        let header = wire::parse_header(
            self.network,
            bytes.as_slice().try_into().map_err(malformed)?,
        )
        .map_err(malformed)?;
        let size = header.payload_len as usize;
        bytes.resize(24 + size, 0);
        self.transfer(size, self.until, |s, i| s.read(&mut bytes[24 + i..]))?;
        wire::decode(self.network, bytes, &self.crypto)
            .map_err(malformed)?
            .ok_or_else(|| malformed(()))
    }

    fn getdata(
        &mut self,
        queue: &SyncSender<Job>,
        session: u64,
        sequence: &mut u64,
        enabled: bool,
        payload: &[u8],
    ) -> SessionResult<()> {
        let items = packets::decode_inv(payload).map_err(malformed)?;
        if !enabled || items.is_empty() {
            return Ok(());
        }
        let mut missing = vec![0u8];
        for item in items.into_iter().take(MAX_ITEMS) {
            if matches!(item.inv_type, MSG_BLOCK | MSG_WITNESS_BLOCK) {
                *sequence = sequence
                    .checked_add(1)
                    .ok_or_else(|| String::from("request overflow"))?;
                let request = *sequence;
                let block = Owner::Running(queue)
                    .call(None, move |chain| {
                        if chain.position()?.0.height < 288 {
                            return Ok(None);
                        }
                        // The pinned read checks this hash and body. Check the full window only before version.
                        Ok(Some(chain.peer_block(
                            session,
                            request,
                            item.hash,
                            item.inv_type == MSG_WITNESS_BLOCK,
                        )?))
                    })?
                    .ok_or_else(|| Failure::Peer("limited service lost".into()))?;
                if let Some(raw) = block {
                    self.send(CMD_BLOCK, &raw)?;
                    continue;
                }
            }
            missing[0] += 1;
            missing.extend(item.inv_type.to_le_bytes());
            missing.extend(item.hash);
        }
        if missing[0] != 0 {
            self.send(CMD_NOTFOUND, &missing)?
        }
        Ok(())
    }
}

fn exchange(
    addr: SocketAddr,
    queue: &SyncSender<Job>,
    stop: &AtomicBool,
    id: u64,
    network: Network,
) -> SessionResult<()> {
    let start = Instant::now();
    let nonce = crate::nonces::issue()?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).map_err(malformed)?;
    let slice = Some(Duration::from_millis(75));
    stream.set_read_timeout(slice).map_err(malformed)?;
    stream.set_write_timeout(slice).map_err(malformed)?;
    let mut link = Link {
        network,
        stream,
        stop,
        crypto: ScriptVerifier::new(),
        until: start + Duration::from_secs(HANDSHAKE_TIMEOUT_SECS),
    };
    let (height, count) = Owner::Running(queue).call(None, |c| c.peer_window())?;
    let services = advertised_services(height, count)?;
    let enabled = services == LOCAL_SERVE_SERVICES;
    let caps = LocalCapabilities {
        network,
        online: true,
        configured_peer: true,
        ibd: false,
        local_services: services,
        serve_fixture_enabled: true,
        retained_window_ok: enabled,
        host_ok: true,
        open_sessions: 0,
        retry_at: 0,
    };
    let mut state = Session::Idle;
    let wall = i64::try_from(now()?).map_err(|_| String::from("clock overflow"))?;
    let mut version = state
        .connect(caps, 0, wall, nonce.value())
        .map_err(|e| format!("serving config: {e:?}"))?;
    version.start_height = i32::try_from(height).map_err(|_| String::from("height overflow"))?;
    let payload = message::encode_version(
        version,
        net_addr(NODE_NONE, addr),
        NetAddr::ipv4(services, [0; 4], 0),
        USER_AGENT,
    )
    .map_err(|e| format!("version: {e:?}"))?;
    link.send(CMD_VERSION, &payload)?;
    let mut bytes =
        Vec::with_capacity(24 + subcoin_p2p::session::MAX_PROTOCOL_MESSAGE_LENGTH as usize);
    let mut request = 0;
    for _ in 0..512 {
        let frame = link.receive(&mut bytes)?;
        let msg = match frame.command {
            CMD_VERSION => message::decode_version(frame.payload)
                .map_or(InboundMessage::MalformedVersion, |v| {
                    InboundMessage::Version(v.peer)
                }),
            CMD_VERACK => InboundMessage::Verack {
                payload_len: frame.payload.len(),
            },
            CMD_GETDATA | CMD_PING => InboundMessage::Operational,
            _ => InboundMessage::Unknown,
        };
        if state.phase() == subcoin_p2p::session::Phase::WaitVer
            && let InboundMessage::Version(v) = msg
            && let Some(remote) = v.nonce
            && crate::nonces::is_local(remote)?
        {
            return Err(Failure::Peer("self connection".into()));
        }
        match state.on_message(start.elapsed().as_secs(), msg) {
            Action::Disconnect(e) => return Err(malformed(e)),
            Action::SendVerack => link.send(CMD_VERACK, &[])?,
            Action::HandshakeReady => link.until = Instant::now() + Duration::from_secs(90),
            Action::PassToReady if frame.command == CMD_PING => {
                let ready = state
                    .as_ready()
                    .ok_or_else(|| String::from("missing ready peer"))?;
                if let Some(n) = message::decode_ping(frame.payload, ready.negotiated_version())
                    .map_err(malformed)?
                {
                    link.send(CMD_PONG, &n.to_le_bytes())?;
                }
            }
            Action::PassToReady if frame.command == CMD_GETDATA => {
                link.getdata(queue, id, &mut request, enabled, frame.payload)?
            }
            _ => (),
        }
    }
    Ok(())
}

pub(super) fn run(
    addr: SocketAddr,
    queue: &SyncSender<Job>,
    stop: &AtomicBool,
    network: Network,
) -> Result<()> {
    if network == Network::Regtest && (!addr.ip().is_loopback() || addr.port() == 0) {
        return Err("expected loopback serve peer".into());
    }
    if addr.port() == 0 {
        return Err("expected nonzero serve peer port".into());
    }
    let mut id = 0u64;
    let mut delay = 1;
    while !stop.load(Ordering::Acquire) {
        id = id.checked_add(1).ok_or("session overflow")?;
        let start = Instant::now();
        if let Err(Failure::Host(e)) = exchange(addr, queue, stop, id, network) {
            return Err(e.into());
        }
        if start.elapsed() >= Duration::from_secs(10) {
            delay = 1
        }
        thread::park_timeout(Duration::from_secs(delay));
        delay = (delay * 2).min(60);
    }
    Ok(())
}
