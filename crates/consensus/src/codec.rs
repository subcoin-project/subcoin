#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use crate::types::valid;
use crate::types::{Frame, Slot};

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn le_u16_spec(raw: &[u8], off: int) -> int {
    raw@[off] as int + raw@[off + 1] as int * 256
}

pub open spec fn le_u32_spec(raw: &[u8], off: int) -> int {
    raw@[off] as int
        + raw@[off + 1] as int * 256
        + raw@[off + 2] as int * 65_536
        + raw@[off + 3] as int * 16_777_216
}

pub open spec fn le_u64_spec(raw: &[u8], off: int) -> int {
    raw@[off] as int
        + raw@[off + 1] as int * 256
        + raw@[off + 2] as int * 65_536
        + raw@[off + 3] as int * 16_777_216
        + raw@[off + 4] as int * 4_294_967_296
        + raw@[off + 5] as int * 1_099_511_627_776
        + raw@[off + 6] as int * 281_474_976_710_656
        + raw@[off + 7] as int * 72_057_594_037_927_936
}

pub open spec fn slot_well_formed(raw: &[u8], off: int, spend: int) -> bool {
    let presence = raw@[off];
    let amount = le_u64_spec(raw, off + 1);
    let birth = le_u32_spec(raw, off + 9);
    let coinbase = raw@[off + 13];
    (presence == 0 && amount == 0 && birth == 0 && coinbase == 0)
        || (presence == 1
            && amount <= 2_100_000_000_000_000
            && birth <= spend
            && (coinbase == 0 || coinbase == 1))
}

pub open spec fn slot_decoded(raw: &[u8], off: int) -> Slot {
    Slot {
        present: raw@[off] == 1,
        amount: le_u64_spec(raw, off + 1) as u64,
        birth: le_u32_spec(raw, off + 9) as u32,
        coinbase: raw@[off + 13] == 1,
    }
}

pub open spec fn well_formed(raw: &[u8]) -> bool {
    raw@.len() == 44
        && raw@[0] == 1
        && slot_well_formed(raw, 5, le_u32_spec(raw, 1))
        && slot_well_formed(raw, 19, le_u32_spec(raw, 1))
        && ((raw@[33] == 1 && raw@[35] == 255) || (raw@[33] == 2 && raw@[35] <= 1))
        && raw@[34] <= 1
}

pub open spec fn decoded(raw: &[u8]) -> Frame {
    Frame {
        spend: le_u32_spec(raw, 1) as u32,
        slots: [slot_decoded(raw, 5), slot_decoded(raw, 19)],
        count: raw@[33],
        first: raw@[34],
        second: raw@[35],
        total: le_u64_spec(raw, 36) as u64,
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 2 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        result as int == le_u16_spec(raw, off as int),
))]
fn read_u16(raw: &[u8], off: usize) -> u16 {
    let b0 = raw[off] as u16;
    let b1 = raw[off + 1] as u16;
    b0 + b1 * 256
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 4 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        result as int == le_u32_spec(raw, off as int),
))]
fn read_u32(raw: &[u8], off: usize) -> u32 {
    let lo = read_u16(raw, off) as u32;
    let hi = read_u16(raw, off + 2) as u32;
    lo + hi * 65_536
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 8 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        result as int == le_u64_spec(raw, off as int),
))]
fn read_u64(raw: &[u8], off: usize) -> u64 {
    let lo = read_u32(raw, off) as u64;
    let hi = read_u32(raw, off + 4) as u64;
    lo + hi * 4_294_967_296
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 14 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        (result == Some(slot_decoded(raw, off as int))) <==> slot_well_formed(raw, off as int, spend as int),
        (result == None) <==> !slot_well_formed(raw, off as int, spend as int),
        match result {
            Some(s) =>
                s.amount as int <= 2_100_000_000_000_000
                && s.birth as int <= spend as int
                && (!s.present ==> (s.amount == 0 && s.birth == 0 && !s.coinbase)),
            None => true,
        },
))]
fn decode_slot(raw: &[u8], off: usize, spend: u32) -> Option<Slot> {
    let presence = raw[off];
    let amount = read_u64(raw, off + 1);
    let birth = read_u32(raw, off + 9);
    let coinbase = raw[off + 13];
    if presence == 0 {
        if amount == 0 && birth == 0 && coinbase == 0 {
            Some(Slot {
                present: false,
                amount: 0,
                birth: 0,
                coinbase: false,
            })
        } else {
            None
        }
    } else if presence == 1 {
        if amount <= 2_100_000_000_000_000 && birth <= spend && (coinbase == 0 || coinbase == 1) {
            Some(Slot {
                present: true,
                amount,
                birth,
                coinbase: coinbase == 1,
            })
        } else {
            None
        }
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result == Some(decoded(raw))) <==> well_formed(raw),
        (result == None) <==> !well_formed(raw),
        match result {
            Some(f) => valid(&f),
            None => true,
        },
))]
pub fn decode(raw: &[u8]) -> Option<Frame> {
    if raw.len() != 44 {
        return None;
    }
    if raw[0] != 1 {
        return None;
    }
    let spend = read_u32(raw, 1);
    let (Some(slot0), Some(slot1)) = (decode_slot(raw, 5, spend), decode_slot(raw, 19, spend))
    else {
        return None;
    };
    let count = raw[33];
    let first = raw[34];
    let second = raw[35];
    let count_ok = (count == 1 && second == 255) || (count == 2 && second <= 1);
    if !count_ok || first > 1 {
        return None;
    }
    let total = read_u64(raw, 36);
    Some(Frame {
        spend,
        slots: [slot0, slot1],
        count,
        first,
        second,
        total,
    })
}
