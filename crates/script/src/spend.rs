use alloc::vec::Vec;

use crate::checker::SigCache;
use crate::control::verify_control_commitment;
use crate::engine::{EvalContext, ScriptCrypto, SignatureChecker};
use crate::eval::eval;
use crate::fragment::ScriptVersion;
use crate::number::cast_to_bool;
use crate::push::{MAX_SCRIPT_ELEMENT_SIZE, is_push_only, scan_tapscript_op_success};
use crate::stack::Stack;
use crate::witness::{
    self, TaprootLeafKind, WitnessDispatch, WitnessError, WitnessFlags, WitnessTarget,
};
use crate::{Error, Hash};

const OP_DUP: u8 = 0x76;
const OP_EQUALVERIFY: u8 = 0x88;
const OP_HASH160: u8 = 0xa9;
const OP_CHECKSIG: u8 = 0xac;
const MAX_STACK_SIZE: usize = 1000;
const VALIDATION_WEIGHT_OFFSET: i64 = 50;

/// Verifies input `index` against its aligned UTXO coin under consensus Script rules.
pub fn verify_input(cache: &SigCache<'_, impl ScriptCrypto>, index: usize) -> Result<(), Error> {
    let tx = cache.tx();
    let coins = cache.coins();
    if tx.inputs.len() != coins.len() {
        return Err(Error::Invalid("input and coin counts differ"));
    }
    let txin = tx
        .inputs
        .get(index)
        .ok_or(Error::Invalid("input index out of bounds"))?;
    let coin = coins
        .get(index)
        .ok_or(Error::Invalid("coin index out of bounds"))?;
    let flags = cache.flags();
    let witness_flags = WitnessFlags {
        p2sh: flags.p2sh,
        witness: flags.witness,
        taproot: flags.taproot,
    };
    witness_flags.validate().map_err(map_witness_error)?;

    let crypto = cache.crypto();
    let base_checker = cache.input(index, None, None)?;
    let p2sh = flags.p2sh && witness::is_p2sh(&coin.script);

    let mut stack = Stack::new();
    eval(
        &make_ctx(cache, txin.sequence, ScriptVersion::Base, txin.script),
        &mut stack,
        None,
        crypto,
        &base_checker,
    )?;
    let stack_copy = p2sh.then(|| stack.clone());

    eval(
        &make_ctx(cache, txin.sequence, ScriptVersion::Base, &coin.script),
        &mut stack,
        None,
        crypto,
        &base_checker,
    )?;
    check_stack_true(&stack)?;

    let redeem_script = if p2sh {
        if !is_push_only(txin.script) {
            return Err(Error::Invalid("SIG_PUSHONLY"));
        }
        let mut p2sh_stack = stack_copy.ok_or(Error::Invalid("missing p2sh stack copy"))?;
        let redeem = p2sh_stack
            .pop()
            .ok_or(Error::Invalid("empty stack for p2sh redeem script"))?;
        eval(
            &make_ctx(cache, txin.sequence, ScriptVersion::Base, &redeem),
            &mut p2sh_stack,
            None,
            crypto,
            &base_checker,
        )?;
        check_stack_true(&p2sh_stack)?;
        Some(redeem)
    } else {
        None
    };

    let target = match redeem_script.as_deref() {
        Some(redeem_script) => WitnessTarget::P2sh { redeem_script },
        None => WitnessTarget::Bare {
            script_pub_key: &coin.script,
        },
    };

    let Some(dispatch) =
        witness::dispatch_script_witness(txin.script, target, &txin.witness, witness_flags)
            .map_err(map_witness_error)?
    else {
        return Ok(());
    };

    match dispatch {
        WitnessDispatch::V0KeyHash {
            key_hash,
            signature,
            pubkey,
        } => {
            let script = p2wpkh_script(key_hash);
            execute_witness_script(
                cache,
                txin.sequence,
                &[signature, pubkey],
                &script,
                ScriptVersion::WitnessV0,
                None,
                &base_checker,
            )
        }
        WitnessDispatch::V0ScriptHash {
            script_hash,
            witness_script,
            stack,
        } => {
            if crypto.sha256(witness_script) != *script_hash {
                return Err(Error::Invalid("WITNESS_PROGRAM_MISMATCH"));
            }
            execute_witness_script(
                cache,
                txin.sequence,
                stack,
                witness_script,
                ScriptVersion::WitnessV0,
                None,
                &base_checker,
            )
        }
        WitnessDispatch::TaprootKeyPath {
            output_key,
            signature,
            annex,
        } => {
            let checker = cache.input(index, annex, None)?;
            checker.check_schnorr(signature, output_key, u32::MAX)
        }
        WitnessDispatch::TaprootScriptPath {
            output_key,
            control,
            script,
            stack,
            annex,
            ..
        } => {
            let sha256 = |data: &[u8]| crypto.sha256(data);
            let check_tweak = |internal: &Hash, tweak: &Hash, output: &Hash, parity: u8| {
                crypto.check_tweak(internal, *tweak, output, parity != 0)
            };
            let verified = verify_control_commitment(
                &control,
                script,
                output_key,
                false,
                &sha256,
                &check_tweak,
            )?;
            match verified.leaf_kind {
                TaprootLeafKind::Unknown(_) => Ok(()),
                TaprootLeafKind::Tapscript => {
                    if scan_tapscript_op_success(script)
                        .map_err(|_| Error::Invalid("BAD_OPCODE"))?
                        .is_some()
                    {
                        return Ok(());
                    }
                    let budget = tapscript_budget(&txin.witness)?;
                    let checker = cache.input(index, annex, Some(verified.tapleaf_hash))?;
                    execute_witness_script(
                        cache,
                        txin.sequence,
                        stack,
                        script,
                        ScriptVersion::Tapscript,
                        Some(budget),
                        &checker,
                    )
                }
            }
        }
        WitnessDispatch::TaprootUnactivated { .. }
        | WitnessDispatch::PayToAnchor
        | WitnessDispatch::UnknownVersion { .. } => Ok(()),
    }
}

