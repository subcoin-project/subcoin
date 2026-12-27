#![forbid(unsafe_code)]

mod config;
mod discovery;
mod history;
mod local;
mod nonces;
mod peer;
mod peers;
mod service;
mod watch;

use std::{
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use subcoin_node::{
    Result,
    direct::{Answer, Query, ReadFailure, Replay},
};
use subcoin_rpc::codec::{self, Found, Method, PinContext, PostPin, PrePinError, Reply, RpcRead};

type ReadResult = std::result::Result<(Answer, [u8; 32]), ReadFailure>;

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_secs())
        .map_err(|e| e.to_string().into())
}

fn query(req: RpcRead) -> Query {
    match req.method {
        Method::Tip => Query::Tip,
        Method::Coin(k) => Query::Coin(k),
        Method::Header(h) => Query::Header(h),
    }
}

#[cfg(test)]
fn reply(chain: &mut Replay, req: RpcRead) -> Result<Vec<u8>> {
    encode(req, chain.query(query(req)))
}

fn encode(req: RpcRead, result: ReadResult) -> Result<Vec<u8>> {
    let id = req.id;
    use subcoin_node::direct::{Fault, Value};
    use subcoin_rpc::codec::PostPinStatus as Status;
    let method = req.method.kind();
    let context;
    let response = match result {
        Ok((answer, rules_id)) => {
            let payload = match (req.method, answer.value) {
                (Method::Tip, Value::Tip) => Some(Found::Tip),
                (Method::Coin(outpoint), Value::Coin(value)) => {
                    value.map(|coin| Found::Coin { outpoint, coin })
                }
                (Method::Header(hash), Value::Header(value)) => {
                    value.map(|header| Found::Header { hash, header })
                }
                _ => return Err("wrong query reply".into()),
            };
            context = PinContext {
                rules_id,
                tip: answer.tip,
            };
            let body = match payload {
                Some(payload) => PostPin::Found {
                    context: &context,
                    payload,
                },
                None => PostPin::Status {
                    method,
                    status: Status::Absent,
                },
            };
            Reply::PostPin {
                id,
                generation: answer.generation,
                body,
            }
        }
        Err(ReadFailure::Before(Fault::Busy)) => Reply::PrePin(PrePinError::Busy { id }),
        Err(ReadFailure::Before(_)) => Reply::PrePin(PrePinError::Unavailable { id }),
        Err(ReadFailure::Pinned {
            generation, fault, ..
        }) => {
            let status = match fault {
                Fault::Busy => Status::Busy,
                Fault::Expired | Fault::Stale => Status::Expired,
                Fault::Unavailable | Fault::Fenced => Status::Unavailable,
                _ => return Err("inconsistent query reply".into()),
            };
            Reply::PostPin {
                id,
                generation,
                body: PostPin::Status { method, status },
            }
        }
    };
    codec::encode(&response).map_err(|e| e.to_string().into())
}

fn install_signal_handlers(stop: &Arc<AtomicBool>) -> Result<()> {
    // Register conditional default BEFORE flag so 1st signal sets `stop = true`
    // for graceful drain/flush, and 2nd signal triggers default OS termination.
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register_conditional_default(sig, Arc::clone(stop))
            .map_err(|e| format!("signal handler: {e}"))?;
        signal_hook::flag::register(sig, Arc::clone(stop))
            .map_err(|e| format!("signal handler: {e}"))?;
    }
    Ok(())
}

fn run() -> Result<()> {
    let cfg = match config::parse_cli(std::env::args().skip(1))? {
        config::CliAction::Help => {
            print!("{}", config::USAGE);
            return Ok(());
        }
        config::CliAction::Version => {
            println!("{}", config::VERSION);
            return Ok(());
        }
        config::CliAction::Run(cfg) => *cfg,
    };
    let stop = Arc::new(AtomicBool::new(false));
    install_signal_handlers(&stop)?;

    let btc_network = match cfg.network {
        subcoin_p2p::session::Network::Mainnet => subcoin_node::Network::Mainnet,
        subcoin_p2p::session::Network::Regtest => subcoin_node::Network::Regtest,
    };
    let dbcache_bytes = (cfg.dbcache_mib as usize).saturating_mul(1024 * 1024);

    let use_chain = |chain: &mut watch::Guarded| -> Result<()> {
        let initial_height = chain.call(Instant::now(), |chain| {
            chain.set_dbcache_bytes(dbcache_bytes);
            let (tip, generation) = chain.position()?;
            println!("opened height={} generation={generation}", tip.height);
            Ok(tip.height)
        })?;
        if stop.load(Ordering::Acquire) {
            if cfg.ibd_cache {
                chain.call_with_deadline(
                    Instant::now(),
                    watch::CHECKPOINT_DEADLINE,
                    Replay::flush_coins,
                )?;
            }
            return Ok(());
        }
        let public_peers = if cfg.dns_seeds {
            Some(service::PublicPeers::load_or_new(
                &cfg.datadir,
                cfg.peers.clone(),
            )?)
        } else {
            None
        };
        let listener = match cfg.rpc {
            Some(bind) => {
                if !bind.ip().is_loopback() {
                    return Err("RPC must be loopback".into());
                }
                Some(chain.call(Instant::now(), |_| {
                    TcpListener::bind(bind).map_err(|e| e.into())
                })?)
            }
            None => None,
        };
        let has_sync = !cfg.peers.is_empty() || cfg.dns_seeds;
        if listener.is_none() && !has_sync {
            if cfg.ibd_cache {
                chain.call_with_deadline(
                    Instant::now(),
                    watch::CHECKPOINT_DEADLINE,
                    Replay::flush_coins,
                )?;
            }
            if cfg.prune {
                chain.call(Instant::now(), |c| {
                    let (tip, _) = c.position()?;
                    let coins_h = c.coins_height()?;
                    let cutoff = tip.height.saturating_sub(cfg.prune_retain).min(coins_h);
                    while c.current_floor()?.saturating_add(64) <= cutoff {
                        match c.prune_step()? {
                            subcoin_node::direct::PruneStep::Applied(_) => {}
                            subcoin_node::direct::PruneStep::Idle
                            | subcoin_node::direct::PruneStep::Deferred => break,
                        }
                    }
                    Ok(())
                })?;
            }
            return Ok(());
        }
        service::run_daemon(chain, &cfg, listener, public_peers, stop, initial_height)
    };

    watch::run_with_boot(
        watch::BOOT_DEADLINE,
        |heartbeat| {
            let existing = cfg.datadir.join("state.sqlite").is_file();
            if cfg.reindex && existing {
                if let Some(addr) = cfg.history {
                    history::reopen_audited(&cfg.datadir, addr, now()?, cfg.network)
                } else {
                    Replay::reopen_audited(&cfg.datadir, btc_network, now()?, |_, _| {
                        Err("missing pruned history for --reindex; pass --history-peer".into())
                    })
                }
            } else if cfg.ibd_cache {
                Replay::open_buffered_network_with_progress(
                    &cfg.datadir,
                    btc_network,
                    now()?,
                    || heartbeat.beat(),
                )
            } else {
                Replay::open_network_with_progress(&cfg.datadir, btc_network, now()?, || {
                    heartbeat.beat()
                })
            }
        },
        use_chain,
    )
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("subcoind: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}
