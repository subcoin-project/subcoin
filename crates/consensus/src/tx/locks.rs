//! Pure `no_std` absolute (nLockTime / BIP113) and relative (BIP68) transaction
//! locktime rules pinned to Bitcoin Core v31.0 mainnet and default regtest.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Threshold separating block-height (`< 500_000_000`) from Unix-time (`>= 500_000_000`) `nLockTime`.
pub const LOCKTIME_THRESHOLD: u32 = 500_000_000;

/// Input `nSequence` value that disables `nLockTime` when set on every input.
pub const SEQUENCE_FINAL: u32 = 0xffff_ffff;

/// BIP68 bit 31: disables relative locktime interpretation for an input.
pub const SEQUENCE_LOCKTIME_DISABLE_FLAG: u32 = 0x8000_0000;

/// BIP68 bit 22: selects 512-second time locks instead of block-height locks.
pub const SEQUENCE_LOCKTIME_TYPE_FLAG: u32 = 0x0040_0000;

/// BIP68 bits 0..=15: 16-bit relative locktime value mask.
pub const SEQUENCE_LOCKTIME_MASK: u32 = 0x0000_ffff;

/// BIP68 time-lock granularity shift (`1 << 9 = 512` seconds).
pub const SEQUENCE_LOCKTIME_GRANULARITY: u32 = 9;

/// Minimum unsigned transaction version enforcing BIP68 relative locktimes.
pub const BIP68_MIN_VERSION: u32 = 2;

/// Negative sentinel indicating no height or time relative-lock constraint.
pub const SEQUENCE_LOCK_UNSET: i64 = -1;

/// Pinned Bitcoin Core v31.0 mainnet activation height for BIP68 and BIP113 (`DEPLOYMENT_CSV`).
pub const MAINNET_CSV_HEIGHT: u32 = 419_328;

/// Pinned Bitcoin Core v31.0 default regtest activation height for BIP68 and BIP113 (no overrides).
pub const REGTEST_CSV_HEIGHT: u32 = 1;

/// Maximum valid candidate block height (`i32::MAX`) for BIP113 and `IsFinalTx`.
pub const MAX_LOCK_HEIGHT: u32 = i32::MAX as u32;

/// Safe-stop maximum candidate block height (`i32::MAX - 0xffff`) for BIP68 relative locks.
pub const MAX_BIP68_HEIGHT: u32 = 2_147_418_112;

/// Maximum input count accepted by `is_final_tx`.
pub const MAX_FINAL_INPUTS: usize = 100_000;

/// Maximum input count accepted by BIP68 relative-lock evaluation.
pub const MAX_BIP68_INPUTS: usize = 24_390;

/// Pinned Bitcoin Core v31.0 deployment for BIP68 and BIP113 (`DEPLOYMENT_CSV`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockDeployment {
    /// Mainnet (`CSVHeight = 419_328`).
    Mainnet,
    /// Default regtest without overrides (`CSVHeight = 1`).
    Regtest,
}

/// Local domain or resource-limit failure, distinct from consensus locktime rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockDomainError {
    /// Candidate height is zero or exceeds the rule's safe height domain.
    InvalidHeight,
    /// Input count is zero or exceeds the rule's input-count limit.
    InvalidInputCount,
    /// An input's confirmed coin height is zero or exceeds the candidate block height.
    InvalidCoinHeight,
}

/// Failure modes for BIP113 locktime cutoff selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockCutoffError {
    /// Candidate height is outside `1..=MAX_LOCK_HEIGHT` (local domain failure).
    InvalidHeight,
    /// BIP113 is active at `height`, but caller omitted confirmed `parent_mtp` (operational).
    MissingParentMtp,
}

/// Caller-supplied BIP68 context for a single non-coinbase transaction input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelativeLockInput {
    /// Transaction input `nSequence`.
    pub sequence: u32,
    /// Confirmed block height of the spent output (`1..=H`).
    pub coin_height: u32,
    /// Confirmed ancestor MTP at `max(coin_height - 1, 0)` on the candidate branch.
    pub coin_prev_mtp: u32,
}

