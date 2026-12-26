//! Fixed-arity Script operations change at most six stack positions.

use alloc::vec::Vec;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Maximum number of suffix elements removed or written by any fixed-arity stack shuffle.
pub const MAX_SUFFIX_LEN: usize = 6;

const OP_2DUP: u8 = 0x6e;
const OP_3DUP: u8 = 0x6f;
const OP_2OVER: u8 = 0x70;
const OP_2ROT: u8 = 0x71;
const OP_2SWAP: u8 = 0x72;
const OP_DUP: u8 = 0x76;
const OP_NIP: u8 = 0x77;
const OP_OVER: u8 = 0x78;
const OP_ROT: u8 = 0x7b;
const OP_SWAP: u8 = 0x7c;
const OP_TUCK: u8 = 0x7d;

/// Replaces `stack[prefix_len..]` with `out_len` items copied or moved from `sources[0..out_len]`.
/// When `move_src[i]` is true, `sources[i]` is in `prefix_len..len` and is never read at `j > i`.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(PartialEq, Eq, Debug))]
pub struct ShufflePlan {
    pub prefix_len: usize,
    pub out_len: usize,
    pub sources: [usize; MAX_SUFFIX_LEN],
    pub move_src: [bool; MAX_SUFFIX_LEN],
}

/// Outcome of planning a fixed-arity stack rearrangement opcode for a given stack length.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(PartialEq, Eq, Debug))]
pub enum ShuffleDecision {
    Unrecognized,
    Underflow,
    Plan(ShufflePlan),
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_is_shuffle_op(op: u8) -> bool {
    (0x6eu8 <= op && op <= 0x72u8)
        || (0x76u8 <= op && op <= 0x78u8)
        || (0x7bu8 <= op && op <= 0x7du8)
}

pub open spec fn spec_min_stack(op: u8) -> nat {
    if op == 0x76u8 { 1 }
    else if op == 0x6eu8 || op == 0x77u8 || op == 0x78u8 || op == 0x7cu8 || op == 0x7du8 { 2 }
    else if op == 0x6fu8 || op == 0x7bu8 { 3 }
    else if op == 0x70u8 || op == 0x72u8 { 4 }
    else if op == 0x71u8 { 6 }
    else { 0 }
}

pub open spec fn spec_result_len(op: u8, len: int) -> int {
    if op == 0x6eu8 || op == 0x70u8 { len + 2 }
    else if op == 0x6fu8 { len + 3 }
    else if op == 0x76u8 || op == 0x78u8 || op == 0x7du8 { len + 1 }
    else if op == 0x77u8 { len - 1 }
    else { len }
}

/// Reference input-stack index for every output index `0 <= i < spec_result_len(op, len)`.
pub open spec fn spec_result_source(op: u8, len: int, i: int) -> int {
    if op == 0x6eu8 { if i < len { i } else { i - 2 } }
    else if op == 0x6fu8 { if i < len { i } else { i - 3 } }
    else if op == 0x70u8 { if i < len { i } else { i - 4 } }
    else if op == 0x71u8 { if i < len - 6 { i } else if i < len - 2 { i + 2 } else { i - 4 } }
    else if op == 0x72u8 { if i < len - 4 { i } else if i < len - 2 { i + 2 } else { i - 2 } }
    else if op == 0x76u8 { if i < len { i } else { len - 1 } }
    else if op == 0x77u8 { if i < len - 2 { i } else { len - 1 } }
    else if op == 0x78u8 { if i < len { i } else { len - 2 } }
    else if op == 0x7bu8 { if i < len - 3 { i } else if i < len - 1 { i + 1 } else { len - 3 } }
    else if op == 0x7cu8 { if i < len - 2 { i } else if i == len - 2 { len - 1 } else { len - 2 } }
    else { if i < len - 2 { i } else if i == len - 2 { len - 1 } else if i == len - 1 { len - 2 } else { len - 1 } }
}

pub open spec fn spec_plan_source(plan: ShufflePlan, i: int) -> int {
    if i < plan.prefix_len as int { i } else { plan.sources@[i - plan.prefix_len as int] as int }
}

pub open spec fn spec_plan_valid(len: usize, plan: ShufflePlan) -> bool {
    plan.prefix_len <= len
    && len as int - plan.prefix_len as int <= MAX_SUFFIX_LEN as int
    && 1 <= plan.out_len && plan.out_len <= MAX_SUFFIX_LEN
    && (forall|i: int| #![trigger plan.sources@[i]]
        0 <= i < plan.out_len as int ==> plan.sources@[i] < len)
    && (forall|i: int| #![trigger plan.sources@[i]]
        plan.out_len as int <= i < MAX_SUFFIX_LEN as int ==> plan.sources@[i] == 0)
    && (forall|i: int| #![trigger plan.move_src@[i]]
        plan.out_len as int <= i < MAX_SUFFIX_LEN as int ==> !plan.move_src@[i])
    && (plan.prefix_len < len ==> (forall|i: int| #![trigger plan.sources@[i]]
        0 <= i < plan.out_len as int ==> plan.prefix_len <= plan.sources@[i]))
    && (forall|i: int| #![trigger plan.move_src@[i]]
        0 <= i < plan.out_len as int && plan.move_src@[i] ==> plan.prefix_len <= plan.sources@[i])
    && (forall|i: int, j: int| #![trigger plan.move_src@[i], plan.sources@[j]]
        0 <= i && i < j && j < plan.out_len as int && plan.move_src@[i]
            ==> plan.sources@[j] != plan.sources@[i])
}

pub open spec fn spec_plan_matches(op: u8, len: usize, plan: ShufflePlan) -> bool {
    plan.prefix_len as int + plan.out_len as int == spec_result_len(op, len as int)
    && (forall|i: int| #![trigger spec_plan_source(plan, i)]
        0 <= i < spec_result_len(op, len as int)
            ==> spec_plan_source(plan, i) == spec_result_source(op, len as int, i))
}

pub open spec fn spec_apply_plan<T>(s: Seq<T>, plan: ShufflePlan) -> Seq<T> {
    Seq::new(
        (plan.prefix_len as int + plan.out_len as int) as nat,
        |i: int| s[spec_plan_source(plan, i)],
    )
}

/// Core v31.0 full-stack prefix and suffix transformation per recognized shuffle opcode.
pub open spec fn spec_core_effect<T>(op: u8, s: Seq<T>) -> Seq<T>
    recommends
        spec_is_shuffle_op(op),
        s.len() >= spec_min_stack(op),
{
    let n = s.len() as int;
    if op == 0x6eu8 { s + seq![s[n - 2], s[n - 1]] }
    else if op == 0x6fu8 { s + seq![s[n - 3], s[n - 2], s[n - 1]] }
    else if op == 0x70u8 { s + seq![s[n - 4], s[n - 3]] }
    else if op == 0x71u8 { s.subrange(0, n - 6) + seq![s[n - 4], s[n - 3], s[n - 2], s[n - 1], s[n - 6], s[n - 5]] }
    else if op == 0x72u8 { s.subrange(0, n - 4) + seq![s[n - 2], s[n - 1], s[n - 4], s[n - 3]] }
    else if op == 0x76u8 { s + seq![s[n - 1]] }
    else if op == 0x77u8 { s.subrange(0, n - 2) + seq![s[n - 1]] }
    else if op == 0x78u8 { s + seq![s[n - 2]] }
    else if op == 0x7bu8 { s.subrange(0, n - 3) + seq![s[n - 2], s[n - 1], s[n - 3]] }
    else if op == 0x7cu8 { s.subrange(0, n - 2) + seq![s[n - 1], s[n - 2]] }
    else { s.subrange(0, n - 2) + seq![s[n - 1], s[n - 2], s[n - 1]] }
}

pub proof fn lemma_plan_matches_core_effect<T>(op: u8, len: usize, s: Seq<T>, plan: ShufflePlan)
    requires
        spec_is_shuffle_op(op),
        s.len() == len as nat,
        (len as nat) >= spec_min_stack(op),
        spec_plan_valid(len, plan),
        spec_plan_matches(op, len, plan),
    ensures
        spec_apply_plan(s, plan) == spec_core_effect(op, s),
{
    assert(spec_apply_plan(s, plan) =~= spec_core_effect(op, s));
}

} // verus!

