//! Verified Bitcoin Core v31.0 median-time-past (`GetMedianTimePast`) over a
//! preselected candidate ancestry window of `1..=11` block timestamps.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Maximum Bitcoin Core `nMedianTimeSpan` window length.
pub const MAX_MTP_WINDOW: usize = 11;

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn count_lt(s: Seq<u32>, x: u32) -> nat
    decreases s.len(),
{
    if s.len() == 0 {
        0
    } else {
        count_lt(s.drop_last(), x) + if s.last() < x { 1nat } else { 0nat }
    }
}

pub open spec fn count_gt(s: Seq<u32>, x: u32) -> nat
    decreases s.len(),
{
    if s.len() == 0 {
        0
    } else {
        count_gt(s.drop_last(), x) + if s.last() > x { 1nat } else { 0nat }
    }
}

pub open spec fn is_member(s: Seq<u32>, x: u32) -> bool {
    exists|i: int| 0 <= i < s.len() && s[i] == x
}

/// Exact upper-median rank property (`sorted[n / 2]`) for `n >= 1`, including ties.
pub open spec fn is_median_value(s: Seq<u32>, m: u32) -> bool {
    let n = s.len() as int;
    n > 0
        && count_lt(s, m) as int <= n / 2
        && count_gt(s, m) as int <= n - 1 - n / 2
}

proof fn lemma_min_index(s: Seq<u32>, best: int, idx: int) -> (k: int)
    requires
        0 <= best < s.len(),
        0 <= idx <= s.len(),
        forall|j: int| 0 <= j < idx ==> s[best] <= s[j],
    ensures
        0 <= k < s.len(),
        forall|j: int| 0 <= j < s.len() ==> s[k] <= s[j],
    decreases s.len() - idx,
{
    if idx == s.len() {
        best
    } else {
        let next = if s[idx] < s[best] { idx } else { best };
        lemma_min_index(s, next, idx + 1)
    }
}

proof fn lemma_count_lt_zero(s: Seq<u32>, x: u32)
    requires
        forall|j: int| 0 <= j < s.len() ==> x <= s[j],
    ensures
        count_lt(s, x) == 0,
    decreases s.len(),
{
    if s.len() > 0 {
        let init = s.drop_last();
        assert forall|j: int| 0 <= j < init.len() implies x <= init[j] by {
            assert(init[j] == s[j]);
        };
        lemma_count_lt_zero(init, x);
        assert(x <= s[s.len() - 1]);
    }
}

