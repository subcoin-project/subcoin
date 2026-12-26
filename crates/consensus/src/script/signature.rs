//! Executed Bitcoin Script signature opcode dispatch (`SIG-01`..`SIG-12`),
//! pinned to Bitcoin Core v31.0 consensus rules.

use alloc::vec::Vec;

use crate::Error;
use crate::engine::{EvalContext, Execution, SignatureChecker};
use crate::fragment::{
    ScriptVersion, TapscriptSigopError, TapscriptSigopOutcome, step_tapscript_sigop,
};
use crate::legacy::find_and_delete;
use crate::number::{ScriptNum, bool_bytes};
use crate::stack::Stack;
use crate::step::MAX_OPS_PER_SCRIPT;

const OP_CHECKSIG: u8 = 0xac;
const OP_CHECKSIGVERIFY: u8 = 0xad;
const OP_CHECKMULTISIG: u8 = 0xae;
const OP_CHECKMULTISIGVERIFY: u8 = 0xaf;
const OP_CHECKSIGADD: u8 = 0xba;

const MAX_PUBKEYS_PER_MULTISIG: i64 = 20;

/// Executes `OP_CHECKSIG`, `OP_CHECKSIGVERIFY`, `OP_CHECKSIGADD`,
/// `OP_CHECKMULTISIG`, or `OP_CHECKMULTISIGVERIFY`.
///
/// The caller has already charged the opcode itself against `exec.op_count`.
/// Consensus-only rules apply; policy flags are never enforced here.
pub fn signature_op(
    op: u8,
    ctx: &EvalContext<'_>,
    exec: &mut Execution,
    stack: &mut Stack,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    match op {
        OP_CHECKSIG | OP_CHECKSIGVERIFY => {
            eval_checksig_op(op == OP_CHECKSIGVERIFY, ctx, exec, stack, checker)
        }
        OP_CHECKSIGADD => eval_checksigadd(ctx, exec, stack, checker),
        OP_CHECKMULTISIG | OP_CHECKMULTISIGVERIFY => {
            eval_checkmultisig(op == OP_CHECKMULTISIGVERIFY, ctx, exec, stack, checker)
        }
        _ => Err(Error::Invalid("BAD_OPCODE")),
    }
}

fn script_code_slice<'a>(ctx: &'a EvalContext<'a>, exec: &Execution) -> Result<&'a [u8], Error> {
    ctx.script
        .get(exec.separator_end..)
        .ok_or(Error::Invalid("INVALID_SEPARATOR"))
}

