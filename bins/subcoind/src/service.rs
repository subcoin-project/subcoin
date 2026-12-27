//! Loopback socket workers submit bounded jobs to the sole Replay owner.
mod inbound;
use super::{
    config::Config,
    local, now, peer,
    watch::{CHECKPOINT_DEADLINE, DEADLINE, Guarded},
};
use std::{
    io::ErrorKind,
    net::{SocketAddr, TcpListener},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use subcoin_node::{
    Result,
    direct::{Admission, Replay},
};

const CHECKPOINT_EVERY: usize = 2_000;
const RPC_WORKERS: usize = 2;
const REFRESH: Duration = Duration::from_secs(2);
const MAINNET_VALIDATION_DEADLINE: Duration = Duration::from_secs(30);

fn validation_deadline(network: subcoin_p2p::session::Network) -> Duration {
    match network {
        subcoin_p2p::session::Network::Mainnet => MAINNET_VALIDATION_DEADLINE,
        subcoin_p2p::session::Network::Regtest => DEADLINE,
    }
}

const POLL: Duration = Duration::from_millis(10);
const TIP_POLL_INTERVAL: Duration = Duration::from_secs(30);
const PEER_ROTATE_INTERVAL: Duration = Duration::from_secs(900);
const SECONDARY_CHECK_INTERVAL: Duration = Duration::from_secs(300);

fn mono_secs(epoch: Instant) -> u64 {
    epoch.elapsed().as_secs()
}

fn record_peer_error(
    pool: &mut crate::peers::PeerPool,
    addr: SocketAddr,
    mono: u64,
    err: &peer::PeerError,
) {
    match err {
        peer::PeerError::Transport(_) => pool.record_transport_failure(addr, mono),
        peer::PeerError::Refused(_) => pool.record_refusal(addr, mono),
        peer::PeerError::Misbehavior(_) => pool.record_misbehavior(addr, mono),
    }
}

type HeaderTargets = std::result::Result<Vec<(subcoin_p2p::sync::BlockHash, u32)>, String>;

/// Validate headers through `owner`, returning targets + known-prefix skip.
/// `validation` captures `Admission::Refused` (Peer) vs host faults.
fn validate_public_headers<'a>(
    owner: &'a mut Owner<'_>,
    generation: u64,
    cfg: &'a Config,
    validation: &'a mut Option<Failure>,
    skip: &'a mut usize,
) -> impl FnOnce(&[[u8; 80]]) -> HeaderTargets + 'a {
    move |raw: &[[u8; 80]]| {
        if let (Some(addr), Some(first)) = (cfg.history, raw.first())
            && let Err(e) = ensure_history(owner, generation, addr, first, cfg)
        {
            *validation = Some(e);
            return Err("history unavailable".into());
        }
        let raw = raw.to_vec();
        match owner.call(Some(generation), move |chain| {
            let tips = match chain.try_download_headers(&raw, now()?)? {
                Admission::Accepted(tips) => tips,
                Admission::Refused(reason) => return Ok(Admission::Refused(reason)),
            };
            let mut known = 0;
            for tip in &tips {
                if !chain.known(tip.hash)? {
                    break;
                }
                known += 1;
            }
            Ok(Admission::Accepted((
                tips.into_iter()
                    .map(|t| (t.hash, t.height))
                    .collect::<Vec<_>>(),
                known,
            )))
        }) {
            Ok(Admission::Accepted((targets, known))) => {
                *skip = known;
                Ok(targets)
            }
            Ok(Admission::Refused(e)) => {
                *validation = Some(Failure::Peer(e));
                Err("header validation failed".into())
            }
            Err(e) => {
                *validation = Some(Failure::Host(e.to_string()));
                Err("header validation failed".into())
            }
        }
    }
}

// One outstanding computation per socket worker. The owner polls these while
// the workers have independent snapshots, including when no requests arrive.
#[derive(Default)]
struct Activity(Mutex<Option<Instant>>);

impl Activity {
    fn run<T>(&self, deadline: Duration, f: impl FnOnce() -> T) -> Result<T> {
        let end = Instant::now() + deadline;
        *self.0.lock().map_err(|_| "worker clock")? = Some(end);
        let value = f();
        *self.0.lock().map_err(|_| "worker clock")? = None;
        if Instant::now() >= end {
            return Err("worker expired".into());
        }
        Ok(value)
    }
    fn expired(&self) -> bool {
        self.0
            .lock()
            .map_or(true, |until| until.is_some_and(|d| Instant::now() >= d))
    }
}

struct Live<'a> {
    stop: &'a AtomicBool,
    activity: &'a Activity,
    deadline: Duration,
    crypto: subcoin_crypto::ScriptVerifier,
}

type Job = (Instant, Box<dyn FnOnce(&mut Replay) -> Result<()> + Send>);

enum Owner<'a> {
    Startup(&'a mut Guarded),
    Running(&'a SyncSender<Job>),
}

impl Owner<'_> {
    fn call<T: Send + 'static>(
        &mut self,
        generation: Option<u64>,
        f: impl FnOnce(&mut Replay) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let deadline = DEADLINE;
        let execute = move |chain: &mut Replay| {
            if let Some(expected) = generation
                && chain.position()?.1 != expected
            {
                return Err("stale peer work".into());
            }
            f(chain)
        };
        let queue = match self {
            Self::Startup(chain) => {
                return chain.call_with_deadline(Instant::now(), deadline, execute);
            }
            Self::Running(queue) => queue,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let start = Instant::now();
        queue
            .try_send((
                start,
                Box::new(move |chain| {
                    if start.elapsed() >= deadline {
                        return Err("driver dispatch timeout".into());
                    }
                    let value = execute(chain)?;
                    if start.elapsed() >= deadline {
                        return Err("driver reply expired".into());
                    }
                    chain.position()?;
                    tx.try_send(value).map_err(|_| "worker lost reply".into())
                }),
            ))
            .map_err(|_| "driver unavailable")?;
        rx.recv_timeout(deadline)
            .map_err(|e| format!("driver reply: {e}").into())
    }
}

