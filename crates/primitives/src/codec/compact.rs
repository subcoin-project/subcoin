#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Bitcoin Core v31.0 `MAX_SIZE` (`src/serialize.h`, 33,554,432 bytes).
pub const MAX_SIZE: u64 = 0x0200_0000;

/// Maximum wire length of a canonical Bitcoin CompactSize integer.
pub const MAX_ENCODED_LEN: usize = 9;

/// Failure causes for prefix CompactSize decoding in Core observable order:
/// `Truncated`, then `NonCanonical`, then `LimitExceeded`.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum CompactSizeError {
    Truncated,
    NonCanonical,
    LimitExceeded,
}

/// Decoded CompactSize value and prefix byte length consumed (`1`, `3`, `5`, or `9`).
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct Decoded {
    pub value: u64,
    pub consumed: usize,
}

/// Stack-allocated canonical CompactSize encoding (`bytes[..len]` is the wire encoding;
/// `bytes[len..]` is zero-padded).
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct Encoded {
    pub bytes: [u8; 9],
    pub len: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn le_u16_spec(raw: Seq<u8>, off: int) -> int {
    raw[off] as int + raw[off + 1] as int * 256
}

pub open spec fn le_u32_spec(raw: Seq<u8>, off: int) -> int {
    raw[off] as int
        + raw[off + 1] as int * 256
        + raw[off + 2] as int * 65_536
        + raw[off + 3] as int * 16_777_216
}

pub open spec fn le_u64_spec(raw: Seq<u8>, off: int) -> int {
    raw[off] as int
        + raw[off + 1] as int * 256
        + raw[off + 2] as int * 65_536
        + raw[off + 3] as int * 16_777_216
        + raw[off + 4] as int * 4_294_967_296
        + raw[off + 5] as int * 1_099_511_627_776
        + raw[off + 6] as int * 281_474_976_710_656
        + raw[off + 7] as int * 72_057_594_037_927_936
}

pub open spec fn prefix_width_spec(prefix: u8) -> int {
    if prefix < 0xFD {
        1
    } else if prefix == 0xFD {
        3
    } else if prefix == 0xFE {
        5
    } else {
        9
    }
}

pub open spec fn prefix_min_spec(prefix: u8) -> int {
    if prefix < 0xFD {
        0
    } else if prefix == 0xFD {
        253
    } else if prefix == 0xFE {
        65_536
    } else {
        4_294_967_296
    }
}

pub open spec fn encoded_len_spec(value: u64) -> int {
    if value < 253 {
        1
    } else if value <= 0xFFFF {
        3
    } else if value <= 0xFFFF_FFFF {
        5
    } else {
        9
    }
}

pub open spec fn raw_value_spec(raw: Seq<u8>) -> int {
    let prefix = raw[0];
    if prefix < 0xFD {
        prefix as int
    } else if prefix == 0xFD {
        le_u16_spec(raw, 1)
    } else if prefix == 0xFE {
        le_u32_spec(raw, 1)
    } else {
        le_u64_spec(raw, 1)
    }
}

pub open spec fn is_truncated_spec(raw: Seq<u8>) -> bool {
    raw.len() == 0 || raw.len() < prefix_width_spec(raw[0])
}

pub open spec fn is_non_canonical_spec(raw: Seq<u8>) -> bool {
    !is_truncated_spec(raw) && raw_value_spec(raw) < prefix_min_spec(raw[0])
}

pub open spec fn is_limit_exceeded_spec(raw: Seq<u8>, max: u64) -> bool {
    !is_truncated_spec(raw)
        && !is_non_canonical_spec(raw)
        && raw_value_spec(raw) > max as int
}

pub open spec fn is_valid_spec(raw: Seq<u8>, max: u64) -> bool {
    !is_truncated_spec(raw)
        && !is_non_canonical_spec(raw)
        && raw_value_spec(raw) <= max as int
}

pub open spec fn decode_spec(raw: Seq<u8>, max: u64) -> Result<Decoded, CompactSizeError> {
    if is_truncated_spec(raw) {
        Err(CompactSizeError::Truncated)
    } else if raw_value_spec(raw) < prefix_min_spec(raw[0]) {
        Err(CompactSizeError::NonCanonical)
    } else if raw_value_spec(raw) > max as int {
        Err(CompactSizeError::LimitExceeded)
    } else {
        Ok(Decoded {
            value: raw_value_spec(raw) as u64,
            consumed: prefix_width_spec(raw[0]) as usize,
        })
    }
}

pub open spec fn encode_spec(value: u64) -> Encoded {
    if value < 253 {
        Encoded {
            bytes: [value as u8, 0, 0, 0, 0, 0, 0, 0, 0],
            len: 1,
        }
    } else if value <= 0xFFFF {
        let v = value as int;
        Encoded {
            bytes: [0xFD, (v % 256) as u8, (v / 256) as u8, 0, 0, 0, 0, 0, 0],
            len: 3,
        }
    } else if value <= 0xFFFF_FFFF {
        let v = value as int;
        let lo = v % 65_536;
        let hi = v / 65_536;
        Encoded {
            bytes: [
                0xFE,
                (lo % 256) as u8,
                (lo / 256) as u8,
                (hi % 256) as u8,
                (hi / 256) as u8,
                0,
                0,
                0,
                0,
            ],
            len: 5,
        }
    } else {
        let v = value as int;
        let lo = v % 4_294_967_296;
        let hi = v / 4_294_967_296;
        let lo0 = lo % 65_536;
        let lo1 = lo / 65_536;
        let hi0 = hi % 65_536;
        let hi1 = hi / 65_536;
        Encoded {
            bytes: [
                0xFF,
                (lo0 % 256) as u8,
                (lo0 / 256) as u8,
                (lo1 % 256) as u8,
                (lo1 / 256) as u8,
                (hi0 % 256) as u8,
                (hi0 / 256) as u8,
                (hi1 % 256) as u8,
                (hi1 / 256) as u8,
            ],
            len: 9,
        }
    }
}

proof fn lemma_encode_raw_value(value: u64, tail: Seq<u8>)
    ensures
        !is_truncated_spec(encode_spec(value).bytes@),
        !is_non_canonical_spec(encode_spec(value).bytes@),
        prefix_width_spec(encode_spec(value).bytes@[0]) == encode_spec(value).len as int,
        raw_value_spec(encode_spec(value).bytes@) == value as int,
        !is_truncated_spec(encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int)),
        !is_non_canonical_spec(encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int)),
        prefix_width_spec(encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int)[0])
            == encode_spec(value).len as int,
        raw_value_spec(encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int))
            == value as int,
        !is_truncated_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int) + tail,
        ),
        !is_non_canonical_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int) + tail,
        ),
        prefix_width_spec(
            (encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int) + tail)[0],
        ) == encode_spec(value).len as int,
        raw_value_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int) + tail,
        ) == value as int,
{
    let enc = encode_spec(value);
    let exact = enc.bytes@.subrange(0, enc.len as int);
    let with_tail = exact + tail;
    let v = value as int;
    if value < 253 {
        assert(enc.bytes@[0] == value as u8);
        assert(exact[0] == value as u8);
        assert(with_tail[0] == value as u8);
    } else if value <= 0xFFFF {
        assert(enc.bytes@[0] == 0xFDu8);
        assert(enc.bytes@[1] == (v % 256) as u8);
        assert(enc.bytes@[2] == (v / 256) as u8);
        assert(le_u16_spec(enc.bytes@, 1) == v);
        assert(le_u16_spec(exact, 1) == v);
        assert(le_u16_spec(with_tail, 1) == v);
    } else if value <= 0xFFFF_FFFF {
        let lo = v % 65_536;
        let hi = v / 65_536;
        assert(enc.bytes@[0] == 0xFEu8);
        assert((lo % 256) + (lo / 256) * 256 == lo);
        assert((hi % 256) + (hi / 256) * 256 == hi);
        assert(lo + hi * 65_536 == v);
        assert(le_u32_spec(enc.bytes@, 1) == v);
        assert(le_u32_spec(exact, 1) == v);
        assert(le_u32_spec(with_tail, 1) == v);
    } else {
        let lo = v % 4_294_967_296;
        let hi = v / 4_294_967_296;
        let lo0 = lo % 65_536;
        let lo1 = lo / 65_536;
        let hi0 = hi % 65_536;
        let hi1 = hi / 65_536;
        assert(enc.bytes@[0] == 0xFFu8);
        assert((lo0 % 256) + (lo0 / 256) * 256 == lo0);
        assert((lo1 % 256) + (lo1 / 256) * 256 == lo1);
        assert((hi0 % 256) + (hi0 / 256) * 256 == hi0);
        assert((hi1 % 256) + (hi1 / 256) * 256 == hi1);
        assert(lo0 + lo1 * 65_536 == lo);
        assert(hi0 + hi1 * 65_536 == hi);
        assert(lo + hi * 4_294_967_296 == v);
        assert(le_u64_spec(enc.bytes@, 1) == v);
        assert(le_u64_spec(exact, 1) == v);
        assert(le_u64_spec(with_tail, 1) == v);
    }
}

