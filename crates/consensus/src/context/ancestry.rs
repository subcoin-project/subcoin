//! Contextual header and block validation for pinned Bitcoin Core v31.0
//! mainnet and default regtest (no parameter overrides).
//!
//! Callers bootstrap genesis (height 0) separately, own header-index lookup
//! and missing/failed-parent deferral, and derive `Context` from a validated
//! parent on the same candidate branch with a host-sampled `now`.
//! `contextual_block` assumes `contextual_header` and `Block::check` already
//! succeeded for the same candidate block and parent. `bip34_ancestor` is
//! carried on `Context` for downstream `ConnectBlock`/BIP30 checks only.

use alloc::vec::Vec;

use crate::difficulty::{block_work, next_bits};
use crate::flags::Network;
use crate::locks::{self, LockCutoffError, LockDeployment, LockDomainError};
use crate::precheck::{Block, PrecheckError};
use crate::{Crypto, Error, Hash, target, timestamp};

const MAX_HEIGHT: u32 = i32::MAX as u32;

/// Validated parent ancestry and host clock sample for a candidate non-genesis block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Context {
    pub network: Network,
    pub parent_hash: Hash,
    pub parent_height: u32,
    pub parent_bits: u32,
    pub parent_time: u32,
    pub parent_mtp: u32,
    pub epoch_first_time: Option<u32>,
    pub bip34_ancestor: Option<Hash>,
    pub now: u64,
}

/// Validates a non-genesis 80-byte header against `ctx` and returns its per-block work.
///
/// Order matches Core v31.0 `CheckBlockHeader`, parent link, and `ContextualCheckBlockHeader`
/// (BIP94 timewarp is disabled on mainnet and default regtest). Future timestamps return
/// `Error::Deferred("time-too-new")` so callers never invalidate them permanently.
pub fn contextual_header(
    crypto: &impl Crypto,
    raw: &[u8; 80],
    ctx: &Context,
) -> Result<[u64; 4], Error> {
    let height = candidate_height(ctx.parent_height)?;
    let max_time = timestamp::max_time(ctx.now).ok_or(Error::Unsupported("host-time-overflow"))?;
    let version = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let time = u32::from_le_bytes([raw[68], raw[69], raw[70], raw[71]]);
    let bits = u32::from_le_bytes([raw[72], raw[73], raw[74], raw[75]]);
    let hash = crypto.sha256d(raw);

    if target::check_pow(&hash, bits, ctx.network.pow_limit()).is_err() {
        return Err(Error::Invalid("high-hash"));
    }
    if raw[4..36] != ctx.parent_hash[..] {
        return Err(Error::Invalid("bad-prevblk"));
    }

    let expected_bits = next_bits(
        ctx.network,
        ctx.parent_height,
        ctx.parent_bits,
        ctx.parent_time,
        ctx.epoch_first_time,
    )?;
    if bits != expected_bits {
        return Err(Error::Invalid("bad-diffbits"));
    }
    timestamp::check_time(time, ctx.parent_mtp, max_time).map_err(|e| match e {
        timestamp::TimeError::Old => Error::Invalid("time-too-old"),
        timestamp::TimeError::Future => Error::Deferred("time-too-new"),
    })?;

    if !crate::buried::valid_version(crate::buried::active(ctx.network, height), version) {
        return Err(Error::Invalid("bad-version"));
    }
    block_work(ctx.network, bits)
}

