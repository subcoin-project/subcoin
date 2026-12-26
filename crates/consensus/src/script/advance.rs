//! One fetch and conditional decision. The evaluator applies the stack and active opcode effects.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::opcode::Route;
use crate::fetch::{self, FetchAction};
use crate::fragment::{self, CondError, CondOp, ConditionStack, ScriptVersion};
use crate::step::StepError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvanceAction<'a> {
    Skip,
    PushData(&'a [u8]),
    Conditional { popped_operand: bool },
    Active(Route),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdvanceStep<'a> {
    pub opcode: u8,
    pub next_pc: usize,
    pub next_op_count: u32,
    pub next_cond_stack: ConditionStack,
    pub action: AdvanceAction<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvanceError {
    Fetch(StepError),
    Cond(CondError),
}

#[cfg(verus_keep_ghost)]
verus! {

pub enum SpecAdvanceAction {
    Skip,
    PushData(Seq<u8>),
    Conditional { popped_operand: bool },
    Active(Route),
}

pub struct SpecAdvanceStep {
    pub opcode: u8,
    pub next_pc: usize,
    pub next_op_count: u32,
    pub next_cond_stack: ConditionStack,
    pub action: SpecAdvanceAction,
}

pub open spec fn advance_view<'a>(
    res: Result<AdvanceStep<'a>, AdvanceError>,
) -> Result<SpecAdvanceStep, AdvanceError> {
    match res {
        Ok(s) => Ok(SpecAdvanceStep {
            opcode: s.opcode,
            next_pc: s.next_pc,
            next_op_count: s.next_op_count,
            next_cond_stack: s.next_cond_stack,
            action: match s.action {
                AdvanceAction::Skip => SpecAdvanceAction::Skip,
                AdvanceAction::PushData(d) => SpecAdvanceAction::PushData(d@),
                AdvanceAction::Conditional { popped_operand } => {
                    SpecAdvanceAction::Conditional { popped_operand }
                }
                AdvanceAction::Active(r) => SpecAdvanceAction::Active(r),
            },
        }),
        Err(err) => Err(err),
    }
}

pub open spec fn spec_cond_op(opcode: u8) -> Option<CondOp> {
    match opcode {
        0x63 => Some(CondOp::If),
        0x64 => Some(CondOp::NotIf),
        0x67 => Some(CondOp::Else),
        0x68 => Some(CondOp::EndIf),
        _ => None,
    }
}

pub open spec fn spec_advance(
    script: Seq<u8>,
    pc: usize,
    op_count: u32,
    cond_stack: ConditionStack,
    version: ScriptVersion,
    top_operand: Option<Seq<u8>>,
) -> Result<SpecAdvanceStep, AdvanceError> {
    let is_tapscript = version == ScriptVersion::Tapscript;
    let executing = fragment::spec_cond_stack_executing(cond_stack);
    match fetch::spec_fetch(script, pc, op_count, is_tapscript, executing) {
        Err(err) => Err(AdvanceError::Fetch(err)),
        Ok(s) => {
            let tr: Result<(ConditionStack, SpecAdvanceAction), AdvanceError> = match s.action {
                fetch::SpecFetchAction::Skip => Ok((cond_stack, SpecAdvanceAction::Skip)),
                fetch::SpecFetchAction::PushData(d) => Ok((cond_stack, SpecAdvanceAction::PushData(d))),
                fetch::SpecFetchAction::Active(r) => Ok((cond_stack, SpecAdvanceAction::Active(r))),
                fetch::SpecFetchAction::Conditional => match spec_cond_op(s.opcode) {
                    None => Err(AdvanceError::Fetch(StepError::BadOpcode)),
                    Some(op) => match fragment::spec_step_conditional(
                        cond_stack, version, false, op, top_operand,
                    ) {
                        Ok(t) => Ok((t.next, SpecAdvanceAction::Conditional { popped_operand: t.popped_operand })),
                        Err(err) => Err(AdvanceError::Cond(err)),
                    },
                },
            };
            match tr {
                Ok((next_cond_stack, action)) => Ok(SpecAdvanceStep {
                    opcode: s.opcode,
                    next_pc: s.next_pc,
                    next_op_count: s.next_op_count,
                    next_cond_stack,
                    action,
                }),
                Err(err) => Err(err),
            }
        }
    }
}

} // verus!

