//! Bounded, incremental, no-socket Bitcoin P2P v1 inbound frame assembly.
//! Use `feed_scheduled` to stream unsolicited blocks without a body allocation.

use crate::session::{FrameHeader, Network};
use crate::wire::{WireError, can_read, parse_header};
use subcoin_primitives::Crypto;

const DISCARD_CHUNK: usize = 64 * 1024;
type StreamHash<'a> = dyn FnMut(&[u8], bool) -> [u8; 32] + 'a;

pub const HEADER_LEN: usize = 24;
pub const BLOCK_HEADER_LEN: usize = 80;
pub const MIN_BLOCK_LEN: usize = 81;
pub const MAX_RX_CAP: usize = crate::budget::CAP;
pub const BLOCK_COMMAND: [u8; 12] = *b"block\0\0\0\0\0\0\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockPrefix<'a> {
    pub hash: [u8; 32],
    pub header_bytes: &'a [u8; BLOCK_HEADER_LEN],
    pub payload_len: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation<M> {
    pub reserved_bytes: usize,
    pub meta: M,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockInfo<M> {
    pub hash: [u8; 32],
    pub reservation: Option<Reservation<M>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CompleteFrame<M> {
    pub command: [u8; 12],
    pub payload: Vec<u8>,
    pub block: Option<BlockInfo<M>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackpressureReason {
    CapLimit,
    UnmatchedBlockCap,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FeedEvent<M> {
    NeedMore,
    Backpressure(BackpressureReason),
    Frame(CompleteFrame<M>),
    DiscardedBlock,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FeedResult<M> {
    pub consumed: usize,
    pub event: FeedEvent<M>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundError {
    Closed,
    BadMagic,
    BadCommand,
    Oversize,
    ShortBlock,
    BadChecksum,
    BlockHashMismatch,
    InvalidReservation,
    AllocFailed,
}

impl InboundError {
    pub const fn is_peer_misbehavior(&self) -> bool {
        match self {
            InboundError::BadMagic
            | InboundError::BadCommand
            | InboundError::Oversize
            | InboundError::ShortBlock
            | InboundError::BadChecksum
            | InboundError::BlockHashMismatch => true,
            InboundError::AllocFailed | InboundError::InvalidReservation | InboundError::Closed => {
                false
            }
        }
    }
}

struct BlockMatch<M> {
    prefix_hash: [u8; 32],
    reservation: Option<Reservation<M>>,
}

enum State<M> {
    Header {
        buf: [u8; HEADER_LEN],
        len: usize,
    },
    BlockPrefix {
        header: FrameHeader,
        checksum: [u8; 4],
        buf: [u8; BLOCK_HEADER_LEN],
        len: usize,
    },
    PendingAlloc {
        header: FrameHeader,
        checksum: [u8; 4],
        block: Option<([u8; BLOCK_HEADER_LEN], BlockMatch<M>)>,
    },
    Body {
        header: FrameHeader,
        checksum: [u8; 4],
        payload: Vec<u8>,
        block: Option<BlockMatch<M>>,
    },
    Discard {
        remaining: usize,
        checksum: [u8; 4],
    },
    Closed,
}

/// Incremental v1 frame assembler. Caller supplies `outside` covering all other charged buffers,
/// control traffic, and all open reservations (including any reservation this frame may match).
pub struct InboundFramer<M> {
    network: Network,
    state: State<M>,
}

impl<M> InboundFramer<M> {
    pub const fn new(network: Network) -> Self {
        Self {
            network,
            state: State::Header {
                buf: [0; HEADER_LEN],
                len: 0,
            },
        }
    }

    pub const fn is_closed(&self) -> bool {
        matches!(self.state, State::Closed)
    }
    /// True iff the framer is at a clean frame boundary with zero buffered or discarded state.
    pub const fn is_idle(&self) -> bool {
        matches!(self.state, State::Header { len: 0, .. })
    }
    pub fn close(&mut self) {
        self.state = State::Closed;
    }
    pub fn reset(&mut self) {
        self.state = State::Header {
            buf: [0; HEADER_LEN],
            len: 0,
        };
    }

    pub fn buffered_bytes(&self) -> usize {
        match &self.state {
            State::Header { len, .. } | State::BlockPrefix { len, .. } => *len,
            State::PendingAlloc { block, .. } => {
                if block.is_some() {
                    BLOCK_HEADER_LEN
                } else {
                    0
                }
            }
            State::Body { payload, .. } => payload.len(),
            State::Discard { .. } | State::Closed => 0,
        }
    }

    pub fn allocated_bytes(&self) -> usize {
        match &self.state {
            State::Body { payload, .. } => payload.capacity(),
            _ => 0,
        }
    }

    pub fn owned_reservation(&self) -> usize {
        match &self.state {
            State::PendingAlloc {
                block: Some((_, m)),
                ..
            }
            | State::Body { block: Some(m), .. } => {
                m.reservation.as_ref().map_or(0, |r| r.reserved_bytes)
            }
            _ => 0,
        }
    }

    /// Maximum bytes safe to read for the current framing stage, bounded by `can_read` and `max_chunk`.
    pub fn read_allowance(&self, outside: usize, max_chunk: usize) -> usize {
        if max_chunk == 0 {
            return 0;
        }
        let raw = match &self.state {
            State::Closed => 0,
            State::Discard { remaining, .. } => {
                allowance_for(outside, 0, 0, (*remaining).min(DISCARD_CHUNK))
            }
            State::Header { len, .. } => allowance_for(outside, 0, *len, HEADER_LEN - *len),
            State::BlockPrefix { len, .. } => {
                allowance_for(outside, 0, *len, BLOCK_HEADER_LEN - *len)
            }
            State::PendingAlloc { header, block, .. } => {
                let owned = self.owned_reservation();
                let Some(outside_excl) = outside.checked_sub(owned) else {
                    return 0;
                };
                let payload_len = header.payload_len as usize;
                if !can_read(outside_excl, owned, 0, payload_len) {
                    return 0;
                }
                let unread = if block.is_some() { BLOCK_HEADER_LEN } else { 0 };
                allowance_for(outside_excl, owned, unread, payload_len - unread)
            }
            State::Body {
                header, payload, ..
            } => {
                let owned = self.owned_reservation();
                let Some(outside_excl) = outside.checked_sub(owned) else {
                    return 0;
                };
                let need = (header.payload_len as usize).saturating_sub(payload.len());
                allowance_for(outside_excl, owned, payload.len(), need)
            }
        };
        raw.min(max_chunk)
    }

    /// Raw framing for one-shot checksum callers. This can buffer an unmatched payload.
    /// Use `feed_scheduled` for network sessions.
    pub fn feed<F>(
        &mut self,
        outside: usize,
        input: &[u8],
        crypto: &impl Crypto,
        match_block: F,
    ) -> Result<FeedResult<M>, InboundError>
    where
        F: FnMut(BlockPrefix<'_>) -> Option<Reservation<M>>,
    {
        self.feed_with(outside, input, |data| crypto.sha256d(data), match_block)
    }

    /// Keep one streaming SHA256d state per session. Feed each discarded chunk, return
    /// the digest and reset on `last`. Nonfinal return values are ignored. Recheck partial
    /// frames with empty input after a cancellation or timeout before reusing their budget.
    pub fn feed_scheduled(
        &mut self,
        outside: usize,
        input: &[u8],
        crypto: &impl Crypto,
        mut match_block: impl FnMut(BlockPrefix<'_>) -> Option<Reservation<M>>,
        mut discard: impl FnMut(&[u8], bool) -> [u8; 32],
    ) -> Result<FeedResult<M>, InboundError>
    where
        M: PartialEq,
    {
        let pending = match &self.state {
            State::PendingAlloc {
                header,
                checksum,
                block: Some((prefix, m)),
            } => Some((header, checksum, prefix.as_slice(), m)),
            State::Body {
                header,
                checksum,
                payload,
                block: Some(m),
            } => Some((header, checksum, payload.as_slice(), m)),
            _ => None,
        };
        if let Some((header, checksum, partial, m)) = pending {
            let prefix = BlockPrefix {
                hash: m.prefix_hash,
                header_bytes: partial.first_chunk().ok_or(InboundError::ShortBlock)?,
                payload_len: header.payload_len,
            };
            if m.reservation.is_none() || match_block(prefix) != m.reservation {
                for chunk in partial.chunks(DISCARD_CHUNK) {
                    discard(chunk, false);
                }
                self.state = State::Discard {
                    remaining: header.payload_len as usize - partial.len(),
                    checksum: *checksum,
                };
            }
        }
        self.process(
            outside,
            input,
            |data| crypto.sha256d(data),
            match_block,
            Some(&mut discard),
        )
    }

    fn feed_with<H, F>(
        &mut self,
        outside: usize,
        input: &[u8],
        sha256d: H,
        match_block: F,
    ) -> Result<FeedResult<M>, InboundError>
    where
        H: Fn(&[u8]) -> [u8; 32],
        F: FnMut(BlockPrefix<'_>) -> Option<Reservation<M>>,
    {
        self.process(outside, input, sha256d, match_block, None)
    }

    fn process<H, F>(
        &mut self,
        outside: usize,
        mut input: &[u8],
        sha256d: H,
        mut match_block: F,
        mut discard: Option<&mut StreamHash<'_>>,
    ) -> Result<FeedResult<M>, InboundError>
    where
        H: Fn(&[u8]) -> [u8; 32],
        F: FnMut(BlockPrefix<'_>) -> Option<Reservation<M>>,
    {
        let mut consumed = 0usize;
        loop {
            match std::mem::replace(&mut self.state, State::Closed) {
                State::Closed => return Err(InboundError::Closed),
                State::Discard {
                    remaining,
                    checksum,
                } => {
                    let stream = discard.as_mut().ok_or(InboundError::InvalidReservation)?;
                    let allowed = allowance_for(outside, 0, 0, remaining.min(DISCARD_CHUNK));
                    let take = input.len().min(allowed);
                    if take == 0 {
                        self.state = State::Discard {
                            remaining,
                            checksum,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: if allowed == 0 {
                                FeedEvent::Backpressure(BackpressureReason::CapLimit)
                            } else {
                                FeedEvent::NeedMore
                            },
                        });
                    }
                    let last = take == remaining;
                    let digest = stream(&input[..take], last);
                    consumed += take;
                    if last {
                        if digest[..4] != checksum {
                            return Err(InboundError::BadChecksum);
                        }
                        self.reset();
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::DiscardedBlock,
                        });
                    }
                    self.state = State::Discard {
                        remaining: remaining - take,
                        checksum,
                    };
                    input = &input[take..];
                }
                State::Header { mut buf, mut len } => {
                    let allowed = allowance_for(outside, 0, len, HEADER_LEN - len);
                    if allowed == 0 {
                        self.state = State::Header { buf, len };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::Backpressure(BackpressureReason::CapLimit),
                        });
                    }
                    if input.is_empty() {
                        self.state = State::Header { buf, len };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::NeedMore,
                        });
                    }
                    let take = input.len().min(allowed);
                    buf[len..len + take].copy_from_slice(&input[..take]);
                    len += take;
                    consumed += take;
                    input = &input[take..];
                    if len < HEADER_LEN {
                        self.state = State::Header { buf, len };
                        continue;
                    }
                    let header = parse_header(self.network, &buf).map_err(|e| match e {
                        WireError::BadMagic => InboundError::BadMagic,
                        WireError::BadCommand => InboundError::BadCommand,
                        WireError::Oversize => InboundError::Oversize,
                        WireError::BadChecksum => InboundError::BadChecksum,
                    })?;
                    let checksum = [buf[20], buf[21], buf[22], buf[23]];
                    let payload_len = header.payload_len as usize;
                    if header.command == BLOCK_COMMAND && payload_len < MIN_BLOCK_LEN {
                        return Err(InboundError::ShortBlock);
                    }
                    if payload_len == 0 {
                        if sha256d(&[])[..4] != checksum {
                            return Err(InboundError::BadChecksum);
                        }
                        self.state = State::Header {
                            buf: [0; HEADER_LEN],
                            len: 0,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::Frame(CompleteFrame {
                                command: header.command,
                                payload: Vec::new(),
                                block: None,
                            }),
                        });
                    }
                    self.state = if header.command == BLOCK_COMMAND {
                        State::BlockPrefix {
                            header,
                            checksum,
                            buf: [0; BLOCK_HEADER_LEN],
                            len: 0,
                        }
                    } else {
                        State::PendingAlloc {
                            header,
                            checksum,
                            block: None,
                        }
                    };
                }
                State::BlockPrefix {
                    header,
                    checksum,
                    mut buf,
                    mut len,
                } => {
                    let allowed = allowance_for(outside, 0, len, BLOCK_HEADER_LEN - len);
                    if allowed == 0 {
                        self.state = State::BlockPrefix {
                            header,
                            checksum,
                            buf,
                            len,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::Backpressure(BackpressureReason::CapLimit),
                        });
                    }
                    if input.is_empty() {
                        self.state = State::BlockPrefix {
                            header,
                            checksum,
                            buf,
                            len,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::NeedMore,
                        });
                    }
                    let take = input.len().min(allowed);
                    buf[len..len + take].copy_from_slice(&input[..take]);
                    len += take;
                    consumed += take;
                    input = &input[take..];
                    if len < BLOCK_HEADER_LEN {
                        self.state = State::BlockPrefix {
                            header,
                            checksum,
                            buf,
                            len,
                        };
                        continue;
                    }
                    let prefix_hash = sha256d(&buf);
                    let reservation = match_block(BlockPrefix {
                        hash: prefix_hash,
                        header_bytes: &buf,
                        payload_len: header.payload_len,
                    });
                    if reservation.is_none()
                        && let Some(stream) = &mut discard
                    {
                        stream(&buf, false);
                        self.state = State::Discard {
                            remaining: header.payload_len as usize - BLOCK_HEADER_LEN,
                            checksum,
                        };
                        continue;
                    }
                    if let Some(ref r) = reservation
                        && (r.reserved_bytes < header.payload_len as usize
                            || outside.checked_sub(r.reserved_bytes).is_none())
                    {
                        return Err(InboundError::InvalidReservation);
                    }
                    self.state = State::PendingAlloc {
                        header,
                        checksum,
                        block: Some((
                            buf,
                            BlockMatch {
                                prefix_hash,
                                reservation,
                            },
                        )),
                    };
                }
                State::PendingAlloc {
                    header,
                    checksum,
                    block,
                } => {
                    let owned = block
                        .as_ref()
                        .and_then(|(_, m)| m.reservation.as_ref())
                        .map_or(0, |r| r.reserved_bytes);
                    let Some(outside_excl) = outside.checked_sub(owned) else {
                        return Err(InboundError::InvalidReservation);
                    };
                    let payload_len = header.payload_len as usize;
                    if !can_read(outside_excl, owned, 0, payload_len) {
                        let reason = if block.as_ref().is_some_and(|(_, m)| m.reservation.is_none())
                        {
                            BackpressureReason::UnmatchedBlockCap
                        } else {
                            BackpressureReason::CapLimit
                        };
                        self.state = State::PendingAlloc {
                            header,
                            checksum,
                            block,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::Backpressure(reason),
                        });
                    }
                    if input.is_empty() {
                        self.state = State::PendingAlloc {
                            header,
                            checksum,
                            block,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::NeedMore,
                        });
                    }
                    let mut payload = Vec::new();
                    if payload.try_reserve_exact(payload_len).is_err() {
                        return Err(InboundError::AllocFailed);
                    }
                    let active_block = block.map(|(prefix, m)| {
                        payload.extend_from_slice(&prefix);
                        m
                    });
                    self.state = State::Body {
                        header,
                        checksum,
                        payload,
                        block: active_block,
                    };
                }
                State::Body {
                    header,
                    checksum,
                    mut payload,
                    block,
                } => {
                    let owned = block
                        .as_ref()
                        .and_then(|m| m.reservation.as_ref())
                        .map_or(0, |r| r.reserved_bytes);
                    let Some(outside_excl) = outside.checked_sub(owned) else {
                        return Err(InboundError::InvalidReservation);
                    };
                    let payload_len = header.payload_len as usize;
                    let allowed = allowance_for(
                        outside_excl,
                        owned,
                        payload.len(),
                        payload_len - payload.len(),
                    );
                    if allowed == 0 {
                        self.state = State::Body {
                            header,
                            checksum,
                            payload,
                            block,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::Backpressure(BackpressureReason::CapLimit),
                        });
                    }
                    if input.is_empty() {
                        self.state = State::Body {
                            header,
                            checksum,
                            payload,
                            block,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::NeedMore,
                        });
                    }
                    let take = input.len().min(allowed);
                    if !can_read(outside_excl, owned, payload.len(), take) {
                        self.state = State::Body {
                            header,
                            checksum,
                            payload,
                            block,
                        };
                        return Ok(FeedResult {
                            consumed,
                            event: FeedEvent::Backpressure(BackpressureReason::CapLimit),
                        });
                    }
                    payload.extend_from_slice(&input[..take]);
                    consumed += take;
                    input = &input[take..];
                    if payload.len() < payload_len {
                        self.state = State::Body {
                            header,
                            checksum,
                            payload,
                            block,
                        };
                        continue;
                    }
                    if sha256d(&payload)[..4] != checksum {
                        return Err(InboundError::BadChecksum);
                    }
                    let block_info = match block {
                        Some(m) => {
                            let Some((hdr80, _)) = payload.split_first_chunk::<BLOCK_HEADER_LEN>()
                            else {
                                return Err(InboundError::ShortBlock);
                            };
                            let exact_hash = sha256d(hdr80);
                            if exact_hash != m.prefix_hash {
                                return Err(InboundError::BlockHashMismatch);
                            }
                            Some(BlockInfo {
                                hash: exact_hash,
                                reservation: m.reservation,
                            })
                        }
                        None => None,
                    };
                    self.state = State::Header {
                        buf: [0; HEADER_LEN],
                        len: 0,
                    };
                    return Ok(FeedResult {
                        consumed,
                        event: FeedEvent::Frame(CompleteFrame {
                            command: header.command,
                            payload,
                            block: block_info,
                        }),
                    });
                }
            }
        }
    }
}

