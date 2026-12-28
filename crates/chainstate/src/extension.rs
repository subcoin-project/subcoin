//! Pure `no_std` direct-extension validation binding raw block bytes to exact
//! typed reads on an immutable branch snapshot. Carries no persistence authority.

use crate::{Tip, add_work, lineage::Lineage};
use alloc::vec::Vec;
use subcoin_consensus::precheck::{Block, PrecheckError};
use subcoin_consensus::{
    Change, Coin, Hash, OutPoint, ancestry, engine::ScriptCrypto, flags::Network, native, readset,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub boot: u64,
    pub generation: u64,
    pub snapshot: u64,
    pub job: u64,
    pub now: u64,
}

impl Anchor {
    fn valid(self) -> bool {
        self.boot != 0 && self.generation != 0 && self.snapshot != 0 && self.job != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Coins,
    Mtp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId {
    anchor: Anchor,
    parent: Hash,
    network: Network,
    digest: Hash,
    step: Step,
}

impl RequestId {
    pub fn anchor(&self) -> Anchor {
        self.anchor
    }
    pub fn parent(&self) -> Hash {
        self.parent
    }
    pub fn network(&self) -> Network {
        self.network
    }
    pub fn digest(&self) -> Hash {
        self.digest
    }
    pub fn step(&self) -> Step {
        self.step
    }
}

#[derive(Debug)]
pub struct Probe<'a> {
    raw: &'a [u8],
    block: Block<'a>,
    parent: &'a Lineage,
    anchor: Anchor,
    digest: Hash,
    keys: Vec<OutPoint>,
}

#[derive(Debug)]
pub struct AwaitMtp<'a> {
    raw: &'a [u8],
    block: Block<'a>,
    parent: &'a Lineage,
    anchor: Anchor,
    digest: Hash,
    coins: Vec<(OutPoint, Option<Coin>)>,
    heights: Vec<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Extension {
    anchor: Anchor,
    parent: Tip,
    next: Lineage,
    digest: Hash,
    changes: Vec<Change>,
    overwrite: bool,
}

pub fn start<'a>(
    crypto: &impl ScriptCrypto,
    parent: &'a Lineage,
    anchor: Anchor,
    raw: &'a [u8],
) -> Result<Probe<'a>, PrecheckError> {
    if !anchor.valid() {
        return Err(PrecheckError::Unsupported("invalid-anchor"));
    }
    let ctx = parent.context(anchor.now);
    let block = Block::check(crypto, raw, ctx.network)?;
    let next = parent.advance(crypto, block.header(), anchor.now)?;
    if next.tip().hash != block.hash() {
        return Err(PrecheckError::Unsupported("header-hash-mismatch"));
    }
    ancestry::contextual_block(crypto, &block, &ctx)?;
    let keys = readset::keys(&block)?;
    let digest = crypto.sha256d(raw);
    Ok(Probe {
        raw,
        block,
        parent,
        anchor,
        digest,
        keys,
    })
}

impl<'a> Probe<'a> {
    pub fn id(&self) -> RequestId {
        req_id(self.anchor, self.parent, self.digest, Step::Coins)
    }
    pub fn keys(&self) -> &[OutPoint] {
        &self.keys
    }
    pub fn coins(
        self,
        reply_id: RequestId,
        coins: Vec<(OutPoint, Option<Coin>)>,
    ) -> Result<AwaitMtp<'a>, PrecheckError> {
        if reply_id != self.id() {
            return Err(PrecheckError::Deferred("request-id-mismatch"));
        }
        verify_keys(&self.keys, &coins, "coin-reply-mismatch")?;
        let ctx = self.parent.context(self.anchor.now);
        let heights = readset::required_mtps(&self.block, &ctx, &coins)?;
        Ok(AwaitMtp {
            raw: self.raw,
            block: self.block,
            parent: self.parent,
            anchor: self.anchor,
            digest: self.digest,
            coins,
            heights,
        })
    }
}