/// Encodes `CScript() << data` for legacy `FindAndDelete`, including `[0x00]` for empty data.
fn encode_push(data: &[u8]) -> Result<Vec<u8>, Error> {
    let len = data.len();
    let len32 = u32::try_from(len).map_err(|_| Error::Invalid("PUSH_SIZE"))?;
    let prefix_len = if len < 0x4c {
        1usize
    } else if len <= 0xff {
        2
    } else if len <= 0xffff {
        3
    } else {
        5
    };
    let total = prefix_len
        .checked_add(len)
        .ok_or(Error::Invalid("PUSH_SIZE"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(total)
        .map_err(|_| Error::Deferred("script-allocation"))?;
    if len < 0x4c {
        out.push(len32 as u8);
    } else if len <= 0xff {
        out.push(0x4c);
        out.push(len32 as u8);
    } else if len <= 0xffff {
        out.push(0x4d);
        out.extend_from_slice(&(len32 as u16).to_le_bytes());
    } else {
        out.push(0x4e);
        out.extend_from_slice(&len32.to_le_bytes());
    }
    out.extend_from_slice(data);
    Ok(out)
}

fn map_tapscript_err(err: TapscriptSigopError) -> Error {
    match err {
        TapscriptSigopError::MissingOperand => Error::Invalid("INVALID_STACK_OPERATION"),
        TapscriptSigopError::MissingValidationWeight
        | TapscriptSigopError::ValidationWeightExceeded => {
            Error::Invalid("TAPSCRIPT_VALIDATION_WEIGHT")
        }
        TapscriptSigopError::EmptyPubkey => Error::Invalid("TAPSCRIPT_EMPTY_PUBKEY"),
        TapscriptSigopError::DiscourageUpgradablePubkeyType => {
            Error::Invalid("DISCOURAGE_UPGRADABLE_PUBKEYTYPE")
        }
    }
}

fn eval_tapscript_sig(
    sig: &[u8],
    pubkey: &[u8],
    exec: &mut Execution,
    checker: &impl SignatureChecker,
) -> Result<bool, Error> {
    let step = step_tapscript_sigop(Some(sig), Some(pubkey), exec.budget, false)
        .map_err(map_tapscript_err)?;
    exec.budget = step.validation_weight_left;
    match step.outcome {
        TapscriptSigopOutcome::EmptySigFalse | TapscriptSigopOutcome::UnknownKeyEmptySigFalse => {
            Ok(false)
        }
        TapscriptSigopOutcome::UnknownKeyTrue => Ok(true),
        TapscriptSigopOutcome::VerifySchnorr => {
            checker.check_schnorr(sig, pubkey, exec.separator_pos)?;
            Ok(true)
        }
    }
}

fn eval_pre_tapscript_sig(
    sig: &[u8],
    pubkey: &[u8],
    ctx: &EvalContext<'_>,
    exec: &Execution,
    checker: &impl SignatureChecker,
) -> Result<bool, Error> {
    let base_code = script_code_slice(ctx, exec)?;
    if ctx.version == ScriptVersion::Base {
        let pattern = encode_push(sig)?;
        let (stripped, _) = find_and_delete(base_code, &pattern);
        checker.check_ecdsa(sig, pubkey, &stripped, ScriptVersion::Base)
    } else {
        checker.check_ecdsa(sig, pubkey, base_code, ScriptVersion::WitnessV0)
    }
}

fn eval_checksig_op(
    verify: bool,
    ctx: &EvalContext<'_>,
    exec: &mut Execution,
    stack: &mut Stack,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    let len = stack.len();
    if len < 2 {
        return Err(Error::Invalid("INVALID_STACK_OPERATION"));
    }
    let success = {
        let sig = &stack[len - 2];
        let pubkey = &stack[len - 1];
        match ctx.version {
            ScriptVersion::Tapscript => eval_tapscript_sig(sig, pubkey, exec, checker)?,
            ScriptVersion::Base | ScriptVersion::WitnessV0 => {
                eval_pre_tapscript_sig(sig, pubkey, ctx, exec, checker)?
            }
        }
    };
    stack.truncate(len - 2);
    if verify {
        if !success {
            return Err(Error::Invalid("CHECKSIGVERIFY"));
        }
    } else {
        stack.push(bool_bytes(success).to_vec());
    }
    Ok(())
}

fn eval_checksigadd(
    ctx: &EvalContext<'_>,
    exec: &mut Execution,
    stack: &mut Stack,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    if ctx.version != ScriptVersion::Tapscript {
        return Err(Error::Invalid("BAD_OPCODE"));
    }
    let len = stack.len();
    if len < 3 {
        return Err(Error::Invalid("INVALID_STACK_OPERATION"));
    }
    let num =
        ScriptNum::from_bytes(&stack[len - 2], false).map_err(|_| Error::Invalid("SCRIPTNUM"))?;
    let success = eval_tapscript_sig(&stack[len - 3], &stack[len - 1], exec, checker)?;
    let next = if success {
        num.checked_add(ScriptNum::ONE)
            .ok_or(Error::Invalid("SCRIPTNUM"))?
    } else {
        num
    };
    stack.truncate(len - 3);
    stack.push(next.to_bytes().as_slice().to_vec());
    Ok(())
}

fn eval_checkmultisig(
    verify: bool,
    ctx: &EvalContext<'_>,
    exec: &mut Execution,
    stack: &mut Stack,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    if ctx.version == ScriptVersion::Tapscript {
        return Err(Error::Invalid("TAPSCRIPT_CHECKMULTISIG"));
    }
    let len = stack.len();
    if len < 1 {
        return Err(Error::Invalid("INVALID_STACK_OPERATION"));
    }
    let n_keys_i64 = ScriptNum::from_bytes(&stack[len - 1], false)
        .map_err(|_| Error::Invalid("SCRIPTNUM"))?
        .as_i64();
    if !(0..=MAX_PUBKEYS_PER_MULTISIG).contains(&n_keys_i64) {
        return Err(Error::Invalid("PUBKEY_COUNT"));
    }
    let n_keys = n_keys_i64 as usize;
    exec.op_count = exec
        .op_count
        .checked_add(n_keys_i64 as u32)
        .ok_or(Error::Invalid("OP_COUNT"))?;
    if exec.op_count > MAX_OPS_PER_SCRIPT {
        return Err(Error::Invalid("OP_COUNT"));
    }

    let sig_count_offset = n_keys + 2;
    if len < sig_count_offset {
        return Err(Error::Invalid("INVALID_STACK_OPERATION"));
    }
    let n_sigs_i64 = ScriptNum::from_bytes(&stack[len - sig_count_offset], false)
        .map_err(|_| Error::Invalid("SCRIPTNUM"))?
        .as_i64();
    if n_sigs_i64 < 0 || n_sigs_i64 > n_keys_i64 {
        return Err(Error::Invalid("SIG_COUNT"));
    }
    let n_sigs = n_sigs_i64 as usize;
    let total_needed = n_keys + n_sigs + 3;
    if len < total_needed {
        return Err(Error::Invalid("INVALID_STACK_OPERATION"));
    }

    let base_code = script_code_slice(ctx, exec)?;
    let mut owned_code: Option<Vec<u8>> = None;
    if ctx.version == ScriptVersion::Base && n_sigs > 0 {
        let mut code = base_code.to_vec();
        let sig_top = n_keys + 3;
        for k in 0..n_sigs {
            let pattern = encode_push(&stack[len - (sig_top + k)])?;
            let (updated, _) = find_and_delete(&code, &pattern);
            code = updated;
        }
        owned_code = Some(code);
    }
    let script_code = owned_code.as_deref().unwrap_or(base_code);

    let mut success = true;
    let mut rem_sigs = n_sigs;
    let mut rem_keys = n_keys;
    let mut ikey = 2usize;
    let mut isig = n_keys + 3;
    while success && rem_sigs > 0 {
        let sig = &stack[len - isig];
        let key = &stack[len - ikey];
        let ok = checker.check_ecdsa(sig, key, script_code, ctx.version)?;
        if ok {
            isig += 1;
            rem_sigs -= 1;
        }
        ikey += 1;
        rem_keys -= 1;
        if rem_sigs > rem_keys {
            success = false;
        }
    }

    if !crate::encoding::valid_multisig_dummy(ctx.flags.nulldummy, &stack[len - total_needed]) {
        return Err(Error::Invalid("SIG_NULLDUMMY"));
    }
    stack.truncate(len - total_needed);
    if verify {
        if !success {
            return Err(Error::Invalid("CHECKMULTISIGVERIFY"));
        }
    } else {
        stack.push(bool_bytes(success).to_vec());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use alloc::collections::VecDeque;
    use alloc::vec;
    use core::cell::RefCell;

    use super::*;
    use crate::flags::ScriptFlags;

    #[derive(Debug, PartialEq, Eq)]
    struct EcdsaCall {
        sig: Vec<u8>,
        key: Vec<u8>,
        script_code: Vec<u8>,
        version: ScriptVersion,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct SchnorrCall {
        sig: Vec<u8>,
        key: Vec<u8>,
        separator_pos: u32,
    }

    struct RecordingChecker {
        ecdsa: RefCell<Vec<EcdsaCall>>,
        schnorr: RefCell<Vec<SchnorrCall>>,
        ecdsa_out: RefCell<VecDeque<Result<bool, Error>>>,
        schnorr_out: Result<(), Error>,
    }

    impl RecordingChecker {
        fn new(ecdsa_out: Vec<Result<bool, Error>>, schnorr_out: Result<(), Error>) -> Self {
            Self {
                ecdsa: RefCell::new(Vec::new()),
                schnorr: RefCell::new(Vec::new()),
                ecdsa_out: RefCell::new(ecdsa_out.into()),
                schnorr_out,
            }
        }
    }

    impl SignatureChecker for RecordingChecker {
        fn check_ecdsa(
            &self,
            sig: &[u8],
            key: &[u8],
            script_code: &[u8],
            version: ScriptVersion,
        ) -> Result<bool, Error> {
            self.ecdsa.borrow_mut().push(EcdsaCall {
                sig: sig.to_vec(),
                key: key.to_vec(),
                script_code: script_code.to_vec(),
                version,
            });
            self.ecdsa_out.borrow_mut().pop_front().unwrap_or(Ok(false))
        }

        fn check_schnorr(&self, sig: &[u8], key: &[u8], separator_pos: u32) -> Result<(), Error> {
            self.schnorr.borrow_mut().push(SchnorrCall {
                sig: sig.to_vec(),
                key: key.to_vec(),
                separator_pos,
            });
            self.schnorr_out.clone()
        }
    }

    fn mk_ctx<'a>(version: ScriptVersion, nulldummy: bool, script: &'a [u8]) -> EvalContext<'a> {
        EvalContext {
            version,
            flags: ScriptFlags {
                p2sh: true,
                dersig: true,
                cltv: true,
                csv: true,
                witness: true,
                nulldummy,
                taproot: true,
            },
            tx_version: 2,
            lock_time: 0,
            sequence: 0,
            script,
        }
    }

    fn mk_exec(
        op_count: u32,
        separator_end: usize,
        separator_pos: u32,
        budget: Option<i64>,
    ) -> Execution {
        Execution {
            op_count,
            separator_end,
            separator_pos,
            budget,
        }
    }

    #[test]
    fn opcode_version_and_opcount_error_ordering() {
        let chk = RecordingChecker::new(vec![], Ok(()));
        for ver in [ScriptVersion::Base, ScriptVersion::WitnessV0] {
            let mut st = Vec::new();
            let mut ex = mk_exec(0, 0, u32::MAX, None);
            assert_eq!(
                signature_op(
                    OP_CHECKSIGADD,
                    &mk_ctx(ver, true, &[]),
                    &mut ex,
                    &mut st,
                    &chk
                ),
                Err(Error::Invalid("BAD_OPCODE"))
            );
        }
        let mut st = Vec::new();
        let mut ex = mk_exec(0, 0, u32::MAX, Some(100));
        for op in [OP_CHECKMULTISIG, OP_CHECKMULTISIGVERIFY] {
            assert_eq!(
                signature_op(
                    op,
                    &mk_ctx(ScriptVersion::Tapscript, true, &[]),
                    &mut ex,
                    &mut st,
                    &chk
                ),
                Err(Error::Invalid("TAPSCRIPT_CHECKMULTISIG"))
            );
        }
        // n_keys charged to op_count before verifying keys exist on stack.
        let mut st = vec![vec![2]];
        let mut ex = mk_exec(200, 0, u32::MAX, None);
        assert_eq!(
            signature_op(
                OP_CHECKMULTISIG,
                &mk_ctx(ScriptVersion::Base, false, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("OP_COUNT"))
        );
        // Bounds: -1 / 21 keys, sig_count > key_count, missing dummy.
        for bad_keys in [vec![0x81], vec![21]] {
            let mut st = vec![bad_keys];
            let mut ex = mk_exec(0, 0, u32::MAX, None);
            assert_eq!(
                signature_op(
                    OP_CHECKMULTISIG,
                    &mk_ctx(ScriptVersion::Base, false, &[]),
                    &mut ex,
                    &mut st,
                    &chk
                ),
                Err(Error::Invalid("PUBKEY_COUNT"))
            );
        }
        let mut st = vec![vec![], vec![2], vec![0x02], vec![1]];
        let mut ex = mk_exec(0, 0, u32::MAX, None);
        assert_eq!(
            signature_op(
                OP_CHECKMULTISIG,
                &mk_ctx(ScriptVersion::Base, false, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("SIG_COUNT"))
        );
        let mut st = vec![vec![], vec![]]; // missing dummy for 0-of-0
        let mut ex = mk_exec(0, 0, u32::MAX, None);
        assert_eq!(
            signature_op(
                OP_CHECKMULTISIG,
                &mk_ctx(ScriptVersion::Base, false, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("INVALID_STACK_OPERATION"))
        );
    }

    #[test]
    fn checksig_legacy_find_and_delete_vs_witness_v0_and_empty_sig() {
        let sig = vec![0xaa; 76];
        let mut script = vec![0xab]; // OP_CODESEPARATOR at 0 -> separator_end = 1
        script.push(0x4c);
        script.push(76);
        script.extend_from_slice(&sig);
        script.push(OP_CHECKSIG);

        let chk = RecordingChecker::new(vec![Ok(true)], Ok(()));
        let mut st = vec![sig.clone(), vec![0x02; 33]];
        let mut ex = mk_exec(1, 1, 0, None);
        signature_op(
            OP_CHECKSIG,
            &mk_ctx(ScriptVersion::Base, true, &script),
            &mut ex,
            &mut st,
            &chk,
        )
        .unwrap();
        assert_eq!(st, vec![vec![0x01]]);
        assert_eq!(chk.ecdsa.borrow()[0].script_code, vec![OP_CHECKSIG]);

        // WITNESS_V0 keeps push intact and slices at separator_end.
        let chk = RecordingChecker::new(vec![Ok(false)], Ok(()));
        let mut st = vec![sig.clone(), vec![0x02; 33]];
        let mut ex = mk_exec(1, 1, 0, None);
        assert_eq!(
            signature_op(
                OP_CHECKSIGVERIFY,
                &mk_ctx(ScriptVersion::WitnessV0, true, &script),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("CHECKSIGVERIFY"))
        );
        assert_eq!(chk.ecdsa.borrow()[0].script_code, script[1..].to_vec());
    }

    #[test]
    fn empty_ecdsa_is_checked_after_legacy_deletion() {
        let mut ex = mk_exec(1, 0, u32::MAX, None);
        let mut st = vec![vec![], vec![0xaa]];
        let chk = RecordingChecker::new(vec![Ok(false)], Ok(()));
        let ctx = mk_ctx(ScriptVersion::Base, true, &[0x00, 0x01, 0xaa, OP_CHECKSIG]);
        signature_op(OP_CHECKSIG, &ctx, &mut ex, &mut st, &chk).unwrap();
        assert_eq!(st, vec![Vec::<u8>::new()]);
        let calls = chk.ecdsa.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].script_code, vec![1, 0xaa, OP_CHECKSIG]);
        assert!(calls[0].sig.is_empty());
    }

    #[test]
    fn empty_multisig_reaches_checker() {
        let mut ex = mk_exec(1, 0, u32::MAX, None);
        let mut st = vec![vec![], vec![], vec![1], vec![0xaa], vec![1]];
        let chk = RecordingChecker::new(vec![Ok(false)], Ok(()));
        let ctx = mk_ctx(ScriptVersion::Base, true, &[0, OP_CHECKMULTISIG]);
        signature_op(OP_CHECKMULTISIG, &ctx, &mut ex, &mut st, &chk).unwrap();
        assert_eq!(st, vec![Vec::<u8>::new()]);
        let calls = chk.ecdsa.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].script_code, vec![OP_CHECKMULTISIG]);
    }

    #[test]
    fn tapscript_budget_empty_upgradable_and_checksigadd_order() {
        let pk32 = vec![0x11; 32];
        let pk_up = vec![0x22; 33];
        let sig = vec![0x33; 64];

        // 32-byte key + non-empty sig passes separator_pos and debits 50.
        let chk = RecordingChecker::new(vec![], Ok(()));
        let mut st = vec![sig.clone(), pk32.clone()];
        let mut ex = mk_exec(0, 0, 7, Some(50));
        signature_op(
            OP_CHECKSIG,
            &mk_ctx(ScriptVersion::Tapscript, true, &[]),
            &mut ex,
            &mut st,
            &chk,
        )
        .unwrap();
        assert_eq!(st, vec![vec![0x01]]);
        assert_eq!(ex.budget, Some(0));
        assert_eq!(chk.schnorr.borrow()[0].separator_pos, 7);

        // Non-empty sig with budget < 50 fails validation weight before empty pubkey.
        let mut st = vec![sig.clone(), vec![]];
        let mut ex = mk_exec(0, 0, u32::MAX, Some(49));
        assert_eq!(
            signature_op(
                OP_CHECKSIG,
                &mk_ctx(ScriptVersion::Tapscript, true, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("TAPSCRIPT_VALIDATION_WEIGHT"))
        );
        // Empty sig + empty pubkey fails empty pubkey.
        let mut st = vec![vec![], vec![]];
        let mut ex = mk_exec(0, 0, u32::MAX, Some(0));
        assert_eq!(
            signature_op(
                OP_CHECKSIG,
                &mk_ctx(ScriptVersion::Tapscript, true, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("TAPSCRIPT_EMPTY_PUBKEY"))
        );

        // Upgradable key: non-empty -> true (debits 50, skips schnorr); empty -> false (0 debit).
        let chk = RecordingChecker::new(vec![], Err(Error::Invalid("SCHNORR_SIG")));
        let mut st = vec![sig.clone(), vec![0x7f], pk_up.clone()];
        let mut ex = mk_exec(0, 0, 3, Some(50));
        signature_op(
            OP_CHECKSIGADD,
            &mk_ctx(ScriptVersion::Tapscript, true, &[]),
            &mut ex,
            &mut st,
            &chk,
        )
        .unwrap();
        assert_eq!(st, vec![vec![0x80, 0x00]]);
        assert_eq!(ex.budget, Some(0));
        assert!(chk.schnorr.borrow().is_empty());

        let mut st = vec![vec![], vec![0x80], pk_up];
        signature_op(
            OP_CHECKSIGADD,
            &mk_ctx(ScriptVersion::Tapscript, true, &[]),
            &mut ex,
            &mut st,
            &chk,
        )
        .unwrap();
        assert_eq!(st, vec![Vec::<u8>::new()]); // -0 re-encoded minimally
        assert_eq!(ex.budget, Some(0));

        // CHECKSIGADD decodes num before touching budget or empty pubkey.
        let mut st = vec![sig, vec![1, 2, 3, 4, 5], vec![]];
        let mut ex = mk_exec(0, 0, u32::MAX, Some(0));
        assert_eq!(
            signature_op(
                OP_CHECKSIGADD,
                &mk_ctx(ScriptVersion::Tapscript, true, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("SCRIPTNUM"))
        );
    }

    #[test]
    fn checkmultisig_empty_sig_find_and_delete_matching_and_nulldummy() {
        // Legacy FindAndDelete removes both push(sig1) and 0x00 from empty sig2, not payload bytes.
        let script = [0x00, 0x01, 0xaa, 0x02, 0x00, 0xaa, OP_CHECKMULTISIG];
        let chk = RecordingChecker::new(vec![Ok(true)], Ok(()));
        let mut st = vec![
            vec![],     // dummy
            vec![],     // sig2 (empty)
            vec![0xaa], // sig1 (top)
            vec![2],    // n_sigs
            vec![0x02], // pk2
            vec![0x01], // pk1 (top)
            vec![2],    // n_keys
        ];
        let mut ex = mk_exec(1, 0, u32::MAX, None);
        signature_op(
            OP_CHECKMULTISIG,
            &mk_ctx(ScriptVersion::Base, true, &script),
            &mut ex,
            &mut st,
            &chk,
        )
        .unwrap();
        assert_eq!(st, vec![Vec::<u8>::new()]);
        assert_eq!(ex.op_count, 3);
        assert_eq!(chk.ecdsa.borrow().len(), 2);
        assert!(chk.ecdsa.borrow()[1].sig.is_empty());
        assert_eq!(chk.ecdsa.borrow()[1].key, vec![2]);
        for call in chk.ecdsa.borrow().iter() {
            assert_eq!(call.script_code, vec![0x02, 0x00, 0xaa, OP_CHECKMULTISIG]);
        }

        // 2-of-3 order: sig1 fails pk1, matches pk2; sig2 matches pk3.
        let chk = RecordingChecker::new(vec![Ok(false), Ok(true), Ok(true)], Ok(()));
        let mut st = vec![
            vec![0x99],
            vec![0xb2],
            vec![0xb1],
            vec![2],
            vec![3],
            vec![2],
            vec![1],
            vec![3],
        ];
        let mut ex = mk_exec(1, 0, u32::MAX, None);
        signature_op(
            OP_CHECKMULTISIG,
            &mk_ctx(ScriptVersion::WitnessV0, false, &script),
            &mut ex,
            &mut st,
            &chk,
        )
        .unwrap();
        assert_eq!(st, vec![vec![0x01]]);
        assert_eq!(chk.ecdsa.borrow()[0].script_code, script.to_vec());

        // Early exit skips sig2 DER error; NULLDUMMY beats CHECKMULTISIGVERIFY.
        let chk = RecordingChecker::new(vec![Ok(false), Err(Error::Invalid("SIG_DER"))], Ok(()));
        let mut st = vec![
            vec![0x01],
            vec![0xbb],
            vec![0xaa],
            vec![2],
            vec![2],
            vec![1],
            vec![2],
        ];
        let mut ex = mk_exec(1, 0, u32::MAX, None);
        assert_eq!(
            signature_op(
                OP_CHECKMULTISIGVERIFY,
                &mk_ctx(ScriptVersion::Base, true, &[]),
                &mut ex,
                &mut st,
                &chk
            ),
            Err(Error::Invalid("SIG_NULLDUMMY"))
        );
        assert_eq!(chk.ecdsa.borrow().len(), 1);
    }
}
