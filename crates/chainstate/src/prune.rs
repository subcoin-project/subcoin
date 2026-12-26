#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::retention::{PruneError, may_prune, oldest_required};

pub(crate) const MAX_BATCH: u32 = 16;

/// Inclusive heights proposed for one pruning transaction.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct Window {
    pub first: u32,
    pub last: u32,
}

/// The caller holds exclusive authority and combines protection bits across the batch.
/// A zero floor means no deletions. A positive floor names the last deleted block.
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    ensures
        res == (if floor != 0 && (floor as int) + 288 > tip as int {
            Err(PruneError::InvalidHeight)
        } else if (mask & 0xF0u8) != 0u8 {
            Err(PruneError::InvalidMask)
        } else if !permitted {
            Err(PruneError::MissingPermit)
        } else if mask != 0u8 || (floor as int) + 289 > tip as int {
            Ok(None)
        } else {
            Ok(Some(Window {
                first: (floor + 1) as u32,
                last: (if floor + 16 < tip - 288 { floor + 16 } else { tip - 288 }) as u32,
            }))
        }),
        (match res { Ok(Some(_)) => true, _ => false }) <==>
            (permitted && mask == 0u8 && (floor as int) + 289 <= tip as int),
        match res {
            Ok(Some(w)) => w.first == floor + 1 && 1 <= w.first <= w.last
                && floor < w.last <= floor + 16 && w.last + 288 <= tip
                && (w.last == floor + 16 || w.last + 288 == tip),
            _ => true,
        },
))]
pub fn plan(tip: u32, floor: u32, mask: u8, permitted: bool) -> Result<Option<Window>, PruneError> {
    #[cfg(verus_keep_ghost)]
    proof! { assert((mask == 0u8) ==> ((mask & 0xF0u8) == 0u8)) by(bit_vector); }

    let oldest = oldest_required(tip);
    if floor != 0 && floor >= oldest {
        return Err(PruneError::InvalidHeight);
    }
    match may_prune(tip, floor, mask, permitted) {
        Err(err) => return Err(err),
        Ok(false) => return Ok(None),
        Ok(true) => {}
    }
    // Eligibility of the floor leaves at least 288 heights of arithmetic headroom.
    let first = floor + 1;
    if first >= oldest {
        return Ok(None);
    }
    let cap = floor + MAX_BATCH;
    let last = if cap < oldest { cap } else { oldest - 1 };
    Ok(Some(Window { first, last }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progresses_by_maximal_batches_and_stops_before_retained_blocks() {
        for tip in [0, 287, 288] {
            assert_eq!(plan(tip, 0, 0, true), Ok(None));
        }
        assert_eq!(
            plan(289, 0, 0, true),
            Ok(Some(Window { first: 1, last: 1 }))
        );
        let mut floor = 0;
        for (first, last) in [(1, 16), (17, 32), (33, 37)] {
            let window = plan(325, floor, 0, true).unwrap().unwrap();
            assert_eq!(window, Window { first, last });
            for height in first..=last {
                assert_eq!(may_prune(325, height, 0, true), Ok(true));
            }
            floor = window.last;
        }
        assert_eq!(plan(325, floor, 0, true), Ok(None));
        assert_eq!(oldest_required(325), floor + 1);
    }

    #[test]
    fn inconsistent_floor_precedes_mask_and_permit() {
        for mask in 0..=u8::MAX {
            for permitted in [false, true] {
                assert_eq!(
                    plan(303, 16, mask, permitted),
                    Err(PruneError::InvalidHeight)
                );
                let expected = if mask > 15 {
                    Err(PruneError::InvalidMask)
                } else if !permitted {
                    Err(PruneError::MissingPermit)
                } else if mask == 0 {
                    Ok(Some(Window { first: 1, last: 16 }))
                } else {
                    Ok(None)
                };
                assert_eq!(plan(304, 0, mask, permitted), expected);
            }
        }
        assert_eq!(plan(0, 0, 16, false), Err(PruneError::InvalidMask));
        assert_eq!(plan(288, 0, 0, false), Err(PruneError::MissingPermit));
    }

    #[test]
    fn maximum_height_and_floor_do_not_wrap() {
        let n = u32::MAX;
        assert_eq!(plan(n, n, 0, true), Err(PruneError::InvalidHeight));
        assert_eq!(plan(n - 1, n, 0, true), Err(PruneError::InvalidHeight));
        assert_eq!(plan(n, n - 287, 0, true), Err(PruneError::InvalidHeight));
        assert_eq!(plan(n, n - 288, 0, true), Ok(None));
        for (distance, count) in [(289, 1), (303, 15), (304, 16), (305, 16)] {
            let floor = n - distance;
            let window = plan(n, floor, 0, true).unwrap().unwrap();
            assert_eq!(window.first, floor + 1);
            assert_eq!(window.last, floor + count);
            assert!(window.last < oldest_required(n));
        }
    }
}