pub proof fn lemma_encode_decode_roundtrip(value: u64, max: u64, tail: Seq<u8>)
    requires
        value <= max,
    ensures
        decode_spec(encode_spec(value).bytes@, max)
            == Ok(Decoded { value, consumed: encode_spec(value).len }),
        decode_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int),
            max,
        ) == Ok(Decoded { value, consumed: encode_spec(value).len }),
        decode_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int) + tail,
            max,
        ) == Ok(Decoded { value, consumed: encode_spec(value).len }),
{
    lemma_encode_raw_value(value, tail);
}

pub proof fn lemma_encode_exceeds_limit(value: u64, max: u64, tail: Seq<u8>)
    requires
        value > max,
    ensures
        decode_spec(encode_spec(value).bytes@, max) == Err(CompactSizeError::LimitExceeded),
        decode_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int),
            max,
        ) == Err(CompactSizeError::LimitExceeded),
        decode_spec(
            encode_spec(value).bytes@.subrange(0, encode_spec(value).len as int) + tail,
            max,
        ) == Err(CompactSizeError::LimitExceeded),
{
    lemma_encode_raw_value(value, tail);
}

proof fn unique_0(raw: Seq<u8>, max: u64)
    requires
        is_valid_spec(raw, max),
        raw[0] < 0xFD,
    ensures
        prefix_width_spec(raw[0]) == encode_spec(raw_value_spec(raw) as u64).len as int,
        raw.subrange(0, prefix_width_spec(raw[0]))
            =~= encode_spec(raw_value_spec(raw) as u64).bytes@.subrange(
                0,
                encode_spec(raw_value_spec(raw) as u64).len as int,
            ),
{
    let prefix = raw[0];
    let v = raw_value_spec(raw) as u64;
    let vi = v as int;
    let enc = encode_spec(v);
        assert(v < 253);
        assert(raw[0] == enc.bytes@[0]);
}

