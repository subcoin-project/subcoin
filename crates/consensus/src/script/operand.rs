#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
use crate::decode_num::spec_decode;

use crate::decode_num::decode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockError {
    Missing,
    Number,
    Negative,
    Unsatisfied,
    NotLock,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn spec_cltv_condition(n: i64, lock_time: u32, sequence: u32) -> bool {
        let tx_lock = lock_time as i64;
        n >= 0i64
            && ((tx_lock < 500_000_000i64) == (n < 500_000_000i64))
            && n <= tx_lock
            && sequence != 0xffff_ffffu32
    }

    pub open spec fn spec_csv_condition(n: i64, version: u32, sequence: u32) -> bool {
        n >= 0i64
            && ({
                let op = n as u64;
                let tx_seq = sequence as u64;
                let tx_masked = tx_seq & 0x0040_ffffu64;
                let op_masked = op & 0x0040_ffffu64;
                (op & 0x8000_0000u64) != 0u64
                    || (version >= 2u32
                        && (tx_seq & 0x8000_0000u64) == 0u64
                        && (tx_masked & 0x0040_0000u64) == (op_masked & 0x0040_0000u64)
                        && op_masked <= tx_masked)
            })
    }

    pub open spec fn spec_parse(top: Option<Seq<u8>>) -> Result<i64, LockError> {
        match top {
            None => Err(LockError::Missing),
            Some(bytes) => match spec_decode(bytes, true, false) {
                Err(_) => Err(LockError::Number),
                Ok(n) => if n < 0i64 { Err(LockError::Negative) } else { Ok(n) },
            },
        }
    }

    pub open spec fn spec_decide(op: u8, top: Option<Seq<u8>>, version: u32, lock_time: u32, sequence: u32, cltv: bool, csv: bool) -> Result<(), LockError> {
        if op == 0xb1u8 {
            if !cltv {
                Ok(())
            } else {
                match spec_parse(top) {
                    Err(e) => Err(e),
                    Ok(n) => if !spec_cltv_condition(n, lock_time, sequence) { Err(LockError::Unsatisfied) } else { Ok(()) },
                }
            }
        } else if op == 0xb2u8 {
            if !csv {
                Ok(())
            } else {
                match spec_parse(top) {
                    Err(e) => Err(e),
                    Ok(n) => if !spec_csv_condition(n, version, sequence) { Err(LockError::Unsatisfied) } else { Ok(()) },
                }
            }
        } else {
            Err(LockError::NotLock)
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result == spec_decide(op, match top { Some(b) => Some(b@), None => None }, version, lock_time, sequence, cltv, csv),
))]
pub fn decide(
    op: u8,
    top: Option<&[u8]>,
    version: u32,
    lock_time: u32,
    sequence: u32,
    cltv: bool,
    csv: bool,
) -> Result<(), LockError> {
    match op {
        0xb1 if !cltv => return Ok(()),
        0xb2 if !csv => return Ok(()),
        0xb1 | 0xb2 => {}
        _ => return Err(LockError::NotLock),
    }
    let Some(bytes) = top else {
        return Err(LockError::Missing);
    };
    let Ok(n) = decode(bytes, true, false) else {
        return Err(LockError::Number);
    };
    if n < 0 {
        return Err(LockError::Negative);
    }
    let ok = if op == 0xb1 {
        cltv_ok(n, lock_time, sequence)
    } else {
        csv_ok(n, version, sequence)
    };
    if ok {
        Ok(())
    } else {
        Err(LockError::Unsatisfied)
    }
}

/// Pure BIP 65 (`OP_CHECKLOCKTIMEVERIFY`) operand check after activation and 5-byte decoding.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> spec_cltv_condition(n, lock_time, sequence),
))]
pub fn cltv_ok(n: i64, lock_time: u32, sequence: u32) -> bool {
    let tx_lock = lock_time as i64;
    n >= 0
        && (tx_lock < 500_000_000) == (n < 500_000_000)
        && n <= tx_lock
        && sequence != 0xffff_ffff
}

/// Pure BIP 112 (`OP_CHECKSEQUENCEVERIFY`) operand check after activation and 5-byte decoding.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> spec_csv_condition(n, version, sequence),
))]
pub fn csv_ok(n: i64, version: u32, sequence: u32) -> bool {
    if n < 0 {
        return false;
    }
    let op = n as u64;
    if (op & 0x8000_0000) != 0 {
        return true;
    }
    let tx_seq = sequence as u64;
    if version < 2 || (tx_seq & 0x8000_0000) != 0 {
        return false;
    }
    let tx_masked = tx_seq & 0x0040_ffff;
    let op_masked = op & 0x0040_ffff;
    (tx_masked & 0x0040_0000) == (op_masked & 0x0040_0000) && op_masked <= tx_masked
}

#[cfg(test)]
mod tests {
    use super::*;

    const THRESHOLD: u32 = 500_000_000;
    const SEQUENCE_FINAL: u32 = 0xffff_ffff;