/// Decodes, pre-checks, and advances conditional state for one script instruction.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        fragment::spec_cond_stack_wf(cond_stack),
    ensures
        advance_view(result) == spec_advance(
            script@, pc, op_count, cond_stack, version, fragment::spec_opt_bytes(top_operand),
        ),
        match fetch::spec_fetch(
            script@, pc, op_count, version == ScriptVersion::Tapscript,
            fragment::spec_cond_stack_executing(cond_stack),
        ) {
            Err(err) => result == Err(AdvanceError::Fetch(err)),
            Ok(fstep) => match result {
                Ok(step) =>
                    step.opcode == fstep.opcode
                    && step.next_pc == fstep.next_pc
                    && step.next_op_count == fstep.next_op_count
                    && pc < step.next_pc
                    && step.next_pc <= script@.len()
                    && script@.len() - step.next_pc < script@.len() - pc
                    && fragment::spec_cond_stack_wf(step.next_cond_stack)
                    && match step.action {
                        AdvanceAction::Skip =>
                            !fragment::spec_cond_stack_executing(cond_stack)
                            && step.next_cond_stack == cond_stack,
                        AdvanceAction::PushData(data) =>
                            fragment::spec_cond_stack_executing(cond_stack)
                            && step.next_cond_stack == cond_stack
                            && data@.len() <= 520,
                        AdvanceAction::Conditional { popped_operand } =>
                            (popped_operand <==> (fragment::spec_cond_stack_executing(cond_stack)
                                && (step.opcode == 0x63 || step.opcode == 0x64)))
                            && (popped_operand ==> match top_operand { Some(_) => true, None => false }),
                        AdvanceAction::Active(_) =>
                            fragment::spec_cond_stack_executing(cond_stack)
                            && step.next_cond_stack == cond_stack,
                    },
                Err(AdvanceError::Fetch(err)) =>
                    fstep.action == fetch::SpecFetchAction::Conditional
                    && match spec_cond_op(fstep.opcode) { None => true, Some(_) => false }
                    && err == StepError::BadOpcode,
                Err(AdvanceError::Cond(err)) =>
                    fstep.action == fetch::SpecFetchAction::Conditional
                    && match spec_cond_op(fstep.opcode) {
                        Some(op) => fragment::spec_step_conditional(
                            cond_stack, version, false, op, fragment::spec_opt_bytes(top_operand),
                        ) == Err(err),
                        None => false,
                    },
            },
        },
))]
pub fn advance<'a>(
    script: &'a [u8],
    pc: usize,
    op_count: u32,
    cond_stack: ConditionStack,
    version: ScriptVersion,
    top_operand: Option<&[u8]>,
) -> Result<AdvanceStep<'a>, AdvanceError> {
    let is_tapscript = matches!(version, ScriptVersion::Tapscript);
    let executing = fragment::cond_stack_is_executing(cond_stack);
    let fetched = match fetch::fetch(script, pc, op_count, is_tapscript, executing) {
        Ok(step) => step,
        Err(err) => return Err(AdvanceError::Fetch(err)),
    };
    let (next_cond_stack, action) = match fetched.action {
        FetchAction::Skip => (cond_stack, AdvanceAction::Skip),
        FetchAction::PushData(data) => (cond_stack, AdvanceAction::PushData(data)),
        FetchAction::Active(route) => (cond_stack, AdvanceAction::Active(route)),
        FetchAction::Conditional => {
            let op = match fetched.opcode {
                0x63 => CondOp::If,
                0x64 => CondOp::NotIf,
                0x67 => CondOp::Else,
                0x68 => CondOp::EndIf,
                _ => return Err(AdvanceError::Fetch(StepError::BadOpcode)),
            };
            let tr = match fragment::step_conditional(cond_stack, version, false, op, top_operand) {
                Ok(tr) => tr,
                Err(err) => return Err(AdvanceError::Cond(err)),
            };
            (
                tr.next,
                AdvanceAction::Conditional {
                    popped_operand: tr.popped_operand,
                },
            )
        }
    };
    Ok(AdvanceStep {
        opcode: fetched.opcode,
        next_pc: fetched.next_pc,
        next_op_count: fetched.next_op_count,
        next_cond_stack,
        action,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fragment::{cond_stack_empty, cond_stack_is_executing, finish_conditionals};

    #[test]
    fn error_precedence_bounds_and_minimal_if() {
        let cs = cond_stack_empty();
        assert_eq!(
            advance(&[], 0, 0, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::BadOpcode))
        );
        assert_eq!(
            advance(&[0x51], 1, 0, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::BadOpcode))
        );
        // Fetch op_count limit beats conditional MissingOperand / CondStackUnderflow and DisabledOpcode.
        assert_eq!(
            advance(&[0x63], 0, 201, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::OpCount))
        );
        assert_eq!(
            advance(&[0x67], 0, 201, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::OpCount))
        );
        assert_eq!(
            advance(&[0x63], 0, 0, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Cond(CondError::MissingOperand))
        );
        assert_eq!(
            advance(&[0x67], 0, 0, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Cond(CondError::CondStackUnderflow))
        );
        assert_eq!(
            advance(&[0x68], 0, 0, cs, ScriptVersion::Base, None),
            Err(AdvanceError::Cond(CondError::CondStackUnderflow))
        );

        let inactive = advance(&[0x63], 0, 0, cs, ScriptVersion::Base, Some(&[]))
            .unwrap()
            .next_cond_stack;
        assert_eq!(
            advance(&[0x65], 0, 0, inactive, ScriptVersion::Tapscript, None),
            Err(AdvanceError::Fetch(StepError::BadOpcode))
        );
        assert_eq!(
            advance(&[0x7e], 0, 0, inactive, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::DisabledOpcode))
        );
        assert_eq!(
            advance(&[0x7e], 0, 201, inactive, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::OpCount))
        );

        let mut big = [0u8; 524];
        big[0] = 0x4d;
        big[1..3].copy_from_slice(&521u16.to_le_bytes());
        assert_eq!(
            advance(&big, 0, 0, inactive, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::PushSize))
        );
        assert_eq!(
            advance(&big[..523], 0, 0, inactive, ScriptVersion::Base, None),
            Err(AdvanceError::Fetch(StepError::BadOpcode))
        );

        // minimal_if is false for WitnessV0/Base, while Tapscript minimal-IF remains mandatory.
        let w0 = advance(&[0x63], 0, 0, cs, ScriptVersion::WitnessV0, Some(&[0x02])).unwrap();
        assert!(cond_stack_is_executing(w0.next_cond_stack));
        assert_eq!(
            w0.action,
            AdvanceAction::Conditional {
                popped_operand: true
            }
        );
        let base_notif =
            advance(&[0x64], 0, 0, cs, ScriptVersion::Base, Some(&[0x00, 0x80])).unwrap();
        assert!(cond_stack_is_executing(base_notif.next_cond_stack));
        assert_eq!(
            advance(&[0x63], 0, 0, cs, ScriptVersion::Tapscript, Some(&[0x02])),
            Err(AdvanceError::Cond(CondError::TapscriptNonMinimalIf)),
        );
        let tap = advance(
            &[0x63],
            0,
            u32::MAX,
            cs,
            ScriptVersion::Tapscript,
            Some(&[0x01]),
        )
        .unwrap();
        assert_eq!(tap.next_op_count, u32::MAX);
        assert!(cond_stack_is_executing(tap.next_cond_stack));
    }

    #[test]
    fn chained_loop_trace_progress_and_pop_relation() {
        let script = [
            0x02, 0xde, 0xad, 0x63, 0x01, 0xaa, 0x63, 0x6a, 0x67, 0x68, 0x67, 0x51, 0x68,
        ];
        let expected = &[
            (None, 3, 0, true, AdvanceAction::PushData(&[0xde, 0xad])),
            (
                Some(&[][..]),
                4,
                1,
                false,
                AdvanceAction::Conditional {
                    popped_operand: true,
                },
            ),
            (None, 6, 1, false, AdvanceAction::Skip),
            (
                None,
                7,
                2,
                false,
                AdvanceAction::Conditional {
                    popped_operand: false,
                },
            ),
            (None, 8, 3, false, AdvanceAction::Skip),
            (
                None,
                9,
                4,
                false,
                AdvanceAction::Conditional {
                    popped_operand: false,
                },
            ),
            (
                None,
                10,
                5,
                false,
                AdvanceAction::Conditional {
                    popped_operand: false,
                },
            ),
            (
                None,
                11,
                6,
                true,
                AdvanceAction::Conditional {
                    popped_operand: false,
                },
            ),
            (
                None,
                12,
                6,
                true,
                AdvanceAction::Active(Route::PushSmallInt),
            ),
            (
                None,
                13,
                7,
                true,
                AdvanceAction::Conditional {
                    popped_operand: false,
                },
            ),
        ];
        let (mut pc, mut op_count, mut cond) = (0usize, 0u32, cond_stack_empty());
        for &(top, next_pc, next_ops, exec_after, action) in expected {
            let step = advance(&script, pc, op_count, cond, ScriptVersion::Base, top).unwrap();
            assert!(step.next_pc > pc && step.next_pc == next_pc);
            assert_eq!(
                (
                    step.next_op_count,
                    cond_stack_is_executing(step.next_cond_stack),
                    step.action
                ),
                (next_ops, exec_after, action)
            );
            (pc, op_count, cond) = (step.next_pc, step.next_op_count, step.next_cond_stack);
        }
        assert_eq!(pc, script.len());
        assert_eq!(finish_conditionals(cond), Ok(()));
    }
}
