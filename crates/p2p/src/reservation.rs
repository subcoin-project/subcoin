//! NET-SYNC counts bytes before a block request. Frame tags are local test outputs.

use crate::options::le_u32;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) const MAX_OPEN_SESSIONS: u8 = 8;
pub(crate) const MAX_PROTOCOL_MESSAGE_LENGTH: u32 = 4_000_000;
pub const MAX_BLOCKS_IN_TRANSIT_PER_PEER: u8 = 16;
pub const MAX_RECEIVE_QUEUE_BYTES: u32 = 536_870_912;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum WireOutcome {
    Ok([u8; 6]),
    Err([u8; 1]),
}

/// Include the control reserve before checking the next full block.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures
        (ok <==> reserved as int + payload as int <= 536_870_912)
        && (ok ==> (0 <= reserved as int && reserved as int <= 536_870_912
            && 0 <= payload as int && payload as int <= 536_870_912
            && reserved as int + payload as int <= 536_870_912))
))]
pub(crate) fn capacity(reserved: u32, payload: u32) -> bool {
    reserved <= MAX_RECEIVE_QUEUE_BYTES && payload <= MAX_RECEIVE_QUEUE_BYTES - reserved
}

#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures
        (ok <==> in_flight < 16)
        && (ok ==> (0 <= in_flight as int && in_flight as int <= 15
            && 1 <= in_flight as int + 1 && in_flight as int + 1 <= 16))
))]
pub(crate) fn available(in_flight: u8) -> bool {
    in_flight < MAX_BLOCKS_IN_TRANSIT_PER_PEER
}

#[cfg_attr(verus_keep_ghost, verus_spec(b =>
    ensures b@[0] as int + b@[1] as int * 256 + b@[2] as int * 65_536 + b@[3] as int * 16_777_216
        == v as int
))]
fn to_le_u32(v: u32) -> [u8; 4] {
    let b0 = (v % 256) as u8;
    let q1 = v / 256;
    let b1 = (q1 % 256) as u8;
    let q2 = q1 / 256;
    let b2 = (q2 % 256) as u8;
    let b3 = (q2 / 256) as u8;
    [b0, b1, b2, b3]
}

#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures if input@.len() != 14 {
        match out {
            WireOutcome::Err(b) => b@[0] == 1,
            WireOutcome::Ok(_) => false,
        }
    } else {
        let framing_ok = input@[0] == 1
            && input@[1] <= 1
            && input@[12] <= 1
            && input@[13] <= 1;
        let reserved = input@[4] as int
            + input@[5] as int * 256
            + input@[6] as int * 65_536
            + input@[7] as int * 16_777_216;
        let payload = input@[8] as int
            + input@[9] as int * 256
            + input@[10] as int * 65_536
            + input@[11] as int * 16_777_216;
        let domain_ok = framing_ok
            && 1 <= input@[2] && input@[2] <= 8
            && input@[3] <= 16
            && reserved <= 536_870_912;
        let size_ok = domain_ok && payload <= 4_000_000;
        let dispatch_ok = size_ok && input@[12] == 1 && input@[13] == 1;
        let cap_ok = dispatch_ok
            && input@[3] < 16
            && reserved + payload <= 536_870_912;
        match out {
            WireOutcome::Err(b) => (!domain_ok && b@[0] == 0x01)
                || (domain_ok && !size_ok && b@[0] == 0x02)
                || (size_ok && !dispatch_ok && b@[0] == 0x05)
                || (dispatch_ok && !cap_ok && b@[0] == 0x03),
            WireOutcome::Ok(b) => cap_ok
                && b@[0] == 0x00
                && b@[1] as int == input@[3] as int + 1
                && 1 <= b@[1] && b@[1] <= 16
                && b@[2] as int
                    + b@[3] as int * 256
                    + b@[4] as int * 65_536
                    + b@[5] as int * 16_777_216
                    == reserved + payload
                && 0 <= reserved + payload
                && reserved + payload <= 536_870_912,
        }
    }
))]
pub fn eval_frame_wire(input: &[u8]) -> WireOutcome {
    if input.len() != 14 || input[0] != 1 || input[1] > 1 || input[12] > 1 || input[13] > 1 {
        return WireOutcome::Err([1]);
    }
    let sessions = input[2];
    let in_flight = input[3];
    let reserved = le_u32(input[4], input[5], input[6], input[7]);
    let payload = le_u32(input[8], input[9], input[10], input[11]);
    if sessions == 0
        || sessions > MAX_OPEN_SESSIONS
        || in_flight > MAX_BLOCKS_IN_TRANSIT_PER_PEER
        || reserved > MAX_RECEIVE_QUEUE_BYTES
    {
        return WireOutcome::Err([1]);
    }
    if payload > MAX_PROTOCOL_MESSAGE_LENGTH {
        return WireOutcome::Err([2]);
    }
    if input[12] == 0 || input[13] == 0 {
        return WireOutcome::Err([5]);
    }
    if !available(in_flight) || !capacity(reserved, payload) {
        return WireOutcome::Err([3]);
    }
    let le = to_le_u32(reserved + payload);
    WireOutcome::Ok([0, in_flight + 1, le[0], le[1], le[2], le[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_bounds_and_overflow() {
        assert!(available(15));
        assert!(!available(16));
        assert!(!available(u8::MAX));
        assert!(capacity(MAX_RECEIVE_QUEUE_BYTES, 0));
        assert!(!capacity(MAX_RECEIVE_QUEUE_BYTES, 1));
        assert!(!capacity(u32::MAX, 1));
        assert!(!capacity(1, u32::MAX));
        let input = [1, 0, 1, 7, 4, 3, 2, 1, 0x30, 0x20, 0x10, 0, 1, 1];
        assert_eq!(
            eval_frame_wire(&input),
            WireOutcome::Ok([0, 8, 0x34, 0x23, 0x12, 1])
        );
    }

    #[test]
    fn domain_then_size_then_dispatch_then_capacity() {
        for frame in [&[][..], &[1; 13], &[1; 15]] {
            assert_eq!(eval_frame_wire(frame), WireOutcome::Err([1]));
        }
        let mut frame = [1, 1, 8, 16, 0, 0, 0, 32, 255, 255, 255, 255, 0, 0];
        for (offset, value) in [
            (0, 0),
            (1, 2),
            (2, 0),
            (2, 9),
            (3, 17),
            (4, 1),
            (12, 2),
            (13, 2),
        ] {
            let mut invalid = frame;
            invalid[offset] = value;
            assert_eq!(eval_frame_wire(&invalid), WireOutcome::Err([1]));
        }
        assert_eq!(eval_frame_wire(&frame), WireOutcome::Err([2]));
        frame[8..12].copy_from_slice(&MAX_PROTOCOL_MESSAGE_LENGTH.to_le_bytes());
        for flags in [[0, 1], [1, 0]] {
            frame[12..].copy_from_slice(&flags);
            assert_eq!(eval_frame_wire(&frame), WireOutcome::Err([5]));
        }
        frame[12..].fill(1);
        assert_eq!(eval_frame_wire(&frame), WireOutcome::Err([3]));
    }
}