/// Validates contextual block rules after `contextual_header` and `Block::check`.
///
/// Order matches Core v31.0 `ContextualCheckBlock`: finality via `crate::locks`
/// (with CSV cutoff), BIP34 coinbase height prefix, witness commitment (`PrecheckError::Mutated`),
/// then total block weight (`PrecheckError::Invalid("bad-blk-weight")`).
pub fn contextual_block(
    crypto: &impl Crypto,
    block: &Block<'_>,
    ctx: &Context,
) -> Result<(), PrecheckError> {
    let height = candidate_height(ctx.parent_height)
        .map_err(|_| PrecheckError::Resource("height-overflow"))?;
    if block.prev_block() != ctx.parent_hash {
        return Err(PrecheckError::Invalid("bad-prevblk"));
    }

    let cutoff = locks::select_locktime_cutoff(
        lock_deployment(ctx.network),
        height,
        block.time(),
        Some(ctx.parent_mtp),
    )
    .map_err(map_cutoff_error)?;

    let mut sequences = Vec::new();
    for tx in block.txs() {
        if tx.inputs.is_empty() {
            return Err(PrecheckError::Invalid("bad-txns-vin-empty"));
        }
        if tx.inputs.len() > locks::MAX_FINAL_INPUTS {
            return Err(PrecheckError::Resource("tx-input-count-limit"));
        }
        sequences.clear();
        sequences.extend(tx.inputs.iter().map(|inp| inp.sequence));
        let is_final = locks::is_final_tx(tx.lock_time, height, cutoff, &sequences)
            .map_err(map_lock_domain_error)?;
        if !is_final {
            return Err(PrecheckError::Invalid("bad-txns-nonfinal"));
        }
    }

    let script = block
        .txs()
        .first()
        .and_then(|tx| tx.inputs.first())
        .map(|i| i.script);
    check_coinbase_height(ctx.network, height, script)?;
    block.check_witness_and_weight(crypto, crate::buried::active(ctx.network, height).segwit)
}

/// Accepts a candidate non-genesis height and its first coinbase input script.
pub fn check_coinbase_height(
    network: Network,
    height: u32,
    script: Option<&[u8]>,
) -> Result<(), PrecheckError> {
    if crate::buried::active(network, height).bip34 {
        let script = script.ok_or(PrecheckError::Invalid("bad-cb-missing"))?;
        let (prefix, len) = bip34_prefix(height);
        if !script.starts_with(&prefix[..len]) {
            return Err(PrecheckError::Invalid("bad-cb-height"));
        }
    }
    Ok(())
}

const fn lock_deployment(network: Network) -> LockDeployment {
    match network {
        Network::Mainnet => LockDeployment::Mainnet,
        Network::Regtest => LockDeployment::Regtest,
    }
}

fn candidate_height(parent_height: u32) -> Result<u32, Error> {
    let height = parent_height
        .checked_add(1)
        .ok_or(Error::Unsupported("height-overflow"))?;
    if height > MAX_HEIGHT {
        return Err(Error::Unsupported("height-overflow"));
    }
    Ok(height)
}

fn bip34_prefix(height: u32) -> ([u8; 5], usize) {
    let mut out = [0u8; 5];
    if height <= 16 {
        out[0] = 0x50u8.saturating_add(height as u8);
        return (out, 1);
    }
    let mut n = height;
    let mut len = 0usize;
    while n != 0 && len < 4 {
        out[1 + len] = (n & 0xff) as u8;
        n >>= 8;
        len += 1;
    }
    if len > 0 && (out[len] & 0x80) != 0 && len < 4 {
        out[1 + len] = 0x00;
        len += 1;
    }
    out[0] = len as u8;
    (out, 1 + len)
}

fn map_cutoff_error(err: LockCutoffError) -> PrecheckError {
    match err {
        LockCutoffError::InvalidHeight => PrecheckError::Resource("height-overflow"),
        LockCutoffError::MissingParentMtp => PrecheckError::Unsupported("missing-parent-mtp"),
    }
}

