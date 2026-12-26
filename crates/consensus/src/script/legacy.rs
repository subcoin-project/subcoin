//! Legacy (`SigVersion::BASE`) and BIP 143 (`SigVersion::WITNESS_V0`) signature hashes
//! and boundary-aware `FindAndDelete`, pinned to Bitcoin Core v31.0.

use alloc::vec::Vec;

use crate::compact::{MAX_SIZE, encode};
use crate::push::{PushError, get_op, pushdata_len_width};
use crate::wiretx::{Tx, TxOut};
use crate::{Crypto, Error, Hash};

use super::sighash_plan::{InputMode, OutputMode, SigVersion, plan_sighash};
pub use super::sighash_plan::{SIGHASH_ALL, SIGHASH_ANYONECANPAY, SIGHASH_NONE, SIGHASH_SINGLE};

pub const LEGACY_SINGLE_ONE: Hash = [
    1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

#[cfg(test)]
const ZERO_HASH: Hash = [0u8; 32];
const OP_CODESEPARATOR: u8 = 0xab;
const NULL_OUTPUT_VALUE: [u8; 8] = [0xff; 8];

/// Reusable per-transaction BIP 143 intermediate digests (`PrecomputedTransactionData`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bip143Hashes<'a> {
    tx: &'a Tx<'a>,
    hash_prevouts: Hash,
    hash_sequence: Hash,
    hash_outputs: Hash,
}

impl<'a> Bip143Hashes<'a> {
    pub fn compute(tx: &'a Tx<'a>, crypto: &(impl Crypto + ?Sized)) -> Result<Self, Error> {
        Ok(Self {
            tx,
            hash_prevouts: hash_prevouts(tx, crypto)?,
            hash_sequence: hash_sequence(tx, crypto)?,
            hash_outputs: hash_outputs(tx, crypto)?,
        })
    }
}

fn len_u64(len: usize) -> Result<u64, Error> {
    u64::try_from(len).map_err(|_| Error::Invalid("sighash length overflow"))
}

fn checked_add(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_add(b)
        .ok_or(Error::Invalid("sighash size overflow"))
}

