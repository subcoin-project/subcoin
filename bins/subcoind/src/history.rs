//! Refill a missing prefix from one explicitly configured peer:
//! loopback-only on regtest, explicit address on mainnet.
use crate::peer::Peer;
use std::{net::SocketAddr, path::Path};
use subcoin_node::Result;
use subcoin_node::direct::{
    RecoveryHeaders, Replay,
    deep::{DeepBatch, DeepPlan},
};
use subcoin_p2p::{session::Network, sync::HeaderLocator};

fn btc_network(network: Network) -> subcoin_node::Network {
    match network {
        Network::Mainnet => subcoin_node::Network::Mainnet,
        Network::Regtest => subcoin_node::Network::Regtest,
    }
}

pub(super) fn open(
    dir: &Path,
    addr: SocketAddr,
    now: u64,
    network: Network,
    heartbeat: Option<&crate::watch::Heartbeat>,
) -> Result<Replay> {
    let btc = btc_network(network);
    with_source(addr, now, network, heartbeat, |read| {
        Replay::recover_network_with_progress(dir, btc, now, read, || {
            if let Some(hb) = heartbeat {
                hb.beat();
            }
        })
    })
}

pub(super) fn fetch(
    addr: SocketAddr,
    now: u64,
    plan: DeepPlan,
    network: Network,
) -> Result<DeepBatch> {
    with_source(addr, now, network, None, |read| plan.fetch(read))
}

fn with_source<T>(
    addr: SocketAddr,
    now: u64,
    network: Network,
    heartbeat: Option<&crate::watch::Heartbeat>,
    consume: impl FnOnce(&mut dyn FnMut(u32, [u8; 32]) -> Result<Vec<u8>>) -> Result<T>,
) -> Result<T> {
    let mut headers = RecoveryHeaders::for_network(btc_network(network))?;
    let mut source: Option<Peer> = None;
    let mut page = Vec::new().into_iter();
    let mut last = 0u32;
    let result = consume(&mut |height, hash| {
        if last.checked_add(1) != Some(height) {
            return Err("noncontiguous recovery request".into());
        }
        if let Some(peer) = &mut source {
            // The caller has consumed the prior body or charged it to its recovery batch.
            peer.finish_block()?;
        } else {
            let locator =
                HeaderLocator::new(vec![headers.tip().0]).map_err(|e| format!("locator: {e:?}"))?;
            source = Some(Peer::connect(addr, 0, now, locator, network)?);
        }
        let peer = source.as_mut().ok_or("missing history peer")?;
        if page.len() == 0 {
            page = peer
                .headers(headers.tip().0, |raw| {
                    headers.advance(now, raw).map_err(|e| e.to_string())
                })?
                .into_iter();
        }
        let (header, id, h) = page.next().ok_or("short historical response")?;
        if (height, hash) != (h, id) {
            return Err("unavailable historical branch".into());
        }
        let body = peer.block(hash, height)?;
        if body.get(..80) != Some(header.as_slice()) {
            return Err("wrong historical header".into());
        }
        last = height;
        if let Some(heartbeat) = heartbeat {
            heartbeat.beat();
        }
        Ok(body)
    })?;
    if let Some(mut peer) = source {
        peer.finish_block()?;
    }
    Ok(result)
}
