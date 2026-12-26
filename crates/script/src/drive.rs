//! Shared executable Script evaluator loop with modular progress and termination proof.
//!
//! Proves monotonic `pc` advance, loop termination, conditional-stack closure,
//! active-dispatch invariants, and post-step stack/position error precedence
//! without making any assumptions about active opcode effects on `stack`,
//! `op_count`, or Tapscript `budget`.

use alloc::vec::Vec;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::advance::{AdvanceAction, AdvanceError};
use super::eval_one::eval_one;
use super::fragment::{CondError, ScriptVersion, cond_stack_empty, finish_conditionals};
use super::opcode::Route;
use super::step::{self, FinishError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopError<E> {
    Advance(AdvanceError),
    Active(E),
    Finish(FinishError),
    Unclosed(CondError),
}

/// Active opcode handler supplied by the runtime evaluator (`eval.rs`).
///
/// The loop makes no assumptions about how `exec_active` mutates `stack`,
/// `op_count`, or `budget`; it consumes only the returned `(next_op_count, alt_len)`.
pub trait ActiveExecutor<E> {
    fn exec_active(
        &mut self,
        route: Route,
        opcode: u8,
        next_pc: usize,
        opcode_pos: u32,
        next_op_count: u32,
        stack: &mut Vec<Vec<u8>>,
    ) -> Result<(u32, usize), E>;

    fn alt_len(&self) -> usize;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopResult {
    pub pc: usize,
    pub op_count: u32,
    pub opcode_pos: u32,
}

/// Runs the core Script evaluation loop from `pc = 0` through `script.len()`.
///
/// Caller assumptions: initial script-size and initial-stack bounds have been
/// checked before entry; Tapscript `OP_SUCCESSx` pre-scanning has passed.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Ok(done) =>
                done.pc == script@.len()
                && done.opcode_pos as int <= script@.len(),
            Err(_) => true,
        },
))]
pub fn run_loop<E, A: ActiveExecutor<E>>(
    script: &[u8],
    version: ScriptVersion,
    stack: &mut Vec<Vec<u8>>,
    active: &mut A,
) -> Result<LoopResult, LoopError<E>> {
    let mut cond = cond_stack_empty();
    let mut op_count = 0u32;
    let mut pc = 0usize;
    let mut opcode_pos = 0u32;

    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            pc <= script@.len(),
            opcode_pos as int <= pc as int,
            super::fragment::spec_cond_stack_wf(cond),
        decreases script@.len() - pc,
    ))]
    while pc < script.len() {
        let step = match eval_one(script, pc, op_count, cond, version, stack) {
            Ok(s) => s,
            Err(e) => return Err(LoopError::Advance(e)),
        };
        pc = step.next_pc;
        op_count = step.next_op_count;
        cond = step.next_cond_stack;

        let alt_len = match step.action {
            AdvanceAction::Active(route) => {
                match active.exec_active(route, step.opcode, pc, opcode_pos, op_count, stack) {
                    Ok((post_op_count, post_alt_len)) => {
                        op_count = post_op_count;
                        post_alt_len
                    }
                    Err(e) => return Err(LoopError::Active(e)),
                }
            }
            AdvanceAction::Skip
            | AdvanceAction::PushData(_)
            | AdvanceAction::Conditional { .. } => active.alt_len(),
        };

        opcode_pos = match step::finish_step(stack.len(), alt_len, opcode_pos) {
            Ok(next_pos) => next_pos,
            Err(e) => return Err(LoopError::Finish(e)),
        };
    }

    match finish_conditionals(cond) {
        Ok(()) => Ok(LoopResult {
            pc,
            op_count,
            opcode_pos,
        }),
        Err(e) => Err(LoopError::Unclosed(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    struct MutatingActive {
        dispatches: Vec<(Route, u8, usize, u32, u32)>,
        op_delta: u32,
        alt_len: usize,
        fail_on_op: Option<u8>,
    }

    impl ActiveExecutor<&'static str> for MutatingActive {
        fn exec_active(
            &mut self,
            route: Route,
            opcode: u8,
            next_pc: usize,
            opcode_pos: u32,
            next_op_count: u32,
            _stack: &mut Vec<Vec<u8>>,
        ) -> Result<(u32, usize), &'static str> {
            self.dispatches
                .push((route, opcode, next_pc, opcode_pos, next_op_count));
            if self.fail_on_op == Some(opcode) {
                return Err("ACTIVE_FAIL");
            }
            Ok((next_op_count.saturating_add(self.op_delta), self.alt_len))
        }

        fn alt_len(&self) -> usize {
            self.alt_len
        }
    }

    #[test]
    fn active_op_count_mutation_propagates_to_next_step() {
        // Active CHECKMULTISIG (0xae) adds 200 to op_count (total 201); next OP_NOP (0x61) must hit OpCount.
        let mut active = MutatingActive {
            dispatches: Vec::new(),
            op_delta: 200,
            alt_len: 0,
            fail_on_op: None,
        };
        let mut stack = Vec::new();
        let err = run_loop(&[0xae, 0x61], ScriptVersion::Base, &mut stack, &mut active);
        assert_eq!(
            err,
            Err(LoopError::Advance(AdvanceError::Fetch(
                step::StepError::OpCount
            )))
        );
        assert_eq!(active.dispatches, vec![(Route::Signature, 0xae, 1, 0, 1)]);
    }

    #[test]
    fn post_step_stack_limit_and_unclosed_conditionals() {
        let mut active = MutatingActive {
            dispatches: Vec::new(),
            op_delta: 0,
            alt_len: 1001,
            fail_on_op: None,
        };
        let mut stack = Vec::new();
        assert_eq!(
            run_loop(&[0x61], ScriptVersion::Base, &mut stack, &mut active),
            Err(LoopError::Finish(FinishError::StackSize))
        );

        active.alt_len = 0;
        let mut stack2 = vec![vec![1]];
        assert_eq!(
            run_loop(&[0x63], ScriptVersion::Base, &mut stack2, &mut active),
            Err(LoopError::Unclosed(CondError::UnclosedConditional))
        );
    }
}
