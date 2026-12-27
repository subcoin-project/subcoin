//! Mainnet DNS seed discovery (Bitcoin Core v31.0 seeds, cited below).

use std::{
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

// bitcoin/bitcoin@6574cb40869b96b9ffc79c19dc8f4e467d60f321,
// src/kernel/chainparams.cpp:144-151
const MAINNET_SEEDS: [&str; 8] = [
    "seed.bitcoin.sipa.be.",
    "dnsseed.bluematt.me.",
    "seed.bitcoin.jonasschnelli.ch.",
    "seed.btc.petertodd.net.",
    "seed.bitcoin.sprovoost.nl.",
    "dnsseed.emzy.de.",
    "seed.bitcoin.wiz.biz.",
    "seed.mainnet.achownodes.xyz.",
];

pub(crate) const MAINNET_PORT: u16 = 8333;
const MAX_PEERS: usize = 8;
const DNS_TIMEOUT: Duration = Duration::from_secs(10);

/// Reject all non-global-unicast addresses (see boundary tests).
pub(crate) fn is_routable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(a == 0
                || a == 10
                || (a == 100 && (64..=127).contains(&b))
                || a == 127
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 168)
                || (a == 198 && (18..=19).contains(&b))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                || a >= 224)
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] & 0xffc0) == 0xfec0
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
                || (segments[0] == 0x0100
                    && segments[1] == 0
                    && segments[2] == 0
                    && segments[3] == 0)
                || v6.to_ipv4_mapped().is_some())
        }
    }
}

/// Round-robin interleave across seeds, IPv4 routable peers before IPv6,
/// deduplicated by IP and capped at `max_peers.min(MAX_PEERS)`.
pub(crate) fn select_peers_from_seeds(
    per_seed: &[Vec<SocketAddr>],
    max_peers: usize,
) -> Vec<SocketAddr> {
    let cap = max_peers.min(MAX_PEERS);
    let mut peers: Vec<SocketAddr> = Vec::with_capacity(cap);
    for want_v4 in [true, false] {
        let mut indices = vec![0usize; per_seed.len()];
        loop {
            if peers.len() == cap {
                return peers;
            }
            let mut progressed = false;
            for seed_idx in 0..per_seed.len() {
                if peers.len() == cap {
                    break;
                }
                let mut pos = indices[seed_idx];
                while pos < per_seed[seed_idx].len() {
                    let addr = per_seed[seed_idx][pos];
                    if matches!(addr.ip(), IpAddr::V4(_)) != want_v4 {
                        pos += 1;
                        continue;
                    }
                    if addr.port() == 0
                        || !is_routable(addr.ip())
                        || peers.iter().any(|peer| peer.ip() == addr.ip())
                    {
                        pos += 1;
                        continue;
                    }
                    indices[seed_idx] = pos + 1;
                    peers.push(addr);
                    progressed = true;
                    break;
                }
            }
            if !progressed {
                break;
            }
        }
    }
    peers
}

