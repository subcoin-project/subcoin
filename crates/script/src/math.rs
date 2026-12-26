use crate::Error;
use crate::number::ScriptNum;
use crate::result_stack;
use crate::stack::Stack;

const OP_EQUAL: u8 = 0x87;
const OP_EQUALVERIFY: u8 = 0x88;
const OP_1ADD: u8 = 0x8b;
const OP_1SUB: u8 = 0x8c;
const OP_NEGATE: u8 = 0x8f;
const OP_ABS: u8 = 0x90;
const OP_NOT: u8 = 0x91;
const OP_0NOTEQUAL: u8 = 0x92;
const OP_ADD: u8 = 0x93;
const OP_SUB: u8 = 0x94;
const OP_BOOLAND: u8 = 0x9a;
const OP_BOOLOR: u8 = 0x9b;
const OP_NUMEQUAL: u8 = 0x9c;
const OP_NUMEQUALVERIFY: u8 = 0x9d;
const OP_NUMNOTEQUAL: u8 = 0x9e;
const OP_LESSTHAN: u8 = 0x9f;
const OP_GREATERTHAN: u8 = 0xa0;
const OP_LESSTHANOREQUAL: u8 = 0xa1;
const OP_GREATERTHANOREQUAL: u8 = 0xa2;
const OP_MIN: u8 = 0xa3;
const OP_MAX: u8 = 0xa4;
const OP_WITHIN: u8 = 0xa5;

fn base_index(stack: &Stack, needed: usize) -> Result<usize, Error> {
    stack
        .len()
        .checked_sub(needed)
        .ok_or(Error::Invalid("INVALID_STACK_OPERATION"))
}

fn decode_num(bytes: &[u8]) -> Result<ScriptNum, Error> {
    ScriptNum::from_bytes(bytes, false).map_err(|_| Error::Invalid("SCRIPTNUM"))
}

