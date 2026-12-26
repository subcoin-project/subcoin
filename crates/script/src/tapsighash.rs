use alloc::vec::Vec;

use crate::compact::encode;
use crate::wiretx::{Tx, TxOut};
use crate::{Coin, Error, Hash, OutPoint};

#[path = "tap_plan.rs"]
mod tap_plan;
pub use tap_plan::{
    SIGHASH_ALL, SIGHASH_ANYONECANPAY, SIGHASH_DEFAULT, SIGHASH_NONE, SIGHASH_SINGLE,
    is_valid_hash_type,
};
use tap_plan::{TapInputMode, TapOutputMode, TapPlanError, TapSigError, TapSpendPath};
pub const LEAF_VERSION_TAPSCRIPT: u8 = 0xc0;
pub const NO_CODESEPARATOR: u32 = u32::MAX;

const TAPROOT_EPOCH: u8 = 0x00;
const TAPSCRIPT_KEY_VERSION: u8 = 0x00;
const TAG_TAPSIGHASH: &[u8] = b"TapSighash";
const TAG_TAPLEAF: &[u8] = b"TapLeaf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapscriptExt {
    pub tapleaf_hash: Hash,
    pub codesep_pos: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapSighashCache<'a> {
    tx: &'a Tx<'a>,
    coins: &'a [Coin],
    sha_prevouts: Hash,
    sha_amounts: Hash,
    sha_scriptpubkeys: Hash,
    sha_sequences: Hash,
    sha_outputs: Hash,
}

fn add_len(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_add(b)
        .ok_or(Error::Invalid("sighash size overflow"))
}

fn mul_len(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_mul(b)
        .ok_or(Error::Invalid("sighash size overflow"))
}

fn compact_bytes_len(len: usize) -> Result<usize, Error> {
    add_len(encode(len as u64).len, len)
}

fn txout_wire_len(script_len: usize) -> Result<usize, Error> {
    add_len(8, compact_bytes_len(script_len)?)
}

fn hash_buf(
    cap: usize,
    sha256: &impl Fn(&[u8]) -> Hash,
    fill: impl FnOnce(&mut Vec<u8>),
) -> Result<Hash, Error> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(cap)
        .map_err(|_| Error::Deferred("script-allocation"))?;
    fill(&mut buf);
    Ok(sha256(&buf))
}

fn hash_tagged(
    tag: &[u8],
    msg_len: usize,
    sha256: &impl Fn(&[u8]) -> Hash,
    fill: impl FnOnce(&mut Vec<u8>),
) -> Result<Hash, Error> {
    let tag_hash = sha256(tag);
    hash_buf(add_len(64, msg_len)?, sha256, |buf| {
        buf.extend_from_slice(&tag_hash);
        buf.extend_from_slice(&tag_hash);
        fill(buf);
    })
}

fn push_compact_bytes(buf: &mut Vec<u8>, data: &[u8]) {
    let enc = encode(data.len() as u64);
    buf.extend_from_slice(&enc.bytes[..enc.len]);
    buf.extend_from_slice(data);
}

fn push_outpoint(buf: &mut Vec<u8>, prev: OutPoint) {
    buf.extend_from_slice(&prev.txid);
    buf.extend_from_slice(&prev.vout.to_le_bytes());
}

fn push_txout(buf: &mut Vec<u8>, out: &TxOut<'_>) {
    buf.extend_from_slice(&out.value.to_le_bytes());
    push_compact_bytes(buf, out.script);
}

pub fn parse_signature(sig: &[u8]) -> Result<(&[u8; 64], u8), Error> {
    let mode = tap_plan::parse_sig_hash_type(sig).map_err(|e| match e {
        TapSigError::InvalidSize => Error::Invalid("SCHNORR_SIG_SIZE"),
        TapSigError::InvalidHashType => Error::Invalid("SCHNORR_SIG_HASHTYPE"),
    })?;
    let raw = sig
        .first_chunk::<64>()
        .ok_or(Error::Invalid("SCHNORR_SIG_SIZE"))?;
    Ok((raw, mode))
}

