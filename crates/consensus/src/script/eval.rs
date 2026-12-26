#[cfg(test)]
use alloc::vec;
use alloc::vec::Vec;

use super::opcode::Route;
use crate::Error;
use crate::advance::AdvanceError;
use crate::drive::{ActiveExecutor, LoopError, run_loop};
use crate::engine::{EvalContext, Execution, ScriptCrypto, SignatureChecker};
use crate::fragment::{CondError, ScriptVersion};
use crate::initial::{self, InitialError};
use crate::math::numeric_op;
use crate::number::ScriptNum;
use crate::result_stack;
use crate::signature::signature_op;
use crate::stack::{Stack, stack_op};
use crate::timelock::check_lock;

#[cfg(test)]
use crate::step::MAX_SCRIPT_SIZE;
use crate::step::{self, StepError};

#[cfg(test)]
const OP_IF: u8 = 0x63;
#[cfg(test)]
const OP_NOTIF: u8 = 0x64;
#[cfg(test)]
const OP_VERIF: u8 = 0x65;
#[cfg(test)]
const OP_VERNOTIF: u8 = 0x66;
#[cfg(test)]
const OP_ENDIF: u8 = 0x68;
const OP_RIPEMD160: u8 = 0xa6;
const OP_SHA1: u8 = 0xa7;
const OP_SHA256: u8 = 0xa8;
const OP_HASH160: u8 = 0xa9;
const OP_HASH256: u8 = 0xaa;

fn step_error(error: StepError) -> Error {
    Error::Invalid(match error {
        StepError::ScriptSize => "SCRIPT_SIZE",
        StepError::BadOpcode => "BAD_OPCODE",
        StepError::PushSize => "PUSH_SIZE",
        StepError::OpCount => "OP_COUNT",
        StepError::DisabledOpcode => "DISABLED_OPCODE",
    })
}

const fn map_cond_error(err: CondError) -> Error {
    match err {
        CondError::MissingOperand => Error::Invalid("INVALID_STACK_OPERATION"),
        CondError::CondStackUnderflow
        | CondError::UnclosedConditional
        | CondError::CondStackOverflow => Error::Invalid("UNBALANCED_CONDITIONAL"),
        CondError::NonMinimalIf => Error::Invalid("MINIMALIF"),
        CondError::TapscriptNonMinimalIf => Error::Invalid("TAPSCRIPT_MINIMALIF"),
        CondError::OperandTooLarge => Error::Invalid("PUSH_SIZE"),
    }
}

fn check_initial_bounds(ctx: &EvalContext<'_>, stack: &Stack) -> Result<(), Error> {
    step::check_script_size(ctx.script.len(), ctx.version == ScriptVersion::Tapscript)
        .map_err(step_error)?;
    // The spend path scans Tapscript for OP_SUCCESSx before checking the initial stack.
    initial::check(ctx.version, stack).map_err(|error| match error {
        InitialError::StackSize => Error::Invalid("STACK_SIZE"),
        InitialError::PushSize => Error::Invalid("PUSH_SIZE"),
    })
}