proof fn lemma_max_under_threshold(s: Seq<u32>, t: nat, best: int, idx: int) -> (k: int)
    requires
        0 <= best < s.len(),
        count_lt(s, s[best]) <= t,
        0 <= idx <= s.len(),
        forall|j: int| 0 <= j < idx && count_lt(s, #[trigger] s[j]) <= t ==> s[j] <= s[best],
    ensures
        0 <= k < s.len(),
        count_lt(s, s[k]) <= t,
        forall|j: int| 0 <= j < s.len() && count_lt(s, #[trigger] s[j]) <= t ==> s[j] <= s[k],
    decreases s.len() - idx,
{
    if idx == s.len() {
        best
    } else {
        let next = if count_lt(s, s[idx]) <= t && s[idx] > s[best] { idx } else { best };
        lemma_max_under_threshold(s, t, next, idx + 1)
    }
}

proof fn lemma_exists_gt(s: Seq<u32>, m: u32) -> (k: int)
    requires
        count_gt(s, m) > 0,
    ensures
        0 <= k < s.len() && s[k] > m,
    decreases s.len(),
{
    if s.last() > m {
        s.len() - 1
    } else {
        let k = lemma_exists_gt(s.drop_last(), m);
        assert(s.drop_last()[k] == s[k]);
        k
    }
}

proof fn lemma_min_above(s: Seq<u32>, m: u32, best: int, idx: int) -> (k: int)
    requires
        0 <= best < s.len(),
        s[best] > m,
        0 <= idx <= s.len(),
        forall|j: int| 0 <= j < idx && s[j] > m ==> s[best] <= s[j],
    ensures
        0 <= k < s.len(),
        s[k] > m,
        forall|j: int| 0 <= j < s.len() && s[j] > m ==> s[k] <= s[j],
    decreases s.len() - idx,
{
    if idx == s.len() {
        best
    } else {
        let next = if s[idx] > m && s[idx] < s[best] { idx } else { best };
        lemma_min_above(s, m, next, idx + 1)
    }
}

proof fn lemma_partition_gap(s: Seq<u32>, m: u32, m_next: u32)
    requires
        m < m_next,
        forall|j: int| 0 <= j < s.len() && s[j] > m ==> m_next <= s[j],
    ensures
        count_lt(s, m_next) + count_gt(s, m) == s.len(),
    decreases s.len(),
{
    if s.len() > 0 {
        let init = s.drop_last();
        assert forall|j: int| 0 <= j < init.len() && init[j] > m implies m_next <= init[j] by {
            assert(init[j] == s[j]);
        };
        lemma_partition_gap(init, m, m_next);
        if s.last() > m {
            assert(s[s.len() - 1] > m);
        }
    }
}

proof fn lemma_median_exists(s: Seq<u32>) -> (k: int)
    requires
        s.len() > 0,
    ensures
        0 <= k < s.len() && is_median_value(s, s[k]),
{
    let n = s.len() as int;
    let t: nat = (n / 2) as nat;
    let min_i = lemma_min_index(s, 0, 1);
    lemma_count_lt_zero(s, s[min_i]);
    let best = lemma_max_under_threshold(s, t, min_i, 0);
    if count_gt(s, s[best]) as int > n - 1 - n / 2 {
        let seed = lemma_exists_gt(s, s[best]);
        let next = lemma_min_above(s, s[best], seed, 0);
        lemma_partition_gap(s, s[best], s[next]);
        assert(count_lt(s, s[next]) <= t);
        assert(s[next] <= s[best]);
    }
    best
}

proof fn lemma_split_lt_gt(s: Seq<u32>, lo: u32, hi: u32)
    requires
        lo < hi,
    ensures
        count_lt(s, hi) + count_gt(s, lo) >= s.len(),
    decreases s.len(),
{
    if s.len() > 0 {
        lemma_split_lt_gt(s.drop_last(), lo, hi);
    }
}

/// Any value satisfying `is_median_value` is unique, pinning down `sorted[n / 2]`.
pub proof fn lemma_median_unique(s: Seq<u32>, a: u32, b: u32)
    requires
        is_median_value(s, a) && is_median_value(s, b),
    ensures
        a == b,
{
    if a < b {
        lemma_split_lt_gt(s, a, b);
    } else if b < a {
        lemma_split_lt_gt(s, b, a);
    }
}

}

/// Computes the Bitcoin Core median-time-past (`sorted[n / 2]`, upper median for even `n`)
/// over a preselected ancestry window of `1..=11` timestamps, or `None` iff the count is invalid.
#[cfg_attr(verus_keep_ghost,verus_spec(res =>
    ensures
        match res {
            None => times@.len() == 0 || times@.len() > MAX_MTP_WINDOW as int,
            Some(m) => {
                1 <= times@.len() <= MAX_MTP_WINDOW as int
                    && is_member(times@, m)
                    && is_median_value(times@, m)
            },
        },
))]
pub fn median_time_past(times: &[u32]) -> Option<u32> {
    let n = times.len();
    if n == 0 || n > MAX_MTP_WINDOW {
        return None;
    }

    let max_lower = n / 2;
    let max_greater = (n - 1) - max_lower;
    let mut i: usize = 0;

    #[cfg_attr(verus_keep_ghost,verus_spec(
        invariant
            1 <= n <= MAX_MTP_WINDOW,
            n == times@.len(),
            max_lower as int == (n as int) / 2,
            max_greater as int == (n as int) - 1 - (max_lower as int),
            0 <= i <= n,
            forall|k: int| 0 <= k < i as int ==> !is_median_value(times@, #[trigger] times@[k]),
        decreases n - i,
    ))]
    while i < n {
        let candidate = times[i];
        let mut lower: usize = 0;
        let mut greater: usize = 0;
        let mut j: usize = 0;

        #[cfg_attr(verus_keep_ghost,verus_spec(
            invariant
                1 <= n <= MAX_MTP_WINDOW,
                n == times@.len(),
                0 <= i < n,
                candidate == times@[i as int],
                0 <= j <= n,
                lower <= j,
                greater <= j,
                lower as nat == count_lt(times@.take(j as int), candidate),
                greater as nat == count_gt(times@.take(j as int), candidate),
            decreases n - j,
        ))]
        while j < n {
            let v = times[j];
            if v < candidate {
                lower += 1;
            } else if v > candidate {
                greater += 1;
            }
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(times@.take((j + 1) as int).drop_last() =~= times@.take(j as int));
                assert(times@.take((j + 1) as int).last() == v);
            }
            j += 1;
        }

        #[cfg(verus_keep_ghost)]
        proof! {
            assert(times@.take(n as int) =~= times@);
        }

        if lower <= max_lower && greater <= max_greater {
            #[cfg(verus_keep_ghost)]
            proof! {
                assert(times@[i as int] == candidate);
            }
            return Some(candidate);
        }

        i += 1;
    }

    #[cfg(verus_keep_ghost)]
    proof! {
        let k = lemma_median_exists(times@);
        assert(!is_median_value(times@, times@[k]));
    }
    None
}

