//! Refill a missing prefix from one explicitly configured private regtest peer.
use crate::peer::Peer;
use std::{net::SocketAddr, path::Path};
use subcoin_node::Result;
use subcoin_node::direct::{
    RecoveryHeaders, Replay,
    deep::{DeepBatch, DeepPlan},
};
use subcoin_p2p::sync::HeaderLocator;

pub(super) fn open(dir: &Path, addr: SocketAddr, now: u64) -> Result<Replay> {
    with_source(addr, now, |read| Replay::recover_regtest(dir, now, read))
}

pub(super) fn fetch(addr: SocketAddr, now: u64, plan: DeepPlan) -> Result<DeepBatch> {
    with_source(addr, now, |read| plan.fetch(read))
}

fn with_source<T>(
    addr: SocketAddr,
    now: u64,
    consume: impl FnOnce(&mut dyn FnMut(u32, [u8; 32]) -> Result<Vec<u8>>) -> Result<T>,
) -> Result<T> {
    let mut headers = RecoveryHeaders::regtest()?;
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
            source = Some(Peer::connect(addr, 0, now, locator)?);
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
        Ok(body)
    })?;
    if let Some(mut peer) = source {
        peer.finish_block()?;
    }
    Ok(result)
}
