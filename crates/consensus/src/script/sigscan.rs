//! Verified Bitcoin Script sigop scanner (`no_std`, allocation-free, Core v31.0).

use crate::cost::{CostError, multisig_sigops};
use crate::push::get_op;

#[cfg(verus_keep_ghost)]
use crate::push::{PushError, SpecOp, spec_get_op, spec_is_data_push_opcode};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

const OP_CHECKSIG: u8 = 0xac;
const OP_CHECKSIGVERIFY: u8 = 0xad;
const OP_CHECKMULTISIG: u8 = 0xae;
const OP_CHECKMULTISIGVERIFY: u8 = 0xaf;
const OP_INVALIDOPCODE: u8 = 0xff;

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_multisig_sigops(last_op: u8, accurate: bool) -> nat {
    if accurate && 0x51u8 <= last_op && last_op <= 0x60u8 {
        (last_op as int - 0x50) as nat
    } else {
        20
    }
}

pub open spec fn spec_op_sigops(opcode: u8, last_op: u8, accurate: bool) -> nat {
    if opcode == 0xacu8 || opcode == 0xadu8 {
        1
    } else if opcode == 0xaeu8 || opcode == 0xafu8 {
        spec_multisig_sigops(last_op, accurate)
    } else {
        0
    }
}

pub open spec fn spec_scan_sigops_from(
    script: Seq<u8>,
    offset: int,
    last_op: u8,
    accurate: bool,
) -> nat
    decreases (if 0 <= offset && offset <= script.len() {
        (script.len() - offset) as nat
    } else {
        0 as nat
    }),
{
    if offset < 0 || offset >= script.len() {
        0
    } else {
        match spec_get_op(script, offset) {
            Ok(Some(op)) => {
                if offset < op.next && op.next <= script.len() {
                    spec_op_sigops(op.opcode, last_op, accurate)
                        + spec_scan_sigops_from(script, op.next, op.opcode, accurate)
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
}

pub open spec fn spec_scan_sigops(script: Seq<u8>, accurate: bool) -> nat {
    spec_scan_sigops_from(script, 0, 0xffu8, accurate)
}

proof fn lemma_scan_sigops_skips_push_payload(
    script: Seq<u8>, offset: int, last_op: u8, accurate: bool, op: SpecOp,
)
    requires
        0 <= offset && offset < script.len(),
        spec_get_op(script, offset) == Ok(Some(op)),
        spec_is_data_push_opcode(op.opcode),
    ensures
        offset < op.next && op.next <= script.len(),
        spec_op_sigops(op.opcode, last_op, accurate) == 0,
        spec_scan_sigops_from(script, offset, last_op, accurate)
            == spec_scan_sigops_from(script, op.next, op.opcode, accurate),
{
}

proof fn lemma_scan_sigops_stops_at_malformed(
    script: Seq<u8>, offset: int, last_op: u8, accurate: bool, err: PushError,
)
    requires
        spec_get_op(script, offset) == Err(err),
    ensures
        spec_scan_sigops_from(script, offset, last_op, accurate) == 0,
{
}

proof fn lemma_scan_sigops_multisig_step(
    script: Seq<u8>, offset: int, last_op: u8, accurate: bool, op: SpecOp,
)
    requires
        0 <= offset && offset < script.len(),
        spec_get_op(script, offset) == Ok(Some(op)),
        op.opcode == 0xaeu8 || op.opcode == 0xafu8,
    ensures
        op.next == offset + 1,
        spec_scan_sigops_from(script, offset, last_op, accurate)
            == spec_multisig_sigops(last_op, accurate)
                + spec_scan_sigops_from(script, offset + 1, op.opcode, accurate),
{
}

proof fn lemma_scan_sigops_upper_bound(
    script: Seq<u8>, offset: int, last_op: u8, accurate: bool,
)
    requires
        0 <= offset && offset <= script.len(),
    ensures
        spec_scan_sigops_from(script, offset, last_op, accurate) <= 20 * (script.len() - offset),
    decreases (script.len() - offset) as nat,
{
    if offset < script.len() {
        match spec_get_op(script, offset) {
            Ok(Some(op)) => {
                if offset < op.next && op.next <= script.len() {
                    lemma_scan_sigops_upper_bound(script, op.next, op.opcode, accurate);
                }
            }
            _ => {}
        }
    }
}

} // verus!

/// Counts sigops over the valid `get_op` prefix of `script` (Core v31.0 `GetSigOpCount`).
///
/// Stops at the first malformed push, skips pushdata payloads, and uses the immediately preceding
/// opcode for `OP_CHECKMULTISIG(VERIFY)` when `accurate` is `true`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Ok(total) =>
                total as nat == spec_scan_sigops(script@, accurate)
                && spec_scan_sigops(script@, accurate) <= u64::MAX as nat,
            Err(CostError::Overflow) =>
                spec_scan_sigops(script@, accurate) > u64::MAX as nat,
            Err(CostError::BlockLimitExceeded) => false,
        },
))]
pub fn scan_sigops(script: &[u8], accurate: bool) -> Result<u64, CostError> {
    let mut count = 0u64;
    let mut offset = 0usize;
    let mut last_op = OP_INVALIDOPCODE;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            offset <= script@.len(),
            count as nat + spec_scan_sigops_from(script@, offset as int, last_op, accurate)
                == spec_scan_sigops(script@, accurate),
        decreases script@.len() - offset,
    ))]
    while offset < script.len() {
        match get_op(script, offset) {
            Ok(Some(op)) => {
                let add: u64 = if op.opcode == OP_CHECKSIG || op.opcode == OP_CHECKSIGVERIFY {
                    1
                } else if op.opcode == OP_CHECKMULTISIG || op.opcode == OP_CHECKMULTISIGVERIFY {
                    multisig_sigops(last_op, accurate)
                } else {
                    0
                };
                if add > u64::MAX - count {
                    return Err(CostError::Overflow);
                }
                count += add;
                last_op = op.opcode;
                offset = op.next;
            }
            Ok(None) => return Ok(count),
            Err(_) => return Ok(count),
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksig_push_payload_skip_and_oversized_push() {
        assert_eq!(scan_sigops(&[], false), Ok(0));
        assert_eq!(scan_sigops(&[], true), Ok(0));
        assert_eq!(scan_sigops(&[0xac, 0xad, 0xba, 0x01, 0xac], false), Ok(2));
        assert_eq!(scan_sigops(&[0x4c, 0x02, 0xac, 0xae], false), Ok(0));
        assert_eq!(
            scan_sigops(&[0x4e, 0x02, 0, 0, 0, 0xae, 0xaf, 0xac], true),
            Ok(1)
        );
        let mut big = [0xaeu8; 525];
        big[0] = 0x4d;
        big[1..3].copy_from_slice(&521u16.to_le_bytes());
        big[524] = 0xac;
        assert_eq!(scan_sigops(&big, false), Ok(1));
    }

    #[test]
    fn multisig_accurate_and_inaccurate() {
        for n in 1u8..=16 {
            let op_n = 0x50 + n;
            assert_eq!(scan_sigops(&[op_n, 0xae], true), Ok(u64::from(n)));
            assert_eq!(scan_sigops(&[op_n, 0xaf], true), Ok(u64::from(n)));
            assert_eq!(scan_sigops(&[op_n, 0xae], false), Ok(20));
        }
        assert_eq!(scan_sigops(&[0x51, 0xae, 0xaf], true), Ok(21));
        assert_eq!(scan_sigops(&[0x51, 0xae, 0xaf], false), Ok(40));
        for s in [
            &[0xae][..],
            &[0x00, 0xae],
            &[0x4f, 0xae],
            &[0x50, 0xae],
            &[0x61, 0xae],
            &[0x01, 0x03, 0xae],
            &[0x51, 0x01, 0x00, 0xae],
        ] {
            assert_eq!(scan_sigops(s, true), Ok(20));
        }
    }

    #[test]
    fn stops_at_first_malformed_push() {
        for (s, acc, want) in [
            (&[0x02, 0xae][..], false, 0),
            (&[0x51, 0x4c, 0x05, 0xae], true, 0),
            (&[0xac, 0x03, 0x01, 0xac], false, 1),
            (&[0x52, 0xae, 0x4c], true, 2),
            (&[0x52, 0xae, 0x4c], false, 20),
            (&[0xac, 0x4c, 0x02, 0xac], false, 1),
            (&[0xac, 0x4d, 0x01], false, 1),
            (&[0xac, 0x4d, 0x02, 0x00, 0xae], false, 1),
            (&[0xac, 0x4e, 0x01, 0x00, 0x00], false, 1),
            (&[0xac, 0x4e, 0xff, 0xff, 0xff, 0xff, 0xae], false, 1),
        ] {
            assert_eq!(scan_sigops(s, acc), Ok(want));
        }
    }
}
