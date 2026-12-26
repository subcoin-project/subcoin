#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

type Hash = [u8; 32];

pub const MAX_MONEY: u64 = 2_100_000_000_000_000;
pub const MAX_SCRIPT_LEN: usize = 10_000;

pub struct TipView {
    pub height: u32,
    pub hash: Hash,
}

pub enum ReadQuery {
    Tip,
    ActiveHash(u32),
    Header(Hash),
    Coin,
}

pub struct CoinView {
    pub sats: u64,
    pub height: u32,
    pub script_len: usize,
}

pub enum ReadValue {
    Tip,
    ActiveHash(Hash),
    Header(Option<[u8; 80]>),
    Coin(Option<CoinView>),
}

pub enum Check {
    Accept,
    Reject,
    Genesis(Hash),
    Header(Hash, [u8; 80]),
}

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn hash_eq_spec(a: Hash, b: Hash) -> bool {
    forall|i: int| 0 <= i < 32 ==> a@[i] == b@[i]
}

pub open spec fn prev_zero_spec(raw: [u8; 80]) -> bool {
    forall|i: int| 4 <= i < 36 ==> raw@[i] == 0u8
}

pub open spec fn request(tip: TipView, q: ReadQuery, v: ReadValue) -> Check {
    match (q, v) {
        (ReadQuery::Tip, ReadValue::Tip) => Check::Accept,
        (ReadQuery::Coin, ReadValue::Coin(None)) => Check::Accept,
        (ReadQuery::ActiveHash(h), ReadValue::ActiveHash(x)) =>
            if h > tip.height || (h == tip.height && !hash_eq_spec(x, tip.hash)) { Check::Reject }
            else if h == 0 { Check::Genesis(x) } else { Check::Accept },
        (ReadQuery::Header(h), ReadValue::Header(None)) =>
            if hash_eq_spec(h, tip.hash) { Check::Reject } else { Check::Accept },
        (ReadQuery::Header(h), ReadValue::Header(Some(raw))) =>
            if (tip.height == 0 && (!hash_eq_spec(h, tip.hash) || !prev_zero_spec(raw)))
                || (tip.height > 0 && hash_eq_spec(h, tip.hash) && prev_zero_spec(raw))
            { Check::Reject } else { Check::Header(h, raw) },
        (ReadQuery::Coin, ReadValue::Coin(Some(c))) =>
            if c.sats <= 2_100_000_000_000_000 && 0 < c.height <= tip.height && c.script_len <= 10_000
            { Check::Accept } else { Check::Reject },
        _ => Check::Reject,
    }
}

pub open spec fn accepted(check: Check, digest: Option<Hash>) -> bool {
    match (check, digest) {
        (Check::Accept, None) => true,
        (Check::Genesis(x), Some(d)) => hash_eq_spec(d, x),
        (Check::Header(h, _), Some(d)) => hash_eq_spec(d, h),
        _ => false,
    }
}

pub open spec fn valid(tip: TipView, q: ReadQuery, v: ReadValue, genesis: Hash, header: Hash) -> bool {
    let check = request(tip, q, v);
    accepted(check, match check {
        Check::Genesis(_) => Some(genesis),
        Check::Header(_, _) => Some(header),
        _ => None,
    })
}

pub proof fn lemma_typed(tip: TipView, q: ReadQuery, v: ReadValue, genesis: Hash, header: Hash)
    ensures valid(tip, q, v, genesis, header) <==> match (q, v) {
        (ReadQuery::Tip, ReadValue::Tip) => true,
        (ReadQuery::Coin, ReadValue::Coin(None)) => true,
        (ReadQuery::ActiveHash(h), ReadValue::ActiveHash(x)) =>
            h <= tip.height && (h == tip.height ==> hash_eq_spec(x, tip.hash))
                && (h == 0 ==> hash_eq_spec(genesis, x)),
        (ReadQuery::Header(h), ReadValue::Header(None)) => !hash_eq_spec(h, tip.hash),
        (ReadQuery::Header(h), ReadValue::Header(Some(raw))) =>
            hash_eq_spec(header, h) && (tip.height == 0 ==> hash_eq_spec(h, tip.hash))
                && (hash_eq_spec(h, tip.hash) ==> (tip.height == 0 <==> prev_zero_spec(raw))),
        (ReadQuery::Coin, ReadValue::Coin(Some(c))) =>
            c.sats <= 2_100_000_000_000_000 && 0 < c.height <= tip.height && c.script_len <= 10_000,
        _ => false,
    },
{}

