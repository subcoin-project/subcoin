use core::error::Error;
use core::fmt;

/// Default maximum encoded byte length for Script numeric operands (Core `nDefaultMaxNumSize`).
pub const DEFAULT_MAX_NUM_SIZE: usize = 4;

/// Maximum encoded byte length for BIP 65 (CLTV) and BIP 112 (CSV) locktime operands.
pub const LOCKTIME_MAX_NUM_SIZE: usize = 5;

/// Maximum minimal sign-magnitude length of any `i64` (`i64::MIN` encodes in 9 bytes).
pub const MAX_SERIALIZED_LEN: usize = 9;

/// Canonical Script boolean `false` encoding (empty byte string).
pub const BOOL_FALSE: &[u8] = &[];

/// Canonical Script boolean `true` encoding (`0x01`).
pub const BOOL_TRUE: &[u8] = &[0x01];

pub use crate::decode_num::DecodeError as ScriptNumError;

impl fmt::Display for ScriptNumError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("script number overflow"),
            Self::NonMinimal => f.write_str("non-minimally encoded script number"),
        }
    }
}

impl Error for ScriptNumError {}

/// Stack-allocated minimal sign-magnitude byte representation of a `ScriptNum`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptNumBytes {
    buf: [u8; MAX_SERIALIZED_LEN],
    len: usize,
}

impl ScriptNumBytes {
    /// Returns the serialized bytes as a slice.
    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Returns the number of serialized bytes (`0..=9`).
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the encoding is empty (value `0`).
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl AsRef<[u8]> for ScriptNumBytes {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

/// Returns the canonical Script byte slice for a boolean (`&[0x01]` or `&[]`).
pub const fn bool_bytes(value: bool) -> &'static [u8] {
    if value { BOOL_TRUE } else { BOOL_FALSE }
}

pub use crate::truth::{cast_to_bool, is_minimal};

/// Signed 64-bit integer with Bitcoin Core `CScriptNum` sign-magnitude encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScriptNum {
    value: i64,
}

impl ScriptNum {
    /// Script integer zero.
    pub const ZERO: Self = Self { value: 0 };

    /// Script integer one.
    pub const ONE: Self = Self { value: 1 };

    /// Wraps an `i64` as a `ScriptNum`.
    pub const fn new(value: i64) -> Self {
        Self { value }
    }

    /// Parses a standard 4-byte maximum Script integer (`DEFAULT_MAX_NUM_SIZE`).
    pub fn from_bytes(bytes: &[u8], require_minimal: bool) -> Result<Self, ScriptNumError> {
        crate::decode_num::decode(bytes, false, require_minimal).map(Self::new)
    }

    /// Parses a 5-byte maximum Script integer for BIP 65 / BIP 112 (`LOCKTIME_MAX_NUM_SIZE`).
    pub fn from_bytes_5(bytes: &[u8], require_minimal: bool) -> Result<Self, ScriptNumError> {
        crate::decode_num::decode(bytes, true, require_minimal).map(Self::new)
    }

    /// Returns the underlying `i64` value (`CScriptNum::GetInt64`).
    pub const fn as_i64(self) -> i64 {
        self.value
    }

    /// Returns the value clamped to `[i32::MIN, i32::MAX]` (`CScriptNum::getint`).
    pub const fn as_i32_clamped(self) -> i32 {
        if self.value > i32::MAX as i64 {
            i32::MAX
        } else if self.value < i32::MIN as i64 {
            i32::MIN
        } else {
            self.value as i32
        }
    }

    /// Returns the minimal little-endian sign-magnitude serialization (`CScriptNum::getvch`).
    pub fn to_bytes(self) -> ScriptNumBytes {
        Self::serialize(self.value)
    }

    /// Minimally serializes any `i64` in little-endian sign-magnitude format (`CScriptNum::serialize`).
    pub fn serialize(value: i64) -> ScriptNumBytes {
        let (buf, len) = crate::encode_num::encode(value);
        ScriptNumBytes { buf, len }
    }

