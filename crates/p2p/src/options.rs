//! Contract v1 projections for P2P options, deferred capabilities and relay policy.
//! The frame tags are local test outputs, never bytes to transmit to a peer.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const SENDHEADERS_VERSION: u32 = 70012;
const MAX_PROTOCOL_VERSION: u32 = 2_147_483_647;
pub const NODE_WITNESS: u64 = 0x8;
pub const MSG_BLOCK: u32 = 0x0000_0002;
pub const MSG_WITNESS_BLOCK: u32 = 0x4000_0002;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum FlagWire {
    Invalid([u8; 1]),
    Valid([u8; 2]),
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum SendHeadersDecision {
    InvalidInput,
    DoNotSend,
    Send,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum WitnessRequestDecision {
    Reschedule,
    RequestInvType(u32),
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum WitnessWire {
    Invalid([u8; 1]),
    Reschedule([u8; 1]),
    Valid([u8; 38]),
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum DeferredGuard {
    FallbackV1,
    DeferredViolation,
}

#[cfg_attr(verus_keep_ghost, verus_spec(v =>
    ensures v as int == b0 as int + b1 as int * 256 + b2 as int * 65536 + b3 as int * 16777216
))]
pub(crate) fn le_u32(b0: u8, b1: u8, b2: u8, b3: u8) -> u32 {
    (b0 as u32) + (b1 as u32) * 256 + (b2 as u32) * 65_536 + (b3 as u32) * 16_777_216
}

/// NET-130 requires the caller to record a sent `sendheaders` for this peer.
#[cfg_attr(verus_keep_ghost, verus_spec(d =>
    ensures
        (d == SendHeadersDecision::InvalidInput <==> negotiated_version > 2_147_483_647)
        && (d == SendHeadersDecision::Send
            <==> (negotiated_version <= 2_147_483_647 && negotiated_version >= 70012
                && ready && want_headers && !already_sent))
        && (d == SendHeadersDecision::DoNotSend
            <==> (negotiated_version <= 2_147_483_647
                && !(negotiated_version >= 70012 && ready && want_headers && !already_sent)))
))]
pub fn announce_headers(
    negotiated_version: u32,
    ready: bool,
    want_headers: bool,
    already_sent: bool,
) -> SendHeadersDecision {
    if negotiated_version > MAX_PROTOCOL_VERSION {
        return SendHeadersDecision::InvalidInput;
    }
    if ready && want_headers && !already_sent && negotiated_version >= SENDHEADERS_VERSION {
        SendHeadersDecision::Send
    } else {
        SendHeadersDecision::DoNotSend
    }
}

/// FMT-NET-130 checks the frame before applying the send predicate.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures ({
        let framing_ok = input@.len() == 9 && input@[0] == 1 && input@[1] <= 1
            && input@[6] <= 1 && input@[7] <= 1 && input@[8] <= 1;
        let ver = input@[2] as int + input@[3] as int * 256
            + input@[4] as int * 65536 + input@[5] as int * 16777216;
        let domain_ok = framing_ok && ver <= 2_147_483_647;
        let send = domain_ok && ver >= 70012 && input@[6] == 1 && input@[7] == 1 && input@[8] == 0;
        match out {
            FlagWire::Invalid(b) => !domain_ok && b@[0] == 0x01,
            FlagWire::Valid(b) => domain_ok && b@[0] == 0x00
                && b@[1] == (if send { 0x01u8 } else { 0x00u8 }),
        }
    })
))]
pub fn announce_headers_bytes(input: &[u8]) -> FlagWire {
    if input.len() != 9
        || input[0] != 1
        || input[1] > 1
        || input[6] > 1
        || input[7] > 1
        || input[8] > 1
    {
        return FlagWire::Invalid([1]);
    }
    let ver = le_u32(input[2], input[3], input[4], input[5]);
    match announce_headers(ver, input[6] == 1, input[7] == 1, input[8] == 1) {
        SendHeadersDecision::InvalidInput => FlagWire::Invalid([1]),
        SendHeadersDecision::DoNotSend => FlagWire::Valid([0, 0]),
        SendHeadersDecision::Send => FlagWire::Valid([0, 1]),
    }
}

