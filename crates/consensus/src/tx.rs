#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            spend as int >= birth as int
            && (!coinbase || spend as int >= birth as int + 100)
        )
))]
pub fn mature(coinbase: bool, birth: u32, spend: u32) -> bool {
    if spend < birth {
        false
    } else if coinbase {
        spend - birth >= 100
    } else {
        true
    }
}