/// Effective BIP68 minimum height and time lock values (last invalid height/time).
///
/// `-1` (`SEQUENCE_LOCK_UNSET`) represents no constraint so any non-negative height or MTP passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceLocks {
    /// Last invalid candidate block height, or `-1` if unconstrained.
    pub min_height: i64,
    /// Last invalid parent block MTP, or `-1` if unconstrained.
    pub min_time: i64,
}

impl SequenceLocks {
    /// Unconstrained BIP68 lock pair using the `-1` negative sentinel for both bounds.
    pub const UNCONSTRAINED: Self = Self {
        min_height: SEQUENCE_LOCK_UNSET,
        min_time: SEQUENCE_LOCK_UNSET,
    };
}

/// Returns the pinned BIP68/BIP113 activation height for `deployment`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == match deployment {
            LockDeployment::Mainnet => 419_328u32,
            LockDeployment::Regtest => 1u32,
        }
))]
pub fn csv_activation_height(deployment: LockDeployment) -> u32 {
    match deployment {
        LockDeployment::Mainnet => 419_328u32,
        LockDeployment::Regtest => 1u32,
    }
}

/// Selects the BIP113 `nLockTime` time cutoff (`block_time` pre-CSV, `parent_mtp` at/after CSV).
///
/// Validates `height` in `1..=MAX_LOCK_HEIGHT` before checking activation or `parent_mtp`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (height == 0u32 || height > 2_147_483_647u32) ==> (
            result == Err(LockCutoffError::InvalidHeight)
        ),
        (height >= 1u32
            && height <= 2_147_483_647u32
            && height < match deployment {
                LockDeployment::Mainnet => 419_328u32,
                LockDeployment::Regtest => 1u32,
            }) ==> (
            result == Ok(block_time)
        ),
        (height >= 1u32
            && height <= 2_147_483_647u32
            && height >= match deployment {
                LockDeployment::Mainnet => 419_328u32,
                LockDeployment::Regtest => 1u32,
            }) ==> (match parent_mtp {
                Some(mtp) => result == Ok(mtp),
                None => result == Err(LockCutoffError::MissingParentMtp),
            }),
))]
pub fn select_locktime_cutoff(
    deployment: LockDeployment,
    height: u32,
    block_time: u32,
    parent_mtp: Option<u32>,
) -> Result<u32, LockCutoffError> {
    if height == 0u32 || height > 2_147_483_647u32 {
        return Err(LockCutoffError::InvalidHeight);
    }
    let activation = csv_activation_height(deployment);
    if height < activation {
        Ok(block_time)
    } else {
        match parent_mtp {
            Some(mtp) => Ok(mtp),
            None => Err(LockCutoffError::MissingParentMtp),
        }
    }
}

/// Evaluates whether `lock_time` alone is satisfied by `height` or `cutoff` (Core `IsFinalTx`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            lock_time == 0u32
            || (lock_time < 500_000_000u32 && lock_time < height)
            || (lock_time >= 500_000_000u32 && lock_time < cutoff)
        )
))]
pub fn is_absolute_locktime_satisfied(lock_time: u32, height: u32, cutoff: u32) -> bool {
    if lock_time == 0u32 {
        true
    } else if lock_time < 500_000_000u32 {
        lock_time < height
    } else {
        lock_time < cutoff
    }
}

/// Returns `true` if `sequence` equals `SEQUENCE_FINAL` (`0xffff_ffff`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (sequence == 0xffff_ffffu32)
))]
pub fn is_sequence_final(sequence: u32) -> bool {
    sequence == 0xffff_ffffu32
}

