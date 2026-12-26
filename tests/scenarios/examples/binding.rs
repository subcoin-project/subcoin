//! Concrete cross-check of `verification/verus/witness_binding.rs` against native
//! `subcoin_consensus` Script execution on mainnet block 935000 (Core v31.0).
//! Test comparison only; no formal proofs are claimed by this harness.

#[allow(dead_code, unexpected_cfgs)]
#[expect(
    clippy::large_enum_variant,
    reason = "the verified Copy type stores the signature call inline"
)]
#[path = "../../../verification/verus/witness_binding.rs"]
mod witness_binding;

use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::PathBuf,
};
use subcoin_consensus::{
    Coin, Crypto, Error, Hash, OutPoint,
    checker::SigCache,
    engine::ScriptCrypto,
    flags::{Network, ScriptFlags, script_flags},
    precheck::Block,
    spend::verify_input,
};
use subcoin_node::crypto::ScriptVerifier;

const HEIGHT: u32 = 935_000;
const BLOCK_SHA256: &str = "1919a9338cc26c94c01ae5613387266328922089405ab1464ebb2bde8c79f221";
const MAX_SERIALIZED_BYTES: usize = 4_000_000;
const MAX_RECORDED_CALLS: usize = 64;

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

struct FirstRecord {
    tx_index: usize,
    input_index: usize,
    prev_txid_hex: String,
    prev_vout: u32,
    prev_script_hex: String,
    prev_sats: u64,
    witness_sig_hex: String,
    witness_pubkey_hex: String,
    actual_preimage_hex: String,
    actual_rs_hex: String,
    actual_digest_hex: String,
    actual_ecdsa_ok: bool,
    mutated_preimage_hex: String,
    mutated_rs_hex: String,
    mutated_digest_hex: String,
    mutated_ecdsa_ok: bool,
}

struct RecordedEcdsa {
    digest: Hash,
    rs: [u8; 64],
    pubkey: Vec<u8>,
    ok: bool,
}

struct RecordingCrypto {
    inner: ScriptVerifier,
    preimages: RefCell<Vec<[u8; witness_binding::PREIMAGE_LEN]>>,
    ecdsa_calls: RefCell<Vec<RecordedEcdsa>>,
    truncated: Cell<bool>,
}

impl RecordingCrypto {
    fn new() -> Self {
        Self {
            inner: ScriptVerifier::new(),
            preimages: RefCell::new(Vec::new()),
            ecdsa_calls: RefCell::new(Vec::new()),
            truncated: Cell::new(false),
        }
    }

    fn clear(&self) {
        self.preimages.borrow_mut().clear();
        self.ecdsa_calls.borrow_mut().clear();
        self.truncated.set(false);
    }

    fn take_preimages(&self) -> Vec<[u8; witness_binding::PREIMAGE_LEN]> {
        std::mem::take(&mut *self.preimages.borrow_mut())
    }

    fn take_ecdsa(&self) -> Vec<RecordedEcdsa> {
        std::mem::take(&mut *self.ecdsa_calls.borrow_mut())
    }

    fn was_truncated(&self) -> bool {
        self.truncated.get()
    }
}

impl Crypto for RecordingCrypto {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        let digest = self.inner.sha256d(msg);
        if let Ok(preimage) = <[u8; witness_binding::PREIMAGE_LEN]>::try_from(msg) {
            let mut list = self.preimages.borrow_mut();
            if list.len() < MAX_RECORDED_CALLS {
                list.push(preimage);
            } else {
                self.truncated.set(true);
            }
        }
        digest
    }
}

impl ScriptCrypto for RecordingCrypto {
    fn sha256(&self, data: &[u8]) -> Hash {
        self.inner.sha256(data)
    }

    fn sha1(&self, data: &[u8]) -> [u8; 20] {
        self.inner.sha1(data)
    }

    fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
        self.inner.ripemd160(data)
    }

    fn verify_ecdsa(&self, digest: Hash, rs: &[u8; 64], pubkey: &[u8]) -> bool {
        let ok = self.inner.verify_ecdsa(digest, rs, pubkey);
        let mut list = self.ecdsa_calls.borrow_mut();
        if list.len() < MAX_RECORDED_CALLS
            && pubkey.len() <= witness_binding::MAX_SCRIPT_ELEMENT_SIZE
        {
            list.push(RecordedEcdsa {
                digest,
                rs: *rs,
                pubkey: pubkey.to_vec(),
                ok,
            });
        } else {
            self.truncated.set(true);
        }
        ok
    }

    fn verify_schnorr(&self, digest: Hash, sig: &[u8; 64], key: &Hash) -> bool {
        self.inner.verify_schnorr(digest, sig, key)
    }

    fn check_tweak(&self, internal: &Hash, tweak: Hash, output: &Hash, odd: bool) -> bool {
        self.inner.check_tweak(internal, tweak, output, odd)
    }
}

struct ExpectedCall<'a> {
    prepared: witness_binding::DigestAndVerifyCall<'a>,
    verify_call: witness_binding::EcdsaVerifyCall<'a>,
    compact_rs: [u8; 64],
}

fn sha256d(data: &[u8]) -> [u8; 32] {
    let first: [u8; 32] = Sha256::digest(data).into();
    Sha256::digest(first).into()
}

fn compact_size_len(value: usize) -> Result<usize, &'static str> {
    let v = u64::try_from(value).map_err(|_| "compact size exceeds u64")?;
    Ok(if v < 0xfd {
        1
    } else if v <= 0xffff {
        3
    } else if v <= 0xffff_ffff {
        5
    } else {
        9
    })
}

