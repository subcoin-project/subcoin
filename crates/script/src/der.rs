//! Lax ECDSA DER signature parsing (SH-06), pinned to Bitcoin Core v31.0
//! `ecdsa_signature_parse_der_lax` (`src/pubkey.cpp` lines 45-185).
//!
//! Verus contracts prove structural bounds, exact raw and zero-stripped `r`/`s`
//! offsets, loop termination, overflow-free indexing, and exact 64-byte `r || s`
//! (or `[0u8; 64]` on oversized stripped halves) output; `acc as usize` relies on
//! `usize` being at least 32 bits (matching Verus's 32/64-bit `usize` model).
//! Scalar range, low-S, sighash stripping, and BIP66 checks remain outside this module.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

/// First non-zero byte index in `input[start..end]`, or `end` if all bytes are zero.
pub open spec fn spec_skip_zeros(input: Seq<u8>, start: int, end: int) -> int
    decreases (if end > start { end - start } else { 0 }),
{
    if start >= end || input[start] != 0u8 {
        start
    } else {
        spec_skip_zeros(input, start + 1, end)
    }
}

/// Big-endian unsigned integer value of `input[start..end]`.
pub open spec fn spec_be_len(input: Seq<u8>, start: int, end: int) -> int
    decreases (if end > start { end - start } else { 0 }),
{
    if start >= end {
        0
    } else {
        spec_be_len(input, start, end - 1) * 256 + (input[end - 1] as int)
    }
}

/// Offset immediately after the outer SEQUENCE tag (`0x30`) and length header.
pub open spec fn spec_seq_body_start(input: Seq<u8>) -> Option<int> {
    if input.len() < 2 || input[0] != 0x30u8 {
        None
    } else if input[1] >= 0x80u8 {
        let ext: int = (input[1] as int) - 0x80;
        if ext > input.len() - 2 { None } else { Some(2 + ext) }
    } else {
        Some(2)
    }
}

/// Parses one lax DER INTEGER at `pos`, returning `Some((val_start, val_end))`.
pub open spec fn spec_parse_int(input: Seq<u8>, pos: int) -> Option<(int, int)> {
    if pos < 0 || pos > input.len() || input.len() - pos < 2 || input[pos] != 0x02u8 {
        None
    } else {
        let len_byte = input[pos + 1];
        let after_hdr: int = pos + 2;
        if len_byte >= 0x80u8 {
            let count: int = (len_byte as int) - 0x80;
            if count > input.len() - after_hdr {
                None
            } else {
                let len_end: int = after_hdr + count;
                let nz: int = spec_skip_zeros(input, after_hdr, len_end);
                if len_end - nz >= 4 {
                    None
                } else {
                    let len: int = spec_be_len(input, nz, len_end);
                    if len > input.len() - len_end { None } else { Some((len_end, len_end + len)) }
                }
            }
        } else {
            let len: int = len_byte as int;
            if len > input.len() - after_hdr { None } else { Some((after_hdr, after_hdr + len)) }
        }
    }
}

/// Exact raw and zero-stripped `(r_start, r_nz, r_end, s_start, s_nz, s_end)` offsets.
pub open spec fn spec_parse_lax_offsets(input: Seq<u8>) -> Option<(int, int, int, int, int, int)> {
    match spec_seq_body_start(input) {
        None => None,
        Some(p0) => match spec_parse_int(input, p0) {
            None => None,
            Some((r_start, r_end)) => match spec_parse_int(input, r_end) {
                None => None,
                Some((s_start, s_end)) => {
                    let r_nz = spec_skip_zeros(input, r_start, r_end);
                    let s_nz = spec_skip_zeros(input, s_start, s_end);
                    Some((r_start, r_nz, r_end, s_start, s_nz, s_end))
                }
            },
        },
    }
}