impl<'a> AwaitMtp<'a> {
    pub fn id(&self) -> RequestId {
        req_id(self.anchor, self.parent, self.digest, Step::Mtp)
    }
    pub fn heights(&self) -> &[u32] {
        &self.heights
    }
    pub fn complete(
        self,
        crypto: &(impl ScriptCrypto + Sync),
        reply_id: RequestId,
        mtps: Vec<(u32, u32)>,
    ) -> Result<Extension, PrecheckError> {
        if reply_id != self.id() {
            return Err(PrecheckError::Deferred("request-id-mismatch"));
        }
        verify_keys(&self.heights, &mtps, "mtp-reply-mismatch")?;
        if crypto.sha256d(self.raw) != self.digest {
            return Err(PrecheckError::Unsupported("digest-mismatch"));
        }
        let (parent, ctx) = (self.parent.tip(), self.parent.context(self.anchor.now));
        if ctx.parent_hash != parent.hash
            || ctx.parent_height != parent.height
            || self.block.prev_block() != parent.hash
        {
            return Err(PrecheckError::Unsupported("parent-context-mismatch"));
        }
        let view = readset::bind(&self.block, &ctx, self.coins, mtps)?;
        let tx = native::validate_checked(crypto, &self.block, &ctx, &view)?;
        let next = self
            .parent
            .advance(crypto, self.block.header(), self.anchor.now)?;
        let (ntip, nctx) = (next.tip(), next.context(self.anchor.now));
        if tx.hash != self.block.hash()
            || ntip.hash != tx.hash
            || parent.height.checked_add(1) != Some(ntip.height)
            || add_work(parent.work, tx.work) != Some(ntip.work)
            || nctx.network != ctx.network
            || nctx.parent_hash != ntip.hash
            || nctx.parent_height != ntip.height
        {
            return Err(PrecheckError::Unsupported("validation-mismatch"));
        }
        Ok(Extension {
            anchor: self.anchor,
            parent,
            next,
            digest: self.digest,
            changes: tx.changes,
            overwrite: tx.overwrite,
        })
    }
}

impl Extension {
    pub fn anchor(&self) -> Anchor {
        self.anchor
    }
    pub fn parent(&self) -> Tip {
        self.parent
    }
    pub fn next(&self) -> &Lineage {
        &self.next
    }
    pub fn digest(&self) -> Hash {
        self.digest
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn overwrite(&self) -> bool {
        self.overwrite
    }
    pub fn into_parts(self) -> (Lineage, Vec<Change>) {
        (self.next, self.changes)
    }
}

/// Result of pure cross-block direct-extension validation: valid prefix `Extension`s
/// plus the first failing block index and error (if any).
#[derive(Debug)]
pub struct BatchExtension {
    pub extensions: Vec<Extension>,
    pub failed: Option<(usize, PrecheckError)>,
}

/// Validates a contiguous slice of raw blocks directly extending `parent` using a
/// single cross-block parallel script verification pass (`native::validate_batch_checked`).
pub fn validate_batch<C: ScriptCrypto + Sync, V: native::UtxoView>(
    crypto: &C,
    parent: &Lineage,
    anchor: Anchor,
    raws: &[&[u8]],
    view: &V,
) -> Result<BatchExtension, PrecheckError> {
    if !anchor.valid() {
        return Err(PrecheckError::Unsupported("invalid-anchor"));
    }
    if raws.is_empty() {
        return Ok(BatchExtension {
            extensions: Vec::new(),
            failed: None,
        });
    }
    let network = parent.context(anchor.now).network;
    let mut prechecked: Vec<Result<(Block<'_>, Hash), PrecheckError>> =
        Vec::with_capacity(raws.len());
    for raw in raws {
        match Block::check(crypto, raw, network) {
            Ok(b) => prechecked.push(Ok((b, crypto.sha256d(raw)))),
            Err(e) => {
                prechecked.push(Err(e));
                break;
            }
        }
    }
    validate_batch_prechecked(crypto, parent, anchor, prechecked, view)
}

/// Pre-scanned direct-extension batch holding lineage metadata and view-free
/// script jobs so callers can release storage snapshots before script checks.
pub struct PreparedBatchExtension<'a> {
    anchor: Anchor,
    parsed: Vec<(Hash, Lineage, Lineage, Hash)>,
    precheck_fail: Option<(usize, PrecheckError)>,
    prepared: native::PreparedBatch<'a>,
}

/// Scans a prechecked batch against `view` without running scripts, returning
/// a view-free [`PreparedBatchExtension`] whose scripts can be verified after
/// releasing the read snapshot.
pub fn prepare_batch_prechecked<'a, C: ScriptCrypto, V: native::UtxoView>(
    crypto: &C,
    parent: &Lineage,
    anchor: Anchor,
    prechecked: &'a [Result<(Block<'a>, Hash), PrecheckError>],
    view: &V,
) -> Result<PreparedBatchExtension<'a>, PrecheckError> {
    if !anchor.valid() {
        return Err(PrecheckError::Unsupported("invalid-anchor"));
    }
    let mut parsed_meta: Vec<(Hash, Lineage, Lineage, Hash)> = Vec::with_capacity(prechecked.len());
    let mut batch_blocks: Vec<native::BatchBlock<'a>> = Vec::with_capacity(prechecked.len());
    let mut cur_lineage = parent.clone();
    let mut precheck_fail: Option<(usize, PrecheckError)> = None;

    for (idx, item) in prechecked.iter().enumerate() {
        let (block, digest) = match item {
            Ok((b, d)) => (b, *d),
            Err(e) => {
                precheck_fail = Some((idx, *e));
                break;
            }
        };
        let next = match cur_lineage.advance(crypto, block.header(), anchor.now) {
            Ok(n) => n,
            Err(e) => {
                precheck_fail = Some((idx, e));
                break;
            }
        };
        if next.tip().hash != block.hash() {
            precheck_fail = Some((idx, PrecheckError::Unsupported("header-hash-mismatch")));
            break;
        }
        let prev_lineage = cur_lineage;
        let ctx = prev_lineage.context(anchor.now);
        cur_lineage = next.clone();
        parsed_meta.push((block.hash(), prev_lineage, next, digest));
        batch_blocks.push(native::BatchBlock { block, ctx });
    }

    let prepared = native::prepare_batch_checked(crypto, &batch_blocks, view);
    Ok(PreparedBatchExtension {
        anchor,
        parsed: parsed_meta,
        precheck_fail,
        prepared,
    })
}

