//! Outbound connections (loopback-only on regtest; explicit addresses on mainnet).
//! Chainstate admits each header before a body request.

mod window;

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use subcoin_crypto::{ScriptVerifier, StreamChecksum};
use subcoin_node::direct::{Query, Replay, Value};
use subcoin_p2p::inbound::{CompleteFrame, FeedEvent, InboundError, InboundFramer};
use subcoin_p2p::message::{self, NetAddr};
use subcoin_p2p::packets;
use subcoin_p2p::session::{HANDSHAKE_TIMEOUT_SECS, InboundMessage, NODE_NONE, Network, Phase};
use subcoin_p2p::sync::{
    BLOCK_TIMEOUT_SECS, BlockHash, BlockReceipt, DisconnectReason, HEADERS_TIMEOUT_SECS,
    HeaderAdmission, HeaderLocator, InvReceipt, MSG_BLOCK, MSG_WITNESS_BLOCK, OrderedBody,
    OutboundAction, PeerId, ReleaseOutcome, SchedulerConfig, SessionId, SyncScheduler,
    ValidatedHeader,
};
use subcoin_p2p::wire;

const READ_CHUNK_LEN: usize = 8192;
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
}

impl Peer {
    pub fn connect(
        addr: SocketAddr,
        height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
    ) -> Result<Self, String> {
        Self::connect_slot(addr, height, now, locator, network, 0)
    }

    fn connect_slot(
        addr: SocketAddr,
        height: u32,
        now: u64,
        locator: HeaderLocator,
        network: Network,
        slot: usize,
    ) -> Result<Self, String> {
        if addr.port() == 0 {
            return Err("nonzero port required".into());
        }
        if network == Network::Regtest && !addr.ip().is_loopback() {
            return Err("loopback peer required on regtest".into());
        }
        let start_height =
            i32::try_from(height).map_err(|_| "start height overflow".to_string())?;
        let wall_time = i64::try_from(now).map_err(|_| "timestamp overflow".to_string())?;
        let hs_timeout = Duration::from_secs(HANDSHAKE_TIMEOUT_SECS);
        let started = Instant::now();
        let deadline = started
            .checked_add(hs_timeout)
            .ok_or_else(|| "clock overflow".to_string())?;
        let nonce = crate::nonces::issue()?;
        let stream =
            TcpStream::connect_timeout(&addr, hs_timeout).map_err(|e| format!("connect: {e}"))?;
        let _ = stream.set_nodelay(true);
        let id = PeerId(slot as u64 + 1);
        let mut config = SchedulerConfig::new(network);
        config.online = true;
        config.max_target_window = subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize;
        let mut scheduler =
            SyncScheduler::new(config).map_err(|e| format!("scheduler config: {e:?}"))?;
        scheduler
            .add_peer(id)
            .map_err(|e| format!("add peer: {e:?}"))?;
        let connect_action = scheduler
            .connect_peer(id, 0, wall_time, nonce.value())
            .map_err(|e| format!("session connect: {e:?}"))?;
        let session_id = match &connect_action {
            OutboundAction::SendVersion { session_id, .. } => *session_id,
            other => return Err(format!("unexpected connect action: {other:?}")),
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
        };
        peer.execute_action(connect_action, deadline)?;
        while peer.scheduler.peer_phase(id) != Some(Phase::Ready) {
            let frame = peer.read_frame(deadline)?;
            let elapsed = peer.elapsed_secs();
            let action = match frame.command {
                CMD_VERSION => {
                    if peer.scheduler.peer_phase(id) == Some(Phase::WaitVer)
                        && let Ok(version) = message::decode_version(&frame.payload)
                        && let Some(remote) = version.peer.nonce
                        && crate::nonces::is_local(remote)?
                    {
                        return Err(peer.fail("self connection"));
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
                peer.execute_action(action, deadline)?;
            }
        }
        Ok(peer)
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
            .fetch_batch(&[target])?
            .pop()
            .ok_or("missing ordered body")?;
        self.active_body = Some(body);
        Ok(payload)
    }

    /// Release credit after consuming the body or handing it to separately
    /// bounded history staging. Publication can follow the handoff.
    pub fn finish_block(&mut self) -> Result<(), String> {
        let body = self.active_body.take().ok_or("no active block to finish")?;
        self.release_ordered_body(body)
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
        let mut buf = [0; READ_CHUNK_LEN];
        loop {
            self.drive_tick(deadline)?;
            let rem = remaining(deadline).map_err(|e| self.fail(e))?;
            self.stream
                .set_read_timeout(Some(rem.min(TICK_POLL_INTERVAL)))
                .map_err(|e| self.fail(format!("read timeout: {e}")))?;
            // Stop at the next framing boundary, including the block prefix before allocation.
            let outside = self.scheduler.effective_reserved_bytes() as usize;
            let take = self.framer.read_allowance(outside, buf.len());
            if take == 0 {
                return Err(self.fail("inbound read allowance exhausted"));
            }
            let n = match self.stream.read(&mut buf[..take]) {
                Ok(0) => return Err(self.fail("peer disconnected")),
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::Interrupted | ErrorKind::TimedOut | ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(self.fail(format!("read failed: {e}"))),
            };
            remaining(deadline).map_err(|e| self.fail(e))?;
            self.drive_tick(deadline)?;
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
                .map_err(|err| self.handle_inbound_error(err, now))?;
            if fed.consumed != n {
                return Err(self.fail("partial frame consumption"));
            }
            match fed.event {
                FeedEvent::Frame(frame) => return Ok(frame),
                FeedEvent::DiscardedBlock => {
                    if let Some(action) = self.scheduler.on_deferred_or_unknown(
                        self.id,
                        self.session_id,
                        now,
                        InboundMessage::Block,
                    ) {
                        self.execute_action(action, deadline)?;
                    }
                }
                FeedEvent::Backpressure(reason) => {
                    return Err(self.fail(format!("inbound backpressure: {reason:?}")));
                }
                FeedEvent::NeedMore => {}
            }
        }
    }

    fn handle_inbound_error(&mut self, err: InboundError, now: u64) -> String {
        match err {
            InboundError::BadChecksum => {
                let _ = self
                    .scheduler
                    .on_bad_checksum(self.id, self.session_id, now);
                self.fail("bad frame checksum")
            }
            other => self.fail(format!("inbound frame error: {other:?}")),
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
        window_page(4, false);
    }

    #[test]
    fn window_ignores_empty_short_and_divergent_peers_after_full_page() {
        window_page(0, false);
        window_page(2, false);
        window_page(4, true);
    }
}
