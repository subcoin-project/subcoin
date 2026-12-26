use alloc::vec::Vec;

use crate::Error;
#[path = "shuffle.rs"]
mod shuffle;
use shuffle::{ShuffleOutcome, apply_shuffle};

pub use crate::stack_index::MAX_STACK_SIZE;

pub type Stack = Vec<Vec<u8>>;

const OP_TOALTSTACK: u8 = 0x6b;
const OP_FROMALTSTACK: u8 = 0x6c;
const OP_2DROP: u8 = 0x6d;
const OP_IFDUP: u8 = 0x73;
const OP_DEPTH: u8 = 0x74;
const OP_DROP: u8 = 0x75;
const OP_PICK: u8 = 0x79;
const OP_ROLL: u8 = 0x7a;
const OP_SIZE: u8 = 0x82;

use crate::number::cast_to_bool;

pub fn check_stack_size(stack: &Stack, alt: &Stack) -> Result<(), Error> {
    if crate::stack_index::within_limit(stack.len(), alt.len()) {
        Ok(())
    } else {
        Err(Error::Invalid("STACK_SIZE"))
    }
}

fn base_index(stack: &Stack, needed: usize) -> Result<usize, Error> {
    stack
        .len()
        .checked_sub(needed)
        .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))
}

fn encode_usize(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while n != 0 {
        out.push((n & 0xff) as u8);
        n >>= 8;
    }
    if matches!(out.last(), Some(&b) if b & 0x80 != 0) {
        out.push(0x00);
    }
    out
}

