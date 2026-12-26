#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const MAX_SCRIPT_SIZE: usize = 10_000;
pub const MAX_OPS_PER_SCRIPT: u32 = 201;
use crate::push;
#[cfg(test)]
use crate::push::OP_16;

const OP_IF: u8 = 0x63;
const OP_NOTIF: u8 = 0x64;
const OP_VERIF: u8 = 0x65;
const OP_VERNOTIF: u8 = 0x66;
const OP_ELSE: u8 = 0x67;
const OP_ENDIF: u8 = 0x68;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepError {
    ScriptSize,
    BadOpcode,
    PushSize,
    OpCount,
    DisabledOpcode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepAction {
    Skip,
    PushData,
    Conditional,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepDecision {
    pub next_pc: usize,
    pub next_op_count: u32,
    pub action: StepAction,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_is_disabled_opcode(op: u8) -> bool {
    (0x7eu8 <= op && op <= 0x81u8)
        || (0x83u8 <= op && op <= 0x86u8)
        || (0x8du8 <= op && op <= 0x8eu8)
        || (0x95u8 <= op && op <= 0x99u8)
}

pub open spec fn spec_is_conditional_opcode(op: u8) -> bool {
    op == 0x63u8 || op == 0x64u8 || op == 0x67u8 || op == 0x68u8
}

pub open spec fn spec_is_verif_opcode(op: u8) -> bool {
    op == 0x65u8 || op == 0x66u8
}

pub open spec fn spec_counts_toward_op_limit(op: u8, is_tapscript: bool) -> bool {
    op > 0x60u8 && !is_tapscript
}

pub open spec fn spec_push_too_large(push_len: Option<usize>) -> bool {
    match push_len {
        Some(len) => len > 520usize,
        None => false,
    }
}

pub open spec fn spec_advance_opcode_pos(opcode_pos: u32) -> Result<u32, StepError> {
    if opcode_pos == u32::MAX {
        Err(StepError::ScriptSize)
    } else {
        Ok((opcode_pos + 1) as u32)
    }
}

pub open spec fn spec_pre_exec_step(
    script_len: usize, pc: usize, next_pc: usize, opcode: u8,
    push_len: Option<usize>, op_count: u32, is_tapscript: bool, executing: bool,
) -> Result<StepDecision, StepError> {
    if next_pc <= pc || next_pc > script_len {
        Err(StepError::BadOpcode)
    } else if spec_push_too_large(push_len) {
        Err(StepError::PushSize)
    } else if spec_counts_toward_op_limit(opcode, is_tapscript) && op_count >= 201u32 {
        Err(StepError::OpCount)
    } else if spec_is_disabled_opcode(opcode) {
        Err(StepError::DisabledOpcode)
    } else {
        let next_op_count: u32 = if spec_counts_toward_op_limit(opcode, is_tapscript) {
            (op_count + 1) as u32
        } else {
            op_count
        };
        match push_len {
            Some(_) => Ok(StepDecision {
                next_pc, next_op_count,
                action: if executing { StepAction::PushData } else { StepAction::Skip },
            }),
            None => if spec_is_conditional_opcode(opcode) {
                Ok(StepDecision { next_pc, next_op_count, action: StepAction::Conditional })
            } else if spec_is_verif_opcode(opcode) {
                Err(StepError::BadOpcode)
            } else {
                Ok(StepDecision {
                    next_pc, next_op_count,
                    action: if executing { StepAction::Active } else { StepAction::Skip },
                })
            },
        }
    }
}

pub proof fn lemma_step_progress_and_bounds(
    script_len: usize, pc: usize, next_pc: usize, opcode: u8,
    push_len: Option<usize>, op_count: u32, opcode_pos: u32,
    is_tapscript: bool, executing: bool,
)
    requires
        opcode_pos as int <= pc as int,
    ensures
        match spec_pre_exec_step(
            script_len, pc, next_pc, opcode, push_len, op_count, is_tapscript, executing,
        ) {
            Ok(d) =>
                pc < d.next_pc && d.next_pc <= script_len
                && script_len - d.next_pc < script_len - pc
                && ((!is_tapscript && script_len <= 10_000usize) ==> (
                    opcode_pos < 10_000u32
                    && spec_advance_opcode_pos(opcode_pos) == Ok((opcode_pos + 1) as u32)
                    && opcode_pos as int + 1 <= d.next_pc as int
                    && d.next_pc <= 10_000usize
                ))
                && ((is_tapscript && script_len as int <= u32::MAX as int) ==> (
                    opcode_pos < u32::MAX
                    && spec_advance_opcode_pos(opcode_pos) == Ok((opcode_pos + 1) as u32)
                    && opcode_pos as int + 1 <= d.next_pc as int
                ))
                && match spec_advance_opcode_pos(opcode_pos) {
                    Ok(next_pos) =>
                        next_pos as int == opcode_pos as int + 1
                        && next_pos as int <= d.next_pc as int,
                    Err(StepError::ScriptSize) =>
                        opcode_pos == u32::MAX && script_len as int > u32::MAX as int,
                    Err(_) => false,
                },
            Err(_) => true,
        },
{
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result == spec_is_disabled_opcode(op),
))]
pub fn is_disabled_opcode(op: u8) -> bool {
    matches!(op, 0x7e..=0x81 | 0x83..=0x86 | 0x8d..=0x8e | 0x95..=0x99)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures match result {
        Ok(()) => is_tapscript || script_len <= 10_000usize,
        Err(StepError::ScriptSize) => !is_tapscript && script_len > 10_000usize,
        Err(_) => false,
    },
))]
pub fn check_script_size(script_len: usize, is_tapscript: bool) -> Result<(), StepError> {
    if !is_tapscript && script_len > MAX_SCRIPT_SIZE {
        Err(StepError::ScriptSize)
    } else {
        Ok(())
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_advance_opcode_pos(opcode_pos),
        match result {
            Ok(next) => opcode_pos < u32::MAX && next as int == opcode_pos as int + 1,
            Err(StepError::ScriptSize) => opcode_pos == u32::MAX,
            Err(_) => false,
        },
))]
pub fn advance_opcode_pos(opcode_pos: u32) -> Result<u32, StepError> {
    if opcode_pos == u32::MAX {
        Err(StepError::ScriptSize)
    } else {
        Ok(opcode_pos + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishError {
    StackSize,
    Position(StepError),
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Ok(next) =>
                stack_len as int + alt_len as int <= 1000 && opcode_pos != u32::MAX
                && next as int == opcode_pos as int + 1,
            Err(FinishError::StackSize) => stack_len as int + alt_len as int > 1000,
            Err(FinishError::Position(StepError::ScriptSize)) =>
                stack_len as int + alt_len as int <= 1000 && opcode_pos == u32::MAX,
            Err(FinishError::Position(_)) => false,
        },
))]
pub fn finish_step(stack_len: usize, alt_len: usize, opcode_pos: u32) -> Result<u32, FinishError> {
    if !crate::stack_index::within_limit(stack_len, alt_len) {
        return Err(FinishError::StackSize);
    }
    match advance_opcode_pos(opcode_pos) {
        Ok(next) => Ok(next),
        Err(e) => Err(FinishError::Position(e)),
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_pre_exec_step(
            script_len, pc, next_pc, opcode, push_len, op_count, is_tapscript, executing,
        ),
        match result {
            Ok(d) =>
                pc < d.next_pc && d.next_pc == next_pc && d.next_pc <= script_len
                && script_len - d.next_pc < script_len - pc
                && !spec_push_too_large(push_len) && !spec_is_disabled_opcode(opcode)
                && (spec_counts_toward_op_limit(opcode, is_tapscript) ==>
                    op_count < 201u32 && d.next_op_count as int == op_count as int + 1
                    && d.next_op_count <= 201u32)
                && (!spec_counts_toward_op_limit(opcode, is_tapscript) ==>
                    d.next_op_count == op_count)
                && match d.action {
                    StepAction::PushData => executing && push_len != None::<usize>,
                    StepAction::Conditional =>
                        push_len == None::<usize> && spec_is_conditional_opcode(opcode),
                    StepAction::Active =>
                        executing && push_len == None::<usize>
                        && !spec_is_conditional_opcode(opcode) && !spec_is_verif_opcode(opcode),
                    StepAction::Skip => !executing && (push_len != None::<usize>
                        || (!spec_is_conditional_opcode(opcode) && !spec_is_verif_opcode(opcode))),
                },
            Err(StepError::BadOpcode) =>
                (next_pc <= pc || next_pc > script_len)
                || (pc < next_pc && next_pc <= script_len && !spec_push_too_large(push_len)
                    && !(spec_counts_toward_op_limit(opcode, is_tapscript) && op_count >= 201u32)
                    && !spec_is_disabled_opcode(opcode)
                    && push_len == None::<usize> && spec_is_verif_opcode(opcode)),
            Err(StepError::PushSize) =>
                pc < next_pc && next_pc <= script_len && spec_push_too_large(push_len),
            Err(StepError::OpCount) =>
                pc < next_pc && next_pc <= script_len && !spec_push_too_large(push_len)
                && spec_counts_toward_op_limit(opcode, is_tapscript) && op_count >= 201u32,
            Err(StepError::DisabledOpcode) =>
                pc < next_pc && next_pc <= script_len && !spec_push_too_large(push_len)
                && !(spec_counts_toward_op_limit(opcode, is_tapscript) && op_count >= 201u32)
                && spec_is_disabled_opcode(opcode),
            Err(StepError::ScriptSize) => false,
        },
))]
pub fn pre_exec_step(
    script_len: usize,
    pc: usize,
    next_pc: usize,
    opcode: u8,
    push_len: Option<usize>,
    op_count: u32,
    is_tapscript: bool,
    executing: bool,
) -> Result<StepDecision, StepError> {
    if next_pc <= pc || next_pc > script_len {
        return Err(StepError::BadOpcode);
    }
    if match push_len {
        Some(len) => !push::is_eval_push_size_ok(len),
        None => false,
    } {
        return Err(StepError::PushSize);
    }
    let next_op_count = if !push::is_push_only_opcode(opcode) && !is_tapscript {
        if op_count >= MAX_OPS_PER_SCRIPT {
            return Err(StepError::OpCount);
        }
        op_count + 1
    } else {
        op_count
    };
    if is_disabled_opcode(opcode) {
        return Err(StepError::DisabledOpcode);
    }
    let action = match push_len {
        Some(_) => {
            if executing {
                StepAction::PushData
            } else {
                StepAction::Skip
            }
        }
        None => {
            if opcode == OP_IF || opcode == OP_NOTIF || opcode == OP_ELSE || opcode == OP_ENDIF {
                StepAction::Conditional
            } else if opcode == OP_VERIF || opcode == OP_VERNOTIF {
                return Err(StepError::BadOpcode);
            } else if executing {
                StepAction::Active
            } else {
                StepAction::Skip
            }
        }
    };
    Ok(StepDecision {
        next_pc,
        next_op_count,
        action,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_opcodes_and_precedence() {
        let disabled = [
            0x7e, 0x7f, 0x80, 0x81, 0x83, 0x84, 0x85, 0x86, 0x8d, 0x8e, 0x95, 0x96, 0x97, 0x98,
            0x99,
        ];
        assert_eq!((0u8..=255).filter(|&op| is_disabled_opcode(op)).count(), 15);
        for op in disabled {
            assert!(is_disabled_opcode(op));
            for tap in [false, true] {
                for exec in [false, true] {
                    assert_eq!(
                        pre_exec_step(4, 0, 1, op, None, 0, tap, exec),
                        Err(StepError::DisabledOpcode)
                    );
                }
            }
        }
        for ok_op in [0x7d, 0x82, 0x87, 0x89, 0x8a, 0x8c, 0x8f, 0x94, 0x9a] {
            assert!(!is_disabled_opcode(ok_op));
        }
        // Precedence: PC bounds > push size > op_count > disabled > verif.
        assert_eq!(
            pre_exec_step(4, 2, 2, 0x7e, Some(521), u32::MAX, false, false),
            Err(StepError::BadOpcode)
        );
        assert_eq!(
            pre_exec_step(4, 3, 1, 0x7e, Some(521), u32::MAX, false, false),
            Err(StepError::BadOpcode)
        );
        assert_eq!(
            pre_exec_step(4, 3, 5, 0x7e, Some(521), u32::MAX, false, false),
            Err(StepError::BadOpcode)
        );
        assert_eq!(
            pre_exec_step(4, 2, 3, 0x7e, Some(521), u32::MAX, false, false),
            Err(StepError::PushSize)
        );
        assert_eq!(
            pre_exec_step(4, 2, 3, 0x7e, None, 201, false, false),
            Err(StepError::OpCount)
        );
        assert_eq!(
            pre_exec_step(4, 2, 3, 0x7e, None, 201, true, false),
            Err(StepError::DisabledOpcode)
        );
        assert_eq!(
            pre_exec_step(4, 2, 3, OP_VERIF, None, 201, false, false),
            Err(StepError::OpCount)
        );
        assert_eq!(
            pre_exec_step(4, 2, 3, OP_VERIF, None, 201, true, false),
            Err(StepError::BadOpcode)
        );
    }

    #[test]
    fn push_size_op_count_and_tapscript_edges() {
        let d = |next_pc, next_op_count, action| {
            Ok(StepDecision {
                next_pc,
                next_op_count,
                action,
            })
        };
        assert_eq!(
            pre_exec_step(600, 0, 523, 0x4d, Some(520), 201, false, true),
            d(523, 201, StepAction::PushData)
        );
        assert_eq!(
            pre_exec_step(600, 0, 523, 0x4d, Some(520), 201, false, false),
            d(523, 201, StepAction::Skip)
        );
        assert_eq!(
            pre_exec_step(600, 0, 524, 0x4d, Some(521), 0, false, false),
            Err(StepError::PushSize)
        );
        assert_eq!(
            pre_exec_step(600, 0, 524, 0x4d, Some(521), 0, true, false),
            Err(StepError::PushSize)
        );
        assert_eq!(
            pre_exec_step(2, 0, 1, 0x50, None, u32::MAX, false, false),
            d(1, u32::MAX, StepAction::Skip)
        );
        assert_eq!(
            pre_exec_step(2, 0, 1, OP_16, None, u32::MAX, false, true),
            d(1, u32::MAX, StepAction::Active)
        );
        assert_eq!(
            pre_exec_step(2, 0, 1, 0x61, None, 200, false, false),
            d(1, 201, StepAction::Skip)
        );
        assert_eq!(
            pre_exec_step(2, 0, 1, 0x61, None, 201, false, false),
            Err(StepError::OpCount)
        );
        assert_eq!(
            pre_exec_step(2, 0, 1, 0x61, None, u32::MAX, false, true),
            Err(StepError::OpCount)
        );
        assert_eq!(
            pre_exec_step(2, 0, 1, 0x61, None, u32::MAX, true, true),
            d(1, u32::MAX, StepAction::Active)
        );
        assert_eq!(
            pre_exec_step(
                usize::MAX,
                usize::MAX - 1,
                usize::MAX,
                0x61,
                None,
                0,
                true,
                true
            ),
            d(usize::MAX, 0, StepAction::Active),
        );
    }

    #[test]
    fn conditionals_verif_skipped_and_bounds() {
        for op in [OP_IF, OP_NOTIF, OP_ELSE, OP_ENDIF] {
            for exec in [false, true] {
                assert_eq!(
                    pre_exec_step(4, 0, 1, op, None, 5, false, exec),
                    Ok(StepDecision {
                        next_pc: 1,
                        next_op_count: 6,
                        action: StepAction::Conditional
                    }),
                );
                assert_eq!(
                    pre_exec_step(4, 0, 1, op, None, 5, true, exec),
                    Ok(StepDecision {
                        next_pc: 1,
                        next_op_count: 5,
                        action: StepAction::Conditional
                    }),
                );
            }
        }
        for op in [OP_VERIF, OP_VERNOTIF] {
            for tap in [false, true] {
                for exec in [false, true] {
                    assert_eq!(
                        pre_exec_step(4, 0, 1, op, None, 0, tap, exec),
                        Err(StepError::BadOpcode)
                    );
                }
            }
        }
        for op in [0x50, 0x62, 0x6a, 0x89, 0x8a, 0xab, 0xff] {
            assert_eq!(
                pre_exec_step(4, 0, 1, op, None, 0, true, false)
                    .unwrap()
                    .action,
                StepAction::Skip
            );
            assert_eq!(
                pre_exec_step(4, 0, 1, op, None, 0, true, true)
                    .unwrap()
                    .action,
                StepAction::Active
            );
        }
        assert_eq!(check_script_size(MAX_SCRIPT_SIZE, false), Ok(()));
        assert_eq!(
            check_script_size(MAX_SCRIPT_SIZE + 1, false),
            Err(StepError::ScriptSize)
        );
        assert_eq!(check_script_size(MAX_SCRIPT_SIZE + 1, true), Ok(()));
        assert_eq!(check_script_size(usize::MAX, true), Ok(()));
        assert_eq!(advance_opcode_pos(0), Ok(1));
        assert_eq!(advance_opcode_pos(u32::MAX - 1), Ok(u32::MAX));
        assert_eq!(advance_opcode_pos(u32::MAX), Err(StepError::ScriptSize));
        assert_eq!(finish_step(999, 1, u32::MAX - 1), Ok(u32::MAX));
        assert_eq!(
            finish_step(999, 1, u32::MAX),
            Err(FinishError::Position(StepError::ScriptSize))
        );
        assert_eq!(finish_step(1000, 1, u32::MAX), Err(FinishError::StackSize));
        assert_eq!(finish_step(usize::MAX, 1, 0), Err(FinishError::StackSize));
    }
}
