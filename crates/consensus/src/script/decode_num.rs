//! Bitcoin Script sign-magnitude integer decoding (`no_std`, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Error returned when decoding a Bitcoin Script integer (`CScriptNum`) fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Input exceeds the allowed byte-length limit (4 bytes by default, 5 when `five` is set).
    Overflow,
    /// Input is not minimally encoded when minimal encoding is required.
    NonMinimal,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn spec_max_len(five: bool) -> int {
        if five { 5 } else { 4 }
    }

    pub open spec fn spec_min_value(five: bool) -> int {
        if five { -549_755_813_887 } else { -2_147_483_647 }
    }

    pub open spec fn spec_max_value(five: bool) -> int {
        if five { 549_755_813_887 } else { 2_147_483_647 }
    }

    pub open spec fn spec_is_minimal(bytes: Seq<u8>) -> bool {
        bytes.len() == 0
            || (bytes[bytes.len() - 1] != 0x00u8 && bytes[bytes.len() - 1] != 0x80u8)
            || (bytes.len() >= 2 && bytes[bytes.len() - 2] >= 0x80u8)
    }

    pub open spec fn spec_byte_sign_neg(b: u8) -> bool {
        b >= 0x80
    }

    pub open spec fn spec_byte_mag7(b: u8) -> int {
        if b >= 0x80 {
            (b as int) - 0x80
        } else {
            b as int
        }
    }

    /// Little-endian sign-magnitude integer value for inputs of length `0..=5`
    /// (`0` for empty, positive/negative zero, or lengths outside `0..=5`).
    pub open spec fn spec_num_value(bytes: Seq<u8>) -> int {
        if bytes.len() == 0 {
            0
        } else if bytes.len() == 1 {
            let mag = spec_byte_mag7(bytes[0]);
            if spec_byte_sign_neg(bytes[0]) { -mag } else { mag }
        } else if bytes.len() == 2 {
            let mag = (bytes[0] as int) + spec_byte_mag7(bytes[1]) * 256;
            if spec_byte_sign_neg(bytes[1]) { -mag } else { mag }
        } else if bytes.len() == 3 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + spec_byte_mag7(bytes[2]) * 65_536;
            if spec_byte_sign_neg(bytes[2]) { -mag } else { mag }
        } else if bytes.len() == 4 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + (bytes[2] as int) * 65_536
                + spec_byte_mag7(bytes[3]) * 16_777_216;
            if spec_byte_sign_neg(bytes[3]) { -mag } else { mag }
        } else if bytes.len() == 5 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + (bytes[2] as int) * 65_536
                + (bytes[3] as int) * 16_777_216
                + spec_byte_mag7(bytes[4]) * 4_294_967_296;
            if spec_byte_sign_neg(bytes[4]) { -mag } else { mag }
        } else {
            0
        }
    }

    pub open spec fn spec_is_valid(bytes: Seq<u8>, five: bool, require_minimal: bool) -> bool {
        bytes.len() <= spec_max_len(five) && (!require_minimal || spec_is_minimal(bytes))
    }

    pub open spec fn spec_decode(
        bytes: Seq<u8>,
        five: bool,
        require_minimal: bool,
    ) -> Result<i64, DecodeError> {
        if bytes.len() > spec_max_len(five) {
            Err(DecodeError::Overflow)
        } else if require_minimal && !spec_is_minimal(bytes) {
            Err(DecodeError::NonMinimal)
        } else {
            Ok(spec_num_value(bytes) as i64)
        }
    }

    /// For every `0..=4` byte input (minimal or non-minimal), `spec_num_value` agrees with
    /// `crate::fragment::spec_script_num_4_value`.
    pub proof fn lemma_num_value_matches_fragment_4(bytes: Seq<u8>)
        requires
            bytes.len() <= 4,
        ensures
            spec_num_value(bytes) == crate::fragment::spec_script_num_4_value(bytes),
    {
    }

    /// Every input within the active length bound decodes within the signed 4-byte or 5-byte range.
    pub proof fn lemma_num_value_bounds(bytes: Seq<u8>, five: bool)
        requires
            bytes.len() <= spec_max_len(five),
        ensures
            spec_min_value(five) <= spec_num_value(bytes)
                && spec_num_value(bytes) <= spec_max_value(five),
    {
    }

    /// Non-empty positive and negative zero encodings within the length bound are non-minimal
    /// and decode to `0` when minimal encoding is not required.
    pub proof fn lemma_zero_encodings(bytes: Seq<u8>, five: bool)
        requires
            1 <= bytes.len() && bytes.len() <= spec_max_len(five),
            forall|i: int| 0 <= i && i < bytes.len() - 1 ==> #[trigger] bytes[i] == 0u8,
            bytes[bytes.len() - 1] == 0x00u8 || bytes[bytes.len() - 1] == 0x80u8,
        ensures
            !spec_is_minimal(bytes),
            spec_num_value(bytes) == 0,
            spec_decode(bytes, five, false) == Ok(0i64),
            spec_decode(bytes, five, true) == Err(DecodeError::NonMinimal),
    {
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == spec_byte_mag7(b),
        result <= 0x7fu8,
))]
fn byte_mag7(b: u8) -> u8 {
    if b >= 0x80 { b - 0x80 } else { b }
}

