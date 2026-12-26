#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            a@[3] > b@[3]
            || (a@[3] == b@[3] && a@[2] > b@[2])
            || (a@[3] == b@[3] && a@[2] == b@[2] && a@[1] > b@[1])
            || (a@[3] == b@[3] && a@[2] == b@[2] && a@[1] == b@[1] && a@[0] > b@[0])
        )
))]
pub fn greater(a: [u64; 4], b: [u64; 4]) -> bool {
    if a[3] != b[3] {
        a[3] > b[3]
    } else if a[2] != b[2] {
        a[2] > b[2]
    } else if a[1] != b[1] {
        a[1] > b[1]
    } else {
        a[0] > b[0]
    }
}