    /// Checked addition in signed 64-bit arithmetic.
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.value.checked_add(rhs.value) {
            Some(value) => Some(Self { value }),
            None => None,
        }
    }

    /// Checked subtraction in signed 64-bit arithmetic.
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.value.checked_sub(rhs.value) {
            Some(value) => Some(Self { value }),
            None => None,
        }
    }

    /// Checked negation in signed 64-bit arithmetic (`None` for `i64::MIN`).
    pub const fn checked_neg(self) -> Option<Self> {
        match self.value.checked_neg() {
            Some(value) => Some(Self { value }),
            None => None,
        }
    }

    /// Checked absolute value in signed 64-bit arithmetic (`None` for `i64::MIN`).
    pub const fn checked_abs(self) -> Option<Self> {
        match self.value.checked_abs() {
            Some(value) => Some(Self { value }),
            None => None,
        }
    }
}

impl From<i64> for ScriptNum {
    fn from(value: i64) -> Self {
        Self::new(value)
    }
}

impl From<bool> for ScriptNum {
    fn from(value: bool) -> Self {
        Self::new(if value { 1 } else { 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_and_negative_zero_encodings() {
        assert!(is_minimal(&[]));
        assert!(!cast_to_bool(&[]));
        assert_eq!(ScriptNum::from_bytes(&[], true), Ok(ScriptNum::ZERO));
        assert_eq!(ScriptNum::from_bytes(&[], false), Ok(ScriptNum::ZERO));
        assert_eq!(ScriptNum::from_bytes_5(&[], true), Ok(ScriptNum::ZERO));
        assert_eq!(ScriptNum::from_bytes_5(&[], false), Ok(ScriptNum::ZERO));
        assert_eq!(ScriptNum::ZERO.to_bytes().as_slice(), &[]);

        let non_minimal_zeros_le4: &[&[u8]] = &[
            &[0x00],
            &[0x80],
            &[0x00, 0x00],
            &[0x00, 0x80],
            &[0x00, 0x00, 0x00],
            &[0x00, 0x00, 0x80],
            &[0x00, 0x00, 0x00, 0x00],
            &[0x00, 0x00, 0x00, 0x80],
        ];
        for bytes in non_minimal_zeros_le4 {
            assert!(!is_minimal(bytes));
            assert!(!cast_to_bool(bytes));
            assert_eq!(
                ScriptNum::from_bytes(bytes, true),
                Err(ScriptNumError::NonMinimal)
            );
            assert_eq!(ScriptNum::from_bytes(bytes, false), Ok(ScriptNum::ZERO));
            assert_eq!(
                ScriptNum::from_bytes_5(bytes, true),
                Err(ScriptNumError::NonMinimal)
            );
            assert_eq!(ScriptNum::from_bytes_5(bytes, false), Ok(ScriptNum::ZERO));
        }

        // 5-byte zeros: overflow precedes minimal check on 4-byte parse.
        let non_minimal_zeros_5: &[&[u8]] = &[
            &[0x00, 0x00, 0x00, 0x00, 0x00],
            &[0x00, 0x00, 0x00, 0x00, 0x80],
        ];
        for bytes in non_minimal_zeros_5 {
            assert!(!is_minimal(bytes));
            assert!(!cast_to_bool(bytes));
            assert_eq!(
                ScriptNum::from_bytes(bytes, true),
                Err(ScriptNumError::Overflow)
            );
            assert_eq!(
                ScriptNum::from_bytes(bytes, false),
                Err(ScriptNumError::Overflow)
            );
            assert_eq!(
                ScriptNum::from_bytes_5(bytes, true),
                Err(ScriptNumError::NonMinimal)
            );
            assert_eq!(ScriptNum::from_bytes_5(bytes, false), Ok(ScriptNum::ZERO));
        }

        // 6-byte negative zero: false for CastToBool, overflow for 4-byte and 5-byte parse.
        let neg_zero_6 = [0x00, 0x00, 0x00, 0x00, 0x00, 0x80];
        assert!(!is_minimal(&neg_zero_6));
        assert!(!cast_to_bool(&neg_zero_6));
        assert_eq!(
            ScriptNum::from_bytes(&neg_zero_6, false),
            Err(ScriptNumError::Overflow)
        );
        assert_eq!(
            ScriptNum::from_bytes_5(&neg_zero_6, false),
            Err(ScriptNumError::Overflow)
        );
    }

    #[test]
    fn core_sign_magnitude_boundaries_4_byte() {
        let cases: &[(i64, &[u8])] = &[
            (0, &[]),
            (1, &[0x01]),
            (-1, &[0x81]),
            (16, &[0x10]),
            (-16, &[0x90]),
            (127, &[0x7f]),
            (-127, &[0xff]),
            (128, &[0x80, 0x00]),
            (-128, &[0x80, 0x80]),
            (255, &[0xff, 0x00]),
            (-255, &[0xff, 0x80]),
            (256, &[0x00, 0x01]),
            (-256, &[0x00, 0x81]),
            (32_767, &[0xff, 0x7f]),
            (-32_767, &[0xff, 0xff]),
            (32_768, &[0x00, 0x80, 0x00]),
            (-32_768, &[0x00, 0x80, 0x80]),
            (8_388_607, &[0xff, 0xff, 0x7f]),
            (-8_388_607, &[0xff, 0xff, 0xff]),
            (8_388_608, &[0x00, 0x00, 0x80, 0x00]),
            (-8_388_608, &[0x00, 0x00, 0x80, 0x80]),
            (500_000_000, &[0x00, 0x65, 0xcd, 0x1d]),
            (2_147_483_647, &[0xff, 0xff, 0xff, 0x7f]),
            (-2_147_483_647, &[0xff, 0xff, 0xff, 0xff]),
        ];

        for &(value, expected) in cases {
            let num = ScriptNum::new(value);
            let encoded = num.to_bytes();
            assert_eq!(encoded.as_slice(), expected);
            assert!(is_minimal(expected));
            assert_eq!(cast_to_bool(expected), value != 0);
            assert_eq!(ScriptNum::from_bytes(expected, true), Ok(num));
            assert_eq!(ScriptNum::from_bytes(expected, false), Ok(num));
            assert_eq!(ScriptNum::from_bytes_5(expected, true), Ok(num));
            assert_eq!(ScriptNum::from_bytes_5(expected, false), Ok(num));
        }
    }

    #[test]
    fn five_byte_parse_and_reachable_arithmetic_overflows() {
        let cases_5: &[(i64, &[u8])] = &[
            // OP_1ADD on max 4-byte positive (2^31 - 1) -> 2^31
            (2_147_483_648, &[0x00, 0x00, 0x00, 0x80, 0x00]),
            // OP_1SUB on min 4-byte negative (-(2^31 - 1)) -> -2^31
            (-2_147_483_648, &[0x00, 0x00, 0x00, 0x80, 0x80]),
            // OP_ADD of max + max -> 2^32 - 2
            (4_294_967_294, &[0xfe, 0xff, 0xff, 0xff, 0x00]),
            // OP_SUB of min - max -> -(2^32 - 2)
            (-4_294_967_294, &[0xfe, 0xff, 0xff, 0xff, 0x80]),
            // BIP 65 LOCKTIME_MAX (0xffff_ffff)
            (4_294_967_295, &[0xff, 0xff, 0xff, 0xff, 0x00]),
            // Max and min 5-byte signed integers (+/-(2^39 - 1))
            (549_755_813_887, &[0xff, 0xff, 0xff, 0xff, 0x7f]),
            (-549_755_813_887, &[0xff, 0xff, 0xff, 0xff, 0xff]),
        ];

        for &(value, expected) in cases_5 {
            let num = ScriptNum::new(value);
            let encoded = num.to_bytes();
            assert_eq!(encoded.as_slice(), expected);
            assert!(is_minimal(expected));
            assert!(cast_to_bool(expected));
            assert_eq!(
                ScriptNum::from_bytes(expected, true),
                Err(ScriptNumError::Overflow)
            );
            assert_eq!(
                ScriptNum::from_bytes(expected, false),
                Err(ScriptNumError::Overflow)
            );
            assert_eq!(ScriptNum::from_bytes_5(expected, true), Ok(num));
            assert_eq!(ScriptNum::from_bytes_5(expected, false), Ok(num));
        }

        // Beyond 5 bytes: +/-2^39 encode minimally to 6 bytes and fail both 4- and 5-byte parse.
        let pos_2_39 = ScriptNum::new(549_755_813_888).to_bytes();
        let neg_2_39 = ScriptNum::new(-549_755_813_888).to_bytes();
        assert_eq!(pos_2_39.as_slice(), &[0x00, 0x00, 0x00, 0x00, 0x80, 0x00]);
        assert_eq!(neg_2_39.as_slice(), &[0x00, 0x00, 0x00, 0x00, 0x80, 0x80]);
        assert!(is_minimal(pos_2_39.as_slice()));
        assert!(is_minimal(neg_2_39.as_slice()));
        assert_eq!(
            ScriptNum::from_bytes_5(pos_2_39.as_slice(), false),
            Err(ScriptNumError::Overflow)
        );
        assert_eq!(
            ScriptNum::from_bytes_5(neg_2_39.as_slice(), false),
            Err(ScriptNumError::Overflow)
        );
    }

    #[test]
    fn non_minimal_positive_and_negative_modes() {
        let non_minimal_le4: &[(&[u8], i64)] = &[
            (&[0x01, 0x00], 1),
            (&[0x01, 0x80], -1),
            (&[0x7f, 0x00], 127),
            (&[0x7f, 0x80], -127),
            (&[0x80, 0x00, 0x00], 128),
            (&[0x80, 0x00, 0x80], -128),
            (&[0x01, 0x00, 0x00, 0x00], 1),
            (&[0x01, 0x00, 0x00, 0x80], -1),
            (&[0xff, 0x7f, 0x00, 0x00], 32_767),
            (&[0xff, 0x7f, 0x00, 0x80], -32_767),
        ];
        for &(bytes, expected) in non_minimal_le4 {
            assert!(!is_minimal(bytes));
            assert!(cast_to_bool(bytes));
            assert_eq!(
                ScriptNum::from_bytes(bytes, true),
                Err(ScriptNumError::NonMinimal)
            );
            assert_eq!(
                ScriptNum::from_bytes(bytes, false),
                Ok(ScriptNum::new(expected))
            );
            assert_eq!(
                ScriptNum::from_bytes_5(bytes, true),
                Err(ScriptNumError::NonMinimal)
            );
            assert_eq!(
                ScriptNum::from_bytes_5(bytes, false),
                Ok(ScriptNum::new(expected))
            );
        }

        // 5-byte non-minimal: Overflow on 4-byte parse, NonMinimal on 5-byte minimal parse.
        let non_minimal_5: &[(&[u8], i64)] = &[
            (&[0x01, 0x00, 0x00, 0x00, 0x00], 1),
            (&[0x01, 0x00, 0x00, 0x00, 0x80], -1),
            (&[0xff, 0xff, 0xff, 0x7f, 0x00], 2_147_483_647),
            (&[0xff, 0xff, 0xff, 0x7f, 0x80], -2_147_483_647),
        ];
        for &(bytes, expected) in non_minimal_5 {
            assert!(!is_minimal(bytes));
            assert!(cast_to_bool(bytes));
            assert_eq!(
                ScriptNum::from_bytes(bytes, true),
                Err(ScriptNumError::Overflow)
            );
            assert_eq!(
                ScriptNum::from_bytes(bytes, false),
                Err(ScriptNumError::Overflow)
            );
            assert_eq!(
                ScriptNum::from_bytes_5(bytes, true),
                Err(ScriptNumError::NonMinimal)
            );
            assert_eq!(
                ScriptNum::from_bytes_5(bytes, false),
                Ok(ScriptNum::new(expected))
            );
        }
    }

    #[test]
    fn cast_to_bool_edges() {
        assert!(!cast_to_bool(bool_bytes(false)));
        assert!(cast_to_bool(bool_bytes(true)));
        assert_eq!(bool_bytes(false), &[]);
        assert_eq!(bool_bytes(true), &[0x01]);
        assert_eq!(
            ScriptNum::from(false).to_bytes().as_slice(),
            bool_bytes(false)
        );
        assert_eq!(
            ScriptNum::from(true).to_bytes().as_slice(),
            bool_bytes(true)
        );

        // 0x80 not in the last byte is truthy (+128); 0x81 in the last byte is truthy (-256).
        assert!(cast_to_bool(&[0x80, 0x00]));
        assert!(cast_to_bool(&[0x80, 0x80]));
        assert!(cast_to_bool(&[0x01, 0x80]));
        assert!(cast_to_bool(&[0x00, 0x81]));
        assert!(cast_to_bool(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x01]));
        assert!(!cast_to_bool(&[0x00; 16]));
    }

    #[test]
    fn i64_extremes_checked_ops_and_clamping() {
        let max = ScriptNum::new(i64::MAX);
        let neg_max = ScriptNum::new(-i64::MAX);
        let min = ScriptNum::new(i64::MIN);

        assert_eq!(
            max.to_bytes().as_slice(),
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]
        );
        assert_eq!(
            neg_max.to_bytes().as_slice(),
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]
        );
        assert_eq!(
            min.to_bytes().as_slice(),
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x80]
        );
        assert!(is_minimal(max.to_bytes().as_slice()));
        assert!(is_minimal(neg_max.to_bytes().as_slice()));
        assert!(is_minimal(min.to_bytes().as_slice()));