fn eval_hash(op: u8, stack: &mut Stack, crypto: &impl ScriptCrypto) -> Result<(), Error> {
    let top = stack
        .last_mut()
        .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?;
    let digest = match op {
        OP_RIPEMD160 => crypto.ripemd160(top).to_vec(),
        OP_SHA1 => crypto.sha1(top).to_vec(),
        OP_SHA256 => crypto.sha256(top).to_vec(),
        OP_HASH160 => crypto.ripemd160(&crypto.sha256(top)).to_vec(),
        OP_HASH256 => crypto.sha256d(top).to_vec(),
        _ => return Err(Error::Invalid("BAD_OPCODE")),
    };
    *top = digest;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn eval_active(
    route: Route,
    op: u8,
    pc: usize,
    opcode_pos: u32,
    ctx: &EvalContext<'_>,
    exec: &mut Execution,
    stack: &mut Stack,
    alt: &mut Stack,
    crypto: &impl ScriptCrypto,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    match route {
        Route::PushNegOne | Route::PushSmallInt => {
            if !result_stack::push_integer(op, stack) {
                return Err(Error::Invalid("BAD_OPCODE"));
            }
        }
        Route::Nop => {}
        Route::Verify => match result_stack::verify(stack) {
            None => return Err(Error::Invalid("INVALID_STACK_OPERATION")),
            Some(false) => return Err(Error::Invalid("VERIFY")),
            Some(true) => {}
        },
        Route::Return => return Err(Error::Invalid("OP_RETURN")),
        Route::PickOrRoll => {
            if stack.len() < 2 {
                return Err(Error::Invalid("INVALID_STACK_OPERATION"));
            }
            let top = stack
                .last()
                .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?;
            let depth = ScriptNum::from_bytes(top, false)
                .map_err(|_| Error::Invalid("SCRIPTNUM"))?
                .as_i64();
            let _ = stack_op(op, stack, alt, Some(depth))?;
        }
        Route::Hash => eval_hash(op, stack, crypto)?,
        Route::CodeSeparator => {
            exec.separator_end = pc;
            exec.separator_pos = opcode_pos;
        }
        Route::Signature => signature_op(op, ctx, exec, stack, checker)?,
        Route::Timelock => check_lock(
            op,
            stack.last().map(Vec::as_slice),
            ctx.tx_version,
            ctx.lock_time,
            ctx.sequence,
            ctx.flags.cltv,
            ctx.flags.csv,
        )?,
        Route::BadOpcode => return Err(Error::Invalid("BAD_OPCODE")),
        Route::Stack | Route::Numeric => {
            if !stack_op(op, stack, alt, None)? && !numeric_op(op, stack)? {
                return Err(Error::Invalid("BAD_OPCODE"));
            }
        }
    }
    Ok(())
}

struct EvalActive<'a, C, S> {
    ctx: &'a EvalContext<'a>,
    exec: Execution,
    alt: Stack,
    crypto: &'a C,
    checker: &'a S,
}

impl<C: ScriptCrypto, S: SignatureChecker> ActiveExecutor<Error> for EvalActive<'_, C, S> {
    fn exec_active(
        &mut self,
        route: Route,
        opcode: u8,
        next_pc: usize,
        opcode_pos: u32,
        next_op_count: u32,
        stack: &mut Stack,
    ) -> Result<(u32, usize), Error> {
        self.exec.op_count = next_op_count;
        eval_active(
            route,
            opcode,
            next_pc,
            opcode_pos,
            self.ctx,
            &mut self.exec,
            stack,
            &mut self.alt,
            self.crypto,
            self.checker,
        )?;
        Ok((self.exec.op_count, self.alt.len()))
    }

    fn alt_len(&self) -> usize {
        self.alt.len()
    }
}