/// Expected output byte at `idx` (`0..64`) for parsed stripped halves `r` and `s`.
pub open spec fn spec_compact_byte(
    input: Seq<u8>,
    r_nz: int,
    r_end: int,
    s_nz: int,
    s_end: int,
    idx: int,
) -> u8 {
    let r_len = r_end - r_nz;
    let s_len = s_end - s_nz;
    if r_len > 32 || s_len > 32 {
        0u8
    } else if idx < 32 {
        let r_pad = 32 - r_len;
        if idx < r_pad { 0u8 } else { input[r_nz + (idx - r_pad)] }
    } else {
        let s_pad = 64 - s_len;
        if idx < s_pad { 0u8 } else { input[s_nz + (idx - s_pad)] }
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        start <= end,
        end <= input@.len(),
    ensures
        result as int == spec_skip_zeros(input@, start as int, end as int),
        start <= result <= end,
        forall|k: int| start <= k < result ==> #[trigger] input@[k] == 0u8,
        result < end ==> input@[result as int] != 0u8,
))]
fn skip_zeros(input: &[u8], start: usize, end: usize) -> usize {
    let mut pos = start;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            start <= pos <= end,
            end <= input@.len(),
            spec_skip_zeros(input@, pos as int, end as int)
                == spec_skip_zeros(input@, start as int, end as int),
            forall|k: int| start <= k < pos ==> #[trigger] input@[k] == 0u8,
        decreases
            end - pos,
    ))]
    while pos < end && input[pos] == 0 {
        pos += 1;
    }
    pos
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        start <= end,
        end <= input@.len(),
        end - start <= 3,
    ensures
        result as int == spec_be_len(input@, start as int, end as int),
        result <= 0xff_ffffu32,
))]
fn read_be_u24(input: &[u8], start: usize, end: usize) -> u32 {
    let mut pos = start;
    let mut acc: u32 = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            start <= pos <= end,
            end <= input@.len(),
            end - start <= 3,
            acc as int == spec_be_len(input@, start as int, pos as int),
            pos == start ==> acc == 0u32,
            pos as int == start + 1 ==> acc <= 0xffu32,
            pos as int == start + 2 ==> acc <= 0xffffu32,
            pos as int == start + 3 ==> acc <= 0xff_ffffu32,
        decreases
            end - pos,
    ))]
    while pos < end {
        acc = acc * 256 + (input[pos] as u32);
        pos += 1;
    }
    acc
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires
        half == 0usize || half == 32usize,
        start <= end,
        end <= input@.len(),
        end - start <= 32,
        old(out)@.len() == 64,
    ensures
        final(out)@.len() == 64,
        forall|j: int| 0 <= j < half + (32 - (end - start))
            ==> #[trigger] final(out)@[j] == old(out)@[j],
        forall|j: int| half + (32 - (end - start)) <= j < half + 32
            ==> #[trigger] final(out)@[j] == input@[start + (j - (half + (32 - (end - start))))],
        forall|j: int| half + 32 <= j < 64
            ==> #[trigger] final(out)@[j] == old(out)@[j],
))]
fn copy_be32(out: &mut [u8; 64], half: usize, input: &[u8], start: usize, end: usize) {
    let len = end - start;
    let dst_start = half + (32 - len);
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            half == 0usize || half == 32usize,
            start <= end,
            end <= input@.len(),
            len as int == end - start,
            len <= 32,
            dst_start as int == half + (32 - len),
            i <= len,
            old(out)@.len() == 64,
            out@.len() == 64,
            forall|j: int| 0 <= j < dst_start ==> #[trigger] out@[j] == old(out)@[j],
            forall|j: int| dst_start <= j < dst_start + i
                ==> #[trigger] out@[j] == input@[start + (j - dst_start)],
            forall|j: int| dst_start + i <= j < 64 ==> #[trigger] out@[j] == old(out)@[j],
        decreases
            len - i,
    ))]
    while i < len {
        out[dst_start + i] = input[start + i];
        i += 1;
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        pos <= input@.len(),
    ensures
        match (result, spec_parse_int(input@, pos as int)) {
            (None, None) => true,
            (Some((val_start, val_end)), Some((s_start, s_end))) => {
                &&& val_start as int == s_start
                &&& val_end as int == s_end
                &&& pos + 2 <= val_start <= val_end <= input@.len()
            }
            _ => false,
        },
))]
fn parse_int(input: &[u8], pos: usize) -> Option<(usize, usize)> {
    if input.len() - pos < 2 || input[pos] != 0x02 {
        return None;
    }
    let len_byte = input[pos + 1];
    let after_hdr = pos + 2;
    let (val_start, len) = if len_byte >= 0x80 {
        let count = (len_byte - 0x80) as usize;
        if count > input.len() - after_hdr {
            return None;
        }
        let len_end = after_hdr + count;
        let nz = skip_zeros(input, after_hdr, len_end);
        if len_end - nz >= 4 {
            return None;
        }
        let acc = read_be_u24(input, nz, len_end);
        (len_end, acc as usize)
    } else {
        (after_hdr, len_byte as usize)
    };
    if len > input.len() - val_start {
        return None;
    }
    Some((val_start, val_start + len))
}