proof fn unique_1(raw: Seq<u8>, max: u64)
    requires
        is_valid_spec(raw, max),
        raw[0] == 0xFD,
    ensures
        prefix_width_spec(raw[0]) == encode_spec(raw_value_spec(raw) as u64).len as int,
        raw.subrange(0, prefix_width_spec(raw[0]))
            =~= encode_spec(raw_value_spec(raw) as u64).bytes@.subrange(
                0,
                encode_spec(raw_value_spec(raw) as u64).len as int,
            ),
{
    let prefix = raw[0];
    let v = raw_value_spec(raw) as u64;
    let vi = v as int;
    let enc = encode_spec(v);
        let b0 = raw[1] as int;
        let b1 = raw[2] as int;
        assert(253 <= v && v <= 0xFFFF);
        assert(vi == b0 + b1 * 256);
        assert(vi % 256 == b0);
        assert(vi / 256 == b1);
}

proof fn unique_2(raw: Seq<u8>, max: u64)
    requires
        is_valid_spec(raw, max),
        raw[0] == 0xFE,
    ensures
        prefix_width_spec(raw[0]) == encode_spec(raw_value_spec(raw) as u64).len as int,
        raw.subrange(0, prefix_width_spec(raw[0]))
            =~= encode_spec(raw_value_spec(raw) as u64).bytes@.subrange(
                0,
                encode_spec(raw_value_spec(raw) as u64).len as int,
            ),
{
    let prefix = raw[0];
    let v = raw_value_spec(raw) as u64;
    let vi = v as int;
    let enc = encode_spec(v);
        let lo = le_u16_spec(raw, 1);
        let hi = le_u16_spec(raw, 3);
        assert(65_536 <= v && v <= 0xFFFF_FFFF);
        assert(0 <= lo && lo < 65_536);
        assert(vi == lo + hi * 65_536);
        assert(vi % 65_536 == lo);
        assert(vi / 65_536 == hi);
        assert(lo % 256 == raw[1] as int);
        assert(lo / 256 == raw[2] as int);
        assert(hi % 256 == raw[3] as int);
        assert(hi / 256 == raw[4] as int);
}

