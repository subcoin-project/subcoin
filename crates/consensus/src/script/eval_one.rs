use alloc::vec::Vec;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::advance::{AdvanceAction, AdvanceError, AdvanceStep, advance};
use super::fragment::{ConditionStack, ScriptVersion};

#[cfg(verus_keep_ghost)]
use super::advance::{advance_view, spec_advance};
#[cfg(verus_keep_ghost)]
use super::fragment;

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn spec_top(stack: Seq<Vec<u8>>) -> Option<Seq<u8>> {
        if stack.len() == 0 {
            None
        } else {
            Some((stack[stack.len() - 1])@)
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        fragment::spec_cond_stack_wf(cond_stack),
    ensures
        advance_view(result) == spec_advance(
            script@, pc, op_count, cond_stack, version, spec_top(old(stack)@),
        ),
        match result {
            Err(_) => final(stack)@ == old(stack)@,
            Ok(step) =>
                pc < step.next_pc <= script@.len()
                && fragment::spec_cond_stack_wf(step.next_cond_stack)
                && match step.action {
                    AdvanceAction::Skip => final(stack)@ == old(stack)@,
                    AdvanceAction::Active(_) => final(stack)@ == old(stack)@,
                    AdvanceAction::PushData(data) =>
                        data@.len() <= 520 && final(stack)@.len() == old(stack)@.len() + 1
                        && final(stack)@.drop_last() == old(stack)@
                        && (final(stack)@.last())@ == data@,
                    AdvanceAction::Conditional { popped_operand } =>
                        if popped_operand {
                            old(stack)@.len() > 0 && final(stack)@ == old(stack)@.drop_last()
                        } else {
                            final(stack)@ == old(stack)@
                        },
                },
        },
))]
pub fn eval_one<'a>(
    script: &'a [u8],
    pc: usize,
    op_count: u32,
    cond_stack: ConditionStack,
    version: ScriptVersion,
    stack: &mut Vec<Vec<u8>>,
) -> Result<AdvanceStep<'a>, AdvanceError> {
    let top = if stack.is_empty() {
        None
    } else {
        Some(stack[stack.len() - 1].as_slice())
    };
    let step = advance(script, pc, op_count, cond_stack, version, top)?;
    match step.action {
        AdvanceAction::PushData(data) => {
            let mut item = Vec::with_capacity(data.len());
            #[cfg_attr(verus_keep_ghost, verus_spec(
                invariant
                    item@.len() <= data@.len(),
                    item@ == data@.take(item@.len() as int),
                decreases data@.len() - item@.len(),
            ))]
            while item.len() < data.len() {
                let byte = data[item.len()];
                item.push(byte);
            }
            stack.push(item);
        }
        AdvanceAction::Conditional {
            popped_operand: true,
        } => {
            stack.pop();
        }
        _ => {}
    }
    Ok(step)
}