/// NET-144 prefers witness blocks even when the caller allows stripped blocks.
#[cfg_attr(verus_keep_ghost, verus_spec(d =>
    ensures ({
        let wit = (peer_services as int / 8) % 2 == 1;
        (d == WitnessRequestDecision::Reschedule <==> (!ready || (witness_required && !wit)))
        && (d == WitnessRequestDecision::RequestInvType(0x4000_0002) <==> (ready && wit))
        && (d == WitnessRequestDecision::RequestInvType(0x0000_0002)
            <==> (ready && !witness_required && !wit))
        && match d {
            WitnessRequestDecision::Reschedule => true,
            WitnessRequestDecision::RequestInvType(t) => t == 0x4000_0002 || t == 0x0000_0002,
        }
    })
))]
pub fn witness_request(
    peer_services: u64,
    ready: bool,
    witness_required: bool,
) -> WitnessRequestDecision {
    let wit = (peer_services / NODE_WITNESS) % 2 == 1;
    if !ready || (witness_required && !wit) {
        return WitnessRequestDecision::Reschedule;
    }
    if wit {
        WitnessRequestDecision::RequestInvType(MSG_WITNESS_BLOCK)
    } else {
        WitnessRequestDecision::RequestInvType(MSG_BLOCK)
    }
}

/// FMT-NET-144 preserves the wire byte order of the requested hash.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures ({
        let framing_ok = input@.len() == 44 && input@[0] == 1 && input@[1] <= 1
            && input@[10] <= 1 && input@[11] <= 1;
        let svc = input@[2] as int + input@[3] as int * 0x100 + input@[4] as int * 0x1_0000
            + input@[5] as int * 0x100_0000 + input@[6] as int * 0x1_0000_0000
            + input@[7] as int * 0x100_0000_0000 + input@[8] as int * 0x1_0000_0000_0000
            + input@[9] as int * 0x100_0000_0000_0000;
        let wit = (svc / 8) % 2 == 1;
        let can_send = framing_ok && input@[10] == 1 && (input@[11] == 0 || wit);
        match out {
            WitnessWire::Invalid(b) => !framing_ok && b@[0] == 0x01,
            WitnessWire::Reschedule(b) => framing_ok && !can_send && b@[0] == 0x03,
            WitnessWire::Valid(b) => can_send && b@[0] == 0x00 && b@[1] == 0x01 && b@[2] == 0x02
                && b@[3] == 0x00 && b@[4] == 0x00 && b@[5] == (if wit { 0x40u8 } else { 0x00u8 })
                && b@.subrange(6, 38) == input@.subrange(12, 44),
        }
    })
))]
pub fn witness_request_bytes(input: &[u8]) -> WitnessWire {
    if input.len() != 44 || input[0] != 1 || input[1] > 1 || input[10] > 1 || input[11] > 1 {
        return WitnessWire::Invalid([1]);
    }
    let low = le_u32(input[2], input[3], input[4], input[5]);
    let high = le_u32(input[6], input[7], input[8], input[9]);
    let svc = low as u64 + high as u64 * 0x1_0000_0000;
    match witness_request(svc, input[10] == 1, input[11] == 1) {
        WitnessRequestDecision::Reschedule => WitnessWire::Reschedule([3]),
        WitnessRequestDecision::RequestInvType(inv_type) => {
            let mut data = [0u8; 38];
            data[1] = 1;
            // Both permitted inventory types have two zero middle bytes.
            data[2] = (inv_type % 256) as u8;
            data[5] = (inv_type / 0x0100_0000) as u8;
            data[6..].copy_from_slice(&input[12..]);
            WitnessWire::Valid(data)
        }
    }
}

