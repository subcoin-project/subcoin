//! Bounded parallel downloads of one locally admitted header page.

use super::{
    BLOCK_TIMEOUT_SECS, BlockHash, BlockReceipt, CMD_NOTFOUND, Duration, HeaderAdmission,
    HeaderLocator, MSG_BLOCK, MSG_WITNESS_BLOCK, Network, OrderedBody, Peer, PeerError, Phase,
    ReleaseOutcome, SocketAddr, Target, ValidatedHeader, packets,
};
use std::collections::{BTreeMap, BTreeSet};
use std::thread;
use subcoin_p2p::session::{MAX_PROTOCOL_MESSAGE_LENGTH, MAX_SESSIONS};
use subcoin_p2p::sync::{InvVector, MAX_BODY_RESERVED_BYTES, MAX_INV_SZ, MIN_BLOCK_LEN};

// Reserve one full control frame per configured socket. The serving socket
// also retains a wire header and a decoded inventory while answering getdata.
const FRAME: usize = MAX_PROTOCOL_MESSAGE_LENGTH as usize;
const SERVE_OVERHEAD: usize =
    subcoin_p2p::inbound::HEADER_LEN + MAX_INV_SZ * size_of::<InvVector>();
const WINDOW: usize =
    (MAX_BODY_RESERVED_BYTES as usize - SERVE_OVERHEAD) / FRAME - MAX_SESSIONS as usize;
const _: () = assert!(
    WINDOW >= MAX_SESSIONS as usize
        && WINDOW <= subcoin_p2p::sync::MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize
);

type Batch = Vec<(OrderedBody, Vec<u8>)>;

#[derive(Debug, Clone, Default)]
pub(crate) struct DownloadOutcome {
    pub helper_successes: Vec<SocketAddr>,
    pub peer_failures: Vec<(SocketAddr, PeerError)>,
    pub failed_source: Option<(SocketAddr, PeerError)>,
}

fn push_unique(v: &mut Vec<SocketAddr>, addr: SocketAddr) {
    if !v.contains(&addr) {
        v.push(addr);
    }
}

fn record_peer_failure(result: &mut DownloadOutcome, addr: SocketAddr, err: PeerError) {
    result.helper_successes.retain(|a| *a != addr);
    if !result.peer_failures.iter().any(|(a, _)| *a == addr) {
        result.peer_failures.push((addr, err));
    }
}

impl Peer {
    /// Pass the admitted suffix returned by headers().
    /// The caller must consume or discard the payload before returning, even on failure.
    pub(crate) fn download(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        mut consume: impl FnMut(BlockHash, u32, Vec<u8>) -> Result<(), String>,
    ) -> Result<(), String> {
        let outcome = self.download_attributed(
            addrs,
            tip_height,
            now,
            targets,
            |_, hash, height, payload| consume(hash, height, payload),
        );
        match outcome.failed_source {
            Some((_, err)) => Err(err.to_string()),
            None => Ok(()),
        }
    }

