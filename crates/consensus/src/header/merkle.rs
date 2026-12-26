#[path = "merkle_plan.rs"]
mod merkle_plan;

use alloc::vec::Vec;

use crate::wiretx::Tx;
use crate::{Crypto, Error, Hash};
use merkle_plan::{
    MIN_WITNESS_COMMITMENT_LEN as MIN_COMMITMENT_LEN, WITNESS_COMMITMENT_PREFIX_LEN,
};

const MERKLE_ROOT_OFFSET: usize = 36;
const MERKLE_ROOT_END: usize = 68;
#[cfg(test)]
const WITNESS_PREFIX: [u8; 6] = [0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed];

fn hash_pair(crypto: &impl Crypto, left: &Hash, right: &Hash) -> Hash {
    let mut buf = [0u8; 64];
    buf[..32].copy_from_slice(left);
    buf[32..].copy_from_slice(right);
    crypto.sha256d(&buf)
}

fn compute_merkle_root(
    crypto: &impl Crypto,
    mut hashes: Vec<Hash>,
    detect_mutation: bool,
) -> Result<(Hash, bool), Error> {
    let mut mutated = false;
    for _ in 0..usize::BITS {
        let len = hashes.len();
        let Some(next_len) = merkle_plan::next_level_len(len) else {
            break;
        };
        for pair in 0..next_len {
            let plan = merkle_plan::plan_pair(len, pair).ok_or(Error::Invalid("merkle level"))?;
            let left = hashes[plan.left_idx];
            let right = hashes[plan.right_idx];
            mutated |= merkle_plan::pair_sets_mutation(plan, detect_mutation, left == right);
            hashes[plan.write_idx] = hash_pair(crypto, &left, &right);
        }
        hashes.truncate(next_len);
    }
    Ok((hashes.first().copied().unwrap_or([0u8; 32]), mutated))
}