/// Parses a DER signature (sighash byte removed) into 64-byte big-endian `r || s`.
/// Returns `None` on structural failure and `Some([0u8; 64])` if stripped `r` or `s`
/// exceeds 32 bytes; scalar range and low-S checks remain with the ECDSA primitive.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match (result, spec_parse_lax_offsets(input@)) {
            (None, None) => true,
            (Some(out), Some((r_start, r_nz, r_end, s_start, s_nz, s_end))) => {
                &&& input@.len() >= 6
                &&& 4 <= r_start <= r_nz <= r_end
                &&& r_end + 2 <= s_start <= s_nz <= s_end <= input@.len()
                &&& (forall|k: int| r_start <= k < r_nz ==> #[trigger] input@[k] == 0u8)
                &&& (r_nz < r_end ==> input@[r_nz] != 0u8)
                &&& (forall|k: int| s_start <= k < s_nz ==> #[trigger] input@[k] == 0u8)
                &&& (s_nz < s_end ==> input@[s_nz] != 0u8)
                &&& (forall|j: int| 0 <= j < 64
                    ==> #[trigger] out@[j]
                        == spec_compact_byte(input@, r_nz, r_end, s_nz, s_end, j))
                &&& ((r_end - r_nz > 32 || s_end - s_nz > 32)
                    ==> (forall|j: int| 0 <= j < 64 ==> #[trigger] out@[j] == 0u8))
                &&& ((r_end - r_nz <= 32 && s_end - s_nz <= 32) ==> (
                    (forall|j: int| 0 <= j < 32 - (r_end - r_nz) ==> #[trigger] out@[j] == 0u8)
                    && (forall|j: int| 32 - (r_end - r_nz) <= j < 32
                        ==> #[trigger] out@[j] == input@[r_nz + (j - (32 - (r_end - r_nz)))])
                    && (forall|j: int| 32 <= j < 64 - (s_end - s_nz) ==> #[trigger] out@[j] == 0u8)
                    && (forall|j: int| 64 - (s_end - s_nz) <= j < 64
                        ==> #[trigger] out@[j] == input@[s_nz + (j - (64 - (s_end - s_nz)))])
                ))
            }
            _ => false,
        },
))]
pub fn parse_lax(input: &[u8]) -> Option<[u8; 64]> {
    if input.len() < 2 || input[0] != 0x30 {
        return None;
    }
    let seq_byte = input[1];
    let pos: usize = if seq_byte >= 0x80 {
        let ext = (seq_byte - 0x80) as usize;
        if ext > input.len() - 2 {
            return None;
        }
        2 + ext
    } else {
        2
    };
    let (r_start, r_end) = parse_int(input, pos)?;
    let (s_start, s_end) = parse_int(input, r_end)?;
    let r_nz = skip_zeros(input, r_start, r_end);
    let s_nz = skip_zeros(input, s_start, s_end);
    if r_end - r_nz > 32 || s_end - s_nz > 32 {
        return Some([0u8; 64]);
    }
    let mut out = [0u8; 64];
    copy_be32(&mut out, 0, input, r_nz, r_end);
    copy_be32(&mut out, 32, input, s_nz, s_end);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::parse_lax;

    fn compact(r: &[u8], s: &[u8]) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[32 - r.len()..32].copy_from_slice(r);
        out[64 - s.len()..64].copy_from_slice(s);
        out
    }

    #[test]
    fn long_forms() {
        let sig = [
            0x30, 0x85, 1, 2, 3, 4, 5, 2, 0x85, 0, 0, 0, 0, 1, 7, 2, 0x80,
        ];
        assert_eq!(parse_lax(&sig), Some(compact(&[7], &[])));
        let sig2 = [
            0x30, 0x80, 2, 0x83, 0, 0, 2, 0xaa, 0xbb, 2, 0x84, 0, 0, 0, 0,
        ];
        assert_eq!(parse_lax(&sig2), Some(compact(&[0xaa, 0xbb], &[])));
        let mut wide = [0u8; 264];
        wide[..6].copy_from_slice(&[0x30, 0x80, 2, 0x82, 1, 0]);
        wide[261] = 1;
        wide[262..264].copy_from_slice(&[2, 0]);
        assert_eq!(parse_lax(&wide), Some(compact(&[1], &[])));
        assert_eq!(parse_lax(&[0x30, 8, 2, 0x84, 1, 0, 0, 0, 2, 0]), None);
        assert_eq!(parse_lax(&[0x30, 9, 2, 0x85, 0, 1, 0, 0, 0, 2, 0]), None);
    }

    #[test]
    fn leading_zeros_negative_and_junk() {
        let junk = [0x30, 0, 2, 3, 0, 0, 1, 2, 2, 0, 0, 0xde, 0xad];
        assert_eq!(parse_lax(&junk), Some(compact(&[1], &[])));
        let neg = [0x30, 7, 2, 1, 0x80, 2, 2, 0xff, 1];
        assert_eq!(parse_lax(&neg), Some(compact(&[0x80], &[0xff, 1])));
        let mut padded = [0u8; 72];
        padded[..4].copy_from_slice(&[0x30, 70, 2, 33]);
        padded[5..37].fill(0x80);
        padded[37..39].copy_from_slice(&[2, 33]);
        assert_eq!(parse_lax(&padded), Some(compact(&[0x80; 32], &[])));
        let mut max = [0xffu8; 70];
        max[..4].copy_from_slice(&[0x30, 68, 2, 32]);
        max[36..38].copy_from_slice(&[2, 32]);
        assert_eq!(parse_lax(&max), Some([0xff; 64]));
    }

    #[test]
    fn truncation_and_overflow() {
        let bad: &[&[u8]] = &[
            &[],
            &[0x30],
            &[0x31, 6, 2, 1, 1, 2, 1, 1],
            &[0x30, 0x82, 6],
            &[0x30, 6, 3, 1, 1, 2, 1, 1],
            &[0x30, 4, 2, 0x82, 1],
            &[0x30, 6, 2, 2, 1],
            &[0x30, 3, 2, 1, 1],
            &[0x30, 6, 2, 1, 1, 2],
            &[0x30, 6, 2, 1, 1, 2, 2, 1],
        ];
        for &case in bad {
            assert_eq!(parse_lax(case), None);
        }
        let mut r_over = [1u8; 40];
        r_over[..4].copy_from_slice(&[0x30, 38, 2, 33]);
        r_over[37..40].copy_from_slice(&[2, 1, 2]);
        assert_eq!(parse_lax(&r_over), Some([0u8; 64]));
        assert_eq!(parse_lax(&r_over[..39]), None);
        let mut s_over = [2u8; 40];
        s_over[..7].copy_from_slice(&[0x30, 38, 2, 1, 1, 2, 33]);
        assert_eq!(parse_lax(&s_over), Some([0u8; 64]));
    }

    #[test]
    fn minimal_and_strip_boundaries() {
        assert_eq!(parse_lax(&[0x30, 0, 2, 0, 2, 0]), Some([0u8; 64]));
        assert_eq!(parse_lax(&[0x30, 0x81, 0, 2, 0, 2, 0]), Some([0u8; 64]));
        assert_eq!(
            parse_lax(&[0x30, 0, 2, 0x85, 0, 0, 0, 0, 0, 2, 0]),
            Some([0u8; 64])
        );
        assert_eq!(parse_lax(&[0x30, 0, 2, 0x81, 1]), None);
        let mut r_z34 = [0xabu8; 41];
        r_z34[..6].copy_from_slice(&[0x30, 0, 2, 34, 0, 0]);
        r_z34[38..41].copy_from_slice(&[2, 1, 9]);
        assert_eq!(parse_lax(&r_z34), Some(compact(&[0xab; 32], &[9])));
        r_z34[5] = 1;
        assert_eq!(parse_lax(&r_z34), Some([0u8; 64]));
    }
}