fn make_ctx<'a>(
    cache: &SigCache<'_, impl ScriptCrypto>,
    sequence: u32,
    version: ScriptVersion,
    script: &'a [u8],
) -> EvalContext<'a> {
    let tx = cache.tx();
    EvalContext {
        version,
        flags: cache.flags(),
        tx_version: tx.version,
        lock_time: tx.lock_time,
        sequence,
        script,
    }
}

fn check_stack_true(stack: &Stack) -> Result<(), Error> {
    let top = stack.last().ok_or(Error::Invalid("EVAL_FALSE"))?;
    if !cast_to_bool(AsRef::<[u8]>::as_ref(top)) {
        return Err(Error::Invalid("EVAL_FALSE"));
    }
    Ok(())
}

fn p2wpkh_script(key_hash: &[u8; 20]) -> [u8; 25] {
    let mut script = [0u8; 25];
    script[0] = OP_DUP;
    script[1] = OP_HASH160;
    script[2] = 0x14;
    script[3..23].copy_from_slice(key_hash);
    script[23] = OP_EQUALVERIFY;
    script[24] = OP_CHECKSIG;
    script
}

fn execute_witness_script(
    cache: &SigCache<'_, impl ScriptCrypto>,
    sequence: u32,
    items: &[&[u8]],
    script: &[u8],
    version: ScriptVersion,
    budget: Option<i64>,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    if version == ScriptVersion::Tapscript && items.len() > MAX_STACK_SIZE {
        return Err(Error::Invalid("STACK_SIZE"));
    }
    for item in items {
        if item.len() > MAX_SCRIPT_ELEMENT_SIZE {
            return Err(Error::Invalid("PUSH_SIZE"));
        }
    }
    let mut stack = Stack::new();
    for item in items {
        stack.push(Vec::from(*item));
    }
    eval(
        &make_ctx(cache, sequence, version, script),
        &mut stack,
        budget,
        cache.crypto(),
        checker,
    )?;
    if stack.len() != 1 {
        return Err(Error::Invalid("CLEANSTACK"));
    }
    check_stack_true(&stack)
}

fn compact_size_len(n: usize) -> Result<usize, Error> {
    let n = u64::try_from(n).map_err(|_| Error::Invalid("compact size overflow"))?;
    Ok(if n < 253 {
        1
    } else if n <= 0xffff {
        3
    } else if n <= 0xffff_ffff {
        5
    } else {
        9
    })
}