/// The lineage ring contains the first h+1 timestamps until it fills.
#[cfg_attr(verus_keep_ghost,verus_spec(m =>
    ensures ({
        let len = if height < 10 { height as int + 1 } else { 11int };
        is_member(times@.take(len),m) && is_median_value(times@.take(len),m)
    }),
))]
pub fn from_ring(times: &[u32; MAX_MTP_WINDOW], height: u32) -> u32 {
    let len = if height < 10 {
        height as usize + 1
    } else {
        MAX_MTP_WINDOW
    };
    let (used, _) = times.as_slice().split_at(len);
    median_time_past(used).expect("the timestamp window contains 1 to 11 entries")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ref_median(times: &[u32]) -> u32 {
        let mut buf = [0u32; MAX_MTP_WINDOW];
        buf[..times.len()].copy_from_slice(times);
        buf[..times.len()].sort_unstable();
        buf[times.len() / 2]
    }

    #[test]
    fn invalid_counts_return_none() {
        assert_eq!(median_time_past(&[]), None);
        assert_eq!(median_time_past(&[1; 12]), None);
        assert_eq!(median_time_past(&[0; 16]), None);
    }

    #[test]
    fn early_heights_and_lineage_regtest_window() {
        let t0 = 1_296_688_602u32;
        assert_eq!(median_time_past(&[t0]), Some(t0));
        assert_eq!(median_time_past(&[t0, t0 + 50]), Some(t0 + 50));
        assert_eq!(median_time_past(&[t0 + 50, t0]), Some(t0 + 50));
        assert_eq!(median_time_past(&[t0, t0 + 50, t0 + 60]), Some(t0 + 50));
        assert_eq!(
            median_time_past(&[t0, t0 + 50, t0 + 60, t0 + 51]),
            Some(t0 + 51)
        );
        let h10 = [
            t0,
            t0 + 50,
            t0 + 60,
            t0 + 51,
            t0 + 104,
            t0 + 105,
            t0 + 106,
            t0 + 107,
            t0 + 108,
            t0 + 109,
            t0 + 110,
        ];
        assert_eq!(median_time_past(&h10), Some(t0 + 105));
        let mut h11 = h10;
        h11[0] = t0 + 200;
        assert_eq!(median_time_past(&h11), Some(t0 + 106));
    }

    #[test]
    fn ties_extremes_and_reference_equivalence() {
        let vectors: &[&[u32]] = &[
            &[0],
            &[u32::MAX],
            &[0, u32::MAX],
            &[u32::MAX, 0, u32::MAX],
            &[0, 0, u32::MAX],
            &[1, 1, 2, 2],
            &[2, 1, 2, 1],
            &[1, 1, 1, 2],
            &[1, 2, 2, 2],
            &[42, 42, 42, 42, 42],
            &[9, 1, 8, 2, 7, 3, 6, 4, 5],
            &[5, 5, 5, 5, 5, 6, 6, 6, 6, 6, 6],
            &[5, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6],
            &[u32::MAX, 10, 0, 10, 9, 10, 11, 10, 1, 2, 3],
        ];
        for &v in vectors {
            assert_eq!(median_time_past(v), Some(ref_median(v)));
        }
        for len in 1..=MAX_MTP_WINDOW {
            let all_eq = [7u32; MAX_MTP_WINDOW];
            assert_eq!(median_time_past(&all_eq[..len]), Some(7));
        }
    }
}
