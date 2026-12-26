//! Core v31.0 non-genesis timestamp rules and FMT-HDR-TIME (mainnet, default regtest).
//! Ancestry and a single host clock sample are the caller's responsibility.

use crate::median::{MAX_MTP_WINDOW, from_ring};

#[cfg(verus_keep_ghost)]
use crate::median::{count_gt, count_lt, is_median_value, lemma_median_unique};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Core v31.0 src/chain.h MAX_FUTURE_BLOCK_TIME, in seconds.
pub const MAX_FUTURE_BLOCK_TIME: u64 = 7_200;

/// Host time plus the future allowance must fit in signed seconds.
pub const MAX_HOST_NOW: u64 = 9_223_372_036_854_768_607;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum TimeError {
    Old,
    Future,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum WireOutcome {
    Ok([u8; 5]),
    Err([u8; 1]),
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn u32_le_spec(buf: Seq<u8>, off: int) -> u32 {
    (buf[off] as int
        + buf[off + 1] as int * 256
        + buf[off + 2] as int * 65_536
        + buf[off + 3] as int * 16_777_216) as u32
}

pub open spec fn u64_le_spec(buf: Seq<u8>, off: int) -> u64 {
    (u32_le_spec(buf, off) as int
        + u32_le_spec(buf, off + 4) as int * 4_294_967_296) as u64
}

pub open spec fn is_sorted(s: Seq<u32>) -> bool {
    forall|i: int, j: int| 0 <= i < j < s.len() ==> #[trigger] s[i] <= #[trigger] s[j]
}

/// Scalar timestamp decision with consensus-before-operational precedence (`R-HDR-TIME-07`..`09`).
pub open spec fn check_time_spec(t: u32, mtp: u32, max_time: u64) -> Result<(), TimeError> {
    if t <= mtp {
        Err(TimeError::Old)
    } else if (t as u64) > max_time {
        Err(TimeError::Future)
    } else {
        Ok(())
    }
}

pub open spec fn ancestors(frame: Seq<u8>) -> Seq<u32> {
    Seq::new(frame[18] as nat, |i: int| u32_le_spec(frame, 19 + 4 * i))
}

pub open spec fn encoded(m: u32) -> [u8; 5] {
    [0, (m % 256) as u8, ((m / 256) % 256) as u8,
        ((m / 65_536) % 256) as u8, (m / 16_777_216) as u8]
}

pub open spec fn expected(frame: Seq<u8>) -> WireOutcome {
    if frame.len() < 19 || frame[0] != 1 || frame[1] > 1 {
        WireOutcome::Err([1])
    } else {
        let h = u32_le_spec(frame, 2);
        let t = u32_le_spec(frame, 6);
        let now = u64_le_spec(frame, 10);
        let n = frame[18] as int;
        let required = if h < 11 { h as int } else { 11 };
        if h == 0 || h > 2_147_483_647 || now > 9_223_372_036_854_768_607
            || frame.len() != 19 + 4 * n || n > required {
            WireOutcome::Err([1])
        } else if n < required {
            WireOutcome::Err([3])
        } else {
            let mtp = choose|m: u32| is_median_value(ancestors(frame), m);
            if t <= mtp { WireOutcome::Err([2]) }
            else if t as int > now as int + 7200 { WireOutcome::Err([4]) }
            else { WireOutcome::Ok(encoded(mtp)) }
        }
    }
}

pub proof fn lemma_max_time_bounds(now: u64)
    ensures
        now <= MAX_HOST_NOW <==> now as int + 7200 <= i64::MAX,
        now <= MAX_HOST_NOW ==> now as int + 7200 <= u64::MAX,
{}

pub proof fn lemma_scalar_boundaries_and_precedence(t: u32, mtp: u32, now: u64)
    requires now <= MAX_HOST_NOW,
    ensures ({
        let r = check_time_spec(t, mtp, (now + 7200) as u64);
        &&& (r == Err(TimeError::Old) <==> t <= mtp)
        &&& (r == Err(TimeError::Future) <==> mtp < t && t as int > now as int + 7200)
        &&& (r == Ok(()) <==> mtp < t && t as int <= now as int + 7200)
    }),
{}

proof fn lemma_count_lt_le_len(s: Seq<u32>, x: u32)
    ensures
        count_lt(s, x) <= s.len(),
    decreases s.len(),
{
    if s.len() > 0 {
        lemma_count_lt_le_len(s.drop_last(), x);
    }
}

proof fn lemma_count_lt_prefix_bound(s: Seq<u32>, m: u32, k: int)
    requires
        0 <= k <= s.len(),
        forall|j: int| k <= j < s.len() ==> m <= #[trigger] s[j],
    ensures
        count_lt(s, m) <= k,
    decreases s.len(),
{
    if s.len() > k {
        let init = s.drop_last();
        assert forall|j: int| k <= j < init.len() implies m <= #[trigger] init[j] by {
            assert(init[j] == s[j]);
        };
        lemma_count_lt_prefix_bound(init, m, k);
        assert(m <= s[s.len() - 1]);
    } else {
        lemma_count_lt_le_len(s, m);
    }
}

proof fn lemma_count_gt_suffix_bound(s: Seq<u32>, m: u32, k: int)
    requires
        0 <= k <= s.len(),
        forall|j: int| 0 <= j < k ==> #[trigger] s[j] <= m,
    ensures
        count_gt(s, m) <= s.len() - k,
    decreases s.len(),
{
    if s.len() > 0 {
        let init = s.drop_last();
        if k < s.len() {
            assert forall|j: int| 0 <= j < k implies #[trigger] init[j] <= m by {
                assert(init[j] == s[j]);
            };
            lemma_count_gt_suffix_bound(init, m, k);
        } else {
            assert forall|j: int| 0 <= j < init.len() implies #[trigger] init[j] <= m by {
                assert(init[j] == s[j]);
            };
            lemma_count_gt_suffix_bound(init, m, init.len() as int);
            assert(s[s.len() - 1] <= m);
        }
    }
}

