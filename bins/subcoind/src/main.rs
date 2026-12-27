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
                Fault::Expired => Status::Expired,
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

fn run() -> Result<()> {
    let mut cfg = match config::parse_cli(std::env::args().skip(1))? {
        config::CliAction::Help => {
            print!("{}", config::USAGE);
            return Ok(());
        }
        config::CliAction::Version => {
            println!("{}", config::VERSION);
            return Ok(());
        }
        config::CliAction::Run(cfg) => cfg,
    };
    let btc_network = match cfg.network {
        subcoin_p2p::session::Network::Mainnet => subcoin_node::Network::Mainnet,
        subcoin_p2p::session::Network::Regtest => subcoin_node::Network::Regtest,
    };
    let mut public_peers = if cfg.dns_seeds {
        Some(service::PublicPeers::new(cfg.peers.clone())?)
    } else {
        None
    };
    if cfg.dns_seeds && cfg.peers.is_empty() {
        if let Some(pp) = public_peers.as_mut() {
            pp.mark_reseed_attempt();
        }
        match discovery::resolve_mainnet_seeds(8) {
            Ok(addrs) => {
                if let Some(pp) = public_peers.as_mut() {
                    pp.ingest_seeds(&addrs)?;
                }
                cfg.peers = addrs;
            }
            Err(e) if cfg.rpc.is_some() => {
                eprintln!(
                    "subcoind: startup DNS seed discovery deferred ({e}); serving committed state"
                );
            }
            Err(e) => return Err(e.into()),
        }
    }
    let use_chain = |chain: &mut watch::Guarded| -> Result<()> {
        chain.call(Instant::now(), |chain| {
            let (tip, generation) = chain.position()?;
            println!("opened height={} generation={generation}", tip.height);
            Ok(())
        })?;
        if !cfg.peers.is_empty() || cfg.dns_seeds {
            service::sync(chain, &cfg, &mut public_peers)?
        }
        if cfg.ibd_cache {
            chain.call_with_deadline(
                Instant::now(),
                watch::CHECKPOINT_DEADLINE,
                Replay::flush_coins,
            )?;
        }
        if cfg.prune {
            while chain.call(Instant::now(), Replay::prune)?.is_some() {}
        }
        if let Some(bind) = cfg.rpc {
            if !bind.ip().is_loopback() {
                return Err("RPC must be loopback".into());
            }
            let listener = chain.call(Instant::now(), |_| {
                TcpListener::bind(bind).map_err(|e| e.into())
            })?;
            return service::serve(chain, &cfg, listener, public_peers);
        }
        Ok(())
    };
    match cfg.network {
        subcoin_p2p::session::Network::Mainnet => watch::run_with_boot(
            watch::BOOT_DEADLINE,
            |heartbeat| match cfg.history {
                Some(addr) if cfg.datadir.try_exists().map_err(|e| e.to_string())? => {
                    history::open(&cfg.datadir, addr, now()?, cfg.network, Some(heartbeat))
                }
                _ => {
                    if cfg.ibd_cache {
                        Replay::open_buffered_network_with_progress(
                            &cfg.datadir,
                            btc_network,
                            now()?,
                            || heartbeat.beat(),
                        )
                    } else {
                        Replay::open_network_with_progress(
                            &cfg.datadir,
                            btc_network,
                            now()?,
                            || heartbeat.beat(),
                        )
                    }
                }
            },
            use_chain,
        ),
        subcoin_p2p::session::Network::Regtest => watch::run(
            || match cfg.history {
                Some(addr) if cfg.datadir.try_exists().map_err(|e| e.to_string())? => {
                    history::open(&cfg.datadir, addr, now()?, cfg.network, None)
                }
                _ => {
                    if cfg.ibd_cache {
                        Replay::open_buffered_network_with_progress(
                            &cfg.datadir,
                            btc_network,
                            now()?,
                            || {},
                        )
                    } else {
                        Replay::open_network(&cfg.datadir, btc_network, now()?)
                    }
                }
            },
            use_chain,
        ),
    }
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