proof fn half32(raw:Seq<u8>,off:int)
 requires 0<=off,off+4<=raw.len(),
 ensures
    0<=le_u32_spec(raw,off)<4294967296,
    le_u32_spec(raw,off)%65536==le_u16_spec(raw,off),
    le_u32_spec(raw,off)/65536==le_u16_spec(raw,off+2),
    le_u16_spec(raw,off)%256==raw[off] as int,
    le_u16_spec(raw,off)/256==raw[off+1] as int,
    le_u16_spec(raw,off+2)%256==raw[off+2] as int,
    le_u16_spec(raw,off+2)/256==raw[off+3] as int,
{
    assert(le_u32_spec(raw,off)==le_u16_spec(raw,off)+65536*le_u16_spec(raw,off+2));
}

proof fn half64(raw:Seq<u8>)
 requires 9<=raw.len(),
 ensures
    0<=le_u64_spec(raw,1)<=18446744073709551615,
    le_u64_spec(raw,1)%4294967296==le_u32_spec(raw,1),
    le_u64_spec(raw,1)/4294967296==le_u32_spec(raw,5),
{
    assert(le_u64_spec(raw,1)==le_u32_spec(raw,1)+4294967296*le_u32_spec(raw,5));
    assert(0<=le_u32_spec(raw,1)<4294967296);
}

proof fn unique_3(raw: Seq<u8>, max: u64)
    requires
        is_valid_spec(raw, max),
        raw[0] == 0xFF,
    ensures
        prefix_width_spec(raw[0]) == encode_spec(raw_value_spec(raw) as u64).len as int,
        raw.subrange(0, prefix_width_spec(raw[0]))
            =~= encode_spec(raw_value_spec(raw) as u64).bytes@.subrange(
                0,
                encode_spec(raw_value_spec(raw) as u64).len as int,
            ),
{
    half64(raw);
    half32(raw,1);
    half32(raw,5);
    let v=raw_value_spec(raw) as u64;
    assert(v as int==le_u64_spec(raw,1));
    assert(v>=4294967296);
    let e=encode_spec(v);
    assert(e.bytes@[0]==raw[0]);
    assert(e.bytes@[1]==raw[1]);
    assert(e.bytes@[2]==raw[2]);
    assert(e.bytes@[3]==raw[3]);
    assert(e.bytes@[4]==raw[4]);
    assert(e.bytes@[5]==raw[5]);
    assert(e.bytes@[6]==raw[6]);
    assert(e.bytes@[7]==raw[7]);
    assert(e.bytes@[8]==raw[8]);
}

pub proof fn lemma_canonical_unique(raw: Seq<u8>, max: u64)
    requires
        is_valid_spec(raw, max),
    ensures
        prefix_width_spec(raw[0]) == encode_spec(raw_value_spec(raw) as u64).len as int,
        raw.subrange(0, prefix_width_spec(raw[0]))
            =~= encode_spec(raw_value_spec(raw) as u64).bytes@.subrange(
                0,
                encode_spec(raw_value_spec(raw) as u64).len as int,
            ),
{
    let prefix = raw[0];
    if prefix < 0xFD {unique_0(raw,max);} else if prefix == 0xFD {unique_1(raw,max);} else if prefix == 0xFE {unique_2(raw,max);} else {unique_3(raw,max);}
}