pub fn tagged_hash(tag: &[u8], msg: &[u8], sha256: &impl Fn(&[u8]) -> Hash) -> Result<Hash, Error> {
    hash_tagged(tag, msg.len(), sha256, |buf| buf.extend_from_slice(msg))
}

pub fn tapleaf_hash(
    leaf_version: u8,
    script: &[u8],
    sha256: &impl Fn(&[u8]) -> Hash,
) -> Result<Hash, Error> {
    let msg_len = add_len(1, compact_bytes_len(script.len())?)?;
    hash_tagged(TAG_TAPLEAF, msg_len, sha256, |buf| {
        buf.push(leaf_version);
        push_compact_bytes(buf, script);
    })
}

impl<'a> TapSighashCache<'a> {
    pub fn new(
        tx: &'a Tx<'a>,
        coins: &'a [Coin],
        sha256: &impl Fn(&[u8]) -> Hash,
    ) -> Result<Self, Error> {
        if tx.inputs.len() != coins.len() {
            return Err(Error::Invalid("spent outputs length mismatch"));
        }
        if u32::try_from(tx.inputs.len()).is_err() {
            return Err(Error::Invalid("input count exceeds u32"));
        }
        let sha_prevouts = hash_buf(mul_len(tx.inputs.len(), 36)?, sha256, |b| {
            for input in &tx.inputs {
                push_outpoint(b, input.prev);
            }
        })?;
        let sha_amounts = hash_buf(mul_len(coins.len(), 8)?, sha256, |b| {
            for coin in coins {
                b.extend_from_slice(&coin.sats.to_le_bytes());
            }
        })?;
        let mut spk_cap = 0usize;
        for coin in coins {
            spk_cap = add_len(spk_cap, compact_bytes_len(coin.script.len())?)?;
        }
        let sha_scriptpubkeys = hash_buf(spk_cap, sha256, |b| {
            for coin in coins {
                push_compact_bytes(b, &coin.script);
            }
        })?;
        let sha_sequences = hash_buf(mul_len(tx.inputs.len(), 4)?, sha256, |b| {
            for input in &tx.inputs {
                b.extend_from_slice(&input.sequence.to_le_bytes());
            }
        })?;
        let mut out_cap = 0usize;
        for out in &tx.outputs {
            out_cap = add_len(out_cap, txout_wire_len(out.script.len())?)?;
        }
        let sha_outputs = hash_buf(out_cap, sha256, |b| {
            for out in &tx.outputs {
                push_txout(b, out);
            }
        })?;
        Ok(Self {
            tx,
            coins,
            sha_prevouts,
            sha_amounts,
            sha_scriptpubkeys,
            sha_sequences,
            sha_outputs,
        })
    }

