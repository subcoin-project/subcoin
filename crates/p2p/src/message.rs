//! Bitcoin P2P v1 session payload codecs (`version`, `verack`, `ping`, `pong`, `sendheaders`).

use crate::session::{BIP31_MIN_VERSION, MAX_USER_AGENT_LEN, OutboundVersion, PeerVersion};
use subcoin_primitives::compact::{self, CompactSizeError};

pub const NET_ADDR_LEN: usize = 26;
pub const VERSION_MIN_LEN: usize = 46;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetAddr {
    pub services: u64,
    pub ip: [u8; 16],
    pub port: u16,
}

impl NetAddr {
    pub const fn ipv4(services: u64, ip: [u8; 4], port: u16) -> Self {
        Self {
            services,
            ip: [
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, ip[0], ip[1], ip[2], ip[3],
            ],
            port,
        }
    }

    pub fn to_bytes(self) -> [u8; NET_ADDR_LEN] {
        let mut out = [0u8; NET_ADDR_LEN];
        out[0..8].copy_from_slice(&self.services.to_le_bytes());
        out[8..24].copy_from_slice(&self.ip);
        out[24..26].copy_from_slice(&self.port.to_be_bytes());
        out
    }

    pub const fn from_bytes(raw: &[u8; NET_ADDR_LEN]) -> Self {
        Self {
            services: u64::from_le_bytes([
                raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
            ]),
            ip: [
                raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15], raw[16],
                raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
            ],
            port: u16::from_be_bytes([raw[24], raw[25]]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadError {
    Truncated,
    NonCanonicalCompactSize,
    UserAgentTooLong,
    TrailingBytes,
    NonEmptyPayload,
    InvalidLength,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedVersion<'a> {
    pub peer: PeerVersion,
    pub addr_recv: NetAddr,
    pub addr_from: Option<NetAddr>,
    pub user_agent: Option<&'a [u8]>,
}

fn take_array<const N: usize>(cur: &mut &[u8]) -> Result<[u8; N], PayloadError> {
    let Some((head, tail)) = cur.split_first_chunk::<N>() else {
        return Err(PayloadError::Truncated);
    };
    *cur = tail;
    Ok(*head)
}

/// Decodes a v1 `version` payload per Core v31.0 optional tail framing.
/// Rejects partial optional fields, non-canonical CompactSize, >256B user agents, and trailing bytes.
pub fn decode_version(payload: &[u8]) -> Result<DecodedVersion<'_>, PayloadError> {
    let mut cur = payload;
    let peer = PeerVersion {
        version: i32::from_le_bytes(take_array::<4>(&mut cur)?),
        services: u64::from_le_bytes(take_array::<8>(&mut cur)?),
        timestamp: i64::from_le_bytes(take_array::<8>(&mut cur)?),
        nonce: None,
        user_agent_len: 0,
        start_height: 0,
        relay: true,
    };
    let addr_recv = NetAddr::from_bytes(&take_array::<NET_ADDR_LEN>(&mut cur)?);
    let mut out = DecodedVersion {
        peer,
        addr_recv,
        addr_from: None,
        user_agent: None,
    };
    if cur.is_empty() {
        return Ok(out);
    }
    out.addr_from = Some(NetAddr::from_bytes(&take_array::<NET_ADDR_LEN>(&mut cur)?));
    out.peer.nonce = Some(u64::from_le_bytes(take_array::<8>(&mut cur)?));
    if cur.is_empty() {
        return Ok(out);
    }
    let cs = compact::decode(cur, MAX_USER_AGENT_LEN as u64).map_err(|e| match e {
        CompactSizeError::Truncated => PayloadError::Truncated,
        CompactSizeError::NonCanonical => PayloadError::NonCanonicalCompactSize,
        CompactSizeError::LimitExceeded => PayloadError::UserAgentTooLong,
    })?;
    let (_, rest) = cur
        .split_at_checked(cs.consumed)
        .ok_or(PayloadError::Truncated)?;
    let ua_len = usize::try_from(cs.value).map_err(|_| PayloadError::UserAgentTooLong)?;
    let (ua, rest) = rest
        .split_at_checked(ua_len)
        .ok_or(PayloadError::Truncated)?;
    cur = rest;
    out.user_agent = Some(ua);
    out.peer.user_agent_len = ua.len();
    if cur.is_empty() {
        return Ok(out);
    }
    out.peer.start_height = i32::from_le_bytes(take_array::<4>(&mut cur)?);
    if cur.is_empty() {
        return Ok(out);
    }
    out.peer.relay = take_array::<1>(&mut cur)?[0] != 0;
    if !cur.is_empty() {
        return Err(PayloadError::TrailingBytes);
    }
    Ok(out)
}

pub fn encode_version(
    version: OutboundVersion,
    addr_recv: NetAddr,
    addr_from: NetAddr,
    user_agent: &[u8],
) -> Result<Vec<u8>, PayloadError> {
    if user_agent.len() > MAX_USER_AGENT_LEN {
        return Err(PayloadError::UserAgentTooLong);
    }
    let ua_len = compact::encode(
        u64::try_from(user_agent.len()).map_err(|_| PayloadError::UserAgentTooLong)?,
    );
    let ua_prefix = ua_len
        .bytes
        .get(..ua_len.len)
        .ok_or(PayloadError::InvalidLength)?;
    let total = VERSION_MIN_LEN
        .checked_add(NET_ADDR_LEN)
        .and_then(|n| n.checked_add(8))
        .and_then(|n| n.checked_add(ua_prefix.len()))
        .and_then(|n| n.checked_add(user_agent.len()))
        .and_then(|n| n.checked_add(5))
        .ok_or(PayloadError::InvalidLength)?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&version.version.to_le_bytes());
    out.extend_from_slice(&version.services.to_le_bytes());
    out.extend_from_slice(&version.timestamp.to_le_bytes());
    out.extend_from_slice(&addr_recv.to_bytes());
    out.extend_from_slice(&addr_from.to_bytes());
    out.extend_from_slice(&version.nonce.to_le_bytes());
    out.extend_from_slice(ua_prefix);
    out.extend_from_slice(user_agent);
    out.extend_from_slice(&version.start_height.to_le_bytes());
    out.push(u8::from(version.relay));
    Ok(out)
}

fn decode_empty(payload: &[u8]) -> Result<(), PayloadError> {
    if payload.is_empty() {
        Ok(())
    } else {
        Err(PayloadError::NonEmptyPayload)
    }
}

pub fn decode_verack(payload: &[u8]) -> Result<(), PayloadError> {
    decode_empty(payload)
}
pub const fn encode_verack() -> [u8; 0] {
    []
}
pub fn decode_sendheaders(payload: &[u8]) -> Result<(), PayloadError> {
    decode_empty(payload)
}
pub const fn encode_sendheaders() -> [u8; 0] {
    []
}

pub fn decode_ping(payload: &[u8], negotiated_version: u32) -> Result<Option<u64>, PayloadError> {
    if negotiated_version >= BIP31_MIN_VERSION {
        let raw: [u8; 8] = payload
            .try_into()
            .map_err(|_| PayloadError::InvalidLength)?;
        Ok(Some(u64::from_le_bytes(raw)))
    } else if payload.is_empty() {
        Ok(None)
    } else {
        Err(PayloadError::InvalidLength)
    }
}

pub fn encode_ping(nonce: Option<u64>) -> Vec<u8> {
    nonce.map_or_else(Vec::new, |n| n.to_le_bytes().to_vec())
}

pub fn decode_pong(payload: &[u8]) -> Result<u64, PayloadError> {
    let raw: [u8; 8] = payload
        .try_into()
        .map_err(|_| PayloadError::InvalidLength)?;
    Ok(u64::from_le_bytes(raw))
}

pub const fn encode_pong(nonce: u64) -> [u8; 8] {
    nonce.to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 2, 0);
        s.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                (((c[0] as char).to_digit(16).expect("hex") << 4)
                    | (c[1] as char).to_digit(16).expect("hex")) as u8
            })
            .collect()
    }

    #[test]
    fn fixture_t04_t12_t15_t36_version_bytes() {
        let lo = |svc| NetAddr::ipv4(svc, [127, 0, 0, 1], 8333);
        let t04 = hex(
            "8011010000000000000000000000000000000000000000000000000000000000000000000000ffff7f000001208d000000000000000000000000000000000000ffff7f000001208d0807060504030201000000000000",
        );
        let v04 = OutboundVersion {
            version: 70016,
            services: 0,
            timestamp: 0,
            nonce: 0x0102_0304_0506_0708,
            start_height: 0,
            relay: false,
        };
        assert_eq!(encode_version(v04, lo(0), lo(0), b""), Ok(t04.clone()));
        let d04 = decode_version(&t04).expect("t04");
        assert_eq!(
            (
                d04.peer.version,
                d04.peer.nonce,
                d04.peer.relay,
                d04.addr_recv,
                d04.addr_from,
                d04.user_agent
            ),
            (
                70016,
                Some(0x0102_0304_0506_0708),
                false,
                lo(0),
                Some(lo(0)),
                Some(b"".as_slice())
            )
        );
        let t12 = hex(
            "387c00000908000000000000fbffffffffffffff000000000000000000000000000000000000ffff7f000001208d090800000000000000000000000000000000ffff7f000001208d6300000000000000062f636f72652f0000000000",
        );
        let d12 = decode_version(&t12).expect("t12");
        assert_eq!(
            d12.peer,
            PeerVersion {
                version: 31800,
                services: 0x0809,
                timestamp: -5,
                nonce: Some(99),
                user_agent_len: 6,
                start_height: 0,
                relay: false
            }
        );
        assert_eq!(
            (d12.addr_recv, d12.addr_from, d12.user_agent),
            (lo(0), Some(lo(0x0809)), Some(b"/core/".as_slice()))
        );
        assert_eq!(
            encode_version(
                OutboundVersion {
                    version: 31800,
                    services: 0x0809,
                    timestamp: -5,
                    nonce: 99,
                    start_height: 0,
                    relay: false
                },
                lo(0),
                lo(0x0809),
                b"/core/"
            ),
            Ok(t12)
        );
        let t15 = hex(
            "8011010008040000000000006400000000000000000000000000000000000000000000000000ffff7f000001208d080400000000000000000000000000000000ffff7f000001208d6300000000000000000000000000",
        );
        assert_eq!(
            encode_version(
                OutboundVersion {
                    version: 70016,
                    services: 0x0408,
                    timestamp: 100,
                    nonce: 99,
                    start_height: 0,
                    relay: false
                },
                lo(0),
                lo(0x0408),
                b""
            ),
            Ok(t15.clone())
        );
        assert_eq!(decode_version(&t15).expect("t15").peer.services, 0x0408);
        let t36 = hex(
            "8011010009000000000000006400000000000000000000000000000000000000000000000000ffff7f000001208d090000000000000000000000000000000000ffff7f000001208d",
        );
        assert_eq!(decode_version(&t36), Err(PayloadError::Truncated));
    }

    #[test]
    fn version_optional_boundaries_limits_and_no_alias() {
        let lo = NetAddr::ipv4(0, [127, 0, 0, 1], 8333);
        let base = encode_version(
            OutboundVersion {
                version: 70016,
                services: 9,
                timestamp: 1,
                nonce: 42,
                start_height: -1,
                relay: false,
            },
            lo,
            lo,
            b"",
        )
        .expect("base");
        for n in [0, 45, 47, 72, 79, 82, 84] {
            assert_eq!(decode_version(&base[..n]), Err(PayloadError::Truncated));
        }
        let d46 = decode_version(&base[..46]).expect("46");
        assert_eq!(
            (
                d46.addr_from,
                d46.peer.nonce,
                d46.user_agent,
                d46.peer.start_height,
                d46.peer.relay
            ),
            (None, None, None, 0, true)
        );
        let d80 = decode_version(&base[..80]).expect("80");
        assert_eq!(
            (
                d80.addr_from,
                d80.peer.nonce,
                d80.user_agent,
                d80.peer.start_height,
                d80.peer.relay
            ),
            (Some(lo), Some(42), None, 0, true)
        );
        let d81 = decode_version(&base[..81]).expect("81");
        assert_eq!(
            (d81.user_agent, d81.peer.start_height, d81.peer.relay),
            (Some(b"".as_slice()), 0, true)
        );
        let d85 = decode_version(&base[..85]).expect("85");
        assert_eq!((d85.peer.start_height, d85.peer.relay), (-1, true));
        let mut r2 = base.clone();
        r2[85] = 2;
        assert!(decode_version(&r2).expect("r2").peer.relay);
        let mut over = base.clone();
        over.push(0);
        assert_eq!(decode_version(&over), Err(PayloadError::TrailingBytes));
        let bad_tails: &[(&[u8], PayloadError)] = &[
            (&[0xfd], PayloadError::Truncated),
            (&[0xfd, 0, 0], PayloadError::NonCanonicalCompactSize),
            (&[0xfd, 1, 1], PayloadError::UserAgentTooLong),
            (&[3, b'a', b'b'], PayloadError::Truncated),
        ];
        for &(tail, err) in bad_tails {
            let mut b = base[..80].to_vec();
            b.extend_from_slice(tail);
            assert_eq!(decode_version(&b), Err(err));
        }
        for (len, wire_len) in [(252usize, 338usize), (253, 341), (256, 344)] {
            let ua = vec![b'x'; len];
            let raw = encode_version(
                OutboundVersion {
                    version: 70016,
                    services: 9,
                    timestamp: 1,
                    nonce: 7,
                    start_height: 5,
                    relay: true,
                },
                lo,
                lo,
                &ua,
            )
            .expect("ua");
            assert_eq!(raw.len(), wire_len);
            let d = decode_version(&raw).expect("dec");
            assert_eq!(
                (d.user_agent, d.peer.user_agent_len),
                (Some(ua.as_slice()), len)
            );
        }
        assert_eq!(
            encode_version(
                OutboundVersion {
                    version: 70016,
                    services: 9,
                    timestamp: 1,
                    nonce: 7,
                    start_height: 5,
                    relay: true
                },
                lo,
                lo,
                &[b'x'; 257]
            ),
            Err(PayloadError::UserAgentTooLong)
        );
    }

    #[test]
    fn verack_sendheaders_and_t29_ping_pong() {
        assert_eq!(
            (encode_verack(), decode_verack(&[]), decode_verack(&[0])),
            ([], Ok(()), Err(PayloadError::NonEmptyPayload))
        );
        assert_eq!(
            (
                encode_sendheaders(),
                decode_sendheaders(&[]),
                decode_sendheaders(&[0])
            ),
            ([], Ok(()), Err(PayloadError::NonEmptyPayload))
        );
        let raw = hex("8877665544332211");
        assert_eq!(decode_ping(&raw, 70016), Ok(Some(0x1122_3344_5566_7788)));
        assert_eq!(encode_ping(Some(0x1122_3344_5566_7788)), raw);
        assert_eq!(
            (
                encode_pong(0x1122_3344_5566_7788).as_slice(),
                decode_pong(&raw)
            ),
            (raw.as_slice(), Ok(0x1122_3344_5566_7788))
        );
        assert_eq!(
            (
                decode_ping(&[0; 8], BIP31_MIN_VERSION),
                decode_ping(&[], BIP31_MIN_VERSION),
                decode_ping(&[0; 7], BIP31_MIN_VERSION)
            ),
            (
                Ok(Some(0)),
                Err(PayloadError::InvalidLength),
                Err(PayloadError::InvalidLength)
            )
        );
        assert_eq!(
            (
                decode_ping(&[], 60000),
                decode_ping(&raw, 60000),
                encode_ping(None),
                decode_pong(&[]),
                decode_pong(&[0; 9])
            ),
            (
                Ok(None),
                Err(PayloadError::InvalidLength),
                vec![],
                Err(PayloadError::InvalidLength),
                Err(PayloadError::InvalidLength)
            )
        );
    }
}