proof fn lemma_count_update(s: Seq<u32>, k: int, v: u32, x: u32)
    requires
        0 <= k < s.len(),
    ensures
        count_lt(s.update(k, v), x) + if s[k] < x { 1nat } else { 0nat }
            == count_lt(s, x) + if v < x { 1nat } else { 0nat },
        count_gt(s.update(k, v), x) + if s[k] > x { 1nat } else { 0nat }
            == count_gt(s, x) + if v > x { 1nat } else { 0nat },
    decreases s.len(),
{
    let u = s.update(k, v);
    if k == s.len() - 1 {
        assert(u.drop_last() =~= s.drop_last());
        assert(u.last() == v);
        assert(s.last() == s[k]);
    } else {
        assert(u.drop_last() =~= s.drop_last().update(k, v));
        assert(u.last() == s.last());
        assert(s.drop_last()[k] == s[k]);
        lemma_count_update(s.drop_last(), k, v, x);
    }
}

/// Any transposition preserves strict-order rank counts `count_lt` and `count_gt`.
pub proof fn lemma_swap_preserves_counts(s: Seq<u32>, i: int, j: int, x: u32)
    requires
        0 <= i < s.len(),
        0 <= j < s.len(),
    ensures
        count_lt(s.update(i, s[j]).update(j, s[i]), x) == count_lt(s, x),
        count_gt(s.update(i, s[j]).update(j, s[i]), x) == count_gt(s, x),
{
    let mid = s.update(i, s[j]);
    if i == j {
        assert(mid.update(j, s[i]) =~= s);
    } else {
        lemma_count_update(s, i, s[j], x);
        assert(mid[j] == s[j]);
        lemma_count_update(mid, j, s[i], x);
    }
}

/// For any non-empty sorted sequence, `sorted[floor(n / 2)]` satisfies `is_median_value`.
pub proof fn lemma_sorted_index_is_median(sorted: Seq<u32>)
    requires
        sorted.len() > 0,
        is_sorted(sorted),
    ensures
        is_median_value(sorted, sorted[sorted.len() as int / 2]),
{
    let n = sorted.len() as int;
    let mid = n / 2;
    let m = sorted[mid];
    assert forall|j: int| mid <= j < n implies m <= #[trigger] sorted[j] by {
        if j > mid {
            assert(0 <= mid < j < n);
        }
    };
    lemma_count_lt_prefix_bound(sorted, m, mid);
    assert forall|j: int| 0 <= j < mid + 1 implies #[trigger] sorted[j] <= m by {
        if j < mid {
            assert(0 <= j < mid < n);
        }
    };
    lemma_count_gt_suffix_bound(sorted, m, mid + 1);
}

/// Links `is_median_value` to `sorted[floor(n / 2)]` and Core upper-middle selection for even `n`.
pub proof fn lemma_median_matches_sorted_upper_middle(s: Seq<u32>, sorted: Seq<u32>, m: u32)
    requires
        s.len() > 0,
        sorted.len() == s.len(),
        is_sorted(sorted),
        is_median_value(s, m),
        count_lt(sorted, m) == count_lt(s, m),
        count_gt(sorted, m) == count_gt(s, m),
    ensures
        m == sorted[s.len() as int / 2],
        s.len() % 2 == 0 ==> ({
            let k = s.len() as int / 2;
            1 <= k < s.len() && sorted[k - 1] <= m && m == sorted[k]
        }),
{
    lemma_sorted_index_is_median(sorted);
    assert(is_median_value(sorted, m));
    lemma_median_unique(sorted, m, sorted[sorted.len() as int / 2]);
    if s.len() % 2 == 0 {
        let k = s.len() as int / 2;
        assert(0 <= k - 1 < k < sorted.len());
    }
}

}

