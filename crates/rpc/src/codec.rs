//! Strict NDJSON request decoder and canonical reply encoder for LOCAL-RPC.

use std::fmt;

use subcoin_chainstate::Tip;
use subcoin_primitives::{Coin, Hash, OutPoint};

pub const MAX_REQUEST_BYTES: usize = 4_096;

pub const MAX_REPLY_BYTES: usize = 32_768;

pub const MAX_SCRIPT_PUBKEY_BYTES: usize = 10_000;

pub const HEADER_BYTES: usize = 80;

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RpcRead {
    pub id: u64,
    pub method: Method,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Tip,
    Header(Hash),
    Coin(OutPoint),
}

impl Method {
    pub const fn kind(&self) -> MethodKind {
        match self {
            Self::Tip => MethodKind::Tip,
            Self::Header(_) => MethodKind::Header,
            Self::Coin(_) => MethodKind::Coin,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodKind {
    Tip,
    Header,
    Coin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcRequest {
    Read(RpcRead),
    Status { id: u64 },
    Stop { id: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryState {
    Ready,
    RedoCatchup,
    Reindexing,
}

impl RecoveryState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::RedoCatchup => "redo_catchup",
            Self::Reindexing => "reindexing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeStatus {
    pub height: u32,
    pub hash: Hash,
    pub work: [u64; 4],
    pub best_header_height: u32,
    pub ibd: bool,
    pub pruned: bool,
    pub prune_floor: u32,
    pub coins_height: u32,
    pub peers_connected: u32,
    pub unique_netgroups: u32,
    pub degraded_diversity: bool,
    pub dbcache_bytes: u64,
    pub wal_bytes: u64,
    pub disk_free_mib: u64,
    pub recovery_state: RecoveryState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("malformed local-rpc request")
    }
}

impl std::error::Error for Malformed {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    ZeroId,
    ZeroGeneration,
    AbsentTip,
    ScriptTooLarge { len: usize },
    ReplyTooLarge { len: usize },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroId => f.write_str("request id must exceed 0"),
            Self::ZeroGeneration => f.write_str("snapshot generation must exceed 0"),
            Self::AbsentTip => f.write_str("pinned get_tip reply cannot be absent"),
            Self::ScriptTooLarge { len } => {
                write!(
                    f,
                    "script_pubkey length {len} exceeds limit {MAX_SCRIPT_PUBKEY_BYTES}"
                )
            }
            Self::ReplyTooLarge { len } => {
                write!(f, "reply length {len} exceeds limit {MAX_REPLY_BYTES}")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrePinError {
    Malformed,
    Busy { id: u64 },
    Unavailable { id: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostPinStatus {
    Absent,
    Unavailable,
    Expired,
    Busy,
}

impl PostPinStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Unavailable => "unavailable",
            Self::Expired => "expired",
            Self::Busy => "busy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinContext {
    pub rules_id: Hash,
    pub tip: Tip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Tip,
    Header {
        hash: Hash,
        header: [u8; HEADER_BYTES],
    },
    Coin {
        outpoint: OutPoint,
        coin: Coin,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostPin<'a> {
    Status {
        method: MethodKind,
        status: PostPinStatus,
    },
    Found {
        context: &'a PinContext,
        payload: Found,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply<'a> {
    PrePin(PrePinError),
    PostPin {
        id: u64,
        generation: u64,
        body: PostPin<'a>,
    },
}

pub fn decode(frame: &[u8]) -> Result<RpcRead, Malformed> {
    if frame.is_empty() || frame.len() > MAX_REQUEST_BYTES {
        return Err(Malformed);
    }
    let body = frame.strip_suffix(b"\n").ok_or(Malformed)?;
    let rest = body.strip_prefix(b"{\"id\":\"").ok_or(Malformed)?;
    let quote_pos = rest.iter().position(|&b| b == b'"').ok_or(Malformed)?;
    let (id_bytes, rest) = rest.split_at_checked(quote_pos).ok_or(Malformed)?;
    let id = parse_pos_u64(id_bytes)?;
    let rest = rest.strip_prefix(b"\",\"method\":\"").ok_or(Malformed)?;

    if let Some(tail) = rest.strip_prefix(b"get_tip\"}") {
        if !tail.is_empty() {
            return Err(Malformed);
        }
        return Ok(RpcRead {
            id,
            method: Method::Tip,
        });
    }

    if let Some(rest) = rest.strip_prefix(b"get_header\",\"hash\":\"") {
        let hash_hex = rest.strip_suffix(b"\"}").ok_or(Malformed)?;
        let hash = decode_hash_hex(hash_hex)?;
        return Ok(RpcRead {
            id,
            method: Method::Header(hash),
        });
    }

    if let Some(rest) = rest.strip_prefix(b"get_coin\",\"txid\":\"") {
        let (txid_hex, rest) = rest.split_at_checked(64).ok_or(Malformed)?;
        let txid = decode_hash_hex(txid_hex)?;
        let rest = rest.strip_prefix(b"\",\"vout\":").ok_or(Malformed)?;
        let vout_bytes = rest.strip_suffix(b"}").ok_or(Malformed)?;
        let vout = parse_json_u32(vout_bytes)?;
        return Ok(RpcRead {
            id,
            method: Method::Coin(OutPoint { txid, vout }),
        });
    }

    Err(Malformed)
}

pub fn decode_request(frame: &[u8]) -> Result<RpcRequest, Malformed> {
    if let Ok(read) = decode(frame) {
        return Ok(RpcRequest::Read(read));
    }
    if frame.is_empty() || frame.len() > MAX_REQUEST_BYTES {
        return Err(Malformed);
    }
    let body = frame.strip_suffix(b"\n").ok_or(Malformed)?;
    let rest = body.strip_prefix(b"{\"id\":\"").ok_or(Malformed)?;
    let quote_pos = rest.iter().position(|&b| b == b'"').ok_or(Malformed)?;
    let (id_bytes, rest) = rest.split_at_checked(quote_pos).ok_or(Malformed)?;
    let id = parse_pos_u64(id_bytes)?;
    let rest = rest.strip_prefix(b"\",\"method\":\"").ok_or(Malformed)?;
    if let Some(tail) = rest.strip_prefix(b"get_status\"}") {
        if !tail.is_empty() {
            return Err(Malformed);
        }
        return Ok(RpcRequest::Status { id });
    }
    if let Some(tail) = rest.strip_prefix(b"stop\"}") {
        if !tail.is_empty() {
            return Err(Malformed);
        }
        return Ok(RpcRequest::Stop { id });
    }
    Err(Malformed)
}

fn check_id(id: u64) -> Result<(), EncodeError> {
    if id == 0 {
        return Err(EncodeError::ZeroId);
    }
    Ok(())
}

pub fn encode_status(id: u64, status: &NodeStatus) -> Result<Vec<u8>, EncodeError> {
    check_id(id)?;
    let mut out = Vec::with_capacity(1024);
    out.extend_from_slice(b"{\"id\":\"");
    push_decimal_u64(&mut out, id);
    out.extend_from_slice(b"\",\"status\":\"ok\",\"height\":\"");
    push_decimal_u64(&mut out, u64::from(status.height));
    out.extend_from_slice(b"\",\"hash\":\"");
    push_hex_lower(&mut out, &status.hash);
    out.extend_from_slice(b"\",\"work\":\"");
    push_work_hex_be(&mut out, status.work);
    out.extend_from_slice(b"\",\"best_header_height\":\"");
    push_decimal_u64(&mut out, u64::from(status.best_header_height));
    out.extend_from_slice(b"\",\"ibd\":");
    out.extend_from_slice(if status.ibd { b"true" } else { b"false" });
    out.extend_from_slice(b",\"pruned\":");
    out.extend_from_slice(if status.pruned { b"true" } else { b"false" });
    out.extend_from_slice(b",\"prune_floor\":\"");
    push_decimal_u64(&mut out, u64::from(status.prune_floor));
    out.extend_from_slice(b"\",\"coins_height\":\"");
    push_decimal_u64(&mut out, u64::from(status.coins_height));
    out.extend_from_slice(b"\",\"peers_connected\":\"");
    push_decimal_u64(&mut out, u64::from(status.peers_connected));
    out.extend_from_slice(b"\",\"unique_netgroups\":\"");
    push_decimal_u64(&mut out, u64::from(status.unique_netgroups));
    out.extend_from_slice(b"\",\"degraded_diversity\":");
    out.extend_from_slice(if status.degraded_diversity {
        b"true"
    } else {
        b"false"
    });
    out.extend_from_slice(b",\"dbcache_bytes\":\"");
    push_decimal_u64(&mut out, status.dbcache_bytes);
    out.extend_from_slice(b"\",\"wal_bytes\":\"");
    push_decimal_u64(&mut out, status.wal_bytes);
    out.extend_from_slice(b"\",\"disk_free_mib\":\"");
    push_decimal_u64(&mut out, status.disk_free_mib);
    out.extend_from_slice(b"\",\"recovery_state\":\"");
    out.extend_from_slice(status.recovery_state.as_str().as_bytes());
    out.extend_from_slice(b"\"}\n");
    if out.len() > MAX_REPLY_BYTES {
        return Err(EncodeError::ReplyTooLarge { len: out.len() });
    }
    Ok(out)
}

pub fn encode_stop(id: u64, ok: bool) -> Result<Vec<u8>, EncodeError> {
    check_id(id)?;
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(b"{\"id\":\"");
    push_decimal_u64(&mut out, id);
    out.extend_from_slice(if ok {
        b"\",\"status\":\"ok\",\"stopped\":true}\n"
    } else {
        b"\",\"status\":\"error\",\"stopped\":false}\n"
    });
    Ok(out)
}

pub fn encode(reply: &Reply<'_>) -> Result<Vec<u8>, EncodeError> {
    let payload = match reply {
        Reply::PrePin(PrePinError::Busy { id: 0 } | PrePinError::Unavailable { id: 0 })
        | Reply::PostPin { id: 0, .. } => return Err(EncodeError::ZeroId),
        Reply::PostPin { generation: 0, .. } => return Err(EncodeError::ZeroGeneration),
        Reply::PostPin {
            body:
                PostPin::Status {
                    method: MethodKind::Tip,
                    status: PostPinStatus::Absent,
                },
            ..
        } => return Err(EncodeError::AbsentTip),
        Reply::PostPin {
            body:
                PostPin::Found {
                    payload: Found::Coin { coin, .. },
                    ..
                },
            ..
        } => {
            let len = coin.script.len();
            if len > MAX_SCRIPT_PUBKEY_BYTES {
                return Err(EncodeError::ScriptTooLarge { len });
            }
            2 * len
        }
        _ => 0,
    };
    // Only the script has variable payload length. Fixed fields fit within 1 KiB.
    let mut out = Vec::with_capacity(1024 + payload);
    write_reply(&mut out, reply);
    if out.len() > MAX_REPLY_BYTES {
        return Err(EncodeError::ReplyTooLarge { len: out.len() });
    }
    Ok(out)
}

fn parse_pos_u64(bytes: &[u8]) -> Result<u64, Malformed> {
    let (&first, tail) = bytes.split_first().ok_or(Malformed)?;
    if !(b'1'..=b'9').contains(&first) {
        return Err(Malformed);
    }
    let mut acc = u64::from(first - b'0');
    for &b in tail {
        if !b.is_ascii_digit() {
            return Err(Malformed);
        }
        let digit = u64::from(b - b'0');
        acc = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add(digit))
            .ok_or(Malformed)?;
    }
    Ok(acc)
}

fn parse_json_u32(bytes: &[u8]) -> Result<u32, Malformed> {
    let (&first, tail) = bytes.split_first().ok_or(Malformed)?;
    if first == b'0' {
        return if tail.is_empty() {
            Ok(0)
        } else {
            Err(Malformed)
        };
    }
    if !(b'1'..=b'9').contains(&first) {
        return Err(Malformed);
    }
    let mut acc = u32::from(first - b'0');
    for &b in tail {
        if !b.is_ascii_digit() {
            return Err(Malformed);
        }
        let digit = u32::from(b - b'0');
        acc = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add(digit))
            .ok_or(Malformed)?;
    }
    Ok(acc)
}

fn decode_lc_nibble(b: u8) -> Result<u8, Malformed> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(Malformed),
    }
}

fn decode_hash_hex(hex: &[u8]) -> Result<Hash, Malformed> {
    let mut out = [0u8; 32];
    let mut iter = hex.iter().copied();
    for dst in &mut out {
        let hi = decode_lc_nibble(iter.next().ok_or(Malformed)?)?;
        let lo = decode_lc_nibble(iter.next().ok_or(Malformed)?)?;
        *dst = (hi << 4) | lo;
    }
    if iter.next().is_some() {
        return Err(Malformed);
    }
    Ok(out)
}

fn write_reply(out: &mut Vec<u8>, reply: &Reply<'_>) {
    match reply {
        Reply::PrePin(PrePinError::Malformed) => {
            out.extend_from_slice(b"{\"status\":");
            push_json_str(out, "malformed");
            out.extend_from_slice(b"}\n");
        }
        Reply::PrePin(PrePinError::Busy { id }) => {
            write_pre_pin_with_id(out, *id, "busy");
        }
        Reply::PrePin(PrePinError::Unavailable { id }) => {
            write_pre_pin_with_id(out, *id, "unavailable");
        }
        Reply::PostPin {
            id,
            generation,
            body: PostPin::Status { status, .. },
        } => {
            out.extend_from_slice(b"{\"id\":\"");
            push_decimal_u64(out, *id);
            out.extend_from_slice(b"\",\"generation\":\"");
            push_decimal_u64(out, *generation);
            out.extend_from_slice(b"\",\"status\":");
            push_json_str(out, status.as_str());
            out.extend_from_slice(b"}\n");
        }
        Reply::PostPin {
            id,
            generation,
            body: PostPin::Found { context, payload },
        } => {
            out.extend_from_slice(b"{\"id\":\"");
            push_decimal_u64(out, *id);
            out.extend_from_slice(b"\",\"generation\":\"");
            push_decimal_u64(out, *generation);
            out.extend_from_slice(b"\",\"status\":");
            push_json_str(out, "ok");
            out.extend_from_slice(b",\"rules_id\":\"");
            push_hex_lower(out, &context.rules_id);
            out.extend_from_slice(b"\",\"tip_hash\":\"");
            push_hex_lower(out, &context.tip.hash);
            out.extend_from_slice(b"\",\"height\":\"");
            push_decimal_u64(out, u64::from(context.tip.height));
            out.push(b'"');

            match payload {
                Found::Tip => {
                    out.extend_from_slice(b",\"chainwork\":\"");
                    push_work_hex_be(out, context.tip.work);
                    out.extend_from_slice(b"\"}\n");
                }
                Found::Header { hash, header } => {
                    out.extend_from_slice(b",\"hash\":\"");
                    push_hex_lower(out, hash);
                    out.extend_from_slice(b"\",\"header\":\"");
                    push_hex_lower(out, header);
                    out.extend_from_slice(b"\"}\n");
                }
                Found::Coin { outpoint, coin } => {
                    out.extend_from_slice(b",\"txid\":\"");
                    push_hex_lower(out, &outpoint.txid);
                    out.extend_from_slice(b"\",\"vout\":");
                    push_decimal_u64(out, u64::from(outpoint.vout));
                    out.extend_from_slice(b",\"value\":\"");
                    push_decimal_u64(out, coin.sats);
                    out.extend_from_slice(b"\",\"creation_height\":\"");
                    push_decimal_u64(out, u64::from(coin.height));
                    out.extend_from_slice(b"\",\"coinbase\":");
                    out.extend_from_slice(if coin.coinbase { b"true" } else { b"false" });
                    out.extend_from_slice(b",\"script_pubkey\":\"");
                    push_hex_lower(out, &coin.script);
                    out.extend_from_slice(b"\"}\n");
                }
            }
        }
    }
}

fn write_pre_pin_with_id(out: &mut Vec<u8>, id: u64, status: &str) {
    out.extend_from_slice(b"{\"id\":\"");
    push_decimal_u64(out, id);
    out.extend_from_slice(b"\",\"status\":");
    push_json_str(out, status);
    out.extend_from_slice(b"}\n");
}

fn push_decimal_u64(out: &mut Vec<u8>, mut n: u64) {
    let mut buf = [0u8; 20];
    let mut idx = buf.len();
    loop {
        idx -= 1;
        buf[idx] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[idx..]);
}

fn push_hex_lower(out: &mut Vec<u8>, bytes: &[u8]) {
    for &b in bytes {
        out.push(HEX_LOWER[usize::from(b >> 4)]);
        out.push(HEX_LOWER[usize::from(b & 0x0f)]);
    }
}

fn push_work_hex_be(out: &mut Vec<u8>, work: [u64; 4]) {
    for &limb in work.iter().rev() {
        push_hex_lower(out, &limb.to_be_bytes());
    }
}

fn push_json_str(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for b in s.bytes() {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x00..=0x1f => {
                out.extend_from_slice(b"\\u00");
                out.push(HEX_LOWER[usize::from(b >> 4)]);
                out.push(HEX_LOWER[usize::from(b & 0x0f)]);
            }
            _ => out.push(b),
        }
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH_HEX: &str = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
    const HASH_REVERSED_HEX: &str =
        "201f1e1d1c1b1a191817161514131211100f0e0d0c0b0a090807060504030201";
    const RULES_ID_HEX: &str = "a0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b7b8b9babbbcbdbebf";
    const TIP_HASH_HEX: &str = "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f";

    fn seq_hash(start: u8) -> Hash {
        let mut h = [0u8; 32];
        for (i, b) in h.iter_mut().enumerate() {
            *b = start.wrapping_add(i as u8);
        }
        h
    }

    fn format_request(req: &RpcRead) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"{\"id\":\"");
        push_decimal_u64(&mut out, req.id);
        match req.method {
            Method::Tip => out.extend_from_slice(b"\",\"method\":\"get_tip\"}\n"),
            Method::Header(hash) => {
                out.extend_from_slice(b"\",\"method\":\"get_header\",\"hash\":\"");
                push_hex_lower(&mut out, &hash);
                out.extend_from_slice(b"\"}\n");
            }
            Method::Coin(OutPoint { txid, vout }) => {
                out.extend_from_slice(b"\",\"method\":\"get_coin\",\"txid\":\"");
                push_hex_lower(&mut out, &txid);
                out.extend_from_slice(b"\",\"vout\":");
                push_decimal_u64(&mut out, u64::from(vout));
                out.extend_from_slice(b"}\n");
            }
        }
        out
    }

    fn hex_ref(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
        }
        s
    }

    #[test]
    fn decode_roundtrip_all_methods_and_non_palindromic_hashes() {
        let hash = seq_hash(0x01);
        let mut reversed = hash;
        reversed.reverse();
        assert_ne!(hash[0], hash[31]);
        assert_ne!(hash, reversed);

        let vectors = [
            (
                b"{\"id\":\"1\",\"method\":\"get_tip\"}\n".to_vec(),
                RpcRead {
                    id: 1,
                    method: Method::Tip,
                },
            ),
            (
                format!("{{\"id\":\"42\",\"method\":\"get_header\",\"hash\":\"{HASH_HEX}\"}}\n")
                    .into_bytes(),
                RpcRead {
                    id: 42,
                    method: Method::Header(hash),
                },
            ),
            (
                format!(
                    "{{\"id\":\"43\",\"method\":\"get_header\",\"hash\":\"{HASH_REVERSED_HEX}\"}}\n"
                )
                .into_bytes(),
                RpcRead {
                    id: 43,
                    method: Method::Header(reversed),
                },
            ),
            (
                format!(
                    "{{\"id\":\"18446744073709551615\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":0}}\n"
                )
                .into_bytes(),
                RpcRead {
                    id: u64::MAX,
                    method: Method::Coin(OutPoint {
                        txid: hash,
                        vout: 0,
                    }),
                },
            ),
            (
                format!(
                    "{{\"id\":\"99\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":4294967295}}\n"
                )
                .into_bytes(),
                RpcRead {
                    id: 99,
                    method: Method::Coin(OutPoint {
                        txid: hash,
                        vout: u32::MAX,
                    }),
                },
            ),
        ];

        for (wire, expected) in vectors {
            let decoded = decode(&wire).expect("valid request");
            assert_eq!(decoded, expected);
            assert_eq!(format_request(&decoded), wire);
        }
    }

    #[test]
    fn decode_rejects_wrong_case_duplicates_reordering_whitespace_and_bounds() {
        let upper_hash = HASH_HEX.to_ascii_uppercase();
        let mut one_upper = HASH_HEX.to_string();
        one_upper.replace_range(63..64, "F");

        let cases: Vec<Vec<u8>> = vec![
            // Empty, missing LF, CRLF, extra LF, trailing bytes, second request
            b"".to_vec(),
            b"\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"}".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"}\r\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"}\n\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"} \n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"}\n{\"id\":\"2\",\"method\":\"get_tip\"}\n"
                .to_vec(),
            // Whitespace, NUL, invalid UTF-8, escapes
            b" {\"id\":\"1\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\": \"1\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"1\", \"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"\t}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\"}\0\n".to_vec(),
            b"{\"id\":\"1\0\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"\\u0069d\":\"1\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\\u0000\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_header\",\"hash\":\"\xff\"}\n".to_vec(),
            // Reordered, duplicate, and extra fields
            b"{\"method\":\"get_tip\",\"id\":\"1\"}\n".to_vec(),
            b"{\"id\":\"1\",\"id\":\"2\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_tip\",\"extra\":1}\n".to_vec(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_header\",\"hash\":\"{HASH_HEX}\",\"hash\":\"{HASH_HEX}\"}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"vout\":0,\"txid\":\"{HASH_HEX}\"}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"txid\":\"{HASH_HEX}\",\"vout\":0}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":0,\"vout\":1}}\n"
            )
            .into_bytes(),
            // Wrong case in hashes and keywords
            format!("{{\"id\":\"1\",\"method\":\"get_header\",\"hash\":\"{upper_hash}\"}}\n")
                .into_bytes(),
            format!("{{\"id\":\"1\",\"method\":\"get_header\",\"hash\":\"{one_upper}\"}}\n")
                .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{one_upper}\",\"vout\":0}}\n"
            )
            .into_bytes(),
            b"{\"ID\":\"1\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"GET_TIP\"}\n".to_vec(),
            // Integer bounds and leading zeros
            b"{\"id\":\"0\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"01\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"+1\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"-1\",\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":1,\"method\":\"get_tip\"}\n".to_vec(),
            b"{\"id\":\"18446744073709551616\",\"method\":\"get_tip\"}\n".to_vec(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":00}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":01}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":\"0\"}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":-1}}\n"
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_coin\",\"txid\":\"{HASH_HEX}\",\"vout\":4294967296}}\n"
            )
            .into_bytes(),
            // Wrong hash lengths
            format!(
                "{{\"id\":\"1\",\"method\":\"get_header\",\"hash\":\"{}\"}}\n",
                &HASH_HEX[..63]
            )
            .into_bytes(),
            format!(
                "{{\"id\":\"1\",\"method\":\"get_header\",\"hash\":\"{HASH_HEX}0\"}}\n"
            )
            .into_bytes(),
            // Frame size upper bound (> 4096 bytes)
            vec![b'a'; MAX_REQUEST_BYTES + 1],
            {
                let mut oversized = vec![b' '; MAX_REQUEST_BYTES];
                oversized.push(b'\n');
                oversized
            },
        ];

        for case in cases {
            assert_eq!(decode(&case), Err(Malformed), "accepted: {case:?}");
        }
    }

    #[test]
    fn encode_pre_pin_and_post_pin_status_replies() {
        assert_eq!(
            encode(&Reply::PrePin(PrePinError::Malformed)).unwrap(),
            b"{\"status\":\"malformed\"}\n"
        );
        assert_eq!(
            encode(&Reply::PrePin(PrePinError::Busy { id: 7 })).unwrap(),
            b"{\"id\":\"7\",\"status\":\"busy\"}\n"
        );
        assert_eq!(
            encode(&Reply::PrePin(PrePinError::Unavailable { id: u64::MAX })).unwrap(),
            b"{\"id\":\"18446744073709551615\",\"status\":\"unavailable\"}\n"
        );

        let empty_cases = [
            (
                MethodKind::Header,
                PostPinStatus::Absent,
                "{\"id\":\"7\",\"generation\":\"42\",\"status\":\"absent\"}\n",
            ),
            (
                MethodKind::Tip,
                PostPinStatus::Unavailable,
                "{\"id\":\"7\",\"generation\":\"42\",\"status\":\"unavailable\"}\n",
            ),
            (
                MethodKind::Coin,
                PostPinStatus::Expired,
                "{\"id\":\"7\",\"generation\":\"42\",\"status\":\"expired\"}\n",
            ),
            (
                MethodKind::Tip,
                PostPinStatus::Busy,
                "{\"id\":\"7\",\"generation\":\"42\",\"status\":\"busy\"}\n",
            ),
        ];

        for (method, status, expected) in empty_cases {
            let reply = Reply::PostPin {
                id: 7,
                generation: 42,
                body: PostPin::Status { method, status },
            };
            let bytes = encode(&reply).unwrap();
            assert_eq!(bytes, expected.as_bytes());
        }

        assert_eq!(
            encode(&Reply::PrePin(PrePinError::Busy { id: 0 })),
            Err(EncodeError::ZeroId)
        );
        assert_eq!(
            encode(&Reply::PrePin(PrePinError::Unavailable { id: 0 })),
            Err(EncodeError::ZeroId)
        );
        assert_eq!(
            encode(&Reply::PostPin {
                id: 0,
                generation: 1,
                body: PostPin::Status {
                    method: MethodKind::Coin,
                    status: PostPinStatus::Absent,
                },
            }),
            Err(EncodeError::ZeroId)
        );
        assert_eq!(
            encode(&Reply::PostPin {
                id: 1,
                generation: 0,
                body: PostPin::Status {
                    method: MethodKind::Coin,
                    status: PostPinStatus::Absent,
                },
            }),
            Err(EncodeError::ZeroGeneration)
        );
        assert_eq!(
            encode(&Reply::PostPin {
                id: 1,
                generation: 5,
                body: PostPin::Status {
                    method: MethodKind::Tip,
                    status: PostPinStatus::Absent,
                },
            }),
            Err(EncodeError::AbsentTip)
        );
    }

    #[test]
    fn encode_found_tip_with_high_chainwork_limb_and_genesis_work() {
        let context = PinContext {
            rules_id: seq_hash(0xa0),
            tip: Tip {
                hash: seq_hash(0x80),
                height: 840_000,
                work: [
                    0x0123_4567_89ab_cdef,
                    0x1112_1314_1516_1718,
                    0x2122_2324_2526_2728,
                    0xfedc_ba98_7654_3210,
                ],
            },
        };
        let reply = Reply::PostPin {
            id: 11,
            generation: 99,
            body: PostPin::Found {
                context: &context,
                payload: Found::Tip,
            },
        };
        let encoded = encode(&reply).unwrap();
        let expected = format!(
            "{{\"id\":\"11\",\"generation\":\"99\",\"status\":\"ok\",\
            \"rules_id\":\"{RULES_ID_HEX}\",\"tip_hash\":\"{TIP_HASH_HEX}\",\
            \"height\":\"840000\",\
            \"chainwork\":\"fedcba9876543210212223242526272811121314151617180123456789abcdef\"}}\n"
        );
        assert_eq!(encoded, expected.as_bytes());

        let genesis_ctx = PinContext {
            rules_id: seq_hash(0xa0),
            tip: Tip {
                hash: seq_hash(0x80),
                height: 0,
                work: [2, 0, 0, 0],
            },
        };
        let genesis_reply = Reply::PostPin {
            id: 1,
            generation: 1,
            body: PostPin::Found {
                context: &genesis_ctx,
                payload: Found::Tip,
            },
        };
        let genesis_encoded = encode(&genesis_reply).unwrap();
        let genesis_expected = format!(
            "{{\"id\":\"1\",\"generation\":\"1\",\"status\":\"ok\",\
            \"rules_id\":\"{RULES_ID_HEX}\",\"tip_hash\":\"{TIP_HASH_HEX}\",\
            \"height\":\"0\",\
            \"chainwork\":\"0000000000000000000000000000000000000000000000000000000000000002\"}}\n"
        );
        assert_eq!(genesis_encoded, genesis_expected.as_bytes());
    }

    #[test]
    fn encode_found_header_exact_80_bytes() {
        let mut header = [0u8; HEADER_BYTES];
        for (i, b) in header.iter_mut().enumerate() {
            *b = 0x10u8.wrapping_add(i as u8);
        }
        let header_hex = hex_ref(&header);
        assert_eq!(header_hex.len(), 160);

        let reply = Reply::PostPin {
            id: 5,
            generation: 12,
            body: PostPin::Found {
                context: &PinContext {
                    rules_id: seq_hash(0xa0),
                    tip: Tip {
                        hash: seq_hash(0x80),
                        height: u32::MAX,
                        work: [0, 0, 0, 1],
                    },
                },
                payload: Found::Header {
                    hash: seq_hash(0x01),
                    header,
                },
            },
        };
        let encoded = encode(&reply).unwrap();
        let expected = format!(
            "{{\"id\":\"5\",\"generation\":\"12\",\"status\":\"ok\",\
            \"rules_id\":\"{RULES_ID_HEX}\",\"tip_hash\":\"{TIP_HASH_HEX}\",\
            \"height\":\"4294967295\",\"hash\":\"{HASH_HEX}\",\"header\":\"{header_hex}\"}}\n"
        );
        assert_eq!(encoded, expected.as_bytes());
    }

    #[test]
    fn encode_found_coin_empty_and_10k_script_and_rejects_oversized() {
        let context = PinContext {
            rules_id: seq_hash(0xa0),
            tip: Tip {
                hash: seq_hash(0x80),
                height: 100,
                work: [2, 0, 0, 0],
            },
        };

        let empty_coin_reply = Reply::PostPin {
            id: 1,
            generation: 2,
            body: PostPin::Found {
                context: &context,
                payload: Found::Coin {
                    outpoint: OutPoint {
                        txid: seq_hash(0x01),
                        vout: 0,
                    },
                    coin: Coin {
                        sats: 0,
                        height: 0,
                        coinbase: true,
                        script: Vec::new(),
                    },
                },
            },
        };
        let encoded_empty = encode(&empty_coin_reply).unwrap();
        let expected_empty = format!(
            "{{\"id\":\"1\",\"generation\":\"2\",\"status\":\"ok\",\
            \"rules_id\":\"{RULES_ID_HEX}\",\"tip_hash\":\"{TIP_HASH_HEX}\",\
            \"height\":\"100\",\"txid\":\"{HASH_HEX}\",\"vout\":0,\
            \"value\":\"0\",\"creation_height\":\"0\",\"coinbase\":true,\
            \"script_pubkey\":\"\"}}\n"
        );
        assert_eq!(encoded_empty, expected_empty.as_bytes());

        let script_10k: Vec<u8> = (0..MAX_SCRIPT_PUBKEY_BYTES)
            .map(|i| ((i * 31 + 7) & 0xff) as u8)
            .collect();
        let script_10k_hex = hex_ref(&script_10k);
        assert_eq!(script_10k_hex.len(), 20_000);

        let reply_10k = Reply::PostPin {
            id: u64::MAX,
            generation: u64::MAX,
            body: PostPin::Found {
                context: &PinContext {
                    rules_id: seq_hash(0xa0),
                    tip: Tip {
                        hash: seq_hash(0x80),
                        height: u32::MAX,
                        work: [u64::MAX; 4],
                    },
                },
                payload: Found::Coin {
                    outpoint: OutPoint {
                        txid: seq_hash(0x01),
                        vout: u32::MAX,
                    },
                    coin: Coin {
                        sats: u64::MAX,
                        height: u32::MAX,
                        coinbase: false,
                        script: script_10k,
                    },
                },
            },
        };
        let encoded_10k = encode(&reply_10k).unwrap();
        assert!(encoded_10k.len() <= MAX_REPLY_BYTES);
        let expected_10k = format!(
            "{{\"id\":\"18446744073709551615\",\"generation\":\"18446744073709551615\",\
            \"status\":\"ok\",\"rules_id\":\"{RULES_ID_HEX}\",\"tip_hash\":\"{TIP_HASH_HEX}\",\
            \"height\":\"4294967295\",\"txid\":\"{HASH_HEX}\",\"vout\":4294967295,\
            \"value\":\"18446744073709551615\",\"creation_height\":\"4294967295\",\
            \"coinbase\":false,\"script_pubkey\":\"{script_10k_hex}\"}}\n"
        );
        assert_eq!(encoded_10k, expected_10k.as_bytes());

        let oversized_reply = Reply::PostPin {
            id: 1,
            generation: 1,
            body: PostPin::Found {
                context: &context,
                payload: Found::Coin {
                    outpoint: OutPoint {
                        txid: seq_hash(0x01),
                        vout: 0,
                    },
                    coin: Coin {
                        sats: 1,
                        height: 1,
                        coinbase: false,
                        script: vec![0u8; MAX_SCRIPT_PUBKEY_BYTES + 1],
                    },
                },
            },
        };
        assert_eq!(
            encode(&oversized_reply),
            Err(EncodeError::ScriptTooLarge {
                len: MAX_SCRIPT_PUBKEY_BYTES + 1
            })
        );
    }

    #[test]
    fn canonical_json_string_escaping() {
        let mut all_controls = String::new();
        for b in 0x00u8..=0x1f {
            all_controls.push(char::from(b));
        }
        all_controls.push_str("\"\\/a\x7f₿");

        let mut out = Vec::new();
        push_json_str(&mut out, &all_controls);

        let expected = concat!(
            "\"",
            "\\u0000\\u0001\\u0002\\u0003\\u0004\\u0005\\u0006\\u0007",
            "\\b\\t\\n\\u000b\\f\\r\\u000e\\u000f",
            "\\u0010\\u0011\\u0012\\u0013\\u0014\\u0015\\u0016\\u0017",
            "\\u0018\\u0019\\u001a\\u001b\\u001c\\u001d\\u001e\\u001f",
            "\\\"\\\\/a\x7f₿",
            "\""
        );
        assert_eq!(out, expected.as_bytes());
    }

    fn sample_status() -> NodeStatus {
        NodeStatus {
            height: 840_000,
            hash: seq_hash(0x01),
            work: [2, 0, 0, 0],
            best_header_height: 840_001,
            ibd: false,
            pruned: true,
            prune_floor: 800_000,
            coins_height: 839_999,
            peers_connected: 8,
            unique_netgroups: 6,
            degraded_diversity: false,
            dbcache_bytes: 1_073_741_824,
            wal_bytes: 16_777_216,
            disk_free_mib: 65_536,
            recovery_state: RecoveryState::Ready,
        }
    }

    #[test]
    fn decode_request_all_methods() {
        assert_eq!(
            decode_request(b"{\"id\":\"1\",\"method\":\"get_tip\"}\n"),
            Ok(RpcRequest::Read(RpcRead {
                id: 1,
                method: Method::Tip
            }))
        );
        assert_eq!(
            decode_request(b"{\"id\":\"2\",\"method\":\"get_status\"}\n"),
            Ok(RpcRequest::Status { id: 2 })
        );
        assert_eq!(
            decode_request(b"{\"id\":\"3\",\"method\":\"stop\"}\n"),
            Ok(RpcRequest::Stop { id: 3 })
        );
        assert_eq!(
            decode_request(
                &format!("{{\"id\":\"42\",\"method\":\"get_header\",\"hash\":\"{HASH_HEX}\"}}\n")
                    .into_bytes()
            ),
            Ok(RpcRequest::Read(RpcRead {
                id: 42,
                method: Method::Header(seq_hash(0x01))
            }))
        );
    }

    #[test]
    fn decode_request_rejects_malformed_status_and_stop() {
        for case in [
            b"{\"id\":\"0\",\"method\":\"get_status\"}\n".to_vec(),
            b"{\"id\":\"01\",\"method\":\"stop\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_status\"}".to_vec(),
            b"{\"id\":\"1\",\"method\":\"get_status\",\"extra\":1}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"GET_STATUS\"}\n".to_vec(),
            b"{\"id\":\"1\",\"method\":\"stop\"} \n".to_vec(),
            b"{\"id\":\"18446744073709551616\",\"method\":\"stop\"}\n".to_vec(),
            vec![b'a'; MAX_REQUEST_BYTES + 1],
        ] {
            assert_eq!(decode_request(&case), Err(Malformed), "accepted: {case:?}");
        }
    }

    #[test]
    fn encode_status_exact_single_line() {
        let out = encode_status(7, &sample_status()).unwrap();
        let expected = format!(
            "{{\"id\":\"7\",\"status\":\"ok\",\"height\":\"840000\",\"hash\":\"{HASH_HEX}\",\"work\":\"0000000000000000000000000000000000000000000000000000000000000002\",\"best_header_height\":\"840001\",\"ibd\":false,\"pruned\":true,\"prune_floor\":\"800000\",\"coins_height\":\"839999\",\"peers_connected\":\"8\",\"unique_netgroups\":\"6\",\"degraded_diversity\":false,\"dbcache_bytes\":\"1073741824\",\"wal_bytes\":\"16777216\",\"disk_free_mib\":\"65536\",\"recovery_state\":\"ready\"}}\n"
        );
        assert_eq!(out, expected.as_bytes());
        assert!(out.len() <= MAX_REPLY_BYTES);
        assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 1);
    }

    #[test]
    fn encode_stop_exact_and_id_bounds() {
        assert_eq!(
            encode_stop(1, true).unwrap(),
            b"{\"id\":\"1\",\"status\":\"ok\",\"stopped\":true}\n"
        );
        assert_eq!(
            encode_stop(1, false).unwrap(),
            b"{\"id\":\"1\",\"status\":\"error\",\"stopped\":false}\n"
        );
        assert_eq!(encode_stop(0, true), Err(EncodeError::ZeroId));
        assert_eq!(encode_status(0, &sample_status()), Err(EncodeError::ZeroId));
        assert!(encode_stop(u64::MAX, true).is_ok());
        assert!(encode_status(u64::MAX, &sample_status()).is_ok());
    }
}
