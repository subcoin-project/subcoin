#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    // The last byte has seven magnitude bits and a sign bit.
    pub open spec fn digits(x:int, neg:bool) -> Seq<u8>
        decreases x
    {
        if x < 128 {
            seq![(if neg { x + 128 } else { x }) as u8]
        } else {
            seq![(x % 256) as u8] + digits(x / 256, neg)
        }
    }

    pub open spec fn encoded(x: i64) -> Seq<u8> {
        if x == 0 { Seq::empty() }
        else { digits(if x < 0 { -(x as int) } else { x as int }, x < 0) }
    }

    pub open spec fn canonical(b: Seq<u8>, neg: bool) -> bool {
        b.len() > 0 && ((b.last() >= 128) <==> neg) &&
        ((b.last() != 0 && b.last() != 128) || (b.len() >= 2 && b[b.len()-2] >= 128))
    }

    proof fn width(x:int, neg:bool)
        requires 0 <= x <= 0x8000000000000000
        ensures
            x > 0 ==> canonical(digits(x,neg), neg),
            (digits(x,neg).last() >= 128) <==> neg,
            1 <= digits(x, neg).len() <= 9,
            x < 0x80 ==> digits(x, neg).len() <= 1,
            x < 0x8000 ==> digits(x, neg).len() <= 2,
            x < 0x800000 ==> digits(x, neg).len() <= 3,
            x < 0x80000000 ==> digits(x, neg).len() <= 4,
            x < 0x8000000000 ==> digits(x, neg).len() <= 5,
            x < 0x800000000000 ==> digits(x, neg).len() <= 6,
            x < 0x80000000000000 ==> digits(x, neg).len() <= 7,
            x < 0x8000000000000000 ==> digits(x, neg).len() <= 8,
        decreases x
    {
        if x >= 128 {
            width(x / 256, neg);
            if x < 256 {
                assert(x / 256 == 0 && x % 256 == x);
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result as int == if x < 0 { -(x as int) } else { x as int },
))]
fn magnitude(x: i64) -> u64 {
    if x == i64::MIN {
        0x8000_0000_0000_0000
    } else if x < 0 {
        (-x) as u64
    } else {
        x as u64
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.1 <= 9,
        (result.1 == 0) <==> (value == 0),
        result.0@.take(result.1 as int) == encoded(value),
        value != 0 ==> canonical(encoded(value), value < 0),
))]
pub fn encode(value: i64) -> ([u8; 9], usize) {
    let mut buf = [0u8; 9];
    if value == 0 {
        return (buf, 0);
    }
    let neg = value < 0;
    let mut x = magnitude(value);
    let mut len = 0usize;
    #[cfg(verus_keep_ghost)]
    proof! { width(x as int, neg); }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            len < 9,
            encoded(value).len() <= 9,
            buf@.take(len as int) + digits(x as int, neg) == encoded(value),
            canonical(encoded(value), value < 0),
            neg == (value < 0),
        decreases x,
    ))]
    while x >= 128 {
        #[cfg(verus_keep_ghost)]
        proof! { width(x as int / 256, neg); }
        buf[len] = (x % 256) as u8;
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(buf@.take(len as int + 1) =~= buf@.take(len as int) + seq![(x as int % 256) as u8]);
        }
        len += 1;
        x /= 256;
    }
    buf[len] = (x as u8) + if neg { 128 } else { 0 };
    #[cfg(verus_keep_ghost)]
    proof! { assert(buf@.take(len as int + 1) =~= encoded(value)); }
    (buf, len + 1)
}
