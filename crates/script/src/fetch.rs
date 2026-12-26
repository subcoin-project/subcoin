//! Single-step Bitcoin Script instruction fetch composing push decoding,
//! pre-execution consensus checks, and active opcode routing (`no_std`, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::opcode::{self, Route};
use crate::step::{StepAction, StepError};
use crate::{push, step};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchAction<'a> {
    Skip,
    PushData(&'a [u8]),
    Conditional,
    Active(Route),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FetchStep<'a> {
    pub opcode: u8,
    pub next_pc: usize,
    pub next_op_count: u32,
    pub action: FetchAction<'a>,
}

#[cfg(verus_keep_ghost)]
verus! {

pub enum SpecFetchAction {
    Skip,
    PushData(Seq<u8>),
    Conditional,
    Active(Route),
}

pub struct SpecFetchStep {
    pub opcode: u8,
    pub next_pc: usize,
    pub next_op_count: u32,
    pub action: SpecFetchAction,
}

pub open spec fn fetch_action_view<'a>(action: FetchAction<'a>) -> SpecFetchAction {
    match action {
        FetchAction::Skip => SpecFetchAction::Skip,
        FetchAction::PushData(data) => SpecFetchAction::PushData(data@),
        FetchAction::Conditional => SpecFetchAction::Conditional,
        FetchAction::Active(route) => SpecFetchAction::Active(route),
    }
}

pub open spec fn fetch_step_view<'a>(step: FetchStep<'a>) -> SpecFetchStep {
    SpecFetchStep {
        opcode: step.opcode,
        next_pc: step.next_pc,
        next_op_count: step.next_op_count,
        action: fetch_action_view(step.action),
    }
}

pub open spec fn fetch_view<'a>(
    res: Result<FetchStep<'a>, StepError>,
) -> Result<SpecFetchStep, StepError> {
    match res {
        Ok(step) => Ok(fetch_step_view(step)),
        Err(err) => Err(err),
    }
}

pub open spec fn spec_fetch(
    script: Seq<u8>,
    pc: usize,
    op_count: u32,
    is_tapscript: bool,
    executing: bool,
) -> Result<SpecFetchStep, StepError> {
    match push::spec_get_op(script, pc as int) {
        Ok(Some(op)) => {
            let push_len: Option<usize> = match op.data {
                Some(d) => Some(d.len() as usize),
                None => None,
            };
            match step::spec_pre_exec_step(
                script.len() as usize,
                pc,
                op.next as usize,
                op.opcode,
                push_len,
                op_count,
                is_tapscript,
                executing,
            ) {
                Ok(decision) => match decision.action {
                    StepAction::Skip => Ok(SpecFetchStep {
                        opcode: op.opcode,
                        next_pc: decision.next_pc,
                        next_op_count: decision.next_op_count,
                        action: SpecFetchAction::Skip,
                    }),
                    StepAction::PushData => match op.data {
                        Some(d) => Ok(SpecFetchStep {
                            opcode: op.opcode,
                            next_pc: decision.next_pc,
                            next_op_count: decision.next_op_count,
                            action: SpecFetchAction::PushData(d),
                        }),
                        None => Err(StepError::BadOpcode),
                    },
                    StepAction::Conditional => Ok(SpecFetchStep {
                        opcode: op.opcode,
                        next_pc: decision.next_pc,
                        next_op_count: decision.next_op_count,
                        action: SpecFetchAction::Conditional,
                    }),
                    StepAction::Active => Ok(SpecFetchStep {
                        opcode: op.opcode,
                        next_pc: decision.next_pc,
                        next_op_count: decision.next_op_count,
                        action: SpecFetchAction::Active(opcode::spec_classify(op.opcode)),
                    }),
                },
                Err(err) => Err(err),
            }
        }
        Ok(None) => Err(StepError::BadOpcode),
        Err(_) => Err(StepError::BadOpcode),
    }
}