    pub(crate) fn download_attributed(
        &mut self,
        addrs: &[SocketAddr],
        tip_height: u32,
        now: u64,
        targets: &[Target],
        mut consume: impl FnMut(SocketAddr, BlockHash, u32, Vec<u8>) -> Result<(), String>,
    ) -> DownloadOutcome {
        let network = self.network;
        let lead_addr = self.addr;
        let mut result = DownloadOutcome::default();
        let fail = |result: &mut DownloadOutcome, err: String| {
            result.failed_source = Some((lead_addr, PeerError::Transport(err)));
        };
        if let Err(e) = validate_addrs(addrs, network) {
            fail(&mut result, e);
            return result;
        }
        if !addrs.contains(&lead_addr) {
            fail(&mut result, "missing lead peer".into());
            return result;
        }
        if let Err(e) = self.ensure_ready() {
            fail(&mut result, e);
            return result;
        }
        if targets.len() > self.admitted.len() {
            fail(&mut result, "unadmitted targets".into());
            return result;
        }
        let headers: Vec<_> = targets
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        if !self.admitted.make_contiguous().ends_with(&headers) {
            fail(&mut result, "targets must be the admitted suffix".into());
            return result;
        }
        if let Err(e) = validate_targets(targets) {
            fail(&mut result, e);
            return result;
        }
        self.admitted.clear();
        if headers.is_empty() {
            return result;
        }
        let header_tip = targets.last().map(|t| t.2).unwrap_or(tip_height);
        self.scheduler.set_recent_header_tip(Some(header_tip));

        // The lead locator may already point past a full page.
        let mut parent = [0; 32];
        parent.copy_from_slice(&targets[0].0[4..36]);
        let start = match HeaderLocator::new(vec![parent]) {
            Ok(s) => s,
            Err(e) => {
                fail(&mut result, format!("page start: {e:?}"));
                return result;
            }
        };
        let ibd = self.ibd;
        let mut others = thread::scope(|scope| {
            let mut handles = Vec::new();
            for (index, &addr) in addrs.iter().filter(|&&a| a != self.addr).enumerate() {
                let locator = start.clone();
                handles.push((
                    addr,
                    scope.spawn(move || {
                        let mut peer = Self::connect_slot(
                            addr,
                            tip_height,
                            now,
                            locator,
                            network,
                            super::ConnectOpts {
                                slot: index + 1,
                                ibd,
                                learn_addrs: false,
                            },
                        )?;
                        peer.require_page(targets)?;
                        Ok::<_, PeerError>(peer)
                    }),
                ));
            }
            let mut peers = Vec::new();
            for (addr, h) in handles {
                match h.join() {
                    Ok(Ok(p)) => peers.push(p),
                    Ok(Err(e)) => record_peer_failure(&mut result, addr, e),
                    Err(_) => record_peer_failure(
                        &mut result,
                        addr,
                        PeerError::Transport("reader failed".into()),
                    ),
                }
            }
            peers
        });
        let mut peers: Vec<_> = std::iter::once(self).chain(&mut others).collect();
        for p in peers.iter_mut() {
            p.scheduler.set_recent_header_tip(Some(header_tip));
        }
        for wave in headers.chunks(WINDOW) {
            peers.retain(|p| p.scheduler.peer_phase(p.id) == Some(Phase::Ready));
            if peers.is_empty() {
                result.failed_source = Some((
                    lead_addr,
                    PeerError::Transport("no active peer sessions".into()),
                ));
                return result;
            }
            let count = peers.len().min(wave.len());
            let slices =
                (0..count).map(|i| &wave[i * wave.len() / count..(i + 1) * wave.len() / count]);
            let batches = thread::scope(|scope| {
                let jobs: Vec<_> = peers
                    .iter_mut()
                    .zip(slices.clone())
                    .map(|(peer, slice)| scope.spawn(move || peer.fetch_batch(slice)))
                    .collect();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .unwrap_or_else(|_| Err(PeerError::Transport("reader failed".into())))
                    })
                    .collect::<Vec<_>>()
            });
            let mut outcome = Ok(());
            let mut failed: Option<(SocketAddr, PeerError)> = None;
            for (index, (slice, mut batch)) in slices.zip(batches).enumerate() {
                let mut source = index;
                if let Err(e) = &batch {
                    record_peer_failure(&mut result, peers[source].addr, e.clone());
                }
                // Every retry retires one socket before reserving these slots again.
                while batch.is_err() && outcome.is_ok() {
                    if peers[source].ensure_ready().is_ok() {
                        peers[source].fail("reader failed");
                    }
                    let Some(slot) = peers
                        .iter()
                        .position(|p| p.scheduler.peer_phase(p.id) == Some(Phase::Ready))
                    else {
                        break;
                    };
                    source = slot;
                    batch = peers[source].fetch_batch(slice);
                    if let Err(e) = &batch {
                        record_peer_failure(&mut result, peers[source].addr, e.clone());
                    }
                }
                match batch {
                    Ok(items) => {
                        let src_addr = peers[source].addr;
                        if src_addr != lead_addr
                            && !result.peer_failures.iter().any(|(a, _)| *a == src_addr)
                        {
                            push_unique(&mut result.helper_successes, src_addr);
                        }
                        for (body, payload) in items {
                            if outcome.is_ok() {
                                let src = peers[source].addr;
                                let r = consume(src, body.hash, body.height, payload);
                                outcome = r;
                            } else {
                                drop(payload);
                            }
                            outcome = outcome.and(
                                peers[source]
                                    .release_ordered_body(body)
                                    .map_err(|e| e.to_string()),
                            );
                        }
                    }
                    Err(e) => {
                        if failed.is_none() {
                            failed = Some((peers[source].addr, e.clone()));
                        }
                        outcome = outcome.and(Err(e.to_string()));
                    }
                }
            }
            if outcome.is_err() {
                if result.failed_source.is_none() {
                    result.failed_source = failed;
                }
                return result;
            }
        }
        result
    }

    // Core may ignore getdata for unknown blocks. Require evidence for every
    // possible retry before assigning a socket to this page.
    fn require_page(&mut self, targets: &[Target]) -> Result<(), PeerError> {
        let deadline = self
            .request_deadline(self.headers_timeout)
            .map_err(PeerError::Transport)?;
        let frame = self.next_ready_frame_err(deadline, false)?;
        let mut matched = false;
        if let Some(action) = self.scheduler.on_headers_payload(
            self.id,
            self.session_id,
            self.elapsed_secs(),
            &frame.payload,
            |raw| {
                matched =
                    raw.len() >= targets.len() && raw.iter().zip(targets).all(|(h, t)| *h == t.0);
                HeaderAdmission::Deferred
            },
        ) {
            self.execute_action_err(action, deadline)?;
        }
        if !matched {
            return Err(PeerError::Refused(
                "peer does not advertise this page".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn fetch_batch(&mut self, headers: &[ValidatedHeader]) -> Result<Batch, PeerError> {
        let mut ordered = Vec::with_capacity(headers.len());
        let mut payloads = BTreeMap::new();
        let result = self.receive_batch(headers, &mut ordered, &mut payloads);
        if let Err(error) = result {
            drop(payloads);
            self.fail("body batch failed");
            // A disconnect returns pending work but does not drop out-of-order receipts.
            let mut cleanup = self
                .scheduler
                .replace_candidate_window(&[])
                .map(|_| ())
                .map_err(|e| PeerError::Transport(format!("cancel wave: {e:?}")));
            for body in ordered {
                cleanup = cleanup.and(self.release_ordered_body(body));
            }
            return cleanup.and(Err(error));
        }
        Ok(ordered
            .into_iter()
            .map(|body| {
                let bytes = payloads
                    .remove(&body.hash)
                    .expect("checked ordered payload");
                (body, bytes)
            })
            .collect())
    }

    fn receive_batch(
        &mut self,
        headers: &[ValidatedHeader],
        ordered: &mut Vec<OrderedBody>,
        payloads: &mut BTreeMap<BlockHash, Vec<u8>>,
    ) -> Result<(), PeerError> {
        let deadline = self
            .request_deadline(Duration::from_secs(BLOCK_TIMEOUT_SECS))
            .map_err(PeerError::Transport)?;
        self.drive_tick_err(deadline)?;
        self.scheduler
            .enqueue_validated_headers(headers)
            .map_err(|e| PeerError::Transport(format!("enqueue wave: {e:?}")))?;
        let actions = self
            .scheduler
            .schedule_blocks(self.elapsed_secs())
            .map_err(|e| PeerError::Transport(format!("schedule wave: {e:?}")))?;
        if self.scheduler.in_flight_target_count() != headers.len() {
            return Err(PeerError::Refused(
                "peer not eligible for witness block download".into(),
            ));
        }
        for action in actions {
            self.execute_action_err(action, deadline)?;
        }
        while payloads.len() < headers.len() {
            let frame = self.next_ready_frame_err(deadline, true)?;
            let now = self.elapsed_secs();
            if frame.command == CMD_NOTFOUND {
                let items = packets::decode_inv(&frame.payload)
                    .map_err(|e| PeerError::Misbehavior(format!("invalid notfound: {e:?}")))?;
                let matched_in_flight = items.iter().any(|v| {
                    matches!(v.inv_type, MSG_WITNESS_BLOCK | MSG_BLOCK)
                        && self
                            .scheduler
                            .lookup_block_reservation(
                                self.id,
                                self.session_id,
                                now,
                                v.hash,
                                MIN_BLOCK_LEN,
                            )
                            .is_some()
                });
                if matched_in_flight {
                    return Err(PeerError::Transport("block not found".into()));
                }
                continue;
            }
            let info = frame
                .block
                .ok_or_else(|| PeerError::Transport("missing block metadata".into()))?;
            let len = frame.payload.len() as u32;
            let BlockReceipt::Accepted { ordered_ready, .. } =
                self.scheduler
                    .on_block_received(self.id, self.session_id, now, info.hash, len)
            else {
                return Err(PeerError::Transport(
                    "block reservation expired or rejected".into(),
                ));
            };
            ordered.extend(ordered_ready);
            payloads.insert(info.hash, frame.payload);
        }
        if ordered.len() != headers.len()
            || ordered.iter().zip(headers).any(|(body, header)| {
                body.hash != header.hash
                    || body.height != header.height
                    || body.tokens.len() != 1
                    || payloads.get(&body.hash).map(Vec::len) != Some(body.actual_len as usize)
            })
        {
            return Err(PeerError::Misbehavior("ordered body mismatch".into()));
        }
        Ok(())
    }

    pub(super) fn release_ordered_body(&mut self, body: OrderedBody) -> Result<(), PeerError> {
        if body.tokens.len() != 1 {
            for token in body.tokens {
                let _ = self.scheduler.release_body(token, body.actual_len);
            }
            return Err(PeerError::Transport("unexpected token count".into()));
        }
        for token in body.tokens {
            if self.scheduler.release_body(token, body.actual_len)
                != ReleaseOutcome::Freed(body.actual_len)
            {
                return Err(PeerError::Transport("block release failed".into()));
            }
        }
        Ok(())
    }
}

fn validate_addrs(addrs: &[SocketAddr], network: Network) -> Result<(), String> {
    if addrs.is_empty() || addrs.len() > usize::from(MAX_SESSIONS) {
        return Err(format!("expected 1..={MAX_SESSIONS} peer addresses"));
    }
    let mut seen = BTreeSet::new();
    for &addr in addrs {
        if addr.port() == 0 || (network == Network::Regtest && !addr.ip().is_loopback()) {
            return Err("peer with nonzero port required".into());
        }
        if !seen.insert(addr) {
            return Err("duplicate peer address".into());
        }
    }
    Ok(())
}

fn validate_targets(targets: &[Target]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for &(_, hash, _) in targets {
        if !seen.insert(hash) {
            return Err("duplicate target hash".into());
        }
    }
    if targets
        .windows(2)
        .any(|pair| pair[0].2.checked_add(1) != Some(pair[1].2))
    {
        return Err("non-contiguous target heights".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_peer_failure_removes_prior_wave_success() {
        let mut outcome = DownloadOutcome::default();
        let helper: SocketAddr = "8.8.8.8:8333".parse().unwrap();
        let other: SocketAddr = "9.9.9.9:8333".parse().unwrap();
        push_unique(&mut outcome.helper_successes, helper);
        push_unique(&mut outcome.helper_successes, other);
        record_peer_failure(
            &mut outcome,
            helper,
            PeerError::Misbehavior("bad block".into()),
        );
        assert_eq!(outcome.helper_successes, vec![other]);
        assert_eq!(outcome.peer_failures.len(), 1);
        assert_eq!(outcome.peer_failures[0].0, helper);
        assert!(matches!(
            outcome.peer_failures[0].1,
            PeerError::Misbehavior(_)
        ));
    }
}
