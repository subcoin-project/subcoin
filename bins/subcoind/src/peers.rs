//! Bounded, eclipse-hardened peer pool. Monotonic seconds govern all
//! timers; wall seconds only validate incoming `AddrEntry.time`.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    str::FromStr,
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use subcoin_p2p::{
    addr::AddrEntry,
    session::{NODE_NETWORK, NODE_NETWORK_LIMITED, NODE_WITNESS},
};

use crate::discovery::{self, NetGroup};

pub(crate) const TARGET_ACTIVE: usize = 8;
pub(crate) const EXPLORATION_SLOTS: usize = 2;
pub(crate) const MAX_KNOWN_ADDRS: usize = 4_096;
pub(crate) const MAX_PER_NETGROUP: usize = 8;
pub(crate) const MAX_PER_SOURCE_NETGROUP: usize = 64;
pub(crate) const MAX_BANNED: usize = 1_024;
pub(crate) const INITIAL_BACKOFF_SECS: u64 = 30;
pub(crate) const REFUSAL_BACKOFF_SECS: u64 = 60;
pub(crate) const MAX_BACKOFF_SECS: u64 = 3_600;
pub(crate) const SLOW_PEER_COOLDOWN_SECS: u64 = 1_800;
pub(crate) const FAST_PEER_MIN_BPS: u64 = 512 * 1_024;
pub(crate) const BAN_DURATION_SECS: u64 = 86_400;
pub(crate) const DNS_RESEED_COOLDOWN_SECS: u64 = 300;
pub(crate) const MAX_ADDR_AGE_SECS: u64 = 30 * 86_400;
pub(crate) const MAX_FUTURE_DRIFT_SECS: u64 = 600;
pub const MIN_ELIGIBLE_NETGROUPS: usize = 4;
const MAX_PERSISTED_RECORDS: usize = 2_048;
const MAX_PERSISTED_FILE_BYTES: u64 = 512 * 1_024;