/// Evaluates one Bitcoin Script invocation per Core v31.0 consensus rules.
///
/// Caller assumptions: for `Tapscript`, `OP_SUCCESSx` pre-scanning has already
/// succeeded before calling `eval`; final truth and cleanstack checks remain the
/// caller's responsibility.
pub fn eval(
    ctx: &EvalContext<'_>,
    stack: &mut Stack,
    budget: Option<i64>,
    crypto: &impl ScriptCrypto,
    checker: &impl SignatureChecker,
) -> Result<(), Error> {
    check_initial_bounds(ctx, stack)?;

    let mut active = EvalActive {
        ctx,
        exec: Execution {
            op_count: 0,
            separator_end: 0,
            separator_pos: u32::MAX,
            budget,
        },
        alt: Stack::new(),
        crypto,
        checker,
    };

    run_loop(ctx.script, ctx.version, stack, &mut active)
        .map(|_| ())
        .map_err(|err| match err {
            LoopError::Advance(AdvanceError::Fetch(step_err)) => step_error(step_err),
            LoopError::Advance(AdvanceError::Cond(cond_err)) => map_cond_error(cond_err),
            LoopError::Active(e) => e,
            LoopError::Finish(step::FinishError::StackSize) => Error::Invalid("STACK_SIZE"),
            LoopError::Finish(step::FinishError::Position(e)) => step_error(e),
            LoopError::Unclosed(cond_err) => map_cond_error(cond_err),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    use crate::flags::ScriptFlags;
    use crate::stack::MAX_STACK_SIZE;
    use crate::{Crypto, Hash};

    const OP_NOP: u8 = 0x61;
    const OP_VERIFY: u8 = 0x69;
    const OP_RETURN: u8 = 0x6a;
    const OP_PICK: u8 = 0x79;
    const OP_CODESEPARATOR: u8 = 0xab;
    const OP_CHECKSIG: u8 = 0xac;
    const OP_CHECKLOCKTIMEVERIFY: u8 = 0xb1;

    struct MockCrypto;
    impl Crypto for MockCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            let mut h = [0xdd; 32];
            h[0] = msg.len() as u8;
            h
        }
    }
    impl ScriptCrypto for MockCrypto {
        fn sha256(&self, data: &[u8]) -> Hash {
            let mut h = [0x22; 32];
            h[0] = data.len() as u8;
            h
        }
        fn sha1(&self, data: &[u8]) -> [u8; 20] {
            let mut h = [0x11; 20];
            h[0] = data.len() as u8;
            h
        }
        fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
            let mut h = [0x99; 20];
            h[0] = data.len() as u8;
            h[1] = data.first().copied().unwrap_or(0);
            h
        }
        fn verify_ecdsa(&self, _: Hash, _: &[u8; 64], _: &[u8]) -> bool {
            true
        }
        fn verify_schnorr(&self, _: Hash, _: &[u8; 64], _: &Hash) -> bool {
            true
        }
        fn check_tweak(&self, _: &Hash, _: Hash, _: &Hash, _: bool) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct MockChecker {
        ecdsa_codes: RefCell<Vec<Vec<u8>>>,
        schnorr_pos: RefCell<Vec<u32>>,
    }
    impl SignatureChecker for MockChecker {
        fn check_ecdsa(
            &self,
            _: &[u8],
            _: &[u8],
            script_code: &[u8],
            _: ScriptVersion,
        ) -> Result<bool, Error> {
            self.ecdsa_codes.borrow_mut().push(script_code.to_vec());
            Ok(true)
        }
        fn check_schnorr(&self, _: &[u8], _: &[u8], separator_pos: u32) -> Result<(), Error> {
            self.schnorr_pos.borrow_mut().push(separator_pos);
            Ok(())
        }
    }

    fn base_flags() -> ScriptFlags {
        ScriptFlags {
            p2sh: false,
            dersig: false,
            cltv: false,
            csv: false,
            witness: false,
            nulldummy: false,
            taproot: false,
        }
    }

    fn mk_ctx<'a>(version: ScriptVersion, flags: ScriptFlags, script: &'a [u8]) -> EvalContext<'a> {
        EvalContext {
            version,
            flags,
            tx_version: 2,
            lock_time: 100,
            sequence: 10,
            script,
        }
    }

    #[test]
    fn csv_uses_its_own_activation_flag() {
        for csv in [false, true] {
            let mut flags = base_flags();
            flags.csv = csv;
            flags.cltv = !csv;
            let result = eval(
                &mk_ctx(ScriptVersion::Base, flags, &[0xb2]),
                &mut Stack::new(),
                None,
                &MockCrypto,
                &MockChecker::default(),
            );
            assert_eq!(
                result,
                if csv {
                    Err(Error::Invalid("INVALID_STACK_OPERATION"))
                } else {
                    Ok(())
                }
            );
        }
    }

    #[test]
    fn inactive_push_and_empty_operand() {
        for (condition, expected) in [
            (0x00, vec![vec![], vec![0]]),
            (0x51, vec![vec![0xaa], vec![1], vec![], vec![0]]),
        ] {
            let script = [condition, OP_IF, 1, 0xaa, 0x51, OP_ENDIF, 0, 1, 0];
            let mut stack = Stack::new();
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &script),
                &mut stack,
                None,
                &MockCrypto,
                &MockChecker::default(),
            )
            .unwrap();
            assert_eq!(stack, expected);
        }
    }

    #[test]
    fn missing_if_operand_is_a_stack_error() {
        for op in [OP_IF, OP_NOTIF] {
            let script = [op];
            let ctx = mk_ctx(ScriptVersion::Base, base_flags(), &script);
            assert_eq!(
                eval(
                    &ctx,
                    &mut vec![],
                    None,
                    &MockCrypto,
                    &MockChecker::default()
                ),
                Err(Error::Invalid("INVALID_STACK_OPERATION"))
            );
        }
    }

    #[test]
    fn disabled_and_verif_fail_even_inactive() {
        let disabled = [
            0x7e, 0x7f, 0x80, 0x81, 0x83, 0x84, 0x85, 0x86, 0x8d, 0x8e, 0x95, 0x96, 0x97, 0x98,
            0x99,
        ];
        for op in disabled {
            let script = [0x00, OP_IF, op, OP_ENDIF];
            let err = eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &script),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default(),
            );
            assert_eq!(err, Err(Error::Invalid("DISABLED_OPCODE")));
        }
        for op in [OP_VERIF, OP_VERNOTIF] {
            let script = [0x00, OP_IF, op, OP_ENDIF];
            let err = eval(
                &mk_ctx(ScriptVersion::Tapscript, base_flags(), &script),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default(),
            );
            assert_eq!(err, Err(Error::Invalid("BAD_OPCODE")));
        }
        for op in [0x50, 0x62, 0x89, 0x8a, OP_RETURN, 0xff] {
            let inactive = [0x00, OP_IF, op, OP_ENDIF];
            assert!(
                eval(
                    &mk_ctx(ScriptVersion::Base, base_flags(), &inactive),
                    &mut vec![],
                    None,
                    &MockCrypto,
                    &MockChecker::default()
                )
                .is_ok()
            );
            let active = [op];
            let expected = if op == OP_RETURN {
                "OP_RETURN"
            } else {
                "BAD_OPCODE"
            };
            assert_eq!(
                eval(
                    &mk_ctx(ScriptVersion::Base, base_flags(), &active),
                    &mut vec![],
                    None,
                    &MockCrypto,
                    &MockChecker::default()
                ),
                Err(Error::Invalid(expected)),
            );
        }
    }

    #[test]
    fn bounds_order_and_version_limits() {
        let big = vec![OP_NOP; MAX_SCRIPT_SIZE + 1];
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &big),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("SCRIPT_SIZE")),
        );
        assert!(
            eval(
                &mk_ctx(ScriptVersion::Tapscript, base_flags(), &big),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default()
            )
            .is_ok()
        );

        // OP_COUNT checked before DISABLED_OPCODE; OP_RESERVED does not count.
        let mut ops = vec![OP_NOP; 201];
        ops.push(0x7e);
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &ops),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("OP_COUNT")),
        );
        let mut exact = vec![OP_NOP; 199];
        exact.extend_from_slice(&[0x00, OP_IF, 0x50, OP_ENDIF]);
        assert!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &exact),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default()
            )
            .is_ok()
        );

        // Even in an inactive branch, truncation takes precedence over push size.
        let mut over_push = vec![0x00, OP_IF, 0x4d, 0x09, 0x02];
        over_push.resize(over_push.len() + 521, 0x00);
        over_push.push(OP_ENDIF);
        for (script, error) in [
            (&over_push[..5 + 520], "BAD_OPCODE"),
            (&over_push[..], "PUSH_SIZE"),
        ] {
            assert_eq!(
                eval(
                    &mk_ctx(ScriptVersion::Base, base_flags(), script),
                    &mut vec![],
                    None,
                    &MockCrypto,
                    &MockChecker::default()
                ),
                Err(Error::Invalid(error)),
            );
        }

        // Initial stack bounds: WitnessV0 allows 1001->1000 via OP_DROP; Tapscript rejects 1001.
        let mut s_v0 = vec![vec![]; MAX_STACK_SIZE + 1];
        assert!(
            eval(
                &mk_ctx(ScriptVersion::WitnessV0, base_flags(), &[0x75]),
                &mut s_v0,
                None,
                &MockCrypto,
                &MockChecker::default()
            )
            .is_ok()
        );
        let mut s_tap = vec![vec![]; MAX_STACK_SIZE + 1];
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Tapscript, base_flags(), &[0x75]),
                &mut s_tap,
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("STACK_SIZE")),
        );
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::WitnessV0, base_flags(), &[]),
                &mut vec![vec![0; 521]],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("PUSH_SIZE")),
        );
    }

    #[test]
    fn pick_verify_hash_timelock_and_tapscript_minimalif() {
        // PICK checks stack depth >= 2 before ScriptNum decoding.
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &[OP_PICK]),
                &mut vec![vec![0; 5]],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("INVALID_STACK_OPERATION")),
        );
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &[OP_PICK]),
                &mut vec![vec![1], vec![0; 5]],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("SCRIPTNUM")),
        );

        // Hashes + OP_1NEGATE + OP_VERIFY.
        let mut stack = vec![vec![0xaa, 0xbb, 0xcc]];
        assert!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &[OP_HASH160]),
                &mut stack,
                None,
                &MockCrypto,
                &MockChecker::default()
            )
            .is_ok()
        );
        assert_eq!(stack[0].len(), 20);
        assert_eq!(&stack[0][..2], &[32, 3]);

        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &[OP_VERIFY]),
                &mut vec![vec![0x80]],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("VERIFY")),
        );
        assert_eq!(
            eval(
                &mk_ctx(ScriptVersion::Tapscript, base_flags(), &[OP_IF, OP_ENDIF]),
                &mut vec![vec![0x02]],
                None,
                &MockCrypto,
                &MockChecker::default()
            ),
            Err(Error::Invalid("TAPSCRIPT_MINIMALIF")),
        );

        // CLTV: NOP when flag off, enforced without popping when flag on.
        let mut s = vec![vec![0x64]];
        assert!(
            eval(
                &mk_ctx(ScriptVersion::Base, base_flags(), &[OP_CHECKLOCKTIMEVERIFY]),
                &mut vec![],
                None,
                &MockCrypto,
                &MockChecker::default()
            )
            .is_ok()
        );
        let mut flags = base_flags();
        flags.cltv = true;
        assert!(
            eval(
                &mk_ctx(ScriptVersion::Base, flags, &[OP_CHECKLOCKTIMEVERIFY]),
                &mut s,
                None,
                &MockCrypto,
                &MockChecker::default()
            )
            .is_ok()
        );
        assert_eq!(s, vec![vec![0x64]]);
    }

    #[test]
    fn codeseparator_byte_and_opcode_positions() {
        // Inactive push payload (2 bytes) counts as 1 opcode; inactive separator is ignored.
        let script = [
            OP_CHECKSIG,
            OP_VERIFY,
            0x00,
            OP_IF,
            0x02,
            0xaa,
            0xbb,
            OP_CODESEPARATOR,
            OP_ENDIF,
            OP_CODESEPARATOR,
            OP_CHECKSIG,
        ];
        let checker_v0 = MockChecker::default();
        let mut stack_v0 = vec![vec![1], vec![2], vec![1], vec![2]];
        assert!(
            eval(
                &mk_ctx(ScriptVersion::WitnessV0, base_flags(), &script),
                &mut stack_v0,
                None,
                &MockCrypto,
                &checker_v0
            )
            .is_ok()
        );
        let codes = checker_v0.ecdsa_codes.borrow();
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0], script);
        assert_eq!(codes[1], [OP_CHECKSIG]);

        let checker_tap = MockChecker::default();
        let mut stack_tap = vec![vec![1; 64], vec![2; 32], vec![1; 64], vec![2; 32]];
        assert!(
            eval(
                &mk_ctx(ScriptVersion::Tapscript, base_flags(), &script),
                &mut stack_tap,
                Some(100),
                &MockCrypto,
                &checker_tap
            )
            .is_ok()
        );
        assert_eq!(*checker_tap.schnorr_pos.borrow(), vec![u32::MAX, 7]);
    }
}