#[derive(Debug)]
enum Failure {
    Host(String),
    Peer(String),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Host(error)
    }
}

impl From<subcoin_node::NodeError> for Failure {
    fn from(error: subcoin_node::NodeError) -> Self {
        Self::Host(error.to_string())
    }
}

fn classify_startup_sync(
    result: std::result::Result<(), Failure>,
    rpc_enabled: bool,
) -> Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(Failure::Peer(e)) if rpc_enabled => {
            eprintln!("subcoind: startup peer sync deferred ({e}); serving committed state");
            Ok(())
        }
        Err(Failure::Peer(e) | Failure::Host(e)) => Err(e.into()),
    }
}

pub(crate) struct PublicPeers {
    pool: crate::peers::PeerPool,
    epoch: Instant,
}

impl PublicPeers {
    pub(crate) fn new(initial_seeds: Vec<SocketAddr>) -> Result<Self> {
        let epoch = Instant::now();
        Ok(Self {
            pool: crate::peers::PeerPool::new(initial_seeds, mono_secs(epoch), now()?),
            epoch,
        })
    }

    pub(crate) fn mark_reseed_attempt(&mut self) {
        self.pool.mark_reseed_attempt(mono_secs(self.epoch));
    }

    pub(crate) fn ingest_seeds(&mut self, addrs: &[SocketAddr]) -> Result<()> {
        self.pool.ingest_seeds(addrs, mono_secs(self.epoch), now()?);
        Ok(())
    }

    #[cfg(test)]
    fn mono(&self) -> u64 {
        mono_secs(self.epoch)
    }
}

fn classify_outcome(
    failure: Option<Failure>,
    failed_source: Option<(SocketAddr, peer::PeerError)>,
    incomplete: bool,
) -> Option<Failure> {
    if let Some(f) = failure {
        return Some(f);
    }
    if let Some((_, err)) = failed_source {
        return Some(Failure::Peer(err.to_string()));
    }
    if incomplete {
        return Some(Failure::Host("incomplete download".into()));
    }
    None
}

pub(super) fn sync(
    chain: &mut Guarded,
    cfg: &Config,
    public_peers: &mut Option<PublicPeers>,
) -> Result<()> {
    let mut since_checkpoint = 0usize;
    let result = if cfg.dns_seeds {
        match public_peers.as_mut() {
            Some(p) => sync_public(chain, cfg, &mut since_checkpoint, p),
            None => Err(Failure::Peer("missing public peers".into())),
        }
    } else {
        round(&mut Owner::Startup(chain), cfg, None, &mut since_checkpoint)
    };
    classify_startup_sync(result, cfg.rpc.is_some())
}

fn round(
    owner: &mut Owner<'_>,
    cfg: &Config,
    live: Option<&Live<'_>>,
    since_checkpoint: &mut usize,
) -> std::result::Result<(), Failure> {
    let mut available = false;
    let mut last = String::from("no configured peers");
    for &addr in &cfg.peers {
        if live.is_some_and(|worker| worker.stop.load(Ordering::Acquire)) {
            break;
        }
        match session(owner, addr, cfg, live, since_checkpoint) {
            Ok(()) => available = true,
            Err(Failure::Peer(e)) => last = e,
            Err(error) => return Err(error),
        }
    }
    if available {
        Ok(())
    } else {
        Err(Failure::Peer(last))
    }
}

fn prune_live(
    queue: &SyncSender<Job>,
    generation: u64,
    stop: &AtomicBool,
) -> std::result::Result<(), Failure> {
    use subcoin_node::direct::PruneStep;
    let until = Instant::now() + DEADLINE;
    while !stop.load(Ordering::Acquire) {
        match Owner::Running(queue).call(Some(generation), Replay::prune_step)? {
            PruneStep::Idle => break,
            PruneStep::Deferred if Instant::now() >= until => break,
            PruneStep::Deferred => thread::park_timeout(POLL),
            PruneStep::Applied(_) => {}
        }
    }
    Ok(())
}

fn ensure_history(
    owner: &mut Owner<'_>,
    generation: u64,
    addr: SocketAddr,
    header: &[u8; 80],
    cfg: &Config,
) -> std::result::Result<(), Failure> {
    let mut parent = [0; 32];
    parent.copy_from_slice(&header[4..36]);
    if let Some(plan) = owner.call(Some(generation), move |c| c.deep_plan(parent))? {
        let batch = super::history::fetch(addr, now()?, plan, cfg.network)
            .map_err(|e| Failure::Peer(e.to_string()))?;
        if let Admission::Refused(e) =
            owner.call(Some(generation), move |c| c.restore_deep(batch, now()?))?
        {
            return Err(Failure::Peer(e));
        }
    }
    Ok(())
}

fn admit(
    owner: &mut Owner<'_>,
    live: Option<&Live<'_>>,
    generation: u64,
    hash: [u8; 32],
    block: Vec<u8>,
    startup_deadline: Duration,
) -> std::result::Result<(u64, bool), Failure> {
    let now = now()?;
    let admitted = if let Some(w) = live {
        if w.stop.load(Ordering::Acquire) {
            return Err(Failure::Host("stopping".into()));
        }
        let job = owner.call(Some(generation), move |c| c.prepare(block, now))?;
        let checked = w.activity.run(w.deadline, || job.verify(&w.crypto))?;
        owner.call(Some(generation), move |c| c.publish(checked))?
    } else {
        // Startup: prepare/publish inside the 5s Owner::call, verify outside
        // it under subcoind-watch supervision (30s mainnet, 5s regtest).
        let job = owner.call(Some(generation), move |c| c.prepare(block, now))?;
        let checked = match owner {
            Owner::Startup(chain) => chain.supervise(startup_deadline, || {
                job.verify(&subcoin_crypto::ScriptVerifier::new())
            })?,
            Owner::Running(_) => return Err(Failure::Host("missing live supervisor".into())),
        };
        owner.call(Some(generation), move |c| c.publish(checked))?
    };
    let receipt = match admitted {
        Admission::Accepted(o) => o,
        Admission::Refused(reason) => return Err(Failure::Peer(reason)),
    };
    let (tip, next) = owner.call(Some(receipt.generation), |c| c.position())?;
    if receipt.tip != tip || generation.checked_add(1) != Some(next) {
        return Err(Failure::Host("publication mismatch".into()));
    }
    let active = tip.hash == hash;
    if live.is_none() {
        let event = if active { "committed" } else { "retained" };
        println!("{event} height={} generation={next}", tip.height);
    }
    Ok((next, active))
}

