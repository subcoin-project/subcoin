//! Core v31 pow.cpp control flow for mainnet and default regtest.
//! Valid default regtest ancestry always uses pow-limit bits. Custom parents
//! are out of scope. The caller validates the mainnet target before using
//! the boundary decision and owns the wide target arithmetic.

use crate::flags::Network;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Mainnet target difficulty period duration in seconds (14 days).
pub const POW_TARGET_TIMESPAN: i64 = 14 * 24 * 60 * 60;

/// Default regtest proof-of-work limit in compact `nBits` form.
pub const REGTEST_POW_LIMIT_BITS: u32 = 0x207f_ffff;

const MIN_TIMESPAN: i64 = POW_TARGET_TIMESPAN / 4;
const MAX_TIMESPAN: i64 = POW_TARGET_TIMESPAN * 4;
const MAX_CANDIDATE_HEIGHT: u32 = i32::MAX as u32;

/// Network-specific retargeting parameters (`kernel/chainparams.cpp`).
/// Mainnet: `1_209_600 / 600 = 2016`; default regtest: `86_400 / 600 = 144`.
#[derive(Clone, Copy)]
struct RetargetParams {
    interval: u32,
    no_retargeting: bool,
}

const MAINNET_PARAMS: RetargetParams = RetargetParams {
    interval: 2016,
    no_retargeting: false,
};

const REGTEST_PARAMS: RetargetParams = RetargetParams {
    interval: 144,
    no_retargeting: true,
};

/// Control-flow decision for computing expected compact `nBits` at `parent_height + 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetargetPlan {
    /// Keep compact `nBits` unchanged (mainnet non-boundary or regtest no-retarget).
    Unchanged(u32),
    /// Mainnet period boundary: scale parent target by `clamped_timespan / POW_TARGET_TIMESPAN`.
    Retarget(u64),
    /// Period boundary (`(parent_height + 1) % interval == 0`) lacks its period-start timestamp.
    MissingEpochFirstTime,
    /// `parent_height + 1` overflows `u32` or exceeds `i32::MAX`.
    InvalidHeight,
    /// Default regtest parent `nBits` is not `REGTEST_POW_LIMIT_BITS`.
    InvalidRegtestParentBits,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_pow_target_timespan() -> int {
    14int * 24 * 60 * 60
}

pub open spec fn spec_min_timespan() -> int {
    spec_pow_target_timespan() / 4
}

pub open spec fn spec_max_timespan() -> int {
    spec_pow_target_timespan() * 4
}

pub open spec fn spec_max_candidate_height() -> int {
    i32::MAX as int
}

pub open spec fn spec_regtest_pow_limit_bits() -> u32 {
    0x207f_ffffu32
}

pub open spec fn spec_interval(network: Network) -> int {
    match network {
        Network::Mainnet => 2016,
        Network::Regtest => 144,
    }
}

pub open spec fn spec_no_retargeting(network: Network) -> bool {
    match network {
        Network::Mainnet => false,
        Network::Regtest => true,
    }
}

pub open spec fn spec_height_valid(parent_height: u32) -> bool {
    (parent_height as int) + 1 <= spec_max_candidate_height()
}

pub open spec fn spec_is_boundary(network: Network, parent_height: u32) -> bool {
    spec_height_valid(parent_height)
        && ((parent_height as int) + 1) % spec_interval(network) == 0
}

pub open spec fn spec_has_epoch_first_time(epoch_first_time: Option<u32>) -> bool {
    match epoch_first_time {
        Some(_) => true,
        None => false,
    }
}

pub open spec fn spec_signed_timespan(parent_time: u32, epoch_first_time: u32) -> int {
    (parent_time as int) - (epoch_first_time as int)
}

pub open spec fn spec_clamped_timespan(parent_time: u32, epoch_first_time: u32) -> int {
    let diff = spec_signed_timespan(parent_time, epoch_first_time);
    if diff < spec_min_timespan() {
        spec_min_timespan()
    } else if diff > spec_max_timespan() {
        spec_max_timespan()
    } else {
        diff
    }
}

pub open spec fn spec_abs(x: int) -> int {
    if x < 0 { -x } else { x }
}

