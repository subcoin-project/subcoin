//! BIP 341/342 Taproot signature hash type and preimage section selection.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const SIGHASH_DEFAULT: u8 = 0x00;
pub const SIGHASH_ALL: u8 = 0x01;
pub const SIGHASH_NONE: u8 = 0x02;
pub const SIGHASH_SINGLE: u8 = 0x03;
pub const SIGHASH_ANYONECANPAY: u8 = 0x80;
const SIGHASH_ACP_ALL: u8 = 0x81;
const SIGHASH_ACP_NONE: u8 = 0x82;
const SIGHASH_ACP_SINGLE: u8 = 0x83;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapSpendPath {
    KeyPath,
    ScriptPath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapSigError {
    InvalidSize,
    InvalidHashType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapPlanError {
    InputIndexOutOfBounds,
    InvalidHashType,
    MissingSingleOutput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapInputMode {
    AllCached(u32),
    CurrentInline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapOutputMode {
    AllCached,
    None,
    Single(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapSighashPlan {
    pub inputs: TapInputMode,
    pub outputs: TapOutputMode,
    pub spend_type: u8,
    // ANYONECANPAY additionally serializes the spent output of variable length.
    pub fixed_msg_len: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn spec_is_valid_hash_type(ht: u8) -> bool {
    ht <= 0x03u8 || (0x81u8 <= ht && ht <= 0x83u8)
}

pub proof fn lemma_hash_type_partition(ht: u8)
    ensures
        (if ht == 0x00u8 { 1int } else { 0int })
            + (if ht == 0x01u8 || ht == 0x02u8 || ht == 0x03u8 { 1int } else { 0int })
            + (if ht == 0x81u8 || ht == 0x82u8 || ht == 0x83u8 { 1int } else { 0int })
            + (if ht == 0x80u8 { 1int } else { 0int })
            + (if (ht & 0x7cu8) != 0u8 { 1int } else { 0int }) == 1int,
        spec_is_valid_hash_type(ht) <==> ((ht & 0x7cu8) == 0u8 && ht != 0x80u8),
{
    assert(((ht & 0x7cu8) == 0u8) <==> (ht <= 3u8 || (0x80u8 <= ht && ht <= 0x83u8))) by (bit_vector);
}

pub open spec fn spec_spend_type(spend_path: TapSpendPath, has_annex: bool) -> u8 {
    match spend_path {
        TapSpendPath::KeyPath => if has_annex { 0x01u8 } else { 0x00u8 },
        TapSpendPath::ScriptPath => if has_annex { 0x03u8 } else { 0x02u8 },
    }
}

pub proof fn lemma_spend_type_bits(path: TapSpendPath, annex: bool)
    ensures ({
        let t = spec_spend_type(path, annex);
        ((t & 1u8) != 0u8 <==> annex) && ((t & 2u8) != 0u8 <==> path == TapSpendPath::ScriptPath) && t <= 3u8
    }),
{
    let t = spec_spend_type(path, annex);
    assert(((t & 1u8) != 0u8 <==> t == 1u8 || t == 3u8) && ((t & 2u8) != 0u8 <==> t >= 2u8))
        by (bit_vector) requires t <= 3u8;
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result == spec_is_valid_hash_type(hash_type),
))]
pub fn is_valid_hash_type(hash_type: u8) -> bool {
    hash_type <= SIGHASH_SINGLE
        || hash_type == SIGHASH_ACP_ALL
        || hash_type == SIGHASH_ACP_NONE
        || hash_type == SIGHASH_ACP_SINGLE
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures match result {
        Err(TapSigError::InvalidSize) => sig@.len() != 64 && sig@.len() != 65,
        Err(TapSigError::InvalidHashType) => sig@.len() == 65 && (sig@[64] == 0u8 || !spec_is_valid_hash_type(sig@[64])),
        Ok(ht) => (sig@.len() == 64 && ht == 0u8)
            || (sig@.len() == 65 && ht != 0u8 && spec_is_valid_hash_type(ht) && ht == sig@[64]),
    },
))]
pub fn parse_sig_hash_type(sig: &[u8]) -> Result<u8, TapSigError> {
    if sig.len() == 64 {
        return Ok(SIGHASH_DEFAULT);
    }
    if sig.len() != 65 {
        return Err(TapSigError::InvalidSize);
    }
    let ht = sig[64];
    if ht == SIGHASH_DEFAULT || !is_valid_hash_type(ht) {
        return Err(TapSigError::InvalidHashType);
    }
    Ok(ht)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Err(TapPlanError::InputIndexOutOfBounds) => input_index >= input_count || input_index > 0xffff_ffffusize,
            Err(TapPlanError::InvalidHashType) => input_index < input_count && input_index <= 0xffff_ffffusize && !spec_is_valid_hash_type(hash_type),
            Err(TapPlanError::MissingSingleOutput) => input_index < input_count && input_index <= 0xffff_ffffusize
                && (hash_type == 0x03u8 || hash_type == 0x83u8) && input_index >= output_count,
            Ok(p) => input_index < input_count && input_index <= 0xffff_ffffusize && spec_is_valid_hash_type(hash_type)
                && match p.inputs {
                    TapInputMode::AllCached(idx) => idx as usize == input_index && hash_type <= 0x03u8,
                    TapInputMode::CurrentInline => 0x81u8 <= hash_type && hash_type <= 0x83u8,
                }
                && match p.outputs {
                    TapOutputMode::AllCached => hash_type == 0x00u8 || hash_type == 0x01u8 || hash_type == 0x81u8,
                    TapOutputMode::None => hash_type == 0x02u8 || hash_type == 0x82u8,
                    TapOutputMode::Single(idx) => (hash_type == 0x03u8 || hash_type == 0x83u8) && idx == input_index && idx < output_count,
                }
                && p.spend_type == spec_spend_type(spend_path, has_annex)
                && p.fixed_msg_len as int == 11int + (if hash_type <= 0x03u8 { 132int } else { 40int })
                    + (if hash_type == 0x02u8 || hash_type == 0x82u8 { 0int } else { 32int })
                    + (if has_annex { 32int } else { 0int }) + (if spend_path == TapSpendPath::ScriptPath { 37int } else { 0int }),
        },
))]
pub fn plan_tap_sighash(
    spend_path: TapSpendPath,
    has_annex: bool,
    input_index: usize,
    input_count: usize,
    output_count: usize,
    hash_type: u8,
) -> Result<TapSighashPlan, TapPlanError> {
    if input_index >= input_count || input_index > 0xffff_ffffusize {
        return Err(TapPlanError::InputIndexOutOfBounds);
    }
    if !is_valid_hash_type(hash_type) {
        return Err(TapPlanError::InvalidHashType);
    }
    let (inputs, base_len) = if hash_type >= SIGHASH_ANYONECANPAY {
        (TapInputMode::CurrentInline, 51usize)
    } else {
        (TapInputMode::AllCached(input_index as u32), 143usize)
    };
    let (outputs, out_len) = if hash_type == SIGHASH_SINGLE || hash_type == SIGHASH_ACP_SINGLE {
        if input_index >= output_count {
            return Err(TapPlanError::MissingSingleOutput);
        }
        (TapOutputMode::Single(input_index), 32usize)
    } else if hash_type == SIGHASH_NONE || hash_type == SIGHASH_ACP_NONE {
        (TapOutputMode::None, 0usize)
    } else {
        (TapOutputMode::AllCached, 32usize)
    };
    let (path_bit, ext_len): (u8, usize) = match spend_path {
        TapSpendPath::KeyPath => (0, 0),
        TapSpendPath::ScriptPath => (2, 37),
    };
    let (annex_bit, annex_len): (u8, usize) = if has_annex { (1, 32) } else { (0, 0) };
    Ok(TapSighashPlan {
        inputs,
        outputs,
        spend_type: path_bit + annex_bit,
        fixed_msg_len: base_len + out_len + annex_len + ext_len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use TapInputMode::{AllCached, CurrentInline};
    use TapOutputMode::{AllCached as All, None as NoOutputs, Single};
    use TapPlanError::{InputIndexOutOfBounds, InvalidHashType, MissingSingleOutput};
    use TapSpendPath::{KeyPath, ScriptPath};

    #[test]
    fn exhaustive_sections() {
        for ht in 0u8..=u8::MAX {
            for (path, base) in [(KeyPath, 0), (ScriptPath, 2)] {
                for annex in [false, true] {
                    let result = plan_tap_sighash(path, annex, 1, 3, 2, ht);
                    if !matches!(ht, 0..=3 | 0x81..=0x83) {
                        assert_eq!(result, Err(InvalidHashType));
                        continue;
                    }
                    let p = result.unwrap();
                    let acp = ht & 0x80 != 0;
                    let out = [All, All, NoOutputs, Single(1)][usize::from(ht & 3)];
                    assert_eq!(p.outputs, out);
                    assert_eq!(p.inputs, if acp { CurrentInline } else { AllCached(1) });
                    assert_eq!(p.spend_type, base | u8::from(annex));
                    let bytes = 11
                        + if acp { 40 } else { 132 }
                        + if ht & 3 == 2 { 0 } else { 32 }
                        + if annex { 32 } else { 0 }
                        + if path == ScriptPath { 37 } else { 0 };
                    assert_eq!(p.fixed_msg_len, bytes);
                }
            }
        }
    }

    #[test]
    fn input_index_precedes_hash_type_and_output() {
        let max = usize::MAX;
        let plan = |i, m, ht| plan_tap_sighash(ScriptPath, true, i, max, m, ht);
        for ht in [SIGHASH_SINGLE, SIGHASH_ANYONECANPAY] {
            assert_eq!(plan(max, 0, ht), Err(InputIndexOutOfBounds));
        }
        let last = u32::MAX as usize;
        if max > last {
            assert_eq!(plan(last + 1, max, 0), Err(InputIndexOutOfBounds));
            assert_eq!(plan(last, max, 3).unwrap().inputs, AllCached(u32::MAX));
            assert_eq!(plan(last, last, 3), Err(MissingSingleOutput));
        }
    }
}