fn allowance_for(outside_excl: usize, owned: usize, unread: usize, need: usize) -> usize {
    let Some(headroom) = MAX_RX_CAP.checked_sub(outside_excl) else {
        return 0;
    };
    if owned > headroom {
        return 0;
    }
    let Some(avail) = headroom.checked_sub(unread) else {
        return 0;
    };
    let limit = need.min(avail);
    if limit > 0 && can_read(outside_excl, owned, unread, limit) {
        limit
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::MAX_PROTOCOL_MESSAGE_LENGTH;

    const MAX_MSG: usize = MAX_PROTOCOL_MESSAGE_LENGTH as usize;
    const RES_NEAR_CAP: usize = (MAX_RX_CAP / MAX_MSG) * MAX_MSG;

    fn sha256(data: &[u8]) -> [u8; 32] {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];
        let mut msg = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
        msg.extend_from_slice(data);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
        for blk in msg.as_chunks::<64>().0 {
            let mut w = [0u32; 64];
            for (i, c) in blk.as_chunks::<4>().0.iter().enumerate() {
                w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let t1 = hh
                    .wrapping_add(s1)
                    .wrapping_add((e & f) ^ (!e & g))
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
                (hh, g, f, e, d, c, b, a) =
                    (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
            }
            for (dst, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
                *dst = dst.wrapping_add(v);
            }
        }
        let mut out = [0u8; 32];
        for (dst, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
            dst.copy_from_slice(&v.to_be_bytes());
        }
        out
    }

    fn sha256d(data: &[u8]) -> [u8; 32] {
        sha256(&sha256(data))
    }

    fn mk_frame(net: Network, cmd: [u8; 12], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
        out.extend_from_slice(&net.magic());
        out.extend_from_slice(&cmd);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&sha256d(payload)[..4]);
        out.extend_from_slice(payload);
        out
    }

    struct TestCrypto;
    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> [u8; 32] {
            sha256d(msg)
        }
    }

    #[test]
    fn is_peer_misbehavior_classifies_every_variant() {
        assert!(InboundError::BadMagic.is_peer_misbehavior());
        assert!(InboundError::BadCommand.is_peer_misbehavior());
        assert!(InboundError::Oversize.is_peer_misbehavior());
        assert!(InboundError::ShortBlock.is_peer_misbehavior());
        assert!(InboundError::BadChecksum.is_peer_misbehavior());
        assert!(InboundError::BlockHashMismatch.is_peer_misbehavior());
        assert!(!InboundError::AllocFailed.is_peer_misbehavior());
        assert!(!InboundError::InvalidReservation.is_peer_misbehavior());
        assert!(!InboundError::Closed.is_peer_misbehavior());
    }

    #[test]
    fn scheduled_discard_checks_checksum_and_never_reuses_partial_credit() {
        let payload = vec![0x4d; DISCARD_CHUNK + 125];
        let digest = sha256d(&payload);
        let mut wire = mk_frame(Network::Regtest, BLOCK_COMMAND, &payload);
        let end = wire.len();
        wire.extend_from_slice(&[1, 2, 3]);
        for split in [0, 104, 105, end - 1] {
            let mut f = InboundFramer::<u64>::new(Network::Regtest);
            if split != 0 {
                let r = f
                    .feed_scheduled(
                        MAX_MSG,
                        &wire[..split],
                        &TestCrypto,
                        |_| {
                            Some(Reservation {
                                reserved_bytes: MAX_MSG,
                                meta: 7,
                            })
                        },
                        |_, _| panic!(),
                    )
                    .unwrap();
                assert_eq!(r.event, FeedEvent::NeedMore);
                assert_eq!(f.owned_reservation(), MAX_MSG);
            }
            let mut pos = 0;
            let mut discard = |chunk: &[u8], last| {
                assert!(chunk.len() <= DISCARD_CHUNK);
                assert_eq!(chunk, &payload[pos..pos + chunk.len()]);
                pos += chunk.len();
                assert_eq!(last, pos == payload.len());
                if last { digest } else { [0; 32] }
            };
            let r = f
                .feed_scheduled(
                    RES_NEAR_CAP,
                    &wire[split..split.max(110)],
                    &TestCrypto,
                    |_| None,
                    &mut discard,
                )
                .unwrap();
            assert_eq!(r.event, FeedEvent::NeedMore);
            assert_eq!((f.allocated_bytes(), f.owned_reservation()), (0, 0));
            assert!(f.read_allowance(RES_NEAR_CAP, usize::MAX) <= DISCARD_CHUNK);
            let tail = &wire[split.max(110)..];
            let blocked = f
                .feed_scheduled(MAX_RX_CAP, tail, &TestCrypto, |_| panic!(), &mut discard)
                .unwrap();
            assert_eq!(blocked.consumed, 0);
            assert!(matches!(blocked.event, FeedEvent::Backpressure(_)));
            let r = f
                .feed_scheduled(RES_NEAR_CAP, tail, &TestCrypto, |_| panic!(), &mut discard)
                .unwrap();
            assert_eq!(
                (r.consumed, r.event),
                (tail.len() - 3, FeedEvent::DiscardedBlock)
            );
            assert_eq!(pos, payload.len());
        }
        let mut f = InboundFramer::<u64>::new(Network::Regtest);
        wire[20] ^= 1;
        assert_eq!(
            f.feed_scheduled(0, &wire, &TestCrypto, |_| None, |_, _| digest),
            Err(InboundError::BadChecksum)
        );
        assert!(f.is_closed());
    }

    #[test]
    fn split_header_coalesced_and_wire_errors() {
        assert_eq!(&sha256d(&[])[..4], &[0x5d, 0xf6, 0xe0, 0xe2]);
        let mut f: InboundFramer<u32> = InboundFramer::new(Network::Mainnet);
        let mut stream = mk_frame(Network::Mainnet, *b"verack\0\0\0\0\0\0", &[]);
        stream.extend(mk_frame(
            Network::Mainnet,
            *b"ping\0\0\0\0\0\0\0\0",
            &[1, 2, 3, 4, 5, 6, 7, 8],
        ));
        assert_eq!(f.read_allowance(0, 65_536), 24);
        let r1 = f.feed_with(0, &stream[..10], sha256d, |_| None).unwrap();
        assert_eq!((r1.consumed, r1.event), (10, FeedEvent::NeedMore));
        assert_eq!(f.read_allowance(0, 65_536), 14);
        // Feed rest of verack + coalesced ping: must stop at exact 24B verack boundary.
        let r2 = f.feed_with(0, &stream[10..], sha256d, |_| None).unwrap();
        assert_eq!(r2.consumed, 14);
        assert_eq!(
            r2.event,
            FeedEvent::Frame(CompleteFrame {
                command: *b"verack\0\0\0\0\0\0",
                payload: vec![],
                block: None
            })
        );
        let r3 = f.feed_with(0, &stream[24..], sha256d, |_| None).unwrap();
        assert_eq!(r3.consumed, 32);
        assert_eq!(
            r3.event,
            FeedEvent::Frame(CompleteFrame {
                command: *b"ping\0\0\0\0\0\0\0\0",
                payload: vec![1, 2, 3, 4, 5, 6, 7, 8],
                block: None
            })
        );
        // Oversize 4_000_001 rejects before allocation and fails closed.
        let mut bad = mk_frame(Network::Mainnet, *b"inv\0\0\0\0\0\0\0\0\0", &[]);
        bad[16..20].copy_from_slice(&(MAX_PROTOCOL_MESSAGE_LENGTH + 1).to_le_bytes());
        assert_eq!(
            f.feed_with(0, &bad, sha256d, |_| None),
            Err(InboundError::Oversize)
        );
        assert!(f.is_closed() && f.allocated_bytes() == 0 && f.read_allowance(0, 65_536) == 0);
    }

    #[test]
    fn split_prefix_matched_4mb_near_cap_no_double_charge() {
        let mut f: InboundFramer<u64> = InboundFramer::new(Network::Regtest);
        let mut payload = vec![0xab; MAX_MSG];
        payload[0] = 0x42;
        let expected_hash = sha256d(&payload[..BLOCK_HEADER_LEN]);
        let mut wire = mk_frame(Network::Regtest, BLOCK_COMMAND, &payload);
        wire.extend_from_slice(&[0xde, 0xad]); // Coalesced next-frame bytes must not be consumed.
        // Header + split 80B prefix (24 + 30, then 50) near MAX_RX_CAP.
        let r1 = f
            .feed_with(RES_NEAR_CAP, &wire[..54], sha256d, |_| {
                panic!("early callback")
            })
            .unwrap();
        assert_eq!((r1.consumed, r1.event), (54, FeedEvent::NeedMore));
        assert_eq!(f.read_allowance(RES_NEAR_CAP, 65_536), 50);
        let mut matched_calls = 0usize;
        let r2 = f
            .feed_with(RES_NEAR_CAP, &wire[54..104], sha256d, |p| {
                matched_calls += 1;
                assert_eq!(
                    (p.hash, p.payload_len),
                    (expected_hash, MAX_PROTOCOL_MESSAGE_LENGTH)
                );
                Some(Reservation {
                    reserved_bytes: MAX_MSG,
                    meta: 77,
                })
            })
            .unwrap();
        assert_eq!(
            (
                r2.consumed,
                matched_calls,
                f.owned_reservation(),
                f.allocated_bytes()
            ),
            (50, 1, MAX_MSG, 0)
        );
        assert_eq!(f.read_allowance(RES_NEAR_CAP, 65_536), 65_536);
        let r3 = f
            .feed_with(RES_NEAR_CAP, &wire[104..], sha256d, |_| {
                panic!("duplicate callback")
            })
            .unwrap();
        assert_eq!(r3.consumed, MAX_MSG - BLOCK_HEADER_LEN);
        let FeedEvent::Frame(frame) = r3.event else {
            panic!("expected complete block")
        };
        assert_eq!(frame.payload.len(), MAX_MSG);
        assert_eq!(
            frame.block,
            Some(BlockInfo {
                hash: expected_hash,
                reservation: Some(Reservation {
                    reserved_bytes: MAX_MSG,
                    meta: 77
                })
            })
        );
    }

    #[test]
    fn short_block_rejected_before_indexing() {
        for len in [0usize, 79, 80] {
            let mut f: InboundFramer<u8> = InboundFramer::new(Network::Mainnet);
            let frame = mk_frame(Network::Mainnet, BLOCK_COMMAND, &vec![1u8; len]);
            assert_eq!(
                f.feed_with(0, &frame, sha256d, |_| panic!("must not index short block")),
                Err(InboundError::ShortBlock)
            );
            assert!(f.is_closed());
        }
        let mut ok: InboundFramer<u8> = InboundFramer::new(Network::Mainnet);
        let body = vec![7u8; MIN_BLOCK_LEN];
        let frame = mk_frame(Network::Mainnet, BLOCK_COMMAND, &body);
        let res = ok.feed_with(0, &frame, sha256d, |_| None).unwrap();
        assert_eq!(res.consumed, frame.len());
        assert!(matches!(
            res.event,
            FeedEvent::Frame(CompleteFrame {
                block: Some(BlockInfo {
                    reservation: None,
                    ..
                }),
                ..
            })
        ));
    }

    #[test]
    fn unmatched_and_over_limit_near_cap() {
        let mut f: InboundFramer<u8> = InboundFramer::new(Network::Mainnet);
        let mut hdr = mk_frame(Network::Mainnet, BLOCK_COMMAND, &[0u8; 81]);
        hdr[16..20].copy_from_slice(&MAX_PROTOCOL_MESSAGE_LENGTH.to_le_bytes());
        let r = f.feed_with(RES_NEAR_CAP, &hdr, sha256d, |_| None).unwrap();
        // Consumes only 24B header + 80B prefix; refuses 4MB alloc without using matched slots.
        assert_eq!(
            (r.consumed, r.event),
            (
                HEADER_LEN + BLOCK_HEADER_LEN,
                FeedEvent::Backpressure(BackpressureReason::UnmatchedBlockCap)
            )
        );
        assert_eq!(
            (
                f.allocated_bytes(),
                f.owned_reservation(),
                f.read_allowance(RES_NEAR_CAP, 65_536)
            ),
            (0, 0, 0)
        );
        assert_eq!(f.read_allowance(MAX_RX_CAP - MAX_MSG, 65_536), 65_536);
        f.reset();
        assert_eq!(f.read_allowance(MAX_RX_CAP, 65_536), 0);
        assert_eq!(
            f.feed_with(MAX_RX_CAP, &hdr[..10], sha256d, |_| None)
                .unwrap()
                .event,
            FeedEvent::Backpressure(BackpressureReason::CapLimit)
        );
        // Caller bug: reservation exceeding outside fails closed.
        let small = mk_frame(Network::Mainnet, BLOCK_COMMAND, &[9u8; 100]);
        assert_eq!(
            f.feed_with(100, &small, sha256d, |_| Some(Reservation {
                reserved_bytes: 200,
                meta: 1
            })),
            Err(InboundError::InvalidReservation)
        );
        assert!(f.is_closed());
    }

    #[test]
    fn checksum_mismatch_fails_closed_and_resets() {
        let mut f: InboundFramer<u8> = InboundFramer::new(Network::Mainnet);
        let mut bad_blk = mk_frame(Network::Mainnet, BLOCK_COMMAND, &[3u8; 128]);
        *bad_blk.last_mut().unwrap() ^= 0xff;
        assert_eq!(
            f.feed_with(MAX_MSG, &bad_blk, sha256d, |_| Some(Reservation {
                reserved_bytes: MAX_MSG,
                meta: 5
            })),
            Err(InboundError::BadChecksum)
        );
        assert!(f.is_closed() && f.allocated_bytes() == 0 && f.owned_reservation() == 0);
        assert_eq!(
            f.feed_with(0, &bad_blk, sha256d, |_| None),
            Err(InboundError::Closed)
        );
        f.reset();
        let good = mk_frame(Network::Mainnet, *b"verack\0\0\0\0\0\0", &[]);
        assert!(matches!(
            f.feed_with(0, &good, sha256d, |_| None).unwrap().event,
            FeedEvent::Frame(_)
        ));
    }
}