fn session(
    owner: &mut Owner<'_>,
    addr: SocketAddr,
    cfg: &Config,
    live: Option<&Live<'_>>,
    since_checkpoint: &mut usize,
) -> std::result::Result<(), Failure> {
    let (tip, mut generation, locator) = owner.call(None, |chain| {
        let (tip, generation) = chain.position()?;
        Ok((tip, generation, peer::active_locator(chain)?))
    })?;
    let mut current = tip.hash;
    let mut peer = peer::Peer::connect(addr, tip.height, now()?, locator, cfg.network)
        .map_err(Failure::Peer)?;
    loop {
        // Peer::headers returns String for both validation and transport. Retain the origin.
        let mut validation = Ok(());
        let mut skip = 0;
        let result = peer.headers(current, |raw| {
            if let (Some(addr), Some(first)) = (cfg.history, raw.first())
                && let Err(e) = ensure_history(owner, generation, addr, first, cfg)
            {
                validation = Err(e);
                return Err("history unavailable".into());
            }
            let raw = raw.to_vec();
            let checked = owner.call(Some(generation), move |chain| {
                let tips = match chain.try_download_headers(&raw, now()?)? {
                    Admission::Accepted(tips) => tips,
                    Admission::Refused(reason) => return Ok(Admission::Refused(reason)),
                };
                let mut known = 0;
                for tip in &tips {
                    if !chain.known(tip.hash)? {
                        break;
                    }
                    known += 1;
                }
                Ok(Admission::Accepted((
                    tips.into_iter().map(|t| (t.hash, t.height)).collect(),
                    known,
                )))
            });
            match checked {
                Ok(Admission::Accepted((targets, known))) => {
                    skip = known;
                    Ok(targets)
                }
                Ok(Admission::Refused(e)) => {
                    validation = Err(Failure::Peer(e));
                    Err("header validation failed".into())
                }
                Err(e) => {
                    validation = Err(Failure::Host(e.to_string()));
                    Err("header validation failed".into())
                }
            }
        });
        validation?;
        let headers = result.map_err(Failure::Peer)?;
        let Some(&(_, last, _)) = headers.last() else {
            return Ok(());
        };
        if last == current {
            return Err(Failure::Peer("header response did not advance".into()));
        }
        current = last;
        let pending = &headers[skip..];
        let mut expected = pending.iter();
        let mut failure = None;
        if !pending.is_empty() {
            let result = peer.download(
                &cfg.peers,
                tip.height,
                now()?,
                pending,
                |hash, height, block| {
                    let apply = || -> std::result::Result<(), Failure> {
                        let Some(&(header, wanted, h)) = expected.next() else {
                            return Err(Failure::Host("unrequested completion".into()));
                        };
                        if hash != wanted || height != h || !block.starts_with(&header) {
                            return Err(Failure::Peer("unexpected block header or order".into()));
                        }
                        let (next, active) = admit(
                            owner,
                            live,
                            generation,
                            hash,
                            block,
                            validation_deadline(cfg.network),
                        )?;
                        generation = next;
                        if active && cfg.ibd_cache && live.is_none() {
                            *since_checkpoint += 1;
                            if *since_checkpoint >= CHECKPOINT_EVERY {
                                if let Owner::Startup(chain) = &mut *owner {
                                    chain.call_with_deadline(
                                        Instant::now(),
                                        CHECKPOINT_DEADLINE,
                                        Replay::checkpoint_coins,
                                    )?;
                                }
                                *since_checkpoint = 0;
                            }
                        }

                        if active
                            && cfg.prune
                            && let Some(worker) = live
                            && let Owner::Running(queue) = &*owner
                        {
                            prune_live(queue, generation, worker.stop)?;
                        }
                        Ok(())
                    };
                    apply().map_err(|e| {
                        failure = Some(e);
                        String::from("body admission stopped")
                    })
                },
            );
            if let Some(err) = failure {
                return Err(err);
            }
            result.map_err(Failure::Peer)?;
            if expected.next().is_some() {
                return Err(Failure::Host("incomplete download".into()));
            }
        }
        if headers.len() < subcoin_p2p::sync::MAX_HEADERS_RESULTS {
            return Ok(());
        }
    }
}