pub proof fn lemma_precedence_and_max_size(raw: Seq<u8>, max: u64)
    ensures
        is_truncated_spec(raw)
            ==> decode_spec(raw, max) == Err(CompactSizeError::Truncated),
        (!is_truncated_spec(raw) && raw_value_spec(raw) < prefix_min_spec(raw[0]))
            ==> decode_spec(raw, max) == Err(CompactSizeError::NonCanonical),
        (!is_truncated_spec(raw)
            && raw_value_spec(raw) >= prefix_min_spec(raw[0])
            && raw_value_spec(raw) > max as int)
            ==> decode_spec(raw, max) == Err(CompactSizeError::LimitExceeded),
        (raw.len() >= 9 && raw[0] == 0xFF && max <= 0x0200_0000)
            ==> (if le_u64_spec(raw, 1) < 4_294_967_296 {
                decode_spec(raw, max) == Err(CompactSizeError::NonCanonical)
            } else {
                decode_spec(raw, max) == Err(CompactSizeError::LimitExceeded)
            }),
{
}

pub proof fn lemma_prefix_independence(raw: Seq<u8>, tail: Seq<u8>, max: u64)
    requires
        !is_truncated_spec(raw),
    ensures
        decode_spec(raw + tail, max) == decode_spec(raw, max),
{
    let combined = raw + tail;
    assert(combined[0] == raw[0]);
    if raw[0] == 0xFD {
        assert(combined[1] == raw[1]);
        assert(combined[2] == raw[2]);
    } else if raw[0] == 0xFE {
        assert(combined[1] == raw[1]);
        assert(combined[2] == raw[2]);
        assert(combined[3] == raw[3]);
        assert(combined[4] == raw[4]);
    } else if raw[0] == 0xFF {
        assert(combined[1] == raw[1]);
        assert(combined[2] == raw[2]);
        assert(combined[3] == raw[3]);
        assert(combined[4] == raw[4]);
        assert(combined[5] == raw[5]);
        assert(combined[6] == raw[6]);
        assert(combined[7] == raw[7]);
        assert(combined[8] == raw[8]);
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 2 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        result as int == le_u16_spec(raw@, off as int),
))]
fn read_u16(raw: &[u8], off: usize) -> u16 {
    let b0 = raw[off] as u16;
    let b1 = raw[off + 1] as u16;
    b0 + b1 * 256
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 4 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        result as int == le_u32_spec(raw@, off as int),
))]
fn read_u32(raw: &[u8], off: usize) -> u32 {
    let lo = read_u16(raw, off) as u32;
    let hi = read_u16(raw, off + 2) as u32;
    lo + hi * 65_536
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        off as int + 8 <= raw@.len() as int,
        raw@.len() as int <= usize::MAX as int,
    ensures
        result as int == le_u64_spec(raw@, off as int),
))]
fn read_u64(raw: &[u8], off: usize) -> u64 {
    let lo = read_u32(raw, off) as u64;
    let hi = read_u32(raw, off + 4) as u64;
    lo + hi * 4_294_967_296
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.0 == (v as int % 256) as u8,
        result.1 == (v as int / 256) as u8,
        result.0 as int + result.1 as int * 256 == v as int,
))]
fn split_u16(v: u16) -> (u8, u8) {
    ((v % 256) as u8, (v / 256) as u8)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.0 == ((v as int % 65_536) % 256) as u8,
        result.1 == ((v as int % 65_536) / 256) as u8,
        result.2 == ((v as int / 65_536) % 256) as u8,
        result.3 == ((v as int / 65_536) / 256) as u8,
        result.0 as int
            + result.1 as int * 256
            + result.2 as int * 65_536
            + result.3 as int * 16_777_216
            == v as int,
))]
fn split_u32(v: u32) -> (u8, u8, u8, u8) {
    let (b0, b1) = split_u16((v % 65_536) as u16);
    let (b2, b3) = split_u16((v / 65_536) as u16);
    (b0, b1, b2, b3)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.0 == (((v as int % 4_294_967_296) % 65_536) % 256) as u8,
        result.1 == (((v as int % 4_294_967_296) % 65_536) / 256) as u8,
        result.2 == (((v as int % 4_294_967_296) / 65_536) % 256) as u8,
        result.3 == (((v as int % 4_294_967_296) / 65_536) / 256) as u8,
        result.4 == (((v as int / 4_294_967_296) % 65_536) % 256) as u8,
        result.5 == (((v as int / 4_294_967_296) % 65_536) / 256) as u8,
        result.6 == (((v as int / 4_294_967_296) / 65_536) % 256) as u8,
        result.7 == (((v as int / 4_294_967_296) / 65_536) / 256) as u8,
        result.0 as int
            + result.1 as int * 256
            + result.2 as int * 65_536
            + result.3 as int * 16_777_216
            + result.4 as int * 4_294_967_296
            + result.5 as int * 1_099_511_627_776
            + result.6 as int * 281_474_976_710_656
            + result.7 as int * 72_057_594_037_927_936
            == v as int,
))]
fn split_u64(v: u64) -> (u8, u8, u8, u8, u8, u8, u8, u8) {
    let (b0, b1, b2, b3) = split_u32((v % 4_294_967_296) as u32);
    let (b4, b5, b6, b7) = split_u32((v / 4_294_967_296) as u32);
    (b0, b1, b2, b3, b4, b5, b6, b7)
}

