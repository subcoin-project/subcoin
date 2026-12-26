//! Single-use regtest block reads. Only the peer driver can authorize a socket write.
use crate::{Fault, Tip, append::Direct, lease, retention::RETAIN};
use alloc::vec::Vec;
use subcoin_consensus::{
    Crypto, Hash, compact,
    flags::Network,
    precheck::{Block, MAX_BLOCK_WIRE_BYTES},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub session: u64,
    pub request: u64,
    pub height: u32,
    pub hash: Hash,
    pub witness: bool,
}

pub struct SnapshotReply {
    pub boot: u64,
    pub id: u64,
    pub generation: u64,
    pub tip: Tip,
    pub floor: u32,
    pub query: Request,
    pub pinned_ms: u64,
    pub raw: Vec<u8>,
}

#[derive(Debug)]
pub struct Plan {
    boot: u64,
    id: u64,
    generation: u64,
    tip: Tip,
    floor: u32,
    query: Request,
}

impl Plan {
    pub(crate) fn issue(
        direct: &Direct,
        boot: u64,
        id: u64,
        floor: u32,
        query: Request,
    ) -> Result<Self, Fault> {
        let tip = direct.parent().tip();
        if query.session == 0 || query.request == 0 || id == 0 {
            return Err(Fault::Conflict);
        }
        if direct.parent().context(0).network != Network::Regtest
            || tip.height < RETAIN
            || query.height > tip.height
            || tip.height - query.height >= RETAIN
        {
            return Err(Fault::NoService);
        }
        // Storage floor is the highest pruned height, inclusive.
        if floor > tip.height - RETAIN || (query.height == tip.height) != (query.hash == tip.hash) {
            return Err(Fault::Corrupt);
        }
        Ok(Self {
            boot,
            id,
            generation: direct.generation(),
            tip,
            floor,
            query,
        })
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn tip(&self) -> Tip {
        self.tip
    }
    pub fn query(&self) -> Request {
        self.query
    }

    pub fn finish(
        self,
        crypto: &impl Crypto,
        authority: &Direct,
        reply: SnapshotReply,
        now_ms: u64,
    ) -> Result<Vec<u8>, Fault> {
        authority.verify_boot(self.boot)?;
        let current = authority.generation();
        match lease::authorize(lease::LeaseCheck {
            boot: self.boot,
            plan_id: self.id,
            pin_generation: self.generation,
            current_generation: current,
            reply_boot: reply.boot,
            reply_id: reply.id,
            reply_generation: reply.generation,
            lease_start_ms: reply.pinned_ms,
            now_ms,
            query_matches: reply.query == self.query && reply.floor == self.floor,
            rules_match: authority.parent().context(0).network == Network::Regtest,
            tip_matches: reply.tip == self.tip
                && (current != self.generation || authority.parent().tip() == self.tip),
        }) {
            lease::OK => (),
            lease::EXPIRED => return Err(Fault::Expired),
            lease::CONFLICT => return Err(Fault::Conflict),
            lease::STALE => return Err(Fault::Stale),
            _ => return Err(Fault::Corrupt),
        }
        let block = check_body(crypto, &reply.raw, self.query.hash)?;
        if self.query.witness || block.total_size() == block.stripped_size() {
            Ok(reply.raw)
        } else {
            strip_block(crypto, &reply.raw, &block)
        }
    }
}

/// Verify the stored witness commitment even for a legacy response.
pub fn check_body<'a>(crypto: &impl Crypto, raw: &'a [u8], hash: Hash) -> Result<Block<'a>, Fault> {
    if !(81..=MAX_BLOCK_WIRE_BYTES).contains(&raw.len()) {
        return Err(Fault::Corrupt);
    }
    let block = Block::check(crypto, raw, Network::Regtest).map_err(|_| Fault::Corrupt)?;
    if block.hash() != hash || block.total_size() != raw.len() {
        return Err(Fault::Corrupt);
    }
    block
        .check_witness_and_weight(crypto, true)
        .map_err(|_| Fault::Corrupt)?;
    Ok(block)
}

fn strip_block(crypto: &impl Crypto, raw: &[u8], block: &Block<'_>) -> Result<Vec<u8>, Fault> {
    let prefix = 80 + compact::encoded_len(block.txs().len() as u64);
    let (header, mut rest) = raw.split_at_checked(prefix).ok_or(Fault::Corrupt)?;
    let mut out = Vec::with_capacity(block.stripped_size());
    out.extend_from_slice(header);
    for tx in block.txs() {
        let (wire, tail) = rest.split_at_checked(tx.total).ok_or(Fault::Corrupt)?;
        rest = tail;
        if tx.total == tx.stripped {
            out.extend_from_slice(wire);
        } else {
            // BIP144. Skip marker and flag. Keep version, inputs, outputs and final lock time.
            let start = out.len();
            let body_end = tx.stripped.checked_sub(2).ok_or(Fault::Corrupt)?;
            out.extend_from_slice(wire.get(..4).ok_or(Fault::Corrupt)?);
            out.extend_from_slice(wire.get(6..body_end).ok_or(Fault::Corrupt)?);
            out.extend_from_slice(wire.last_chunk::<4>().ok_or(Fault::Corrupt)?);
            if crypto.sha256d(&out[start..]) != tx.txid {
                return Err(Fault::Corrupt);
            }
        }
    }
    if !rest.is_empty() || out.len() != block.stripped_size() {
        return Err(Fault::Corrupt);
    }
    Ok(out)
}