fn map_lock_domain_error(err: LockDomainError) -> PrecheckError {
    match err {
        LockDomainError::InvalidHeight => PrecheckError::Resource("height-overflow"),
        LockDomainError::InvalidInputCount => PrecheckError::Resource("tx-input-count-limit"),
        LockDomainError::InvalidCoinHeight => PrecheckError::Invalid("bad-coin-height"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestCrypto(Option<Hash>);
    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            if let Some(h) = self.0 {
                return h;
            }
            let mut h = [0u8; 32];
            let mut s = 0xcbf2_9ce4_8422_2325u64;
            for &b in msg {
                s = (s ^ u64::from(b)).wrapping_mul(0x1000_0000_01b3);
            }
            h[0..8].copy_from_slice(&s.to_le_bytes());
            h[8..16].copy_from_slice(&(msg.len() as u64).to_le_bytes());
            h
        }
    }

    fn hdr(ver: i32, prev: Hash, mrkl: Hash, time: u32, bits: u32) -> [u8; 80] {
        let mut out = [0u8; 80];
        out[0..4].copy_from_slice(&ver.to_le_bytes());
        out[4..36].copy_from_slice(&prev);
        out[36..68].copy_from_slice(&mrkl);
        out[68..72].copy_from_slice(&time.to_le_bytes());
        out[72..76].copy_from_slice(&bits.to_le_bytes());
        out
    }

    fn ctx_for(network: Network, parent_height: u32, parent_time: u32, parent_mtp: u32) -> Context {
        let bits = match network {
            Network::Mainnet => 0x1d00_ffff,
            Network::Regtest => 0x207f_ffff,
        };
        Context {
            network,
            parent_hash: [0x11; 32],
            parent_height,
            parent_bits: bits,
            parent_time,
            parent_mtp,
            epoch_first_time: None,
            bip34_ancestor: None,
            now: u64::from(parent_time),
        }
    }

    fn make_block(
        c: &TestCrypto,
        ctx: &Context,
        time: u32,
        cb: &[u8],
        seq: u32,
        lock: u32,
        witness: Option<Option<Hash>>,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(1);
        body.extend_from_slice(&[0u8; 32]);
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        body.push(cb.len() as u8);
        body.extend_from_slice(cb);
        body.extend_from_slice(&seq.to_le_bytes());
        let commit = witness.flatten();
        body.push(if commit.is_some() { 2 } else { 1 });
        body.extend_from_slice(&5_000_000_000i64.to_le_bytes());
        body.extend_from_slice(&[1, 0x51]);
        if let Some(h) = commit {
            body.extend_from_slice(&0i64.to_le_bytes());
            body.extend_from_slice(&[38, 0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed]);
            body.extend_from_slice(&h);
        }
        let mut stripped = Vec::from(2u32.to_le_bytes());
        stripped.extend_from_slice(&body);
        stripped.extend_from_slice(&lock.to_le_bytes());
        let mut raw = Vec::from(hdr(
            4,
            ctx.parent_hash,
            c.sha256d(&stripped),
            time,
            ctx.parent_bits,
        ));
        raw.push(1);
        if witness.is_some() {
            raw.extend_from_slice(&2u32.to_le_bytes());
            raw.extend_from_slice(&[0x00, 0x01]);
            raw.extend_from_slice(&body);
            raw.extend_from_slice(&[1, 32]);
            raw.extend_from_slice(&[0u8; 32]);
            raw.extend_from_slice(&lock.to_le_bytes());
        } else {
            raw.extend_from_slice(&stripped);
        }
        raw
    }

    #[test]
    fn header_pow_parent_diff_time_and_version_bounds() {
        let c = TestCrypto(None);
        let ctx = ctx_for(Network::Mainnet, 100, 1_000, 900);
        let ok = hdr(1, ctx.parent_hash, [0; 32], 1_000, ctx.parent_bits);
        assert_eq!(
            contextual_header(&TestCrypto(Some([0xff; 32])), &ok, &ctx),
            Err(Error::Invalid("high-hash"))
        );
        assert_eq!(
            contextual_header(
                &c,
                &hdr(1, [0x22; 32], [0; 32], 1_000, ctx.parent_bits),
                &ctx
            ),
            Err(Error::Invalid("bad-prevblk"))
        );
        assert_eq!(
            contextual_header(
                &c,
                &hdr(1, ctx.parent_hash, [0; 32], 1_000, 0x1d00_fffe),
                &ctx
            ),
            Err(Error::Invalid("bad-diffbits"))
        );
        assert_eq!(
            contextual_header(&c, &ok, &ctx),
            block_work(Network::Mainnet, ctx.parent_bits)
        );

        let mut boundary = ctx_for(Network::Mainnet, 2_015, 2_000_000, 1_999_000);
        assert!(matches!(
            contextual_header(
                &c,
                &hdr(
                    1,
                    boundary.parent_hash,
                    [0; 32],
                    2_000_000,
                    boundary.parent_bits
                ),
                &boundary
            ),
            Err(Error::Deferred(_))
        ));

        let rt = ctx_for(Network::Regtest, 0, 1_000, 1_000);
        assert_eq!(
            contextual_header(
                &c,
                &hdr(4, rt.parent_hash, [0; 32], 1_000, rt.parent_bits),
                &rt
            ),
            Err(Error::Invalid("time-too-old"))
        );
        assert!(
            contextual_header(
                &c,
                &hdr(4, rt.parent_hash, [0; 32], 1_001, rt.parent_bits),
                &rt
            )
            .is_ok()
        );
        assert!(
            contextual_header(
                &c,
                &hdr(4, rt.parent_hash, [0; 32], 8_200, rt.parent_bits),
                &rt
            )
            .is_ok()
        );
        assert_eq!(
            contextual_header(
                &c,
                &hdr(1, rt.parent_hash, [0; 32], 8_201, rt.parent_bits),
                &rt
            ),
            Err(Error::Deferred("time-too-new"))
        );
        let both = Context {
            parent_mtp: 9_000,
            ..rt
        };
        assert_eq!(
            contextual_header(
                &c,
                &hdr(4, both.parent_hash, [0; 32], 9_000, both.parent_bits),
                &both
            ),
            Err(Error::Invalid("time-too-old"))
        );
        assert_eq!(
            contextual_header(
                &c,
                &hdr(4, rt.parent_hash, [0; 32], 1_001, rt.parent_bits),
                &Context {
                    parent_height: MAX_HEIGHT,
                    ..rt
                }
            ),
            Err(Error::Unsupported("height-overflow"))
        );
        assert_eq!(
            contextual_header(
                &c,
                &hdr(4, rt.parent_hash, [0; 32], 1_001, rt.parent_bits),
                &Context {
                    now: (i64::MAX as u64) - timestamp::MAX_FUTURE_BLOCK_TIME + 1,
                    ..rt
                }
            ),
            Err(Error::Unsupported("host-time-overflow"))
        );

        for (net, h, ver, pass) in [
            (Network::Mainnet, 227_930, i32::MIN, true),
            (Network::Mainnet, 227_931, 1, false),
            (Network::Mainnet, 227_931, -1, false),
            (Network::Mainnet, 227_931, 2, true),
            (Network::Mainnet, 363_724, 2, true),
            (Network::Mainnet, 363_725, 2, false),
            (Network::Mainnet, 363_725, 3, true),
            (Network::Mainnet, 388_380, 3, true),
            (Network::Mainnet, 388_381, 3, false),
            (Network::Mainnet, 388_381, 4, true),
            (Network::Mainnet, 419_328, 4, true),
            (Network::Mainnet, 481_824, 4, true),
            (Network::Regtest, 1, 3, false),
            (Network::Regtest, 1, -1, false),
            (Network::Regtest, 1, 4, true),
        ] {
            boundary = ctx_for(net, h - 1, 2_000_000, 1_999_000);
            if h % 2_016 == 0 {
                boundary.epoch_first_time = Some(2_000_000 - 1_209_600);
            }
            let res = contextual_header(
                &c,
                &hdr(
                    ver,
                    boundary.parent_hash,
                    [0; 32],
                    2_000_000,
                    boundary.parent_bits,
                ),
                &boundary,
            );
            assert_eq!(res.is_ok(), pass);
            if !pass {
                assert_eq!(res, Err(Error::Invalid("bad-version")));
            }
        }
    }

    #[test]
    fn block_bip34_finality_csv_and_mutation() {
        let c = TestCrypto(None);
        for (h, exp) in [
            (1u32, &[0x51][..]),
            (16, &[0x60]),
            (17, &[1, 0x11]),
            (127, &[1, 0x7f]),
            (128, &[2, 0x80, 0]),
            (32_767, &[2, 0xff, 0x7f]),
            (32_768, &[3, 0, 0x80, 0]),
            (227_931, &[3, 0x5b, 0x7a, 3]),
            (8_388_607, &[3, 0xff, 0xff, 0x7f]),
            (8_388_608, &[4, 0, 0, 0x80, 0]),
            (MAX_HEIGHT, &[4, 0xff, 0xff, 0xff, 0x7f]),
        ] {
            let (p, n) = bip34_prefix(h);
            assert_eq!(&p[..n], exp);
        }

        let check =
            |ctx: &Context, t: u32, cb: &[u8], seq: u32, lock: u32, w: Option<Option<Hash>>| {
                let raw = make_block(&c, ctx, t, cb, seq, lock, w);
                let blk = Block::check(&c, &raw, ctx.network).unwrap();
                contextual_block(&c, &blk, ctx)
            };
        let rt1 = ctx_for(Network::Regtest, 0, 1_000, 900);
        assert_eq!(check(&rt1, 1_000, &[0x51, 0xaa], 0, 0, None), Ok(()));
        assert_eq!(
            check(&rt1, 1_000, &[1, 1], 0, 0, None),
            Err(PrecheckError::Invalid("bad-cb-height"))
        );
        let rt128 = ctx_for(Network::Regtest, 127, 1_000, 900);
        assert_eq!(
            check(&rt128, 1_000, &[2, 0x80], 0, 0, None),
            Err(PrecheckError::Invalid("bad-cb-height"))
        );
        assert_eq!(
            check(&rt128, 1_000, &[2, 0x80, 0, 0xff], 0, 0, None),
            Ok(())
        );

        let pre34 = ctx_for(Network::Mainnet, 227_929, 1_000, 900);
        assert_eq!(check(&pre34, 1_000, &[0, 0], 0, 0, None), Ok(()));
        let at34 = ctx_for(Network::Mainnet, 227_930, 1_000, 900);
        assert_eq!(
            check(&at34, 1_000, &[0, 0], 0, 0, None),
            Err(PrecheckError::Invalid("bad-cb-height"))
        );
        assert_eq!(check(&at34, 1_000, &[3, 0x5b, 0x7a, 3], 0, 0, None), Ok(()));

        let pre_csv = ctx_for(Network::Mainnet, 419_326, 500_000_200, 500_000_100);
        let (p1, n1) = bip34_prefix(419_327);
        assert_eq!(
            check(&pre_csv, 500_000_200, &p1[..n1], 0, 500_000_100, None),
            Ok(())
        );
        assert_eq!(
            check(&pre_csv, 500_000_200, &p1[..n1], 0, 500_000_200, None),
            Err(PrecheckError::Invalid("bad-txns-nonfinal"))
        );

        let at_csv = ctx_for(Network::Mainnet, 419_327, 500_000_200, 500_000_100);
        let (p2, n2) = bip34_prefix(419_328);
        assert_eq!(
            check(&at_csv, 500_000_200, &p2[..n2], 0, 500_000_100, None),
            Err(PrecheckError::Invalid("bad-txns-nonfinal"))
        );
        assert_eq!(
            check(&at_csv, 500_000_200, &p2[..n2], 0, 500_000_099, None),
            Ok(())
        );
        assert_eq!(
            check(&at_csv, 500_000_200, &p2[..n2], u32::MAX, 500_000_100, None),
            Ok(())
        );
        assert_eq!(
            check(&at_csv, 500_000_200, &p2[..n2], 0, 419_328, None),
            Err(PrecheckError::Invalid("bad-txns-nonfinal"))
        );
        assert_eq!(
            check(&at_csv, 500_000_200, &p2[..n2], 0, 419_327, None),
            Ok(())
        );

        let pre_sw = ctx_for(Network::Mainnet, 481_822, 2_000_000, 1_999_000);
        let (p3, n3) = bip34_prefix(481_823);
        assert_eq!(
            check(&pre_sw, 2_000_000, &p3[..n3], 0, 0, Some(None)),
            Err(PrecheckError::Mutated("unexpected-witness"))
        );

        let at_sw = ctx_for(Network::Mainnet, 481_823, 2_000_000, 1_999_000);
        let (p4, n4) = bip34_prefix(481_824);
        assert_eq!(
            check(&at_sw, 2_000_000, &p4[..n4], 0, 0, Some(Some([0xee; 32]))),
            Err(PrecheckError::Mutated("bad-witness-merkle-match"))
        );
        assert_eq!(
            check(
                &at_sw,
                2_000_000,
                &p4[..n4],
                0,
                0,
                Some(Some(c.sha256d(&[0u8; 64])))
            ),
            Ok(())
        );

        let raw = make_block(&c, &rt1, 1_000, &[0x51, 0xaa], 0, 0, None);
        let blk = Block::check(&c, &raw, Network::Regtest).unwrap();
        assert_eq!(
            contextual_block(
                &c,
                &blk,
                &Context {
                    parent_hash: [0x22; 32],
                    ..rt1
                }
            ),
            Err(PrecheckError::Invalid("bad-prevblk"))
        );
    }
}