pub fn numeric_op(op: u8, stack: &mut Stack) -> Result<bool, Error> {
    match op {
        OP_EQUAL | OP_EQUALVERIFY => match result_stack::equal(stack, op == OP_EQUALVERIFY) {
            None => return Err(Error::Invalid("INVALID_STACK_OPERATION")),
            Some(false) => return Err(Error::Invalid("EQUALVERIFY")),
            Some(true) => {}
        },
        OP_1ADD | OP_1SUB | OP_NEGATE | OP_ABS | OP_NOT | OP_0NOTEQUAL => {
            let base = base_index(stack, 1)?;
            let n = decode_num(&stack[base])?;
            let value =
                crate::arithmetic::unary(op, n.as_i64()).ok_or(Error::Invalid("SCRIPTNUM"))?;
            stack[base] = ScriptNum::new(value).to_bytes().as_slice().to_vec();
        }
        OP_ADD
        | OP_SUB
        | OP_MIN
        | OP_MAX
        | OP_BOOLAND
        | OP_BOOLOR
        | OP_NUMEQUAL
        | OP_NUMEQUALVERIFY
        | OP_NUMNOTEQUAL
        | OP_LESSTHAN
        | OP_GREATERTHAN
        | OP_LESSTHANOREQUAL
        | OP_GREATERTHANOREQUAL => {
            let base = base_index(stack, 2)?;
            let a = decode_num(&stack[base])?;
            let b = decode_num(&stack[base + 1])?;
            let value = crate::arithmetic::binary(op, a.as_i64(), b.as_i64())
                .ok_or(Error::Invalid("SCRIPTNUM"))?;
            if op == OP_NUMEQUALVERIFY {
                if !result_stack::finish(stack, base, value != 0, true) {
                    return Err(Error::Invalid("NUMEQUALVERIFY"));
                }
            } else {
                stack[base] = ScriptNum::new(value).to_bytes().as_slice().to_vec();
                stack.pop();
            }
        }
        OP_WITHIN => {
            let base = base_index(stack, 3)?;
            let x = decode_num(&stack[base])?;
            let min = decode_num(&stack[base + 1])?;
            let max = decode_num(&stack[base + 2])?;
            result_stack::finish(
                stack,
                base,
                crate::arithmetic::within(x.as_i64(), min.as_i64(), max.as_i64()),
                false,
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::number::bool_bytes;

    fn mk(items: &[&[u8]]) -> Stack {
        items.iter().map(|item| item.to_vec()).collect()
    }

    fn run(op: u8, init: &[&[u8]], expected: &[&[u8]]) {
        let mut st = mk(init);
        assert_eq!(numeric_op(op, &mut st), Ok(true));
        assert_eq!(st, mk(expected));
    }

    fn run_err(op: u8, init: &[&[u8]], err: &'static str) {
        let saved = mk(init);
        let mut st = saved.clone();
        assert_eq!(numeric_op(op, &mut st), Err(Error::Invalid(err)));
        assert_eq!(st, saved);
    }

    #[test]
    fn four_byte_limits_and_five_byte_outputs() {
        let (max4, min4): (&[u8], &[u8]) = (&[0xff, 0xff, 0xff, 0x7f], &[0xff, 0xff, 0xff, 0xff]);
        let (p2_31, m2_31): (&[u8], &[u8]) = (&[0, 0, 0, 0x80, 0], &[0, 0, 0, 0x80, 0x80]);
        run(OP_1ADD, &[&[9], max4], &[&[9], p2_31]);
        run(OP_1SUB, &[min4], &[m2_31]);
        run(OP_ADD, &[max4, max4], &[&[0xfe, 0xff, 0xff, 0xff, 0x00]]);
        run(OP_SUB, &[min4, max4], &[&[0xfe, 0xff, 0xff, 0xff, 0x80]]);
        for &(op, x, out) in &[
            (OP_NEGATE, min4, max4),
            (OP_NEGATE, max4, min4),
            (OP_ABS, min4, max4),
        ] {
            run(op, &[x], &[out]);
        }
        run(OP_ADD, &[&[1, 0, 0, 0], &[2]], &[&[3]]);
        run(OP_EQUAL, &[p2_31, p2_31], &[&[1]]);
        for op in [OP_1ADD, OP_1SUB, OP_NEGATE, OP_ABS, OP_NOT, OP_0NOTEQUAL] {
            run_err(op, &[p2_31], "SCRIPTNUM");
        }
        run_err(OP_ADD, &[&[1], m2_31], "SCRIPTNUM");
        run_err(OP_NUMEQUAL, &[p2_31, &[0u8; 5]], "SCRIPTNUM");
        let w5: &[&[&[u8]]] = &[&[p2_31, &[], &[1]], &[&[], p2_31, &[1]], &[&[], &[], p2_31]];
        for init in w5 {
            run_err(OP_WITHIN, init, "SCRIPTNUM");
        }
    }

    #[test]
    fn negative_zero_booleans_comparisons_and_verify() {
        let (neg0, neg0_4): (&[u8], &[u8]) = (&[0x80], &[0, 0, 0, 0x80]);
        let unary: &[(u8, &[u8], &[u8])] = &[
            (OP_NEGATE, neg0, &[]),
            (OP_ABS, neg0, &[]),
            (OP_1ADD, neg0, &[1]),
            (OP_1SUB, neg0, &[0x81]),
            (OP_NOT, neg0, &[1]),
            (OP_NOT, &[0x81], &[]),
            (OP_0NOTEQUAL, neg0, &[]),
            (OP_0NOTEQUAL, &[0x81], &[1]),
        ];
        for &(op, x, out) in unary {
            run(op, &[x], &[out]);
        }
        type Binary<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);
        let binary: &[Binary<'_>] = &[
            (OP_BOOLAND, neg0, &[1], &[]),
            (OP_BOOLAND, &[1], &[0x81], &[1]),
            (OP_BOOLOR, neg0, &[], &[]),
            (OP_BOOLOR, neg0, &[0x81], &[1]),
            (OP_EQUAL, &[], neg0, &[]),
            (OP_NUMEQUAL, &[], neg0_4, &[1]),
            (OP_NUMNOTEQUAL, &[], neg0, &[]),
            (OP_NUMNOTEQUAL, &[1], neg0, &[1]),
            (OP_MIN, &[0], neg0, &[]),
            (OP_MIN, &[0x81], &[1], &[0x81]),
            (OP_MAX, &[0x81], &[1], &[1]),
            (OP_LESSTHAN, &[0x81], &[], &[1]),
            (OP_LESSTHAN, &[], neg0, &[]),
            (OP_GREATERTHAN, &[1], &[], &[1]),
            (OP_LESSTHANOREQUAL, neg0, &[], &[1]),
            (OP_GREATERTHANOREQUAL, &[0x81], &[], &[]),
            (OP_GREATERTHANOREQUAL, &[], neg0, &[1]),
        ];
        for &(op, a, b, out) in binary {
            run(op, &[a, b], &[out]);
        }
        run(OP_EQUALVERIFY, &[&[9], &[1, 2], &[1, 2]], &[&[9]]);
        run_err(OP_EQUALVERIFY, &[&[9], &[], neg0], "EQUALVERIFY");
        run_err(OP_EQUALVERIFY, &[&[1], &[1, 0]], "EQUALVERIFY");
        run(OP_NUMEQUALVERIFY, &[&[9], &[], neg0_4], &[&[9]]);
        run(OP_NUMEQUALVERIFY, &[&[1], &[1, 0]], &[]);
        run_err(OP_NUMEQUALVERIFY, &[&[9], &[1], &[2]], "NUMEQUALVERIFY");
        run_err(OP_NUMEQUALVERIFY, &[&[0u8; 5], &[]], "SCRIPTNUM");
    }

    #[test]
    fn within_bounds_underflow_and_unhandled() {
        type Within<'a> = (&'a [u8], &'a [u8], &'a [u8], bool);
        let within: &[Within<'_>] = &[
            (&[0x82], &[0x81], &[2], false),
            (&[0x81], &[0x81], &[2], true),
            (&[1], &[0x81], &[2], true),
            (&[2], &[0x81], &[2], false),
            (&[], &[], &[], false),
            (&[], &[2], &[0x81], false),
            (&[0x80], &[], &[1], true),
        ];
        for &(x, min, max, ok) in within {
            run(OP_WITHIN, &[&[9], x, min, max], &[&[9], bool_bytes(ok)]);
        }
        let over5 = &[0u8; 5][..];
        for op in [OP_1ADD, OP_1SUB, OP_NEGATE, OP_ABS, OP_NOT, OP_0NOTEQUAL] {
            run_err(op, &[], "INVALID_STACK_OPERATION");
        }
        for op in [
            OP_EQUAL,
            OP_EQUALVERIFY,
            OP_ADD,
            OP_SUB,
            OP_BOOLAND,
            OP_BOOLOR,
            OP_NUMEQUAL,
            OP_NUMEQUALVERIFY,
            OP_NUMNOTEQUAL,
            OP_LESSTHAN,
            OP_GREATERTHAN,
            OP_LESSTHANOREQUAL,
            OP_GREATERTHANOREQUAL,
            OP_MIN,
            OP_MAX,
        ] {
            run_err(op, &[over5], "INVALID_STACK_OPERATION");
        }
        run_err(OP_WITHIN, &[over5, over5], "INVALID_STACK_OPERATION");
        let inits: &[&[&[u8]]] = &[&[], &[over5]];
        for op in [0x69, 0x75, 0x89, 0x8a, 0x8d, 0x8e, 0x95, 0x99, 0xa6, 0xff] {
            for init in inits {
                let (saved, mut st) = (mk(init), mk(init));
                assert_eq!(numeric_op(op, &mut st), Ok(false));
                assert_eq!(st, saved);
            }
        }
    }
}