/// Decodes one canonical Bitcoin CompactSize prefix from `raw`, bounded by `max`.
///
/// Matches Bitcoin Core `ReadCompactSize` (`src/serialize.h`):
/// `max = MAX_SIZE` corresponds to `range_check = true`; `max = u64::MAX` to `range_check = false`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == decode_spec(raw@, max),
        (result == Err(CompactSizeError::Truncated)) <==> is_truncated_spec(raw@),
        (result == Err(CompactSizeError::NonCanonical)) <==> is_non_canonical_spec(raw@),
        (result == Err(CompactSizeError::LimitExceeded)) <==> is_limit_exceeded_spec(raw@, max),
        match result {
            Ok(d) =>
                is_valid_spec(raw@, max)
                && raw@.len() >= d.consumed as int
                && d.consumed as int == prefix_width_spec(raw@[0])
                && d.consumed as int == encoded_len_spec(d.value)
                && (d.consumed == 1 || d.consumed == 3 || d.consumed == 5 || d.consumed == 9)
                && d.value as int == raw_value_spec(raw@)
                && d.value as int >= prefix_min_spec(raw@[0])
                && d.value <= max,
            Err(_) => !is_valid_spec(raw@, max),
        },
))]
pub fn decode(raw: &[u8], max: u64) -> Result<Decoded, CompactSizeError> {
    if raw.is_empty() {
        return Err(CompactSizeError::Truncated);
    }
    let prefix = raw[0];
    if prefix < 0xFD {
        let value = prefix as u64;
        if value > max {
            Err(CompactSizeError::LimitExceeded)
        } else {
            Ok(Decoded { value, consumed: 1 })
        }
    } else if prefix == 0xFD {
        if raw.len() < 3 {
            return Err(CompactSizeError::Truncated);
        }
        let value = read_u16(raw, 1) as u64;
        if value < 253 {
            Err(CompactSizeError::NonCanonical)
        } else if value > max {
            Err(CompactSizeError::LimitExceeded)
        } else {
            Ok(Decoded { value, consumed: 3 })
        }
    } else if prefix == 0xFE {
        if raw.len() < 5 {
            return Err(CompactSizeError::Truncated);
        }
        let value = read_u32(raw, 1) as u64;
        if value < 65_536 {
            Err(CompactSizeError::NonCanonical)
        } else if value > max {
            Err(CompactSizeError::LimitExceeded)
        } else {
            Ok(Decoded { value, consumed: 5 })
        }
    } else {
        if raw.len() < 9 {
            return Err(CompactSizeError::Truncated);
        }
        let value = read_u64(raw, 1);
        if value < 4_294_967_296 {
            Err(CompactSizeError::NonCanonical)
        } else if value > max {
            Err(CompactSizeError::LimitExceeded)
        } else {
            Ok(Decoded { value, consumed: 9 })
        }
    }
}

