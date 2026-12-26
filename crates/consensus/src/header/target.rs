use core::cmp::Ordering;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const POW_LIMIT_MAINNET: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00,
];

pub const POW_LIMIT_REGTEST: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetError {
    Negative,
    Overflow,
    Zero,
    ExceedsPowLimit,
    HighHash,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == (bits as int) / 0x0100_0000,
))]
fn compact_size(bits: u32) -> u8 {
    (bits / 0x0100_0000) as u8
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == (bits as int) % 0x0080_0000,
        result <= 0x007f_ffff,
))]
fn compact_raw(bits: u32) -> u32 {
    bits % 0x0080_0000
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (((bits as int) / 0x0080_0000) % 2 != 0),
))]
fn compact_sign_bit(bits: u32) -> bool {
    !(bits / 0x0080_0000).is_multiple_of(2)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        raw <= 0x007f_ffff,
    ensures
        result <= raw,
        result <= 0x007f_ffff,
        size == 0 ==> result == 0,
        size == 1 ==> result as int == (raw as int) / 0x1_0000,
        size == 2 ==> result as int == (raw as int) / 0x100,
        size >= 3 ==> result == raw,
))]
fn compact_word(size: u8, raw: u32) -> u32 {
    match size {
        0 => 0,
        1 => raw / 0x1_0000,
        2 => raw / 0x100,
        _ => raw,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (word != 0 && sign_bit),
))]
fn compact_is_negative(word: u32, sign_bit: bool) -> bool {
    word != 0 && sign_bit
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            word != 0
            && (size > 34 || (word > 0xff && size > 33) || (word > 0xffff && size > 32))
        ),
        !result && word != 0 ==> (
            size <= 34
            && (size == 34 ==> word <= 0xff)
            && (size == 33 ==> word <= 0xffff)
        ),
))]
fn compact_is_overflow(size: u8, word: u32) -> bool {
    word != 0 && (size > 34 || (word > 0xff && size > 33) || (word > 0xffff && size > 32))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        size <= 34,
    ensures
        size <= 3 ==> result == 0,
        size > 3 ==> result as int == size as int - 3,
        result <= 31,
))]
fn compact_byte_shift(size: u8) -> u8 {
    size.saturating_sub(3)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        word <= 0x007f_ffff,
    ensures
        result.0 as int == (word as int) % 0x100,
        result.1 as int == ((word as int) / 0x100) % 0x100,
        result.2 as int == ((word as int) / 0x100) / 0x100,
        result.0 as int + result.1 as int * 0x100 + result.2 as int * 0x1_0000 == word as int,
))]
fn split_word_le(word: u32) -> (u8, u8, u8) {
    let q = word / 0x100;
    ((word % 0x100) as u8, (q % 0x100) as u8, (q / 0x100) as u8)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        shift <= 31,
    ensures
        index == shift ==> result == b0,
        index as int == shift as int + 1 ==> result == b1,
        index as int == shift as int + 2 ==> result == b2,
        (index != shift
            && index as int != shift as int + 1
            && index as int != shift as int + 2) ==> result == 0,
))]
fn target_byte(index: u8, shift: u8, b0: u8, b1: u8, b2: u8) -> u8 {
    if index == shift {
        b0
    } else if index == shift + 1 {
        b1
    } else if index == shift + 2 {
        b2
    } else {
        0
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> (exists|k:int| 0 <= k < 32 && a@[k] > b@[k]
        && (forall|j:int| k < j < 32 ==> a@[j] == b@[j])),
))]
fn u256_le_gt(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut n = 32usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant n<=32, forall|j:int| n <= j < 32 ==> a@[j] == b@[j],
        decreases n,
    ))]
    while n > 0 {
        n -= 1;
        if a[n] != b[n] {
            return a[n] > b[n];
        }
    }
    false
}