#[inline(always)]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == ShuffleDecision::Plan(ShufflePlan { prefix_len, out_len, sources, move_src }),
))]
fn mk(
    prefix_len: usize,
    out_len: usize,
    sources: [usize; MAX_SUFFIX_LEN],
    move_src: [bool; MAX_SUFFIX_LEN],
) -> ShuffleDecision {
    ShuffleDecision::Plan(ShufflePlan {
        prefix_len,
        out_len,
        sources,
        move_src,
    })
}

/// Plans a fixed-arity stack suffix rearrangement for `op` at input stack length `stack_len`.
#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result == ShuffleDecision::Unrecognized) <==> !spec_is_shuffle_op(op),
        (result == ShuffleDecision::Underflow)
            <==> (spec_is_shuffle_op(op) && (stack_len as nat) < spec_min_stack(op)),
        match result {
            ShuffleDecision::Plan(plan) =>
                spec_is_shuffle_op(op)
                && (stack_len as nat) >= spec_min_stack(op)
                && spec_plan_valid(stack_len, plan)
                && spec_plan_matches(op, stack_len, plan),
            _ => true,
        },
))]
pub fn plan_shuffle(op: u8, stack_len: usize) -> ShuffleDecision {
    let n = stack_len;
    let cp = [false, false, false, false, false, false];
    match op {
        OP_2DUP => {
            if n < 2 {
                ShuffleDecision::Underflow
            } else {
                mk(n, 2, [n - 2, n - 1, 0, 0, 0, 0], cp)
            }
        }
        OP_3DUP => {
            if n < 3 {
                ShuffleDecision::Underflow
            } else {
                mk(n, 3, [n - 3, n - 2, n - 1, 0, 0, 0], cp)
            }
        }
        OP_2OVER => {
            if n < 4 {
                ShuffleDecision::Underflow
            } else {
                mk(n, 2, [n - 4, n - 3, 0, 0, 0, 0], cp)
            }
        }
        OP_2ROT => {
            if n < 6 {
                ShuffleDecision::Underflow
            } else {
                mk(
                    n - 6,
                    6,
                    [n - 4, n - 3, n - 2, n - 1, n - 6, n - 5],
                    [true, true, true, true, true, true],
                )
            }
        }
        OP_2SWAP => {
            if n < 4 {
                ShuffleDecision::Underflow
            } else {
                mk(
                    n - 4,
                    4,
                    [n - 2, n - 1, n - 4, n - 3, 0, 0],
                    [true, true, true, true, false, false],
                )
            }
        }
        OP_DUP => {
            if n < 1 {
                ShuffleDecision::Underflow
            } else {
                mk(n, 1, [n - 1, 0, 0, 0, 0, 0], cp)
            }
        }
        OP_NIP => {
            if n < 2 {
                ShuffleDecision::Underflow
            } else {
                mk(
                    n - 2,
                    1,
                    [n - 1, 0, 0, 0, 0, 0],
                    [true, false, false, false, false, false],
                )
            }
        }
        OP_OVER => {
            if n < 2 {
                ShuffleDecision::Underflow
            } else {
                mk(n, 1, [n - 2, 0, 0, 0, 0, 0], cp)
            }
        }
        OP_ROT => {
            if n < 3 {
                ShuffleDecision::Underflow
            } else {
                mk(
                    n - 3,
                    3,
                    [n - 2, n - 1, n - 3, 0, 0, 0],
                    [true, true, true, false, false, false],
                )
            }
        }
        OP_SWAP => {
            if n < 2 {
                ShuffleDecision::Underflow
            } else {
                mk(
                    n - 2,
                    2,
                    [n - 1, n - 2, 0, 0, 0, 0],
                    [true, true, false, false, false, false],
                )
            }
        }
        OP_TUCK => {
            if n < 2 {
                ShuffleDecision::Underflow
            } else {
                mk(
                    n - 2,
                    3,
                    [n - 1, n - 2, n - 1, 0, 0, 0],
                    [false, true, true, false, false, false],
                )
            }
        }
        _ => ShuffleDecision::Unrecognized,
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(PartialEq, Eq, Debug))]
pub enum ShuffleOutcome {
    Unhandled,
    Underflow,
    Applied,
}