/// Returns the canonical wire byte length (`1`, `3`, `5`, or `9`) of `value`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == encoded_len_spec(value),
        result == 1 || result == 3 || result == 5 || result == 9,
))]
pub fn encoded_len(value: u64) -> usize {
    if value < 253 {
        1
    } else if value <= 0xFFFF {
        3
    } else if value <= 0xFFFF_FFFF {
        5
    } else {
        9
    }
}

/// Encodes `value` into its canonical Bitcoin CompactSize representation without allocation.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == encode_spec(value),
        result.len as int == encoded_len_spec(value),
        1 <= result.len && result.len <= 9,
        forall|i: int| result.len as int <= i < 9 ==> result.bytes@[i] == 0u8,
        decode_spec(result.bytes@, value) == Ok(Decoded { value, consumed: result.len }),
        decode_spec(result.bytes@.subrange(0, result.len as int), value)
            == Ok(Decoded { value, consumed: result.len }),
))]
pub fn encode(value: u64) -> Encoded {
    if value < 253 {
        Encoded {
            bytes: [value as u8, 0, 0, 0, 0, 0, 0, 0, 0],
            len: 1,
        }
    } else if value <= 0xFFFF {
        let (b0, b1) = split_u16(value as u16);
        Encoded {
            bytes: [0xFD, b0, b1, 0, 0, 0, 0, 0, 0],
            len: 3,
        }
    } else if value <= 0xFFFF_FFFF {
        let (b0, b1, b2, b3) = split_u32(value as u32);
        Encoded {
            bytes: [0xFE, b0, b1, b2, b3, 0, 0, 0, 0],
            len: 5,
        }
    } else {
        let (b0, b1, b2, b3, b4, b5, b6, b7) = split_u64(value);
        Encoded {
            bytes: [0xFF, b0, b1, b2, b3, b4, b5, b6, b7],
            len: 9,
        }
    }
}

