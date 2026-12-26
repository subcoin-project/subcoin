//! Local BIP 159 policy. Neither decision advertises services or sends a block.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// TASK-NET-159 counts complete durable blocks, including the active tip.
const RETAINED_WINDOW: u32 = 288;
const NODE_NETWORK_LIMITED: u64 = 0x400;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum AdvertiseDecision {
    InvalidInput,
    Valid(u64),
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum AdvertiseWire {
    Invalid([u8; 1]),
    Valid([u8; 9]),
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum ServeDecision {
    MaterializeOnly,
    NoService,
    Unavailable,
    SnapshotExpired,
}

#[cfg_attr(verus_keep_ghost, verus_spec(v =>
    ensures v as int == b0 as int + b1 as int * 256 + b2 as int * 65536 + b3 as int * 16777216
))]
fn le_u32(b0: u8, b1: u8, b2: u8, b3: u8) -> u32 {
    (b0 as u32) + (b1 as u32) * 256 + (b2 as u32) * 65_536 + (b3 as u32) * 16_777_216
}

/// Count only the uninterrupted run of durable bodies and undo data from the tip.
/// The result only selects additional bits. The sync profile always advertises zero.
#[cfg_attr(verus_keep_ghost, verus_spec(d =>
    ensures
        (d == AdvertiseDecision::InvalidInput <==> consecutive_complete_count as int > active_height as int + 1)
        && (d == AdvertiseDecision::Valid(0x400)
            <==> (consecutive_complete_count as int <= active_height as int + 1
                && consecutive_complete_count >= 288 && service_configured && safe_to_serve && recovery_verified))
        && match d { AdvertiseDecision::InvalidInput => true, AdvertiseDecision::Valid(b) => b == 0 || b == 0x400 }
))]
pub fn advertise_window(
    active_height: u32,
    consecutive_complete_count: u32,
    service_configured: bool,
    safe_to_serve: bool,
    recovery_verified: bool,
) -> AdvertiseDecision {
    if (consecutive_complete_count as u64) > (active_height as u64) + 1 {
        return AdvertiseDecision::InvalidInput;
    }
    if service_configured
        && safe_to_serve
        && recovery_verified
        && consecutive_complete_count >= RETAINED_WINDOW
    {
        AdvertiseDecision::Valid(NODE_NETWORK_LIMITED)
    } else {
        AdvertiseDecision::Valid(0)
    }
}

/// FMT-NET-159 returns a one-byte error or a success tag and little-endian service bits.
#[cfg_attr(verus_keep_ghost, verus_spec(out =>
    ensures ({
        let framing_ok = input@.len() == 13 && input@[0] == 1 && (input@[1] == 0 || input@[1] == 1)
            && input@[10] <= 1 && input@[11] <= 1 && input@[12] <= 1;
        let active = input@[2] as int + input@[3] as int * 256 + input@[4] as int * 65536 + input@[5] as int * 16777216;
        let count = input@[6] as int + input@[7] as int * 256 + input@[8] as int * 65536 + input@[9] as int * 16777216;
        let domain_ok = framing_ok && count <= active + 1;
        let limited = domain_ok && count >= 288 && input@[10] == 1 && input@[11] == 1 && input@[12] == 1;
        match out {
            AdvertiseWire::Invalid(b) => !domain_ok && b@[0] == 0x01,
            AdvertiseWire::Valid(b) => domain_ok && b@[0] == 0x00 && b@[1] == 0x00
                && b@[2] == (if limited { 0x04u8 } else { 0x00u8 })
                && b@[3] == 0 && b@[4] == 0 && b@[5] == 0 && b@[6] == 0 && b@[7] == 0 && b@[8] == 0,
        }
    })
))]
pub fn advertise_window_bytes(input: &[u8]) -> AdvertiseWire {
    if input.len() != 13
        || input[0] != 1
        || input[1] > 1
        || input[10] > 1
        || input[11] > 1
        || input[12] > 1
    {
        return AdvertiseWire::Invalid([1]);
    }
    let active = le_u32(input[2], input[3], input[4], input[5]);
    let count = le_u32(input[6], input[7], input[8], input[9]);
    match advertise_window(
        active,
        count,
        input[10] == 1,
        input[11] == 1,
        input[12] == 1,
    ) {
        AdvertiseDecision::InvalidInput => AdvertiseWire::Invalid([1]),
        AdvertiseDecision::Valid(bits) => {
            let high = if bits == NODE_NETWORK_LIMITED { 4 } else { 0 };
            AdvertiseWire::Valid([0, 0, high, 0, 0, 0, 0, 0, 0])
        }
    }
}