impl<'a> PreparedBatchExtension<'a> {
    pub fn verify_scripts<C: ScriptCrypto + Sync>(self, crypto: &C) -> BatchExtension {
        let validated = self.prepared.verify_scripts(crypto);
        let mut extensions = Vec::with_capacity(validated.transitions.len());
        for (idx, tx) in validated.transitions.into_iter().enumerate() {
            let (block_hash, prev_lineage, next, digest) = &self.parsed[idx];
            let parent_tip = prev_lineage.tip();
            let ctx = prev_lineage.context(self.anchor.now);
            let (ntip, nctx) = (next.tip(), next.context(self.anchor.now));
            if tx.hash != *block_hash
                || ntip.hash != tx.hash
                || parent_tip.height.checked_add(1) != Some(ntip.height)
                || add_work(parent_tip.work, tx.work) != Some(ntip.work)
                || nctx.network != ctx.network
                || nctx.parent_hash != ntip.hash
                || nctx.parent_height != ntip.height
            {
                return BatchExtension {
                    extensions,
                    failed: Some((idx, PrecheckError::Unsupported("validation-mismatch"))),
                };
            }
            extensions.push(Extension {
                anchor: self.anchor,
                parent: parent_tip,
                next: next.clone(),
                digest: *digest,
                changes: tx.changes,
                overwrite: tx.overwrite,
            });
        }

        let failed = validated.failed.or(self.precheck_fail);
        BatchExtension { extensions, failed }
    }
}

/// Validates a contiguous batch whose blocks were already `Block::check`-verified
/// (e.g. in parallel across worker threads) along with their raw `sha256d` digests.
pub fn validate_batch_prechecked<'a, C: ScriptCrypto + Sync, V: native::UtxoView>(
    crypto: &C,
    parent: &Lineage,
    anchor: Anchor,
    prechecked: Vec<Result<(Block<'a>, Hash), PrecheckError>>,
    view: &V,
) -> Result<BatchExtension, PrecheckError> {
    if !anchor.valid() {
        return Err(PrecheckError::Unsupported("invalid-anchor"));
    }
    if prechecked.is_empty() {
        return Ok(BatchExtension {
            extensions: Vec::new(),
            failed: None,
        });
    }
    let prepared = prepare_batch_prechecked(crypto, parent, anchor, &prechecked, view)?;
    Ok(prepared.verify_scripts(crypto))
}

fn req_id(anchor: Anchor, parent: &Lineage, digest: Hash, step: Step) -> RequestId {
    RequestId {
        anchor,
        parent: parent.tip().hash,
        network: parent.context(anchor.now).network,
        digest,
        step,
    }
}