        assert_eq!(max.checked_add(ScriptNum::ONE), None);
        assert_eq!(min.checked_sub(ScriptNum::ONE), None);
        assert_eq!(min.checked_neg(), None);
        assert_eq!(min.checked_abs(), None);
        assert_eq!(neg_max.checked_abs(), Some(max));

        assert_eq!(ScriptNum::new(i32::MAX as i64).as_i32_clamped(), i32::MAX);
        assert_eq!(
            ScriptNum::new(i32::MAX as i64 + 1).as_i32_clamped(),
            i32::MAX
        );
        assert_eq!(max.as_i32_clamped(), i32::MAX);
        assert_eq!(ScriptNum::new(i32::MIN as i64).as_i32_clamped(), i32::MIN);
        assert_eq!(
            ScriptNum::new(i32::MIN as i64 - 1).as_i32_clamped(),
            i32::MIN
        );
        assert_eq!(min.as_i32_clamped(), i32::MIN);
    }

    #[test]
    fn reachable_4_byte_arithmetic_roundtrips_minimally_within_5_bytes() {
        let operands: &[i64] = &[
            0,
            1,
            -1,
            127,
            -127,
            128,
            -128,
            255,
            -255,
            256,
            -256,
            32_767,
            -32_767,
            32_768,
            -32_768,
            2_147_483_647,
            -2_147_483_647,
        ];

        for &a_val in operands {
            let a = ScriptNum::new(a_val);
            for result in [
                a.checked_add(ScriptNum::ONE).unwrap(),
                a.checked_sub(ScriptNum::ONE).unwrap(),
                a.checked_neg().unwrap(),
                a.checked_abs().unwrap(),
            ] {
                let bytes = result.to_bytes();
                assert!(bytes.len() <= LOCKTIME_MAX_NUM_SIZE);
                assert!(is_minimal(bytes.as_slice()));
                assert_eq!(cast_to_bool(bytes.as_slice()), result.as_i64() != 0);
                assert_eq!(ScriptNum::from_bytes_5(bytes.as_slice(), true), Ok(result));
            }

            for &b_val in operands {
                let b = ScriptNum::new(b_val);
                for result in [a.checked_add(b).unwrap(), a.checked_sub(b).unwrap()] {
                    let bytes = result.to_bytes();
                    assert!(bytes.len() <= LOCKTIME_MAX_NUM_SIZE);
                    assert!(is_minimal(bytes.as_slice()));
                    assert_eq!(cast_to_bool(bytes.as_slice()), result.as_i64() != 0);
                    assert_eq!(ScriptNum::from_bytes_5(bytes.as_slice(), true), Ok(result));
                }
            }
        }
    }
}