fn alloc_buf(cap: usize) -> Result<Vec<u8>, Error> {
    if len_u64(cap)? > MAX_SIZE {
        return Err(Error::Invalid("sighash preimage exceeds MAX_SIZE"));
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(cap)
        .map_err(|_| Error::Deferred("script-allocation"))?;
    Ok(buf)
}

fn push_compact_size(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
    let enc = encode(len_u64(len)?);
    out.extend_from_slice(&enc.bytes[..enc.len]);
    Ok(())
}

fn output_serialized_len(out: &TxOut<'_>) -> Result<usize, Error> {
    let prefix = encode(len_u64(out.script.len())?).len;
    checked_add(checked_add(8, prefix)?, out.script.len())
}

fn write_output(buf: &mut Vec<u8>, out: &TxOut<'_>) -> Result<(), Error> {
    buf.extend_from_slice(&out.value.to_le_bytes());
    push_compact_size(buf, out.script.len())?;
    buf.extend_from_slice(out.script);
    Ok(())
}

fn hash_prevouts(tx: &Tx<'_>, crypto: &(impl Crypto + ?Sized)) -> Result<Hash, Error> {
    let cap = tx
        .inputs
        .len()
        .checked_mul(36)
        .ok_or(Error::Invalid("sighash prevouts overflow"))?;
    let mut buf = alloc_buf(cap)?;
    for input in &tx.inputs {
        buf.extend_from_slice(&input.prev.txid);
        buf.extend_from_slice(&input.prev.vout.to_le_bytes());
    }
    Ok(crypto.sha256d(&buf))
}

fn hash_sequence(tx: &Tx<'_>, crypto: &(impl Crypto + ?Sized)) -> Result<Hash, Error> {
    let cap = tx
        .inputs
        .len()
        .checked_mul(4)
        .ok_or(Error::Invalid("sighash sequence overflow"))?;
    let mut buf = alloc_buf(cap)?;
    for input in &tx.inputs {
        buf.extend_from_slice(&input.sequence.to_le_bytes());
    }
    Ok(crypto.sha256d(&buf))
}

fn hash_outputs(tx: &Tx<'_>, crypto: &(impl Crypto + ?Sized)) -> Result<Hash, Error> {
    let mut cap = 0usize;
    for out in &tx.outputs {
        cap = checked_add(cap, output_serialized_len(out)?)?;
    }
    let mut buf = alloc_buf(cap)?;
    for out in &tx.outputs {
        write_output(&mut buf, out)?;
    }
    Ok(crypto.sha256d(&buf))
}

fn hash_single_output(out: &TxOut<'_>, crypto: &(impl Crypto + ?Sized)) -> Result<Hash, Error> {
    let mut buf = alloc_buf(output_serialized_len(out)?)?;
    write_output(&mut buf, out)?;
    Ok(crypto.sha256d(&buf))
}

/// Serializes legacy `scriptCode` matching Core `SerializeScriptCode`: opcode-level
/// `OP_CODESEPARATOR` bytes are removed and malformed suffixes stop at Core's `GetOp` cursor.
fn serialize_script_code(script_code: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
    let mut n_separators = 0usize;
    let mut offset = 0usize;
    while let Ok(Some(op)) = get_op(script_code, offset) {
        if op.opcode == OP_CODESEPARATOR {
            n_separators += 1;
        }
        if op.next <= offset {
            break;
        }
        offset = op.next;
    }
    push_compact_size(out, script_code.len().saturating_sub(n_separators))?;

    let mut span_start = 0usize;
    offset = 0;
    let end = loop {
        match get_op(script_code, offset) {
            Ok(Some(op)) => {
                if op.opcode == OP_CODESEPARATOR {
                    if span_start < offset {
                        out.extend_from_slice(&script_code[span_start..offset]);
                    }
                    span_start = op.next;
                }
                if op.next <= offset {
                    break offset;
                }
                offset = op.next;
            }
            Ok(None) => break offset,
            Err(PushError::TruncatedLength) => {
                break offset.saturating_add(1).min(script_code.len());
            }
            Err(PushError::TruncatedPayload) => {
                let width = script_code
                    .get(offset)
                    .copied()
                    .map_or(0, |op| pushdata_len_width(op) as usize);
                break offset
                    .saturating_add(1)
                    .saturating_add(width)
                    .min(script_code.len());
            }
            Err(PushError::OffsetOutOfBounds) => break offset.min(script_code.len()),
        }
    };
    if span_start < end {
        out.extend_from_slice(&script_code[span_start..end]);
    }
    Ok(())
}

/// Boundary-aware `FindAndDelete` matching Bitcoin Core `src/script/interpreter.cpp`.
///
/// Removes occurrences of `pattern` aligned to instruction boundaries visited by
/// `crate::push::get_op` and returns `(updated_script, removed_count)`.
pub fn find_and_delete(script: &[u8], pattern: &[u8]) -> (Vec<u8>, usize) {
    if pattern.is_empty() || script.len() < pattern.len() {
        return (script.to_vec(), 0);
    }
    let mut result = Vec::new();
    let mut found = 0usize;
    let mut pc = 0usize;
    let mut span_start = 0usize;
    loop {
        if found > 0 && span_start < pc {
            result.extend_from_slice(&script[span_start..pc]);
        }
        while script[pc..].starts_with(pattern) {
            if found == 0 {
                result.reserve(script.len().saturating_sub(pattern.len()));
                result.extend_from_slice(&script[..pc]);
            }
            pc += pattern.len();
            found += 1;
        }
        span_start = pc;
        match get_op(script, pc) {
            Ok(Some(op)) if op.next > pc && op.next <= script.len() => pc = op.next,
            _ => break,
        }
    }
    if found == 0 {
        return (script.to_vec(), 0);
    }
    result.extend_from_slice(&script[span_start..]);
    (result, found)
}

/// Computes the legacy (`SigVersion::BASE`) signature hash over preprocessed `script_code`.
///
/// Strips opcode-level `OP_CODESEPARATOR` bytes via `crate::push::get_op`. Returns
/// `LEGACY_SINGLE_ONE` without hashing when `(hash_type & 0x1f) == SIGHASH_SINGLE` and
/// `input_index >= tx.outputs.len()`.
pub fn legacy_sighash(
    tx: &Tx<'_>,
    input_index: usize,
    script_code: &[u8],
    hash_type: u32,
    crypto: &(impl Crypto + ?Sized),
) -> Result<Hash, Error> {
    let plan = plan_sighash(
        SigVersion::Legacy,
        input_index,
        tx.inputs.len(),
        tx.outputs.len(),
        hash_type,
    )
    .map_err(|_| Error::Invalid("sighash input index out of bounds"))?;
    if plan.legacy_single_one {
        return Ok(LEGACY_SINGLE_ONE);
    }
    let vin_count = plan.input_end - plan.input_start;
    let vout_count = plan.legacy_output_count;

    let code_upper = checked_add(encode(len_u64(script_code.len())?).len, script_code.len())?;
    let mut cap = checked_add(12, encode(len_u64(vin_count)?).len)?;
    cap = checked_add(cap, encode(len_u64(vout_count)?).len)?;
    cap = checked_add(
        cap,
        vin_count
            .checked_mul(41)
            .ok_or(Error::Invalid("sighash input overflow"))?,
    )?;
    cap = checked_add(cap, code_upper.saturating_sub(1))?;
    match plan.outputs {
        OutputMode::Single(index) => {
            let null_bytes = index
                .checked_mul(9)
                .ok_or(Error::Invalid("sighash output overflow"))?;
            cap = checked_add(
                cap,
                checked_add(null_bytes, output_serialized_len(&tx.outputs[index])?)?,
            )?;
        }
        OutputMode::All => {
            for out in &tx.outputs {
                cap = checked_add(cap, output_serialized_len(out)?)?;
            }
        }
        OutputMode::None => {}
    }

    let mut buf = alloc_buf(cap)?;
    buf.extend_from_slice(&tx.version.to_le_bytes());
    push_compact_size(&mut buf, vin_count)?;
    let (start, end) = (plan.input_start, plan.input_end);
    for (i, input) in tx.inputs.iter().enumerate().take(end).skip(start) {
        buf.extend_from_slice(&input.prev.txid);
        buf.extend_from_slice(&input.prev.vout.to_le_bytes());
        if i == input_index {
            serialize_script_code(script_code, &mut buf)?;
        } else {
            buf.push(0x00);
        }
        let seq = if i != input_index && plan.sequence == InputMode::CurrentOnly {
            0
        } else {
            input.sequence
        };
        buf.extend_from_slice(&seq.to_le_bytes());
    }
    push_compact_size(&mut buf, vout_count)?;
    for (j, out) in tx.outputs.iter().enumerate().take(vout_count) {
        if matches!(plan.outputs, OutputMode::Single(index) if j != index) {
            buf.extend_from_slice(&NULL_OUTPUT_VALUE);
            buf.push(0x00);
        } else {
            write_output(&mut buf, out)?;
        }
    }
    buf.extend_from_slice(&tx.lock_time.to_le_bytes());
    buf.extend_from_slice(&hash_type.to_le_bytes());
    Ok(crypto.sha256d(&buf))
}

/// Computes the BIP 143 (`SigVersion::WITNESS_V0`) signature hash over preprocessed `script_code`.
///
/// Reuses `cache` when provided; does not strip `OP_CODESEPARATOR` or run `find_and_delete`.
/// Out-of-range `SIGHASH_SINGLE` zeroes `hashOutputs` rather than returning `LEGACY_SINGLE_ONE`.
pub fn witness_v0_sighash(
    tx: &Tx<'_>,
    input_index: usize,
    script_code: &[u8],
    amount: u64,
    hash_type: u32,
    cache: Option<&Bip143Hashes<'_>>,
    crypto: &(impl Crypto + ?Sized),
) -> Result<Hash, Error> {
    if cache.is_some_and(|c| !core::ptr::eq(c.tx, tx)) {
        return Err(Error::Invalid("sighash cache transaction mismatch"));
    }
    let plan = super::v0_bind::plan(input_index, tx.inputs.len(), tx.outputs.len(), hash_type)
        .map_err(|_| Error::Invalid("sighash input index out of bounds"))?;
    let required = super::v0_bind::checked_plan(plan);

    let (hp, hs, ho);
    let hashes = match cache {
        Some(c) => super::v0_bind::TxHashes {
            prevouts: Some(&c.hash_prevouts),
            sequence: Some(&c.hash_sequence),
            outputs: Some(&c.hash_outputs),
        },
        None => {
            hp = (required.prevouts == InputMode::All)
                .then(|| hash_prevouts(tx, crypto))
                .transpose()?;
            hs = (required.sequence == InputMode::All)
                .then(|| hash_sequence(tx, crypto))
                .transpose()?;
            ho = (required.outputs == OutputMode::All)
                .then(|| hash_outputs(tx, crypto))
                .transpose()?;
            super::v0_bind::TxHashes {
                prevouts: hp.as_ref(),
                sequence: hs.as_ref(),
                outputs: ho.as_ref(),
            }
        }
    };
    let single = match required.outputs {
        OutputMode::Single(i) => Some(hash_single_output(&tx.outputs[i], crypto)?),
        _ => None,
    };
    let code_len = checked_add(
        crate::compact::encoded_len(len_u64(script_code.len())?),
        script_code.len(),
    )?;
    let len = checked_add(156, code_len)?;
    let mut buf = alloc_buf(len)?;
    buf.resize(len, 0);
    let input = &tx.inputs[input_index];
    super::v0_bind::write_preimage(
        &mut buf,
        plan,
        hashes,
        single.as_ref(),
        super::v0_bind::InputFields {
            version: tx.version,
            txid: &input.prev.txid,
            vout: input.prev.vout,
            sequence: input.sequence,
            lock_time: tx.lock_time,
        },
        amount,
        script_code,
    )
    .map_err(|_| Error::Invalid("sighash preimage bind failed"))?;
    Ok(crypto.sha256d(&buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OutPoint;
    use crate::wiretx::TxIn;
    use alloc::vec;
    use core::cell::RefCell;

    struct MockCrypto(RefCell<Vec<Vec<u8>>>);
    impl MockCrypto {
        fn new() -> Self {
            Self(RefCell::new(Vec::new()))
        }
        fn take(&self) -> Vec<Vec<u8>> {
            self.0.borrow_mut().drain(..).collect()
        }
    }
    impl Crypto for MockCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            self.0.borrow_mut().push(msg.to_vec());
            let mut s = [
                0x6a09e667f3bcc908u64,
                0xbb67ae8584caa73b,
                0x3c6ef372fe94f82b,
                0xa54ff53a5f1d36f1,
            ];
            for (i, &b) in msg.iter().enumerate() {
                let k = (i as u64).wrapping_mul(0x9e3779b97f4a7c15) ^ u64::from(b);
                s[i & 3] = s[i & 3]
                    .wrapping_add(k)
                    .rotate_left(13)
                    .wrapping_mul(0xbf58476d1ce4e5b9);
                s[(i + 1) & 3] ^= s[i & 3] >> 17;
            }
            let len = msg.len() as u64;
            let mut out = [0u8; 32];
            for (i, lane) in s.iter().enumerate() {
                let v = lane.wrapping_add(len).wrapping_mul(0x94d049bb133111eb);
                out[i * 8..(i + 1) * 8].copy_from_slice(&v.to_le_bytes());
            }
            out
        }
    }

    fn sample_tx(two_outputs: bool) -> Tx<'static> {
        let mut outputs = vec![TxOut {
            value: 50_000,
            script: &[0x51],
        }];
        if two_outputs {
            outputs.push(TxOut {
                value: 12_345,
                script: &[0x76, 0xa9],
            });
        }
        Tx {
            version: 2,
            inputs: vec![
                TxIn {
                    prev: OutPoint {
                        txid: [0x11; 32],
                        vout: 0,
                    },
                    script: &[0xaa],
                    sequence: 0xffff_fffe,
                    witness: vec![&[0x99]],
                },
                TxIn {
                    prev: OutPoint {
                        txid: [0x22; 32],
                        vout: 7,
                    },
                    script: &[0xbb],
                    sequence: 0x0102_0304,
                    witness: vec![],
                },
            ],
            outputs,
            lock_time: 0x1122_3344,
            txid: [0; 32],
            wtxid: [0; 32],
            stripped: 0,
            total: 0,
        }
    }

    #[test]
    fn legacy_modes_and_undefined_types() {
        let tx = sample_tx(true);
        let crypto = MockCrypto::new();
        legacy_sighash(&tx, 1, &[0xac], SIGHASH_ALL, &crypto).unwrap();
        let all_pre = crypto.take().pop().unwrap();
        assert_eq!(all_pre.len(), 118);
        assert_eq!(&all_pre[42..46], &0xffff_fffeu32.to_le_bytes());

        legacy_sighash(&tx, 1, &[0xac], SIGHASH_NONE, &crypto).unwrap();
        let none_pre = crypto.take().pop().unwrap();
        assert_eq!(none_pre.len(), 97);
        assert_eq!(&none_pre[42..46], &[0, 0, 0, 0]);
        assert_eq!(none_pre[88], 0x00);

        legacy_sighash(&tx, 1, &[0xac], SIGHASH_SINGLE, &crypto).unwrap();
        let single_pre = crypto.take().pop().unwrap();
        assert_eq!(single_pre.len(), 117);
        assert_eq!(&single_pre[42..46], &[0, 0, 0, 0]);
        assert_eq!(single_pre[88], 0x02);
        assert_eq!(
            &single_pre[89..98],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]
        );

        legacy_sighash(
            &tx,
            1,
            &[0xac],
            SIGHASH_SINGLE | SIGHASH_ANYONECANPAY,
            &crypto,
        )
        .unwrap();
        let single_acp = crypto.take().pop().unwrap();
        assert_eq!(
            (single_acp.len(), single_acp[4], single_acp[47]),
            (76, 0x01, 0x02)
        );
        assert_eq!(
            &single_acp[48..57],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]
        );

        for ht in [0x00u32, 0x04, 0x1f, 0x61, 0x8000_0001] {
            legacy_sighash(&tx, 1, &[0xac], ht, &crypto).unwrap();
            let pre = crypto.take().pop().unwrap();
            assert_eq!(&pre[..114], &all_pre[..114]);
            assert_eq!(&pre[114..], &ht.to_le_bytes());
        }
        legacy_sighash(&tx, 1, &[0xac], SIGHASH_ALL | SIGHASH_ANYONECANPAY, &crypto).unwrap();
        let all_acp = crypto.take().pop().unwrap();
        legacy_sighash(&tx, 1, &[0xac], 0xe5, &crypto).unwrap();
        let undef_acp = crypto.take().pop().unwrap();
        assert_eq!(
            &undef_acp[..undef_acp.len() - 4],
            &all_acp[..all_acp.len() - 4]
        );
        assert_eq!(&undef_acp[undef_acp.len() - 4..], &0xe5u32.to_le_bytes());
    }

    #[test]
    fn legacy_single_one_vs_witness_zero_hash_outputs() {
        let tx = sample_tx(false); // 2 inputs, 1 output -> input_index 1 is out of range for SINGLE
        let crypto = MockCrypto::new();
        for ht in [SIGHASH_SINGLE, SIGHASH_SINGLE | SIGHASH_ANYONECANPAY] {
            let legacy = legacy_sighash(&tx, 1, &[0x51], ht, &crypto).unwrap();
            assert_eq!(legacy, LEGACY_SINGLE_ONE);
            assert!(crypto.take().is_empty());

            let witness =
                witness_v0_sighash(&tx, 1, &[0x51], 600_000_000, ht, None, &crypto).unwrap();
            assert_ne!(witness, LEGACY_SINGLE_ONE);
            let calls = crypto.take();
            let pre = calls.last().unwrap();
            assert_eq!(&pre[pre.len() - 40..pre.len() - 8], &ZERO_HASH);
            assert_eq!(&pre[36..68], &ZERO_HASH);
            if ht & SIGHASH_ANYONECANPAY != 0 {
                assert_eq!(&pre[4..36], &ZERO_HASH);
            } else {
                assert_ne!(&pre[4..36], &ZERO_HASH);
            }
        }
        assert!(legacy_sighash(&tx, 2, &[0x51], SIGHASH_SINGLE, &crypto).is_err());
        assert!(witness_v0_sighash(&tx, 2, &[0x51], 0, SIGHASH_SINGLE, None, &crypto).is_err());
    }

    #[test]
    fn script_code_separators_legacy_only_and_malformed_suffix() {
        let tx = sample_tx(true);
        let crypto = MockCrypto::new();
        let legacy_code = |code: &[u8]| -> Vec<u8> {
            legacy_sighash(&tx, 1, code, SIGHASH_NONE | SIGHASH_ANYONECANPAY, &crypto).unwrap();
            let pre = crypto.take().pop().unwrap();
            pre[41..pre.len() - 13].to_vec()
        };
        assert_eq!(
            legacy_code(&[0x01, 0xab, 0xab, 0x51]),
            vec![0x03, 0x01, 0xab, 0x51]
        );
        assert_eq!(
            legacy_code(&[0x51, 0xab, 0x4c, 0x03, 0xff]),
            vec![0x04, 0x51, 0x4c, 0x03]
        );
        assert_eq!(legacy_code(&[0xab, 0x4d, 0x01]), vec![0x02, 0x4d]);

        let mut wide = vec![0x51u8; 254];
        wide[0] = 0xab;
        assert_eq!(&legacy_code(&wide)[..3], &[0xfd, 0xfd, 0x00]);
        wide[1] = 0xab;
        assert_eq!(legacy_code(&wide)[0], 0xfc);

        witness_v0_sighash(&tx, 1, &[0x51, 0xab, 0xac], 100, SIGHASH_ALL, None, &crypto).unwrap();
        let w_pre = crypto.take().pop().unwrap();
        assert_eq!(&w_pre[104..w_pre.len() - 52], &[0x03, 0x51, 0xab, 0xac]);
    }

    #[test]
    fn bip143_all_256_modes_cache_and_mutations() {
        let tx = sample_tx(true);
        let crypto = MockCrypto::new();
        let cache = Bip143Hashes::compute(&tx, &crypto).unwrap();
        let _ = crypto.take();

        for ht in (0u32..=255).chain([0x8000_0001u32, 0x1234_00e5]) {
            let cached =
                witness_v0_sighash(&tx, 1, &[0x51], 600_000_000, ht, Some(&cache), &crypto)
                    .unwrap();
            let c_calls = crypto.take().len();
            let direct =
                witness_v0_sighash(&tx, 1, &[0x51], 600_000_000, ht, None, &crypto).unwrap();
            let d_calls = crypto.take().len();
            assert_eq!(cached, direct);
            if ht == SIGHASH_ALL {
                assert_eq!((c_calls, d_calls), (1, 4));
            }
        }
        let other = sample_tx(false);
        assert_eq!(
            witness_v0_sighash(&other, 1, &[0x51], 1, SIGHASH_ALL, Some(&cache), &crypto),
            Err(Error::Invalid("sighash cache transaction mismatch"))
        );
        let base = witness_v0_sighash(
            &tx,
            1,
            &[0x51],
            600_000_000,
            SIGHASH_ALL,
            Some(&cache),
            &crypto,
        )
        .unwrap();
        assert_ne!(
            base,
            witness_v0_sighash(
                &tx,
                1,
                &[0x51],
                600_000_001,
                SIGHASH_ALL,
                Some(&cache),
                &crypto
            )
            .unwrap()
        );
        assert_ne!(
            base,
            witness_v0_sighash(
                &tx,
                1,
                &[0x52],
                600_000_000,
                SIGHASH_ALL,
                Some(&cache),
                &crypto
            )
            .unwrap()
        );
        assert_ne!(
            base,
            witness_v0_sighash(&tx, 1, &[0x51], 600_000_000, 0xe5, Some(&cache), &crypto).unwrap()
        );
        let pre = crypto.take().pop().unwrap();
        assert_eq!(
            (
                &pre[4..36],
                &pre[36..68],
                &pre[pre.len() - 40..pre.len() - 8]
            ),
            (&ZERO_HASH[..], &ZERO_HASH[..], &cache.hash_outputs[..])
        );
        assert_eq!(&pre[pre.len() - 4..], &0xe5u32.to_le_bytes());
    }

    #[test]
    fn anyone_can_pay_omits_only_other_prevouts() {
        let tx = sample_tx(true);
        let mut changed = sample_tx(true);
        changed.inputs[0].prev.vout += 1;
        let crypto = MockCrypto::new();
        for mode in [0x8000_0065, 0x8000_00e5] {
            for i in [0, 1] {
                let preimages = |t: &Tx<'_>| {
                    legacy_sighash(t, i, &[], mode, &crypto).unwrap();
                    let legacy = crypto.take().pop().unwrap();
                    witness_v0_sighash(t, i, &[], 1, mode, None, &crypto).unwrap();
                    [legacy, crypto.take().pop().unwrap()]
                };
                let unchanged = i == 1 && mode == 0x8000_00e5;
                for (a, b) in preimages(&tx).iter().zip(preimages(&changed)) {
                    assert_eq!(*a == b, unchanged);
                    assert!(a.ends_with(&mode.to_le_bytes()));
                }
            }
        }
    }

    #[test]
    fn find_and_delete_boundary_aware() {
        assert_eq!(find_and_delete(&[0x51], &[]), (vec![0x51], 0));
        assert_eq!(find_and_delete(&[0x51], &[0x51, 0x52]), (vec![0x51], 0));
        // Ignore pattern inside pushdata, delete boundary-aligned and back-to-back matches.
        let s = [
            0x02, 0x01, 0xaa, 0x01, 0xaa, 0x01, 0xaa, 0x4c, 0x02, 0x01, 0xaa, 0xac,
        ];
        assert_eq!(
            find_and_delete(&s, &[0x01, 0xaa]),
            (vec![0x02, 0x01, 0xaa, 0x4c, 0x02, 0x01, 0xaa, 0xac], 2)
        );
        // Malformed push halts scan; prior matches still keep malformed tail verbatim.
        assert_eq!(
            find_and_delete(&[0x4c, 0x05, 0xaa, 0xbb], &[0xaa, 0xbb]),
            (vec![0x4c, 0x05, 0xaa, 0xbb], 0)
        );
        assert_eq!(
            find_and_delete(&[0x52, 0x4c, 0x05, 0xaa], &[0x52]),
            (vec![0x4c, 0x05, 0xaa], 1)
        );
    }
}