pub fn cmp_u256_le(a: &[u8; 32], b: &[u8; 32]) -> Ordering {
    if u256_le_gt(a, b) {
        Ordering::Greater
    } else if u256_le_gt(b, a) {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

pub fn decode_compact(bits: u32) -> Result<[u8; 32], TargetError> {
    let size = compact_size(bits);
    let raw = compact_raw(bits);
    let sign_bit = compact_sign_bit(bits);
    let word = compact_word(size, raw);
    if compact_is_negative(word, sign_bit) {
        return Err(TargetError::Negative);
    }
    if compact_is_overflow(size, word) {
        return Err(TargetError::Overflow);
    }
    if word == 0 {
        return Err(TargetError::Zero);
    }
    let shift = compact_byte_shift(size);
    let (b0, b1, b2) = split_word_le(word);
    Ok([
        target_byte(0, shift, b0, b1, b2),
        target_byte(1, shift, b0, b1, b2),
        target_byte(2, shift, b0, b1, b2),
        target_byte(3, shift, b0, b1, b2),
        target_byte(4, shift, b0, b1, b2),
        target_byte(5, shift, b0, b1, b2),
        target_byte(6, shift, b0, b1, b2),
        target_byte(7, shift, b0, b1, b2),
        target_byte(8, shift, b0, b1, b2),
        target_byte(9, shift, b0, b1, b2),
        target_byte(10, shift, b0, b1, b2),
        target_byte(11, shift, b0, b1, b2),
        target_byte(12, shift, b0, b1, b2),
        target_byte(13, shift, b0, b1, b2),
        target_byte(14, shift, b0, b1, b2),
        target_byte(15, shift, b0, b1, b2),
        target_byte(16, shift, b0, b1, b2),
        target_byte(17, shift, b0, b1, b2),
        target_byte(18, shift, b0, b1, b2),
        target_byte(19, shift, b0, b1, b2),
        target_byte(20, shift, b0, b1, b2),
        target_byte(21, shift, b0, b1, b2),
        target_byte(22, shift, b0, b1, b2),
        target_byte(23, shift, b0, b1, b2),
        target_byte(24, shift, b0, b1, b2),
        target_byte(25, shift, b0, b1, b2),
        target_byte(26, shift, b0, b1, b2),
        target_byte(27, shift, b0, b1, b2),
        target_byte(28, shift, b0, b1, b2),
        target_byte(29, shift, b0, b1, b2),
        target_byte(30, shift, b0, b1, b2),
        target_byte(31, shift, b0, b1, b2),
    ])
}

pub fn derive_target(bits: u32, pow_limit: &[u8; 32]) -> Result<[u8; 32], TargetError> {
    match decode_compact(bits) {
        Ok(target) => {
            if u256_le_gt(&target, pow_limit) {
                Err(TargetError::ExceedsPowLimit)
            } else {
                Ok(target)
            }
        }
        Err(err) => Err(err),
    }
}

pub fn check_pow(
    hash: &[u8; 32],
    bits: u32,
    pow_limit: &[u8; 32],
) -> Result<[u8; 32], TargetError> {
    match derive_target(bits, pow_limit) {
        Ok(target) => {
            if u256_le_gt(hash, &target) {
                Err(TargetError::HighHash)
            } else {
                Ok(target)
            }
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_with(entries: &[(usize, u8)]) -> [u8; 32] {
        let mut out = [0u8; 32];
        for &(i, b) in entries {
            out[i] = b;
        }
        out
    }

    #[test]
    fn compact_decode_exact_vectors() {
        assert_eq!(decode_compact(0x0101_0000), Ok(target_with(&[(0, 0x01)])));
        assert_eq!(decode_compact(0x017f_ffff), Ok(target_with(&[(0, 0x7f)])));
        assert_eq!(
            decode_compact(0x0201_2345),
            Ok(target_with(&[(0, 0x23), (1, 0x01)]))
        );
        assert_eq!(
            decode_compact(0x0312_3456),
            Ok(target_with(&[(0, 0x56), (1, 0x34), (2, 0x12)]))
        );
        assert_eq!(
            decode_compact(0x0412_3456),
            Ok(target_with(&[(1, 0x56), (2, 0x34), (3, 0x12)]))
        );
        assert_eq!(
            decode_compact(0x1d00_ffff),
            Ok(target_with(&[(26, 0xff), (27, 0xff)]))
        );
        assert_eq!(
            decode_compact(0x207f_ffff),
            Ok(target_with(&[(29, 0xff), (30, 0xff), (31, 0x7f)]))
        );
        assert_eq!(
            decode_compact(0x2100_ffff),
            Ok(target_with(&[(30, 0xff), (31, 0xff)]))
        );
        assert_eq!(decode_compact(0x2200_00ff), Ok(target_with(&[(31, 0xff)])));
    }

    #[test]
    fn compact_sign_zero_and_overflow_boundaries() {
        let zeros = [
            0x0000_0000,
            0x007f_ffff,
            0x00ff_ffff,
            0x0100_ffff,
            0x0180_ffff,
            0x0200_00ff,
            0x0280_00ff,
            0x0300_0000,
            0x0380_0000,
            0x2300_0000,
            0xff00_0000,
            0xff80_0000,
        ];
        for bits in zeros {
            let size = compact_size(bits);
            let word = compact_word(size, compact_raw(bits));
            assert!(!compact_is_negative(word, compact_sign_bit(bits)));
            assert!(!compact_is_overflow(size, word));
            assert_eq!(decode_compact(bits), Err(TargetError::Zero));
        }
        for bits in [
            0x0181_0000,
            0x0280_0100,
            0x0380_0001,
            0x1d80_ffff,
            0x2080_0001,
        ] {
            assert_eq!(decode_compact(bits), Err(TargetError::Negative));
        }
        for bits in [0x2101_0000, 0x2200_0100, 0x2300_0001, 0xff7f_ffff] {
            assert_eq!(decode_compact(bits), Err(TargetError::Overflow));
        }
        for bits in [0x2181_0000, 0x2380_0001, 0xffff_ffff] {
            let size = compact_size(bits);
            let word = compact_word(size, compact_raw(bits));
            assert!(compact_is_negative(word, compact_sign_bit(bits)));
            assert!(compact_is_overflow(size, word));
            assert!(decode_compact(bits).is_err());
        }
    }

    #[test]
    fn pow_limit_mainnet_and_regtest() {
        assert!(derive_target(0x1d00_ffff, &POW_LIMIT_MAINNET).is_ok());
        assert!(derive_target(0x1c7f_ffff, &POW_LIMIT_MAINNET).is_ok());
        assert_eq!(
            derive_target(0x1d01_0000, &POW_LIMIT_MAINNET),
            Err(TargetError::ExceedsPowLimit)
        );
        assert_eq!(
            derive_target(0x207f_ffff, &POW_LIMIT_MAINNET),
            Err(TargetError::ExceedsPowLimit)
        );

        assert!(derive_target(0x207f_ffff, &POW_LIMIT_REGTEST).is_ok());
        assert!(derive_target(0x2100_7fff, &POW_LIMIT_REGTEST).is_ok());
        assert!(derive_target(0x2200_007f, &POW_LIMIT_REGTEST).is_ok());
        assert_eq!(
            derive_target(0x2100_8000, &POW_LIMIT_REGTEST),
            Err(TargetError::ExceedsPowLimit)
        );
        assert_eq!(
            derive_target(0x2200_0080, &POW_LIMIT_REGTEST),
            Err(TargetError::ExceedsPowLimit)
        );
        assert_eq!(
            derive_target(0x2100_ffff, &POW_LIMIT_REGTEST),
            Err(TargetError::ExceedsPowLimit)
        );
        assert_eq!(
            derive_target(0x2200_00ff, &POW_LIMIT_REGTEST),
            Err(TargetError::ExceedsPowLimit)
        );
    }

    #[test]
    fn pow_comparison_endianness_and_precedence() {
        let target = derive_target(0x1d00_ffff, &POW_LIMIT_MAINNET).unwrap();
        let mut target_plus_1 = target;
        target_plus_1[0] = 0x01;
        let mut target_minus_1 = [0xff; 32];
        target_minus_1[26] = 0xfe;
        target_minus_1[27] = 0xff;
        target_minus_1[28..32].fill(0);

        assert_eq!(
            check_pow(&target, 0x1d00_ffff, &POW_LIMIT_MAINNET),
            Ok(target)
        );
        assert_eq!(
            check_pow(&target_minus_1, 0x1d00_ffff, &POW_LIMIT_MAINNET),
            Ok(target)
        );
        assert_eq!(
            check_pow(&target_plus_1, 0x1d00_ffff, &POW_LIMIT_MAINNET),
            Err(TargetError::HighHash)
        );
        assert_eq!(
            check_pow(&target_with(&[(31, 0x01)]), 0x1d00_ffff, &POW_LIMIT_MAINNET),
            Err(TargetError::HighHash)
        );

        assert_eq!(
            cmp_u256_le(&target_with(&[(8, 1)]), &target_with(&[(7, 0xff)])),
            Ordering::Greater
        );
        assert_eq!(
            cmp_u256_le(&target_with(&[(15, 0xff)]), &target_with(&[(16, 1)])),
            Ordering::Less
        );
        assert_eq!(
            cmp_u256_le(&target_with(&[(24, 1)]), &target_with(&[(23, 0xff)])),
            Ordering::Greater
        );
        assert_eq!(cmp_u256_le(&target, &target), Ordering::Equal);

        let max_hash = [0xff; 32];
        assert_eq!(
            check_pow(&max_hash, 0x2300_0001, &POW_LIMIT_MAINNET),
            Err(TargetError::Overflow)
        );
        assert_eq!(
            check_pow(&max_hash, 0x1d80_ffff, &POW_LIMIT_MAINNET),
            Err(TargetError::Negative)
        );
        assert_eq!(
            check_pow(&max_hash, 0x0000_0000, &POW_LIMIT_MAINNET),
            Err(TargetError::Zero)
        );
        assert_eq!(
            check_pow(&max_hash, 0x1d01_0000, &POW_LIMIT_MAINNET),
            Err(TargetError::ExceedsPowLimit)
        );
        assert_eq!(
            check_pow(&max_hash, 0x2100_8000, &POW_LIMIT_REGTEST),
            Err(TargetError::ExceedsPowLimit)
        );
    }
}