pub open spec fn spec_plan_next_bits(
    network: Network,
    parent_height: u32,
    parent_bits: u32,
    parent_time: u32,
    epoch_first_time: Option<u32>,
) -> RetargetPlan {
    if !spec_height_valid(parent_height) {
        RetargetPlan::InvalidHeight
    } else {
        match network {
            Network::Regtest => {
                if parent_bits != spec_regtest_pow_limit_bits() {
                    RetargetPlan::InvalidRegtestParentBits
                } else if spec_is_boundary(Network::Regtest, parent_height) {
                    match epoch_first_time {
                        None => RetargetPlan::MissingEpochFirstTime,
                        Some(_) => RetargetPlan::Unchanged(spec_regtest_pow_limit_bits()),
                    }
                } else {
                    RetargetPlan::Unchanged(spec_regtest_pow_limit_bits())
                }
            }
            Network::Mainnet => {
                if !spec_is_boundary(Network::Mainnet, parent_height) {
                    RetargetPlan::Unchanged(parent_bits)
                } else {
                    match epoch_first_time {
                        None => RetargetPlan::MissingEpochFirstTime,
                        Some(first_time) => RetargetPlan::Retarget(
                            spec_clamped_timespan(parent_time, first_time) as u64,
                        ),
                    }
                }
            }
        }
    }
}

/// Disjoint partition of the full input domain into 10 decision branches.
pub open spec fn spec_branch_id(
    network: Network,
    parent_height: u32,
    parent_bits: u32,
    parent_time: u32,
    epoch_first_time: Option<u32>,
) -> int {
    if !spec_height_valid(parent_height) {
        1int
    } else {
        match network {
            Network::Regtest => {
                if parent_bits != spec_regtest_pow_limit_bits() {
                    2int
                } else if spec_is_boundary(Network::Regtest, parent_height) {
                    match epoch_first_time {
                        None => 3int,
                        Some(_) => 5int,
                    }
                } else {
                    4int
                }
            }
            Network::Mainnet => {
                if !spec_is_boundary(Network::Mainnet, parent_height) {
                    6int
                } else {
                    match epoch_first_time {
                        None => 7int,
                        Some(first_time) => {
                            let diff = spec_signed_timespan(parent_time, first_time);
                            if diff < spec_min_timespan() {
                                8int
                            } else if diff > spec_max_timespan() {
                                10int
                            } else {
                                9int
                            }
                        }
                    }
                }
            }
        }
    }
}

pub proof fn lemma_clamp_relation(parent_time: u32, epoch_first_time: u32)
    ensures
        -(u32::MAX as int) <= spec_signed_timespan(parent_time, epoch_first_time)
            <= u32::MAX as int,
        i64::MIN as int <= spec_signed_timespan(parent_time, epoch_first_time) <= i64::MAX as int,
        spec_min_timespan() == 302_400,
        spec_max_timespan() == 4_838_400,
        spec_min_timespan() <= spec_clamped_timespan(parent_time, epoch_first_time)
            <= spec_max_timespan(),
        (spec_clamped_timespan(parent_time, epoch_first_time) as u64) as int
            == spec_clamped_timespan(parent_time, epoch_first_time),
        spec_signed_timespan(parent_time, epoch_first_time) < spec_min_timespan()
            ==> spec_clamped_timespan(parent_time, epoch_first_time) == spec_min_timespan(),
        spec_signed_timespan(parent_time, epoch_first_time) > spec_max_timespan()
            ==> spec_clamped_timespan(parent_time, epoch_first_time) == spec_max_timespan(),
        spec_min_timespan() <= spec_signed_timespan(parent_time, epoch_first_time)
            <= spec_max_timespan()
            ==> spec_clamped_timespan(parent_time, epoch_first_time)
                == spec_signed_timespan(parent_time, epoch_first_time),
        parent_time <= epoch_first_time
            ==> spec_clamped_timespan(parent_time, epoch_first_time) == spec_min_timespan(),
{
}

pub proof fn lemma_clamp_monotone_and_nearest(
    p1: u32,
    f1: u32,
    p2: u32,
    f2: u32,
    candidate: int,
)
    ensures
        spec_signed_timespan(p1, f1) <= spec_signed_timespan(p2, f2)
            ==> spec_clamped_timespan(p1, f1) <= spec_clamped_timespan(p2, f2),
        spec_min_timespan() <= candidate <= spec_max_timespan()
            ==> spec_abs(spec_clamped_timespan(p1, f1) - spec_signed_timespan(p1, f1))
                <= spec_abs(candidate - spec_signed_timespan(p1, f1)),
{
}