const SEED_SERVICES: u64 = NODE_WITNESS | NODE_NETWORK;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddrSource {
    Seed,
    Peer(NetGroup),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PeerRecord {
    services: u64,
    source: AddrSource,
    last_seen_wall: u64,
    last_tried_mono: Option<u64>,
    last_success_mono: Option<u64>,
    failures: u32,
    backoff_until_mono: u64,
    /// In-memory observed block download throughput (bytes/sec, 0 = unmeasured).
    ewma_bps: u64,
    /// In-memory cooldown deadline when evicted as slow during IBD (not persisted).
    slow_until_mono: u64,
}

impl PeerRecord {
    fn new(services: u64, source: AddrSource, last_seen_wall: u64) -> Self {
        Self {
            services,
            source,
            last_seen_wall,
            last_tried_mono: None,
            last_success_mono: None,
            failures: 0,
            backoff_until_mono: 0,
            ewma_bps: 0,
            slow_until_mono: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PeerPool {
    known: BTreeMap<SocketAddr, PeerRecord>,
    banned: BTreeMap<IpAddr, u64>,
    last_reseed_mono: Option<u64>,
}

fn wall_window_ok(t: u64, now_wall: u64) -> bool {
    t > 0
        && t <= now_wall.saturating_add(MAX_FUTURE_DRIFT_SECS)
        && (t >= now_wall || now_wall - t <= MAX_ADDR_AGE_SECS)
}

fn services_ok(services: u64, require_full_history: bool) -> bool {
    if require_full_history {
        services & NODE_NETWORK != 0
    } else {
        services & (NODE_NETWORK | NODE_NETWORK_LIMITED) != 0
    }
}

impl PeerPool {
    pub(crate) fn new(initial_seeds: Vec<SocketAddr>, now_mono: u64, now_wall: u64) -> Self {
        let mut pool = Self {
            known: BTreeMap::new(),
            banned: BTreeMap::new(),
            last_reseed_mono: None,
        };
        if !initial_seeds.is_empty() {
            pool.last_reseed_mono = Some(now_mono);
        }
        for addr in initial_seeds {
            if addr.port() != 0 && discovery::is_routable(addr.ip()) {
                pool.known
                    .entry(addr)
                    .or_insert_with(|| PeerRecord::new(SEED_SERVICES, AddrSource::Seed, now_wall));
            }
        }
        pool
    }

    fn purge_bans(&mut self, now_mono: u64) {
        self.banned.retain(|_, &mut until| until > now_mono);
    }

    fn purge(&mut self, now_mono: u64, now_wall: u64) {
        self.purge_bans(now_mono);
        self.known.retain(|_, rec| {
            !(rec.last_success_mono.is_none()
                && now_wall > rec.last_seen_wall
                && now_wall - rec.last_seen_wall > MAX_ADDR_AGE_SECS)
        });
    }

    fn dest_netgroup_count(&self, group: NetGroup) -> usize {
        self.known
            .keys()
            .filter(|addr| discovery::netgroup(addr.ip()) == group)
            .count()
    }

    fn source_netgroup_count(&self, group: NetGroup) -> usize {
        self.known
            .values()
            .filter(|rec| rec.source == AddrSource::Peer(group))
            .count()
    }

    /// Evict stalest never-succeeded `Peer` entry; `true` if one was evicted.
    fn evict_stalest_learned(&mut self) -> bool {
        let victim = self
            .known
            .iter()
            .filter(|(_, rec)| {
                rec.last_success_mono.is_none() && matches!(rec.source, AddrSource::Peer(_))
            })
            .min_by(|(a_addr, a), (b_addr, b)| {
                a.last_seen_wall
                    .cmp(&b.last_seen_wall)
                    .then_with(|| a_addr.cmp(b_addr))
            })
            .map(|(addr, _)| *addr);
        match victim {
            Some(addr) => {
                self.known.remove(&addr);
                true
            }
            None => false,
        }
    }

    pub(crate) fn mark_reseed_attempt(&mut self, now_mono: u64) {
        self.last_reseed_mono = Some(now_mono);
    }

    pub(crate) fn ingest_seeds(
        &mut self,
        addrs: &[SocketAddr],
        now_mono: u64,
        now_wall: u64,
    ) -> usize {
        self.purge(now_mono, now_wall);
        self.last_reseed_mono = Some(now_mono);
        let mut inserted = 0;
        for &addr in addrs {
            if addr.port() == 0
                || !discovery::is_routable(addr.ip())
                || self.is_banned(addr.ip(), now_mono)
            {
                continue;
            }
            if let Some(rec) = self.known.get_mut(&addr) {
                rec.source = AddrSource::Seed;
                rec.services = SEED_SERVICES;
                rec.last_seen_wall = rec.last_seen_wall.max(now_wall);
                continue;
            }
            if self.dest_netgroup_count(discovery::netgroup(addr.ip())) >= MAX_PER_NETGROUP {
                continue;
            }
            if self.known.len() >= MAX_KNOWN_ADDRS && !self.evict_stalest_learned() {
                continue;
            }
            self.known.insert(
                addr,
                PeerRecord::new(SEED_SERVICES, AddrSource::Seed, now_wall),
            );
            inserted += 1;
        }
        inserted
    }

    pub(crate) fn ingest_learned(
        &mut self,
        source_ip: IpAddr,
        entries: &[AddrEntry],
        now_mono: u64,
        now_wall: u64,
    ) -> usize {
        self.purge(now_mono, now_wall);
        let source = AddrSource::Peer(discovery::netgroup(source_ip));
        let mut inserted = 0;
        for entry in entries {
            let addr = entry.addr;
            if addr.port() == 0
                || !discovery::is_routable(addr.ip())
                || entry.services & NODE_WITNESS == 0
                || entry.services & (NODE_NETWORK | NODE_NETWORK_LIMITED) == 0
            {
                continue;
            }
            let t = u64::from(entry.time);
            if !wall_window_ok(t, now_wall) || self.is_banned(addr.ip(), now_mono) {
                continue;
            }
            if let Some(rec) = self.known.get_mut(&addr) {
                rec.last_seen_wall = rec.last_seen_wall.max(t);
                rec.services |= entry.services;
                continue;
            }
            if self.dest_netgroup_count(discovery::netgroup(addr.ip())) >= MAX_PER_NETGROUP
                || self.source_netgroup_count(discovery::netgroup(source_ip))
                    >= MAX_PER_SOURCE_NETGROUP
                || self.known.len() >= MAX_KNOWN_ADDRS
            {
                continue;
            }
            self.known
                .insert(addr, PeerRecord::new(entry.services, source, t));
            inserted += 1;
        }
        inserted
    }

    fn eligible(
        &self,
        now_mono: u64,
        require_full_history: bool,
    ) -> Vec<(&SocketAddr, &PeerRecord)> {
        self.known
            .iter()
            .filter(|(addr, rec)| {
                rec.backoff_until_mono <= now_mono
                    && !self.is_banned(addr.ip(), now_mono)
                    && services_ok(rec.services, require_full_history)
            })
            .collect()
    }

    /// Append `items` (already sorted) while `target` not reached and the
    /// distinct-IP / netgroup rule holds.
    fn take_pass(
        items: &[(&SocketAddr, &PeerRecord)],
        chosen: &mut Vec<SocketAddr>,
        target: usize,
        used_ips: &mut BTreeSet<IpAddr>,
        used_groups: &mut BTreeSet<NetGroup>,
        enforce_netgroup: bool,
    ) {
        for (addr, _) in items {
            if chosen.len() >= target {
                return;
            }
            if used_ips.contains(&addr.ip()) {
                continue;
            }
            if enforce_netgroup && used_groups.contains(&discovery::netgroup(addr.ip())) {
                continue;
            }
            used_ips.insert(addr.ip());
            used_groups.insert(discovery::netgroup(addr.ip()));
            chosen.push(**addr);
        }
    }

    pub(crate) fn select_candidates(
        &mut self,
        now_mono: u64,
        now_wall: u64,
        require_full_history: bool,
        limit: usize,
    ) -> Vec<SocketAddr> {
        self.select_candidates_inner(now_mono, now_wall, require_full_history, limit, false)
    }

    pub(crate) fn select_rotation_candidates(
        &mut self,
        prefer_untried_first: bool,
        now_mono: u64,
        now_wall: u64,
        require_full_history: bool,
        limit: usize,
    ) -> Vec<SocketAddr> {
        self.select_candidates_inner(
            now_mono,
            now_wall,
            require_full_history,
            limit,
            prefer_untried_first,
        )
    }

    pub(crate) fn select_exploration_candidate(
        &mut self,
        exclude_group: NetGroup,
        now_mono: u64,
        now_wall: u64,
        require_full_history: bool,
    ) -> Option<SocketAddr> {
        self.purge(now_mono, now_wall);
        let eligible: Vec<_> = self
            .eligible(now_mono, require_full_history)
            .into_iter()
            .filter(|(addr, _)| discovery::netgroup(addr.ip()) != exclude_group)
            .collect();
        let mut untried: Vec<_> = eligible
            .iter()
            .filter(|(_, rec)| rec.last_success_mono.is_none())
            .copied()
            .collect();
        untried.sort_by(|(a_addr, a), (b_addr, b)| {
            let a_v6 = matches!(a_addr.ip(), IpAddr::V6(_));
            let b_v6 = matches!(b_addr.ip(), IpAddr::V6(_));
            a_v6.cmp(&b_v6)
                .then_with(|| {
                    a.last_tried_mono
                        .unwrap_or(0)
                        .cmp(&b.last_tried_mono.unwrap_or(0))
                })
                .then_with(|| b.last_seen_wall.cmp(&a.last_seen_wall))
                .then_with(|| a_addr.cmp(b_addr))
        });
        if let Some((addr, _)) = untried.first() {
            return Some(**addr);
        }
        let mut healthy: Vec<_> = eligible
            .iter()
            .filter(|(_, rec)| rec.last_success_mono.is_some())
            .copied()
            .collect();
        healthy.sort_by(|(a_addr, a), (b_addr, b)| {
            let a_cool = a.slow_until_mono > now_mono;
            let b_cool = b.slow_until_mono > now_mono;
            a_cool
                .cmp(&b_cool)
                .then_with(|| b.ewma_bps.cmp(&a.ewma_bps))
                .then_with(|| {
                    a.last_tried_mono
                        .unwrap_or(0)
                        .cmp(&b.last_tried_mono.unwrap_or(0))
                })
                .then_with(|| a_addr.cmp(b_addr))
        });
        healthy.first().map(|(addr, _)| **addr)
    }

    fn select_candidates_inner(
        &mut self,
        now_mono: u64,
        now_wall: u64,
        require_full_history: bool,
        limit: usize,
        prefer_untried_first: bool,
    ) -> Vec<SocketAddr> {
        self.purge(now_mono, now_wall);
        let cap = limit.min(TARGET_ACTIVE);
        if cap == 0 {
            return Vec::new();
        }
        let eligible = self.eligible(now_mono, require_full_history);
        let mut healthy: Vec<_> = eligible
            .iter()
            .filter(|(_, rec)| rec.last_success_mono.is_some())
            .copied()
            .collect();
        healthy.sort_by(|(a_addr, a), (b_addr, b)| {
            let a_cool = a.slow_until_mono > now_mono;
            let b_cool = b.slow_until_mono > now_mono;
            a_cool
                .cmp(&b_cool)
                .then_with(|| b.ewma_bps.cmp(&a.ewma_bps))
                .then_with(|| {
                    a.last_tried_mono
                        .unwrap_or(0)
                        .cmp(&b.last_tried_mono.unwrap_or(0))
                })
                .then_with(|| a_addr.cmp(b_addr))
        });
        let mut untried: Vec<_> = eligible
            .iter()
            .filter(|(_, rec)| rec.last_success_mono.is_none())
            .copied()
            .collect();
        untried.sort_by(|(a_addr, a), (b_addr, b)| {
            let a_v6 = matches!(a_addr.ip(), IpAddr::V6(_));
            let b_v6 = matches!(b_addr.ip(), IpAddr::V6(_));
            a_v6.cmp(&b_v6)
                .then_with(|| {
                    a.last_tried_mono
                        .unwrap_or(0)
                        .cmp(&b.last_tried_mono.unwrap_or(0))
                })
                .then_with(|| b.last_seen_wall.cmp(&a.last_seen_wall))
                .then_with(|| a_addr.cmp(b_addr))
        });

        let reserved = if prefer_untried_first {
            EXPLORATION_SLOTS.min(untried.len()).min(cap)
        } else if cap > EXPLORATION_SLOTS {
            EXPLORATION_SLOTS.min(untried.len())
        } else {
            0
        };
        let mut chosen: Vec<SocketAddr> = Vec::with_capacity(cap);
        let mut used_ips = BTreeSet::new();
        let mut used_groups = BTreeSet::new();
        if prefer_untried_first {
            Self::take_pass(
                &untried,
                &mut chosen,
                reserved,
                &mut used_ips,
                &mut used_groups,
                true,
            );
            Self::take_pass(
                &healthy,
                &mut chosen,
                cap,
                &mut used_ips,
                &mut used_groups,
                true,
            );
            Self::take_pass(
                &untried,
                &mut chosen,
                cap,
                &mut used_ips,
                &mut used_groups,
                true,
            );
        } else {
            // Pass 1: healthy (capped to leave exploration slots), then untried.
            let healthy_target = cap.saturating_sub(reserved);
            Self::take_pass(
                &healthy,
                &mut chosen,
                healthy_target,
                &mut used_ips,
                &mut used_groups,
                true,
            );
            Self::take_pass(
                &untried,
                &mut chosen,
                cap,
                &mut used_ips,
                &mut used_groups,
                true,
            );
            Self::take_pass(
                &healthy,
                &mut chosen,
                cap,
                &mut used_ips,
                &mut used_groups,
                true,
            );
        }
        // Pass 2: relax netgroup, distinct IPs only.
        if chosen.len() < cap {
            Self::take_pass(
                &untried,
                &mut chosen,
                cap,
                &mut used_ips,
                &mut used_groups,
                false,
            );
            Self::take_pass(
                &healthy,
                &mut chosen,
                cap,
                &mut used_ips,
                &mut used_groups,
                false,
            );
        }
        chosen
    }

    /// Returns up to `max_candidates` eligible helper addresses excluding `lead`
    /// and `existing`, prioritizing distinct netgroups and ranking:
    /// Tier 0: proven fast peers (`ewma_bps >= FAST_PEER_MIN_BPS`, off slow cooldown)
    /// Tier 1: untried peers (exploration to find fast datacenter peers)
    /// Tier 2: previously connected slow/unmeasured peers off slow cooldown
    /// Tier 3: slow-cooldown peers (used only as fallback when `existing.len() < 2`).
    pub(crate) fn select_helper_candidates(
        &mut self,
        lead: SocketAddr,
        existing: &[SocketAddr],
        now_mono: u64,
        now_wall: u64,
        require_full_history: bool,
        max_candidates: usize,
    ) -> Vec<SocketAddr> {
        self.purge(now_mono, now_wall);
        if max_candidates == 0 {
            return Vec::new();
        }
        let mut used_ips: BTreeSet<IpAddr> = BTreeSet::from([lead.ip()]);
        let mut used_groups: BTreeSet<NetGroup> = BTreeSet::from([discovery::netgroup(lead.ip())]);
        for addr in existing {
            used_ips.insert(addr.ip());
            used_groups.insert(discovery::netgroup(addr.ip()));
        }
        let allow_cooldown_fallback = existing.len() < 2;
        let tier = |rec: &PeerRecord| -> u8 {
            if rec.slow_until_mono > now_mono {
                3
            } else if rec.last_success_mono.is_some() && rec.ewma_bps >= FAST_PEER_MIN_BPS {
                0
            } else if rec.last_success_mono.is_none() {
                1
            } else {
                2
            }
        };
        let mut items: Vec<_> = self
            .eligible(now_mono, require_full_history)
            .into_iter()
            .filter(|(addr, rec)| {
                !used_ips.contains(&addr.ip()) && (allow_cooldown_fallback || tier(rec) < 3)
            })
            .collect();
        items.sort_by(|(a_addr, a), (b_addr, b)| {
            let ta = tier(a);
            let tb = tier(b);
            ta.cmp(&tb)
                .then_with(|| match ta {
                    0 | 2 => b.ewma_bps.cmp(&a.ewma_bps).then_with(|| {
                        a.last_tried_mono
                            .unwrap_or(0)
                            .cmp(&b.last_tried_mono.unwrap_or(0))
                    }),
                    1 => {
                        let a_v6 = matches!(a_addr.ip(), IpAddr::V6(_));
                        let b_v6 = matches!(b_addr.ip(), IpAddr::V6(_));
                        a_v6.cmp(&b_v6)
                            .then_with(|| {
                                a.last_tried_mono
                                    .unwrap_or(0)
                                    .cmp(&b.last_tried_mono.unwrap_or(0))
                            })
                            .then_with(|| b.last_seen_wall.cmp(&a.last_seen_wall))
                    }
                    _ => a.slow_until_mono.cmp(&b.slow_until_mono),
                })
                .then_with(|| a_addr.cmp(b_addr))
        });
        let mut chosen = Vec::with_capacity(max_candidates);
        Self::take_pass(
            &items,
            &mut chosen,
            max_candidates,
            &mut used_ips,
            &mut used_groups,
            true,
        );
        if chosen.len() < max_candidates {
            Self::take_pass(
                &items,
                &mut chosen,
                max_candidates,
                &mut used_ips,
                &mut used_groups,
                false,
            );
        }
        chosen
    }

    pub(crate) fn record_throughput(&mut self, addr: SocketAddr, bps: u64) {
        if let Some(rec) = self.known.get_mut(&addr) {
            rec.ewma_bps = if rec.ewma_bps == 0 {
                bps
            } else {
                (rec.ewma_bps.saturating_mul(3).saturating_add(bps)) / 4
            };
        }
    }

    /// Places a slow peer on an in-memory cooldown without banning or inflating
    /// transport failures so untried peers are explored before retrying it.
    pub(crate) fn record_slow(&mut self, addr: SocketAddr, now_mono: u64, bps: u64) {
        if let Some(rec) = self.known.get_mut(&addr) {
            rec.ewma_bps = bps;
            rec.slow_until_mono = now_mono.saturating_add(SLOW_PEER_COOLDOWN_SECS);
            rec.last_tried_mono = Some(now_mono);
        }
    }

    pub(crate) fn untried_eligible_count(
        &self,
        now_mono: u64,
        require_full_history: bool,
    ) -> usize {
        self.eligible(now_mono, require_full_history)
            .into_iter()
            .filter(|(_, rec)| rec.last_success_mono.is_none() && rec.slow_until_mono <= now_mono)
            .count()
    }

    pub(crate) fn can_reseed(&self, now_mono: u64) -> bool {
        match self.last_reseed_mono {
            None => true,
            Some(last) => now_mono.saturating_sub(last) >= DNS_RESEED_COOLDOWN_SECS,
        }
    }

    pub(crate) fn record_success(&mut self, addr: SocketAddr, now_mono: u64, now_wall: u64) {
        if let Some(rec) = self.known.get_mut(&addr) {
            rec.failures = 0;
            rec.backoff_until_mono = 0;
            rec.last_success_mono = Some(now_mono);
            rec.last_tried_mono = Some(now_mono);
            rec.last_seen_wall = now_wall;
        }
    }

    pub(crate) fn record_transport_failure(&mut self, addr: SocketAddr, now_mono: u64) {
        if let Some(rec) = self.known.get_mut(&addr) {
            rec.failures = rec.failures.saturating_add(1);
            let shift = rec.failures.saturating_sub(1).min(10);
            let delay = INITIAL_BACKOFF_SECS
                .saturating_mul(1u64 << shift)
                .min(MAX_BACKOFF_SECS);
            rec.backoff_until_mono = now_mono.saturating_add(delay);
            rec.last_tried_mono = Some(now_mono);
        }
    }

    pub(crate) fn record_refusal(&mut self, addr: SocketAddr, now_mono: u64) {
        if let Some(rec) = self.known.get_mut(&addr) {
            rec.backoff_until_mono = now_mono.saturating_add(REFUSAL_BACKOFF_SECS);
            rec.last_tried_mono = Some(now_mono);
        }
    }

    pub(crate) fn record_misbehavior(&mut self, addr: SocketAddr, now_mono: u64) {
        self.purge_bans(now_mono);
        self.known.retain(|a, _| a.ip() != addr.ip());
        if self.banned.len() >= MAX_BANNED
            && !self.banned.contains_key(&addr.ip())
            && let Some(victim) = self
                .banned
                .iter()
                .min_by(|(a_ip, a_until), (b_ip, b_until)| {
                    a_until.cmp(b_until).then_with(|| a_ip.cmp(b_ip))
                })
                .map(|(ip, _)| *ip)
        {
            self.banned.remove(&victim);
        }
        self.banned
            .insert(addr.ip(), now_mono.saturating_add(BAN_DURATION_SECS));
    }

    pub(crate) fn is_banned(&self, ip: IpAddr, now_mono: u64) -> bool {
        self.banned.get(&ip).is_some_and(|&until| until > now_mono)
    }

    pub(crate) fn eligible_count(
        &self,
        now_mono: u64,
        _now_wall: u64,
        require_full_history: bool,
    ) -> usize {
        self.eligible(now_mono, require_full_history).len()
    }

    fn unique_eligible_netgroups_for(&self, now_mono: u64, require_full_history: bool) -> usize {
        self.eligible(now_mono, require_full_history)
            .iter()
            .map(|(addr, _)| discovery::netgroup(addr.ip()))
            .collect::<BTreeSet<_>>()
            .len()
    }

    pub fn unique_eligible_netgroups(&self, now_mono: u64, _now_wall: u64) -> usize {
        self.unique_eligible_netgroups_for(now_mono, false)
    }

    pub fn is_diversity_degraded(&self, now_mono: u64, now_wall: u64) -> bool {
        self.unique_eligible_netgroups(now_mono, now_wall) < MIN_ELIGIBLE_NETGROUPS
    }

    pub(crate) fn needs_reseed(
        &self,
        now_mono: u64,
        now_wall: u64,
        require_full_history: bool,
    ) -> bool {
        if self.eligible_count(now_mono, now_wall, require_full_history) >= TARGET_ACTIVE
            && self.unique_eligible_netgroups_for(now_mono, require_full_history)
                >= MIN_ELIGIBLE_NETGROUPS
        {
            return false;
        }
        match self.last_reseed_mono {
            None => true,
            Some(last) => now_mono.saturating_sub(last) >= DNS_RESEED_COOLDOWN_SECS,
        }
    }

    pub fn save_to_path(&self, path: &Path, now_mono: u64, now_wall: u64) -> io::Result<()> {
        let mut out = String::from("SUBCOIN-PEERS-V1\n");
        let mut count = 0usize;
        let push = |line: String, out: &mut String, count: &mut usize| {
            if *count < MAX_PERSISTED_RECORDS {
                out.push_str(&line);
                out.push('\n');
                *count += 1;
            }
        };
        // Bans first so load can skip banned addresses in a single pass.
        for (ip, &until) in &self.banned {
            if until <= now_mono {
                continue;
            }
            let wall = now_wall.saturating_add(until.saturating_sub(now_mono));
            push(format!("BAN {ip} {wall}"), &mut out, &mut count);
        }
        for (addr, rec) in &self.known {
            let source = match rec.source {
                AddrSource::Seed => "Seed".to_string(),
                AddrSource::Peer(discovery::NetGroup::V4([a, b])) => format!("PeerV4 {a} {b}"),
                AddrSource::Peer(discovery::NetGroup::V6([a, b, c, d])) => {
                    format!(
                        "PeerV6 {} {}",
                        u16::from_be_bytes([a, b]),
                        u16::from_be_bytes([c, d])
                    )
                }
            };
            push(
                format!(
                    "ADDR {addr} {} {} {}",
                    rec.services, source, rec.last_seen_wall
                ),
                &mut out,
                &mut count,
            );
        }
        let mut tmp_os = path.as_os_str().to_owned();
        tmp_os.push(".tmp");
        let tmp = PathBuf::from(tmp_os);
        {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            opts.mode(0o600);
            let mut file = opts.open(&tmp)?;
            file.write_all(out.as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    pub fn load_from_path(
        &mut self,
        path: &Path,
        now_mono: u64,
        now_wall: u64,
    ) -> io::Result<usize> {
        let mut file = std::fs::File::open(path)?;
        let mut data = Vec::new();
        std::io::Read::by_ref(&mut file)
            .take(MAX_PERSISTED_FILE_BYTES + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_PERSISTED_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "peer file exceeds 512 KiB",
            ));
        }
        let text = String::from_utf8_lossy(&data);
        let mut lines = text.lines();
        match lines.next() {
            Some("SUBCOIN-PEERS-V1") => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing SUBCOIN-PEERS-V1 header",
                ));
            }
        }
        let records: Vec<&str> = lines.collect();
        if records.len() > MAX_PERSISTED_RECORDS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many peer records",
            ));
        }
        self.purge_bans(now_mono);
        let mut loaded = 0usize;
        for line in records {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("BAN") => {
                    let (Some(ip_s), Some(wall_s)) = (parts.next(), parts.next()) else {
                        continue;
                    };
                    let (Ok(ip), Ok(wall)) = (IpAddr::from_str(ip_s), wall_s.parse::<u64>()) else {
                        continue;
                    };
                    if wall <= now_wall {
                        continue;
                    }
                    if self.banned.len() >= MAX_BANNED && !self.banned.contains_key(&ip) {
                        let Some(victim) = self
                            .banned
                            .iter()
                            .min_by(|(a_ip, a_until), (b_ip, b_until)| {
                                a_until.cmp(b_until).then_with(|| a_ip.cmp(b_ip))
                            })
                            .map(|(ip, _)| *ip)
                        else {
                            continue;
                        };
                        self.banned.remove(&victim);
                    }
                    self.banned
                        .insert(ip, now_mono.saturating_add(wall.saturating_sub(now_wall)));
                    loaded += 1;
                }
                Some("ADDR") => {
                    let (Some(addr_s), Some(services_s), Some(source_s)) =
                        (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    let (Ok(addr), Ok(services)) =
                        (SocketAddr::from_str(addr_s), services_s.parse::<u64>())
                    else {
                        continue;
                    };
                    let source = match source_s {
                        "Seed" => AddrSource::Seed,
                        "PeerV4" => {
                            let (Some(a), Some(b)) = (parts.next(), parts.next()) else {
                                continue;
                            };
                            let (Ok(a), Ok(b)) = (a.parse::<u8>(), b.parse::<u8>()) else {
                                continue;
                            };
                            AddrSource::Peer(discovery::NetGroup::V4([a, b]))
                        }
                        "PeerV6" => {
                            let (Some(s0), Some(s1)) = (parts.next(), parts.next()) else {
                                continue;
                            };
                            let (Ok(s0), Ok(s1)) = (s0.parse::<u16>(), s1.parse::<u16>()) else {
                                continue;
                            };
                            let o = s0.to_be_bytes();
                            let o2 = s1.to_be_bytes();
                            AddrSource::Peer(discovery::NetGroup::V6([o[0], o[1], o2[0], o2[1]]))
                        }
                        _ => continue,
                    };
                    let Some(seen) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
                        continue;
                    };
                    if addr.port() == 0
                        || !discovery::is_routable(addr.ip())
                        || !wall_window_ok(seen, now_wall)
                        || self.is_banned(addr.ip(), now_mono)
                    {
                        continue;
                    }
                    if let Some(rec) = self.known.get_mut(&addr) {
                        rec.last_seen_wall = rec.last_seen_wall.max(seen);
                        rec.services |= services;
                        if matches!(source, AddrSource::Seed) {
                            rec.source = AddrSource::Seed;
                        }
                        loaded += 1;
                        continue;
                    }
                    if self.dest_netgroup_count(discovery::netgroup(addr.ip())) >= MAX_PER_NETGROUP
                        || self.known.len() >= MAX_KNOWN_ADDRS
                    {
                        continue;
                    }
                    if let AddrSource::Peer(group) = source
                        && self.source_netgroup_count(group) >= MAX_PER_SOURCE_NETGROUP
                    {
                        continue;
                    }
                    self.known
                        .insert(addr, PeerRecord::new(services, source, seen));
                    loaded += 1;
                }
                _ => {}
            }
        }
        Ok(loaded)
    }

    #[cfg(test)]
    pub(crate) fn known_count(&self) -> usize {
        self.known.len()
    }

    #[cfg(test)]
    pub(crate) fn banned_count(&self, now_mono: u64) -> usize {
        self.banned
            .values()
            .filter(|&&until| until > now_mono)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::NetGroup;

    const MONO: u64 = 1_000;
    const WALL: u64 = 1_700_000_000;

    fn addr(raw: &str) -> SocketAddr {
        raw.parse().unwrap()
    }

    fn entry(raw: &str, time: u32, services: u64) -> AddrEntry {
        AddrEntry {
            time,
            services,
            addr: addr(raw),
        }
    }

    fn learned_pool() -> PeerPool {
        PeerPool::new(vec![], MONO, WALL)
    }

    fn pool_with(addrs: &[&str]) -> PeerPool {
        PeerPool::new(addrs.iter().map(|a| addr(a)).collect(), MONO, WALL)
    }

    #[test]
    fn new_inserts_routable_nonzero_seeds_only() {
        let pool = pool_with(&["8.8.8.8:8333", "10.0.0.1:8333", "9.9.9.9:0"]);
        assert_eq!(pool.known_count(), 1);
        assert_eq!(pool.last_reseed_mono, Some(MONO));
        assert_eq!(PeerPool::new(vec![], MONO, WALL).last_reseed_mono, None);
    }

    #[test]
    fn ingest_learned_filters_services_and_future_drift() {
        let mut pool = learned_pool();
        let src: IpAddr = "1.2.3.4".parse().unwrap();
        let n = pool.ingest_learned(
            src,
            &[
                entry(
                    "8.8.8.8:8333",
                    (WALL + 500) as u32,
                    NODE_WITNESS | NODE_NETWORK,
                ),
                entry(
                    "9.9.9.9:8333",
                    (WALL + 601) as u32,
                    NODE_WITNESS | NODE_NETWORK,
                ),
                entry("1.1.1.1:8333", WALL as u32, NODE_NETWORK),
                entry(
                    "1.0.0.1:8333",
                    WALL as u32,
                    NODE_WITNESS | NODE_NETWORK_LIMITED,
                ),
            ],
            MONO,
            WALL,
        );
        assert_eq!(
            n, 2,
            "+500 drift accepted, +601 rejected, no-witness rejected"
        );
        assert!(pool.known.contains_key(&addr("8.8.8.8:8333")));
        assert!(pool.known.contains_key(&addr("1.0.0.1:8333")));
    }

    #[test]
    fn ingest_learned_rejects_stale_and_zero_time() {
        let mut pool = learned_pool();
        let src: IpAddr = "1.2.3.4".parse().unwrap();
        let n = pool.ingest_learned(
            src,
            &[
                entry("8.8.8.8:8333", 0, NODE_WITNESS | NODE_NETWORK),
                entry(
                    "9.9.9.9:8333",
                    (WALL - MAX_ADDR_AGE_SECS - 1) as u32,
                    NODE_WITNESS | NODE_NETWORK,
                ),
            ],
            MONO,
            WALL,
        );
        assert_eq!(n, 0);
    }

    #[test]
    fn ingest_learned_caps_per_source_netgroup() {
        let mut pool = learned_pool();
        let src: IpAddr = "1.2.3.4".parse().unwrap();
        // Distinct dest /16s isolate the source cap.
        let entries: Vec<AddrEntry> = (0..=MAX_PER_SOURCE_NETGROUP as u32)
            .map(|i| {
                entry(
                    &format!("{}.1.1.1:8333", 11 + i),
                    WALL as u32,
                    NODE_WITNESS | NODE_NETWORK,
                )
            })
            .collect();
        assert_eq!(
            pool.ingest_learned(src, &entries, MONO, WALL),
            MAX_PER_SOURCE_NETGROUP
        );
        assert_eq!(pool.known_count(), MAX_PER_SOURCE_NETGROUP);
    }

    #[test]
    fn ingest_learned_caps_per_dest_netgroup() {
        let mut pool = learned_pool();
        let src: IpAddr = "1.2.3.4".parse().unwrap();
        let entries: Vec<AddrEntry> = (1..=MAX_PER_NETGROUP as u8 + 1)
            .map(|i| {
                entry(
                    &format!("8.8.{i}.1:8333"),
                    WALL as u32,
                    NODE_WITNESS | NODE_NETWORK,
                )
            })
            .collect();
        assert_eq!(
            pool.ingest_learned(src, &entries, MONO, WALL),
            MAX_PER_NETGROUP
        );
    }

    #[test]
    fn select_candidates_netgroup_diversity_and_exploration() {
        // 8 healthy in distinct netgroups would starve untried without reserve.
        let healthy: Vec<SocketAddr> = (11..=18)
            .map(|i| addr(&format!("{i}.1.1.1:8333")))
            .collect();
        let mut pool = PeerPool::new(healthy.clone(), MONO, WALL);
        for a in &healthy {
            pool.record_success(*a, MONO, WALL);
        }
        let src: IpAddr = "5.5.5.5".parse().unwrap();
        pool.ingest_learned(
            src,
            &[entry(
                "9.9.9.9:8333",
                WALL as u32,
                NODE_WITNESS | NODE_NETWORK,
            )],
            MONO,
            WALL,
        );
        let chosen = pool.select_candidates(MONO, WALL, false, 8);
        assert_eq!(chosen.len(), 8);
        assert!(
            chosen.contains(&addr("9.9.9.9:8333")),
            "exploration slot kept: {chosen:?}"
        );
        let groups: BTreeSet<_> = chosen.iter().map(|a| discovery::netgroup(a.ip())).collect();
        assert_eq!(groups.len(), chosen.len(), "distinct netgroups: {chosen:?}");
    }

    #[test]
    fn select_candidates_pass2_relaxes_netgroup() {
        let mut pool = pool_with(&["8.8.8.8:8333", "8.8.4.4:8333", "8.8.1.1:8333"]);
        let chosen = pool.select_candidates(MONO, WALL, false, 3);
        assert_eq!(chosen.len(), 3, "pass 2 fills distinct IPs in one /16");
    }

    #[test]
    fn require_full_history_filters_limited() {
        let mut pool = learned_pool();
        let src: IpAddr = "1.2.3.4".parse().unwrap();
        pool.ingest_learned(
            src,
            &[entry(
                "8.8.8.8:8333",
                WALL as u32,
                NODE_WITNESS | NODE_NETWORK_LIMITED,
            )],
            MONO,
            WALL,
        );
        assert_eq!(pool.eligible_count(MONO, WALL, true), 0);
        assert_eq!(pool.eligible_count(MONO, WALL, false), 1);
        assert!(pool.select_candidates(MONO, WALL, true, 8).is_empty());
    }

    #[test]
    fn select_helper_candidates_excludes_lead_and_existing_with_netgroup_diversity() {
        let mut pool = pool_with(&[
            "8.8.8.8:8333",
            "8.8.4.4:8333",
            "9.9.9.9:8333",
            "1.1.1.1:8333",
            "2.2.2.2:8333",
            "3.3.3.3:8333",
            "4.4.4.4:8336",
            "5.5.5.5:8333",
            "6.6.6.6:8333",
            "7.7.7.7:8333",
        ]);
        let lead = addr("8.8.8.8:8333");
        let existing = [addr("9.9.9.9:8333"), addr("1.1.1.1:8333")];
        let helpers = pool.select_helper_candidates(lead, &existing, MONO, WALL, false, 6);
        assert_eq!(helpers.len(), 6);
        assert!(!helpers.contains(&lead));
        assert!(!helpers.contains(&existing[0]));
        assert!(!helpers.contains(&existing[1]));
        // Distinct netgroups preferred: 8.8.4.4 (same /16 as lead) is excluded while 6 distinct /16s exist.
        assert!(!helpers.contains(&addr("8.8.4.4:8333")));
    }

    #[test]
    fn backoff_curve_cap_and_reset() {
        let mut pool = pool_with(&["8.8.8.8:8333"]);
        let a = addr("8.8.8.8:8333");
        for (i, expect) in [30u64, 60, 120, 240, 480, 960, 1920, 3600, 3600]
            .iter()
            .enumerate()
        {
            pool.record_transport_failure(a, MONO + i as u64);
            let rec = &pool.known[&a];
            assert_eq!(
                rec.backoff_until_mono,
                MONO + i as u64 + expect,
                "failure {}",
                i + 1
            );
        }
        pool.record_success(a, MONO + 100, WALL);
        let rec = &pool.known[&a];
        assert_eq!(rec.failures, 0);
        assert_eq!(rec.backoff_until_mono, 0);
        assert_eq!(rec.last_success_mono, Some(MONO + 100));
    }

    #[test]
    fn refusal_does_not_ban() {
        let mut pool = pool_with(&["8.8.8.8:8333"]);
        pool.record_refusal(addr("8.8.8.8:8333"), MONO);
        let rec = &pool.known[&addr("8.8.8.8:8333")];
        assert_eq!(rec.backoff_until_mono, MONO + REFUSAL_BACKOFF_SECS);
        assert!(!pool.is_banned(addr("8.8.8.8:8333").ip(), MONO));
        assert_eq!(pool.banned_count(MONO), 0);
    }

    #[test]
    fn misbehavior_bans_ip_and_evicts_when_full() {
        let mut pool = pool_with(&["8.8.8.8:8333", "8.8.8.8:9999", "9.9.9.9:8333"]);
        pool.record_misbehavior(addr("8.8.8.8:8333"), MONO);
        assert_eq!(pool.known_count(), 1, "all entries for banned IP removed");
        assert!(pool.is_banned(addr("8.8.8.8:8333").ip(), MONO));
        assert!(!pool.is_banned(addr("8.8.8.8:8333").ip(), MONO + BAN_DURATION_SECS));
        // Saturate bans (one already present), then add one more: oldest evicted.
        for i in 0..MAX_BANNED - 1 {
            let ip: IpAddr = format!("11.{}.{}.1", i / 256, i % 256).parse().unwrap();
            pool.banned.insert(ip, MONO + BAN_DURATION_SECS - i as u64);
        }
        pool.record_misbehavior(addr("9.9.9.9:8333"), MONO);
        assert_eq!(pool.banned_count(MONO), MAX_BANNED);
        assert!(pool.is_banned(addr("9.9.9.9:8333").ip(), MONO));
    }

    #[test]
    fn ingest_seeds_evicts_stale_learned_when_full() {
        let mut pool = learned_pool();
        // Fill with MAX_KNOWN_ADDRS learned entries across distinct netgroups.
        // Use 64-per-source cap: rotate source IPs by /16.
        let mut remaining = MAX_KNOWN_ADDRS;
        let mut first: Option<SocketAddr> = None;
        let mut n = 0u32;
        while remaining > 0 {
            let batch = remaining.min(MAX_PER_SOURCE_NETGROUP);
            let src_ip: IpAddr = format!("{}.0.0.1", 11 + n / 64).parse().unwrap();
            let entries: Vec<AddrEntry> = (0..batch)
                .map(|k| {
                    let idx = n + k as u32;
                    // Unique IPs, one per dest /16: 21.0.1.1 .. 36.255.1.1.
                    entry(
                        &format!("{}.{}.1.1:8333", 21 + idx / 256, idx % 256),
                        WALL as u32,
                        NODE_WITNESS | NODE_NETWORK,
                    )
                })
                .collect();
            if first.is_none() {
                first = Some(entries[0].addr);
            }
            pool.ingest_learned(src_ip, &entries, MONO, WALL);
            n += batch as u32;
            remaining -= batch;
        }
        assert_eq!(pool.known_count(), MAX_KNOWN_ADDRS);
        let stale = first.unwrap();
        // Fresh seed must evict a learned entry (stalest = earliest inserted).
        let fresh = addr("200.1.2.3:8333");
        assert_eq!(pool.ingest_seeds(&[fresh], MONO, WALL), 1);
        assert_eq!(pool.known_count(), MAX_KNOWN_ADDRS);
        assert!(pool.known.contains_key(&fresh));
        assert!(!pool.known.contains_key(&stale));
    }

    #[test]
    fn needs_reseed_cooldown_and_shortfall() {
        let mut pool = learned_pool();
        assert!(
            pool.needs_reseed(MONO, WALL, false),
            "empty, never reseeded"
        );
        pool.ingest_seeds(&[addr("8.8.8.8:8333")], MONO, WALL);
        assert!(!pool.needs_reseed(MONO, WALL, false), "within cooldown");
        assert!(!pool.needs_reseed(MONO + DNS_RESEED_COOLDOWN_SECS - 1, WALL, false));
        assert!(pool.needs_reseed(MONO + DNS_RESEED_COOLDOWN_SECS, WALL, false));
        // Full pool: no reseed even after cooldown.
        let full: Vec<SocketAddr> = (11..=18)
            .map(|i| addr(&format!("{i}.1.1.1:8333")))
            .collect();
        let pool2 = PeerPool::new(full, MONO, WALL);
        assert_eq!(pool2.eligible_count(MONO, WALL, false), TARGET_ACTIVE);
        assert!(!pool2.needs_reseed(MONO + DNS_RESEED_COOLDOWN_SECS, WALL, false));
    }

    #[test]
    fn purge_expires_bans_and_stale_untried() {
        let mut pool = pool_with(&["8.8.8.8:8333"]);
        pool.record_misbehavior(addr("9.9.9.9:8333"), MONO);
        assert_eq!(pool.banned_count(MONO), 1);
        let later = MONO + BAN_DURATION_SECS;
        let _ = pool.select_candidates(later, WALL + MAX_ADDR_AGE_SECS + 1, false, 8);
        assert_eq!(pool.banned_count(later), 0);
        assert_eq!(pool.known_count(), 0, "stale untried seed purged");
    }

    #[test]
    fn ingest_seeds_upgrades_peer_to_seed() {
        let mut pool = learned_pool();
        let src: IpAddr = "1.2.3.4".parse().unwrap();
        pool.ingest_learned(
            src,
            &[entry(
                "8.8.8.8:8333",
                WALL as u32,
                NODE_WITNESS | NODE_NETWORK_LIMITED,
            )],
            MONO,
            WALL,
        );
        assert_eq!(pool.ingest_seeds(&[addr("8.8.8.8:8333")], MONO, WALL), 0);
        assert_eq!(pool.known[&addr("8.8.8.8:8333")].source, AddrSource::Seed);
        assert_eq!(
            pool.known[&addr("8.8.8.8:8333")].services,
            NODE_WITNESS | NODE_NETWORK
        );
    }

    #[test]
    fn exploration_prefers_untried_other_netgroup_and_reseed_mark_cools_down() {
        let mut pool = pool_with(&[
            "11.1.1.1:8333",
            "12.1.1.1:8333",
            "9.9.9.9:8333",
            "13.1.1.1:8333",
        ]);
        // Healthy peers in distinct groups, including the excluded group.
        pool.record_success(addr("11.1.1.1:8333"), MONO, WALL);
        pool.record_success(addr("12.1.1.1:8333"), MONO, WALL);
        pool.record_success(addr("13.1.1.1:8333"), MONO, WALL);
        // 9.9.9.9 stays untried; exclude 11's group so 11 is not eligible.
        assert_eq!(
            pool.select_exploration_candidate(NetGroup::V4([11, 1]), MONO, WALL, false,),
            Some(addr("9.9.9.9:8333"))
        );
        // Without an untried candidate, fall back to oldest-tried healthy peer.
        pool.record_success(addr("9.9.9.9:8333"), MONO + 1, WALL);
        assert_eq!(
            pool.select_exploration_candidate(NetGroup::V4([11, 1]), MONO + 1, WALL, false),
            Some(addr("12.1.1.1:8333"))
        );
        // mark_reseed_attempt alone enforces the cooldown.
        let mut empty = learned_pool();
        assert!(empty.needs_reseed(MONO, WALL, false));
        empty.mark_reseed_attempt(MONO);
        assert!(!empty.needs_reseed(MONO + DNS_RESEED_COOLDOWN_SECS - 1, WALL, false));
        assert!(empty.needs_reseed(MONO + DNS_RESEED_COOLDOWN_SECS, WALL, false));
    }

    #[test]
    fn rotation_prefers_untried_first() {
        let mut pool = pool_with(&[
            "11.1.1.1:8333",
            "12.1.1.1:8333",
            "13.1.1.1:8333",
            "9.9.9.9:8333",
        ]);
        pool.record_success(addr("11.1.1.1:8333"), MONO, WALL);
        pool.record_success(addr("12.1.1.1:8333"), MONO, WALL);
        pool.record_success(addr("13.1.1.1:8333"), MONO, WALL);
        let chosen = pool.select_rotation_candidates(true, MONO, WALL, false, 8);
        assert_eq!(chosen.first(), Some(&addr("9.9.9.9:8333")));
        let healthy_first = pool.select_rotation_candidates(false, MONO, WALL, false, 8);
        assert_ne!(healthy_first.first(), Some(&addr("9.9.9.9:8333")));
    }

    #[test]
    fn diversity_degraded_single_netgroup_and_cleared_by_four() {
        let single: Vec<SocketAddr> = (1..=10u8)
            .map(|i| addr(&format!("8.8.{i}.1:8333")))
            .collect();
        let pool = PeerPool::new(single, MONO, WALL);
        assert_eq!(pool.eligible_count(MONO, WALL, false), 10);
        assert_eq!(pool.unique_eligible_netgroups(MONO, WALL), 1);
        assert!(pool.is_diversity_degraded(MONO, WALL));
        assert!(pool.needs_reseed(MONO + DNS_RESEED_COOLDOWN_SECS, WALL, false));
        let diverse = PeerPool::new(
            vec![
                addr("8.8.8.8:8333"),
                addr("9.9.9.9:8333"),
                addr("1.1.1.1:8333"),
                addr("2.2.2.2:8333"),
            ],
            MONO,
            WALL,
        );
        assert_eq!(diverse.unique_eligible_netgroups(MONO, WALL), 4);
        assert!(!diverse.is_diversity_degraded(MONO, WALL));
    }

    #[test]
    fn save_load_preserves_peers_and_bans_with_shifted_epoch() {
        let mut pool = pool_with(&["8.8.8.8:8333", "9.9.9.9:8333"]);
        pool.record_misbehavior(addr("7.7.7.7:8333"), MONO);
        let dir =
            std::env::temp_dir().join(format!("subcoin-peers-{}-save-load", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("peers.txt");
        pool.save_to_path(&path, MONO, WALL).unwrap();
        // Shifted monotonic epoch: same wall, mono advanced by 100.
        let mut fresh = PeerPool::new(vec![], MONO + 100, WALL);
        assert_eq!(fresh.load_from_path(&path, MONO + 100, WALL).unwrap(), 3);
        assert_eq!(fresh.known_count(), 2);
        assert!(fresh.is_banned(addr("7.7.7.7:8333").ip(), MONO + 100));
        assert!(!fresh.is_banned(addr("7.7.7.7:8333").ip(), MONO + 100 + BAN_DURATION_SECS));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_drops_expired_bans_and_rejects_oversized() {
        let mut pool = pool_with(&["8.8.8.8:8333"]);
        pool.record_misbehavior(addr("9.9.9.9:8333"), MONO);
        let dir =
            std::env::temp_dir().join(format!("subcoin-peers-{}-expired", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("peers.txt");
        pool.save_to_path(&path, MONO, WALL).unwrap();
        let mut fresh = PeerPool::new(vec![], MONO + BAN_DURATION_SECS, WALL + BAN_DURATION_SECS);
        fresh
            .load_from_path(&path, MONO + BAN_DURATION_SECS, WALL + BAN_DURATION_SECS)
            .unwrap();
        assert_eq!(fresh.banned_count(MONO + BAN_DURATION_SECS), 0);
        std::fs::write(&path, vec![b'x'; 512 * 1024 + 1]).unwrap();
        let mut fresh2 = PeerPool::new(vec![], MONO, WALL);
        assert!(fresh2.load_from_path(&path, MONO, WALL).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_roundtrips_learned_ipv4_ipv6_and_bans() {
        let mut pool = pool_with(&["8.8.8.8:8333"]);
        pool.ingest_learned(
            "5.6.7.8".parse().unwrap(),
            &[entry(
                "1.2.3.4:8333",
                WALL as u32,
                NODE_NETWORK | NODE_WITNESS,
            )],
            MONO,
            WALL,
        );
        pool.ingest_learned(
            "2606:4700::2".parse().unwrap(),
            &[entry(
                "[2606:4700::1]:8333",
                WALL as u32,
                NODE_NETWORK | NODE_WITNESS,
            )],
            MONO,
            WALL,
        );
        pool.record_misbehavior(addr("7.7.7.7:8333"), MONO);
        let dir = std::env::temp_dir().join(format!(
            "subcoin-peers-{}-learned-roundtrip",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("peers.json");
        pool.save_to_path(&path, MONO, WALL).unwrap();
        let mut fresh = PeerPool::new(vec![], MONO + 50, WALL);
        let loaded = fresh.load_from_path(&path, MONO + 50, WALL).unwrap();
        assert_eq!(loaded, 4); // 1 ban + 1 seed + 1 PeerV4 + 1 PeerV6
        assert_eq!(fresh.known_count(), 3);
        assert!(fresh.is_banned(addr("7.7.7.7:8333").ip(), MONO + 50));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn netgroup_source_variant_used() {
        assert_eq!(
            AddrSource::Peer(NetGroup::V4([1, 2])),
            AddrSource::Peer(NetGroup::V4([1, 2]))
        );
    }

    #[test]
    fn select_helper_candidates_ranks_proven_fast_then_untried_then_slow_and_cooldown() {
        let fast = addr("1.1.1.1:8333");
        let untried = addr("2.2.2.2:8333");
        let slow_uncooled = addr("3.3.3.3:8333");
        let slow_cooled = addr("4.4.4.4:8333");
        let lead = addr("8.8.8.8:8333");
        let mut pool = pool_with(&[
            "8.8.8.8:8333",
            "1.1.1.1:8333",
            "2.2.2.2:8333",
            "3.3.3.3:8333",
            "4.4.4.4:8333",
        ]);
        pool.record_success(fast, MONO, WALL);
        pool.record_throughput(fast, 3 * 1024 * 1024);
        pool.record_success(slow_uncooled, MONO, WALL);
        pool.record_throughput(slow_uncooled, 40 * 1024);
        pool.record_success(slow_cooled, MONO, WALL);
        pool.record_slow(slow_cooled, MONO, 30 * 1024);

        // With >= 2 existing peers, slow_cooled is skipped during 30-min cooldown,
        // and untried ranks strictly ahead of slow_uncooled (40 KB/s).
        let existing = [addr("9.9.9.9:8333"), addr("10.10.10.10:8333")];
        let got = pool.select_helper_candidates(lead, &existing, MONO + 60, WALL, true, 4);
        assert_eq!(got, vec![fast, untried, slow_uncooled]);
        assert!(!pool.is_banned(slow_cooled.ip(), MONO + 60));

        // With < 2 existing peers, slow_cooled remains available as Tier 3 fallback.
        let got_fallback = pool.select_helper_candidates(lead, &[], MONO + 60, WALL, true, 4);
        assert_eq!(
            got_fallback,
            vec![fast, untried, slow_uncooled, slow_cooled]
        );

        // After 30-min cooldown expires, slow_cooled moves back to Tier 2.
        let got_after = pool.select_helper_candidates(
            lead,
            &existing,
            MONO + SLOW_PEER_COOLDOWN_SECS,
            WALL,
            true,
            4,
        );
        assert_eq!(got_after, vec![fast, untried, slow_uncooled, slow_cooled]);

        // Lead and exploration selection must rank non-cooldown proven-fast peers ahead
        // of unmeasured/slow peers even when timestamp and IP orderings conflict.
        let mut lead_pool = pool_with(&["1.1.1.1:8333", "2.2.2.2:8333", "9.9.9.9:8333"]);
        let low_cooled = addr("1.1.1.1:8333");
        let mid_slow = addr("2.2.2.2:8333");
        let high_fast = addr("9.9.9.9:8333");
        lead_pool.record_success(low_cooled, MONO, WALL);
        lead_pool.record_slow(low_cooled, MONO, 30 * 1024);
        lead_pool.record_success(mid_slow, MONO + 10, WALL);
        lead_pool.record_throughput(mid_slow, 40 * 1024);
        lead_pool.record_success(high_fast, MONO + 50, WALL);
        lead_pool.record_throughput(high_fast, 3 * 1024 * 1024);

        let lead_pick = lead_pool.select_candidates(MONO + 60, WALL, true, 3);
        assert_eq!(lead_pick, vec![high_fast, mid_slow, low_cooled]);

        // Even with higher throughput, a peer on slow cooldown loses to an off-cooldown peer.
        let mut cool_pool = pool_with(&["1.1.1.1:8333", "9.9.9.9:8333"]);
        cool_pool.record_success(low_cooled, MONO, WALL);
        cool_pool.record_slow(low_cooled, MONO, 3 * 1024 * 1024);
        cool_pool.record_success(high_fast, MONO + 50, WALL);
        cool_pool.record_throughput(high_fast, 40 * 1024);
        assert_eq!(
            cool_pool.select_candidates(MONO + 60, WALL, true, 2),
            vec![high_fast, low_cooled]
        );
        // Exploration fallback (when all eligible peers are healthy) applies the same order.
        let other_group = discovery::netgroup("8.8.8.8".parse().unwrap());
        assert_eq!(
            lead_pool.select_exploration_candidate(other_group, MONO + 60, WALL, true),
            Some(high_fast)
        );
        assert_eq!(
            cool_pool.select_exploration_candidate(other_group, MONO + 60, WALL, true),
            Some(high_fast)
        );
    }
}