fn push_compact_size(out: &mut Vec<u8>, value: usize, limit: usize) -> Result<(), &'static str> {
    let width = compact_size_len(value)?;
    if out
        .len()
        .checked_add(width)
        .ok_or("compact size overflow")?
        > limit
    {
        return Err("serialized buffer exceeds limit");
    }
    let v = u64::try_from(value).map_err(|_| "compact size exceeds u64")?;
    if v < 0xfd {
        out.push(v as u8);
    } else if v <= 0xffff {
        out.push(0xfd);
        out.extend_from_slice(&(v as u16).to_le_bytes());
    } else if v <= 0xffff_ffff {
        out.push(0xfe);
        out.extend_from_slice(&(v as u32).to_le_bytes());
    } else {
        out.push(0xff);
        out.extend_from_slice(&v.to_le_bytes());
    }
    Ok(())
}

fn compute_hash_prevouts(prevouts: &[OutPoint]) -> Result<[u8; 32], &'static str> {
    let total = prevouts
        .len()
        .checked_mul(36)
        .ok_or("prevouts size overflow")?;
    if total > MAX_SERIALIZED_BYTES {
        return Err("prevouts exceed serialized limit");
    }
    let mut buf = Vec::with_capacity(total);
    for prev in prevouts {
        buf.extend_from_slice(&prev.txid);
        buf.extend_from_slice(&prev.vout.to_le_bytes());
    }
    Ok(sha256d(&buf))
}

fn compute_hash_sequence(sequences: &[u32]) -> Result<[u8; 32], &'static str> {
    let total = sequences
        .len()
        .checked_mul(4)
        .ok_or("sequences size overflow")?;
    if total > MAX_SERIALIZED_BYTES {
        return Err("sequences exceed serialized limit");
    }
    let mut buf = Vec::with_capacity(total);
    for &seq in sequences {
        buf.extend_from_slice(&seq.to_le_bytes());
    }
    Ok(sha256d(&buf))
}

fn compute_hash_outputs(outputs: &[(i64, &[u8])]) -> Result<[u8; 32], &'static str> {
    let mut total = 0usize;
    for &(value, script) in outputs {
        let _ = u64::try_from(value).map_err(|_| "negative output value")?;
        let cs_len = compact_size_len(script.len())?;
        total = total
            .checked_add(8)
            .and_then(|n| n.checked_add(cs_len))
            .and_then(|n| n.checked_add(script.len()))
            .ok_or("outputs size overflow")?;
        if total > MAX_SERIALIZED_BYTES {
            return Err("outputs exceed serialized limit");
        }
    }
    let mut buf = Vec::with_capacity(total);
    for &(value, script) in outputs {
        let sats = u64::try_from(value).map_err(|_| "negative output value")?;
        buf.extend_from_slice(&sats.to_le_bytes());
        push_compact_size(&mut buf, script.len(), MAX_SERIALIZED_BYTES)?;
        buf.extend_from_slice(script);
    }
    Ok(sha256d(&buf))
}

fn eligible_native_p2wpkh_sighash_all<'a>(
    script_sig: &[u8],
    script_pub_key: &[u8],
    witness: &[&'a [u8]],
) -> Option<([u8; 20], &'a [u8], &'a [u8])> {
    if !script_sig.is_empty() || witness.len() != 2 {
        return None;
    }
    if script_pub_key.len() != 22 || script_pub_key[0] != 0x00 || script_pub_key[1] != 0x14 {
        return None;
    }
    let sig = witness[0];
    let pubkey = witness[1];
    if sig.last() != Some(&witness_binding::SIGHASH_ALL_BYTE) {
        return None;
    }
    let key_hash: [u8; 20] = script_pub_key.get(2..22)?.try_into().ok()?;
    Some((key_hash, sig, pubkey))
}

/// Maps consensus `ScriptFlags` into `witness_binding::ScriptVerifyFlags`.
/// Core v31.0 consensus carries `DERSIG`; `LOW_S`, `STRICTENC`, `WITNESS_PUBKEYTYPE`,
/// and `NULLFAIL` are policy-only flags excluded from consensus `ScriptFlags`.
fn to_binding_flags(flags: ScriptFlags) -> witness_binding::ScriptVerifyFlags {
    witness_binding::ScriptVerifyFlags {
        dersig: flags.dersig,
        low_s: false,
        strictenc: false,
        witness_pubkeytype: false,
        nullfail: false,
    }
}

fn copy_der_int_be32(
    sig_der: witness_binding::DerSigSlice<'_>,
    mut start: usize,
    mut len: usize,
    out: &mut [u8; 64],
    half_offset: usize,
) -> Option<()> {
    while len > 0 && witness_binding::der_sig_byte(sig_der, start)? == 0x00 {
        start = start.checked_add(1)?;
        len = len.checked_sub(1)?;
    }
    if len > 32 {
        return None;
    }
    let dst_start = half_offset.checked_add(32usize.checked_sub(len)?)?;
    for i in 0..len {
        let dst = dst_start.checked_add(i)?;
        *out.get_mut(dst)? = witness_binding::der_sig_byte(sig_der, start.checked_add(i)?)?;
    }
    Some(())
}

