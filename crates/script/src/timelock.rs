use crate::Error;
use crate::operand::{LockError, decide};

#[cfg(test)]
const OP_CHECKLOCKTIMEVERIFY: u8 = 0xb1;
#[cfg(test)]
const OP_CHECKSEQUENCEVERIFY: u8 = 0xb2;
#[cfg(test)]
const SEQUENCE_FINAL: u32 = u32::MAX;

/// Validates a reached BIP 65 (`OP_CHECKLOCKTIMEVERIFY`) or BIP 112 (`OP_CHECKSEQUENCEVERIFY`)
/// consensus opcode without mutating the stack or applying policy checks.
pub fn check_lock(
    op: u8,
    top: Option<&[u8]>,
    version: u32,
    lock_time: u32,
    sequence: u32,
    cltv: bool,
    csv: bool,
) -> Result<(), Error> {
    decide(op, top, version, lock_time, sequence, cltv, csv).map_err(|err| match err {
        LockError::Missing => Error::Invalid("INVALID_STACK_OPERATION"),
        LockError::Number => Error::Invalid("SCRIPTNUM"),
        LockError::Negative => Error::Invalid("NEGATIVE_LOCKTIME"),
        LockError::Unsatisfied => Error::Invalid("UNSATISFIED_LOCKTIME"),
        LockError::NotLock => Error::Unsupported("not a timelock opcode"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_timelock_opcodes_and_respects_activation() {
        for op in [0x00, 0xb0, 0xb3, 0xff] {
            assert_eq!(
                check_lock(op, None, 2, 0, 0, false, false),
                Err(Error::Unsupported("not a timelock opcode"))
            );
            assert_eq!(
                check_lock(op, Some(&[1]), 2, 1, 0, true, true),
                Err(Error::Unsupported("not a timelock opcode"))
            );
        }
        // Inactive CLTV / CSV act as NOPs even on empty stack, oversize, negative, or final inputs.
        for top in [None, Some(&[0u8; 6][..]), Some(&[0x81][..])] {
            assert_eq!(
                check_lock(
                    OP_CHECKLOCKTIMEVERIFY,
                    top,
                    1,
                    0,
                    SEQUENCE_FINAL,
                    false,
                    true
                ),
                Ok(())
            );
            assert_eq!(
                check_lock(
                    OP_CHECKSEQUENCEVERIFY,
                    top,
                    1,
                    0,
                    SEQUENCE_FINAL,
                    true,
                    false
                ),
                Ok(())
            );
        }
        assert_eq!(
            check_lock(OP_CHECKLOCKTIMEVERIFY, None, 2, 0, 0, true, false),
            Err(Error::Invalid("INVALID_STACK_OPERATION"))
        );
        assert_eq!(
            check_lock(OP_CHECKSEQUENCEVERIFY, None, 2, 0, 0, false, true),
            Err(Error::Invalid("INVALID_STACK_OPERATION"))
        );
    }

    #[test]
    fn negative_zero_and_non_minimal_operands_skip_policy_checks() {
        let zeros: &[&[u8]] = &[
            &[],
            &[0x00],
            &[0x80],
            &[0x00, 0x80],
            &[0x00, 0x00, 0x00, 0x00, 0x80],
        ];
        for &z in zeros {
            assert_eq!(
                check_lock(
                    OP_CHECKLOCKTIMEVERIFY,
                    Some(z),
                    1,
                    0,
                    SEQUENCE_FINAL - 1,
                    true,
                    false
                ),
                Ok(())
            );
            assert_eq!(
                check_lock(OP_CHECKSEQUENCEVERIFY, Some(z), 2, 0, 0, false, true),
                Ok(())
            );
        }
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0x01, 0x00]),
                1,
                1,
                0,
                true,
                false
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a, 0x00]),
                2,
                0,
                10,
                false,
                true
            ),
            Ok(())
        );
        for &neg in &[&[0x81u8][..], &[0x01, 0x80][..]] {
            assert_eq!(
                check_lock(OP_CHECKLOCKTIMEVERIFY, Some(neg), 2, 10, 0, true, false),
                Err(Error::Invalid("NEGATIVE_LOCKTIME"))
            );
            assert_eq!(
                check_lock(OP_CHECKSEQUENCEVERIFY, Some(neg), 2, 0, 10, false, true),
                Err(Error::Invalid("NEGATIVE_LOCKTIME"))
            );
        }
    }

    #[test]
    fn cltv_type_mismatch_finality_and_five_byte_limits() {
        let h_max = &[0xff, 0x64, 0xcd, 0x1d]; // 499_999_999
        let t_min = &[0x00, 0x65, 0xcd, 0x1d]; // 500_000_000
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0x1d, 0xed, 0x05]),
                1,
                388_381,
                SEQUENCE_FINAL - 1,
                true,
                false
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0x1d, 0xed, 0x05]),
                1,
                388_380,
                SEQUENCE_FINAL - 1,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(h_max),
                1,
                499_999_999,
                0,
                true,
                false
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(t_min),
                1,
                500_000_000,
                0,
                true,
                false
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(h_max),
                1,
                500_000_000,
                0,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(t_min),
                1,
                499_999_999,
                0,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[]),
                1,
                0,
                SEQUENCE_FINAL,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        // 5-byte boundaries: u32::MAX passes at u32::MAX; 2^32 and 2^39-1 fail unsatisfied; 6-byte overflows.
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0xff, 0xff, 0xff, 0xff, 0x00]),
                1,
                u32::MAX,
                0,
                true,
                false
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0xff, 0xff, 0xff, 0xff, 0x00]),
                1,
                u32::MAX - 1,
                0,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0x00, 0x00, 0x00, 0x00, 0x01]),
                1,
                u32::MAX,
                0,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0xff, 0xff, 0xff, 0xff, 0x7f]),
                1,
                u32::MAX,
                0,
                true,
                false
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0xff, 0xff, 0xff, 0xff, 0xff]),
                1,
                u32::MAX,
                0,
                true,
                false
            ),
            Err(Error::Invalid("NEGATIVE_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKLOCKTIMEVERIFY,
                Some(&[0x00; 6]),
                1,
                u32::MAX,
                0,
                true,
                false
            ),
            Err(Error::Invalid("SCRIPTNUM"))
        );
    }

    #[test]
    fn csv_disabled_operand_type_mismatch_version_and_five_byte_limits() {
        // Operand disable flag (bit 31) skips version and input sequence checks.
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x00, 0x00, 0x00, 0x80, 0x00]),
                1,
                0,
                SEQUENCE_FINAL,
                false,
                true
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0xff, 0xff, 0xff, 0xff, 0x7f]),
                0,
                0,
                SEQUENCE_FINAL,
                false,
                true
            ),
            Ok(())
        );
        // Negative check and 5-byte limit precede operand disable flag.
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x00, 0x00, 0x00, 0x80, 0x80]),
                2,
                0,
                0,
                false,
                true
            ),
            Err(Error::Invalid("NEGATIVE_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x00, 0x00, 0x00, 0x80, 0x00, 0x00]),
                2,
                0,
                0,
                false,
                true
            ),
            Err(Error::Invalid("SCRIPTNUM"))
        );
        // Version < 2 and input disable flag fail when operand is active; unsigned version >= 2 passes.
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a]),
                1,
                0,
                0x0000_000a,
                false,
                true
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a]),
                0x8000_0000,
                0,
                0x0000_000a,
                false,
                true
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a]),
                2,
                0,
                0x8000_000a,
                false,
                true
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        // Type mismatch and value ordering under 0x0040_ffff mask.
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a]),
                2,
                0,
                0x0040_000a,
                false,
                true
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a, 0x00, 0x40]),
                2,
                0,
                0x0000_000a,
                false,
                true
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a, 0x00, 0x40]),
                2,
                0,
                0x0040_000a,
                false,
                true
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0b, 0x00, 0x40]),
                2,
                0,
                0x0040_000a,
                false,
                true
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
        // Bits above 31 (with bit 31 clear) and unassigned bits mask away under 0x0040_ffff.
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a, 0x00, 0x00, 0x00, 0x01]),
                2,
                0,
                0x7fbf_000a,
                false,
                true
            ),
            Ok(())
        );
        assert_eq!(
            check_lock(
                OP_CHECKSEQUENCEVERIFY,
                Some(&[0x0a, 0x00, 0x00, 0x00, 0x01]),
                2,
                0,
                0x0000_0009,
                false,
                true
            ),
            Err(Error::Invalid("UNSATISFIED_LOCKTIME"))
        );
    }
}