type SuffixBuf = [Option<Vec<u8>>; MAX_SUFFIX_LEN];

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_stack_bytes(s: Seq<Vec<u8>>) -> Seq<Seq<u8>> {
    Seq::new(s.len(), |i: int| s[i]@)
}

spec fn spec_slot(buf: SuffixBuf, idx: int) -> Option<Vec<u8>> {
    buf@[idx]
}

} // verus!

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    requires
        match *opt {
            Some(_) => true,
            None => false,
        },
    ensures
        match *opt {
            Some(v) => out@ == v@,
            None => false,
        },
))]
fn clone_opt(opt: &Option<Vec<u8>>) -> Vec<u8> {
    match opt {
        Some(v) => v.clone(),
        None => Vec::new(),
    }
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(buf =>
    requires
        (prefix_len as nat) <= old(stack)@.len(),
        old(stack)@.len() as int - prefix_len as int <= MAX_SUFFIX_LEN as int,
    ensures
        final(stack)@.len() == prefix_len as nat,
        forall|i: int| #![trigger final(stack)@[i]]
            0 <= i < prefix_len as int ==> final(stack)@[i] == old(stack)@[i],
        forall|k: int| #![trigger spec_slot(buf, k)]
            0 <= k < MAX_SUFFIX_LEN as int ==>
                spec_slot(buf, k) == if k < old(stack)@.len() as int - prefix_len as int {
                    Some(old(stack)@[prefix_len as int + k])
                } else {
                    None
                },
))]
fn pop_suffix(stack: &mut Vec<Vec<u8>>, prefix_len: usize) -> SuffixBuf {
    let removed = stack.len() - prefix_len;
    let s5 = if removed > 5 { stack.pop() } else { None };
    let s4 = if removed > 4 { stack.pop() } else { None };
    let s3 = if removed > 3 { stack.pop() } else { None };
    let s2 = if removed > 2 { stack.pop() } else { None };
    let s1 = if removed > 1 { stack.pop() } else { None };
    let s0 = if removed > 0 { stack.pop() } else { None };
    [s0, s1, s2, s3, s4, s5]
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    requires
        (slot as int) < MAX_SUFFIX_LEN as int,
        match spec_slot(buf, slot as int) {
            Some(_) => true,
            None => false,
        },
    ensures
        match spec_slot(buf, slot as int) {
            Some(v) => res.1@ == v@,
            None => false,
        },
        forall|k: int| #![trigger spec_slot(res.0, k)]
            0 <= k < MAX_SUFFIX_LEN as int ==>
                spec_slot(res.0, k) == if do_move && k == slot as int {
                    None
                } else {
                    spec_slot(buf, k)
                },
))]
fn take_or_clone_slot(mut buf: SuffixBuf, slot: usize, do_move: bool) -> (SuffixBuf, Vec<u8>) {
    let item = if do_move {
        buf[slot].take().unwrap_or_default()
    } else {
        clone_opt(&buf[slot])
    };
    (buf, item)
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(
    requires
        step < MAX_SUFFIX_LEN,
        step < plan.out_len ==> (plan.sources@[step as int] as nat) < old(stack)@.len(),
    ensures
        step >= plan.out_len ==> final(stack)@ == old(stack)@,
        step < plan.out_len ==> (
            final(stack)@.len() == old(stack)@.len() + 1
            && (forall|i: int| #![trigger final(stack)@[i]]
                0 <= i < old(stack)@.len() as int ==> final(stack)@[i] == old(stack)@[i])
            && final(stack)@[old(stack)@.len() as int]@
                == old(stack)@[plan.sources@[step as int] as int]@
        ),
))]
fn step_append(stack: &mut Vec<Vec<u8>>, plan: &ShufflePlan, step: usize) {
    if step >= plan.out_len {
        return;
    }
    let item = stack[plan.sources[step]].clone();
    stack.push(item);
}