/// Validates BIP 66 strict DER structure on `DerSigSlice` and decodes 64-byte compact `r || s`.
fn parse_strict_der_compact(sig_der: witness_binding::DerSigSlice<'_>) -> Option<[u8; 64]> {
    let der_len = sig_der.der_len;
    if !(8..=72).contains(&der_len) {
        return None;
    }
    let b = |idx: usize| witness_binding::der_sig_byte(sig_der, idx);
    if b(0)? != 0x30 || usize::from(b(1)?) != der_len.checked_sub(2)? || b(2)? != 0x02 {
        return None;
    }
    let r_len = usize::from(b(3)?);
    if r_len == 0 {
        return None;
    }
    let r_start = 4usize;
    let r_end = r_start.checked_add(r_len)?;
    if r_end.checked_add(2)? > der_len || (b(r_start)? & 0x80) != 0 {
        return None;
    }
    if r_len > 1 && b(r_start)? == 0x00 && (b(r_start.checked_add(1)?)? & 0x80) == 0 {
        return None;
    }
    if b(r_end)? != 0x02 {
        return None;
    }
    let s_len = usize::from(b(r_end.checked_add(1)?)?);
    if s_len == 0 {
        return None;
    }
    let s_start = r_end.checked_add(2)?;
    let s_end = s_start.checked_add(s_len)?;
    if s_end != der_len || (b(s_start)? & 0x80) != 0 {
        return None;
    }
    if s_len > 1 && b(s_start)? == 0x00 && (b(s_start.checked_add(1)?)? & 0x80) == 0 {
        return None;
    }

    let mut compact = [0u8; 64];
    copy_der_int_be32(sig_der, r_start, r_len, &mut compact, 0)?;
    copy_der_int_be32(sig_der, s_start, s_len, &mut compact, 32)?;
    Some(compact)
}

fn mutate_amount(sats: u64) -> u64 {
    if sats > 0 { sats - 1 } else { 1 }
}

fn build_expected_call<'a>(
    sig: &'a [u8],
    pubkey: &'a [u8],
    amount: u64,
    flags: witness_binding::ScriptVerifyFlags,
    preimage: witness_binding::P2wpkhSighashAllPreimage,
) -> Result<ExpectedCall<'a>, &'static str> {
    if !flags.dersig {
        return Err("expected DERSIG enabled for mainnet block 935000");
    }
    let call =
        witness_binding::build_witness_v0_checksig_call(sig, pubkey, amount, flags, preimage)
            .map_err(|_| "build_witness_v0_checksig_call failed")?;

    let sig_enc = witness_binding::sig_encoding_call(call);
    if sig_enc.sig != sig || sig_enc.flags != flags {
        return Err("sig_encoding_call mismatch");
    }

    let pk_enc = witness_binding::pubkey_encoding_call(call);
    if witness_binding::check_pubkey_encoding_witness_v0(pk_enc).is_err() {
        return Err("check_pubkey_encoding_witness_v0 rejected pubkey");
    }

    let prepared = match witness_binding::prepare_digest_and_ecdsa(call) {
        Ok(witness_binding::ChecksigDispatch::HashAndVerify(dv)) => dv,
        _ => return Err("prepare_digest_and_ecdsa did not produce HashAndVerify"),
    };

    let expected_sc = witness_binding::encode_p2pkh_script_code(preimage.script_code);
    if prepared.check_ecdsa.script_code != expected_sc
        || prepared.check_ecdsa.sig != sig
        || prepared.check_ecdsa.pubkey != pubkey
        || prepared.check_ecdsa.sigversion != witness_binding::SigVersion::WitnessV0
        || prepared.amount != amount
        || prepared.flags != flags
    {
        return Err("prepared call metadata mismatch");
    }

    let compact_rs =
        parse_strict_der_compact(prepared.sig_der).ok_or("signature failed strict DER parsing")?;
    let sighash = sha256d(&prepared.digest_input);
    let verify_call = witness_binding::bind_ecdsa_verify_call(prepared, sighash);

    Ok(ExpectedCall {
        prepared,
        verify_call,
        compact_rs,
    })
}

fn check_recorded_against_expected(
    preimages: &[[u8; witness_binding::PREIMAGE_LEN]],
    ecdsa_calls: &[RecordedEcdsa],
    truncated: bool,
    expected: &ExpectedCall<'_>,
    expect_ok: bool,
) -> Result<(), &'static str> {
    if truncated {
        return Err("recording buffer truncated");
    }
    if preimages.len() != 1 {
        return Err("expected exactly one 182-byte BIP143 preimage");
    }
    if ecdsa_calls.len() != 1 {
        return Err("expected exactly one ECDSA verification call");
    }
    let recorded_preimage = &preimages[0];
    let recorded_ecdsa = &ecdsa_calls[0];
    if *recorded_preimage != expected.prepared.digest_input {
        return Err("182-byte BIP143 preimage mismatch");
    }
    if recorded_ecdsa.digest != expected.verify_call.sighash {
        return Err("ECDSA sighash digest mismatch");
    }
    if recorded_ecdsa.rs != expected.compact_rs {
        return Err("ECDSA compact signature mismatch");
    }
    if recorded_ecdsa.pubkey.as_slice() != expected.verify_call.pubkey {
        return Err("ECDSA pubkey mismatch");
    }
    if recorded_ecdsa.ok != expect_ok {
        return Err("unexpected ECDSA verification outcome");
    }
    let final_res = witness_binding::finalize_witness_v0_checksig(
        false,
        expected.prepared.flags,
        recorded_ecdsa.ok,
    );
    if final_res != Ok(expect_ok) {
        return Err("finalize_witness_v0_checksig mismatch");
    }
    Ok(())
}