/// Verifies the header merkle root and rejects CVE-2012-2459 duplicate pairs.
pub fn check_merkle(crypto: &impl Crypto, header: &[u8; 80], txs: &[Tx<'_>]) -> Result<(), Error> {
    let expected = &header[MERKLE_ROOT_OFFSET..MERKLE_ROOT_END];
    check_txids(crypto, expected, txs.iter().map(|tx| tx.txid).collect())
}

/// Check the merkle root first, even if the supplied list is empty.
pub fn check_txids(crypto: &impl Crypto, expected: &[u8], leaves: Vec<Hash>) -> Result<(), Error> {
    let (root, mutated) = compute_merkle_root(crypto, leaves, true)?;
    if root.as_slice() != expected {
        return Err(Error::Invalid("bad-txnmrklroot"));
    }
    if mutated {
        return Err(Error::Invalid("bad-txns-duplicate"));
    }
    Ok(())
}

/// Verifies the SegWit witness commitment and coinbase witness reserved value.
pub fn check_witness(crypto: &impl Crypto, txs: &[Tx<'_>], active: bool) -> Result<(), Error> {
    let Some(coinbase) = txs.first() else {
        return Ok(());
    };
    let nonce = match coinbase.inputs.first().map(|i| i.witness.as_slice()) {
        Some([item]) => (*item).try_into().ok(),
        _ => None,
    };
    check_commitment(
        crypto,
        active,
        coinbase.outputs.iter().map(|out| out.script),
        || {
            txs.iter()
                .any(|tx| tx.inputs.iter().any(|i| !i.witness.is_empty()))
        },
        nonce,
        || {
            let mut leaves = Vec::with_capacity(txs.len());
            leaves.push([0; 32]);
            leaves.extend(txs.iter().skip(1).map(|tx| tx.wtxid));
            compute_merkle_root(crypto, leaves, false).map(|(root, _)| root)
        },
    )
    .map(|_| ())
}

/// Returns the last matching output. Compute the root only after checking the nonce.
pub fn check_commitment<'a>(
    crypto: &impl Crypto,
    active: bool,
    scripts: impl DoubleEndedIterator<Item = &'a [u8]> + ExactSizeIterator,
    has_witness: impl FnOnce() -> bool,
    nonce: Option<&Hash>,
    witness_root: impl FnOnce() -> Result<Hash, Error>,
) -> Result<Option<usize>, Error> {
    let commitment = if active {
        scripts
            .enumerate()
            .rev()
            .find(|(_, script)| merkle_plan::is_witness_commitment_script(script))
    } else {
        None
    };
    let Some((index, script)) = commitment else {
        return if has_witness() {
            Err(Error::Invalid("unexpected-witness"))
        } else {
            Ok(None)
        };
    };
    let nonce = nonce.ok_or(Error::Invalid("bad-witness-nonce-size"))?;
    let expected = &script[WITNESS_COMMITMENT_PREFIX_LEN..MIN_COMMITMENT_LEN];
    if hash_pair(crypto, &witness_root()?, nonce).as_slice() != expected {
        return Err(Error::Invalid("bad-witness-merkle-match"));
    }
    Ok(Some(index))
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::OutPoint;
    use crate::wiretx::{TxIn, TxOut};

    struct TestCrypto;

    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            let mut out = [0u8; 32];
            for lane in 0..4usize {
                let mut h = 0xcbf2_9ce4_8422_2325u64
                    .wrapping_add((lane as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                    ^ (msg.len() as u64);
                for &b in msg {
                    h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3).rotate_left(7);
                }
                out[lane * 8..(lane + 1) * 8].copy_from_slice(&h.to_le_bytes());
            }
            out
        }
    }

    fn mk_tx<'a>(txid: u8, wtxid: u8, witness: Vec<&'a [u8]>, outputs: Vec<TxOut<'a>>) -> Tx<'a> {
        Tx {
            version: 1,
            inputs: vec![TxIn {
                prev: OutPoint {
                    txid: [0; 32],
                    vout: 0,
                },
                script: &[],
                sequence: 0xffff_ffff,
                witness,
            }],
            outputs,
            lock_time: 0,
            txid: [txid; 32],
            wtxid: [wtxid; 32],
            stripped: 0,
            total: 0,
        }
    }

    fn mk_header(root: Hash) -> [u8; 80] {
        let mut h = [0u8; 80];
        h[MERKLE_ROOT_OFFSET..MERKLE_ROOT_END].copy_from_slice(&root);
        h
    }

    fn mk_commit(commit: Hash, extra: &[u8]) -> Vec<u8> {
        let mut s = Vec::with_capacity(MIN_COMMITMENT_LEN + extra.len());
        s.extend_from_slice(&WITNESS_PREFIX);
        s.extend_from_slice(&commit);
        s.extend_from_slice(extra);
        s
    }

    #[test]
    fn odd_tree_and_root_mismatch() {
        let c = TestCrypto;
        let txs = vec![
            mk_tx(1, 1, vec![], vec![]),
            mk_tx(2, 2, vec![], vec![]),
            mk_tx(3, 3, vec![], vec![]),
        ];
        let h01 = hash_pair(&c, &[1; 32], &[2; 32]);
        let h22 = hash_pair(&c, &[3; 32], &[3; 32]);
        let root = hash_pair(&c, &h01, &h22);
        assert_eq!(check_merkle(&c, &mk_header(root), &txs), Ok(()));
        let mut bad = mk_header(root);
        bad[MERKLE_ROOT_OFFSET] ^= 1;
        assert_eq!(
            check_merkle(&c, &bad, &txs),
            Err(Error::Invalid("bad-txnmrklroot"))
        );
        assert_eq!(check_merkle(&c, &mk_header([0; 32]), &[]), Ok(()));
        assert_eq!(
            check_merkle(&c, &mk_header([1; 32]), &[]),
            Err(Error::Invalid("bad-txnmrklroot"))
        );
    }

    #[test]
    fn duplicate_pair_and_cve_2012_2459() {
        let c = TestCrypto;
        let dup = vec![mk_tx(7, 7, vec![], vec![]), mk_tx(7, 7, vec![], vec![])];
        let dup_root = hash_pair(&c, &[7; 32], &[7; 32]);
        assert_eq!(
            check_merkle(&c, &mk_header(dup_root), &dup),
            Err(Error::Invalid("bad-txns-duplicate"))
        );
        assert_eq!(
            check_merkle(&c, &mk_header([0; 32]), &dup),
            Err(Error::Invalid("bad-txnmrklroot"))
        );

        let six: Vec<Tx<'_>> = (1..=6).map(|b| mk_tx(b, b, vec![], vec![])).collect();
        let (root6, mut6) =
            compute_merkle_root(&c, six.iter().map(|t| t.txid).collect(), true).unwrap();
        assert!(!mut6);
        let mut eight: Vec<Tx<'_>> = (1..=6).map(|b| mk_tx(b, b, vec![], vec![])).collect();
        eight.push(mk_tx(5, 5, vec![], vec![]));
        eight.push(mk_tx(6, 6, vec![], vec![]));
        assert_eq!(check_merkle(&c, &mk_header(root6), &six), Ok(()));
        assert_eq!(
            check_merkle(&c, &mk_header(root6), &eight),
            Err(Error::Invalid("bad-txns-duplicate"))
        );

        let odd_non_sibling = vec![
            mk_tx(1, 1, vec![], vec![]),
            mk_tx(2, 2, vec![], vec![]),
            mk_tx(2, 2, vec![], vec![]),
        ];
        let (odd_root, _) =
            compute_merkle_root(&c, odd_non_sibling.iter().map(|t| t.txid).collect(), false)
                .unwrap();
        assert_eq!(
            check_merkle(&c, &mk_header(odd_root), &odd_non_sibling),
            Ok(())
        );
    }

    #[test]
    fn overridden_commitment_and_trailing_bytes() {
        let c = TestCrypto;
        let nonce = [0x42u8; 32];
        let wroot = hash_pair(&c, &[0; 32], &[0x22; 32]);
        let valid = mk_commit(hash_pair(&c, &wroot, &nonce), &[0xde, 0xad]);
        let bogus = mk_commit([0x99; 32], &[]);
        let short = &bogus[..MIN_COMMITMENT_LEN - 1];

        let cb_ok = mk_tx(
            0x11,
            0xee,
            vec![&nonce],
            vec![
                TxOut {
                    value: 0,
                    script: &bogus,
                },
                TxOut {
                    value: 0,
                    script: &valid,
                },
                TxOut {
                    value: 0,
                    script: short,
                },
            ],
        );
        let tx1 = mk_tx(0x21, 0x22, vec![&[1, 2]], vec![]);
        assert_eq!(check_witness(&c, &[cb_ok, tx1.clone()], true), Ok(()));

        let cb_overridden = mk_tx(
            0x11,
            0xee,
            vec![&nonce],
            vec![
                TxOut {
                    value: 0,
                    script: &valid,
                },
                TxOut {
                    value: 0,
                    script: &bogus,
                },
            ],
        );
        assert_eq!(
            check_witness(&c, &[cb_overridden, tx1], true),
            Err(Error::Invalid("bad-witness-merkle-match"))
        );
    }

    #[test]
    fn bad_nonce_and_preactivation() {
        let c = TestCrypto;
        let nonce = [0x55u8; 32];
        let commit = mk_commit(hash_pair(&c, &[0; 32], &nonce), &[]);
        let out = || {
            vec![TxOut {
                value: 0,
                script: &commit,
            }]
        };

        for bad_wit in [
            vec![],
            vec![&[0u8; 31][..]],
            vec![&[0u8; 33][..]],
            vec![&nonce[..], &nonce[..]],
        ] {
            assert_eq!(
                check_witness(&c, &[mk_tx(1, 1, bad_wit, out())], true),
                Err(Error::Invalid("bad-witness-nonce-size"))
            );
        }
        let mut no_in = mk_tx(1, 1, vec![], out());
        no_in.inputs.clear();
        assert_eq!(
            check_witness(&c, &[no_in], true),
            Err(Error::Invalid("bad-witness-nonce-size"))
        );

        assert_eq!(
            check_witness(&c, &[mk_tx(1, 1, vec![&[0x56; 32]], out())], true),
            Err(Error::Invalid("bad-witness-merkle-match"))
        );
        assert_eq!(
            check_witness(&c, &[mk_tx(1, 1, vec![&nonce], out())], true),
            Ok(())
        );

        assert_eq!(
            check_witness(&c, &[mk_tx(1, 1, vec![&nonce], out())], false),
            Err(Error::Invalid("unexpected-witness"))
        );
        assert_eq!(
            check_witness(&c, &[mk_tx(1, 1, vec![], out())], false),
            Ok(())
        );
        assert_eq!(
            check_witness(
                &c,
                &[mk_tx(1, 1, vec![], vec![]), mk_tx(2, 2, vec![&[]], vec![])],
                true
            ),
            Err(Error::Invalid("unexpected-witness"))
        );
        assert_eq!(
            check_witness(&c, &[mk_tx(1, 1, vec![&nonce], vec![])], true),
            Err(Error::Invalid("unexpected-witness"))
        );
        assert_eq!(
            check_witness(&c, &[mk_tx(1, 1, vec![], vec![])], true),
            Ok(())
        );
    }
}