pub proof fn lemma_fetch_error_precedence(
    script: Seq<u8>,
    pc: usize,
    op_count: u32,
    is_tapscript: bool,
    executing: bool,
)
    requires
        script.len() <= usize::MAX,
        pc < script.len(),
    ensures
        spec_fetch(script, pc, op_count, is_tapscript, executing)
            != Err(StepError::ScriptSize),
        match push::spec_get_op(script, pc as int) {
            Err(_) =>
                spec_fetch(script, pc, op_count, is_tapscript, executing)
                    == Err(StepError::BadOpcode),
            Ok(None) => false,
            Ok(Some(op)) =>
                if push::spec_is_data_push_opcode(op.opcode)
                    && push::spec_push_payload_len(script, pc as int) > 520
                {
                    spec_fetch(script, pc, op_count, is_tapscript, executing)
                        == Err(StepError::PushSize)
                } else if step::spec_counts_toward_op_limit(op.opcode, is_tapscript)
                    && op_count >= 201u32
                {
                    spec_fetch(script, pc, op_count, is_tapscript, executing)
                        == Err(StepError::OpCount)
                } else if step::spec_is_disabled_opcode(op.opcode) {
                    spec_fetch(script, pc, op_count, is_tapscript, executing)
                        == Err(StepError::DisabledOpcode)
                } else if step::spec_is_verif_opcode(op.opcode) {
                    spec_fetch(script, pc, op_count, is_tapscript, executing)
                        == Err(StepError::BadOpcode)
                } else {
                    match spec_fetch(script, pc, op_count, is_tapscript, executing) {
                        Ok(_) => true,
                        Err(_) => false,
                    }
                },
        },
{
    match push::spec_get_op(script, pc as int) {
        Ok(Some(op)) => {
            if push::spec_is_data_push_opcode(op.opcode) {
                let start = pc as int + 1 + push::spec_pushdata_len_width(op.opcode);
                let len = push::spec_push_payload_len(script, pc as int);
                assert(op.next == start + len);
                assert(op.data == Some(script.subrange(start, start + len)));
                assert(script.subrange(start, start + len).len() == len);
            }
        }
        Ok(None) => {}
        Err(_) => {}
    }
}

pub proof fn lemma_fetch_data_route_and_progress(
    script: Seq<u8>,
    pc: usize,
    op_count: u32,
    is_tapscript: bool,
    executing: bool,
)
    requires
        script.len() <= usize::MAX,
    ensures
        match spec_fetch(script, pc, op_count, is_tapscript, executing) {
            Ok(step) =>
                pc < step.next_pc
                && step.next_pc <= script.len()
                && script.len() - step.next_pc < script.len() - pc
                && step.opcode == script[pc as int]
                && !step::spec_is_disabled_opcode(step.opcode)
                && !step::spec_is_verif_opcode(step.opcode)
                && (push::spec_is_data_push_opcode(step.opcode) ==> {
                    let start = pc as int + 1 + push::spec_pushdata_len_width(step.opcode);
                    let len = push::spec_push_payload_len(script, pc as int);
                    step.next_pc as int == start + len
                        && len <= 520
                        && step.next_op_count == op_count
                        && (executing ==>
                            step.action == SpecFetchAction::PushData(
                                script.subrange(start, start + len),
                            ))
                        && (!executing ==> step.action == SpecFetchAction::Skip)
                })
                && (!push::spec_is_data_push_opcode(step.opcode) ==> (
                    step.next_pc as int == pc as int + 1
                    && (step::spec_is_conditional_opcode(step.opcode) ==>
                        step.action == SpecFetchAction::Conditional)
                    && ((!step::spec_is_conditional_opcode(step.opcode) && !executing) ==>
                        step.action == SpecFetchAction::Skip)
                    && ((!step::spec_is_conditional_opcode(step.opcode) && executing) ==> (
                        step.action == SpecFetchAction::Active(opcode::spec_classify(step.opcode))
                        && ((opcode::spec_classify(step.opcode) == Route::BadOpcode)
                            <==> (opcode::spec_is_reserved(step.opcode)
                                || opcode::spec_is_unknown(step.opcode)))
                    ))
                )),
            Err(_) => true,
        },
{
    match push::spec_get_op(script, pc as int) {
        Ok(Some(op)) => {
            if push::spec_is_data_push_opcode(op.opcode) {
                let start = pc as int + 1 + push::spec_pushdata_len_width(op.opcode);
                let len = push::spec_push_payload_len(script, pc as int);
                assert(op.next == start + len);
                assert(op.data == Some(script.subrange(start, start + len)));
                assert(script.subrange(start, start + len).len() == len);
            } else {
                opcode::lemma_classify_domain_exhaustive(op.opcode);
            }
        }
        Ok(None) => {}
        Err(_) => {}
    }
}

} // verus!

