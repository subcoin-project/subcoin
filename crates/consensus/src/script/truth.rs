//! Bitcoin Script integer minimality and boolean truthiness (`no_std`, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Returns `true` iff `bytes` is a minimally encoded Bitcoin Script integer (`CScriptNum`).
///
/// Empty is minimal (`0`); otherwise the most-significant byte must have non-zero magnitude
/// (`!= 0x00` and `!= 0x80`), unless a preceding byte has its sign bit set (`>= 0x80`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            bytes@.len() == 0
            || (bytes@[bytes@.len() - 1] != 0x00u8 && bytes@[bytes@.len() - 1] != 0x80u8)
            || (bytes@.len() >= 2 && bytes@[bytes@.len() - 2] >= 0x80u8)
        ),
))]
pub fn is_minimal(bytes: &[u8]) -> bool {
    let len = bytes.len();
    if len == 0 {
        return true;
    }
    let last = bytes[len - 1];
    (last != 0x00 && last != 0x80) || (len >= 2 && bytes[len - 2] >= 0x80)
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn truthy(bytes: Seq<u8>) -> bool {
        exists|k: int|
            0 <= k && k < bytes.len()
            && #[trigger] bytes[k] != 0u8
            && !(k == bytes.len() - 1 && bytes[k] == 0x80u8)

    }
}

/// Core CastToBool rejects empty data, zero and negative zero.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> truthy(bytes@),
))]
pub fn cast_to_bool(bytes: &[u8]) -> bool {
    let len = bytes.len();
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            len as int == bytes@.len(),
            i <= len,
            forall|k: int| 0 <= k && k < i as int ==> #[trigger] bytes@[k] == 0u8,
        decreases bytes@.len() - i,
    ))]
    while i < len {
        let b = bytes[i];
        if b != 0 {
            return !(i == len - 1 && b == 0x80);
        }
        i += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_zero_and_one_exhaustive() {
        assert!(is_minimal(&[]));
        assert!(!cast_to_bool(&[]));

        for b in 0u8..=255 {
            let expected = b != 0x00 && b != 0x80;
            assert_eq!(is_minimal(&[b]), expected);
            assert_eq!(cast_to_bool(&[b]), expected);
        }
    }

    #[test]
    fn length_two_boundaries() {
        let edge_bytes: [u8; 6] = [0x00, 0x01, 0x7f, 0x80, 0x81, 0xff];
        for prev in edge_bytes {
            for last in edge_bytes {
                let bytes = [prev, last];
                let expected_minimal = (last != 0x00 && last != 0x80) || prev >= 0x80;
                let expected_bool = prev != 0x00 || (last != 0x00 && last != 0x80);
                assert_eq!(is_minimal(&bytes), expected_minimal);
                assert_eq!(cast_to_bool(&bytes), expected_bool);
            }
        }
    }

    #[test]
    fn multi_byte_negative_zero_and_minimality_edges() {
        let zeros_and_neg_zeros: &[&[u8]] = &[
            &[0x00, 0x00, 0x00],
            &[0x00, 0x00, 0x80],
            &[0x00, 0x00, 0x00, 0x00],
            &[0x00, 0x00, 0x00, 0x80],
            &[0x00, 0x00, 0x00, 0x00, 0x00],
            &[0x00, 0x00, 0x00, 0x00, 0x80],
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x80],
            &[0x00; 16],
        ];
        for bytes in zeros_and_neg_zeros {
            assert!(!is_minimal(bytes));
            assert!(!cast_to_bool(bytes));
        }

        let mut neg_zero_16 = [0x00u8; 16];
        neg_zero_16[15] = 0x80;
        assert!(!is_minimal(&neg_zero_16));
        assert!(!cast_to_bool(&neg_zero_16));

        let minimal_truthy: &[&[u8]] = &[
            &[0x00, 0x80, 0x00],
            &[0x00, 0x80, 0x80],
            &[0x00, 0x00, 0x01],
            &[0x00, 0x00, 0x81],
            &[0x00, 0x00, 0x80, 0x00],
            &[0x00, 0x00, 0x80, 0x80],
            &[0xff, 0xff, 0xff, 0x7f],
            &[0xff, 0xff, 0xff, 0xff],
            &[0x00, 0x00, 0x00, 0x80, 0x00],
            &[0x00, 0x00, 0x00, 0x80, 0x80],
            &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x80],
        ];
        for bytes in minimal_truthy {
            assert!(is_minimal(bytes));
            assert!(cast_to_bool(bytes));
        }

        let non_minimal_truthy: &[&[u8]] = &[
            &[0x01, 0x00, 0x00],
            &[0x01, 0x00, 0x80],
            &[0x80, 0x00, 0x00],
            &[0x80, 0x00, 0x80],
            &[0x01, 0x00, 0x00, 0x00],
            &[0x01, 0x00, 0x00, 0x80],
            &[0xff, 0xff, 0xff, 0x7f, 0x00],
            &[0xff, 0xff, 0xff, 0x7f, 0x80],
        ];
        for bytes in non_minimal_truthy {
            assert!(!is_minimal(bytes));
            assert!(cast_to_bool(bytes));
        }

        // Non-final 0x80 is truthy even in long slices ending in 0x80.
        let mut mid_0x80 = [0x00u8; 16];
        mid_0x80[7] = 0x80;
        mid_0x80[15] = 0x80;
        assert!(!is_minimal(&mid_0x80));
        assert!(cast_to_bool(&mid_0x80));
    }
}