fn sync_public(
    chain: &mut Guarded,
    cfg: &Config,
    since_checkpoint: &mut usize,
    public_peers: &mut PublicPeers,
) -> std::result::Result<(), Failure> {
    let epoch = public_peers.epoch;
    let pool = &mut public_peers.pool;
    if pool.needs_reseed(mono_secs(epoch), now()?, true) {
        pool.mark_reseed_attempt(mono_secs(epoch));
        if let Ok(addrs) = crate::discovery::resolve_mainnet_seeds(8) {
            pool.ingest_seeds(&addrs, mono_secs(epoch), now()?);
        }
    }
    let mut last = String::from("no mainnet candidates");
    let mut reseeded = false;
    for _pass in 0..2 {
        let candidates =
            pool.select_candidates(mono_secs(epoch), now()?, true, crate::peers::TARGET_ACTIVE);
        if candidates.is_empty() {
            if !reseeded && pool.needs_reseed(mono_secs(epoch), now()?, true) {
                reseeded = true;
                pool.mark_reseed_attempt(mono_secs(epoch));
                if let Ok(addrs) = crate::discovery::resolve_mainnet_seeds(8) {
                    pool.ingest_seeds(&addrs, mono_secs(epoch), now()?);
                    continue;
                }
            }
            return Err(Failure::Peer(last));
        }
        for addr in candidates {
            let (tip, mut generation, locator) = Owner::Startup(chain).call(None, |c| {
                let (tip, generation) = c.position()?;
                Ok((tip, generation, peer::active_locator(c)?))
            })?;
            let mut peer = match peer::Peer::connect_with_options(
                addr,
                tip.height,
                now()?,
                locator.clone(),
                cfg.network,
                true,
                true,
            ) {
                Ok(p) => p,
                Err(e) => {
                    record_peer_error(&mut *pool, addr, mono_secs(epoch), &e);
                    continue;
                }
            };
            let mut current = tip.hash;
            let mut first_page = true;
            let mut lead_failed = false;
            let result = loop {
                let mut validation: Option<Failure> = None;
                let mut skip = 0usize;
                let headers = if first_page {
                    peer.start_sweep(
                        locator.clone(),
                        current,
                        validate_public_headers(
                            &mut Owner::Startup(chain),
                            generation,
                            cfg,
                            &mut validation,
                            &mut skip,
                        ),
                    )
                } else {
                    peer.next_headers_page(
                        current,
                        validate_public_headers(
                            &mut Owner::Startup(chain),
                            generation,
                            cfg,
                            &mut validation,
                            &mut skip,
                        ),
                    )
                };
                first_page = false;
                if let Some(v) = validation {
                    if matches!(v, Failure::Peer(_)) {
                        pool.record_refusal(addr, mono_secs(epoch));
                    }
                    break Err(v);
                }
                let headers = match headers {
                    Ok(h) => h,
                    Err(e) => {
                        record_peer_error(&mut *pool, addr, mono_secs(epoch), &e);
                        break Err(Failure::Peer(e.to_string()));
                    }
                };
                let learned = peer.take_learned_addrs();
                if !learned.is_empty() {
                    pool.ingest_learned(addr.ip(), &learned, mono_secs(epoch), now()?);
                }
                let Some(&(_, last_h, _)) = headers.last() else {
                    break Ok(());
                };
                if last_h == current {
                    pool.record_refusal(addr, mono_secs(epoch));
                    break Err(Failure::Peer("header response did not advance".into()));
                }
                current = last_h;
                let pending = &headers[skip..];
                if !pending.is_empty() {
                    let helpers = pool.select_helpers(addr, mono_secs(epoch), now()?, true, 7);
                    let mut expected = pending.iter();
                    let mut failure: Option<Failure> = None;
                    let mut failure_src: Option<SocketAddr> = None;
                    let outcome = peer.download_attributed(
                        &helpers,
                        tip.height,
                        now()?,
                        pending,
                        |src, hash, height, block| {
                            let apply = || -> std::result::Result<(), Failure> {
                                let Some(&(header, wanted, h)) = expected.next() else {
                                    return Err(Failure::Host("unrequested completion".into()));
                                };
                                if hash != wanted || height != h || !block.starts_with(&header) {
                                    return Err(Failure::Peer(
                                        "unexpected block header or order".into(),
                                    ));
                                }
                                let (next, active) = admit(
                                    &mut Owner::Startup(chain),
                                    None,
                                    generation,
                                    hash,
                                    block,
                                    validation_deadline(cfg.network),
                                )?;
                                generation = next;
                                if active && cfg.ibd_cache {
                                    *since_checkpoint += 1;
                                    if *since_checkpoint >= CHECKPOINT_EVERY {
                                        chain.call_with_deadline(
                                            Instant::now(),
                                            CHECKPOINT_DEADLINE,
                                            Replay::checkpoint_coins,
                                        )?;
                                        *since_checkpoint = 0;
                                    }
                                }
                                Ok(())
                            };
                            apply().map_err(|e| {
                                failure_src = Some(src);
                                failure = Some(e);
                                "body admission stopped".to_string()
                            })
                        },
                    );
                    for s in &outcome.helper_successes {
                        if !outcome.peer_failures.iter().any(|(a, _)| a == s) {
                            pool.record_success(*s, mono_secs(epoch), now()?);
                        }
                    }
                    for (f, err) in &outcome.peer_failures {
                        if *f == addr {
                            lead_failed = true;
                        }
                        record_peer_error(&mut *pool, *f, mono_secs(epoch), err);
                    }
                    if let Some((src, err)) = &outcome.failed_source {
                        if *src == addr {
                            lead_failed = true;
                        }
                        if !outcome.peer_failures.iter().any(|(a, _)| a == src) {
                            record_peer_error(&mut *pool, *src, mono_secs(epoch), err);
                        }
                    }
                    if let Some(Failure::Peer(e)) = &failure
                        && *e == "unexpected block header or order"
                    {
                        pool.record_misbehavior(failure_src.unwrap_or(addr), mono_secs(epoch));
                    } else if let Some(Failure::Peer(_)) = &failure {
                        pool.record_refusal(failure_src.unwrap_or(addr), mono_secs(epoch));
                    }
                    if let Some(f) =
                        classify_outcome(failure, outcome.failed_source, expected.next().is_some())
                    {
                        break Err(f);
                    }
                }
                if headers.len() < subcoin_p2p::sync::MAX_HEADERS_RESULTS {
                    break Ok(());
                }
            };
            match result {
                Ok(()) => {
                    if !lead_failed {
                        pool.record_success(addr, mono_secs(epoch), now()?);
                    }
                    return Ok(());
                }
                Err(Failure::Host(e)) => return Err(Failure::Host(e)),
                Err(Failure::Peer(e)) => last = e,
            }
        }
        if !reseeded && pool.needs_reseed(mono_secs(epoch), now()?, true) {
            reseeded = true;
            pool.mark_reseed_attempt(mono_secs(epoch));
            if let Ok(addrs) = crate::discovery::resolve_mainnet_seeds(8) {
                pool.ingest_seeds(&addrs, mono_secs(epoch), now()?);
                continue;
            }
        }
        break;
    }
    Err(Failure::Peer(last))
}

