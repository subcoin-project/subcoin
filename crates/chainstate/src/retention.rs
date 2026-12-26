#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const RETAIN: u32 = 288;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum PruneError {
    InvalidHeight,
    InvalidMask,
    MissingPermit,
}

/// Local block pruning predicate (R-LOCAL-PRUNE); `permitted` comes from chainstate authority.
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    ensures
        res == (if height > tip {
            Err(PruneError::InvalidHeight)
        } else if (mask & 0xF0u8) != 0u8 {
            Err(PruneError::InvalidMask)
        } else if !permitted {
            Err(PruneError::MissingPermit)
        } else {
            Ok((tip as int - height as int) >= 288 && mask == 0u8)
        }),
        (res == Ok(true)) <==> (
            permitted && mask == 0u8
            && (height as int) < (if tip as int >= 287 { tip as int - 287 } else { 0 })
        ),
))]
pub fn may_prune(tip: u32, height: u32, mask: u8, permitted: bool) -> Result<bool, PruneError> {
    #[cfg(verus_keep_ghost)]
    proof! { assert((mask == 0u8) ==> ((mask & 0xF0u8) == 0u8)) by(bit_vector); }
    if height > tip {
        return Err(PruneError::InvalidHeight);
    }
    if (mask & 0xF0) != 0 {
        return Err(PruneError::InvalidMask);
    }
    if !permitted {
        return Err(PruneError::MissingPermit);
    }
    let distance = tip - height;
    Ok(distance >= RETAIN && mask == 0)
}

/// Earliest height in the last up to `RETAIN` blocks inclusive (`0..=tip`).
#[cfg_attr(verus_keep_ghost, verus_spec(oldest =>
    ensures
        oldest <= tip,
        oldest as int == (if tip as int >= 287 { tip as int - 287 } else { 0 }),
        (tip as int - oldest as int) + 1
            == (if tip as int + 1 < 288 { tip as int + 1 } else { 288 }),
))]
pub fn oldest_required(tip: u32) -> u32 {
    tip.saturating_sub(RETAIN - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_vectors_and_precedence() {
        assert_eq!(may_prune(288, 0, 0x00, true), Ok(true));
        assert_eq!(may_prune(287, 0, 0x00, true), Ok(false));
        assert_eq!(may_prune(0, 0, 0x00, true), Ok(false));
        for bit in [0x01, 0x02, 0x04, 0x08, 0x0F] {
            assert_eq!(may_prune(500, 100, bit, true), Ok(false));
        }
        assert_eq!(
            may_prune(500, 0, 0x00, false),
            Err(PruneError::MissingPermit)
        );
        assert_eq!(
            may_prune(287, 0, 0x01, false),
            Err(PruneError::MissingPermit)
        );
        assert_eq!(
            may_prune(10, 11, 0x10, false),
            Err(PruneError::InvalidHeight)
        );
        assert_eq!(may_prune(0, 1, 0x00, true), Err(PruneError::InvalidHeight));
        assert_eq!(
            may_prune(u32::MAX - 1, u32::MAX, 0xFF, false),
            Err(PruneError::InvalidHeight)
        );
        for bad in [0x10, 0x20, 0x40, 0x80, 0xF0, 0xFF] {
            assert_eq!(may_prune(500, 0, bad, false), Err(PruneError::InvalidMask));
            assert_eq!(may_prune(500, 0, bad, true), Err(PruneError::InvalidMask));
        }
    }

    #[test]
    fn retention_window_and_u32_max() {
        assert_eq!(oldest_required(0), 0);
        assert_eq!(oldest_required(286), 0);
        assert_eq!(oldest_required(287), 0);
        assert_eq!(oldest_required(288), 1);
        assert_eq!(oldest_required(500), 213);
        assert_eq!(oldest_required(u32::MAX), u32::MAX - 287);
        assert_eq!(may_prune(u32::MAX, u32::MAX, 0, true), Ok(false));
        assert_eq!(may_prune(u32::MAX, u32::MAX - 287, 0, true), Ok(false));
        assert_eq!(may_prune(u32::MAX, u32::MAX - 288, 0, true), Ok(true));
        assert_eq!(may_prune(u32::MAX, 0, 0, true), Ok(true));
        assert_eq!(may_prune(u32::MAX, 0, 0x08, true), Ok(false));
        assert_eq!(
            may_prune(u32::MAX, 0, 0, false),
            Err(PruneError::MissingPermit)
        );
        for tip in [0, 1, 286, 287, 288, 289, 500, u32::MAX] {
            let oldest = oldest_required(tip);
            assert_eq!(may_prune(tip, oldest, 0, true), Ok(false));
            if oldest > 0 {
                assert_eq!(may_prune(tip, oldest - 1, 0, true), Ok(true));
            }
            let count = u64::from(tip) - u64::from(oldest) + 1;
            assert_eq!(count, (u64::from(tip) + 1).min(u64::from(RETAIN)));
        }
    }
    #[test]
    fn exhaustive_mask_domain_and_precedence() {
        for mask in 0u8..=u8::MAX {
            let valid_domain = mask <= 0x0F;
            assert_eq!((mask & 0xF0) == 0, valid_domain);

            for permitted in [false, true] {
                assert_eq!(
                    may_prune(300, 301, mask, permitted),
                    Err(PruneError::InvalidHeight)
                );
            }

            if !valid_domain {
                assert_eq!(
                    may_prune(300, 12, mask, false),
                    Err(PruneError::InvalidMask)
                );
                assert_eq!(may_prune(300, 12, mask, true), Err(PruneError::InvalidMask));
                assert_eq!(may_prune(300, 13, mask, true), Err(PruneError::InvalidMask));
            } else {
                assert_eq!(
                    may_prune(300, 12, mask, false),
                    Err(PruneError::MissingPermit)
                );
                assert_eq!(may_prune(300, 12, mask, true), Ok(mask == 0));
                assert_eq!(may_prune(300, 13, mask, true), Ok(false));
            }
        }
    }
}
