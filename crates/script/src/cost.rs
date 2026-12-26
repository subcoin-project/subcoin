//! Verified Bitcoin Script sigop cost accounting (`no_std`, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const MAX_BLOCK_SIGOPS_COST: u64 = 80_000;
pub const WITNESS_SCALE_FACTOR: u64 = 4;
pub const MAX_PUBKEYS_PER_MULTISIG: u64 = 20;

/// Failure charging sigop cost against the Core v31.0 block limit (`80_000`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostError {
    Overflow,
    BlockLimitExceeded,
}

/// Charges `count` sigops (scaled by `4` when `scale` is `true`) onto `used`.
///
/// Checks `u64` overflow before the `80_000` block sigop cost bound, matching `sigops.rs`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        ({
            let total: int = used as int + (if scale { count as int * 4 } else { count as int });
            match result {
                Ok(next) => total <= 80_000 && next as int == total,
                Err(CostError::Overflow) => total > u64::MAX as int,
                Err(CostError::BlockLimitExceeded) => 80_000 < total && total <= u64::MAX as int,
            }
        }),
))]
pub fn charge(used: u64, count: u64, scale: bool) -> Result<u64, CostError> {
    let weighted = if scale {
        if count > u64::MAX / WITNESS_SCALE_FACTOR {
            return Err(CostError::Overflow);
        }
        count * WITNESS_SCALE_FACTOR
    } else {
        count
    };
    if weighted > u64::MAX - used {
        return Err(CostError::Overflow);
    }
    let next = used + weighted;
    if next > MAX_BLOCK_SIGOPS_COST {
        return Err(CostError::BlockLimitExceeded);
    }
    Ok(next)
}

/// Returns the sigop count contribution of an encountered `OP_CHECKMULTISIG(VERIFY)`.
///
/// When `accurate` is `true` and `prev_opcode` is `OP_1..=OP_16` (`0x51..=0x60`), returns
/// `prev_opcode - 0x50` (`1..=16`); otherwise returns `20`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == if accurate && 0x51u8 <= prev_opcode && prev_opcode <= 0x60u8 {
            prev_opcode as int - 0x50
        } else {
            20
        },
        1 <= result as int && result as int <= 20,
))]
pub fn multisig_sigops(prev_opcode: u8, accurate: bool) -> u64 {
    if accurate && matches!(prev_opcode, 0x51..=0x60) {
        (prev_opcode - 0x50) as u64
    } else {
        MAX_PUBKEYS_PER_MULTISIG
    }
}