fn verify_keys<K: Eq, V>(
    expected: &[K],
    got: &[(K, V)],
    err: &'static str,
) -> Result<(), PrecheckError> {
    if got.len() != expected.len() || expected.iter().zip(got).any(|(e, (g, _))| g != e) {
        return Err(PrecheckError::Deferred(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use subcoin_consensus::Crypto;

    const MERKLE: Hash = [
        0x3b, 0xa3, 0xed, 0xfd, 0x7a, 0x7b, 0x12, 0xb2, 0x7a, 0xc7, 0x2c, 0x3e, 0x67, 0x76, 0x8f,
        0x61, 0x7f, 0xc8, 0x1b, 0xc3, 0x88, 0x8a, 0x51, 0x32, 0x3a, 0x9f, 0xb8, 0xaa, 0x4b, 0x1e,
        0x5e, 0x4a,
    ];
    const GEN_HASH: Hash = [
        0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7,
        0x4f, 0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ];
    const PUBKEY: [u8; 65] = [
        0x04, 0x67, 0x8a, 0xfd, 0xb0, 0xfe, 0x55, 0x48, 0x27, 0x19, 0x67, 0xf1, 0xa6, 0x71, 0x30,
        0xb7, 0x10, 0x5c, 0xd6, 0xa8, 0x28, 0xe0, 0x39, 0x09, 0xa6, 0x79, 0x62, 0xe0, 0xea, 0x1f,
        0x61, 0xde, 0xb6, 0x49, 0xf6, 0xbc, 0x3f, 0x4c, 0xef, 0x38, 0xc4, 0xf3, 0x55, 0x04, 0xe5,
        0x1e, 0xc1, 0x12, 0xde, 0x5c, 0x38, 0x4d, 0xf7, 0xba, 0x0b, 0x8d, 0x57, 0x8a, 0x4c, 0x70,
        0x2b, 0x6b, 0xf1, 0x1d, 0x5f,
    ];

    struct Stub(u8);
    impl Crypto for Stub {
        fn sha256d(&self, m: &[u8]) -> Hash {
            if m.len() == 80 && m[4..36] == [0; 32] {
                return GEN_HASH;
            }
            if m.len() == 204 {
                return MERKLE;
            }
            if m.len() == 80 {
                let mut h = [0; 32];
                h[0] = 1;
                return h;
            }
            if m.len() == 63 {
                return [0x22; 32];
            }
            let mut h = [self.0; 32];
            for (i, &b) in m.iter().enumerate() {
                h[i & 31] ^= b;
            }
            h
        }
    }
    impl ScriptCrypto for Stub {
        fn sha256(&self, _: &[u8]) -> Hash {
            [0; 32]
        }
        fn sha1(&self, _: &[u8]) -> [u8; 20] {
            [0; 20]
        }
        fn ripemd160(&self, _: &[u8]) -> [u8; 20] {
            [0; 20]
        }
        fn verify_ecdsa(&self, _: Hash, _: &[u8; 64], _: &[u8]) -> bool {
            false
        }
        fn verify_schnorr(&self, _: Hash, _: &[u8; 64], _: &Hash) -> bool {
            false
        }
        fn check_tweak(&self, _: &Hash, _: Hash, _: &Hash, _: bool) -> bool {
            false
        }
    }

    fn fixture() -> (Lineage, Vec<u8>, Anchor) {
        let mut g = Vec::with_capacity(285);
        for s in [
            &[1, 0, 0, 0][..],
            &[0; 32],
            &MERKLE,
            &[
                0x29, 0xab, 0x5f, 0x49, 0xff, 0xff, 0, 0x1d, 0x1d, 0xac, 0x2b, 0x7c, 1, 1, 0, 0, 0,
                1,
            ],
            &[0; 32],
            &[
                0xff, 0xff, 0xff, 0xff, 0x4d, 4, 0xff, 0xff, 0, 0x1d, 1, 4, 0x45,
            ],
            b"The Times 03/Jan/2009 Chancellor on brink of second bailout for banks",
            &[
                0xff, 0xff, 0xff, 0xff, 1, 0, 0xf2, 5, 0x2a, 1, 0, 0, 0, 0x43, 0x41,
            ],
            &PUBKEY,
            &[0xac, 0, 0, 0, 0],
        ] {
            g.extend_from_slice(s);
        }
        let mut b = Vec::with_capacity(144);
        let (t, val) = (
            (0x495f_ab29u32 + 600).to_le_bytes(),
            5_000_000_000u64.to_le_bytes(),
        );
        for s in [
            &[1, 0, 0, 0][..],
            &GEN_HASH,
            &[0x22; 32],
            &t,
            &[0xff, 0xff, 0, 0x1d, 0, 0, 0, 0, 1, 1, 0, 0, 0, 1],
            &[0; 32],
            &[0xff, 0xff, 0xff, 0xff, 2, 1, 1, 0xff, 0xff, 0xff, 0xff, 1],
            &val,
            &[1, 0x51, 0, 0, 0, 0],
        ] {
            b.extend_from_slice(s);
        }
        (
            Lineage::genesis(&Stub(7), Network::Mainnet, &g).unwrap(),
            b,
            Anchor {
                boot: 1,
                generation: 2,
                snapshot: 3,
                job: 4,
                now: 0x495f_ab29 + 600,
            },
        )
    }

    #[test]
    fn direct_extension_and_rejection_vectors() {
        let (c, (parent, blk, a)) = (Stub(7), fixture());
        for bad in [
            Anchor { boot: 0, ..a },
            Anchor { generation: 0, ..a },
            Anchor { snapshot: 0, ..a },
            Anchor { job: 0, ..a },
        ] {
            assert_eq!(
                start(&c, &parent, bad, &blk).unwrap_err(),
                PrecheckError::Unsupported("invalid-anchor")
            );
        }
        let key = OutPoint {
            txid: [0x22; 32],
            vout: 0,
        };
        let p = start(&c, &parent, a, &blk).unwrap();
        let pid = p.id();
        assert_eq!(
            (
                pid.anchor(),
                pid.parent(),
                pid.network(),
                pid.step(),
                p.keys()
            ),
            (a, GEN_HASH, Network::Mainnet, Step::Coins, &[key][..])
        );
        let m = p.coins(pid, vec![(key, None)]).unwrap();
        let mid = m.id();
        assert_ne!(mid, pid);
        assert_eq!(
            (mid.step(), mid.digest(), m.heights()),
            (Step::Mtp, pid.digest(), &[][..])
        );
        let ext = m.complete(&c, mid, vec![]).unwrap();
        assert_eq!(
            (
                ext.anchor(),
                ext.parent(),
                ext.next().tip().height,
                ext.digest(),
                ext.changes().len(),
                ext.overwrite()
            ),
            (a, parent.tip(), 1, pid.digest(), 1, false)
        );
        let (next, changes) = ext.into_parts();
        assert_eq!((next.tip().height, changes.len()), (1, 1));
        assert_eq!(
            start(&c, &parent, a, &blk)
                .unwrap()
                .coins(mid, vec![(key, None)])
                .unwrap_err(),
            PrecheckError::Deferred("request-id-mismatch")
        );
        assert_eq!(
            start(&c, &parent, a, &blk)
                .unwrap()
                .coins(pid, vec![])
                .unwrap_err(),
            PrecheckError::Deferred("coin-reply-mismatch")
        );
        assert_eq!(
            start(&c, &parent, a, &blk)
                .unwrap()
                .coins(
                    pid,
                    vec![(
                        key,
                        Some(Coin {
                            sats: 1,
                            height: 1,
                            coinbase: false,
                            script: vec![0x51]
                        })
                    )]
                )
                .unwrap_err(),
            PrecheckError::Unsupported("invalid-coin-height")
        );
        assert_eq!(
            start(&c, &parent, a, &blk)
                .unwrap()
                .coins(pid, vec![(key, None)])
                .unwrap()
                .complete(&c, pid, vec![])
                .unwrap_err(),
            PrecheckError::Deferred("request-id-mismatch")
        );
        assert_eq!(
            start(&c, &parent, a, &blk)
                .unwrap()
                .coins(pid, vec![(key, None)])
                .unwrap()
                .complete(&c, mid, vec![(0, 0)])
                .unwrap_err(),
            PrecheckError::Deferred("mtp-reply-mismatch")
        );
        assert_eq!(
            start(&c, &parent, a, &blk)
                .unwrap()
                .coins(pid, vec![(key, None)])
                .unwrap()
                .complete(&Stub(9), mid, vec![])
                .unwrap_err(),
            PrecheckError::Unsupported("digest-mismatch")
        );
    }
}
