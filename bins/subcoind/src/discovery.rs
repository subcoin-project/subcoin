//! Mainnet DNS seed discovery (Bitcoin Core v31.0 seeds, cited below).

use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::{LazyLock, Mutex, mpsc},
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
const MAX_PEERS: usize = 64;
const DNS_TIMEOUT: Duration = Duration::from_secs(10);
const DNS_QUORUM_GRACE: Duration = Duration::from_secs(2);
const DNS_QUORUM_SEEDS: usize = 3;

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
                // Benchmarking, Teredo, 6to4, ORCHID/ORCHIDv2, NAT64, IPv4-compatible.
                || (segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0)
                || (segments[0] == 0x2001 && segments[1] == 0)
                || segments[0] == 0x2002
                || (segments[0] == 0x2001 && (0x0010..=0x002f).contains(&segments[1]))
                || (segments[0] == 0x0064
                    && segments[1] == 0xff9b
                    && (segments[2..6] == [0; 4] || segments[2] == 1))
                || segments[0..6] == [0; 6]
                || (segments[0] == 0x0100
                    && segments[1] == 0
                    && segments[2] == 0
                    && segments[3] == 0)
                || v6.to_ipv4_mapped().is_some())
        }
    }
}

/// Eclipse netgroup: IPv4 /16 or IPv6 /32. Caps bound per-group peers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum NetGroup {
    V4([u8; 2]),
    V6([u8; 4]),
}

pub(crate) fn netgroup(ip: IpAddr) -> NetGroup {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            NetGroup::V4([o[0], o[1]])
        }
        IpAddr::V6(v6) => {
            let o = v6.octets();
            NetGroup::V6([o[0], o[1], o[2], o[3]])
        }
    }
}

