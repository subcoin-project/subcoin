//! Checked Bitcoin Script stack-size limit and `OP_PICK`/`OP_ROLL` index calculation (`no_std`).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Maximum combined number of items on the main stack and altstack (Core v31.0).
pub const MAX_STACK_SIZE: usize = 1000;

/// Returns `true` iff the mathematical sum `main + alt` does not exceed [`MAX_STACK_SIZE`].
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> main as int + alt as int <= MAX_STACK_SIZE as int,
        result <==> main as int + alt as int <= 1000,
))]
pub fn within_limit(main: usize, alt: usize) -> bool {
    main <= MAX_STACK_SIZE && alt <= MAX_STACK_SIZE - main
}

/// Converts a `PICK`/`ROLL` `depth` operand into a stack vector index when `len` already
/// excludes the depth operand itself, returning `Some(len - 1 - depth)` iff `0 <= depth < len`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(idx) =>
                0 <= depth as int
                && (depth as int) < len as int
                && idx < len
                && idx as int == len as int - 1 - depth as int,
            None => (depth as int) < 0 || depth as int >= len as int,
        },
))]
pub fn pick_index(len: usize, depth: i64) -> Option<usize> {
    if depth < 0 {
        return None;
    }
    let d_u64 = depth as u64;
    if d_u64 >= len as u64 {
        return None;
    }
    let d = d_u64 as usize;
    Some(len - 1 - d)
}
