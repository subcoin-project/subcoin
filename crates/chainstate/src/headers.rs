//! Pure `no_std` validation of a single contiguous untrusted header response
//! anchored to a known validated parent [`Lineage`].
//!
//! Validates header-only proof-of-work and ancestry rules without networking,
//! storage, or block-body checks. A validated [`Batch`] never equates best
//! headers with the active chain and never dispatches activation.

use alloc::vec::Vec;
use subcoin_consensus::precheck::PrecheckError;
use subcoin_consensus::{Crypto, Hash};

use crate::Tip;
use crate::lineage::Lineage;

/// Pinned Bitcoin Core v31.0 maximum headers per response message.
pub const MAX_HEADERS: usize = 2_000;

/// Validated contiguous header batch anchored to a known parent hash.
///
/// Stores only the final tip [`Lineage`] and ordered [`Tip`] summaries, never
/// per-height `Lineage` copies, and grants no active-chain or persistence
/// authority.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    parent: Hash,
    tip: Lineage,
    tips: Vec<Tip>,
}

impl Batch {
    pub fn parent(&self) -> Hash {
        self.parent
    }

    pub fn tip(&self) -> Tip {
        self.tip.tip()
    }

    pub fn lineage(&self) -> &Lineage {
        &self.tip
    }

    pub fn into_lineage(self) -> Lineage {
        self.tip
    }

    pub fn tips(&self) -> &[Tip] {
        &self.tips
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchError {
    Empty,
    Oversize,
    UnknownParent(Hash),
    Unavailable,
    Header { index: usize, error: PrecheckError },
}

/// A batch has no effect until every header has passed its ancestry checks.
pub fn check(
    crypto: &impl Crypto,
    parent: &Lineage,
    now: u64,
    headers: &[[u8; 80]],
) -> Result<Batch, BatchError> {
    let first = headers.first().ok_or(BatchError::Empty)?;
    if headers.len() > MAX_HEADERS {
        return Err(BatchError::Oversize);
    }
    let parent_hash = parent.tip().hash;
    if first[4..36] != parent_hash {
        let mut hash = [0; 32];
        hash.copy_from_slice(&first[4..36]);
        return Err(BatchError::UnknownParent(hash));
    }
    let mut tips = Vec::new();
    tips.try_reserve_exact(headers.len())
        .map_err(|_| BatchError::Unavailable)?;
    let mut cur = parent.clone();
    for (index, header) in headers.iter().enumerate() {
        cur = cur
            .advance(crypto, header, now)
            .map_err(|error| BatchError::Header { index, error })?;
        tips.push(cur.tip());
    }
    Ok(Batch {
        parent: parent_hash,
        tip: cur,
        tips,
    })
}
