//! TASK-DEP-09 projects Taproot status from supplied period summaries.
//! The caller must authenticate ancestry. Script flags are independent.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, Debug, PartialEq, Eq))]
pub enum WireOutcome {
    Ok([u8; 2]),
    Err([u8; 1]),
}

#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, Debug, PartialEq, Eq))]
enum State {
    Defined,
    Started,
    LockedIn,
    Active,
    Failed,
}

use State::*;
use WireOutcome::{Err, Ok};

// Mainnet parameters in Core v31.0 src/kernel/chainparams.cpp:110-115.
const PERIOD: u32 = 2016;
const THRESHOLD: u16 = 1815;
const START: u32 = 1_619_222_400;
const TIMEOUT: u32 = 1_628_640_000;
const MIN_HEIGHT: u32 = 709_632;

#[cfg(verus_keep_ghost)]
verus! {
spec fn le16(b: Seq<u8>, p: int) -> int {
    b[p] as int + b[p+1] as int * 256
}

spec fn le32(b: Seq<u8>, p: int) -> int {
    le16(b, p) + 65536 * le16(b, p+2)
}

spec fn step(s: State, mtp: int, count: int, next: int) -> State {
    match s {
        Defined => if mtp >= 1_619_222_400 { Started } else { Defined },
        Started => if count >= 1815 { LockedIn }
                   else if mtp >= 1_628_640_000 { Failed } else { Started },
        LockedIn => if next >= 709_632 { Active } else { LockedIn },
        Active => Active,
        Failed => Failed,
    }
}

spec fn fold(b: Seq<u8>, n: nat) -> State
    decreases n,
{
    if n == 0 {
        Defined
    } else {
        let p = 10 + 6 * (n-1);
        step(fold(b, (n-1) as nat), le32(b, p), le16(b, p+4), n as int * 2016)
    }
}

spec fn valid_counts(b: Seq<u8>, n: int) -> bool {
    forall|j: int| 0 <= j < n ==> #[trigger] le16(b, 14 + 6*j) <= 2016
}

spec fn code(s: State) -> u8 {
    match s { Defined => 0, Started => 1, LockedIn => 2, Active => 3, Failed => 4 }
}

pub closed spec fn expected(b: Seq<u8>) -> WireOutcome {
    if b.len() < 10 || b[0] != 1 || b[1] > 1 {
        Err([1])
    } else {
        let height = le32(b, 2);
        let count = le32(b, 6);
        let required = if b[1] == 1 { 0 } else { height / 2016 };
        if height < 1 || height > 2_147_483_647 || b.len() != 10 + 6*count
            || count > required || !valid_counts(b, count) {
            Err([1])
        } else if count < required {
            Err([3])
        } else if b[1] == 1 {
            Ok([0, 3])
        } else {
            Ok([0, code(fold(b, count as nat))])
        }
    }
}


proof fn lemma_context(b: Seq<u8>, h: int, n: int)
    requires
        b.len() >= 10, b[0] == 1, b[1] <= 1, h == le32(b, 2), n == le32(b, 6),
        1 <= h <= 2_147_483_647, b.len() == 10 + 6*n,
    ensures
        b[1] == 1 && n == 0 ==> expected(b) == Ok([0, 3]),
        b[1] == 1 && n > 0 ==> expected(b) == Err([1]),
        b[1] == 0 && n == 0 && h < 2016 ==> expected(b) == Ok([0, 0]),
        b[1] == 0 && n < h / 2016 && valid_counts(b, n) ==> expected(b) == Err([3]),
        !valid_counts(b, n) ==> expected(b) == Err([1]),
{}

proof fn lemma_boundaries(mtp: int, signals: int, next: int)
    ensures
        mtp >= 1_619_222_400 ==> step(Defined, mtp, signals, next) == Started,
        signals >= 1815 ==> step(Started, mtp, signals, next) == LockedIn,
        mtp >= 1_628_640_000 ==> step(Started, mtp, 1814, next) == Failed,
        mtp < 1_628_640_000 ==> step(Started, mtp, 1814, next) == Started,
        step(LockedIn, mtp, signals, 709_631) == LockedIn,
        step(LockedIn, mtp, signals, 709_632) == Active,
        step(Active, mtp, signals, next) == Active,
        step(Failed, mtp, signals, next) == Failed,
{}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires p as int + 2 <= b@.len(),
    ensures r as int == le16(b@, p as int),
))]
fn read16(b: &[u8], p: usize) -> u16 {
    b[p] as u16 + b[p + 1] as u16 * 256
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    requires p as int + 4 <= b@.len(), b@.len() <= usize::MAX,
    ensures r as int == le32(b@, p as int),
))]
fn read32(b: &[u8], p: usize) -> u32 {
    read16(b, p) as u32 + read16(b, p + 2) as u32 * 65_536
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == step(state, mtp as int, signals as int, next as int),
))]
fn transition(state: State, mtp: u32, signals: u16, next: u32) -> State {
    match state {
        Defined if mtp >= START => Started,
        Started if signals >= THRESHOLD => LockedIn,
        Started if mtp >= TIMEOUT => Failed,
        LockedIn if next >= MIN_HEIGHT => Active,
        _ => state,
    }
}