/// Decodes a little-endian sign-magnitude Bitcoin Script integer (`CScriptNum`).
///
/// Enforces the byte-length bound (`<= 4`, or `<= 5` when `five` is `true`) before checking
/// minimality when `require_minimal` is `true`. Negative zero decodes to `0` when
/// `require_minimal` is `false`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_decode(bytes@, five, require_minimal),
        (match result { Ok(_) => true, Err(_) => false })
            <==> spec_is_valid(bytes@, five, require_minimal),
        result == Err(DecodeError::Overflow) <==> bytes@.len() > spec_max_len(five),
        result == Err(DecodeError::NonMinimal) <==> (
            bytes@.len() <= spec_max_len(five)
            && require_minimal
            && !spec_is_minimal(bytes@)
        ),
        bytes@.len() <= 4 ==> spec_num_value(bytes@)
            == crate::fragment::spec_script_num_4_value(bytes@),
        match result {
            Ok(v) => {
                &&& v as int == spec_num_value(bytes@)
                &&& spec_min_value(five) <= v as int
                &&& v as int <= spec_max_value(five)
                &&& (bytes@.len() <= 4
                    ==> v as int == crate::fragment::spec_script_num_4_value(bytes@))
            }
            Err(_) => true,
        },
))]
pub fn decode(bytes: &[u8], five: bool, require_minimal: bool) -> Result<i64, DecodeError> {
    let max_len: usize = if five { 5 } else { 4 };
    let len = bytes.len();
    if len > max_len {
        return Err(DecodeError::Overflow);
    }
    if require_minimal && !crate::truth::is_minimal(bytes) {
        return Err(DecodeError::NonMinimal);
    }
    if len == 0 {
        return Ok(0);
    }
    if len == 1 {
        let b0 = bytes[0];
        let mag = byte_mag7(b0) as i64;
        if b0 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else if len == 2 {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let mag = (b0 as i64) + (byte_mag7(b1) as i64) * 256;
        if b1 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else if len == 3 {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let mag = (b0 as i64) + (b1 as i64) * 256 + (byte_mag7(b2) as i64) * 65_536;
        if b2 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else if len == 4 {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let b3 = bytes[3];
        let mag = (b0 as i64)
            + (b1 as i64) * 256
            + (b2 as i64) * 65_536
            + (byte_mag7(b3) as i64) * 16_777_216;
        if b3 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let b3 = bytes[3];
        let b4 = bytes[4];
        let mag = (b0 as i64)
            + (b1 as i64) * 256
            + (b2 as i64) * 65_536
            + (b3 as i64) * 16_777_216
            + (byte_mag7(b4) as i64) * 4_294_967_296;
        if b4 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    }
}