#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(next_buf =>
    requires
        step < MAX_SUFFIX_LEN,
        step < plan.out_len ==> (
            plan.prefix_len <= plan.sources@[step as int]
            && (plan.sources@[step as int] as int - plan.prefix_len as int) < MAX_SUFFIX_LEN as int
            && (match spec_slot(buf, plan.sources@[step as int] as int - plan.prefix_len as int) {
                Some(_) => true,
                None => false,
            })
        ),
    ensures
        step >= plan.out_len ==> (final(stack)@ == old(stack)@ && next_buf == buf),
        step < plan.out_len ==> (
            final(stack)@.len() == old(stack)@.len() + 1
            && (forall|i: int| #![trigger final(stack)@[i]]
                0 <= i < old(stack)@.len() as int ==> final(stack)@[i] == old(stack)@[i])
            && (match spec_slot(buf, plan.sources@[step as int] as int - plan.prefix_len as int) {
                Some(v) => final(stack)@[old(stack)@.len() as int]@ == v@,
                None => false,
            })
            && (forall|k: int| #![trigger spec_slot(next_buf, k)]
                0 <= k < MAX_SUFFIX_LEN as int ==>
                    spec_slot(next_buf, k) == if plan.move_src@[step as int]
                        && k == plan.sources@[step as int] as int - plan.prefix_len as int
                    {
                        None
                    } else {
                        spec_slot(buf, k)
                    })
        ),
))]
fn step_suffix(
    stack: &mut Vec<Vec<u8>>,
    buf: SuffixBuf,
    plan: &ShufflePlan,
    step: usize,
) -> SuffixBuf {
    if step >= plan.out_len {
        return buf;
    }
    let slot = plan.sources[step] - plan.prefix_len;
    let (next_buf, item) = take_or_clone_slot(buf, slot, plan.move_src[step]);
    stack.push(item);
    next_buf
}