/// FMT-DEP-09 uses 10 header bytes then six bytes per completed mainnet period.
/// Default regtest is always active and accepts zero periods only.
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == expected(b@)))]
pub fn eval_frame_wire(b: &[u8]) -> WireOutcome {
    if b.len() < 10 || b[0] != 1 || b[1] > 1 {
        return Err([1]);
    }
    let height = read32(b, 2);
    let count = read32(b, 6);
    let required = if b[1] == 1 { 0 } else { height / PERIOD };
    if height == 0
        || height > i32::MAX as u32
        || count > required
        || b.len() != 10 + 6 * count as usize
    {
        return Err([1]);
    }
    if b[1] == 1 {
        return Ok([0, 3]);
    }
    let mut state = Defined;
    let mut i: u32 = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= count <= 1_065_220,
            b@.len() == 10 + 6*count as int,
            state == fold(b@, i as nat),
            valid_counts(b@, i as int),
        decreases count - i,
    ))]
    while i < count {
        let p = 10 + 6 * i as usize;
        let signals = read16(b, p + 4);
        if signals > PERIOD as u16 {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(le16(b@, 14 + 6 * i as int) > 2016);
                assert(!valid_counts(b@, count as int));
            }
            return Err([1]);
        }
        state = transition(state, read32(b, p), signals, (i + 1) * PERIOD);
        i += 1;
    }
    if count < required {
        return Err([3]);
    }
    let status = match state {
        Defined => 0,
        Started => 1,
        LockedIn => 2,
        Active => 3,
        Failed => 4,
    };
    Ok([0, status])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_wins_timeout_tie_and_lock_waits_for_the_minimum() {
        for (state, mtp, signals, next, expected) in [
            (Defined, START - 1, 2016, 2016, Defined),
            (Defined, TIMEOUT, 1815, 2016, Started),
            (Started, TIMEOUT - 1, 1814, 4032, Started),
            (Started, TIMEOUT, 1814, 4032, Failed),
            (Started, TIMEOUT, 1815, 4032, LockedIn),
            (LockedIn, TIMEOUT, 0, 709_631, LockedIn),
            (LockedIn, TIMEOUT, 0, 709_632, Active),
            (Active, 0, 0, 0, Active),
            (Failed, START, 2016, 709_632, Failed),
        ] {
            assert_eq!(transition(state, mtp, signals, next), expected);
        }
    }

    #[test]
    fn invalid_signals_precede_missing_context() {
        let mut frame = [
            1, 0, 0xc0, 0x0f, 0, 0, 1, 0, 0, 0, 0x80, 0x5f, 0x83, 0x60, 0xe1, 7,
        ];
        assert_eq!(eval_frame_wire(&frame), Err([1]));
        frame[14] -= 1;
        assert_eq!(eval_frame_wire(&frame), Err([3]));
        frame[2..6].copy_from_slice(&2016u32.to_le_bytes());
        assert_eq!(eval_frame_wire(&frame), Ok([0, 1]));
        frame[1] = 1;
        assert_eq!(eval_frame_wire(&frame), Err([1]));
        frame[6] = 0;
        assert_eq!(eval_frame_wire(&frame[..10]), Ok([0, 3]));
        assert_eq!(eval_frame_wire(&frame), Err([1]));
    }
}
