//! Pure Bitcoin `addr` and BIP 155 `addrv2` payload codecs.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::message::{NET_ADDR_LEN, NetAddr};
use subcoin_primitives::compact::{self, CompactSizeError};

pub const MAX_ADDR_ENTRIES: usize = 1000;
pub const MAX_ADDRV2_ADDR_LEN: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrError {
    CompactSize(CompactSizeError),
    Truncated,
    TrailingBytes,
    TooManyItems,
    InvalidAddrLength,
}

impl From<CompactSizeError> for AddrError {
    fn from(err: CompactSizeError) -> Self {
        Self::CompactSize(err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddrEntry {
    pub time: u32,
    pub services: u64,
    pub addr: SocketAddr,
}

pub const fn encode_sendaddrv2() -> [u8; 0] {
    []
}

pub const fn encode_getaddr() -> [u8; 0] {
    []
}

fn take_chunk<const N: usize>(cur: &mut &[u8]) -> Result<[u8; N], AddrError> {
    let Some((head, tail)) = cur.split_first_chunk::<N>() else {
        return Err(AddrError::Truncated);
    };
    *cur = tail;
    Ok(*head)
}

pub fn decode_addr(payload: &[u8]) -> Result<Vec<AddrEntry>, AddrError> {
    let decoded = compact::decode(payload, MAX_ADDR_ENTRIES as u64)?;
    let count = usize::try_from(decoded.value).map_err(|_| AddrError::TooManyItems)?;
    let mut rest = payload
        .get(decoded.consumed..)
        .ok_or(AddrError::Truncated)?;
    let expected = count
        .checked_mul(4 + NET_ADDR_LEN)
        .ok_or(AddrError::TooManyItems)?;
    match rest.len().cmp(&expected) {
        std::cmp::Ordering::Less => return Err(AddrError::Truncated),
        std::cmp::Ordering::Greater => return Err(AddrError::TrailingBytes),
        std::cmp::Ordering::Equal => {}
    }

    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let time = u32::from_le_bytes(take_chunk::<4>(&mut rest)?);
        let net = NetAddr::from_bytes(&take_chunk::<NET_ADDR_LEN>(&mut rest)?);
        let ip = net.ip;
        let addr = if ip[..10] == [0u8; 10] && ip[10] == 0xff && ip[11] == 0xff {
            SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15])),
                net.port,
            )
        } else {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), net.port)
        };
        entries.push(AddrEntry {
            time,
            services: net.services,
            addr,
        });
    }
    Ok(entries)
}

