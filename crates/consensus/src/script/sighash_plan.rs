//! Legacy and BIP 143 input and output selection. Serialized preimages retain the full hash type.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const SIGHASH_ALL: u32 = 0x01;
pub const SIGHASH_NONE: u32 = 0x02;
pub const SIGHASH_SINGLE: u32 = 0x03;
pub const SIGHASH_ANYONECANPAY: u32 = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigVersion {
    Legacy,
    WitnessV0,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SighashPlanError {
    InputIndexOutOfBounds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMode {
    All,
    CurrentOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    All,
    None,
    Single(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SighashPlan {
    pub legacy_single_one: bool,
    pub prevouts: InputMode,
    pub sequence: InputMode,
    pub outputs: OutputMode,
    pub input_start: usize,
    pub input_end: usize,
    pub legacy_output_count: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_base(hash_type: u32) -> u32 { hash_type & 0x1fu32 }
pub open spec fn spec_acp(hash_type: u32) -> bool { (hash_type & 0x80u32) != 0u32 }

pub open spec fn spec_plan_sighash(
    version: SigVersion, input_index: usize, input_count: usize, output_count: usize, hash_type: u32,
) -> Result<SighashPlan, SighashPlanError> {
    if input_index >= input_count {
        Err(SighashPlanError::InputIndexOutOfBounds)
    } else {
        let base = spec_base(hash_type);
        let acp = spec_acp(hash_type);
        let is_none = base == 0x02u32;
        let is_single = base == 0x03u32;
        let missing = is_single && input_index >= output_count;
        Ok(SighashPlan {
            legacy_single_one: version == SigVersion::Legacy && missing,
            prevouts: if acp { InputMode::CurrentOnly } else { InputMode::All },
            sequence: if !acp && !is_none && !is_single { InputMode::All } else { InputMode::CurrentOnly },
            outputs: if is_none || missing { OutputMode::None }
                else if is_single { OutputMode::Single(input_index) } else { OutputMode::All },
            input_start: if acp { input_index } else { 0usize },
            input_end: if acp { (input_index + 1) as usize } else { input_count },
            legacy_output_count: if is_none || missing { 0usize }
                else if is_single { (input_index + 1) as usize } else { output_count },
        })
    }
}

pub proof fn lemma_high_bits_invariance(
    version: SigVersion, input_index: usize, input_count: usize, output_count: usize, a: u32, b: u32,
)
    requires (a & 0x9fu32) == (b & 0x9fu32),
    ensures spec_plan_sighash(version, input_index, input_count, output_count, a)
        == spec_plan_sighash(version, input_index, input_count, output_count, b),
{
    assert((a & 0x1fu32) == (b & 0x1fu32) && (a & 0x80u32) == (b & 0x80u32)) by (bit_vector)
        requires (a & 0x9fu32) == (b & 0x9fu32);
}

pub proof fn lemma_undefined_base_matches_all(
    version: SigVersion, input_index: usize, input_count: usize, output_count: usize, hash_type: u32,
)
    requires spec_base(hash_type) != 0x02u32, spec_base(hash_type) != 0x03u32,
    ensures spec_plan_sighash(version, input_index, input_count, output_count, hash_type)
        == spec_plan_sighash(version, input_index, input_count, output_count, (hash_type & 0x80u32) | 0x01u32),
{
    assert((((hash_type & 0x80u32) | 0x01u32) & 0x1fu32) == 0x01u32
        && (((hash_type & 0x80u32) | 0x01u32) & 0x80u32) == (hash_type & 0x80u32)) by (bit_vector);
}

pub proof fn lemma_partition_and_versions(
    version: SigVersion, input_index: usize, input_count: usize, output_count: usize, hash_type: u32,
)
    ensures
        (if input_index >= input_count { 1int } else { 0int })
            + (if input_index < input_count && version == SigVersion::Legacy && spec_base(hash_type) == 0x03u32 && input_index >= output_count { 1int } else { 0int })
            + (if input_index < input_count && version == SigVersion::WitnessV0 && spec_base(hash_type) == 0x03u32 && input_index >= output_count { 1int } else { 0int })
            + (if input_index < input_count && spec_base(hash_type) == 0x03u32 && input_index < output_count { 1int } else { 0int })
            + (if input_index < input_count && spec_base(hash_type) == 0x02u32 { 1int } else { 0int })
            + (if input_index < input_count && spec_base(hash_type) != 0x02u32 && spec_base(hash_type) != 0x03u32 { 1int } else { 0int })
            == 1int,
        match spec_plan_sighash(version, input_index, input_count, output_count, hash_type) {
            Err(_) => input_index >= input_count,
            Ok(p) => (p.sequence == InputMode::All ==> (
                    p.prevouts == InputMode::All && p.outputs == OutputMode::All && !p.legacy_single_one))
                && (p.legacy_single_one ==> (version == SigVersion::Legacy && p.outputs == OutputMode::None
                    && p.sequence == InputMode::CurrentOnly && p.legacy_output_count == 0usize))
                && ((p.input_end - p.input_start == 1int) <==> (p.prevouts == InputMode::CurrentOnly || input_count == 1usize)),
        },
        match spec_plan_sighash(SigVersion::Legacy, input_index, input_count, output_count, hash_type) {
            Err(e) => spec_plan_sighash(SigVersion::WitnessV0, input_index, input_count, output_count, hash_type) == Err(e),
            Ok(l) => match spec_plan_sighash(SigVersion::WitnessV0, input_index, input_count, output_count, hash_type) {
                Ok(w) => !w.legacy_single_one
                    && l.prevouts == w.prevouts
                    && l.sequence == w.sequence && l.outputs == w.outputs
                    && l.input_start == w.input_start && l.input_end == w.input_end
                    && l.legacy_output_count == w.legacy_output_count
                    && (l.legacy_single_one <==> (spec_base(hash_type) == 0x03u32 && input_index >= output_count))
                    && (!(spec_base(hash_type) == 0x03u32 && input_index >= output_count) ==> l == w),
                Err(_) => false,
            },
        },
{ match version { SigVersion::Legacy => {}, SigVersion::WitnessV0 => {} } }

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_plan_sighash(version, input_index, input_count, output_count, hash_type),
        match result {
            Err(SighashPlanError::InputIndexOutOfBounds) => input_index >= input_count,
            Ok(p) => input_index < input_count
                && (p.legacy_single_one <==> (
                    version == SigVersion::Legacy && (hash_type & 0x1fu32) == 0x03u32 && input_index >= output_count))
                && match p.prevouts {
                    InputMode::All => (hash_type & 0x80u32) == 0u32,
                    InputMode::CurrentOnly => (hash_type & 0x80u32) != 0u32,
                }
                && match p.sequence {
                    InputMode::All => (hash_type & 0x80u32) == 0u32 && (hash_type & 0x1fu32) != 0x02u32 && (hash_type & 0x1fu32) != 0x03u32,
                    InputMode::CurrentOnly => (hash_type & 0x80u32) != 0u32 || (hash_type & 0x1fu32) == 0x02u32 || (hash_type & 0x1fu32) == 0x03u32,
                }
                && match p.outputs {
                    OutputMode::All => (hash_type & 0x1fu32) != 0x02u32 && (hash_type & 0x1fu32) != 0x03u32 && p.legacy_output_count == output_count,
                    OutputMode::None => ((hash_type & 0x1fu32) == 0x02u32 || ((hash_type & 0x1fu32) == 0x03u32 && input_index >= output_count))
                        && p.legacy_output_count == 0usize,
                    OutputMode::Single(idx) => (hash_type & 0x1fu32) == 0x03u32 && input_index < output_count && idx == input_index && idx < output_count
                        && p.legacy_output_count as int == idx as int + 1 && p.legacy_output_count <= output_count,
                }
                && p.input_start <= input_index && input_index < p.input_end && p.input_end <= input_count
                && ((hash_type & 0x80u32) != 0u32 ==> (p.input_start == input_index && p.input_end as int == input_index as int + 1))
                && ((hash_type & 0x80u32) == 0u32 ==> (p.input_start == 0usize && p.input_end == input_count)),
        },
))]
pub fn plan_sighash(
    version: SigVersion,
    input_index: usize,
    input_count: usize,
    output_count: usize,
    hash_type: u32,
) -> Result<SighashPlan, SighashPlanError> {
    if input_index >= input_count {
        return Err(SighashPlanError::InputIndexOutOfBounds);
    }
    let base = hash_type & 0x1f;
    let anyone_can_pay = (hash_type & SIGHASH_ANYONECANPAY) != 0;
    let is_none = base == SIGHASH_NONE;
    let is_single = base == SIGHASH_SINGLE;
    let missing = is_single && input_index >= output_count;
    Ok(SighashPlan {
        legacy_single_one: match version {
            SigVersion::Legacy => missing,
            SigVersion::WitnessV0 => false,
        },
        prevouts: if anyone_can_pay {
            InputMode::CurrentOnly
        } else {
            InputMode::All
        },
        sequence: if !anyone_can_pay && !is_none && !is_single {
            InputMode::All
        } else {
            InputMode::CurrentOnly
        },
        outputs: if is_none || missing {
            OutputMode::None
        } else if is_single {
            OutputMode::Single(input_index)
        } else {
            OutputMode::All
        },
        input_start: if anyone_can_pay { input_index } else { 0 },
        input_end: if anyone_can_pay {
            input_index + 1
        } else {
            input_count
        },
        legacy_output_count: if is_none || missing {
            0
        } else if is_single {
            input_index + 1
        } else {
            output_count
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use InputMode::{All, CurrentOnly};
    use SigVersion::{Legacy, WitnessV0};

    #[test]
    fn exhaustive_low_byte_modes() {
        for ht in 0u32..=255 {
            let (base, acp) = (ht & 0x1f, ht & 0x80 != 0);
            for version in [Legacy, WitnessV0] {
                for outputs in [0, 1, 2] {
                    let plan = |mode| plan_sighash(version, 1, 3, outputs, mode).unwrap();
                    let p = plan(ht);
                    assert_eq!(p, plan(0xffff_ff00 | ht));
                    assert_eq!(p.prevouts, if acp { CurrentOnly } else { All });
                    assert_eq!(
                        p.sequence,
                        if acp || matches!(base, 2 | 3) {
                            CurrentOnly
                        } else {
                            All
                        }
                    );
                    assert_eq!(
                        (p.input_start, p.input_end),
                        if acp { (1, 2) } else { (0, 3) }
                    );
                    let expected = match base {
                        2 => (OutputMode::None, 0, false),
                        3 if outputs > 1 => (OutputMode::Single(1), 2, false),
                        3 => (OutputMode::None, 0, version == Legacy),
                        _ => (OutputMode::All, outputs, false),
                    };
                    assert_eq!(
                        (p.outputs, p.legacy_output_count, p.legacy_single_one),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn input_bounds_precede_missing_output() {
        let max = usize::MAX;
        for version in [Legacy, WitnessV0] {
            let plan = |i, n, m| plan_sighash(version, i, n, m, 0x8000_00e3);
            for (i, n, m) in [(0, 0, 0), (2, 2, 5), (max, max, max)] {
                assert_eq!(plan(i, n, m), Err(SighashPlanError::InputIndexOutOfBounds));
            }
            let p = plan(max - 1, max, max).unwrap();
            assert_eq!(
                (p.outputs, p.legacy_output_count, p.input_end),
                (OutputMode::Single(max - 1), max, max)
            );
            let missing = plan(max - 1, max, max - 1).unwrap();
            assert_eq!(missing.legacy_single_one, version == Legacy);
            assert_eq!(missing.outputs, OutputMode::None);
        }
    }
}