/// Computes `host_now + 7200` iff it does not exceed `i64::MAX` (`2^63 - 1`).
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    ensures
        match res {
            None => host_now > MAX_HOST_NOW,
            Some(limit) => {
                host_now <= MAX_HOST_NOW
                    && limit as int == host_now as int + 7200
                    && limit <= i64::MAX as u64
                    && (limit as i64) as int == host_now as int + 7200
            },
        },
))]
pub fn max_time(host_now: u64) -> Option<u64> {
    if host_now > MAX_HOST_NOW {
        None
    } else {
        Some(host_now + MAX_FUTURE_BLOCK_TIME)
    }
}

/// Checks a candidate block timestamp against parent MTP (permanent `Old`) before `max_time`
/// (temporary `Future`).
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    ensures
        res == check_time_spec(t, mtp, max_time),
        t <= mtp ==> res == Err(TimeError::Old),
        t > mtp && (t as u64) > max_time ==> res == Err(TimeError::Future),
        t > mtp && (t as u64) <= max_time ==> res == Ok(()),
))]
pub fn check_time(t: u32, mtp: u32, max_time: u64) -> Result<(), TimeError> {
    if t <= mtp {
        Err(TimeError::Old)
    } else if (t as u64) > max_time {
        Err(TimeError::Future)
    } else {
        Ok(())
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    requires
        off + 4 <= buf@.len(), buf@.len() <= usize::MAX,
    ensures
        res == u32_le_spec(buf@, off as int),
))]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    let b0 = buf[off] as u32;
    let b1 = buf[off + 1] as u32;
    let b2 = buf[off + 2] as u32;
    let b3 = buf[off + 3] as u32;
    b0 + b1 * 256 + b2 * 65_536 + b3 * 16_777_216
}

#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    requires
        off + 8 <= buf@.len(), buf@.len() <= usize::MAX,
    ensures
        res == u64_le_spec(buf@, off as int),
))]
fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    let lo = read_u32_le(buf, off) as u64;
    let hi = read_u32_le(buf, off + 4) as u64;
    lo + hi * 4_294_967_296
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == encoded(mtp)))]
fn encode_ok(mtp: u32) -> [u8; 5] {
    [
        0,
        (mtp % 256) as u8,
        ((mtp / 256) % 256) as u8,
        ((mtp / 65_536) % 256) as u8,
        (mtp / 16_777_216) as u8,
    ]
}

/// FMT-HDR-TIME checks domain and missing context before old and future timestamps.
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == expected(frame@)))]
pub fn eval_frame_wire(frame: &[u8]) -> WireOutcome {
    if frame.len() < 19 || frame[0] != 1 || frame[1] > 1 {
        return WireOutcome::Err([1]);
    }
    let height = read_u32_le(frame, 2);
    let time = read_u32_le(frame, 6);
    let Some(limit) = max_time(read_u64_le(frame, 10)) else {
        return WireOutcome::Err([1]);
    };
    let count = frame[18] as usize;
    let required = if height < 11 { height as usize } else { 11 };
    if height == 0 || height > i32::MAX as u32 || count > required || frame.len() != 19 + 4 * count
    {
        return WireOutcome::Err([1]);
    }
    if count < required {
        return WireOutcome::Err([3]);
    }

    // Tie the frame bound to the native ancestry window at compile time.
    let mut times: [u32; MAX_MTP_WINDOW] = [0u32; 11];
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= count <= 11,
            frame@.len() == 19 + 4 * count,
            frame@[18] as int == count,
            forall|j: int| 0 <= j < i ==> times@[j] == u32_le_spec(frame@, 19 + 4 * j),
        decreases count - i,
    ))]
    while i < count {
        times[i] = read_u32_le(frame, 19 + 4 * i);
        i += 1;
    }
    let mtp = from_ring(&times, height - 1);
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(times@.take(count as int) =~= ancestors(frame@));
        let m = choose|x: u32| is_median_value(ancestors(frame@), x);
        assert(is_median_value(ancestors(frame@), mtp));
        lemma_median_unique(ancestors(frame@), m, mtp);
    }
    match check_time(time, mtp, limit) {
        Ok(()) => WireOutcome::Ok(encode_ok(mtp)),
        Err(TimeError::Old) => WireOutcome::Err([2]),
        Err(TimeError::Future) => WireOutcome::Err([4]),
    }
}
