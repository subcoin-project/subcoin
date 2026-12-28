#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const CAP: usize = 536_870_912;

/// Overlapping bytes in a partial message count toward its existing reservation.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures ok <==> (
        outside as int + owned as int <= 536870912
        && outside as int + unread as int + chunk as int <= 536870912
    )
))]
pub fn can_read(outside: usize, owned: usize, unread: usize, chunk: usize) -> bool {
    if outside > CAP {
        return false;
    }
    let available = CAP - outside;
    owned <= available && unread <= available && chunk <= available - unread
}

/// Use the depth of a locally checked header chain. Unknown depth needs a full peer.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures ok <==> (witness && (full || (limited && !ibd &&
        match tip {Some(h)=>height<=h && (h as int - height as int) < 144, None=>false})))
))]
pub fn eligible(
    witness: bool,
    full: bool,
    limited: bool,
    ibd: bool,
    tip: Option<u32>,
    height: u32,
) -> bool {
    witness
        && (full
            || (limited
                && !ibd
                && match tip {
                    Some(h) => height <= h && h - height < 144,
                    None => false,
                }))
}