    #[test]
    fn cltv_boundaries() {
        // Negative operands always fail.
        assert!(!cltv_ok(-1, 0, 0));
        assert!(!cltv_ok(-1, THRESHOLD, 0));
        assert!(!cltv_ok(i64::MIN, u32::MAX, 0));

        // Zero, height, threshold boundary, and type mismatch.
        assert!(cltv_ok(0, 0, SEQUENCE_FINAL - 1));
        assert!(!cltv_ok(0, 0, SEQUENCE_FINAL));
        assert!(!cltv_ok(0, THRESHOLD, 0));
        assert!(cltv_ok(388_381, 388_381, SEQUENCE_FINAL - 1));
        assert!(!cltv_ok(388_381, 388_380, SEQUENCE_FINAL - 1));
        assert!(cltv_ok(i64::from(THRESHOLD - 1), THRESHOLD - 1, 0));
        assert!(cltv_ok(i64::from(THRESHOLD), THRESHOLD, 0));
        assert!(!cltv_ok(i64::from(THRESHOLD - 1), THRESHOLD, 0));
        assert!(!cltv_ok(i64::from(THRESHOLD), THRESHOLD - 1, 0));

        // Final sequence fails even when lock_time matches.
        assert!(!cltv_ok(i64::from(THRESHOLD), THRESHOLD, SEQUENCE_FINAL));
        assert!(!cltv_ok(i64::from(u32::MAX), u32::MAX, SEQUENCE_FINAL));

        // Upper u32, 5-byte CScriptNum, and i64::MAX limits.
        assert!(cltv_ok(i64::from(u32::MAX), u32::MAX, SEQUENCE_FINAL - 1));
        assert!(!cltv_ok(i64::from(u32::MAX), u32::MAX - 1, 0));
        assert!(!cltv_ok(i64::from(u32::MAX) + 1, u32::MAX, 0));
        assert!(!cltv_ok(0x007f_ffff_ffff, u32::MAX, 0));
        assert!(!cltv_ok(i64::MAX, u32::MAX, 0));
    }

    #[test]
    fn csv_boundaries() {
        // Negative operands fail before checking the operand disable bit.
        assert!(!csv_ok(-1, 2, 0));
        assert!(!csv_ok(-1, 0, SEQUENCE_FINAL));
        assert!(!csv_ok(-0x8000_0000, 2, 0));
        assert!(!csv_ok(i64::MIN, 2, 0));

        // Non-negative operand with disable bit (bit 31) skips version and sequence checks.
        assert!(csv_ok(0x8000_0000, 0, SEQUENCE_FINAL));
        assert!(csv_ok(0x8000_0000, 1, SEQUENCE_FINAL));
        assert!(csv_ok(0x007f_ffff_ffff, 0, SEQUENCE_FINAL));
        assert!(csv_ok(i64::MAX, 0, SEQUENCE_FINAL));

        // Exact unsigned version comparison: 0 and 1 fail, >= 2 (including high bit set) pass.
        assert!(!csv_ok(0, 0, 0));
        assert!(!csv_ok(0, 1, 0));
        assert!(csv_ok(0, 2, 0));
        assert!(!csv_ok(10, 1, 10));
        assert!(csv_ok(10, 2, 10));
        assert!(csv_ok(10, 0x8000_0000, 10));
        assert!(csv_ok(10, u32::MAX, 10));

        // Input sequence disable bit fails when operand is enabled.
        assert!(!csv_ok(0, 2, 0x8000_0000));
        assert!(!csv_ok(10, 2, 0x8000_000a));
        assert!(!csv_ok(0, 2, SEQUENCE_FINAL));

        // Type flag matching and masked value ordering under 0x0040_ffff.
        assert!(csv_ok(0x0000_ffff, 2, 0x0000_ffff));
        assert!(!csv_ok(0x0000_000b, 2, 0x0000_000a));
        assert!(csv_ok(0x0040_0000, 2, 0x0040_0000));
        assert!(csv_ok(0x0040_000a, 2, 0x0040_000a));
        assert!(!csv_ok(0x0040_000b, 2, 0x0040_000a));
        assert!(csv_ok(0x0040_ffff, 2, 0x0040_ffff));
        assert!(!csv_ok(0x0000_000a, 2, 0x0040_000a));
        assert!(!csv_ok(0x0040_000a, 2, 0x0000_000a));
        assert!(!csv_ok(0x0000_0000, 2, 0x0040_0000));
        assert!(!csv_ok(0x0040_0000, 2, 0x0000_ffff));

        // Unassigned bits and bits above 31 (with bit 31 clear) mask away.
        assert!(csv_ok(0x0001_0000_000a, 2, 0x7fbf_000a));
        assert!(!csv_ok(0x0001_0000_000a, 2, 0x0000_0009));
        assert!(csv_ok(0x7fff_ffff_7fbf_000a, 2, 0x0000_000a));
        assert!(csv_ok(0x0040_000a, 2, 0x7fff_000a));
        assert!(csv_ok(0x0000_ffff, 2, 0x7fbf_ffff));
    }
}