fn refresh_public(
    cfg: &Config,
    queue: &SyncSender<Job>,
    stop: &AtomicBool,
    live: &Live<'_>,
    public_peers: PublicPeers,
) -> Result<()> {
    let epoch = public_peers.epoch;
    let mut pool = public_peers.pool;
    let mut active: Option<(SocketAddr, peer::Peer, Instant)> = None;
    let mut last_secondary_check = Instant::now();
    let mut rotate_prefer_untried = false;
    let mut use_rotation_candidates = false;
    'outer: loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if pool.needs_reseed(mono_secs(epoch), now()?, false) {
            pool.mark_reseed_attempt(mono_secs(epoch));
            if let Ok(addrs) = crate::discovery::resolve_mainnet_seeds(8) {
                pool.ingest_seeds(&addrs, mono_secs(epoch), now()?);
            }
        }
        if active.is_none() {
            let candidates = if use_rotation_candidates {
                use_rotation_candidates = false;
                pool.select_rotation_candidates(
                    rotate_prefer_untried,
                    mono_secs(epoch),
                    now()?,
                    false,
                    crate::peers::TARGET_ACTIVE,
                )
            } else {
                pool.select_candidates(mono_secs(epoch), now()?, false, crate::peers::TARGET_ACTIVE)
            };
            let mut connected = None;
            for addr in candidates {
                let (tip, _gen, locator) = Owner::Running(queue)
                    .call(None, |c| {
                        let (tip, generation) = c.position()?;
                        Ok((tip, generation, peer::active_locator(c)?))
                    })
                    .map_err(|e| e.to_string())?;
                match peer::Peer::connect_with_options(
                    addr,
                    tip.height,
                    now()?,
                    locator,
                    cfg.network,
                    false,
                    true,
                ) {
                    Ok(p) => {
                        connected = Some((addr, p));
                        break;
                    }
                    Err(e) => record_peer_error(&mut pool, addr, mono_secs(epoch), &e),
                }
            }
            match connected {
                Some((addr, p)) => active = Some((addr, p, Instant::now())),
                None => {
                    thread::park_timeout(REFRESH);
                    continue;
                }
            }
        }
        let Some((lead, mut peer, connected_at)) = active.take() else {
            continue;
        };
        let (tip, mut generation, locator) = Owner::Running(queue)
            .call(None, |c| {
                let (tip, generation) = c.position()?;
                Ok((tip, generation, peer::active_locator(c)?))
            })
            .map_err(|e| e.to_string())?;
        let mut current = tip.hash;
        let mut first_page = true;
        let mut lead_failed = false;
        loop {
            let mut validation: Option<Failure> = None;
            let mut skip = 0usize;
            let headers = if first_page {
                peer.start_sweep(
                    locator.clone(),
                    current,
                    validate_public_headers(
                        &mut Owner::Running(queue),
                        generation,
                        cfg,
                        &mut validation,
                        &mut skip,
                    ),
                )
            } else {
                peer.next_headers_page(
                    current,
                    validate_public_headers(
                        &mut Owner::Running(queue),
                        generation,
                        cfg,
                        &mut validation,
                        &mut skip,
                    ),
                )
            };
            first_page = false;
            if let Some(v) = validation {
                match v {
                    Failure::Host(e) => return Err(e.into()),
                    Failure::Peer(e) => {
                        record_peer_error(
                            &mut pool,
                            lead,
                            mono_secs(epoch),
                            &peer::PeerError::Transport(e),
                        );
                        active = None;
                        continue 'outer;
                    }
                }
            }
            let headers = match headers {
                Ok(h) => h,
                Err(e) => {
                    record_peer_error(&mut pool, lead, mono_secs(epoch), &e);
                    active = None;
                    continue 'outer;
                }
            };
            let learned = peer.take_learned_addrs();
            if !learned.is_empty() {
                pool.ingest_learned(lead.ip(), &learned, mono_secs(epoch), now()?);
            }
            let Some(&(_, last, _)) = headers.last() else {
                break;
            };
            if last == current {
                break;
            }
            current = last;
            let pending = &headers[skip..];
            if !pending.is_empty() {
                let helpers = pool.select_helpers(lead, mono_secs(epoch), now()?, false, 7);
                let mut expected = pending.iter();
                let mut failure: Option<Failure> = None;
                let mut failure_src: Option<SocketAddr> = None;
                let outcome = peer.download_attributed(
                    &helpers,
                    tip.height,
                    now()?,
                    pending,
                    |src, hash, height, block| {
                        let apply = || -> std::result::Result<(), Failure> {
                            let Some(&(header, wanted, h)) = expected.next() else {
                                return Err(Failure::Host("unrequested completion".into()));
                            };
                            if hash != wanted || height != h || !block.starts_with(&header) {
                                return Err(Failure::Peer(
                                    "unexpected block header or order".into(),
                                ));
                            }
                            let (next, active_flag) = admit(
                                &mut Owner::Running(queue),
                                Some(live),
                                generation,
                                hash,
                                block,
                                validation_deadline(cfg.network),
                            )?;
                            generation = next;
                            if active_flag && cfg.prune {
                                prune_live(queue, generation, stop)?;
                            }
                            Ok(())
                        };
                        apply().map_err(|e| {
                            failure_src = Some(src);
                            failure = Some(e);
                            "body admission stopped".to_string()
                        })
                    },
                );
                for s in &outcome.helper_successes {
                    if !outcome.peer_failures.iter().any(|(a, _)| a == s) {
                        pool.record_success(*s, mono_secs(epoch), now()?);
                    }
                }
                for (f, err) in &outcome.peer_failures {
                    if *f == lead {
                        lead_failed = true;
                    }
                    record_peer_error(&mut pool, *f, mono_secs(epoch), err);
                }
                if let Some((src, err)) = &outcome.failed_source {
                    if *src == lead {
                        lead_failed = true;
                    }
                    if !outcome.peer_failures.iter().any(|(a, _)| a == src) {
                        record_peer_error(&mut pool, *src, mono_secs(epoch), err);
                    }
                }
                if let Some(Failure::Peer(e)) = &failure
                    && *e == "unexpected block header or order"
                {
                    pool.record_misbehavior(failure_src.unwrap_or(lead), mono_secs(epoch));
                } else if let Some(Failure::Peer(_)) = &failure {
                    pool.record_refusal(failure_src.unwrap_or(lead), mono_secs(epoch));
                }
                if let Some(f) =
                    classify_outcome(failure, outcome.failed_source, expected.next().is_some())
                {
                    match f {
                        Failure::Host(e) => return Err(e.into()),
                        Failure::Peer(_) => {
                            active = None;
                            continue 'outer;
                        }
                    }
                }
            }
            if headers.len() < subcoin_p2p::sync::MAX_HEADERS_RESULTS {
                break;
            }
        }
        if lead_failed {
            continue;
        }
        pool.record_success(lead, mono_secs(epoch), now()?);
        if last_secondary_check.elapsed() >= SECONDARY_CHECK_INTERVAL {
            last_secondary_check = Instant::now();
            let lead_group = crate::discovery::netgroup(lead.ip());
            if let Some(other) =
                pool.select_exploration_candidate(lead_group, mono_secs(epoch), now()?, false)
                && let Ok((tip2, gen2, locator)) = Owner::Running(queue).call(None, |c| {
                    let (tip, generation) = c.position()?;
                    Ok((tip, generation, peer::active_locator(c)?))
                })
            {
                match peer::Peer::connect_with_options(
                    other,
                    tip2.height,
                    now()?,
                    locator.clone(),
                    cfg.network,
                    false,
                    true,
                ) {
                    Ok(mut secondary) => {
                        let mut v: Option<Failure> = None;
                        let mut sk = 0usize;
                        let sweep = secondary.start_sweep(
                            locator.clone(),
                            tip2.hash,
                            validate_public_headers(
                                &mut Owner::Running(queue),
                                gen2,
                                cfg,
                                &mut v,
                                &mut sk,
                            ),
                        );
                        match v {
                            Some(Failure::Host(e)) => return Err(e.into()),
                            Some(Failure::Peer(_)) => {
                                pool.record_refusal(other, mono_secs(epoch));
                            }
                            None => match sweep {
                                Ok(_) => {
                                    let l = secondary.take_learned_addrs();
                                    if !l.is_empty() {
                                        pool.ingest_learned(
                                            other.ip(),
                                            &l,
                                            mono_secs(epoch),
                                            now()?,
                                        );
                                    }
                                    pool.record_success(other, mono_secs(epoch), now()?);
                                }
                                Err(e) => record_peer_error(&mut pool, other, mono_secs(epoch), &e),
                            },
                        }
                    }
                    Err(e) => record_peer_error(&mut pool, other, mono_secs(epoch), &e),
                }
            }
        }
        if connected_at.elapsed() >= PEER_ROTATE_INTERVAL {
            rotate_prefer_untried = !rotate_prefer_untried;
            use_rotation_candidates = true;
            continue;
        }
        match peer.wait_for_tip_update(stop, TIP_POLL_INTERVAL) {
            Ok(peer::TipEvent::Stop) => return Ok(()),
            Ok(peer::TipEvent::Inv | peer::TipEvent::Headers | peer::TipEvent::PollTimeout) => {
                let learned = peer.take_learned_addrs();
                if !learned.is_empty() {
                    pool.ingest_learned(lead.ip(), &learned, mono_secs(epoch), now()?);
                }
                active = Some((lead, peer, connected_at));
            }
            Err(e) => {
                record_peer_error(&mut pool, lead, mono_secs(epoch), &e);
            }
        }
    }
}