/// NET-152, NET-155 and NET-324 ignore offers and disallow local selection.
#[cfg_attr(verus_keep_ghost, verus_spec(d =>
    ensures (d == DeferredGuard::DeferredViolation <==> local_selected)
        && (d == DeferredGuard::FallbackV1 <==> !local_selected)
))]
pub fn deferred_guard(_peer_offered: bool, local_selected: bool) -> DeferredGuard {
    if local_selected {
        DeferredGuard::DeferredViolation
    } else {
        DeferredGuard::FallbackV1
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(tag =>
    ensures ({
        let ok = input@.len() == 4 && input@[0] == 1 && input@[1] <= 1 && input@[2] <= 1 && input@[3] <= 1;
        (tag == 0x01 <==> !ok) && (tag == 0x02 <==> (ok && input@[3] == 1))
            && (tag == 0x00 <==> (ok && input@[3] == 0))
    })
))]
pub fn deferred_guard_bytes(input: &[u8]) -> u8 {
    if input.len() != 4 || input[0] != 1 || input[1] > 1 || input[2] > 1 || input[3] > 1 {
        return 1;
    }
    match deferred_guard(input[2] == 1, input[3] == 1) {
        DeferredGuard::FallbackV1 => 0,
        DeferredGuard::DeferredViolation => 2,
    }
}

/// POL-STD keeps consensus independent of relay policy.
#[cfg_attr(verus_keep_ghost, verus_spec(v => ensures v == consensus_valid))]
pub fn policy_isolation(consensus_valid: bool, _relay_policy_accepts: bool) -> bool {
    consensus_valid
}

/// FMT-POL-STD still rejects invalid flag encodings.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures ({
        let ok = input@.len() == 4 && input@[0] == 1 && input@[1] <= 1 && input@[2] <= 1 && input@[3] <= 1;
        match out {
            FlagWire::Invalid(b) => !ok && b@[0] == 0x01,
            FlagWire::Valid(b) => ok && b@[0] == 0x00 && b@[1] == input@[2],
        }
    })
))]
pub fn policy_isolation_bytes(input: &[u8]) -> FlagWire {
    if input.len() != 4 || input[0] != 1 || input[1] > 1 || input[2] > 1 || input[3] > 1 {
        return FlagWire::Invalid([1]);
    }
    let valid = policy_isolation(input[2] == 1, input[3] == 1);
    FlagWire::Valid([0, valid as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_precedes_action() {
        let mut header = [1, 0, 0, 0, 0, 0, 1, 1, 0];
        header[2..6].copy_from_slice(&70_012u32.to_le_bytes());
        assert_eq!(announce_headers_bytes(&header), FlagWire::Valid([0, 1]));
        header[2..6].copy_from_slice(&70_011u32.to_le_bytes());
        assert_eq!(announce_headers_bytes(&header), FlagWire::Valid([0, 0]));
        header[2..6].copy_from_slice(&2_147_483_648u32.to_le_bytes());
        assert_eq!(announce_headers_bytes(&header), FlagWire::Invalid([1]));
        let mut req = [0; 44];
        req[0] = 1;
        req[11] = 1;
        assert_eq!(witness_request_bytes(&req), WitnessWire::Reschedule([3]));
        req[10] = 2;
        assert_eq!(witness_request_bytes(&req), WitnessWire::Invalid([1]));
        assert_eq!(deferred_guard_bytes(&[1, 1, 1, 1]), 2);
        assert_eq!(deferred_guard_bytes(&[1, 1, 2, 1]), 1);
        assert_eq!(
            policy_isolation_bytes(&[1, 0, 1, 0]),
            FlagWire::Valid([0, 1])
        );
        assert_eq!(
            policy_isolation_bytes(&[1, 0, 1, 2]),
            FlagWire::Invalid([1])
        );
    }

    #[test]
    fn witness_payload_keeps_wire_order() {
        let mut req = [0; 44];
        req[0] = 1;
        req[2..10].copy_from_slice(&u64::MAX.to_le_bytes());
        req[10] = 1;
        let hash: [u8; 32] = core::array::from_fn(|i| i as u8);
        req[12..].copy_from_slice(&hash);
        let WitnessWire::Valid(data) = witness_request_bytes(&req) else {
            panic!()
        };
        assert_eq!(&data[..6], &[0, 1, 2, 0, 0, 0x40]);
        assert_eq!(&data[6..], &req[12..]);
        req[2] &= !8;
        req[11] = 1;
        assert_eq!(witness_request_bytes(&req), WitnessWire::Reschedule([3]));
    }
}