/// Evaluates transaction finality (`IsFinalTx`) with domain checks preceding consensus checks.
///
/// Returns `Ok(true)` when final, `Ok(false)` when non-final, or `Err` on invalid domain/limits.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == if height == 0 || height > 2_147_483_647u32 {
            Err(LockDomainError::InvalidHeight)
        } else if sequences@.len() == 0 || sequences@.len() > 100_000 {
            Err(LockDomainError::InvalidInputCount)
        } else {
            Ok(lock_time == 0 ||
                (if lock_time < 500_000_000u32 { lock_time < height } else { lock_time < cutoff }) ||
                (forall|i:int| 0 <= i < sequences@.len() ==> #[trigger] sequences@[i] == 0xffff_ffffu32))
        },
))]
pub fn is_final_tx(
    lock_time: u32,
    height: u32,
    cutoff: u32,
    sequences: &[u32],
) -> Result<bool, LockDomainError> {
    if height == 0 || height > MAX_LOCK_HEIGHT {
        return Err(LockDomainError::InvalidHeight);
    }
    if sequences.is_empty() || sequences.len() > MAX_FINAL_INPUTS {
        return Err(LockDomainError::InvalidInputCount);
    }
    if is_absolute_locktime_satisfied(lock_time, height, cutoff) {
        return Ok(true);
    }
    let mut idx: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 < height <= 2_147_483_647u32,
            1 <= sequences@.len() <= 100_000,
            lock_time > 0,
            if lock_time < 500_000_000u32 { lock_time >= height } else { lock_time >= cutoff },
            idx <= sequences@.len(),
            forall|i:int| 0 <= i < idx ==> #[trigger] sequences@[i] == 0xffff_ffffu32,
        decreases sequences@.len() - idx,
    ))]
    while idx < sequences.len() {
        if !is_sequence_final(sequences[idx]) {
            return Ok(false);
        }
        idx += 1;
    }
    Ok(true)
}

/// Returns `true` when BIP68 relative locktimes are enforced for `height` and unsigned `tx_version`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            height >= match deployment {
                LockDeployment::Mainnet => 419_328u32,
                LockDeployment::Regtest => 1u32,
            }
            && tx_version >= 2u32
        )
))]
pub fn is_bip68_enforced(deployment: LockDeployment, height: u32, tx_version: u32) -> bool {
    height >= csv_activation_height(deployment) && tx_version >= 2u32
}

/// Returns `true` when BIP68 disable flag (bit 31) is set on `sequence`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> ((sequence & 0x8000_0000u32) != 0u32)
))]
pub fn is_relative_lock_disabled(sequence: u32) -> bool {
    (sequence & 0x8000_0000u32) != 0u32
}

/// Returns `true` when BIP68 time-lock type flag (bit 22) is set on `sequence`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> ((sequence & 0x0040_0000u32) != 0u32)
))]
pub fn is_relative_lock_time_based(sequence: u32) -> bool {
    (sequence & 0x0040_0000u32) != 0u32
}

/// Folds a single BIP68 input into running height and time minima.
///
/// Disabled inputs leave `current` unchanged; unassigned bits (`16..=21`, `23..=30`) are ignored.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.min_height >= current.min_height,
        result.min_time >= current.min_time,
        ((input.sequence & 0x8000_0000u32) != 0u32) ==> (
            result.min_height == current.min_height
            && result.min_time == current.min_time
        ),
        ((input.sequence & 0x8000_0000u32) == 0u32
            && (input.sequence & 0x0040_0000u32) != 0u32) ==> (
            result.min_height == current.min_height
            && result.min_time as int == if (input.coin_prev_mtp as int)
                + ((input.sequence & 0x0000_ffffu32) as int) * 512
                - 1
                > current.min_time as int
            {
                (input.coin_prev_mtp as int)
                    + ((input.sequence & 0x0000_ffffu32) as int) * 512
                    - 1
            } else {
                current.min_time as int
            }
        ),
        ((input.sequence & 0x8000_0000u32) == 0u32
            && (input.sequence & 0x0040_0000u32) == 0u32) ==> (
            result.min_time == current.min_time
            && result.min_height as int == if (input.coin_height as int)
                + ((input.sequence & 0x0000_ffffu32) as int)
                - 1
                > current.min_height as int
            {
                (input.coin_height as int)
                    + ((input.sequence & 0x0000_ffffu32) as int)
                    - 1
            } else {
                current.min_height as int
            }
        ),
))]
pub fn accumulate_sequence_lock(current: SequenceLocks, input: RelativeLockInput) -> SequenceLocks {
    if is_relative_lock_disabled(input.sequence) {
        return current;
    }
    let masked: i64 = (input.sequence & 0x0000_ffffu32) as i64;
    if is_relative_lock_time_based(input.sequence) {
        let lock_time: i64 = ((input.coin_prev_mtp as i64) + (masked * 512i64)) - 1i64;
        let min_time = if lock_time > current.min_time {
            lock_time
        } else {
            current.min_time
        };
        SequenceLocks {
            min_height: current.min_height,
            min_time,
        }
    } else {
        let lock_height: i64 = ((input.coin_height as i64) + masked) - 1i64;
        let min_height = if lock_height > current.min_height {
            lock_height
        } else {
            current.min_height
        };
        SequenceLocks {
            min_height,
            min_time: current.min_time,
        }
    }
}

