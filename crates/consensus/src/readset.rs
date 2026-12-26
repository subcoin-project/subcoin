//! Pure exact prefetch and checked read-set binding for native validation.
//!
//! Snapshot identity and read generation are verified externally. Callers
//! pass a prechecked [`Block`] so wire bytes are never decoded twice.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use crate::ancestry::Context;
use crate::flags::Network;
use crate::locks::{self, LockDeployment};
use crate::native::UtxoView;
use crate::precheck::{Block, PrecheckError};
use crate::wiretx::Tx;
use crate::{Coin, Error, OutPoint, bip30, money};

const OP_RETURN: u8 = 0x6a;
const MAX_SCRIPT_SIZE: usize = 10_000;

/// Checked exact parent UTXO and ancestor MTP snapshot for one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadSet {
    coins: Vec<(OutPoint, Option<Coin>)>,
    mtps: Vec<(u32, u32)>,
}

/// Returns sorted unique non-coinbase prevouts and all output outpoints
/// (including unspendable outputs for BIP30), derived only from `block`.
pub fn keys(block: &Block<'_>) -> Result<Vec<OutPoint>, PrecheckError> {
    if block.txs().is_empty() {
        return Err(PrecheckError::Invalid("bad-blk-length"));
    }
    let mut out = Vec::new();
    for (i, tx) in block.txs().iter().enumerate() {
        for idx in 0..tx.outputs.len() {
            let vout = u32::try_from(idx).map_err(|_| PrecheckError::Resource("vout-overflow"))?;
            out.push(OutPoint {
                txid: tx.txid,
                vout,
            });
        }
        if i > 0 {
            out.extend(tx.inputs.iter().map(|inp| inp.prev));
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// Verifies exact coin replies and returns sorted unique ancestor MTP heights
/// (`coin.height - 1`) required for active BIP68 relative time locks.
pub fn required_mtps(
    block: &Block<'_>,
    ctx: &Context,
    coins: &[(OutPoint, Option<Coin>)],
) -> Result<Vec<u32>, PrecheckError> {
    let height = ctx
        .parent_height
        .checked_add(1)
        .ok_or(PrecheckError::Resource("height-overflow"))?;
    if height > bip30::MAX_BLOCK_HEIGHT {
        return Err(PrecheckError::Resource("height-overflow"));
    }
    let expected = keys(block)?;
    verify_exact_keys(&expected, coins, "coin-reply-mismatch")?;
    for coin in coins.iter().filter_map(|(_, c)| c.as_ref()) {
        if coin.script.len() > MAX_SCRIPT_SIZE {
            return Err(PrecheckError::Unsupported("invalid-coin-script"));
        }
        if coin.height == 0 || coin.height > ctx.parent_height {
            return Err(PrecheckError::Unsupported("invalid-coin-height"));
        }
        if !money::in_money_range(coin.sats) {
            return Err(PrecheckError::Unsupported("invalid-coin-amount"));
        }
    }
    let Some((coinbase, rest)) = block.txs().split_first() else {
        return Err(PrecheckError::Invalid("bad-blk-length"));
    };
    let deployment = match ctx.network {
        Network::Mainnet => LockDeployment::Mainnet,
        Network::Regtest => LockDeployment::Regtest,
    };
    let mut touched = BTreeSet::new();
    record_spendable(&mut touched, coinbase)?;
    let mut mtps = Vec::new();
    for tx in rest {
        if locks::is_bip68_enforced(deployment, height, tx.version) {
            for inp in &tx.inputs {
                if locks::is_relative_lock_disabled(inp.sequence)
                    || !locks::is_relative_lock_time_based(inp.sequence)
                    || touched.contains(&inp.prev)
                {
                    continue;
                }
                let idx = coins
                    .binary_search_by_key(&inp.prev, |(k, _)| *k)
                    .map_err(|_| PrecheckError::Deferred("missing-coin"))?;
                if let Some(coin) = coins.get(idx).and_then(|(_, c)| c.as_ref()) {
                    mtps.push(
                        coin.height
                            .checked_sub(1)
                            .ok_or(PrecheckError::Unsupported("invalid-coin-height"))?,
                    );
                }
            }
        }
        touched.extend(tx.inputs.iter().map(|inp| inp.prev));
        record_spendable(&mut touched, tx)?;
    }
    mtps.sort_unstable();
    mtps.dedup();
    Ok(mtps)
}

/// Binds verified coin and ancestor MTP replies into an immutable [`ReadSet`].
pub fn bind(
    block: &Block<'_>,
    ctx: &Context,
    coins: Vec<(OutPoint, Option<Coin>)>,
    mtps: Vec<(u32, u32)>,
) -> Result<ReadSet, PrecheckError> {
    let required = required_mtps(block, ctx, &coins)?;
    verify_exact_keys(&required, &mtps, "mtp-reply-mismatch")?;
    Ok(ReadSet { coins, mtps })
}

impl UtxoView for ReadSet {
    fn coin(&self, key: &OutPoint) -> Result<Option<Coin>, Error> {
        self.coins
            .binary_search_by_key(key, |(k, _)| *k)
            .ok()
            .and_then(|i| self.coins.get(i))
            .map(|(_, c)| c.clone())
            .ok_or(Error::Deferred("missing-coin"))
    }
    fn mtp(&self, height: u32) -> Result<u32, Error> {
        self.mtps
            .binary_search_by_key(&height, |&(h, _)| h)
            .ok()
            .and_then(|i| self.mtps.get(i))
            .map(|&(_, m)| m)
            .ok_or(Error::Deferred("missing-mtp"))
    }
}

fn verify_exact_keys<K: Eq, V>(
    expected: &[K],
    got: &[(K, V)],
    err: &'static str,
) -> Result<(), PrecheckError> {
    if got.len() != expected.len() || expected.iter().zip(got).any(|(e, (g, _))| g != e) {
        return Err(PrecheckError::Deferred(err));
    }
    Ok(())
}

fn record_spendable(touched: &mut BTreeSet<OutPoint>, tx: &Tx<'_>) -> Result<(), PrecheckError> {
    for (idx, out) in tx.outputs.iter().enumerate() {
        if out.script.first() == Some(&OP_RETURN) || out.script.len() > MAX_SCRIPT_SIZE {
            continue;
        }
        let vout = u32::try_from(idx).map_err(|_| PrecheckError::Resource("vout-overflow"))?;
        touched.insert(OutPoint {
            txid: tx.txid,
            vout,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ScriptCrypto;
    use crate::locks::{
        SEQUENCE_LOCKTIME_DISABLE_FLAG as DIS, SEQUENCE_LOCKTIME_TYPE_FLAG as TIME,
    };
    use crate::{Crypto, Hash, MAX_MONEY, OP_TRUE, native::validate};
    use alloc::vec;

    struct TestCrypto;
    fn mix(d: &[u8]) -> Hash {
        let mut s = [
            0x6a09_e667_f3bc_c908u64,
            0xbb67_ae85_84ca_a73b,
            0x3c6e_f372_fe94_f82b,
            0xa54f_f53a_5f1d_36f1,
        ];
        for (i, &b) in d.iter().enumerate() {
            s[i & 3] = s[i & 3].wrapping_add(u64::from(b) + 1).rotate_left(13);
            s[(i + 1) & 3] ^= s[i & 3].wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        let mut out = [0u8; 32];
        for (i, w) in s.into_iter().enumerate() {
            let w = (w ^ (d.len() as u64)).wrapping_mul(0x94d0_49bb_1331_11eb);
            out[i * 8..(i + 1) * 8].copy_from_slice(&(w ^ (w >> 31)).to_le_bytes());
        }
        out
    }
    impl Crypto for TestCrypto {
        fn sha256d(&self, m: &[u8]) -> Hash {
            let mut h = mix(&mix(m));
            if m.len() == 80 {
                h[27..].fill(0);
            }
            h
        }
    }
    impl ScriptCrypto for TestCrypto {
        fn sha256(&self, d: &[u8]) -> Hash {
            mix(d)
        }
        fn sha1(&self, d: &[u8]) -> [u8; 20] {
            mix(d)[..20].try_into().unwrap_or([0; 20])
        }
        fn ripemd160(&self, d: &[u8]) -> [u8; 20] {
            mix(d)[..20].try_into().unwrap_or([0; 20])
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
    fn cs(b: &mut Vec<u8>, n: usize) {
        if n < 0xfd {
            b.push(n as u8);
        } else {
            b.push(0xfd);
            b.extend_from_slice(&(n as u16).to_le_bytes());
        }
    }
    fn enc_tx(ver: u32, ins: &[(OutPoint, &[u8], u32)], outs: &[(i64, &[u8])]) -> Vec<u8> {
        let mut b = Vec::from(ver.to_le_bytes());
        cs(&mut b, ins.len());
        for (p, sc, seq) in ins {
            b.extend_from_slice(&p.txid);
            b.extend_from_slice(&p.vout.to_le_bytes());
            cs(&mut b, sc.len());
            b.extend_from_slice(sc);
            b.extend_from_slice(&seq.to_le_bytes());
        }
        cs(&mut b, outs.len());
        for (v, sc) in outs {
            b.extend_from_slice(&v.to_le_bytes());
            cs(&mut b, sc.len());
            b.extend_from_slice(sc);
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }
    fn cb_tx(sig: &[u8], outs: &[(i64, &[u8])]) -> Vec<u8> {
        enc_tx(
            2,
            &[(
                OutPoint {
                    txid: [0; 32],
                    vout: u32::MAX,
                },
                sig,
                u32::MAX,
            )],
            outs,
        )
    }
    fn mk_block(ctx: &Context, txs: &[Vec<u8>]) -> Vec<u8> {
        let mut lvl: Vec<Hash> = txs.iter().map(|t| TestCrypto.sha256d(t)).collect();
        while lvl.len() > 1 {
            lvl = lvl
                .chunks(2)
                .map(|p| {
                    let mut c = [0u8; 64];
                    c[..32].copy_from_slice(&p[0]);
                    c[32..].copy_from_slice(p.get(1).unwrap_or(&p[0]));
                    TestCrypto.sha256d(&c)
                })
                .collect();
        }
        let mut h = [0u8; 80];
        h[..4].copy_from_slice(&4i32.to_le_bytes());
        h[4..36].copy_from_slice(&ctx.parent_hash);
        h[36..68].copy_from_slice(&lvl[0]);
        h[68..72].copy_from_slice(&(ctx.parent_mtp + 1).to_le_bytes());
        h[72..76].copy_from_slice(&ctx.parent_bits.to_le_bytes());
        let mut raw = Vec::from(h);
        cs(&mut raw, txs.len());
        for t in txs {
            raw.extend_from_slice(t);
        }
        raw
    }
    fn ctx_for(network: Network, parent_height: u32) -> Context {
        let parent_bits = match network {
            Network::Mainnet => 0x1d00_ffff,
            Network::Regtest => 0x207f_ffff,
        };
        Context {
            network,
            parent_hash: [0x11; 32],
            parent_height,
            parent_bits,
            parent_time: 1_000,
            parent_mtp: 1_000,
            epoch_first_time: None,
            bip34_ancestor: (parent_height >= 1).then_some([1; 32]),
            now: 1_100,
        }
    }
    fn op(b: u8) -> OutPoint {
        OutPoint {
            txid: [b; 32],
            vout: 0,
        }
    }
    fn coin(sats: u64, height: u32) -> Coin {
        Coin {
            sats,
            height,
            coinbase: false,
            script: vec![OP_TRUE],
        }
    }

    #[test]
    fn keys_and_native_validate_roundtrip() {
        let (ctx, ka, kc, kd, ke) = (
            ctx_for(Network::Regtest, 19),
            op(0xaa),
            op(0xcc),
            op(0xdd),
            op(0xee),
        );
        let over = vec![0x61; MAX_SCRIPT_SIZE + 1];
        let cb = cb_tx(
            &[1, 20],
            &[(5_000_000_000, &[OP_TRUE]), (0, &[OP_RETURN]), (0, &over)],
        );
        let tx1 = enc_tx(2, &[(ka, &[], TIME | 1)], &[(1_000, &[OP_TRUE])]);
        let kb = OutPoint {
            txid: TestCrypto.sha256d(&tx1),
            vout: 0,
        };
        let tx2 = enc_tx(
            2,
            &[
                (kb, &[], TIME),
                (kc, &[], TIME | 1),
                (kd, &[], DIS | TIME | 1),
                (ke, &[], 5),
            ],
            &[(3_000, &[OP_TRUE])],
        );
        let raw = mk_block(&ctx, &[cb.clone(), tx1, tx2]);
        let blk = Block::check(&TestCrypto, &raw, ctx.network).expect("block");
        let (ks, cb_id) = (keys(&blk).expect("keys"), TestCrypto.sha256d(&cb));
        assert!(
            ks.windows(2).all(|w| w[0] < w[1])
                && !ks.contains(&OutPoint {
                    txid: [0; 32],
                    vout: u32::MAX
                })
        );
        assert!(
            ks.contains(&OutPoint {
                txid: cb_id,
                vout: 1
            }) && ks.contains(&OutPoint {
                txid: cb_id,
                vout: 2
            }) && ks.contains(&kb)
        );
        let coins: Vec<_> = ks
            .iter()
            .map(|&k| {
                (
                    k,
                    if k == ka || k == kc {
                        Some(coin(1_000, 10))
                    } else if k == kd || k == ke {
                        Some(coin(1_000, 5))
                    } else {
                        None
                    },
                )
            })
            .collect();
        assert_eq!(required_mtps(&blk, &ctx, &coins), Ok(vec![9]));
        let rs = bind(&blk, &ctx, coins.clone(), vec![(9, 488)]).expect("bind");
        assert!(validate(&TestCrypto, &raw, &ctx, &rs).is_ok());
        assert_eq!(
            (rs.coin(&op(0xff)), rs.mtp(4)),
            (
                Err(Error::Deferred("missing-coin")),
                Err(Error::Deferred("missing-mtp"))
            )
        );
        assert_eq!(
            validate(
                &TestCrypto,
                &raw,
                &ctx,
                &bind(&blk, &ctx, coins.clone(), vec![(9, 489)]).expect("bind")
            ),
            Err(PrecheckError::Invalid("bad-txns-nonfinal"))
        );
        let mut b30 = coins;
        let idx = b30
            .binary_search_by_key(
                &OutPoint {
                    txid: cb_id,
                    vout: 1,
                },
                |(k, _)| *k,
            )
            .expect("cb vout 1");
        b30[idx].1 = Some(coin(1, 5));
        assert_eq!(
            validate(
                &TestCrypto,
                &raw,
                &ctx,
                &bind(&blk, &ctx, b30, vec![(9, 488)]).expect("bind")
            ),
            Err(PrecheckError::Invalid("bad-txns-BIP30"))
        );
        let none_coins: Vec<_> = ks.iter().map(|&k| (k, None)).collect();
        assert_eq!(required_mtps(&blk, &ctx, &none_coins), Ok(vec![]));
        assert_eq!(
            validate(
                &TestCrypto,
                &raw,
                &ctx,
                &bind(&blk, &ctx, none_coins, vec![]).expect("bind")
            ),
            Err(PrecheckError::Invalid("bad-txns-inputs-missingorspent"))
        );
    }

    #[test]
    fn rejects_bad_replies_corrupt_coins_and_csv_boundaries() {
        let (ctx, ka, kb) = (ctx_for(Network::Regtest, 19), op(0xaa), op(0xbb));
        let raw = mk_block(
            &ctx,
            &[
                cb_tx(&[1, 20], &[(5_000_000_000, &[OP_TRUE])]),
                enc_tx(
                    2,
                    &[(ka, &[], TIME | 1), (kb, &[], TIME | 1)],
                    &[(1_000, &[OP_TRUE])],
                ),
            ],
        );
        let blk = Block::check(&TestCrypto, &raw, ctx.network).expect("block");
        let coins: Vec<_> = keys(&blk)
            .expect("keys")
            .into_iter()
            .map(|k| {
                (
                    k,
                    if k == ka {
                        Some(coin(1_000, 10))
                    } else if k == kb {
                        Some(coin(1_000, 6))
                    } else {
                        None
                    },
                )
            })
            .collect();
        assert_eq!(required_mtps(&blk, &ctx, &coins), Ok(vec![5, 9]));
        let (mut dup, mut extra, mut rev) = (coins.clone(), coins.clone(), coins.clone());
        dup[1] = dup[0].clone();
        extra.push((op(0xff), None));
        rev.swap(0, 1);
        for bad in [&coins[1..], &dup[..], &extra[..], &rev[..]] {
            assert!(matches!(
                required_mtps(&blk, &ctx, bad),
                Err(PrecheckError::Deferred(_))
            ));
        }
        for bad_mtps in [
            vec![(5, 1)],
            vec![(5, 1), (5, 1)],
            vec![(4, 1), (5, 1), (9, 1)],
            vec![(9, 1), (5, 1)],
        ] {
            assert!(matches!(
                bind(&blk, &ctx, coins.clone(), bad_mtps),
                Err(PrecheckError::Deferred(_))
            ));
        }
        let pos = coins.binary_search_by_key(&ka, |(k, _)| *k).expect("ka");
        let mut edge = coins.clone();
        edge[pos].1 = Some(Coin {
            sats: MAX_MONEY,
            height: 19,
            coinbase: false,
            script: vec![0x61; MAX_SCRIPT_SIZE],
        });
        assert_eq!(required_mtps(&blk, &ctx, &edge), Ok(vec![5, 18]));
        for (bad, exp) in [
            (
                Coin {
                    script: vec![0x61; MAX_SCRIPT_SIZE + 1],
                    ..coin(1, 10)
                },
                "invalid-coin-script",
            ),
            (coin(1, 0), "invalid-coin-height"),
            (coin(1, 20), "invalid-coin-height"),
            (coin(MAX_MONEY + 1, 10), "invalid-coin-amount"),
        ] {
            let mut c = coins.clone();
            c[pos].1 = Some(bad);
            assert_eq!(
                required_mtps(&blk, &ctx, &c),
                Err(PrecheckError::Unsupported(exp))
            );
        }
        assert_eq!(
            required_mtps(
                &blk,
                &ctx_for(Network::Regtest, bip30::MAX_BLOCK_HEIGHT),
                &coins
            ),
            Err(PrecheckError::Resource("height-overflow"))
        );
        let run = |c: &Context, txs: &[Vec<u8>]| {
            let raw = mk_block(c, txs);
            let b = Block::check(&TestCrypto, &raw, c.network).expect("block");
            let cs: Vec<_> = keys(&b)
                .expect("keys")
                .into_iter()
                .map(|k| (k, (k == ka).then(|| coin(100, c.parent_height))))
                .collect();
            required_mtps(&b, c, &cs)
        };
        let (pre, at, rt2) = (
            ctx_for(Network::Mainnet, 419_326),
            ctx_for(Network::Mainnet, 419_327),
            ctx_for(Network::Regtest, 1),
        );
        let (cb_m, v1, v2) = (
            cb_tx(&[3, 0, 0x66, 6], &[(1, &[OP_TRUE])]),
            enc_tx(1, &[(ka, &[], TIME | 1)], &[(1, &[OP_TRUE])]),
            enc_tx(2, &[(ka, &[], TIME | 1)], &[(1, &[OP_TRUE])]),
        );
        assert_eq!(
            (
                run(&pre, &[cb_m.clone(), v2.clone()]),
                run(&at, &[cb_m.clone(), v1]),
                run(&at, &[cb_m.clone(), v2.clone()])
            ),
            (Ok(vec![]), Ok(vec![]), Ok(vec![419_326]))
        );
        assert_eq!(
            (
                run(&rt2, &[cb_tx(&[0x52, 0], &[(1, &[OP_TRUE])]), v2.clone()]),
                run(
                    &at,
                    &[
                        cb_m,
                        enc_tx(2, &[(ka, &[], u32::MAX)], &[(1, &[OP_TRUE])]),
                        v2
                    ]
                )
            ),
            (Ok(vec![0]), Ok(vec![]))
        );
    }
}
