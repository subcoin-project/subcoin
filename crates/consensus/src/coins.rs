#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use crate::tx::mature;
use crate::types::Frame;

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn selected(f: &Frame, key: u8) -> bool {
    key <= 1
        && ((f.count == 1 && f.first == key)
            || (f.count == 2 && (f.first == key || f.second == key)))
}

pub open spec fn sum(f: &Frame) -> int {
    (if selected(f, 0) { f.slots[0].amount as int } else { 0 })
        + (if selected(f, 1) { f.slots[1].amount as int } else { 0 })
}

pub open spec fn status(f: &Frame) -> int {
    if !crate::types::valid(f) {
        1
    } else if f.count == 2 && f.first == f.second {
        2
    } else if f.total as int > 2_100_000_000_000_000 {
        3
    } else if (selected(f, 0) && !f.slots[0].present)
        || (selected(f, 1) && !f.slots[1].present)
    {
        4
    } else if (selected(f, 0) && f.slots[0].coinbase
            && (f.spend as int) < f.slots[0].birth as int + 100)
        || (selected(f, 1) && f.slots[1].coinbase
            && (f.spend as int) < f.slots[1].birth as int + 100)
    {
        5
    } else if sum(f) > 2_100_000_000_000_000 {
        6
    } else if f.total as int > sum(f) {
        7
    } else {
        0
    }
}

pub open spec fn fee(f: &Frame) -> int {
    if status(f) == 0 {
        sum(f) - f.total as int
    } else {
        0
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        crate::types::valid(f),
    ensures
        result.0 as int == status(f),
        result.1 as int == fee(f),
        status(f) == 0 ==> result.1 as int == sum(f) - f.total as int,
        status(f) != 0 ==> result.1 == 0,
))]
pub fn spend(f: &Frame) -> (u8, u64) {
    let sel0 = f.first == 0 || (f.count == 2 && f.second == 0);
    let sel1 = f.first == 1 || (f.count == 2 && f.second == 1);
    let mat0 = mature(f.slots[0].coinbase, f.slots[0].birth, f.spend);
    let mat1 = mature(f.slots[1].coinbase, f.slots[1].birth, f.spend);
    let in0 = if sel0 { f.slots[0].amount } else { 0 };
    let in1 = if sel1 { f.slots[1].amount } else { 0 };
    let total_in = in0 + in1;

    if f.count == 2 && f.first == f.second {
        (2, 0)
    } else if f.total > 2_100_000_000_000_000 {
        (3, 0)
    } else if (sel0 && !f.slots[0].present) || (sel1 && !f.slots[1].present) {
        (4, 0)
    } else if (sel0 && !mat0) || (sel1 && !mat1) {
        (5, 0)
    } else if total_in > 2_100_000_000_000_000 {
        (6, 0)
    } else if f.total > total_in {
        (7, 0)
    } else {
        (0, total_in - f.total)
    }
}