/// Decodes and pre-checks the instruction at `pc` for the script evaluation loop.
/// Callers advance `opcode_pos` via `step::advance_opcode_pos` after instruction execution
/// and stack-size checks so `OP_CODESEPARATOR` and error precedence match Core v31.0.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        fetch_view(result) == spec_fetch(script@, pc, op_count, is_tapscript, executing),
        match result {
            Ok(step) =>
                pc < step.next_pc
                && step.next_pc <= script@.len()
                && script@.len() - step.next_pc < script@.len() - pc
                && step.opcode == script@[pc as int]
                && !step::spec_is_disabled_opcode(step.opcode)
                && !step::spec_is_verif_opcode(step.opcode)
                && (step::spec_counts_toward_op_limit(step.opcode, is_tapscript) ==>
                    op_count < 201u32
                    && step.next_op_count as int == op_count as int + 1
                    && step.next_op_count <= 201u32)
                && (!step::spec_counts_toward_op_limit(step.opcode, is_tapscript) ==>
                    step.next_op_count == op_count)
                && match step.action {
                    FetchAction::PushData(data) =>
                        executing
                        && push::spec_is_data_push_opcode(step.opcode)
                        && data@.len() <= 520
                        && data@ == script@.subrange(
                            pc as int + 1 + push::spec_pushdata_len_width(step.opcode),
                            step.next_pc as int,
                        )
                        && step.next_pc as int
                            == pc as int + 1 + push::spec_pushdata_len_width(step.opcode)
                                + push::spec_push_payload_len(script@, pc as int),
                    FetchAction::Conditional =>
                        !push::spec_is_data_push_opcode(step.opcode)
                        && step::spec_is_conditional_opcode(step.opcode)
                        && step.next_pc as int == pc as int + 1,
                    FetchAction::Active(route) =>
                        executing
                        && !push::spec_is_data_push_opcode(step.opcode)
                        && !step::spec_is_conditional_opcode(step.opcode)
                        && step.next_pc as int == pc as int + 1
                        && route == opcode::spec_classify(step.opcode)
                        && ((route == Route::BadOpcode)
                            <==> (opcode::spec_is_reserved(step.opcode)
                                || opcode::spec_is_unknown(step.opcode))),
                    FetchAction::Skip =>
                        !executing
                        && match push::spec_get_op(script@, pc as int) {
                            Ok(Some(op)) =>
                                (push::spec_is_data_push_opcode(step.opcode) ==> match op.data {
                                    Some(d) =>
                                        d.len() <= 520
                                        && d == script@.subrange(
                                            pc as int + 1
                                                + push::spec_pushdata_len_width(step.opcode),
                                            step.next_pc as int,
                                        )
                                        && step.next_pc as int
                                            == pc as int + 1
                                                + push::spec_pushdata_len_width(step.opcode)
                                                + push::spec_push_payload_len(script@, pc as int),
                                    None => false,
                                })
                                && (!push::spec_is_data_push_opcode(step.opcode) ==> (
                                    !step::spec_is_conditional_opcode(step.opcode)
                                    && step.next_pc as int == pc as int + 1
                                )),
                            Ok(None) => false,
                            Err(_) => false,
                        },
                },
            Err(StepError::BadOpcode) =>
                match push::spec_get_op(script@, pc as int) {
                    Ok(None) => true,
                    Err(_) => true,
                    Ok(Some(op)) =>
                        !push::spec_is_data_push_opcode(op.opcode)
                        && !(step::spec_counts_toward_op_limit(op.opcode, is_tapscript)
                            && op_count >= 201u32)
                        && !step::spec_is_disabled_opcode(op.opcode)
                        && step::spec_is_verif_opcode(op.opcode),
                },
            Err(StepError::PushSize) =>
                match push::spec_get_op(script@, pc as int) {
                    Ok(Some(op)) =>
                        push::spec_is_data_push_opcode(op.opcode)
                        && match op.data {
                            Some(d) => d.len() > 520,
                            None => false,
                        },
                    Ok(None) => false,
                    Err(_) => false,
                },
            Err(StepError::OpCount) =>
                match push::spec_get_op(script@, pc as int) {
                    Ok(Some(op)) =>
                        !push::spec_is_data_push_opcode(op.opcode)
                        && step::spec_counts_toward_op_limit(op.opcode, is_tapscript)
                        && op_count >= 201u32,
                    Ok(None) => false,
                    Err(_) => false,
                },
            Err(StepError::DisabledOpcode) =>
                match push::spec_get_op(script@, pc as int) {
                    Ok(Some(op)) =>
                        !push::spec_is_data_push_opcode(op.opcode)
                        && !(step::spec_counts_toward_op_limit(op.opcode, is_tapscript)
                            && op_count >= 201u32)
                        && step::spec_is_disabled_opcode(op.opcode),
                    Ok(None) => false,
                    Err(_) => false,
                },
            Err(StepError::ScriptSize) => false,
        },
))]
pub fn fetch<'a>(
    script: &'a [u8],
    pc: usize,
    op_count: u32,
    is_tapscript: bool,
    executing: bool,
) -> Result<FetchStep<'a>, StepError> {
    let op = match push::get_op(script, pc) {
        Ok(Some(op)) => op,
        Ok(None) => return Err(StepError::BadOpcode),
        Err(_) => return Err(StepError::BadOpcode),
    };
    #[allow(clippy::manual_map)] // Verus needs the explicit link to the decoded slice.
    let push_len = match op.data {
        Some(data) => Some(data.len()),
        None => None,
    };
    let decision = step::pre_exec_step(
        script.len(),
        pc,
        op.next,
        op.opcode,
        push_len,
        op_count,
        is_tapscript,
        executing,
    )?;
    let action = match decision.action {
        StepAction::Skip => FetchAction::Skip,
        StepAction::PushData => match op.data {
            Some(data) => FetchAction::PushData(data),
            None => return Err(StepError::BadOpcode),
        },
        StepAction::Conditional => FetchAction::Conditional,
        StepAction::Active => FetchAction::Active(opcode::classify(op.opcode)),
    };
    Ok(FetchStep {
        opcode: op.opcode,
        next_pc: decision.next_pc,
        next_op_count: decision.next_op_count,
        action,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_precedence_data_and_routes() {
        // Malformed pushes (including truncated >520 push) fail with BadOpcode first.
        assert_eq!(fetch(&[], 0, 0, false, true), Err(StepError::BadOpcode));
        assert_eq!(fetch(&[0x51], 1, 0, false, true), Err(StepError::BadOpcode));
        assert_eq!(fetch(&[0x51], 2, 0, false, true), Err(StepError::BadOpcode));
        assert_eq!(
            fetch(&[0x4c], 0, u32::MAX, false, false),
            Err(StepError::BadOpcode)
        );
        assert_eq!(
            fetch(&[0x4d, 0x09, 0x02, 0xaa], 0, u32::MAX, false, false),
            Err(StepError::BadOpcode)
        );

        // Push size boundary: 520 succeeds with exact raw slice; 521 fails even when skipped.
        let mut ok_push = [0x5au8; 523];
        ok_push[0] = 0x4d;
        ok_push[1..3].copy_from_slice(&520u16.to_le_bytes());
        assert_eq!(
            fetch(&ok_push, 0, 201, false, true),
            Ok(FetchStep {
                opcode: 0x4d,
                next_pc: 523,
                next_op_count: 201,
                action: FetchAction::PushData(&ok_push[3..523]),
            })
        );
        assert_eq!(
            fetch(&ok_push, 0, 201, false, false),
            Ok(FetchStep {
                opcode: 0x4d,
                next_pc: 523,
                next_op_count: 201,
                action: FetchAction::Skip,
            })
        );
        let mut big_push = [0x5au8; 524];
        big_push[0] = 0x4d;
        big_push[1..3].copy_from_slice(&521u16.to_le_bytes());
        assert_eq!(
            fetch(&big_push, 0, 0, false, false),
            Err(StepError::PushSize)
        );
        assert_eq!(
            fetch(&big_push, 0, 0, true, false),
            Err(StepError::PushSize)
        );

        // OpCount beats DisabledOpcode and OP_VERIF; both still fail in skipped branches.
        assert_eq!(
            fetch(&[0x7e], 0, 201, false, false),
            Err(StepError::OpCount)
        );
        assert_eq!(
            fetch(&[0x7e], 0, 200, false, false),
            Err(StepError::DisabledOpcode)
        );
        assert_eq!(
            fetch(&[0x7e], 0, u32::MAX, true, false),
            Err(StepError::DisabledOpcode)
        );
        assert_eq!(
            fetch(&[0x65], 0, 201, false, false),
            Err(StepError::OpCount)
        );
        assert_eq!(
            fetch(&[0x65], 0, 200, false, false),
            Err(StepError::BadOpcode)
        );
        assert_eq!(
            fetch(&[0x65], 0, u32::MAX, true, false),
            Err(StepError::BadOpcode)
        );

        // Chaining cursor, conditionals, skipped reserved/unknown vs active routes.
        let script = [0x02, 0xde, 0xad, 0x63, 0x50, 0x6a, 0xff, 0x51];
        assert_eq!(
            fetch(&script, 0, 0, false, true),
            Ok(FetchStep {
                opcode: 0x02,
                next_pc: 3,
                next_op_count: 0,
                action: FetchAction::PushData(&[0xde, 0xad]),
            })
        );
        assert_eq!(
            fetch(&script, 3, 0, false, false),
            Ok(FetchStep {
                opcode: 0x63,
                next_pc: 4,
                next_op_count: 1,
                action: FetchAction::Conditional,
            })
        );
        assert_eq!(
            fetch(&script, 4, 201, false, false),
            Ok(FetchStep {
                opcode: 0x50,
                next_pc: 5,
                next_op_count: 201,
                action: FetchAction::Skip,
            })
        );
        assert_eq!(
            fetch(&script, 4, 201, false, true),
            Ok(FetchStep {
                opcode: 0x50,
                next_pc: 5,
                next_op_count: 201,
                action: FetchAction::Active(Route::BadOpcode),
            })
        );
        assert_eq!(
            fetch(&script, 5, 0, true, false),
            Ok(FetchStep {
                opcode: 0x6a,
                next_pc: 6,
                next_op_count: 0,
                action: FetchAction::Skip,
            })
        );
        assert_eq!(
            fetch(&script, 5, 0, true, true),
            Ok(FetchStep {
                opcode: 0x6a,
                next_pc: 6,
                next_op_count: 0,
                action: FetchAction::Active(Route::Return),
            })
        );
        assert_eq!(
            fetch(&script, 6, 0, true, true),
            Ok(FetchStep {
                opcode: 0xff,
                next_pc: 7,
                next_op_count: 0,
                action: FetchAction::Active(Route::BadOpcode),
            })
        );
        assert_eq!(
            fetch(&script, 7, 201, false, true),
            Ok(FetchStep {
                opcode: 0x51,
                next_pc: 8,
                next_op_count: 201,
                action: FetchAction::Active(Route::PushSmallInt),
            })
        );
    }
}