pub fn stack_op(
    op: u8,
    stack: &mut Stack,
    alt: &mut Stack,
    depth: Option<i64>,
) -> Result<bool, Error> {
    match op {
        OP_TOALTSTACK => {
            let top = stack
                .pop()
                .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?;
            alt.push(top);
        }
        OP_FROMALTSTACK => {
            let top = alt
                .pop()
                .ok_or(Error::Invalid("INVALID_ALTSTACK_OPERATION"))?;
            stack.push(top);
        }
        OP_2DROP => {
            let base = base_index(stack, 2)?;
            stack.truncate(base);
        }
        OP_IFDUP => {
            let top = stack
                .last()
                .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?;
            if cast_to_bool(top) {
                let dup = top.clone();
                stack.push(dup);
            }
        }
        OP_DEPTH => stack.push(encode_usize(stack.len())),
        OP_DROP => {
            stack
                .pop()
                .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?;
        }
        OP_PICK | OP_ROLL => {
            // Caller leaves the index on top of the stack; validate before mutating.
            let remaining = base_index(stack, 1)?;
            let idx = depth
                .and_then(|n| crate::stack_index::pick_index(remaining, n))
                .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?;
            stack.pop();
            let item = if op == OP_ROLL {
                stack.remove(idx)
            } else {
                stack[idx].clone()
            };
            stack.push(item);
        }
        OP_SIZE => {
            let len = stack
                .last()
                .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))?
                .len();
            stack.push(encode_usize(len));
        }
        _ => match apply_shuffle(op, stack) {
            ShuffleOutcome::Unhandled => return Ok(false),
            ShuffleOutcome::Underflow => return Err(Error::Invalid("INVALID_STACK_OPERATION")),
            ShuffleOutcome::Applied => {}
        },
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use alloc::vec;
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

    use super::*;

    fn mk(items: &[&[u8]]) -> Stack {
        items.iter().map(|item| item.to_vec()).collect()
    }

    #[test]
    fn cast_to_bool_handles_zero_and_negative_zero() {
        for falsy in [&[][..], &[0], &[0, 0], &[0x80], &[0, 0x80], &[0, 0, 0x80]] {
            assert!(!cast_to_bool(falsy));
        }
        for truthy in [
            &[1][..],
            &[0x81],
            &[0x80, 0],
            &[1, 0x80],
            &[0, 1],
            &[0, 0x81],
        ] {
            assert!(cast_to_bool(truthy));
        }
    }

    #[test]
    fn altstack_transfers_and_underflow() {
        let mut main = mk(&[&[1], &[2]]);
        let mut alt = Stack::new();
        assert_eq!(stack_op(OP_TOALTSTACK, &mut main, &mut alt, None), Ok(true));
        assert_eq!(main, mk(&[&[1]]));
        assert_eq!(alt, mk(&[&[2]]));
        assert_eq!(stack_op(OP_TOALTSTACK, &mut main, &mut alt, None), Ok(true));
        assert_eq!(
            stack_op(OP_TOALTSTACK, &mut main, &mut alt, None),
            Err(Error::Invalid("INVALID_STACK_OPERATION"))
        );
        assert_eq!(alt, mk(&[&[2], &[1]]));
        assert_eq!(
            stack_op(OP_FROMALTSTACK, &mut main, &mut alt, None),
            Ok(true)
        );
        assert_eq!(
            stack_op(OP_FROMALTSTACK, &mut main, &mut alt, None),
            Ok(true)
        );
        assert_eq!(main, mk(&[&[1], &[2]]));
        assert_eq!(
            stack_op(OP_FROMALTSTACK, &mut main, &mut alt, None),
            Err(Error::Invalid("INVALID_ALTSTACK_OPERATION"))
        );
        assert_eq!(main, mk(&[&[1], &[2]]));
    }

    #[test]
    fn stack_order_opcodes() {
        type Case<'a> = (u8, &'a [&'a [u8]], &'a [&'a [u8]]);
        let cases: &[Case<'_>] = &[
            (OP_2DROP, &[&[1], &[2], &[3]], &[&[1]]),
            (
                OP_2DUP,
                &[&[1], &[2], &[3]],
                &[&[1], &[2], &[3], &[2], &[3]],
            ),
            (
                OP_3DUP,
                &[&[9], &[1], &[2], &[3]],
                &[&[9], &[1], &[2], &[3], &[1], &[2], &[3]],
            ),
            (
                OP_2OVER,
                &[&[9], &[1], &[2], &[3], &[4]],
                &[&[9], &[1], &[2], &[3], &[4], &[1], &[2]],
            ),
            (
                OP_2ROT,
                &[&[9], &[1], &[2], &[3], &[4], &[5], &[6]],
                &[&[9], &[3], &[4], &[5], &[6], &[1], &[2]],
            ),
            (
                OP_2SWAP,
                &[&[9], &[1], &[2], &[3], &[4]],
                &[&[9], &[3], &[4], &[1], &[2]],
            ),
            (OP_DROP, &[&[1], &[2]], &[&[1]]),
            (OP_DUP, &[&[1], &[2]], &[&[1], &[2], &[2]]),
            (OP_NIP, &[&[1], &[2], &[3]], &[&[1], &[3]]),
            (OP_OVER, &[&[1], &[2], &[3]], &[&[1], &[2], &[3], &[2]]),
            (OP_ROT, &[&[9], &[1], &[2], &[3]], &[&[9], &[2], &[3], &[1]]),
            (OP_SWAP, &[&[1], &[2], &[3]], &[&[1], &[3], &[2]]),
            (OP_TUCK, &[&[9], &[1], &[2]], &[&[9], &[2], &[1], &[2]]),
        ];
        for &(op, init, expected) in cases {
            let mut st = mk(init);
            let mut alt = Stack::new();
            assert_eq!(stack_op(op, &mut st, &mut alt, None), Ok(true));
            assert_eq!(st, mk(expected));
        }
    }

    #[test]
    fn ifdup_depth_and_size() {
        let mut alt = Stack::new();
        for falsy in [&[][..], &[0x80], &[0, 0x80]] {
            let mut st = mk(&[falsy]);
            assert_eq!(stack_op(OP_IFDUP, &mut st, &mut alt, None), Ok(true));
            assert_eq!(st, mk(&[falsy]));
        }
        let mut st = mk(&[&[0x80, 0]]);
        assert_eq!(stack_op(OP_IFDUP, &mut st, &mut alt, None), Ok(true));
        assert_eq!(st, mk(&[&[0x80, 0], &[0x80, 0]]));

        let mut st = Stack::new();
        assert_eq!(stack_op(OP_DEPTH, &mut st, &mut alt, None), Ok(true));
        assert_eq!(stack_op(OP_DEPTH, &mut st, &mut alt, None), Ok(true));
        assert_eq!(st, mk(&[&[], &[1]]));
        let mut big = vec![Vec::new(); 128];
        assert_eq!(stack_op(OP_DEPTH, &mut big, &mut alt, None), Ok(true));
        assert_eq!(big.last().map(Vec::as_slice), Some(&[0x80, 0x00][..]));

        let mut st = vec![Vec::new(), vec![0u8; 128], vec![0u8; 520]];
        assert_eq!(stack_op(OP_SIZE, &mut st, &mut alt, None), Ok(true));
        assert_eq!(st.pop().as_deref(), Some(&[0x08, 0x02][..]));
        st.pop();
        assert_eq!(stack_op(OP_SIZE, &mut st, &mut alt, None), Ok(true));
        assert_eq!(st.pop().as_deref(), Some(&[0x80, 0x00][..]));
        st.pop();
        assert_eq!(stack_op(OP_SIZE, &mut st, &mut alt, None), Ok(true));
        assert_eq!(st, mk(&[&[], &[]]));
    }

    #[test]
    fn pick_and_roll_order_and_failure_preservation() {
        let mut alt = Stack::new();
        let mut st = mk(&[&[1], &[2], &[3], &[0]]);
        assert_eq!(stack_op(OP_PICK, &mut st, &mut alt, Some(0)), Ok(true));
        assert_eq!(st, mk(&[&[1], &[2], &[3], &[3]]));

        let mut st = mk(&[&[1], &[2], &[3], &[2]]);
        assert_eq!(stack_op(OP_PICK, &mut st, &mut alt, Some(2)), Ok(true));
        assert_eq!(st, mk(&[&[1], &[2], &[3], &[1]]));

        let mut st = mk(&[&[1], &[2], &[3], &[1]]);
        assert_eq!(stack_op(OP_ROLL, &mut st, &mut alt, Some(1)), Ok(true));
        assert_eq!(st, mk(&[&[1], &[3], &[2]]));

        let mut st = mk(&[&[1], &[2], &[3], &[2]]);
        assert_eq!(stack_op(OP_ROLL, &mut st, &mut alt, Some(2)), Ok(true));
        assert_eq!(st, mk(&[&[2], &[3], &[1]]));

        for op in [OP_PICK, OP_ROLL] {
            for (init, d) in [
                (mk(&[]), Some(0)),
                (mk(&[&[0]]), Some(0)),
                (mk(&[&[1], &[2], &[9]]), None),
                (mk(&[&[1], &[2], &[9]]), Some(-1)),
                (mk(&[&[1], &[2], &[9]]), Some(2)),
                (mk(&[&[1], &[2], &[9]]), Some(i64::MIN)),
                (mk(&[&[1], &[2], &[9]]), Some(i64::MAX)),
            ] {
                let mut st = init.clone();
                assert_eq!(
                    stack_op(op, &mut st, &mut alt, d),
                    Err(Error::Invalid("INVALID_STACK_OPERATION"))
                );
                assert_eq!(st, init);
            }
        }
    }

    #[test]
    fn underflow_preserves_stack_and_unhandled_returns_false() {
        let mut alt = Stack::new();
        let short_cases = [
            (OP_DROP, 0),
            (OP_DUP, 0),
            (OP_IFDUP, 0),
            (OP_SIZE, 0),
            (OP_2DROP, 1),
            (OP_2DUP, 1),
            (OP_NIP, 1),
            (OP_OVER, 1),
            (OP_SWAP, 1),
            (OP_TUCK, 1),
            (OP_3DUP, 2),
            (OP_ROT, 2),
            (OP_2OVER, 3),
            (OP_2SWAP, 3),
            (OP_2ROT, 5),
        ];
        for (op, count) in short_cases {
            let init: Stack = (0..count).map(|i| vec![i as u8]).collect();
            let mut st = init.clone();
            assert_eq!(
                stack_op(op, &mut st, &mut alt, None),
                Err(Error::Invalid("INVALID_STACK_OPERATION"))
            );
            assert_eq!(st, init);
        }
        let init = mk(&[&[7]]);
        for op in [0x61, 0x69, 0x6a, 0x7e, 0x87, 0x93, 0xff] {
            let mut st = init.clone();
            assert_eq!(stack_op(op, &mut st, &mut alt, None), Ok(false));
            assert_eq!(st, init);
        }
    }

    #[test]
    fn stack_size_check_is_separate_and_combined() {
        let mut st = vec![Vec::new(); 500];
        let alt = vec![Vec::new(); 500];
        assert_eq!(check_stack_size(&st, &alt), Ok(()));
        st.push(Vec::new());
        assert_eq!(
            check_stack_size(&st, &alt),
            Err(Error::Invalid("STACK_SIZE"))
        );

        let mut full = vec![vec![1]; MAX_STACK_SIZE];
        let mut empty_alt = Stack::new();
        assert_eq!(
            stack_op(OP_PICK, &mut full, &mut empty_alt, Some(0)),
            Ok(true)
        );
        assert_eq!(check_stack_size(&full, &empty_alt), Ok(()));
        assert_eq!(stack_op(OP_DUP, &mut full, &mut empty_alt, None), Ok(true));
        assert_eq!(
            check_stack_size(&full, &empty_alt),
            Err(Error::Invalid("STACK_SIZE"))
        );
    }
}