pub proof fn lemma_boundary_has_non_negative_epoch_start(network: Network, parent_height: u32)
    requires
        spec_is_boundary(network, parent_height),
    ensures
        (parent_height as int) >= spec_interval(network) - 1,
        (parent_height as int) - (spec_interval(network) - 1) >= 0,
{
    match network {
        Network::Mainnet => { assert(((parent_height as int)+1)%2016 == 0); assert(parent_height>=2015); }
        Network::Regtest => { assert(((parent_height as int)+1)%144 == 0); assert(parent_height>=143); }
    }
}

pub proof fn lemma_failure_precedence_and_partition(
    network: Network,
    parent_height: u32,
    parent_bits: u32,
    parent_time: u32,
    epoch_first_time: Option<u32>,
)
    ensures
        1 <= spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time)
            <= 10,
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 1)
            <==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::InvalidHeight),
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 2)
            <==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::InvalidRegtestParentBits),
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 3
            || spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time)
                == 7)
            <==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::MissingEpochFirstTime),
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 4
            || spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time)
                == 5)
            ==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::Unchanged(spec_regtest_pow_limit_bits())),
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 6)
            ==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::Unchanged(parent_bits)),
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 8)
            ==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::Retarget(spec_min_timespan() as u64)),
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 9)
            ==> match epoch_first_time {
                Some(first_time) => spec_plan_next_bits(
                    network,
                    parent_height,
                    parent_bits,
                    parent_time,
                    epoch_first_time,
                ) == RetargetPlan::Retarget(
                    spec_signed_timespan(parent_time, first_time) as u64,
                ),
                None => false,
            },
        (spec_branch_id(network, parent_height, parent_bits, parent_time, epoch_first_time) == 10)
            ==> (spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) == RetargetPlan::Retarget(spec_max_timespan() as u64)),
        network == Network::Regtest
            ==> match spec_plan_next_bits(
                network,
                parent_height,
                parent_bits,
                parent_time,
                epoch_first_time,
            ) {
                RetargetPlan::Retarget(_) => false,
                RetargetPlan::Unchanged(_) => true,
                RetargetPlan::MissingEpochFirstTime => true,
                RetargetPlan::InvalidHeight => true,
                RetargetPlan::InvalidRegtestParentBits => true,
            },
{
}

pub proof fn lemma_all_branches_reachable()
    ensures
        spec_branch_id(Network::Mainnet, i32::MAX as u32, 0x1d00_ffffu32, 0u32, Option::None)
            == 1,
        spec_plan_next_bits(
            Network::Mainnet,
            2_147_485_535u32,
            0x1d00_ffffu32,
            0u32,
            Option::None,
        ) == RetargetPlan::InvalidHeight,
        spec_plan_next_bits(
            Network::Regtest,
            2_147_483_663u32,
            0x1d00_ffffu32,
            0u32,
            Option::None,
        ) == RetargetPlan::InvalidHeight,
        spec_branch_id(Network::Regtest, 143u32, 0x1d00_ffffu32, 0u32, Option::None) == 2,
        spec_plan_next_bits(Network::Regtest, 143u32, 0x1d00_ffffu32, 0u32, Option::None)
            == RetargetPlan::InvalidRegtestParentBits,
        spec_branch_id(Network::Regtest, 143u32, 0x207f_ffffu32, 0u32, Option::None) == 3,
        spec_plan_next_bits(Network::Regtest, 143u32, 0x207f_ffffu32, 0u32, Option::None)
            == RetargetPlan::MissingEpochFirstTime,
        spec_branch_id(Network::Regtest, 0u32, 0x207f_ffffu32, 0u32, Option::None) == 4,
        spec_plan_next_bits(Network::Regtest, 0u32, 0x207f_ffffu32, 0u32, Option::None)
            == RetargetPlan::Unchanged(0x207f_ffffu32),
        spec_branch_id(Network::Regtest, 143u32, 0x207f_ffffu32, 0u32, Option::Some(0u32)) == 5,
        spec_plan_next_bits(Network::Regtest, 143u32, 0x207f_ffffu32, 0u32, Option::Some(0u32))
            == RetargetPlan::Unchanged(0x207f_ffffu32),
        spec_branch_id(Network::Mainnet, 2014u32, 0x1d00_ffffu32, 0u32, Option::None) == 6,
        spec_plan_next_bits(Network::Mainnet, 2014u32, 0x1d00_ffffu32, 0u32, Option::None)
            == RetargetPlan::Unchanged(0x1d00_ffffu32),
        spec_branch_id(Network::Mainnet, 2015u32, 0x1d00_ffffu32, 0u32, Option::None) == 7,
        spec_plan_next_bits(Network::Mainnet, 2015u32, 0x1d00_ffffu32, 0u32, Option::None)
            == RetargetPlan::MissingEpochFirstTime,
        spec_branch_id(
            Network::Mainnet,
            2015u32,
            0x1d00_ffffu32,
            100u32,
            Option::Some(200u32),
        ) == 8,
        spec_plan_next_bits(
            Network::Mainnet,
            2015u32,
            0x1d00_ffffu32,
            100u32,
            Option::Some(200u32),
        ) == RetargetPlan::Retarget(302_400u64),
        spec_branch_id(
            Network::Mainnet,
            2015u32,
            0x1d00_ffffu32,
            2_209_600u32,
            Option::Some(1_000_000u32),
        ) == 9,
        spec_plan_next_bits(
            Network::Mainnet,
            2015u32,
            0x1d00_ffffu32,
            2_209_600u32,
            Option::Some(1_000_000u32),
        ) == RetargetPlan::Retarget(1_209_600u64),
        spec_branch_id(
            Network::Mainnet,
            2015u32,
            0x1d00_ffffu32,
            10_000_000u32,
            Option::Some(1_000_000u32),
        ) == 10,
        spec_plan_next_bits(
            Network::Mainnet,
            2015u32,
            0x1d00_ffffu32,
            10_000_000u32,
            Option::Some(1_000_000u32),
        ) == RetargetPlan::Retarget(4_838_400u64),
{
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(params =>
    ensures
        params.interval as int == spec_interval(network),
        params.no_retargeting == spec_no_retargeting(network),
))]
fn retarget_params(network: Network) -> RetargetParams {
    match network {
        Network::Mainnet => MAINNET_PARAMS,
        Network::Regtest => REGTEST_PARAMS,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(clamped =>
    ensures
        clamped as int == spec_clamped_timespan(parent_time, epoch_first_time),
        spec_min_timespan() <= clamped as int && clamped as int <= spec_max_timespan(),
))]
fn clamp_timespan(parent_time: u32, epoch_first_time: u32) -> u64 {
    let actual_timespan = (parent_time as i64) - (epoch_first_time as i64);
    let clamped = actual_timespan.clamp(MIN_TIMESPAN, MAX_TIMESPAN);
    clamped as u64
}