/// Evaluates calculated BIP68 minima against candidate `height` and confirmed `parent_mtp`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            locks.min_height < (height as i64)
            && locks.min_time < (parent_mtp as i64)
        )
))]
pub fn evaluate_sequence_locks(locks: SequenceLocks, height: u32, parent_mtp: u32) -> bool {
    locks.min_height < (height as i64) && locks.min_time < (parent_mtp as i64)
}

/// Calculates effective BIP68 height/time minima without mutating caller inputs.
///
/// Validates `height`, input count, and every `coin_height` in `1..=height` before
/// activation, transaction version, or disable-bit short-circuits.
pub fn calculate_sequence_locks(
    deployment: LockDeployment,
    height: u32,
    tx_version: u32,
    inputs: &[RelativeLockInput],
) -> Result<SequenceLocks, LockDomainError> {
    if height == 0 || height > MAX_BIP68_HEIGHT {
        return Err(LockDomainError::InvalidHeight);
    }
    if inputs.is_empty() || inputs.len() > MAX_BIP68_INPUTS {
        return Err(LockDomainError::InvalidInputCount);
    }

    let mut check_idx: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(invariant check_idx <= inputs@.len(), decreases inputs@.len() - check_idx,))]
    while check_idx < inputs.len() {
        let coin_height = inputs[check_idx].coin_height;
        if coin_height == 0 || coin_height > height {
            return Err(LockDomainError::InvalidCoinHeight);
        }
        check_idx += 1;
    }

    if !is_bip68_enforced(deployment, height, tx_version) {
        return Ok(SequenceLocks::UNCONSTRAINED);
    }

    let mut locks = SequenceLocks::UNCONSTRAINED;
    let mut idx: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(invariant idx <= inputs@.len(), decreases inputs@.len() - idx,))]
    while idx < inputs.len() {
        locks = accumulate_sequence_lock(locks, inputs[idx]);
        idx += 1;
    }
    Ok(locks)
}

