#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct CoinRef<'a> {
    pub sats: u64,
    pub height: u32,
    pub coinbase: bool,
    pub script: &'a [u8],
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum Transition {
    Create,
    Spend,
    Unsupported,
    Corrupt,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures (result <==> spec::bytes_eq(a@, b@))))]
fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    let len = a.len();
    if len != b.len() {
        return false;
    }
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            len == a@.len(),
            len == b@.len(),
            i <= len,
            forall|j: int| 0 <= j < i ==> a@[j] == b@[j],
        decreases len - i,
    ))]
    while i < len {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result <==> spec::coin_eq(spec::coin_view(*a), spec::coin_view(*b)))
))]
fn coin_eq(a: &CoinRef<'_>, b: &CoinRef<'_>) -> bool {
    a.sats == b.sats
        && a.height == b.height
        && a.coinbase == b.coinbase
        && bytes_eq(a.script, b.script)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result <==> spec::opt_coin_eq(spec::opt_coin_view(a), spec::opt_coin_view(b)))
))]
pub fn opt_coin_eq(a: Option<CoinRef<'_>>, b: Option<CoinRef<'_>>) -> bool {
    match a {
        None => b.is_none(),
        Some(x) => match b {
            None => false,
            Some(y) => coin_eq(&x, &y),
        },
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result == spec::classify(exp_present, next_present, already_removed))
))]
pub fn classify_change(exp_present: bool, next_present: bool, already_removed: bool) -> Transition {
    if exp_present && next_present {
        Transition::Unsupported
    } else if !exp_present && !next_present {
        Transition::Corrupt
    } else if exp_present {
        Transition::Spend
    } else if already_removed {
        Transition::Unsupported
    } else {
        Transition::Create
    }
}

#[cfg(verus_keep_ghost)]
pub mod spec {
    use super::*;
    use vstd::prelude::*;
    verus! {
        pub struct CoinView { pub sats: u64, pub height: u32, pub coinbase: bool, pub script: Seq<u8> }
        pub open spec fn coin_view<'a>(c: CoinRef<'a>) -> CoinView { CoinView { sats: c.sats, height: c.height, coinbase: c.coinbase, script: c.script@ } }
        pub open spec fn opt_coin_view<'a>(c: Option<CoinRef<'a>>) -> Option<CoinView> { match c { Option::Some(v) => Option::Some(coin_view(v)), Option::None => Option::None } }
        pub open spec fn bytes_eq(a: Seq<u8>, b: Seq<u8>) -> bool { a.len() == b.len() && forall|i: int| 0 <= i < a.len() ==> a[i] == b[i] }
        pub open spec fn coin_eq(a: CoinView, b: CoinView) -> bool { a.sats == b.sats && a.height == b.height && a.coinbase == b.coinbase && bytes_eq(a.script, b.script) }
        pub open spec fn opt_coin_eq(a: Option<CoinView>, b: Option<CoinView>) -> bool {
            match (a, b) { (Option::None, Option::None) => true, (Option::Some(x), Option::Some(y)) => coin_eq(x, y), _ => false }
        }
        pub open spec fn is_overwrite(exp: Option<CoinView>, next: Option<CoinView>, removed: bool) -> bool {
            (exp.is_some() && next.is_some()) || (exp.is_none() && next.is_some() && removed)
        }
        pub open spec fn classify(exp: bool, next: bool, removed: bool) -> Transition {
            if exp && next { Transition::Unsupported } else if !exp && !next { Transition::Corrupt } else if exp { Transition::Spend } else if removed { Transition::Unsupported } else { Transition::Create }
        }
        pub open spec fn check_spec(cur: Option<CoinView>, exp: Option<CoinView>, next: Option<CoinView>, removed: bool) -> Transition {
            match classify(exp.is_some(), next.is_some(), removed) {
                Transition::Create => if opt_coin_eq(cur, exp) { Transition::Create } else { Transition::Corrupt },
                Transition::Spend => if opt_coin_eq(cur, exp) { Transition::Spend } else { Transition::Corrupt },
                Transition::Unsupported => Transition::Unsupported,
                Transition::Corrupt => Transition::Corrupt,
            }
        }
        pub proof fn lemma_bytes_eq_iff_seq(a: Seq<u8>, b: Seq<u8>) ensures bytes_eq(a, b) <==> (a == b), { if bytes_eq(a, b) { assert(a =~= b); } }
        pub proof fn lemma_coin_eq_iff_view(a: CoinView, b: CoinView) ensures coin_eq(a, b) <==> (a == b), { lemma_bytes_eq_iff_seq(a.script, b.script); }
        pub proof fn lemma_opt_coin_eq_iff_view(a: Option<CoinView>, b: Option<CoinView>) ensures opt_coin_eq(a, b) <==> (a == b), {
            match (a, b) { (Option::Some(x), Option::Some(y)) => lemma_coin_eq_iff_view(x, y), _ => {} }
        }
        pub proof fn lemma_check_accept_exact(cur: Option<CoinView>, exp: Option<CoinView>, next: Option<CoinView>, removed: bool)
            ensures
                (check_spec(cur, exp, next, removed) == Transition::Create) <==> (cur.is_none() && exp.is_none() && next.is_some() && !removed),
                (check_spec(cur, exp, next, removed) == Transition::Spend) <==> (cur == exp && exp.is_some() && next.is_none()),
                (check_spec(cur, exp, next, removed) == Transition::Unsupported) <==> is_overwrite(exp, next, removed),
                (check_spec(cur, exp, next, removed) == Transition::Corrupt) <==> (!is_overwrite(exp, next, removed) && ((exp.is_none() && next.is_none()) || cur != exp)),
        { lemma_opt_coin_eq_iff_view(cur, exp); }
    }
}

#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use super::*;

    #[test]
    fn absent_vs_zero_coin_and_last_byte() {
        let zero = CoinRef {
            sats: 0,
            height: 0,
            coinbase: false,
            script: &[],
        };
        assert!(opt_coin_eq(None, None) && opt_coin_eq(Some(zero), Some(zero)));
        assert!(!opt_coin_eq(None, Some(zero)) && !opt_coin_eq(Some(zero), None));
        let a = CoinRef {
            script: &[0x51, 0],
            ..zero
        };
        let b = CoinRef {
            script: &[0x51, 1],
            ..zero
        };
        assert!(!opt_coin_eq(Some(a), Some(b)));
    }
}