fn tapscript_budget(witness: &[&[u8]]) -> Result<i64, Error> {
    let mut size = compact_size_len(witness.len())?;
    for item in witness {
        size = size
            .checked_add(compact_size_len(item.len())?)
            .and_then(|n| n.checked_add(item.len()))
            .ok_or(Error::Invalid("witness serialized size overflow"))?;
    }
    i64::try_from(size)
        .ok()
        .and_then(|n| n.checked_add(VALIDATION_WEIGHT_OFFSET))
        .ok_or(Error::Invalid("tapscript validation budget overflow"))
}

fn map_witness_error(err: WitnessError) -> Error {
    Error::Invalid(match err {
        WitnessError::WitnessRequiresP2sh => "witness verification requires p2sh",
        WitnessError::WitnessDisabled => "witness verification is disabled",
        WitnessError::P2shDisabled => "p2sh disabled",
        WitnessError::UnresolvedP2sh => "unresolved p2sh scriptPubKey",
        WitnessError::WitnessMalleated => "WITNESS_MALLEATED",
        WitnessError::WitnessMalleatedP2sh => "WITNESS_MALLEATED_P2SH",
        WitnessError::WitnessUnexpected => "WITNESS_UNEXPECTED",
        WitnessError::EmptyWitness => "WITNESS_PROGRAM_WITNESS_EMPTY",
        WitnessError::ProgramWrongLength => "WITNESS_PROGRAM_WRONG_LENGTH",
        WitnessError::ProgramMismatch => "WITNESS_PROGRAM_MISMATCH",
        WitnessError::TaprootWrongControlSize => "TAPROOT_WRONG_CONTROL_SIZE",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flags::ScriptFlags;
    use crate::wiretx::{Tx, TxIn, TxOut};
    use crate::{Coin, Crypto, OutPoint};
    use alloc::vec;
    use core::cell::RefCell;

    const ALL: ScriptFlags = ScriptFlags {
        p2sh: true,
        dersig: true,
        cltv: true,
        csv: true,
        witness: true,
        nulldummy: true,
        taproot: true,
    };
    const DER_SIG: &[u8] = &[0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01, 0x01];
    const PUBKEY: &[u8] = &[0x02; 33];

    struct MockCrypto {
        ecdsa_ok: bool,
        tweak_ok: bool,
        schnorr_digests: RefCell<Vec<Hash>>,
        tweak_parity: RefCell<Option<bool>>,
    }

    impl MockCrypto {
        fn new(ecdsa_ok: bool, tweak_ok: bool) -> Self {
            Self {
                ecdsa_ok,
                tweak_ok,
                schnorr_digests: RefCell::new(Vec::new()),
                tweak_parity: RefCell::new(None),
            }
        }
    }

    fn mix_hash(tag: u8, data: &[u8]) -> Hash {
        let mut s = [
            0x6a09_e667_f3bc_c908u64 ^ tag as u64,
            0xbb67_ae85_84ca_a73b,
            0x3c6e_f372_fe94_f82b,
            0xa54f_f53a_5f1d_36f1,
        ];
        for (i, &b) in data.iter().enumerate() {
            let l = i & 3;
            s[l] = s[l]
                .wrapping_add((b as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                .rotate_left(17)
                ^ s[(l + 1) & 3].wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        let mut out = [0u8; 32];
        for r in 0..4 {
            let w = s[r]
                .wrapping_add((data.len() as u64).wrapping_mul(0x94d0_49bb_1331_11eb))
                .rotate_left(29)
                ^ s[(r + 3) & 3];
            out[r * 8..(r + 1) * 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    impl Crypto for MockCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            let h = self.sha256(msg);
            self.sha256(&h)
        }
    }

    impl ScriptCrypto for MockCrypto {
        fn sha256(&self, data: &[u8]) -> Hash {
            mix_hash(0, data)
        }
        fn sha1(&self, data: &[u8]) -> [u8; 20] {
            mix_hash(1, data)[..20].try_into().unwrap()
        }
        fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
            mix_hash(2, data)[..20].try_into().unwrap()
        }
        fn verify_ecdsa(&self, _: Hash, _: &[u8; 64], _: &[u8]) -> bool {
            self.ecdsa_ok
        }
        fn verify_schnorr(&self, digest: Hash, sig: &[u8; 64], _: &Hash) -> bool {
            self.schnorr_digests.borrow_mut().push(digest);
            sig[0] != 0
        }
        fn check_tweak(&self, _: &Hash, _: Hash, _: &Hash, odd: bool) -> bool {
            *self.tweak_parity.borrow_mut() = Some(odd);
            self.tweak_ok
        }
    }

    fn p2sh_spk(c: &MockCrypto, redeem: &[u8]) -> [u8; 23] {
        let mut s = [0u8; 23];
        s[0] = OP_HASH160;
        s[1] = 0x14;
        s[2..22].copy_from_slice(&c.ripemd160(&c.sha256(redeem)));
        s[22] = 0x87;
        s
    }

    fn wit_spk(ver_op: u8, prog: &[u8]) -> Vec<u8> {
        let mut s = Vec::with_capacity(2 + prog.len());
        s.push(ver_op);
        s.push(prog.len() as u8);
        s.extend_from_slice(prog);
        s
    }

    fn push_min(data: &[u8]) -> Vec<u8> {
        let mut s = Vec::with_capacity(1 + data.len());
        s.push(data.len() as u8);
        s.extend_from_slice(data);
        s
    }

    fn run(
        c: &MockCrypto,
        flags: ScriptFlags,
        sig: &[u8],
        spk: &[u8],
        wit: Vec<&[u8]>,
    ) -> Result<(), Error> {
        let tx = Tx {
            version: 2,
            inputs: vec![TxIn {
                prev: OutPoint {
                    txid: [0x11; 32],
                    vout: 0,
                },
                script: sig,
                sequence: u32::MAX,
                witness: wit,
            }],
            outputs: vec![TxOut {
                value: 1_000,
                script: &[0x51],
            }],
            lock_time: 0,
            txid: [0x22; 32],
            wtxid: [0x33; 32],
            stripped: 60,
            total: 60,
        };
        let coins = [Coin {
            sats: 2_000,
            height: 1,
            coinbase: false,
            script: Vec::from(spk),
        }];
        let cache = SigCache::new(c, &tx, &coins, flags)?;
        verify_input(&cache, 0)
    }

    #[test]
    fn base_p2sh_policy_exclusion_and_unexpected_witness() {
        let c = MockCrypto::new(true, true);
        // Dirty stack + non-push-only scriptSig allowed on bare spend (policy excluded).
        assert!(run(&c, ALL, &[0x51, 0x76], &[0x51], vec![]).is_ok());
        assert!(run(&c, ALL, &[0x51], &[0x51], vec![b"x"]).is_err());
        let no_wit = ScriptFlags {
            witness: false,
            ..ALL
        };
        assert!(run(&c, no_wit, &[0x51], &[0x51], vec![b"x"]).is_ok());
        // P2SH push-only and BIP16-disabled behavior.
        let spk = p2sh_spk(&c, &[0x51]);
        assert!(run(&c, ALL, &[0x51, 0x01, 0x51], &spk, vec![]).is_ok());
        assert!(run(&c, ALL, &[0x51, 0x75, 0x01, 0x51], &spk, vec![]).is_err());
        let false_p2sh = p2sh_spk(&c, &[0x00]);
        assert!(run(&c, ALL, &[0x01, 0x00], &false_p2sh, vec![]).is_err());
        let no_p2sh = ScriptFlags {
            p2sh: false,
            witness: false,
            taproot: false,
            ..ALL
        };
        assert!(run(&c, no_p2sh, &[0x01, 0x00], &false_p2sh, vec![]).is_ok());
        // Invalid flags and bare all-zero witness payload (fails EVAL_FALSE).
        assert!(
            run(
                &c,
                ScriptFlags { p2sh: false, ..ALL },
                &[0x51],
                &[0x51],
                vec![]
            )
            .is_err()
        );
        assert!(
            run(
                &c,
                ALL,
                &[],
                &wit_spk(0x00, &[0u8; 20]),
                vec![DER_SIG, PUBKEY]
            )
            .is_err()
        );
    }

    #[test]
    fn witness_v0_native_and_p2sh_wrapped() {
        let (ok_c, bad_c) = (MockCrypto::new(true, true), MockCrypto::new(false, true));
        let kh = ok_c.ripemd160(&ok_c.sha256(PUBKEY));
        let wpkh = wit_spk(0x00, &kh);
        assert!(run(&ok_c, ALL, &[], &wpkh, vec![DER_SIG, PUBKEY]).is_ok());
        assert!(run(&bad_c, ALL, &[], &wpkh, vec![DER_SIG, PUBKEY]).is_err());
        assert!(run(&ok_c, ALL, &[0x51], &wpkh, vec![DER_SIG, PUBKEY]).is_err());
        assert!(run(&ok_c, ALL, &[], &wpkh, vec![&[0x01; 521], PUBKEY]).is_err());
        // P2SH-P2WPKH minimal vs OP_PUSHDATA1 malleation.
        let p2sh_wpkh = p2sh_spk(&ok_c, &wpkh);
        assert!(
            run(
                &ok_c,
                ALL,
                &push_min(&wpkh),
                &p2sh_wpkh,
                vec![DER_SIG, PUBKEY]
            )
            .is_ok()
        );
        let mut non_min = vec![0x4c, wpkh.len() as u8];
        non_min.extend_from_slice(&wpkh);
        assert!(run(&ok_c, ALL, &non_min, &p2sh_wpkh, vec![DER_SIG, PUBKEY]).is_err());
        // P2WSH: hash check, cleanstack, and >520-byte witness script vs >520-byte stack item.
        let mut big_ws = Vec::with_capacity(528);
        for _ in 0..2 {
            big_ws.extend_from_slice(&[0x4d, 0x04, 0x01]);
            big_ws.extend_from_slice(&[0xaa; 260]);
        }
        big_ws.extend_from_slice(&[0x6d, 0x51]);
        let wsh = wit_spk(0x00, &ok_c.sha256(&big_ws));
        assert!(run(&ok_c, ALL, &[], &wsh, vec![&big_ws]).is_ok());
        assert!(
            run(
                &ok_c,
                ALL,
                &push_min(&wsh),
                &p2sh_spk(&ok_c, &wsh),
                vec![&big_ws]
            )
            .is_ok()
        );
        assert!(run(&ok_c, ALL, &[], &wsh, vec![&[0x51]]).is_err());
        let simple_wsh = wit_spk(0x00, &ok_c.sha256(&[0x51]));
        assert!(run(&ok_c, ALL, &[], &simple_wsh, vec![&[0x01], &[0x51]]).is_err());
        let drop_wsh = wit_spk(0x00, &ok_c.sha256(&[0x75, 0x51]));
        assert!(
            run(
                &ok_c,
                ALL,
                &[],
                &drop_wsh,
                vec![&[0x01; 521], &[0x75, 0x51]]
            )
            .is_err()
        );
    }

    #[test]
    fn taproot_key_path_annex_and_upgradable_programs() {
        let c = MockCrypto::new(true, true);
        let p2tr = wit_spk(0x51, &[0x55; 32]);
        let (good_sig, bad_sig) = ([0x01u8; 64], [0x00u8; 64]);
        assert!(run(&c, ALL, &[], &p2tr, vec![&good_sig]).is_ok());
        assert!(run(&c, ALL, &[], &p2tr, vec![&good_sig, &[0x50, 0xaa]]).is_ok());
        {
            let d = c.schnorr_digests.borrow();
            assert_ne!(d[0], d[1]);
        }
        assert!(run(&c, ALL, &[], &p2tr, vec![&bad_sig]).is_err());
        assert!(run(&c, ALL, &[], &p2tr, vec![]).is_err());
        assert!(
            run(
                &c,
                ScriptFlags {
                    taproot: false,
                    ..ALL
                },
                &[],
                &p2tr,
                vec![]
            )
            .is_ok()
        );
        assert!(run(&c, ALL, &push_min(&p2tr), &p2sh_spk(&c, &p2tr), vec![]).is_ok());
        assert!(run(&c, ALL, &[], &[0x51, 0x02, 0x4e, 0x73], vec![]).is_ok());
        assert!(run(&c, ALL, &[], &[0x52, 0x02, 0xaa, 0xbb], vec![]).is_ok());
    }

    #[test]
    fn tapscript_commitment_op_success_bounds_and_annex_budget() {
        let (ok_c, bad_c) = (MockCrypto::new(true, true), MockCrypto::new(true, false));
        let p2tr = wit_spk(0x51, &[0x66; 32]);
        let (mut ctrl_ts, mut ctrl_unk) = ([0x22u8; 33], [0x22u8; 33]);
        ctrl_ts[0] = 0xc1;
        ctrl_unk[0] = 0xc2;
        // Commitment verification and parity propagation.
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&[0x51], &ctrl_ts]).is_ok());
        assert_eq!(*ok_c.tweak_parity.borrow(), Some(true));
        assert!(run(&bad_c, ALL, &[], &p2tr, vec![&[0x51], &ctrl_ts]).is_err());
        // Unknown leaf succeeds only after commitment check, ignoring oversized stack.
        let big = [0x42u8; 521];
        let mut over = vec![&[][..]; 1000];
        over.push(&big);
        over.push(&[0x50, 0x4c]);
        over.push(&ctrl_unk);
        assert!(run(&ok_c, ALL, &[], &p2tr, over.clone()).is_ok());
        assert!(run(&bad_c, ALL, &[], &p2tr, over.clone()).is_err());
        // OP_SUCCESSx precedes stack-count, element-size, and tail decode, but follows commitment and earlier decode errors.
        *over.last_mut().unwrap() = &ctrl_ts;
        assert!(run(&ok_c, ALL, &[], &p2tr, over.clone()).is_ok());
        assert!(run(&bad_c, ALL, &[], &p2tr, over).is_err());
        // Pushed 0x50 is data. A following OP_RETURN must still run.
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&[0x02, 0x01, 0x50], &ctrl_ts]).is_ok());
        assert!(
            run(
                &ok_c,
                ALL,
                &[],
                &p2tr,
                vec![&[0x02, 0x01, 0x50, 0x6a], &ctrl_ts]
            )
            .is_err()
        );
        // Without OP_SUCCESSx: stack count > 1000, element > 520, and non-clean stack fail.
        let mut too_many = vec![&[][..]; 1001];
        too_many.push(&[0x51]);
        too_many.push(&ctrl_ts);
        assert!(run(&ok_c, ALL, &[], &p2tr, too_many).is_err());
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&big, &[0x75, 0x51], &ctrl_ts]).is_err());
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&[], &[0x51], &ctrl_ts]).is_err());
        // Exact Tapscript budget incl. annex: 11B script + 33B control => 47B => budget 97 (<100);
        // 1B annex => 49B => budget 99 (<100); 2B annex => 50B => budget 100 (passes 2 sigops).
        let two_sigops = [
            0x51, 0x01, 0xaa, 0xad, 0x51, 0x01, 0xaa, 0xad, 0x61, 0x61, 0x51,
        ];
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&two_sigops, &ctrl_ts]).is_err());
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&two_sigops, &ctrl_ts, &[0x50]]).is_err());
        assert!(
            run(
                &ok_c,
                ALL,
                &[],
                &p2tr,
                vec![&two_sigops, &ctrl_ts, &[0x50, 0x00]]
            )
            .is_ok()
        );
        assert_eq!(
            (
                compact_size_len(252).unwrap(),
                compact_size_len(253).unwrap(),
                compact_size_len(65536).unwrap()
            ),
            (1, 3, 5)
        );
        // Tapscript Schnorr check binds annex into sighash digest.
        let mut cs = vec![0x20];
        cs.extend_from_slice(&[0x33; 32]);
        cs.push(OP_CHECKSIG);
        assert!(run(&ok_c, ALL, &[], &p2tr, vec![&[0x01; 64], &cs, &ctrl_ts]).is_ok());
        assert!(
            run(
                &ok_c,
                ALL,
                &[],
                &p2tr,
                vec![&[0x01; 64], &cs, &ctrl_ts, &[0x50, 0xaa]]
            )
            .is_ok()
        );
        let d = ok_c.schnorr_digests.borrow();
        assert_ne!(d[0], d[1]);
    }
}
