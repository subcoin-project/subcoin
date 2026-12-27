//! Bounded parallel downloads of one locally admitted header page.

use super::{
    BLOCK_TIMEOUT_SECS, BlockHash, BlockReceipt, CMD_NOTFOUND, Duration, HeaderAdmission,
    HeaderLocator, MSG_BLOCK, MSG_WITNESS_BLOCK, Network, OrderedBody, Peer, Phase, ReleaseOutcome,
    SocketAddr, Target, ValidatedHeader, packets,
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
        let network = self.network;
        validate_addrs(addrs, network)?;
        if !addrs.contains(&self.addr) {
            return Err("missing lead peer".into());
        }
        self.ensure_ready()?;
        if targets.len() > self.admitted.len() {
            return Err("unadmitted targets".into());
        }
        let headers: Vec<_> = targets
            .iter()
            .map(|&(_, hash, height)| ValidatedHeader { height, hash })
            .collect();
        if !self.admitted.make_contiguous().ends_with(&headers) {
            return Err("targets must be the admitted suffix".into());
        }
        validate_targets(targets)?;
        self.admitted.clear();
        if headers.is_empty() {
            return Ok(());
        }

        // The lead locator may already point past a full page.
        let mut parent = [0; 32];
        parent.copy_from_slice(&targets[0].0[4..36]);
        let start = HeaderLocator::new(vec![parent]).map_err(|e| format!("page start: {e:?}"))?;
        let mut others = thread::scope(|scope| {
            let mut handles = Vec::new();
            for (index, &addr) in addrs.iter().filter(|&&a| a != self.addr).enumerate() {
                let locator = start.clone();
                handles.push(scope.spawn(move || {
                    let mut peer =
                        Self::connect_slot(addr, tip_height, now, locator, network, index + 1)?;
                    peer.require_page(targets)?;
                    Ok::<_, String>(peer)
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok()?.ok())
                .collect::<Vec<_>>()
        });
        let mut peers: Vec<_> = std::iter::once(self).chain(&mut others).collect();
        for wave in headers.chunks(WINDOW) {
            peers.retain(|p| p.scheduler.peer_phase(p.id) == Some(Phase::Ready));
            if peers.is_empty() {
                return Err("no active peer sessions".into());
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
                    .map(|job| job.join().unwrap_or_else(|_| Err("reader failed".into())))
                    .collect::<Vec<_>>()
            });
            let mut outcome = Ok(());
            for (index, (slice, mut batch)) in slices.zip(batches).enumerate() {
                let mut source = index;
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
                }
                match batch {
                    Ok(items) => {
                        for (body, payload) in items {
                            if outcome.is_ok() {
                                outcome = consume(body.hash, body.height, payload);
                            } else {
                                drop(payload);
                            }
                            outcome = outcome.and(peers[source].release_ordered_body(body));
                        }
                    }
                    Err(e) => outcome = outcome.and(Err(e)),
                }
            }
            outcome?;
        }
        Ok(())
    }

    // Core may ignore getdata for unknown blocks. Require evidence for every
    // possible retry before assigning a socket to this page.
    fn require_page(&mut self, targets: &[Target]) -> Result<(), String> {
        let deadline = self.request_deadline(self.headers_timeout)?;
        let frame = self.next_ready_frame(deadline, false)?;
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
            self.execute_action(action, deadline)?;
        }
        if !matched {
            return Err("peer does not advertise this page".into());
        }
        Ok(())
    }

    pub(super) fn fetch_batch(&mut self, headers: &[ValidatedHeader]) -> Result<Batch, String> {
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
                .map_err(|e| format!("cancel wave: {e:?}"));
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
    ) -> Result<(), String> {
        let deadline = self.request_deadline(Duration::from_secs(BLOCK_TIMEOUT_SECS))?;
        self.drive_tick(deadline)?;
        self.scheduler
            .enqueue_validated_headers(headers)
            .map_err(|e| format!("enqueue wave: {e:?}"))?;
        let actions = self
            .scheduler
            .schedule_blocks(self.elapsed_secs())
            .map_err(|e| format!("schedule wave: {e:?}"))?;
        if self.scheduler.in_flight_target_count() != headers.len() {
            return Err("peer not eligible for witness block download".into());
        }
        for action in actions {
            self.execute_action(action, deadline)?;
        }
        while payloads.len() < headers.len() {
            let frame = self.next_ready_frame(deadline, true)?;
            let now = self.elapsed_secs();
            if frame.command == CMD_NOTFOUND {
                let items = packets::decode_inv(&frame.payload)
                    .map_err(|e| format!("invalid notfound: {e:?}"))?;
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
                    return Err("block not found".into());
                }
                continue;
            }
            let info = frame.block.ok_or("missing block metadata")?;
            let len = frame.payload.len() as u32;
            let BlockReceipt::Accepted { ordered_ready, .. } =
                self.scheduler
                    .on_block_received(self.id, self.session_id, now, info.hash, len)
            else {
                return Err("block reservation expired or rejected".into());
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
            return Err("ordered body mismatch".into());
        }
        Ok(())
    }

    pub(super) fn release_ordered_body(&mut self, body: OrderedBody) -> Result<(), String> {
        if body.tokens.len() != 1 {
            for token in body.tokens {
                let _ = self.scheduler.release_body(token, body.actual_len);
            }
            return Err("unexpected token count".into());
        }
        for token in body.tokens {
            if self.scheduler.release_body(token, body.actual_len)
                != ReleaseOutcome::Freed(body.actual_len)
            {
                return Err("block release failed".into());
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