fn rpc(
    listener: &TcpListener,
    queue: &SyncSender<Job>,
    stop: &AtomicBool,
    activity: &Activity,
) -> Result<()> {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let result = local::serve_connection(stream, |req| {
                    let mut owner = Owner::Running(queue);
                    let outcome =
                        match owner.call(None, move |c| Ok(c.begin_query(super::query(req))))? {
                            Ok(pin) => {
                                let result = activity.run(DEADLINE, || pin.read())?;
                                owner.call(None, move |c| Ok(c.complete_query(result)))?
                            }
                            Err(e) => Err(e),
                        };
                    super::encode(req, outcome)
                });
                match result {
                    Err(local::FrameError::Service(error)) => return Err(error),
                    Err(local::FrameError::Io(err)) if err.kind() == ErrorKind::Interrupted => {
                        continue;
                    }
                    _ => {}
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::park_timeout(POLL),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::Interrupted
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                ) => {}
            Err(e) => return Err(format!("rpc accept: {e}").into()),
        }
    }
    Ok(())
}

fn refresh(
    cfg: &Config,
    queue: &SyncSender<Job>,
    stop: &AtomicBool,
    activity: &Activity,
    public_peers: Option<PublicPeers>,
) -> Result<()> {
    let live = Live {
        stop,
        activity,
        deadline: validation_deadline(cfg.network),
        crypto: subcoin_crypto::ScriptVerifier::new(),
    };
    if cfg.dns_seeds {
        let Some(public_peers) = public_peers else {
            return Err("missing public peers".into());
        };
        return refresh_public(cfg, queue, stop, &live, public_peers);
    }
    let mut since_checkpoint = 0usize;
    loop {
        thread::park_timeout(REFRESH);
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        match round(
            &mut Owner::Running(queue),
            cfg,
            Some(&live),
            &mut since_checkpoint,
        ) {
            Ok(()) | Err(Failure::Peer(_)) => {}
            Err(Failure::Host(e)) => return Err(e.into()),
        }
    }
}