    pub fn sighash(
        &self,
        input_index: usize,
        hash_type: u8,
        annex: Option<&[u8]>,
        ext: Option<TapscriptExt>,
        sha256: &impl Fn(&[u8]) -> Hash,
    ) -> Result<Hash, Error> {
        let path = if ext.is_some() {
            TapSpendPath::ScriptPath
        } else {
            TapSpendPath::KeyPath
        };
        let plan = tap_plan::plan_tap_sighash(
            path,
            annex.is_some(),
            input_index,
            self.tx.inputs.len(),
            self.tx.outputs.len(),
            hash_type,
        )
        .map_err(|e| match e {
            TapPlanError::InputIndexOutOfBounds => Error::Invalid("input index out of bounds"),
            TapPlanError::InvalidHashType => Error::Invalid("SCHNORR_SIG_HASHTYPE"),
            TapPlanError::MissingSingleOutput => Error::Invalid("missing SIGHASH_SINGLE output"),
        })?;
        let sha_single_output = if let TapOutputMode::Single(index) = plan.outputs {
            let out = &self.tx.outputs[index];
            Some(hash_buf(txout_wire_len(out.script.len())?, sha256, |b| {
                push_txout(b, out)
            })?)
        } else {
            None
        };
        let sha_annex = match annex {
            Some(bytes) => Some(hash_buf(compact_bytes_len(bytes.len())?, sha256, |b| {
                push_compact_bytes(b, bytes)
            })?),
            None => None,
        };
        // Cache construction binds exactly one spent output to each input.
        let coin = &self.coins[input_index];
        let msg_len = match plan.inputs {
            TapInputMode::AllCached(_) => plan.fixed_msg_len,
            TapInputMode::CurrentInline => {
                add_len(plan.fixed_msg_len, txout_wire_len(coin.script.len())?)?
            }
        };
        hash_tagged(TAG_TAPSIGHASH, msg_len, sha256, |buf| {
            buf.push(TAPROOT_EPOCH);
            buf.push(hash_type);
            buf.extend_from_slice(&self.tx.version.to_le_bytes());
            buf.extend_from_slice(&self.tx.lock_time.to_le_bytes());
            if let TapInputMode::AllCached(_) = plan.inputs {
                buf.extend_from_slice(&self.sha_prevouts);
                buf.extend_from_slice(&self.sha_amounts);
                buf.extend_from_slice(&self.sha_scriptpubkeys);
                buf.extend_from_slice(&self.sha_sequences);
            }
            if plan.outputs == TapOutputMode::AllCached {
                buf.extend_from_slice(&self.sha_outputs);
            }
            buf.push(plan.spend_type);
            match plan.inputs {
                TapInputMode::AllCached(index) => buf.extend_from_slice(&index.to_le_bytes()),
                TapInputMode::CurrentInline => {
                    let input = &self.tx.inputs[input_index];
                    push_outpoint(buf, input.prev);
                    buf.extend_from_slice(&coin.sats.to_le_bytes());
                    push_compact_bytes(buf, &coin.script);
                    buf.extend_from_slice(&input.sequence.to_le_bytes());
                }
            }
            if let Some(h) = sha_annex {
                buf.extend_from_slice(&h);
            }
            if let Some(h) = sha_single_output {
                buf.extend_from_slice(&h);
            }
            if let Some(e) = ext {
                buf.extend_from_slice(&e.tapleaf_hash);
                buf.push(TAPSCRIPT_KEY_VERSION);
                buf.extend_from_slice(&e.codesep_pos.to_le_bytes());
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiretx::TxIn;
    use alloc::vec;
    use core::cell::RefCell;

    fn test_hash(data: &[u8]) -> Hash {
        let mut s = [
            0x6a09_e667_f3bc_c908u64,
            0xbb67_ae85_84ca_a73bu64,
            0x3c6e_f372_fe94_f82bu64,
            0xa54f_f53a_5f1d_36f1u64,
        ];
        for (i, &b) in data.iter().enumerate() {
            let l = i & 3;
            s[l] = s[l]
                .wrapping_add((b as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                .rotate_left(17)
                ^ s[(l + 1) & 3].wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        let len = data.len() as u64;
        for r in 0..4 {
            s[r] = s[r]
                .wrapping_add(len.wrapping_mul(0x94d0_49bb_1331_11eb))
                .rotate_left(29)
                ^ s[(r + 3) & 3];
        }
        let mut out = [0u8; 32];
        for (i, w) in s.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn sample_tx_coins() -> (Tx<'static>, Vec<Coin>) {
        let tx = Tx {
            version: 2,
            inputs: vec![
                TxIn {
                    prev: OutPoint {
                        txid: [0x11; 32],
                        vout: 0,
                    },
                    script: &[],
                    sequence: 0xffff_fffe,
                    witness: vec![],
                },
                TxIn {
                    prev: OutPoint {
                        txid: [0x22; 32],
                        vout: 3,
                    },
                    script: &[],
                    sequence: 0xffff_fffd,
                    witness: vec![],
                },
            ],
            outputs: vec![
                TxOut {
                    value: 50_000,
                    script: &[0x51, 0x20, 0xaa],
                },
                TxOut {
                    value: 40_000,
                    script: &[0x51, 0x20, 0xbb, 0xcc],
                },
            ],
            lock_time: 500_000,
            txid: [0; 32],
            wtxid: [0; 32],
            stripped: 0,
            total: 0,
        };
        let coins = vec![
            Coin {
                sats: 60_000,
                height: 100,
                coinbase: false,
                script: vec![0x51, 0x20, 0x01],
            },
            Coin {
                sats: 45_000,
                height: 101,
                coinbase: false,
                script: vec![0x51; 253],
            },
        ];
        (tx, coins)
    }

    #[test]
    fn memory_exhaustion_is_local() {
        assert_eq!(
            hash_buf(usize::MAX, &test_hash, |_| panic!("unexpected fill")),
            Err(Error::Deferred("script-allocation"))
        );
    }

    #[test]
    fn exact_tagged_and_sighash_preimages() {
        let calls = RefCell::new(Vec::<Vec<u8>>::new());
        let rec = |d: &[u8]| {
            calls.borrow_mut().push(Vec::from(d));
            test_hash(d)
        };
        let leaf = tapleaf_hash(LEAF_VERSION_TAPSCRIPT, &[0xac; 253], &rec).unwrap();
        assert_eq!(calls.borrow()[0], b"TapLeaf");
        assert_eq!(&calls.borrow()[1][64..68], &[0xc0, 0xfd, 0xfd, 0x00]);
        calls.borrow_mut().clear();

        let (tx, coins) = sample_tx_coins();
        let cache = TapSighashCache::new(&tx, &coins, &rec).unwrap();
        assert_eq!(calls.borrow().len(), 5);
        assert_eq!(calls.borrow()[0].len(), 72);
        assert_eq!(calls.borrow()[1].len(), 16);
        assert_eq!(calls.borrow()[2].len(), 260);
        assert_eq!(calls.borrow()[3].len(), 8);
        assert_eq!(calls.borrow()[4].len(), 25);
        calls.borrow_mut().clear();

        let h_def = cache.sighash(0, SIGHASH_DEFAULT, None, None, &rec).unwrap();
        let msg_def = Vec::from(&calls.borrow()[1][64..]);
        assert_eq!(msg_def.len(), 175);
        assert_eq!(&msg_def[0..10], &[0, 0, 2, 0, 0, 0, 0x20, 0xa1, 0x07, 0x00]);
        assert_eq!(&msg_def[138..170], &cache.sha_outputs);
        assert_eq!(&msg_def[170..175], &[0, 0, 0, 0, 0]);
        calls.borrow_mut().clear();

        let h_all = cache.sighash(0, SIGHASH_ALL, None, None, &rec).unwrap();
        assert_ne!(h_def, h_all);
        calls.borrow_mut().clear();

        let ext = TapscriptExt {
            tapleaf_hash: leaf,
            codesep_pos: 7,
        };
        cache
            .sighash(1, SIGHASH_SINGLE, Some(&[0x50, 0xab]), Some(ext), &rec)
            .unwrap();
        let c = calls.borrow();
        assert_eq!(c[0].len(), 13);
        assert_eq!(c[1], &[0x02, 0x50, 0xab]);
        let msg = &c[3][64..];
        assert_eq!(msg.len(), 244);
        assert_eq!(msg[138], 0x03);
        assert_eq!(&msg[139..143], &1u32.to_le_bytes());
        assert_eq!(&msg[143..175], &test_hash(&c[1]));
        assert_eq!(&msg[175..207], &test_hash(&c[0]));
        assert_eq!(&msg[207..239], &leaf);
        assert_eq!(msg[239], 0x00);
        assert_eq!(&msg[240..244], &7u32.to_le_bytes());
        drop(c);
        calls.borrow_mut().clear();

        cache
            .sighash(1, SIGHASH_ALL | SIGHASH_ANYONECANPAY, None, None, &rec)
            .unwrap();
        let msg_acp = &calls.borrow()[1][64..];
        assert_eq!(msg_acp.len(), 347);
        assert_eq!(&msg_acp[10..42], &cache.sha_outputs);
        assert_eq!(msg_acp[42], 0x00);
        assert_eq!(&msg_acp[87..90], &[0xfd, 0xfd, 0x00]);
        assert_eq!(&msg_acp[343..347], &0xffff_fffdu32.to_le_bytes());
    }

    #[test]
    fn input_changes_and_mode_invariance() {
        let (tx, coins) = sample_tx_coins();
        let base = TapSighashCache::new(&tx, &coins, &test_hash).unwrap();
        let d0 = base
            .sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
            .unwrap();
        let acp_all = base
            .sighash(
                0,
                SIGHASH_ALL | SIGHASH_ANYONECANPAY,
                None,
                None,
                &test_hash,
            )
            .unwrap();
        let none0 = base
            .sighash(0, SIGHASH_NONE, None, None, &test_hash)
            .unwrap();
        let single0 = base
            .sighash(0, SIGHASH_SINGLE, None, None, &test_hash)
            .unwrap();

        let mut tx_ver = tx.clone();
        tx_ver.version = 3;
        assert_ne!(
            TapSighashCache::new(&tx_ver, &coins, &test_hash)
                .unwrap()
                .sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
                .unwrap(),
            d0
        );

        let mut tx_lt = tx.clone();
        tx_lt.lock_time = 500_001;
        assert_ne!(
            TapSighashCache::new(&tx_lt, &coins, &test_hash)
                .unwrap()
                .sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
                .unwrap(),
            d0
        );

        let mut tx_sib = tx.clone();
        tx_sib.inputs[1].sequence = 1;
        let sib_c = TapSighashCache::new(&tx_sib, &coins, &test_hash).unwrap();
        assert_ne!(
            sib_c
                .sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
                .unwrap(),
            d0
        );
        assert_eq!(
            sib_c
                .sighash(
                    0,
                    SIGHASH_ALL | SIGHASH_ANYONECANPAY,
                    None,
                    None,
                    &test_hash
                )
                .unwrap(),
            acp_all
        );

        let mut coins_cur = coins.clone();
        coins_cur[0].sats += 1;
        let cur_c = TapSighashCache::new(&tx, &coins_cur, &test_hash).unwrap();
        assert_ne!(
            cur_c
                .sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
                .unwrap(),
            d0
        );
        assert_ne!(
            cur_c
                .sighash(
                    0,
                    SIGHASH_ALL | SIGHASH_ANYONECANPAY,
                    None,
                    None,
                    &test_hash
                )
                .unwrap(),
            acp_all
        );

        let mut tx_o1 = tx.clone();
        tx_o1.outputs[1].value += 1;
        let o1_c = TapSighashCache::new(&tx_o1, &coins, &test_hash).unwrap();
        assert_ne!(
            o1_c.sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
                .unwrap(),
            d0
        );
        assert_eq!(
            o1_c.sighash(0, SIGHASH_NONE, None, None, &test_hash)
                .unwrap(),
            none0
        );
        assert_eq!(
            o1_c.sighash(0, SIGHASH_SINGLE, None, None, &test_hash)
                .unwrap(),
            single0
        );

        let mut tx_o0 = tx.clone();
        tx_o0.outputs[0].value += 1;
        let o0_c = TapSighashCache::new(&tx_o0, &coins, &test_hash).unwrap();
        assert_eq!(
            o0_c.sighash(0, SIGHASH_NONE, None, None, &test_hash)
                .unwrap(),
            none0
        );
        assert_ne!(
            o0_c.sighash(0, SIGHASH_SINGLE, None, None, &test_hash)
                .unwrap(),
            single0
        );

        let mut tx_wit = tx.clone();
        tx_wit.inputs[0].script = &[0x01, 0x02];
        tx_wit.inputs[0].witness = vec![&[0x99]];
        assert_eq!(
            TapSighashCache::new(&tx_wit, &coins, &test_hash)
                .unwrap()
                .sighash(0, SIGHASH_DEFAULT, None, None, &test_hash)
                .unwrap(),
            d0
        );

        let h_annex = base
            .sighash(0, SIGHASH_DEFAULT, Some(&[0x50]), None, &test_hash)
            .unwrap();
        assert_ne!(h_annex, d0);
        assert_ne!(
            base.sighash(0, SIGHASH_DEFAULT, Some(&[0x50, 0x01]), None, &test_hash)
                .unwrap(),
            h_annex
        );
        let e1 = TapscriptExt {
            tapleaf_hash: [0x33; 32],
            codesep_pos: NO_CODESEPARATOR,
        };
        let e2 = TapscriptExt {
            tapleaf_hash: [0x33; 32],
            codesep_pos: 0,
        };
        let h_e1 = base
            .sighash(0, SIGHASH_DEFAULT, None, Some(e1), &test_hash)
            .unwrap();
        assert_ne!(h_e1, d0);
        assert_ne!(
            base.sighash(0, SIGHASH_DEFAULT, None, Some(e2), &test_hash)
                .unwrap(),
            h_e1
        );
    }

    #[test]
    fn rejections_and_signature_parsing() {
        let (mut tx, coins) = sample_tx_coins();
        assert!(TapSighashCache::new(&tx, &coins[..1], &test_hash).is_err());
        let cache = TapSighashCache::new(&tx, &coins, &test_hash).unwrap();
        let no_hash = |_: &[u8]| panic!("no preimage for an invalid call");
        assert_eq!(
            cache.sighash(2, 0x80, Some(&[0x50]), None, &no_hash),
            Err(Error::Invalid("input index out of bounds"))
        );
        assert_eq!(
            cache.sighash(1, 0x80, Some(&[0x50]), None, &no_hash),
            Err(Error::Invalid("SCHNORR_SIG_HASHTYPE"))
        );
        for ht in 0u8..=u8::MAX {
            let expected = matches!(ht, 0x00 | 0x01 | 0x02 | 0x03 | 0x81 | 0x82 | 0x83);
            assert_eq!(
                cache.sighash(0, ht, None, None, &test_hash).is_ok(),
                expected
            );
        }
        tx.outputs.truncate(1);
        let short = TapSighashCache::new(&tx, &coins, &test_hash).unwrap();
        assert_eq!(
            short.sighash(1, SIGHASH_SINGLE, Some(&[0x50]), None, &no_hash),
            Err(Error::Invalid("missing SIGHASH_SINGLE output"))
        );
        assert_eq!(
            short.sighash(
                1,
                SIGHASH_SINGLE | SIGHASH_ANYONECANPAY,
                None,
                None,
                &test_hash
            ),
            Err(Error::Invalid("missing SIGHASH_SINGLE output"))
        );
        assert!(
            short
                .sighash(1, SIGHASH_NONE, None, None, &test_hash)
                .is_ok()
        );
        assert!(
            short
                .sighash(
                    1,
                    SIGHASH_NONE | SIGHASH_ANYONECANPAY,
                    None,
                    None,
                    &test_hash
                )
                .is_ok()
        );

        assert_eq!(
            parse_signature(&[]),
            Err(Error::Invalid("SCHNORR_SIG_SIZE"))
        );
        assert_eq!(
            parse_signature(&[0x80; 63]),
            Err(Error::Invalid("SCHNORR_SIG_SIZE"))
        );
        assert_eq!(
            parse_signature(&[0x00; 66]),
            Err(Error::Invalid("SCHNORR_SIG_SIZE"))
        );
        assert_eq!(
            parse_signature(&[0xaa; 64]),
            Ok((&[0xaa; 64], SIGHASH_DEFAULT))
        );
        for ht in 0u8..=u8::MAX {
            let mut sig = [0xaa; 65];
            sig[64] = ht;
            let expected = matches!(ht, 0x01 | 0x02 | 0x03 | 0x81 | 0x82 | 0x83);
            assert_eq!(parse_signature(&sig).is_ok(), expected);
        }
    }
}