/// Computes the retargeting control plan for the candidate block at
/// `parent_height + 1`.
///
/// Precedence:
/// 1. `InvalidHeight` when `parent_height + 1` overflows `u32` or exceeds `i32::MAX`.
/// 2. `InvalidRegtestParentBits` on regtest when `parent_bits != REGTEST_POW_LIMIT_BITS`.
/// 3. `MissingEpochFirstTime` on a period boundary (`(parent_height + 1) % interval == 0`)
///    when `epoch_first_time` is `None`.
/// 4. `Unchanged` on non-boundary blocks or regtest boundaries with `Some(_)`,
///    or `Retarget(clamped_timespan)` on mainnet boundaries with `Some(first_time)`.
///
/// On mainnet, callers that also validate `parent_bits` via `derive_target`
/// should check `InvalidHeight` first, validate `parent_bits`, then dispatch
/// the remaining variants.
#[cfg_attr(verus_keep_ghost, verus_spec(plan =>
    ensures
        plan == spec_plan_next_bits(
            network,
            parent_height,
            parent_bits,
            parent_time,
            epoch_first_time,
        ),
        (plan == RetargetPlan::InvalidHeight) == !spec_height_valid(parent_height),
        (plan == RetargetPlan::InvalidRegtestParentBits)
            == (spec_height_valid(parent_height)
                && network == Network::Regtest
                && parent_bits != spec_regtest_pow_limit_bits()),
        (plan == RetargetPlan::MissingEpochFirstTime)
            == (spec_height_valid(parent_height)
                && (network == Network::Mainnet || parent_bits == spec_regtest_pow_limit_bits())
                && spec_is_boundary(network, parent_height)
                && !spec_has_epoch_first_time(epoch_first_time)),
        match plan {
            RetargetPlan::Retarget(span) => {
                spec_height_valid(parent_height)
                    && network == Network::Mainnet
                    && spec_is_boundary(Network::Mainnet, parent_height)
                    && match epoch_first_time {
                        Some(first_time) => {
                            span as int == spec_clamped_timespan(parent_time, first_time)
                                && spec_min_timespan() <= span as int
                                && span as int <= spec_max_timespan()
                        }
                        None => false,
                    }
            }
            RetargetPlan::Unchanged(bits) => {
                spec_height_valid(parent_height)
                    && match network {
                        Network::Mainnet => {
                            !spec_is_boundary(Network::Mainnet, parent_height)
                                && bits == parent_bits
                        }
                        Network::Regtest => {
                            parent_bits == spec_regtest_pow_limit_bits()
                                && bits == spec_regtest_pow_limit_bits()
                                && (!spec_is_boundary(Network::Regtest, parent_height)
                                    || spec_has_epoch_first_time(epoch_first_time))
                        }
                    }
            }
            RetargetPlan::MissingEpochFirstTime => true,
            RetargetPlan::InvalidHeight => true,
            RetargetPlan::InvalidRegtestParentBits => true,
        },
))]
pub fn plan_next_bits(
    network: Network,
    parent_height: u32,
    parent_bits: u32,
    parent_time: u32,
    epoch_first_time: Option<u32>,
) -> RetargetPlan {
    if parent_height >= MAX_CANDIDATE_HEIGHT {
        return RetargetPlan::InvalidHeight;
    }
    let candidate_height = parent_height + 1;
    let params = retarget_params(network);
    let is_boundary = candidate_height.is_multiple_of(params.interval);

    if params.no_retargeting {
        if parent_bits != REGTEST_POW_LIMIT_BITS {
            RetargetPlan::InvalidRegtestParentBits
        } else if is_boundary {
            match epoch_first_time {
                None => RetargetPlan::MissingEpochFirstTime,
                Some(_) => RetargetPlan::Unchanged(REGTEST_POW_LIMIT_BITS),
            }
        } else {
            RetargetPlan::Unchanged(REGTEST_POW_LIMIT_BITS)
        }
    } else if !is_boundary {
        RetargetPlan::Unchanged(parent_bits)
    } else {
        match epoch_first_time {
            None => RetargetPlan::MissingEpochFirstTime,
            Some(first_time) => RetargetPlan::Retarget(clamp_timespan(parent_time, first_time)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mainnet_height_and_period_boundaries() {
        let bits = 0x1d00_ffff;
        assert_eq!(
            plan_next_bits(Network::Mainnet, 0, bits, 1_000, None),
            RetargetPlan::Unchanged(bits)
        );
        assert_eq!(
            plan_next_bits(Network::Mainnet, 2014, bits, 1_000, None),
            RetargetPlan::Unchanged(bits)
        );
        assert_eq!(
            plan_next_bits(Network::Mainnet, 2015, bits, 1_000, None),
            RetargetPlan::MissingEpochFirstTime
        );
        assert_eq!(
            plan_next_bits(Network::Mainnet, 2016, bits, 1_000, None),
            RetargetPlan::Unchanged(bits)
        );
        assert_eq!(
            plan_next_bits(Network::Mainnet, 4031, bits, 2_209_600, Some(1_000_000)),
            RetargetPlan::Retarget(POW_TARGET_TIMESPAN as u64)
        );
        // Largest valid mainnet boundary: 1_065_220 * 2016 = 2_147_483_520 <= i32::MAX.
        assert_eq!(
            plan_next_bits(Network::Mainnet, 2_147_483_519, bits, 1_000, None),
            RetargetPlan::MissingEpochFirstTime
        );
        assert_eq!(
            plan_next_bits(
                Network::Mainnet,
                2_147_483_519,
                bits,
                2_209_600,
                Some(1_000_000)
            ),
            RetargetPlan::Retarget(POW_TARGET_TIMESPAN as u64)
        );
        // Largest valid height: candidate_height == i32::MAX (non-boundary).
        assert_eq!(
            plan_next_bits(Network::Mainnet, i32::MAX as u32 - 1, bits, 1_000, None),
            RetargetPlan::Unchanged(bits)
        );
        // Out-of-range heights override boundary/missing-ancestry checks.
        for bad_height in [i32::MAX as u32, 2_147_485_535, u32::MAX] {
            assert_eq!(
                plan_next_bits(Network::Mainnet, bad_height, bits, 1_000, None),
                RetargetPlan::InvalidHeight
            );
            assert_eq!(
                plan_next_bits(Network::Mainnet, bad_height, bits, 1_000, Some(0)),
                RetargetPlan::InvalidHeight
            );
        }
    }

    #[test]
    fn mainnet_timespan_clamping_boundaries() {
        let bits = 0x1d00_ffff;
        let base = 1_000_000u32;
        let cases = [
            (0u32, u32::MAX, MIN_TIMESPAN as u64),
            (base - 1, base, MIN_TIMESPAN as u64),
            (base, base, MIN_TIMESPAN as u64),
            (base + (MIN_TIMESPAN as u32) - 1, base, MIN_TIMESPAN as u64),
            (base + (MIN_TIMESPAN as u32), base, MIN_TIMESPAN as u64),
            (
                base + (MIN_TIMESPAN as u32) + 1,
                base,
                (MIN_TIMESPAN + 1) as u64,
            ),
            (1_262_152_739, 1_261_130_161, 1_022_578),
            (
                base + (POW_TARGET_TIMESPAN as u32),
                base,
                POW_TARGET_TIMESPAN as u64,
            ),
            (
                base + (MAX_TIMESPAN as u32) - 1,
                base,
                (MAX_TIMESPAN - 1) as u64,
            ),
            (base + (MAX_TIMESPAN as u32), base, MAX_TIMESPAN as u64),
            (base + (MAX_TIMESPAN as u32) + 1, base, MAX_TIMESPAN as u64),
            (u32::MAX, 0u32, MAX_TIMESPAN as u64),
            // High-bit u32 timestamps (>= 2^31) must not sign-extend as i32.
            (
                u32::MAX,
                u32::MAX - (POW_TARGET_TIMESPAN as u32),
                POW_TARGET_TIMESPAN as u64,
            ),
            (0x8000_0000, 0x7fff_ffff, MIN_TIMESPAN as u64),
        ];
        for (parent_time, first_time, expected) in cases {
            assert_eq!(
                plan_next_bits(Network::Mainnet, 2015, bits, parent_time, Some(first_time)),
                RetargetPlan::Retarget(expected)
            );
        }
    }

    #[test]
    fn regtest_boundaries_and_failure_precedence() {
        let pow_bits = REGTEST_POW_LIMIT_BITS;
        let bad_bits = 0x1d00_ffff;

        assert_eq!(
            plan_next_bits(Network::Regtest, 0, pow_bits, 1_000, None),
            RetargetPlan::Unchanged(pow_bits)
        );
        assert_eq!(
            plan_next_bits(Network::Regtest, 142, pow_bits, 1_000, None),
            RetargetPlan::Unchanged(pow_bits)
        );
        assert_eq!(
            plan_next_bits(Network::Regtest, 143, pow_bits, 1_000, None),
            RetargetPlan::MissingEpochFirstTime
        );
        assert_eq!(
            plan_next_bits(
                Network::Regtest,
                143,
                pow_bits,
                9_000_000,
                Some(1_296_688_602)
            ),
            RetargetPlan::Unchanged(pow_bits)
        );
        assert_eq!(
            plan_next_bits(Network::Regtest, 144, pow_bits, 1_000, None),
            RetargetPlan::Unchanged(pow_bits)
        );
        // Largest valid regtest boundary: 14_913_080 * 144 = 2_147_483_520 <= i32::MAX.
        assert_eq!(
            plan_next_bits(Network::Regtest, 2_147_483_519, pow_bits, 1_000, None),
            RetargetPlan::MissingEpochFirstTime
        );
        assert_eq!(
            plan_next_bits(Network::Regtest, 2_147_483_519, pow_bits, 1_000, Some(0)),
            RetargetPlan::Unchanged(pow_bits)
        );
        assert_eq!(
            plan_next_bits(Network::Regtest, i32::MAX as u32 - 1, pow_bits, 1_000, None),
            RetargetPlan::Unchanged(pow_bits)
        );
        // InvalidRegtestParentBits takes precedence over MissingEpochFirstTime and Unchanged.
        assert_eq!(
            plan_next_bits(Network::Regtest, 143, bad_bits, 1_000, None),
            RetargetPlan::InvalidRegtestParentBits
        );
        assert_eq!(
            plan_next_bits(Network::Regtest, 0, bad_bits, 1_000, None),
            RetargetPlan::InvalidRegtestParentBits
        );
        // InvalidHeight takes precedence over both InvalidRegtestParentBits and MissingEpochFirstTime.
        for bad_height in [i32::MAX as u32, 2_147_483_663, u32::MAX] {
            assert_eq!(
                plan_next_bits(Network::Regtest, bad_height, bad_bits, 1_000, None),
                RetargetPlan::InvalidHeight
            );
            assert_eq!(
                plan_next_bits(Network::Regtest, bad_height, pow_bits, 1_000, None),
                RetargetPlan::InvalidHeight
            );
        }
    }
}
