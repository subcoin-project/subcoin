//! Only active instructions reach this table. The caller handles pushes,
//! conditionals, disabled opcodes and Tapscript OP_SUCCESSx first.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    PushNegOne,
    PushSmallInt,
    Nop,
    Verify,
    Return,
    Stack,
    PickOrRoll,
    Numeric,
    Hash,
    CodeSeparator,
    Signature,
    Timelock,
    BadOpcode,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_is_push_data(op: u8) -> bool {
    op <= 0x4eu8
}

pub open spec fn spec_is_conditional_or_verif(op: u8) -> bool {
    0x63u8 <= op && op <= 0x68u8
}

pub open spec fn spec_is_disabled(op: u8) -> bool {
    (0x7eu8 <= op && op <= 0x81u8)
        || (0x83u8 <= op && op <= 0x86u8)
        || (0x8du8 <= op && op <= 0x8eu8)
        || (0x95u8 <= op && op <= 0x99u8)
}

pub open spec fn spec_is_reserved(op: u8) -> bool {
    op == 0x50u8 || op == 0x62u8 || op == 0x89u8 || op == 0x8au8
}

pub open spec fn spec_is_unknown(op: u8) -> bool {
    op >= 0xbbu8
}

pub open spec fn spec_is_unsupported_active(op: u8) -> bool {
    spec_is_push_data(op)
        || spec_is_conditional_or_verif(op)
        || spec_is_disabled(op)
        || spec_is_reserved(op)
        || spec_is_unknown(op)
}

pub open spec fn spec_classify(op: u8) -> Route {
    if op == 0x4fu8 {
        Route::PushNegOne
    } else if 0x51u8 <= op && op <= 0x60u8 {
        Route::PushSmallInt
    } else if op == 0x61u8 || op == 0xb0u8 || (0xb3u8 <= op && op <= 0xb9u8) {
        Route::Nop
    } else if op == 0x69u8 {
        Route::Verify
    } else if op == 0x6au8 {
        Route::Return
    } else if (0x6bu8 <= op && op <= 0x78u8) || (0x7bu8 <= op && op <= 0x7du8) || op == 0x82u8 {
        Route::Stack
    } else if op == 0x79u8 || op == 0x7au8 {
        Route::PickOrRoll
    } else if (0x87u8 <= op && op <= 0x88u8)
        || (0x8bu8 <= op && op <= 0x8cu8)
        || (0x8fu8 <= op && op <= 0x94u8)
        || (0x9au8 <= op && op <= 0xa5u8)
    {
        Route::Numeric
    } else if 0xa6u8 <= op && op <= 0xaau8 {
        Route::Hash
    } else if op == 0xabu8 {
        Route::CodeSeparator
    } else if (0xacu8 <= op && op <= 0xafu8) || op == 0xbau8 {
        Route::Signature
    } else if op == 0xb1u8 || op == 0xb2u8 {
        Route::Timelock
    } else {
        Route::BadOpcode
    }
}

pub proof fn lemma_classify_domain_exhaustive(op: u8)
    ensures
        (spec_classify(op) == Route::PushNegOne) <==> (op == 0x4fu8),
        (spec_classify(op) == Route::PushSmallInt) <==> (0x51u8 <= op && op <= 0x60u8),
        (spec_classify(op) == Route::Nop)
            <==> (op == 0x61u8 || op == 0xb0u8 || (0xb3u8 <= op && op <= 0xb9u8)),
        (spec_classify(op) == Route::Verify) <==> (op == 0x69u8),
        (spec_classify(op) == Route::Return) <==> (op == 0x6au8),
        (spec_classify(op) == Route::Stack)
            <==> ((0x6bu8 <= op && op <= 0x78u8) || (0x7bu8 <= op && op <= 0x7du8) || op == 0x82u8),
        (spec_classify(op) == Route::PickOrRoll) <==> (op == 0x79u8 || op == 0x7au8),
        (spec_classify(op) == Route::Numeric)
            <==> ((0x87u8 <= op && op <= 0x88u8)
                || (0x8bu8 <= op && op <= 0x8cu8)
                || (0x8fu8 <= op && op <= 0x94u8)
                || (0x9au8 <= op && op <= 0xa5u8)),
        (spec_classify(op) == Route::Hash) <==> (0xa6u8 <= op && op <= 0xaau8),
        (spec_classify(op) == Route::CodeSeparator) <==> (op == 0xabu8),
        (spec_classify(op) == Route::Signature)
            <==> ((0xacu8 <= op && op <= 0xafu8) || op == 0xbau8),
        (spec_classify(op) == Route::Timelock) <==> (op == 0xb1u8 || op == 0xb2u8),
        (spec_classify(op) == Route::BadOpcode) <==> spec_is_unsupported_active(op),
{
}

pub proof fn lemma_rejects_unsupported_active(op: u8)
    requires
        spec_is_unsupported_active(op),
    ensures
        spec_classify(op) == Route::BadOpcode,
{
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_classify(op),
        (result == Route::BadOpcode) <==> spec_is_unsupported_active(op),
        (result == Route::PushSmallInt) ==> (0x51u8 <= op && op <= 0x60u8),
))]
pub fn classify(op: u8) -> Route {
    match op {
        0x4f => Route::PushNegOne,
        0x51..=0x60 => Route::PushSmallInt,
        0x61 | 0xb0 | 0xb3..=0xb9 => Route::Nop,
        0x69 => Route::Verify,
        0x6a => Route::Return,
        0x6b..=0x78 | 0x7b..=0x7d | 0x82 => Route::Stack,
        0x79 | 0x7a => Route::PickOrRoll,
        0x87..=0x88 | 0x8b..=0x8c | 0x8f..=0x94 | 0x9a..=0xa5 => Route::Numeric,
        0xa6..=0xaa => Route::Hash,
        0xab => Route::CodeSeparator,
        0xac..=0xaf | 0xba => Route::Signature,
        0xb1 | 0xb2 => Route::Timelock,
        _ => Route::BadOpcode,
    }
}

#[cfg(test)]
mod tests {
    use super::{Route::*, classify};

    #[test]
    fn all_opcodes() {
        // Inclusive upper endpoints. The previous endpoint plus one starts the next run.
        let routes = [
            (0x4e, BadOpcode),
            (0x4f, PushNegOne),
            (0x50, BadOpcode),
            (0x60, PushSmallInt),
            (0x61, Nop),
            (0x68, BadOpcode),
            (0x69, Verify),
            (0x6a, Return),
            (0x78, Stack),
            (0x7a, PickOrRoll),
            (0x7d, Stack),
            (0x81, BadOpcode),
            (0x82, Stack),
            (0x86, BadOpcode),
            (0x88, Numeric),
            (0x8a, BadOpcode),
            (0x8c, Numeric),
            (0x8e, BadOpcode),
            (0x94, Numeric),
            (0x99, BadOpcode),
            (0xa5, Numeric),
            (0xaa, Hash),
            (0xab, CodeSeparator),
            (0xaf, Signature),
            (0xb0, Nop),
            (0xb2, Timelock),
            (0xb9, Nop),
            (0xba, Signature),
            (0xff, BadOpcode),
        ];
        for op in 0u8..=255 {
            let (_, expected) = routes.iter().find(|(end, _)| op <= *end).unwrap();
            assert_eq!(classify(op), *expected, "op=0x{op:02x}");
        }
    }
}