fn main() {
    let mut args = std::env::args_os();
    args.next();
    let dir = PathBuf::from(args.next().expect("expected block directory"));
    let record_first = match args.next() {
        None => false,
        Some(arg) => {
            assert_eq!(arg.to_str(), Some("--record-first"), "unknown argument");
            assert!(args.next().is_none(), "unexpected extra argument");
            true
        }
    };

    let mut raw = Vec::new();
    File::open(dir.join(format!("{HEIGHT}.bin")))
        .expect("failed to open block file")
        .take(MAX_SERIALIZED_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .expect("failed to read block file");
    assert!(
        raw.len() <= MAX_SERIALIZED_BYTES,
        "block exceeds 4M byte cap"
    );
    assert_eq!(format!("{:x}", Sha256::digest(&raw)), BLOCK_SHA256);

    let verifier = ScriptVerifier::new();
    let block = Block::check(&verifier, &raw, Network::Mainnet).expect("block precheck failed");
    block
        .check_witness_and_weight(&verifier, HEIGHT >= 481_824)
        .expect("witness/weight check failed");

    let flags = script_flags(Network::Mainnet, HEIGHT, &block.hash());
    assert!(
        flags.dersig && flags.witness,
        "expected DERSIG and WITNESS active at {HEIGHT}"
    );
    let binding_flags = to_binding_flags(flags);
    let recorder = RecordingCrypto::new();

    let mut available = BTreeMap::new();
    let mut same_block_txs = 0usize;
    let mut inputs_checked = 0usize;
    let mut p2wpkh_sighash_all_checked = 0usize;
    let mut amount_mutation_checked = 0usize;
    let mut first_record: Option<FirstRecord> = None;

    for (tx_idx, tx) in block.txs().iter().enumerate().skip(1) {
        let sources: Vec<_> = tx
            .inputs
            .iter()
            .map(|input| available.remove(&input.prev))
            .collect();

        if let Some(coins) = sources.into_iter().collect::<Option<Vec<Coin>>>() {
            same_block_txs += 1;
            let cache =
                SigCache::new(&recorder, tx, &coins, flags).expect("SigCache construction failed");
            let mut tx_hashes: Option<([u8; 32], [u8; 32], [u8; 32])> = None;

            for (in_idx, (txin, coin)) in tx.inputs.iter().zip(coins.iter()).enumerate() {
                recorder.clear();
                verify_input(&cache, in_idx)
                    .unwrap_or_else(|e| panic!("height={HEIGHT} tx={tx_idx} in={in_idx}: {e:?}"));
                inputs_checked += 1;

                let Some((key_hash, sig, pubkey)) =
                    eligible_native_p2wpkh_sighash_all(txin.script, &coin.script, &txin.witness)
                else {
                    continue;
                };

                let (hash_prevouts, hash_sequence, hash_outputs) = match tx_hashes {
                    Some(cached) => cached,
                    None => {
                        let prevouts: Vec<OutPoint> = tx.inputs.iter().map(|i| i.prev).collect();
                        let sequences: Vec<u32> = tx.inputs.iter().map(|i| i.sequence).collect();
                        let outputs: Vec<(i64, &[u8])> =
                            tx.outputs.iter().map(|o| (o.value, o.script)).collect();
                        let computed = (
                            compute_hash_prevouts(&prevouts).expect("hashPrevouts failed"),
                            compute_hash_sequence(&sequences).expect("hashSequence failed"),
                            compute_hash_outputs(&outputs).expect("hashOutputs failed"),
                        );
                        tx_hashes = Some(computed);
                        computed
                    }
                };

                let preimages = recorder.take_preimages();
                let ecdsa_calls = recorder.take_ecdsa();
                let truncated = recorder.was_truncated();

                let preimage = witness_binding::P2wpkhSighashAllPreimage {
                    version: tx.version,
                    hash_prevouts,
                    hash_sequence,
                    outpoint: witness_binding::OutPoint {
                        txid: txin.prev.txid,
                        vout: txin.prev.vout,
                    },
                    script_code: witness_binding::P2pkhScriptCode {
                        pubkey_hash: key_hash,
                    },
                    amount: coin.sats,
                    sequence: txin.sequence,
                    hash_outputs,
                    locktime: tx.lock_time,
                    hashtype: witness_binding::SighashAll::All,
                };

                let expected = build_expected_call(sig, pubkey, coin.sats, binding_flags, preimage)
                    .unwrap_or_else(|e| panic!("tx={tx_idx} in={in_idx}: {e}"));
                check_recorded_against_expected(
                    &preimages,
                    &ecdsa_calls,
                    truncated,
                    &expected,
                    true,
                )
                .unwrap_or_else(|e| panic!("tx={tx_idx} in={in_idx}: {e}"));

                let captured = &preimages[0];
                assert!(
                    captured[witness_binding::OUTPOINT_TXID_OFF
                        ..witness_binding::OUTPOINT_TXID_OFF + 32]
                        == txin.prev.txid,
                    "outpoint txid mismatch at tx={tx_idx} in={in_idx}"
                );
                assert!(
                    captured[witness_binding::OUTPOINT_VOUT_OFF
                        ..witness_binding::OUTPOINT_VOUT_OFF + 4]
                        == txin.prev.vout.to_le_bytes(),
                    "outpoint vout mismatch at tx={tx_idx} in={in_idx}"
                );
                assert!(
                    captured[witness_binding::AMOUNT_OFF..witness_binding::AMOUNT_OFF + 8]
                        == coin.sats.to_le_bytes(),
                    "amount bytes mismatch at tx={tx_idx} in={in_idx}"
                );
                p2wpkh_sighash_all_checked += 1;

                {
                    let mutated_amount = mutate_amount(coin.sats);
                    let mut mutated_coins = coins.clone();
                    mutated_coins[in_idx].sats = mutated_amount;

                    let mutated_cache = SigCache::new(&recorder, tx, &mutated_coins, flags)
                        .expect("mutated SigCache construction failed");
                    recorder.clear();
                    let mutated_res = verify_input(&mutated_cache, in_idx);
                    assert!(
                        matches!(mutated_res, Err(Error::Invalid(_))),
                        "mutated amount unexpectedly passed at tx={tx_idx} in={in_idx}"
                    );

                    let mut_preimages = recorder.take_preimages();
                    let mut_ecdsa = recorder.take_ecdsa();
                    let mut_truncated = recorder.was_truncated();

                    let mutated_preimage = witness_binding::with_amount(preimage, mutated_amount);
                    let mutated_expected = build_expected_call(
                        sig,
                        pubkey,
                        mutated_amount,
                        binding_flags,
                        mutated_preimage,
                    )
                    .unwrap_or_else(|e| panic!("mutated tx={tx_idx} in={in_idx}: {e}"));
                    check_recorded_against_expected(
                        &mut_preimages,
                        &mut_ecdsa,
                        mut_truncated,
                        &mutated_expected,
                        false,
                    )
                    .unwrap_or_else(|e| panic!("mutated tx={tx_idx} in={in_idx}: {e}"));

                    let mut_captured = &mut_preimages[0];
                    assert!(
                        mut_captured != captured,
                        "mutated preimage identical at tx={tx_idx} in={in_idx}"
                    );
                    assert!(
                        mut_captured[witness_binding::AMOUNT_OFF..witness_binding::AMOUNT_OFF + 8]
                            == mutated_amount.to_le_bytes(),
                        "mutated amount bytes mismatch at tx={tx_idx} in={in_idx}"
                    );
                    assert!(
                        mut_captured[..witness_binding::AMOUNT_OFF]
                            == captured[..witness_binding::AMOUNT_OFF]
                            && mut_captured[witness_binding::AMOUNT_OFF + 8..]
                                == captured[witness_binding::AMOUNT_OFF + 8..],
                        "non-amount preimage bytes changed at tx={tx_idx} in={in_idx}"
                    );
                    assert!(
                        mut_ecdsa[0].digest != expected.verify_call.sighash,
                        "mutated sighash identical at tx={tx_idx} in={in_idx}"
                    );
                    assert!(
                        mut_ecdsa[0].rs == expected.compact_rs,
                        "mutated compact signature changed at tx={tx_idx} in={in_idx}"
                    );
                    amount_mutation_checked += 1;
                    if first_record.is_none() {
                        first_record = Some(FirstRecord {
                            tx_index: tx_idx,
                            input_index: in_idx,
                            prev_txid_hex: hex_lower(&txin.prev.txid),
                            prev_vout: txin.prev.vout,
                            prev_script_hex: hex_lower(&coin.script),
                            prev_sats: coin.sats,
                            witness_sig_hex: hex_lower(sig),
                            witness_pubkey_hex: hex_lower(pubkey),
                            actual_preimage_hex: hex_lower(captured),
                            actual_rs_hex: hex_lower(&ecdsa_calls[0].rs),
                            actual_digest_hex: hex_lower(&ecdsa_calls[0].digest),
                            actual_ecdsa_ok: ecdsa_calls[0].ok,
                            mutated_preimage_hex: hex_lower(mut_captured),
                            mutated_rs_hex: hex_lower(&mut_ecdsa[0].rs),
                            mutated_digest_hex: hex_lower(&mut_ecdsa[0].digest),
                            mutated_ecdsa_ok: mut_ecdsa[0].ok,
                        });
                    }
                }
            }
        }

        for (vout, out) in tx.outputs.iter().enumerate() {
            let key = OutPoint {
                txid: tx.txid,
                vout: vout.try_into().expect("vout exceeds u32"),
            };
            assert!(
                available
                    .insert(
                        key,
                        Coin {
                            height: HEIGHT,
                            coinbase: false,
                            sats: out.value.try_into().expect("negative output value"),
                            script: out.script.to_vec(),
                        },
                    )
                    .is_none(),
                "duplicate outpoint in block {HEIGHT}"
            );
        }
    }

    assert_eq!(
        (
            same_block_txs,
            inputs_checked,
            p2wpkh_sighash_all_checked,
            amount_mutation_checked
        ),
        (544, 544, 544, 544)
    );

    println!(
        "height={HEIGHT} txs={} same_block_txs={same_block_txs} inputs_checked={inputs_checked} p2wpkh_sighash_all_checked={p2wpkh_sighash_all_checked} amount_mutation_checked={amount_mutation_checked}",
        block.txs().len()
    );
    if record_first {
        let rec = first_record.expect("no eligible p2wpkh spend recorded");
        println!("height={HEIGHT}");
        println!("block_hash={}", hex_lower(&block.hash()));
        println!("tx_index={}", rec.tx_index);
        println!("input_index={}", rec.input_index);
        println!("prev_txid_hex={}", rec.prev_txid_hex);
        println!("prev_vout={}", rec.prev_vout);
        println!("prev_script_hex={}", rec.prev_script_hex);
        println!("prev_sats={}", rec.prev_sats);
        println!("sig_version=witness_v0");
        println!("flags_dersig={}", binding_flags.dersig);
        println!("flags_low_s={}", binding_flags.low_s);
        println!("flags_strictenc={}", binding_flags.strictenc);
        println!(
            "flags_witness_pubkeytype={}",
            binding_flags.witness_pubkeytype
        );
        println!("flags_nullfail={}", binding_flags.nullfail);
        println!("witness_sig_hex={}", rec.witness_sig_hex);
        println!("witness_pubkey_hex={}", rec.witness_pubkey_hex);
        println!("actual_preimage_hex={}", rec.actual_preimage_hex);
        println!("actual_rs_hex={}", rec.actual_rs_hex);
        println!("actual_digest_hex={}", rec.actual_digest_hex);
        println!("actual_ecdsa_ok={}", rec.actual_ecdsa_ok);
        println!("mutated_preimage_hex={}", rec.mutated_preimage_hex);
        println!("mutated_rs_hex={}", rec.mutated_rs_hex);
        println!("mutated_digest_hex={}", rec.mutated_digest_hex);
        println!("mutated_ecdsa_ok={}", rec.mutated_ecdsa_ok);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GX: [u8; 32] = [
        0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87, 0x0b,
        0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16, 0xf8,
        0x17, 0x98,
    ];
    const GX_PLUS_ONE: [u8; 32] = [
        0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87, 0x0b,
        0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16, 0xf8,
        0x17, 0x99,
    ];

    fn make_der_sig(r: &[u8], s: &[u8], hashtype: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(6 + r.len() + s.len() + 1);
        out.push(0x30);
        out.push((4 + r.len() + s.len()) as u8);
        out.push(0x02);
        out.push(r.len() as u8);
        out.extend_from_slice(r);
        out.push(0x02);
        out.push(s.len() as u8);
        out.extend_from_slice(s);
        out.push(hashtype);
        out
    }

    #[test]
    fn compact_size_canonical_boundaries_and_limit() {
        let mut buf = Vec::new();
        push_compact_size(&mut buf, 0, 32).unwrap();
        push_compact_size(&mut buf, 252, 32).unwrap();
        push_compact_size(&mut buf, 253, 32).unwrap();
        push_compact_size(&mut buf, 0xffff, 32).unwrap();
        push_compact_size(&mut buf, 0x1_0000, 32).unwrap();
        assert_eq!(
            buf,
            vec![
                0x00, 0xfc, 0xfd, 0xfd, 0x00, 0xfd, 0xff, 0xff, 0xfe, 0x00, 0x00, 0x01, 0x00,
            ]
        );
        let full = buf.len();
        assert!(push_compact_size(&mut buf, 0, full).is_err());
    }

    #[test]
    fn independent_bip143_hashes_and_validation() {
        let prevouts = [
            OutPoint {
                txid: [0x11; 32],
                vout: 0,
            },
            OutPoint {
                txid: [0x22; 32],
                vout: 7,
            },
        ];
        let mut raw_prev = Vec::new();
        raw_prev.extend_from_slice(&[0x11; 32]);
        raw_prev.extend_from_slice(&0u32.to_le_bytes());
        raw_prev.extend_from_slice(&[0x22; 32]);
        raw_prev.extend_from_slice(&7u32.to_le_bytes());
        assert_eq!(
            compute_hash_prevouts(&prevouts).unwrap(),
            sha256d(&raw_prev)
        );

        let seqs = [0xffff_fffe, 0xffff_ffff];
        let mut raw_seq = Vec::new();
        raw_seq.extend_from_slice(&0xffff_fffeu32.to_le_bytes());
        raw_seq.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        assert_eq!(compute_hash_sequence(&seqs).unwrap(), sha256d(&raw_seq));

        let big_script = [0xaa; 253];
        let outputs: [(i64, &[u8]); 2] = [(50_000, &[0x51]), (0, &big_script)];
        let mut raw_out = Vec::new();
        raw_out.extend_from_slice(&50_000u64.to_le_bytes());
        raw_out.push(0x01);
        raw_out.push(0x51);
        raw_out.extend_from_slice(&0u64.to_le_bytes());
        raw_out.extend_from_slice(&[0xfd, 0xfd, 0x00]);
        raw_out.extend_from_slice(&big_script);
        assert_eq!(compute_hash_outputs(&outputs).unwrap(), sha256d(&raw_out));

        assert!(compute_hash_outputs(&[(-1, &[0x51])]).is_err());
        assert!(compute_hash_outputs(&[(i64::MIN, &[])]).is_err());
    }

    #[test]
    fn strict_der_compact_vectors_and_rejections() {
        let sig_gx = make_der_sig(&GX, &GX_PLUS_ONE, witness_binding::SIGHASH_ALL_BYTE);
        let d = witness_binding::DerSigSlice {
            raw_sig: &sig_gx,
            der_len: sig_gx.len() - 1,
        };
        let compact = parse_strict_der_compact(d).unwrap();
        assert_eq!(&compact[..32], &GX);
        assert_eq!(&compact[32..], &GX_PLUS_ONE);

        // Max 72-byte strict DER with 33-byte high-bit r and s.
        let mut r33 = [0x80u8; 33];
        r33[0] = 0x00;
        let mut s33 = [0xffu8; 33];
        s33[0] = 0x00;
        let sig72 = make_der_sig(&r33, &s33, witness_binding::SIGHASH_ALL_BYTE);
        let compact72 = parse_strict_der_compact(witness_binding::DerSigSlice {
            raw_sig: &sig72,
            der_len: sig72.len() - 1,
        })
        .unwrap();
        assert_eq!(&compact72[..32], &[0x80u8; 32]);
        assert_eq!(&compact72[32..], &[0xffu8; 32]);

        // Reject non-canonical padding, negative integer, wrong total length, and bad der_len.
        let bad_cases: [&[u8]; 5] = [
            &[0x30, 0x07, 0x02, 0x02, 0x00, 0x01, 0x02, 0x01, 0x02],
            &[0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x02],
            &[0x30, 0x05, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02],
            &[0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01],
            &[],
        ];
        for case in bad_cases {
            assert!(
                parse_strict_der_compact(witness_binding::DerSigSlice {
                    raw_sig: case,
                    der_len: case.len(),
                })
                .is_none()
            );
        }
        assert!(
            parse_strict_der_compact(witness_binding::DerSigSlice {
                raw_sig: &sig_gx[..8],
                der_len: 10,
            })
            .is_none()
        );
    }

    #[test]
    fn eligible_p2wpkh_filter_vectors() {
        let mut spk = [0u8; 22];
        spk[0] = 0x00;
        spk[1] = 0x14;
        spk[2..].fill(0x5a);
        let sig = [0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02, 0x01];
        let pk = [0x02u8; 33];

        let (kh, s, p) = eligible_native_p2wpkh_sighash_all(&[], &spk, &[&sig, &pk]).unwrap();
        assert_eq!(kh, [0x5a; 20]);
        assert_eq!(s, &sig);
        assert_eq!(p, &pk);

        assert!(eligible_native_p2wpkh_sighash_all(&[0x16], &spk, &[&sig, &pk]).is_none());
        assert!(eligible_native_p2wpkh_sighash_all(&[], &[0x51, 0x20], &[&sig, &pk]).is_none());
        assert!(eligible_native_p2wpkh_sighash_all(&[], &spk, &[&sig]).is_none());
        assert!(eligible_native_p2wpkh_sighash_all(&[], &spk, &[&[], &pk]).is_none());
        let mut non_all = sig;
        non_all[8] = 0x81;
        assert!(eligible_native_p2wpkh_sighash_all(&[], &spk, &[&non_all, &pk]).is_none());
    }

    #[test]
    fn recording_crypto_and_amount_mutation_binding() {
        let recorder = RecordingCrypto::new();
        let mut pk = [0u8; 33];
        pk[0] = 0x02;
        pk[1..].copy_from_slice(&GX);
        let sig = make_der_sig(&GX, &GX_PLUS_ONE, witness_binding::SIGHASH_ALL_BYTE);
        let flags = to_binding_flags(ScriptFlags {
            p2sh: true,
            dersig: true,
            cltv: true,
            csv: true,
            witness: true,
            nulldummy: true,
            taproot: true,
        });

        let mut digest = [0u8; 32];
        digest[31] = 1;
        let compact = parse_strict_der_compact(witness_binding::DerSigSlice {
            raw_sig: &sig,
            der_len: sig.len() - 1,
        })
        .unwrap();
        assert!(recorder.verify_ecdsa(digest, &compact, &pk));
        let mut bad_digest = digest;
        bad_digest[31] = 2;
        assert!(!recorder.verify_ecdsa(bad_digest, &compact, &pk));
        let calls = recorder.take_ecdsa();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].ok && !calls[1].ok);
        assert_eq!(calls[0].rs, compact);
        assert_eq!(calls[0].pubkey.as_slice(), &pk);

        // Non-182-byte sha256d calls are not captured; 182-byte preimages are captured.
        let _ = recorder.sha256d(&[0u8; 181]);
        assert!(recorder.take_preimages().is_empty());

        let preimage = witness_binding::P2wpkhSighashAllPreimage {
            version: 2,
            hash_prevouts: compute_hash_prevouts(&[OutPoint {
                txid: [0x11; 32],
                vout: 1,
            }])
            .unwrap(),
            hash_sequence: compute_hash_sequence(&[0xffff_fffe]).unwrap(),
            outpoint: witness_binding::OutPoint {
                txid: [0x11; 32],
                vout: 1,
            },
            script_code: witness_binding::P2pkhScriptCode {
                pubkey_hash: [0x33; 20],
            },
            amount: 100_000,
            sequence: 0xffff_fffe,
            hash_outputs: compute_hash_outputs(&[(99_000, &[0x51])]).unwrap(),
            locktime: 935_000,
            hashtype: witness_binding::SighashAll::All,
        };
        let orig = build_expected_call(&sig, &pk, 100_000, flags, preimage).unwrap();
        let mut_amt = mutate_amount(100_000);
        assert_eq!(mut_amt, 99_999);
        assert_eq!(mutate_amount(0), 1);
        let mutated = build_expected_call(
            &sig,
            &pk,
            mut_amt,
            flags,
            witness_binding::with_amount(preimage, mut_amt),
        )
        .unwrap();

        recorder.clear();
        let h_mut = recorder.sha256d(&mutated.prepared.digest_input);
        let _ = recorder.verify_ecdsa(h_mut, &mutated.compact_rs, &pk);
        let captured_preimages = recorder.take_preimages();
        let captured_ecdsa = recorder.take_ecdsa();
        assert!(
            check_recorded_against_expected(
                &captured_preimages,
                &captured_ecdsa,
                recorder.was_truncated(),
                &mutated,
                false,
            )
            .is_ok()
        );
        assert_ne!(captured_preimages[0], orig.prepared.digest_input);
        assert_eq!(
            &captured_preimages[0][witness_binding::AMOUNT_OFF..witness_binding::AMOUNT_OFF + 8],
            &mut_amt.to_le_bytes()
        );
        assert_eq!(
            &captured_preimages[0][..witness_binding::AMOUNT_OFF],
            &orig.prepared.digest_input[..witness_binding::AMOUNT_OFF]
        );
        assert_eq!(
            &captured_preimages[0][witness_binding::AMOUNT_OFF + 8..],
            &orig.prepared.digest_input[witness_binding::AMOUNT_OFF + 8..]
        );

        // Negative control 1: recorded mutated preimage must fail against original expected call.
        assert!(
            check_recorded_against_expected(
                &captured_preimages,
                &captured_ecdsa,
                recorder.was_truncated(),
                &orig,
                false,
            )
            .is_err()
        );
        // Converse: original recorded preimage must fail against mutated expected call.
        recorder.clear();
        let h_orig = recorder.sha256d(&orig.prepared.digest_input);
        let _ = recorder.verify_ecdsa(h_orig, &orig.compact_rs, &pk);
        let orig_preimages = recorder.take_preimages();
        let orig_ecdsa = recorder.take_ecdsa();
        assert!(
            check_recorded_against_expected(
                &orig_preimages,
                &orig_ecdsa,
                recorder.was_truncated(),
                &mutated,
                false,
            )
            .is_err()
        );

        // Negative control 2: real production flag enforcement (`dersig`) via `verify_input`
        // on a non-strict-DER signature (extra leading zero in `r`, accepted by lax DER,
        // rejected before ECDSA under `dersig = true`), plus hashtype corruption.
        let mut non_strict_der = Vec::new();
        let mut r_padded = vec![0x00u8, 0x00u8];
        r_padded.extend_from_slice(&GX);
        let mut s_bytes = vec![0x00u8];
        s_bytes.extend_from_slice(&GX_PLUS_ONE);
        non_strict_der.push(0x30);
        non_strict_der.push((2 + r_padded.len() + 2 + s_bytes.len()) as u8);
        non_strict_der.push(0x02);
        non_strict_der.push(r_padded.len() as u8);
        non_strict_der.extend_from_slice(&r_padded);
        non_strict_der.push(0x02);
        non_strict_der.push(s_bytes.len() as u8);
        non_strict_der.extend_from_slice(&s_bytes);
        non_strict_der.push(witness_binding::SIGHASH_ALL_BYTE);

        let mut script_sig = Vec::new();
        script_sig.push(non_strict_der.len() as u8);
        script_sig.extend_from_slice(&non_strict_der);
        let mut script_pubkey = Vec::new();
        script_pubkey.push(pk.len() as u8);
        script_pubkey.extend_from_slice(&pk);
        script_pubkey.push(0xac); // OP_CHECKSIG

        let dummy_tx = subcoin_consensus::wiretx::Tx {
            version: 2,
            lock_time: 0,
            inputs: vec![subcoin_consensus::wiretx::TxIn {
                prev: OutPoint {
                    txid: [0x11; 32],
                    vout: 0,
                },
                script: &script_sig,
                sequence: 0xffff_ffff,
                witness: Vec::new(),
            }],
            outputs: vec![subcoin_consensus::wiretx::TxOut {
                value: 1_000,
                script: &[0x51],
            }],
            txid: [0x22; 32],
            wtxid: [0x22; 32],
            stripped: 120,
            total: 120,
        };
        let dummy_coins = vec![Coin {
            sats: 2_000,
            height: 1,
            coinbase: false,
            script: script_pubkey,
        }];
        let lax_flags = ScriptFlags {
            p2sh: true,
            dersig: false,
            cltv: true,
            csv: true,
            witness: true,
            nulldummy: true,
            taproot: true,
        };
        let strict_flags = ScriptFlags {
            dersig: true,
            ..lax_flags
        };

        // Under dersig=false, lax DER parses the signature and invokes verify_ecdsa.
        recorder.clear();
        let lax_cache = SigCache::new(&recorder, &dummy_tx, &dummy_coins, lax_flags).unwrap();
        let _ = verify_input(&lax_cache, 0);
        assert_eq!(
            recorder.take_ecdsa().len(),
            1,
            "dersig=false should reach verify_ecdsa on lax-valid DER"
        );

        // Under dersig=true, strict DER rejects before invoking verify_ecdsa.
        recorder.clear();
        let strict_cache = SigCache::new(&recorder, &dummy_tx, &dummy_coins, strict_flags).unwrap();
        let strict_res = verify_input(&strict_cache, 0);
        assert!(
            matches!(strict_res, Err(Error::Invalid(_))),
            "dersig=true must reject non-strict DER"
        );
        assert!(
            recorder.take_ecdsa().is_empty(),
            "dersig=true must reject before invoking verify_ecdsa"
        );

        let mut bad_hashtype_expected =
            build_expected_call(&sig, &pk, 100_000, flags, preimage).unwrap();
        let last_idx = bad_hashtype_expected.prepared.digest_input.len() - 1;
        bad_hashtype_expected.prepared.digest_input[last_idx] ^= 0x02;
        assert!(
            check_recorded_against_expected(
                &orig_preimages,
                &orig_ecdsa,
                false,
                &bad_hashtype_expected,
                false,
            )
            .is_err()
        );
    }
}