/// Authorize materialization for one pinned view only. Before sending, verify the
/// body, witness, generation and tip against that same view and enforce size limits.
#[cfg_attr(verus_keep_ghost, verus_spec(d =>
    ensures ({
        let policy_ok = service_enabled && active_hash_matches
            && requested_height <= active_height && (active_height as int - requested_height as int) < 288;
        (d == ServeDecision::NoService <==> !policy_ok)
        && (d == ServeDecision::SnapshotExpired <==> (policy_ok && expired))
        && (d == ServeDecision::Unavailable <==> (policy_ok && !expired && (!pinned || !retained)))
        && (d == ServeDecision::MaterializeOnly <==> (policy_ok && !expired && pinned && retained))
    })
))]
pub fn serve_block(
    active_height: u32,
    requested_height: u32,
    service_enabled: bool,
    active_hash_matches: bool,
    retained: bool,
    pinned: bool,
    expired: bool,
) -> ServeDecision {
    if !service_enabled
        || !active_hash_matches
        || requested_height > active_height
        || active_height - requested_height >= RETAINED_WINDOW
    {
        return ServeDecision::NoService;
    }
    if expired {
        return ServeDecision::SnapshotExpired;
    }
    if !pinned || !retained {
        return ServeDecision::Unavailable;
    }
    ServeDecision::MaterializeOnly
}

/// FMT-LOCAL-SERVE rejects malformed frames before evaluating policy or lease state.
#[cfg_attr(verus_keep_ghost, verus_spec(tag =>
    ensures ({
        let framing_ok = input@.len() == 15 && input@[0] == 1 && (input@[1] == 0 || input@[1] == 1)
            && input@[10] <= 1 && input@[11] <= 1 && input@[12] <= 1 && input@[13] <= 1 && input@[14] <= 1;
        let active = input@[2] as int + input@[3] as int * 256 + input@[4] as int * 65536 + input@[5] as int * 16777216;
        let req = input@[6] as int + input@[7] as int * 256 + input@[8] as int * 65536 + input@[9] as int * 16777216;
        let policy_ok = framing_ok && input@[10] == 1 && input@[11] == 1 && req <= active && (active - req) < 288;
        (tag == 0x01 <==> !framing_ok)
        && (tag == 0x02 <==> (framing_ok && !policy_ok))
        && (tag == 0x05 <==> (policy_ok && input@[14] == 1))
        && (tag == 0x03 <==> (policy_ok && input@[14] == 0 && (input@[13] == 0 || input@[12] == 0)))
        && (tag == 0x00 <==> (policy_ok && input@[14] == 0 && input@[13] == 1 && input@[12] == 1))
    })
))]
pub fn serve_block_bytes(input: &[u8]) -> u8 {
    if input.len() != 15
        || input[0] != 1
        || input[1] > 1
        || input[10] > 1
        || input[11] > 1
        || input[12] > 1
        || input[13] > 1
        || input[14] > 1
    {
        return 1;
    }
    let active = le_u32(input[2], input[3], input[4], input[5]);
    let req = le_u32(input[6], input[7], input[8], input[9]);
    match serve_block(
        active,
        req,
        input[10] == 1,
        input[11] == 1,
        input[12] == 1,
        input[13] == 1,
        input[14] == 1,
    ) {
        ServeDecision::MaterializeOnly => 0,
        ServeDecision::NoService => 2,
        ServeDecision::Unavailable => 3,
        ServeDecision::SnapshotExpired => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tip_inclusive_count_does_not_wrap() {
        let check = |h, c| advertise_window(h, c, true, true, true);
        assert_eq!(check(286, 288), AdvertiseDecision::InvalidInput);
        assert_eq!(check(287, 287), AdvertiseDecision::Valid(0));
        assert_eq!(check(287, 288), AdvertiseDecision::Valid(0x400));
        assert_eq!(check(u32::MAX, u32::MAX), AdvertiseDecision::Valid(0x400));
    }

    #[test]
    fn policy_precedes_expiry_and_expiry_precedes_missing_data() {
        let check = |h| serve_block(500, h, true, true, false, false, true);
        assert_eq!(check(501), ServeDecision::NoService);
        assert_eq!(check(212), ServeDecision::NoService);
        assert_eq!(check(213), ServeDecision::SnapshotExpired);
    }
}
