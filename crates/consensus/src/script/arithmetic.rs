//! Bitcoin Script numeric opcode decisions (`no_std`, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn spec_in_operand_range(v: int) -> bool {
        -2_147_483_647 <= v && v <= 2_147_483_647
    }

    pub open spec fn spec_in_5byte_range(v: int) -> bool {
        -549_755_813_887 <= v && v <= 549_755_813_887
    }

    pub open spec fn spec_bool_int(b: bool) -> int {
        if b { 1 } else { 0 }
    }

    pub open spec fn spec_opt_i64_to_int(v: Option<i64>) -> Option<int> {
        match v { Some(x) => Some(x as int), None => None }
    }

    pub open spec fn spec_is_unary_op(op: u8) -> bool {
        op == 0x8bu8 || op == 0x8cu8 || op == 0x8fu8
            || op == 0x90u8 || op == 0x91u8 || op == 0x92u8
    }

    pub open spec fn spec_is_binary_op(op: u8) -> bool {
        op == 0x93u8 || op == 0x94u8 || op == 0x9au8 || op == 0x9bu8
            || op == 0x9cu8 || op == 0x9du8 || op == 0x9eu8 || op == 0x9fu8
            || op == 0xa0u8 || op == 0xa1u8 || op == 0xa2u8 || op == 0xa3u8
            || op == 0xa4u8
    }

    pub open spec fn spec_unary(op: u8, a: int) -> Option<int> {
        if !spec_in_operand_range(a) {
            None
        } else {
            match op {
                0x8bu8 => Some(a + 1),
                0x8cu8 => Some(a - 1),
                0x8fu8 => Some(-a),
                0x90u8 => Some(if a < 0 { -a } else { a }),
                0x91u8 => Some(spec_bool_int(a == 0)),
                0x92u8 => Some(spec_bool_int(a != 0)),
                _ => None,
            }
        }
    }

    pub open spec fn spec_binary(op: u8, a: int, b: int) -> Option<int> {
        if !spec_in_operand_range(a) || !spec_in_operand_range(b) {
            None
        } else {
            match op {
                0x93u8 => Some(a + b),
                0x94u8 => Some(a - b),
                0x9au8 => Some(spec_bool_int(a != 0 && b != 0)),
                0x9bu8 => Some(spec_bool_int(a != 0 || b != 0)),
                0x9cu8 => Some(spec_bool_int(a == b)),
                0x9du8 => Some(spec_bool_int(a == b)),
                0x9eu8 => Some(spec_bool_int(a != b)),
                0x9fu8 => Some(spec_bool_int(a < b)),
                0xa0u8 => Some(spec_bool_int(a > b)),
                0xa1u8 => Some(spec_bool_int(a <= b)),
                0xa2u8 => Some(spec_bool_int(a >= b)),
                0xa3u8 => Some(if a < b { a } else { b }),
                0xa4u8 => Some(if a > b { a } else { b }),
                _ => None,
            }
        }
    }

    pub open spec fn spec_within(x: int, min: int, max: int) -> bool {
        min <= x && x < max
    }

    /// Four-byte boundary operands produce valid 5-byte results outside 4-byte operand bounds.
    pub proof fn lemma_5byte_outputs_reachable()
        ensures
            spec_unary(0x8bu8, 2_147_483_647) == Some(2_147_483_648),
            spec_unary(0x8cu8, -2_147_483_647) == Some(-2_147_483_648),
            spec_binary(0x93u8, 2_147_483_647, 2_147_483_647) == Some(4_294_967_294),
            spec_binary(0x94u8, -2_147_483_647, 2_147_483_647) == Some(-4_294_967_294),
            spec_in_5byte_range(4_294_967_294) && spec_in_5byte_range(-4_294_967_294),
            !spec_in_operand_range(2_147_483_648) && !spec_in_operand_range(-2_147_483_648),
    {
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> spec_in_operand_range(v as int),
))]
fn in_operand_range(v: i64) -> bool {
    matches!(v, -2_147_483_647..=2_147_483_647)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result as int == spec_bool_int(b) && (result == 0i64 || result == 1i64),
))]
fn bool_i64(b: bool) -> i64 {
    if b { 1 } else { 0 }
}

/// Evaluates a unary Script numeric opcode on a 4-byte operand (`None` if out of range or unsupported).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        spec_opt_i64_to_int(result) == spec_unary(op, a as int),
        (match result { Some(_) => true, None => false })
            <==> (spec_in_operand_range(a as int) && spec_is_unary_op(op)),
        match result {
            Some(v) => -2_147_483_648 <= v as int && v as int <= 2_147_483_648
                && spec_in_5byte_range(v as int),
            None => true,
        },
))]
pub fn unary(op: u8, a: i64) -> Option<i64> {
    if !in_operand_range(a) {
        return None;
    }
    match op {
        0x8b => Some(a + 1),                      // OP_1ADD
        0x8c => Some(a - 1),                      // OP_1SUB
        0x8f => Some(-a),                         // OP_NEGATE
        0x90 => Some(if a < 0 { -a } else { a }), // OP_ABS
        0x91 => Some(bool_i64(a == 0)),           // OP_NOT
        0x92 => Some(bool_i64(a != 0)),           // OP_0NOTEQUAL
        _ => None,
    }
}

/// Evaluates a binary Script numeric opcode on 4-byte operands (`None` if out of range or unsupported).
/// `OP_NUMEQUALVERIFY` (`0x9d`) returns its `1`/`0` comparison result; the caller enforces verify.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        spec_opt_i64_to_int(result) == spec_binary(op, a as int, b as int),
        (match result { Some(_) => true, None => false })
            <==> (spec_in_operand_range(a as int)
                && spec_in_operand_range(b as int)
                && spec_is_binary_op(op)),
        match result {
            Some(v) => -4_294_967_294 <= v as int && v as int <= 4_294_967_294
                && spec_in_5byte_range(v as int),
            None => true,
        },
))]
pub fn binary(op: u8, a: i64, b: i64) -> Option<i64> {
    if !in_operand_range(a) || !in_operand_range(b) {
        return None;
    }
    match op {
        0x93 => Some(a + b),                      // OP_ADD
        0x94 => Some(a - b),                      // OP_SUB
        0x9a => Some(bool_i64(a != 0 && b != 0)), // OP_BOOLAND
        0x9b => Some(bool_i64(a != 0 || b != 0)), // OP_BOOLOR
        0x9c => Some(bool_i64(a == b)),           // OP_NUMEQUAL
        0x9d => Some(bool_i64(a == b)),           // OP_NUMEQUALVERIFY
        0x9e => Some(bool_i64(a != b)),           // OP_NUMNOTEQUAL
        0x9f => Some(bool_i64(a < b)),            // OP_LESSTHAN
        0xa0 => Some(bool_i64(a > b)),            // OP_GREATERTHAN
        0xa1 => Some(bool_i64(a <= b)),           // OP_LESSTHANOREQUAL
        0xa2 => Some(bool_i64(a >= b)),           // OP_GREATERTHANOREQUAL
        0xa3 => Some(if a < b { a } else { b }),  // OP_MIN
        0xa4 => Some(if a > b { a } else { b }),  // OP_MAX
        _ => None,
    }
}

/// Evaluates `OP_WITHIN` (`min <= x && x < max`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> spec_within(x as int, min as int, max as int),
))]
pub fn within(x: i64, min: i64, max: i64) -> bool {
    min <= x && x < max
}