/// Calculates and evaluates BIP68 relative locktimes for a non-coinbase transaction.
pub fn check_sequence_locks(
    deployment: LockDeployment,
    height: u32,
    parent_mtp: u32,
    tx_version: u32,
    inputs: &[RelativeLockInput],
) -> Result<bool, LockDomainError> {
    match calculate_sequence_locks(deployment, height, tx_version, inputs) {
        Ok(locks) => Ok(evaluate_sequence_locks(locks, height, parent_mtp)),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_pinned_core_v31_values() {
        assert_eq!(MAX_BIP68_HEIGHT, MAX_LOCK_HEIGHT - SEQUENCE_LOCKTIME_MASK);
        assert_eq!(1u32 << SEQUENCE_LOCKTIME_GRANULARITY, 512);
        assert_eq!(
            csv_activation_height(LockDeployment::Mainnet),
            MAINNET_CSV_HEIGHT
        );
        assert_eq!(
            csv_activation_height(LockDeployment::Regtest),
            REGTEST_CSV_HEIGHT
        );
        assert_eq!(SequenceLocks::UNCONSTRAINED.min_height, -1);
        assert_eq!(SequenceLocks::UNCONSTRAINED.min_time, -1);
    }

    #[test]
    fn bip113_cutoff_activation_and_precedence_vectors() {
        // Mainnet pre-CSV selects block_time regardless of parent_mtp presence.
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Mainnet, 419_327, 1_467_000_000, None),
            Ok(1_467_000_000)
        );
        assert_eq!(
            select_locktime_cutoff(
                LockDeployment::Mainnet,
                419_327,
                1_467_000_000,
                Some(1_466_999_000)
            ),
            Ok(1_467_000_000)
        );

        // Mainnet at-CSV requires parent_mtp.
        assert_eq!(
            select_locktime_cutoff(
                LockDeployment::Mainnet,
                419_328,
                1_467_000_000,
                Some(1_466_999_000)
            ),
            Ok(1_466_999_000)
        );
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Mainnet, 419_328, 1_467_000_000, None),
            Err(LockCutoffError::MissingParentMtp)
        );

        // Default regtest activates at height 1.
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Regtest, 1, 100, Some(50)),
            Ok(50)
        );
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Regtest, 1, 100, None),
            Err(LockCutoffError::MissingParentMtp)
        );

        // Domain errors precede MissingParentMtp.
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Regtest, 0, 100, None),
            Err(LockCutoffError::InvalidHeight)
        );
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Mainnet, MAX_LOCK_HEIGHT, 0, Some(u32::MAX)),
            Ok(u32::MAX)
        );
        assert_eq!(
            select_locktime_cutoff(LockDeployment::Mainnet, MAX_LOCK_HEIGHT + 1, 0, None),
            Err(LockCutoffError::InvalidHeight)
        );
    }

    #[test]
    fn absolute_locktime_finality_boundary_vectors() {
        // Zero locktime is always final (for valid domain).
        assert_eq!(is_final_tx(0, 1, 0, &[0]), Ok(true));

        // Strict threshold split at 500_000_000.
        assert_eq!(
            is_final_tx(LOCKTIME_THRESHOLD - 1, LOCKTIME_THRESHOLD, 0, &[0]),
            Ok(true)
        );
        assert_eq!(
            is_final_tx(
                LOCKTIME_THRESHOLD - 1,
                LOCKTIME_THRESHOLD - 1,
                u32::MAX,
                &[0]
            ),
            Ok(false)
        );
        assert_eq!(
            is_final_tx(LOCKTIME_THRESHOLD, 1, LOCKTIME_THRESHOLD + 1, &[0]),
            Ok(true)
        );
        assert_eq!(
            is_final_tx(
                LOCKTIME_THRESHOLD,
                1_000_000_000,
                LOCKTIME_THRESHOLD,
                &[SEQUENCE_FINAL, SEQUENCE_FINAL - 1]
            ),
            Ok(false)
        );

        // All-final sequences bypass any unsatisfied locktime including u32::MAX.
        assert_eq!(
            is_final_tx(u32::MAX, 1, 0, &[SEQUENCE_FINAL, SEQUENCE_FINAL]),
            Ok(true)
        );

        // Domain failures precede lock_time == 0 bypass.
        assert_eq!(
            is_final_tx(0, 0, 0, &[SEQUENCE_FINAL]),
            Err(LockDomainError::InvalidHeight)
        );
        assert_eq!(
            is_final_tx(0, MAX_LOCK_HEIGHT + 1, 0, &[SEQUENCE_FINAL]),
            Err(LockDomainError::InvalidHeight)
        );
        assert_eq!(
            is_final_tx(0, 1, 0, &[]),
            Err(LockDomainError::InvalidInputCount)
        );

        static OVER_FINAL_LIMIT: [u32; MAX_FINAL_INPUTS + 1] =
            [SEQUENCE_FINAL; MAX_FINAL_INPUTS + 1];
        assert_eq!(
            is_final_tx(0, 1, 0, &OVER_FINAL_LIMIT),
            Err(LockDomainError::InvalidInputCount)
        );
    }

    #[test]
    fn bip68_height_and_time_boundary_vectors() {
        // Negative sentinel passes even at zero height and zero parent MTP.
        assert!(evaluate_sequence_locks(SequenceLocks::UNCONSTRAINED, 0, 0));

        // TASK-TX-68 elapsed vs one-block-early examples.
        let elapsed = [RelativeLockInput {
            sequence: 0x0000_000a,
            coin_height: 419_318,
            coin_prev_mtp: 1_466_990_000,
        }];
        let locks = calculate_sequence_locks(
            LockDeployment::Mainnet,
            419_328,
            BIP68_MIN_VERSION,
            &elapsed,
        )
        .expect("valid domain");
        assert_eq!(
            locks,
            SequenceLocks {
                min_height: 419_327,
                min_time: SEQUENCE_LOCK_UNSET,
            }
        );
        assert!(evaluate_sequence_locks(locks, 419_328, 1_467_000_000));
        assert_eq!(
            check_sequence_locks(
                LockDeployment::Mainnet,
                419_328,
                1_467_000_000,
                BIP68_MIN_VERSION,
                &elapsed
            ),
            Ok(true)
        );

        let one_early = [RelativeLockInput {
            sequence: 0x0000_000a,
            coin_height: 419_319,
            coin_prev_mtp: 1_466_990_000,
        }];
        assert_eq!(
            check_sequence_locks(
                LockDeployment::Mainnet,
                419_328,
                1_467_000_000,
                BIP68_MIN_VERSION,
                &one_early
            ),
            Ok(false)
        );

        // 512-second time boundary: elapsed vs 1 second early.
        let time_input = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_TYPE_FLAG | 1,
            coin_height: 419_320,
            coin_prev_mtp: 1_000_000,
        }];
        let time_locks = calculate_sequence_locks(
            LockDeployment::Mainnet,
            419_328,
            BIP68_MIN_VERSION,
            &time_input,
        )
        .expect("valid domain");
        assert_eq!(
            time_locks,
            SequenceLocks {
                min_height: SEQUENCE_LOCK_UNSET,
                min_time: 1_000_511,
            }
        );
        assert!(evaluate_sequence_locks(time_locks, 419_328, 1_000_512));
        assert!(!evaluate_sequence_locks(time_locks, 419_328, 1_000_511));

        // Zero locks at coin_height == H and coin_height == 1 (ancestor 0 MTP = 0).
        let zero_height = [RelativeLockInput {
            sequence: 0,
            coin_height: 419_328,
            coin_prev_mtp: 0,
        }];
        assert_eq!(
            check_sequence_locks(LockDeployment::Mainnet, 419_328, 0, 2, &zero_height),
            Ok(true)
        );
        let one_height_same_block = [RelativeLockInput {
            sequence: 1,
            coin_height: 1,
            coin_prev_mtp: 0,
        }];
        assert_eq!(
            check_sequence_locks(LockDeployment::Regtest, 1, 0, 2, &one_height_same_block),
            Ok(false)
        );
        let zero_time_genesis_ancestor = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_TYPE_FLAG,
            coin_height: 1,
            coin_prev_mtp: 0,
        }];
        assert_eq!(
            check_sequence_locks(
                LockDeployment::Regtest,
                1,
                0,
                2,
                &zero_time_genesis_ancestor
            ),
            Ok(true)
        );
    }

    #[test]
    fn bip68_activation_version_flags_and_aggregation_vectors() {
        let unmet = [RelativeLockInput {
            sequence: 5,
            coin_height: 419_327,
            coin_prev_mtp: 1_000,
        }];
        // Mainnet pre-activation does not enforce.
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_327, 2, &unmet),
            Ok(SequenceLocks::UNCONSTRAINED)
        );
        // Unsigned version < 2 does not enforce; version >= 0x8000_0000 enforces.
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_328, 1, &unmet),
            Ok(SequenceLocks::UNCONSTRAINED)
        );
        assert_eq!(
            check_sequence_locks(LockDeployment::Mainnet, 419_328, 1_000, 0x8000_0000, &unmet),
            Ok(false)
        );

        // Disable flag skips input even if type flag and mask bits are set.
        let disabled = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_DISABLE_FLAG | SEQUENCE_LOCKTIME_TYPE_FLAG | 0xffff,
            coin_height: 419_328,
            coin_prev_mtp: u32::MAX,
        }];
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_328, 2, &disabled),
            Ok(SequenceLocks::UNCONSTRAINED)
        );

        // Unassigned bits (16..=21, 23..=30) are ignored; multi-input maxima combine.
        let mixed = [
            RelativeLockInput {
                sequence: 0x7fbf_0000 | 3,
                coin_height: 419_320,
                coin_prev_mtp: 500,
            },
            RelativeLockInput {
                sequence: SEQUENCE_LOCKTIME_TYPE_FLAG | 0x7fbf_0000 | 2,
                coin_height: 419_320,
                coin_prev_mtp: 1_000,
            },
            RelativeLockInput {
                sequence: SEQUENCE_LOCKTIME_DISABLE_FLAG | 0xffff,
                coin_height: 419_328,
                coin_prev_mtp: 9_999_999,
            },
            RelativeLockInput {
                sequence: 10,
                coin_height: 419_318,
                coin_prev_mtp: 100,
            },
        ];
        let locks =
            calculate_sequence_locks(LockDeployment::Mainnet, 419_328, 2, &mixed).expect("valid");
        assert_eq!(
            locks,
            SequenceLocks {
                min_height: 419_327,
                min_time: 2_023,
            }
        );
        assert!(evaluate_sequence_locks(locks, 419_328, 2_024));
        assert!(!evaluate_sequence_locks(locks, 419_328, 2_023));
        assert!(!evaluate_sequence_locks(locks, 419_327, 2_024));
    }

    #[test]
    fn bip68_domain_safe_stop_and_precedence_vectors() {
        // Safe-stop upper height bound succeeds without overflow; +1 fails.
        let max_height_input = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_MASK,
            coin_height: MAX_BIP68_HEIGHT,
            coin_prev_mtp: 0,
        }];
        let locks = calculate_sequence_locks(
            LockDeployment::Mainnet,
            MAX_BIP68_HEIGHT,
            2,
            &max_height_input,
        )
        .expect("max safe height");
        assert_eq!(locks.min_height, 2_147_483_646);
        assert!(!evaluate_sequence_locks(locks, MAX_BIP68_HEIGHT, 0));

        // Max u32 MTP + max time lock fits in i64 without overflow.
        let max_time_input = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_TYPE_FLAG | SEQUENCE_LOCKTIME_MASK,
            coin_height: 1,
            coin_prev_mtp: u32::MAX,
        }];
        let time_locks =
            calculate_sequence_locks(LockDeployment::Regtest, 1, 2, &max_time_input).expect("ok");
        assert_eq!(
            time_locks.min_time,
            (u32::MAX as i64) + (65_535i64 * 512) - 1
        );
        assert!(!evaluate_sequence_locks(time_locks, 1, u32::MAX));

        // Safe-stop and zero height errors precede version/activation/disable short-circuits.
        let disabled_ok_coin = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_DISABLE_FLAG,
            coin_height: 1,
            coin_prev_mtp: 0,
        }];
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 0, 1, &disabled_ok_coin),
            Err(LockDomainError::InvalidHeight)
        );
        assert_eq!(
            calculate_sequence_locks(
                LockDeployment::Mainnet,
                MAX_BIP68_HEIGHT + 1,
                1,
                &disabled_ok_coin
            ),
            Err(LockDomainError::InvalidHeight)
        );

        // coin_height domain checks precede activation, version, and disable-bit checks.
        let bad_zero_coin = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_DISABLE_FLAG,
            coin_height: 0,
            coin_prev_mtp: 0,
        }];
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_327, 1, &bad_zero_coin),
            Err(LockDomainError::InvalidCoinHeight)
        );
        let bad_future_coin = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_DISABLE_FLAG,
            coin_height: 419_328,
            coin_prev_mtp: 0,
        }];
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_327, 1, &bad_future_coin),
            Err(LockDomainError::InvalidCoinHeight)
        );

        // Input count limits.
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_328, 2, &[]),
            Err(LockDomainError::InvalidInputCount)
        );
        static OVER_BIP68_LIMIT: [RelativeLockInput; MAX_BIP68_INPUTS + 1] = [RelativeLockInput {
            sequence: SEQUENCE_LOCKTIME_DISABLE_FLAG,
            coin_height: 1,
            coin_prev_mtp: 0,
        };
            MAX_BIP68_INPUTS + 1];
        assert_eq!(
            calculate_sequence_locks(LockDeployment::Mainnet, 419_328, 1, &OVER_BIP68_LIMIT),
            Err(LockDomainError::InvalidInputCount)
        );
    }
}