/// Only the last use of a removed item can take ownership of its bytes.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result == ShuffleOutcome::Unhandled) <==> !spec_is_shuffle_op(opcode),
        (result == ShuffleOutcome::Underflow)
            <==> (spec_is_shuffle_op(opcode) && old(stack)@.len() < spec_min_stack(opcode)),
        (result == ShuffleOutcome::Applied)
            <==> (spec_is_shuffle_op(opcode) && old(stack)@.len() >= spec_min_stack(opcode)),
        result != ShuffleOutcome::Applied ==> final(stack)@ == old(stack)@,
        result == ShuffleOutcome::Applied
            ==> spec_stack_bytes(final(stack)@)
                == spec_core_effect(opcode, spec_stack_bytes(old(stack)@)),
))]
pub fn apply_shuffle(opcode: u8, stack: &mut Vec<Vec<u8>>) -> ShuffleOutcome {
    let orig_len = stack.len();
    match plan_shuffle(opcode, orig_len) {
        ShuffleDecision::Unrecognized => ShuffleOutcome::Unhandled,
        ShuffleDecision::Underflow => ShuffleOutcome::Underflow,
        ShuffleDecision::Plan(plan) => {
            if plan.prefix_len == orig_len {
                step_append(stack, &plan, 0);
                step_append(stack, &plan, 1);
                step_append(stack, &plan, 2);
                step_append(stack, &plan, 3);
                step_append(stack, &plan, 4);
                step_append(stack, &plan, 5);
            } else {
                let buf = pop_suffix(stack, plan.prefix_len);
                let buf = step_suffix(stack, buf, &plan, 0);
                let buf = step_suffix(stack, buf, &plan, 1);
                let buf = step_suffix(stack, buf, &plan, 2);
                let buf = step_suffix(stack, buf, &plan, 3);
                let buf = step_suffix(stack, buf, &plan, 4);
                let _buf = step_suffix(stack, buf, &plan, 5);
            }
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(
                    spec_stack_bytes(stack@)
                        =~= spec_apply_plan(spec_stack_bytes(old(stack)@), plan)
                );
                lemma_plan_matches_core_effect(
                    opcode,
                    orig_len,
                    spec_stack_bytes(old(stack)@),
                    plan,
                );
            }
            ShuffleOutcome::Applied
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_plan(init: &[u8], plan: ShufflePlan) -> ([u8; 16], usize) {
        assert!(plan.prefix_len <= init.len() && init.len() - plan.prefix_len <= MAX_SUFFIX_LEN);
        assert!(1 <= plan.out_len && plan.out_len <= MAX_SUFFIX_LEN);
        for i in plan.out_len..MAX_SUFFIX_LEN {
            assert_eq!((plan.sources[i], plan.move_src[i]), (0, false));
        }
        let mut out = [0u8; 16];
        out[..plan.prefix_len].copy_from_slice(&init[..plan.prefix_len]);
        if plan.prefix_len == init.len() {
            for i in 0..plan.out_len {
                assert!(!plan.move_src[i]);
                out[plan.prefix_len + i] = init[plan.sources[i]];
            }
        } else {
            let mut suffix = [None; MAX_SUFFIX_LEN];
            for j in 0..(init.len() - plan.prefix_len) {
                suffix[j] = Some(init[plan.prefix_len + j]);
            }
            for i in 0..plan.out_len {
                let slot = plan.sources[i] - plan.prefix_len;
                out[plan.prefix_len + i] = if plan.move_src[i] {
                    suffix[slot].take().expect("moved twice")
                } else {
                    suffix[slot].expect("read after move")
                };
            }
        }
        (out, plan.prefix_len + plan.out_len)
    }

    #[test]
    fn core_vectors_and_move_semantics() {
        let cases: &[(u8, &[u8], &[u8], bool)] = &[
            (OP_2DUP, &[9, 1, 2], &[9, 1, 2, 1, 2], true),
            (OP_3DUP, &[9, 1, 2, 3], &[9, 1, 2, 3, 1, 2, 3], true),
            (OP_2OVER, &[9, 1, 2, 3, 4], &[9, 1, 2, 3, 4, 1, 2], true),
            (
                OP_2ROT,
                &[9, 1, 2, 3, 4, 5, 6],
                &[9, 3, 4, 5, 6, 1, 2],
                false,
            ),
            (OP_2SWAP, &[9, 1, 2, 3, 4], &[9, 3, 4, 1, 2], false),
            (OP_DUP, &[9, 1], &[9, 1, 1], true),
            (OP_NIP, &[9, 1, 2], &[9, 2], false),
            (OP_OVER, &[9, 1, 2], &[9, 1, 2, 1], true),
            (OP_ROT, &[9, 1, 2, 3], &[9, 2, 3, 1], false),
            (OP_SWAP, &[9, 1, 2], &[9, 2, 1], false),
            (OP_TUCK, &[9, 1, 2], &[9, 2, 1, 2], false),
        ];
        for &(op, init, expected, append_only) in cases {
            let ShuffleDecision::Plan(p) = plan_shuffle(op, init.len()) else {
                panic!("op=0x{op:02x}");
            };
            assert_eq!(p.prefix_len == init.len(), append_only);
            if !append_only && op != OP_TUCK {
                assert!((0..p.out_len).all(|i| p.move_src[i]));
            }
            let (buf, len) = apply_plan(init, p);
            assert_eq!(&buf[..len], expected, "op=0x{op:02x}");
            let ShuffleDecision::Plan(p0) = plan_shuffle(op, init.len() - 1) else {
                panic!("min op=0x{op:02x}");
            };
            let (buf0, len0) = apply_plan(&init[1..], p0);
            assert_eq!(&buf0[..len0], &expected[1..], "min op=0x{op:02x}");
        }
    }

    #[test]
    fn underflow_unrecognized_and_max_len() {
        let arities = [
            (OP_2DUP, 2),
            (OP_3DUP, 3),
            (OP_2OVER, 4),
            (OP_2ROT, 6),
            (OP_2SWAP, 4),
            (OP_DUP, 1),
            (OP_NIP, 2),
            (OP_OVER, 2),
            (OP_ROT, 3),
            (OP_SWAP, 2),
            (OP_TUCK, 2),
        ];
        for &(op, min_len) in &arities {
            for len in 0..min_len {
                assert_eq!(plan_shuffle(op, len), ShuffleDecision::Underflow);
            }
            assert!(matches!(
                plan_shuffle(op, min_len),
                ShuffleDecision::Plan(_)
            ));
            assert!(matches!(
                plan_shuffle(op, usize::MAX),
                ShuffleDecision::Plan(_)
            ));
        }
        assert_eq!(
            plan_shuffle(OP_2ROT, usize::MAX),
            ShuffleDecision::Plan(ShufflePlan {
                prefix_len: usize::MAX - 6,
                out_len: 6,
                sources: [
                    usize::MAX - 4,
                    usize::MAX - 3,
                    usize::MAX - 2,
                    usize::MAX - 1,
                    usize::MAX - 6,
                    usize::MAX - 5
                ],
                move_src: [true; MAX_SUFFIX_LEN],
            })
        );
        for op in 0u8..=255 {
            if !arities.iter().any(|&(known, _)| known == op) {
                assert_eq!(plan_shuffle(op, 0), ShuffleDecision::Unrecognized);
                assert_eq!(plan_shuffle(op, 10), ShuffleDecision::Unrecognized);
                assert_eq!(plan_shuffle(op, usize::MAX), ShuffleDecision::Unrecognized);
            }
        }
    }
}