pub proof fn lemma_mutation(t: TipView, g: Hash, h: Hash, x: Hash, raw: [u8; 80], d: Hash, i: int)
    ensures
        0 <= i < 32 && x@[i] != t.hash@[i] ==>
            !valid(t, ReadQuery::ActiveHash(t.height), ReadValue::ActiveHash(x), g, d),
        0 <= i < 32 && g@[i] != x@[i] ==>
            !valid(t, ReadQuery::ActiveHash(0), ReadValue::ActiveHash(x), g, d),
        0 <= i < 32 && d@[i] != h@[i] ==>
            !valid(t, ReadQuery::Header(h), ReadValue::Header(Some(raw)), g, d),
        t.height == 0 && 4 <= i < 36 && raw@[i] != 0 ==>
            !valid(t, ReadQuery::Header(h), ReadValue::Header(Some(raw)), g, d),
{}

pub proof fn lemma_tip(t: TipView, g: Hash, x: Hash, raw: [u8; 80], d: Hash)
    ensures
        !valid(t, ReadQuery::Header(t.hash), ReadValue::Header(None), g, d),
        t.height > 0 && prev_zero_spec(raw) ==>
            !valid(t, ReadQuery::Header(t.hash), ReadValue::Header(Some(raw)), g, d),
        t.height == 0 && valid(t, ReadQuery::ActiveHash(0), ReadValue::ActiveHash(x), g, d)
            ==> hash_eq_spec(g, t.hash),
{
    if t.height == 0 && valid(t, ReadQuery::ActiveHash(0), ReadValue::ActiveHash(x), g, d) {
        assert forall|i: int| 0 <= i < 32 implies #[trigger] g@[i] == t.hash@[i] by {
            assert(g@[i] == x@[i] && x@[i] == t.hash@[i]);
        }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result <==> hash_eq_spec(a, b)))]
fn hash_eq(a: Hash, b: Hash) -> bool {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant i <= 32, forall|j: int| 0 <= j && j < i as int ==> a@[j] == b@[j],
        decreases 32 - i as int,
    ))]
    while i < 32 {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result <==> prev_zero_spec(raw)))]
fn prev_is_zero(raw: [u8; 80]) -> bool {
    let mut i: usize = 4;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant 4 <= i && i <= 36, forall|j: int| 4 <= j && j < i as int ==> raw@[j] == 0u8,
        decreases 36 - i as int,
    ))]
    while i < 36 {
        if raw[i] != 0 {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == request(tip, q, v)))]
pub fn inspect(tip: TipView, q: ReadQuery, v: ReadValue) -> Check {
    match (q, v) {
        (ReadQuery::Tip, ReadValue::Tip) | (ReadQuery::Coin, ReadValue::Coin(None)) => {
            Check::Accept
        }
        (ReadQuery::ActiveHash(h), ReadValue::ActiveHash(x)) => {
            if h > tip.height || (h == tip.height && !hash_eq(x, tip.hash)) {
                Check::Reject
            } else if h == 0 {
                Check::Genesis(x)
            } else {
                Check::Accept
            }
        }
        (ReadQuery::Header(h), ReadValue::Header(None)) if !hash_eq(h, tip.hash) => Check::Accept,
        (ReadQuery::Header(h), ReadValue::Header(Some(raw))) => {
            let is_tip = hash_eq(h, tip.hash);
            if (tip.height == 0 && !is_tip) || (is_tip && (tip.height == 0) != prev_is_zero(raw)) {
                Check::Reject
            } else {
                Check::Header(h, raw)
            }
        }
        (ReadQuery::Coin, ReadValue::Coin(Some(c)))
            if c.sats <= MAX_MONEY
                && c.height > 0
                && c.height <= tip.height
                && c.script_len <= MAX_SCRIPT_LEN =>
        {
            Check::Accept
        }
        _ => Check::Reject,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r <==> accepted(check, digest)))]
pub fn finish(check: Check, digest: Option<Hash>) -> bool {
    match (check, digest) {
        (Check::Accept, None) => true,
        (Check::Genesis(x) | Check::Header(x, _), Some(d)) => hash_eq(d, x),
        _ => false,
    }
}