pub fn decode_addrv2(payload: &[u8]) -> Result<Vec<AddrEntry>, AddrError> {
    let decoded = compact::decode(payload, MAX_ADDR_ENTRIES as u64)?;
    let count = usize::try_from(decoded.value).map_err(|_| AddrError::TooManyItems)?;
    let mut cur = payload
        .get(decoded.consumed..)
        .ok_or(AddrError::Truncated)?;

    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let time = u32::from_le_bytes(take_chunk::<4>(&mut cur)?);
        let services_decoded = compact::decode(cur, u64::MAX)?;
        let services = services_decoded.value;
        cur = cur
            .get(services_decoded.consumed..)
            .ok_or(AddrError::Truncated)?;
        let net_id = take_chunk::<1>(&mut cur)?[0];
        let len_decoded = compact::decode(cur, MAX_ADDRV2_ADDR_LEN as u64)?;
        let addr_len = usize::try_from(len_decoded.value).map_err(|_| AddrError::TooManyItems)?;
        cur = cur
            .get(len_decoded.consumed..)
            .ok_or(AddrError::Truncated)?;

        let expected_len = match net_id {
            0x01 => Some(4),
            0x02 => Some(16),
            0x03 => Some(10),
            0x04 => Some(32),
            0x05 => Some(32),
            0x06 => Some(16),
            _ => None,
        };
        if let Some(expected) = expected_len
            && addr_len != expected
        {
            return Err(AddrError::InvalidAddrLength);
        }
        let (addr_bytes, tail) = cur.split_at_checked(addr_len).ok_or(AddrError::Truncated)?;
        cur = tail;
        let port = u16::from_be_bytes(take_chunk::<2>(&mut cur)?);

        match net_id {
            0x01 => {
                let ip: [u8; 4] = addr_bytes
                    .try_into()
                    .map_err(|_| AddrError::InvalidAddrLength)?;
                entries.push(AddrEntry {
                    time,
                    services,
                    addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port),
                });
            }
            0x02 => {
                let ip: [u8; 16] = addr_bytes
                    .try_into()
                    .map_err(|_| AddrError::InvalidAddrLength)?;
                entries.push(AddrEntry {
                    time,
                    services,
                    addr: SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port),
                });
            }
            _ => {}
        }
    }
    if !cur.is_empty() {
        return Err(AddrError::TrailingBytes);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn push_compact(out: &mut Vec<u8>, value: u64) {
        if value < 0xFD {
            out.push(value as u8);
        } else if value <= u16::MAX as u64 {
            out.push(0xFD);
            out.extend_from_slice(&(value as u16).to_le_bytes());
        } else {
            out.push(0xFE);
            out.extend_from_slice(&(value as u32).to_le_bytes());
        }
    }

    fn addr_payload(entries: &[(u32, u64, NetAddr)]) -> Vec<u8> {
        let mut out = Vec::new();
        push_compact(&mut out, entries.len() as u64);
        for (time, _services, net) in entries {
            out.extend_from_slice(&time.to_le_bytes());
            out.extend_from_slice(&net.to_bytes());
        }
        out
    }

    fn addrv2_entry(
        out: &mut Vec<u8>,
        time: u32,
        services: u64,
        net_id: u8,
        addr: &[u8],
        port: u16,
    ) {
        out.extend_from_slice(&time.to_le_bytes());
        push_compact(out, services);
        out.push(net_id);
        push_compact(out, addr.len() as u64);
        out.extend_from_slice(addr);
        out.extend_from_slice(&port.to_be_bytes());
    }

    #[test]
    fn empty_payloads() {
        assert_eq!(encode_sendaddrv2(), []);
        assert_eq!(encode_getaddr(), []);
        assert_eq!(decode_addr(&[0x00]), Ok(Vec::new()));
        assert_eq!(decode_addrv2(&[0x00]), Ok(Vec::new()));
    }

    #[test]
    fn addr_ipv4_and_ipv6() {
        let v4 = NetAddr::ipv4(1, [192, 168, 0, 1], 8333);
        let v6 = NetAddr {
            services: 2,
            ip: [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            port: 8333,
        };
        let raw = addr_payload(&[(100, 1, v4), (200, 2, v6)]);
        let expected = vec![
            AddrEntry {
                time: 100,
                services: 1,
                addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 1)), 8333),
            },
            AddrEntry {
                time: 200,
                services: 2,
                addr: SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::from([
                        0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
                    ])),
                    8333,
                ),
            },
        ];
        assert_eq!(decode_addr(&raw), Ok(expected));
    }

    #[test]
    fn addrv2_ipv4_ipv6_and_multibyte_services() {
        let mut raw = vec![0x02];
        addrv2_entry(&mut raw, 7, 0x0102, 0x01, &[10, 0, 0, 9], 8333);
        addrv2_entry(
            &mut raw,
            8,
            1_000_000,
            0x02,
            &[0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            8333,
        );
        assert_eq!(
            decode_addrv2(&raw),
            Ok(vec![
                AddrEntry {
                    time: 7,
                    services: 0x0102,
                    addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)), 8333),
                },
                AddrEntry {
                    time: 8,
                    services: 1_000_000,
                    addr: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from([
                            0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
                        ])),
                        8333,
                    ),
                },
            ])
        );
    }

    #[test]
    fn addrv2_skips_non_ip_and_unknown() {
        let mut raw = vec![0x05];
        addrv2_entry(&mut raw, 1, 1, 0x04, &[0xAB; 32], 8333); // TorV3
        addrv2_entry(&mut raw, 2, 1, 0x05, &[0xCD; 32], 8333); // I2P
        addrv2_entry(&mut raw, 3, 1, 0x06, &[0xEF; 16], 8333); // CJDNS
        addrv2_entry(&mut raw, 4, 1, 0x03, &[0x11; 10], 8333); // TorV2
        addrv2_entry(&mut raw, 5, 1, 0x7F, &[0x22; 7], 8333); // unknown
        assert_eq!(decode_addrv2(&raw), Ok(Vec::new()));
    }

    #[test]
    fn addrv2_invalid_known_lengths() {
        for (net_id, len) in [
            (0x01u8, 5usize),
            (0x02, 15),
            (0x03, 9),
            (0x04, 31),
            (0x05, 33),
            (0x06, 17),
        ] {
            let mut raw = vec![0x01];
            addrv2_entry(&mut raw, 1, 1, net_id, &vec![0u8; len], 8333);
            assert_eq!(decode_addrv2(&raw), Err(AddrError::InvalidAddrLength));
        }
    }

    #[test]
    fn rejects_overlimits_and_malformed() {
        // addr_len == 513
        let mut raw = vec![0x01];
        addrv2_entry(&mut raw, 1, 1, 0x7F, &vec![0u8; 513], 8333);
        assert_eq!(
            decode_addrv2(&raw),
            Err(AddrError::CompactSize(CompactSizeError::LimitExceeded))
        );
        // count == 1001
        assert_eq!(
            decode_addr(&[0xFD, 0xE9, 0x03]),
            Err(AddrError::CompactSize(CompactSizeError::LimitExceeded))
        );
        assert_eq!(
            decode_addrv2(&[0xFD, 0xE9, 0x03]),
            Err(AddrError::CompactSize(CompactSizeError::LimitExceeded))
        );
        // non-canonical CompactSize
        assert_eq!(
            decode_addr(&[0xFD, 0x01, 0x00]),
            Err(AddrError::CompactSize(CompactSizeError::NonCanonical))
        );
        // truncation: addr with missing entry bytes
        let full = addr_payload(&[(1, 1, NetAddr::ipv4(1, [1, 2, 3, 4], 8333))]);
        assert_eq!(
            decode_addr(&full[..full.len() - 1]),
            Err(AddrError::Truncated)
        );
        assert_eq!(decode_addr(&[0x01]), Err(AddrError::Truncated));
        // addrv2 truncated port
        let mut trunc = vec![0x01];
        addrv2_entry(&mut trunc, 1, 1, 0x01, &[1, 2, 3, 4], 8333);
        assert_eq!(
            decode_addrv2(&trunc[..trunc.len() - 1]),
            Err(AddrError::Truncated)
        );
        // trailing bytes
        let mut trail = addr_payload(&[]);
        trail.push(0x00);
        assert_eq!(decode_addr(&trail), Err(AddrError::TrailingBytes));
        let mut trail2 = vec![0x01];
        addrv2_entry(&mut trail2, 1, 1, 0x01, &[1, 2, 3, 4], 8333);
        trail2.push(0x00);
        assert_eq!(decode_addrv2(&trail2), Err(AddrError::TrailingBytes));
        // empty payload
        assert_eq!(
            decode_addr(&[]),
            Err(AddrError::CompactSize(CompactSizeError::Truncated))
        );
    }
}
