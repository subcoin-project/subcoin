#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub struct Slot {
    pub present: bool,
    pub amount: u64,
    pub birth: u32,
    pub coinbase: bool,
}

pub struct Frame {
    pub spend: u32,
    pub slots: [Slot; 2],
    pub count: u8,
    pub first: u8,
    pub second: u8,
    pub total: u64,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn valid(f: &Frame) -> bool {
    ((f.count == 1 && f.second == 255) || (f.count == 2 && f.second <= 1))
        && f.first <= 1
        && f.slots@[0].amount as int <= 2_100_000_000_000_000
        && f.slots@[0].birth as int <= f.spend as int
        && (!f.slots@[0].present ==> (f.slots@[0].amount == 0 && f.slots@[0].birth == 0 && !f.slots@[0].coinbase))
        && f.slots@[1].amount as int <= 2_100_000_000_000_000
        && f.slots@[1].birth as int <= f.spend as int
        && (!f.slots@[1].present ==> (f.slots@[1].amount == 0 && f.slots@[1].birth == 0 && !f.slots@[1].coinbase))
}

}