pub(super) fn serve(
    chain: &mut Guarded,
    cfg: &Config,
    listener: TcpListener,
    public_peers: Option<PublicPeers>,
) -> Result<()> {
    let bind = listener.local_addr().map_err(|e| e.to_string())?;
    if !bind.ip().is_loopback()
        || cfg.peers.contains(&bind)
        || cfg.history == Some(bind)
        || cfg.serve_peer == Some(bind)
    {
        return Err("invalid RPC listener".into());
    }
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let listener = Arc::new(listener);
    let stop = Arc::new(AtomicBool::new(false));
    // Every worker waits for its own completion before it can submit again.
    let capacity = RPC_WORKERS
        + usize::from(!cfg.peers.is_empty() || cfg.dns_seeds)
        + usize::from(cfg.serve_peer.is_some());
    let (queue, rx) = mpsc::sync_channel::<Job>(capacity);
    let mut workers = Vec::new();
    let activities: Vec<_> = (0..capacity)
        .map(|_| Arc::new(Activity::default()))
        .collect();
    let result: Result<()> = (|| {
        let mut public_peers = public_peers;
        chain.call(Instant::now(), |_| {
            for (i, activity) in activities.iter().cloned().enumerate() {
                let stop = stop.clone();
                let queue = queue.clone();
                let listener = listener.clone();
                let cfg = cfg.clone();
                let is_refresh =
                    i >= RPC_WORKERS && !(cfg.serve_peer.is_some() && i + 1 == capacity);
                let worker_peers = if is_refresh {
                    public_peers.take()
                } else {
                    None
                };
                let worker = thread::Builder::new()
                    .spawn(move || {
                        if i < RPC_WORKERS {
                            rpc(&listener, &queue, &stop, &activity)
                        } else if let Some(addr) = cfg.serve_peer
                            && i + 1 == capacity
                        {
                            inbound::run(addr, &queue, &stop, cfg.network)
                        } else {
                            refresh(&cfg, &queue, &stop, &activity, worker_peers)
                        }
                    })
                    .map_err(|e| format!("service startup: {e}"))?;
                workers.push(worker);
            }
            println!("rpc {bind}");
            Ok(())
        })?;
        loop {
            if activities.iter().any(|a| a.expired()) {
                return Err("worker deadline".into());
            }
            if workers.iter().any(thread::JoinHandle::is_finished) {
                return Err("socket worker exited".into());
            }
            match rx.recv_timeout(POLL) {
                Ok((start, job)) => chain.call(start, job)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => return Err(format!("dispatch: {e}").into()),
            }
        }
    })();
    chain.shutdown();
    stop.store(true, Ordering::Release);
    drop(rx);
    for worker in &workers {
        worker.thread().unpark();
    }
    for worker in workers {
        let _ = worker.join();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply;
    use subcoin_rpc::codec::{Method, RpcRead};

    fn tip(chain: &mut Replay) -> Result<Vec<u8>> {
        reply(
            chain,
            RpcRead {
                id: 1,
                method: Method::Tip,
            },
        )
    }

    #[test]
    fn refresh_and_rpc_share_one_owner_and_reject_stale_jobs() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-service-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let mut chain = Replay::regtest(&path, now().unwrap()).unwrap();
        let before = tip(&mut chain).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Job>(RPC_WORKERS + 1);
        let (release, gate) = mpsc::sync_channel(1);
        let (ready, paused) = mpsc::sync_channel(1);
        let peer_tx = tx.clone();
        let peer = thread::spawn(move || {
            let mut owner = Owner::Running(&peer_tx);
            let g = owner.call(None, |c| Ok(c.position()?.1)).unwrap();
            ready.send(()).unwrap();
            gate.recv_timeout(DEADLINE).unwrap();
            let next = owner
                .call(Some(g), |c| {
                    let bytes = include_bytes!("../../../fixtures/regtest/plain/c001.bin");
                    Ok(c.admit(bytes.to_vec(), now()?)?.generation)
                })
                .unwrap();
            assert_eq!(next, g + 1);
        });
        let drive = |chain: &mut Replay| rx.recv_timeout(DEADLINE).unwrap().1(chain);
        drive(&mut chain).unwrap();
        paused.recv_timeout(DEADLINE).unwrap();
        let read = |chain: &mut Replay| {
            let tx = tx.clone();
            let worker = thread::spawn(move || Owner::Running(&tx).call(None, tip));
            drive(chain).unwrap();
            worker.join().unwrap().unwrap()
        };
        assert_eq!(read(&mut chain), before);
        release.send(()).unwrap();
        drive(&mut chain).unwrap();
        peer.join().unwrap();
        let after = read(&mut chain);
        assert_ne!(after, before);
        assert_eq!(after, tip(&mut chain).unwrap());

        let stale = thread::spawn(move || Owner::Running(&tx).call(Some(1), tip));
        assert_eq!(
            drive(&mut chain).unwrap_err().to_string(),
            "stale peer work"
        );
        assert!(stale.join().unwrap().is_err());
        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn queued_refusals_keep_rpc_and_generation_healthy_before_valid_c001() {
        fn submit<T: Send + 'static>(
            tx: &SyncSender<Job>,
            rx: &mpsc::Receiver<Job>,
            chain: &mut Replay,
            generation: Option<u64>,
            f: impl FnOnce(&mut Replay) -> Result<T> + Send + 'static,
        ) -> T {
            let tx = tx.clone();
            let worker = thread::spawn(move || Owner::Running(&tx).call(generation, f));
            rx.recv_timeout(DEADLINE).unwrap().1(chain).unwrap();
            worker.join().unwrap().unwrap()
        }

        let path = std::env::temp_dir().join(format!(
            "subcoind-service-refusal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let mut chain = Replay::regtest(&path, now().unwrap()).unwrap();
        let before_pos = chain.position().unwrap();
        let g = before_pos.1;
        let before = tip(&mut chain).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Job>(RPC_WORKERS + 1);

        let mut bad_header = [0u8; 80];
        bad_header[4..36].copy_from_slice(&before_pos.0.hash);
        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_download_headers(&[bad_header], now()?)
            }),
            Admission::Refused(_)
        ));
        assert_eq!(chain.position().unwrap(), before_pos);
        assert_eq!(submit(&tx, &rx, &mut chain, None, tip), before);

        let unknown_parent = [0u8; 80];
        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_download_headers(&[unknown_parent], now()?)
            }),
            Admission::Refused(_)
        ));
        assert_eq!(chain.position().unwrap(), before_pos);
        assert_eq!(submit(&tx, &rx, &mut chain, None, tip), before);

        let valid = include_bytes!("../../../fixtures/regtest/plain/c001.bin");
        let mut bad_body = valid.to_vec();
        assert!(bad_body.len() > 80);
        *bad_body.last_mut().unwrap() ^= 0xff;
        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_admit(bad_body, now()?)
            }),
            Admission::Refused(_)
        ));
        assert_eq!(chain.position().unwrap(), before_pos);
        assert_eq!(submit(&tx, &rx, &mut chain, None, tip), before);

        let good_header: [u8; 80] = valid[..80].try_into().unwrap();
        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_download_headers(&[good_header], now()?)
            }),
            Admission::Accepted(tips) if tips.len() == 1
        ));
        assert_eq!(chain.position().unwrap(), before_pos);
        assert_eq!(submit(&tx, &rx, &mut chain, None, tip), before);

        assert!(matches!(
            submit(&tx, &rx, &mut chain, Some(g), move |c| {
                c.try_admit(valid.to_vec(), now()?)
            }),
            Admission::Accepted(o) if o.generation == g + 1
        ));
        assert_eq!(chain.position().unwrap().1, g + 1);
        let after = submit(&tx, &rx, &mut chain, None, tip);
        assert_ne!(after, before);
        assert_eq!(after, tip(&mut chain).unwrap());

        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn live_prune_checks_generation_cancellation_and_queue_limits() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-service-prune-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        assert!(!path.exists());
        let mut chain = Replay::regtest(&path, now().unwrap()).unwrap();
        let g = chain.position().unwrap().1;
        let valid = include_bytes!("../../../fixtures/regtest/plain/c001.bin");
        let next = chain
            .admit(valid.to_vec(), now().unwrap())
            .unwrap()
            .generation;
        assert_eq!(next, g + 1);
        let after = tip(&mut chain).unwrap();
        let (tx, rx) = mpsc::sync_channel::<Job>(RPC_WORKERS + 1);

        let stop = AtomicBool::new(true);
        prune_live(&tx, next, &stop).unwrap();
        assert!(rx.try_recv().is_err());

        let stop = Arc::new(AtomicBool::new(false));
        let worker_tx = tx.clone();
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || prune_live(&worker_tx, next, &worker_stop));
        rx.recv_timeout(DEADLINE).unwrap().1(&mut chain).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(chain.position().unwrap().1, next);

        let rpc_tx = tx.clone();
        let rpc_worker = thread::spawn(move || Owner::Running(&rpc_tx).call(None, tip));
        rx.recv_timeout(DEADLINE).unwrap().1(&mut chain).unwrap();
        assert_eq!(rpc_worker.join().unwrap().unwrap(), after);

        let stale_tx = tx.clone();
        let stale_stop = stop.clone();
        let stale = thread::spawn(move || prune_live(&stale_tx, g, &stale_stop));
        assert_eq!(
            rx.recv_timeout(DEADLINE).unwrap().1(&mut chain)
                .unwrap_err()
                .to_string(),
            "stale peer work"
        );
        assert!(matches!(stale.join().unwrap(), Err(Failure::Host(_))));

        let (full_tx, _full_rx) = mpsc::sync_channel::<Job>(0);
        assert!(matches!(
            prune_live(&full_tx, next, &stop),
            Err(Failure::Host(_))
        ));

        drop(chain);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn public_peers_preserves_ban_and_reseed_cooldown() {
        let addr: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let mut peers = PublicPeers::new(vec![addr]).unwrap();
        peers.pool.record_misbehavior(addr, peers.mono());
        assert!(peers.pool.is_banned(addr.ip(), peers.mono()));
        assert!(
            peers
                .pool
                .select_candidates(peers.mono(), now().unwrap(), false, 8)
                .is_empty()
        );
        let mut empty = PublicPeers::new(vec![]).unwrap();
        assert!(empty.pool.needs_reseed(empty.mono(), now().unwrap(), false));
        empty.pool.mark_reseed_attempt(empty.mono());
        assert!(!empty.pool.needs_reseed(
            empty.mono() + crate::peers::DNS_RESEED_COOLDOWN_SECS - 1,
            now().unwrap(),
            false
        ));
    }

    #[test]
    fn classify_outcome_failed_source_is_peer_not_host() {
        let addr: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let failed = Some((addr, peer::PeerError::Transport("reader failed".into())));
        assert!(matches!(
            classify_outcome(None, failed.clone(), true),
            Some(Failure::Peer(_))
        ));
        assert!(matches!(
            classify_outcome(None, None, true),
            Some(Failure::Host(_))
        ));
        assert!(classify_outcome(None, None, false).is_none());
        assert!(matches!(
            classify_outcome(Some(Failure::Host("x".into())), failed, true),
            Some(Failure::Host(_))
        ));
    }

    #[test]
    fn mono_secs_is_zero_at_epoch() {
        assert_eq!(mono_secs(Instant::now()), 0);
    }

    #[test]
    fn startup_peer_refusal_keeps_rpc_usable_while_host_failure_stops() {
        assert!(classify_startup_sync(Ok(()), false).is_ok());
        assert!(classify_startup_sync(Ok(()), true).is_ok());
        assert!(classify_startup_sync(Err(Failure::Peer("refused header".into())), true).is_ok());
        assert!(classify_startup_sync(Err(Failure::Peer("refused header".into())), false).is_err());
        assert!(classify_startup_sync(Err(Failure::Host("storage fence".into())), true).is_err());
        assert!(classify_startup_sync(Err(Failure::Host("storage fence".into())), false).is_err());
    }
}