#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use super::*;

    #[test]
    fn canonical_boundaries_and_roundtrip() {
        let cases: &[(u64, &[u8])] = &[
            (0, &[0x00]),
            (252, &[0xFC]),
            (253, &[0xFD, 0xFD, 0x00]),
            (0x0102, &[0xFD, 0x02, 0x01]),
            (65_535, &[0xFD, 0xFF, 0xFF]),
            (65_536, &[0xFE, 0x00, 0x00, 0x01, 0x00]),
            (0x0102_0304, &[0xFE, 0x04, 0x03, 0x02, 0x01]),
            (MAX_SIZE, &[0xFE, 0x00, 0x00, 0x00, 0x02]),
            (MAX_SIZE + 1, &[0xFE, 0x01, 0x00, 0x00, 0x02]),
            (4_294_967_295, &[0xFE, 0xFF, 0xFF, 0xFF, 0xFF]),
            (
                4_294_967_296,
                &[0xFF, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00],
            ),
            (
                0x0102_0304_0506_0708,
                &[0xFF, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01],
            ),
            (
                u64::MAX,
                &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            ),
        ];

        for &(value, expected) in cases {
            assert_eq!(encoded_len(value), expected.len());
            let enc = encode(value);
            assert_eq!(enc.len, expected.len());
            assert_eq!(&enc.bytes[..enc.len], expected);
            for &pad in &enc.bytes[enc.len..] {
                assert_eq!(pad, 0);
            }

            assert_eq!(
                decode(expected, value),
                Ok(Decoded {
                    value,
                    consumed: expected.len(),
                })
            );
            assert_eq!(
                decode(expected, u64::MAX),
                Ok(Decoded {
                    value,
                    consumed: expected.len(),
                })
            );
            if value > 0 {
                assert_eq!(
                    decode(expected, value - 1),
                    Err(CompactSizeError::LimitExceeded)
                );
            }
        }
    }

    #[test]
    fn all_single_byte_values() {
        for v in 0u64..=252 {
            let enc = encode(v);
            assert_eq!(enc.len, 1);
            assert_eq!(enc.bytes[0], v as u8);
            assert_eq!(
                decode(&enc.bytes[..1], MAX_SIZE),
                Ok(Decoded {
                    value: v,
                    consumed: 1,
                })
            );
        }
    }

    #[test]
    fn max_size_enforcement() {
        let at_max = [0xFE, 0x00, 0x00, 0x00, 0x02];
        let over_max = [0xFE, 0x01, 0x00, 0x00, 0x02];
        let canonical_ff = [0xFF, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
        let max_u64 = [0xFF; 9];

        assert_eq!(
            decode(&at_max, MAX_SIZE),
            Ok(Decoded {
                value: MAX_SIZE,
                consumed: 5,
            })
        );
        assert_eq!(
            decode(&over_max, MAX_SIZE),
            Err(CompactSizeError::LimitExceeded)
        );
        assert_eq!(
            decode(&canonical_ff, MAX_SIZE),
            Err(CompactSizeError::LimitExceeded)
        );
        assert_eq!(
            decode(&max_u64, MAX_SIZE),
            Err(CompactSizeError::LimitExceeded)
        );
    }

    #[test]
    fn non_canonical_rejected_before_limit() {
        let non_canonical: &[&[u8]] = &[
            &[0xFD, 0x00, 0x00],
            &[0xFD, 0x01, 0x00],
            &[0xFD, 0xFC, 0x00],
            &[0xFE, 0x00, 0x00, 0x00, 0x00],
            &[0xFE, 0xFC, 0x00, 0x00, 0x00],
            &[0xFE, 0xFD, 0x00, 0x00, 0x00],
            &[0xFE, 0xFF, 0xFF, 0x00, 0x00],
            &[0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0xFC, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0xFD, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00],
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00],
        ];

        for &raw in non_canonical {
            assert_eq!(decode(raw, 0), Err(CompactSizeError::NonCanonical));
            assert_eq!(decode(raw, 10), Err(CompactSizeError::NonCanonical));
            assert_eq!(decode(raw, MAX_SIZE), Err(CompactSizeError::NonCanonical));
            assert_eq!(decode(raw, u64::MAX), Err(CompactSizeError::NonCanonical));
        }
    }

    #[test]
    fn truncation_precedes_non_canonical_and_limit() {
        let truncated: &[&[u8]] = &[
            &[],
            &[0xFD],
            &[0xFD, 0x00],
            &[0xFD, 0xFD],
            &[0xFE],
            &[0xFE, 0x00],
            &[0xFE, 0x00, 0x00],
            &[0xFE, 0x00, 0x00, 0x00],
            &[0xFF],
            &[0xFF, 0x00],
            &[0xFF, 0x00, 0x00, 0x00],
            &[0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        ];

        for &raw in truncated {
            assert_eq!(decode(raw, 0), Err(CompactSizeError::Truncated));
            assert_eq!(decode(raw, MAX_SIZE), Err(CompactSizeError::Truncated));
            assert_eq!(decode(raw, u64::MAX), Err(CompactSizeError::Truncated));
        }
    }

    #[test]
    fn prefix_consumption_ignores_trailing_bytes() {
        let stream = [
            0xFC, 0xFD, 0xFD, 0x00, 0xFE, 0x00, 0x00, 0x01, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00,
            0x01, 0x00, 0x00, 0x00, 0xAA, 0xBB,
        ];

        let mut off = 0usize;
        let expected = [
            (252u64, 1usize),
            (253u64, 3usize),
            (65_536u64, 5usize),
            (4_294_967_296u64, 9usize),
        ];
        for (value, consumed) in expected {
            let decoded = decode(&stream[off..], u64::MAX).unwrap();
            assert_eq!(decoded, Decoded { value, consumed });
            off += decoded.consumed;
        }
        assert_eq!(&stream[off..], &[0xAA, 0xBB]);

        // Trailing bytes do not alter error classification.
        assert_eq!(
            decode(&[0xFD, 0x01, 0x00, 0xFF, 0xFF], 0),
            Err(CompactSizeError::NonCanonical)
        );
        assert_eq!(
            decode(&[0xFD, 0xFD, 0x00, 0x00, 0x00], 252),
            Err(CompactSizeError::LimitExceeded)
        );
    }
}