/// Resolve the mainnet seeds, tolerating individual DNS failures; error only
/// if no routable peer is resolved. Total DNS wall time is bounded by
/// `DNS_TIMEOUT`: a stalled resolver cannot hang discovery indefinitely.
pub(crate) fn resolve_mainnet_seeds(max_peers: usize) -> Result<Vec<SocketAddr>, String> {
    let (tx, rx) = mpsc::channel::<(usize, Vec<SocketAddr>)>();
    for (seed_idx, seed) in MAINNET_SEEDS.iter().enumerate() {
        let tx = tx.clone();
        let seed = *seed;
        thread::spawn(move || {
            let addrs = (seed, MAINNET_PORT)
                .to_socket_addrs()
                .map(|iter| iter.collect())
                .unwrap_or_default();
            let _ = tx.send((seed_idx, addrs));
        });
    }
    drop(tx);
    let mut per_seed: Vec<Vec<SocketAddr>> = vec![Vec::new(); MAINNET_SEEDS.len()];
    let mut received = 0usize;
    let deadline = Instant::now() + DNS_TIMEOUT;
    while received < MAINNET_SEEDS.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok((seed_idx, addrs)) => {
                per_seed[seed_idx] = addrs;
                received += 1;
            }
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                break;
            }
        }
    }
    drop(rx);
    let peers = select_peers_from_seeds(&per_seed, max_peers);
    if peers.is_empty() {
        Err("no routable mainnet DNS seed peers resolved".into())
    } else {
        Ok(peers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(raw: &str) -> SocketAddr {
        raw.parse().unwrap()
    }

    #[test]
    fn routable_rejects_non_public_addresses() {
        for raw in [
            "0.0.0.0",
            "127.0.0.1",
            "127.53.1.2",
            "224.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.1.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "100.64.0.1",
            "100.127.255.254",
            "::",
            "::1",
            "ff02::1",
            "fe80::1",
            "febf::1",
            "2001:db8::1",
            "fc00::1",
            "fd12:3456::1",
            "0.1.2.3",
            "192.0.0.1",
            "198.18.0.1",
            "198.19.255.254",
            "240.0.0.1",
            "::ffff:8.8.8.8",
            "::ffff:127.0.0.1",
            "fec0::1",
            "100::1",
        ] {
            assert!(!is_routable(raw.parse::<IpAddr>().unwrap()), "{raw}");
        }
    }

    #[test]
    fn routable_accepts_public_addresses() {
        for raw in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "100.63.255.254",
            "100.128.0.1",
            "192.0.3.1",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "2001:db9::1",
        ] {
            assert!(is_routable(raw.parse::<IpAddr>().unwrap()), "{raw}");
        }
    }

    #[test]
    fn select_peers_filters_deduplicates_and_caps() {
        let candidates = vec![vec![
            addr("10.0.0.1:8333"),
            addr("[2606:4700:4700::1111]:8333"),
            addr("8.8.8.8:8333"),
            addr("8.8.8.8:9999"),
            addr("1.1.1.1:0"),
            addr("9.9.9.9:8333"),
        ]];
        assert_eq!(
            select_peers_from_seeds(&candidates, 8),
            vec![
                addr("8.8.8.8:8333"),
                addr("9.9.9.9:8333"),
                addr("[2606:4700:4700::1111]:8333"),
            ]
        );
        assert_eq!(
            select_peers_from_seeds(&candidates, 1),
            vec![addr("8.8.8.8:8333")]
        );
        assert!(select_peers_from_seeds(&candidates, 0).is_empty());
    }

    #[test]
    fn select_peers_from_seeds_round_robins_ipv4_first_and_caps() {
        let seeds: Vec<Vec<SocketAddr>> = [
            [
                "8.8.8.8:8333",
                "[2606:4700:4700::1111]:8333",
                "1.1.1.1:8333",
                "[2606:4700:4700::2222]:8333",
            ],
            [
                "8.8.4.4:8333",
                "[2001:4860:4860::8888]:8333",
                "9.9.9.9:8333",
                "[2001:4860:4860::9999]:8333",
            ],
            [
                "1.0.0.1:8333",
                "[2606:4700:4700::3333]:8333",
                "8.8.8.4:8333",
                "[2001:db9::1]:8333",
            ],
        ]
        .into_iter()
        .map(|seed| seed.into_iter().map(addr).collect())
        .collect();
        let peers = select_peers_from_seeds(&seeds, 99);
        assert_eq!(peers.len(), 8);
        assert_eq!(
            &peers[..3],
            &[
                addr("8.8.8.8:8333"),
                addr("8.8.4.4:8333"),
                addr("1.0.0.1:8333")
            ]
        );
        assert!(
            peers[..6].iter().all(|p| matches!(p.ip(), IpAddr::V4(_))),
            "{peers:?}"
        );
        assert!(
            peers[6..].iter().all(|p| matches!(p.ip(), IpAddr::V6(_))),
            "{peers:?}"
        );
        assert!(peers.contains(&addr("[2606:4700:4700::1111]:8333")));
        assert!(peers.contains(&addr("[2001:4860:4860::8888]:8333")));
    }
}