/// One round-robin pass (IPv4 then IPv6). `enforce_netgroup` keeps at most
/// one peer per `NetGroup`; always deduplicates by IP.
fn select_pass(
    per_seed: &[Vec<SocketAddr>],
    peers: &mut Vec<SocketAddr>,
    cap: usize,
    enforce_netgroup: bool,
) {
    for want_v4 in [true, false] {
        let mut indices = vec![0usize; per_seed.len()];
        loop {
            if peers.len() == cap {
                return;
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
                        || (enforce_netgroup
                            && peers
                                .iter()
                                .any(|peer| netgroup(peer.ip()) == netgroup(addr.ip())))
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
}

/// Pass 1 enforces one peer per netgroup; pass 2 fills by distinct IP only.
pub(crate) fn select_peers_from_seeds(
    per_seed: &[Vec<SocketAddr>],
    max_peers: usize,
) -> Vec<SocketAddr> {
    let cap = max_peers.min(MAX_PEERS);
    let mut peers: Vec<SocketAddr> = Vec::with_capacity(cap);
    select_pass(per_seed, &mut peers, cap, true);
    if peers.len() < cap {
        select_pass(per_seed, &mut peers, cap, false);
    }
    peers
}

/// Resolve the mainnet seeds, tolerating individual DNS failures; error only
/// if no routable peer is resolved. Total DNS wall time is bounded by
/// `DNS_TIMEOUT`: a stalled resolver cannot hang discovery indefinitely.
pub(crate) const MAX_IN_FLIGHT_RESOLVERS: usize = 16;
static IN_FLIGHT_SEEDS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn try_mark_seed_in_flight(seed: &str) -> bool {
    let Ok(mut set) = IN_FLIGHT_SEEDS.lock() else {
        return false;
    };
    if set.contains(seed) || set.len() >= MAX_IN_FLIGHT_RESOLVERS {
        return false;
    }
    set.insert(seed.to_string());
    true
}

fn unmark_seed_in_flight(seed: &str) {
    if let Ok(mut set) = IN_FLIGHT_SEEDS.lock() {
        set.remove(seed);
    }
}

struct SeedInFlightGuard(String);

impl Drop for SeedInFlightGuard {
    fn drop(&mut self) {
        unmark_seed_in_flight(&self.0);
    }
}

pub(crate) fn resolve_mainnet_seeds(max_peers: usize) -> Result<Vec<SocketAddr>, String> {
    let (tx, rx) = mpsc::channel::<(usize, Vec<SocketAddr>)>();
    let mut expected = 0usize;
    for (seed_idx, seed) in MAINNET_SEEDS.iter().enumerate() {
        if !try_mark_seed_in_flight(seed) {
            continue;
        }
        expected += 1;
        let tx = tx.clone();
        let seed = *seed;
        thread::spawn(move || {
            let _guard = SeedInFlightGuard(seed.to_string());
            let addrs = (seed, MAINNET_PORT)
                .to_socket_addrs()
                .map(|iter| iter.collect())
                .unwrap_or_default();
            let _ = tx.send((seed_idx, addrs));
        });
    }
    if expected == 0 {
        return Err("DNS seed resolution already in progress".into());
    }
    drop(tx);
    let mut per_seed: Vec<Vec<SocketAddr>> = vec![Vec::new(); MAINNET_SEEDS.len()];
    let mut received = 0usize;
    let mut useful_seeds = 0usize;
    let mut deadline = Instant::now() + DNS_TIMEOUT;
    let mut quorum_hit = false;
    while received < expected {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok((seed_idx, addrs)) => {
                if addrs.iter().any(|a| a.port() != 0 && is_routable(a.ip())) {
                    useful_seeds += 1;
                }
                per_seed[seed_idx] = addrs;
                received += 1;
                if !quorum_hit && useful_seeds >= DNS_QUORUM_SEEDS {
                    quorum_hit = true;
                    let grace = Instant::now() + DNS_QUORUM_GRACE;
                    if grace < deadline {
                        deadline = grace;
                    }
                }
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
            "2001:2::1",
            "2001::1",
            "2002:0808:0808::1",
            "64:ff9b::8.8.8.8",
            "64:ff9b:1::1",
            "::8.8.8.8",
            "2001:10::1",
            "2001:2f::1",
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
        // Pass 1 keeps one peer per netgroup (8.8.4.4 shares 8.8/16 with
        // 8.8.8.8, so 9.9.9.9 wins); pass 2 then fills up to the requested cap.
        let peers = select_peers_from_seeds(&seeds, 8);
        assert_eq!(peers.len(), 8);
        assert_eq!(select_peers_from_seeds(&seeds, 99).len(), 12);
        assert_eq!(
            &peers[..4],
            &[
                addr("8.8.8.8:8333"),
                addr("9.9.9.9:8333"),
                addr("1.0.0.1:8333"),
                addr("1.1.1.1:8333"),
            ]
        );
        assert!(peers.contains(&addr("[2606:4700:4700::1111]:8333")));
        assert!(peers.contains(&addr("[2001:4860:4860::8888]:8333")));
        assert!(peers.contains(&addr("8.8.4.4:8333")));
    }

    #[test]
    fn per_seed_in_flight_blocks_only_stuck_seed_and_global_cap() {
        assert!(try_mark_seed_in_flight(MAINNET_SEEDS[0]));
        assert!(
            !try_mark_seed_in_flight(MAINNET_SEEDS[0]),
            "stuck seed blocks itself"
        );
        assert!(
            try_mark_seed_in_flight(MAINNET_SEEDS[1]),
            "other seed still runs"
        );
        unmark_seed_in_flight(MAINNET_SEEDS[0]);
        assert!(
            try_mark_seed_in_flight(MAINNET_SEEDS[0]),
            "released seed runs again"
        );
        unmark_seed_in_flight(MAINNET_SEEDS[0]);
        unmark_seed_in_flight(MAINNET_SEEDS[1]);
        for i in 0..MAX_IN_FLIGHT_RESOLVERS {
            assert!(try_mark_seed_in_flight(&format!("cap-{i}")));
        }
        assert!(!try_mark_seed_in_flight("cap-overflow"));
        unmark_seed_in_flight("cap-0");
        assert!(try_mark_seed_in_flight("cap-overflow"));
        for i in 0..=MAX_IN_FLIGHT_RESOLVERS {
            unmark_seed_in_flight(&format!("cap-{i}"));
        }
        unmark_seed_in_flight("cap-overflow");
    }

    #[test]
    fn netgroup_uses_v4_16_and_v6_32() {
        assert_eq!(netgroup("8.8.8.8".parse().unwrap()), NetGroup::V4([8, 8]));
        assert_eq!(
            netgroup("2606:4700:4700::1111".parse().unwrap()),
            NetGroup::V6([0x26, 0x06, 0x47, 0x00])
        );
    }

    #[test]
    fn select_peers_prefers_distinct_v4_16_netgroups() {
        let seeds = vec![vec![
            addr("8.8.8.8:8333"),
            addr("8.8.4.4:8333"),
            addr("9.9.9.9:8333"),
        ]];
        // Cap 2: pass 1 takes the distinct /16s, not the second 8.8 address.
        assert_eq!(
            select_peers_from_seeds(&seeds, 2),
            vec![addr("8.8.8.8:8333"), addr("9.9.9.9:8333")]
        );
    }
}
