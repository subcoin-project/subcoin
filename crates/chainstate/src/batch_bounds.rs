#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const BATCH_SIZE: u64 = 16;
pub const MAX_BATCHES: u64 = 255;
pub const MAX_STEPS: u64 = BATCH_SIZE * MAX_BATCHES;

/// Ordered disconnect-then-connect slice bounds for one staged batch cursor.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct Bounds {
    pub disconnect_start: u64,
    pub disconnect_end: u64,
    pub connect_start: u64,
    pub connect_end: u64,
    pub final_chunk: bool,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn min_nat(a: nat, b: nat) -> nat { if a < b { a } else { b } }
pub open spec fn sub_nat(a: nat, b: nat) -> nat { if a > b { (a - b) as nat } else { 0nat } }
pub open spec fn valid_steps_spec(d: nat, c: nat) -> bool { 1nat <= d + c && d + c <= 4080nat }
pub open spec fn batches_spec(d: nat, c: nat) -> nat {
    if d + c == 0nat { 0nat } else { ((((d + c - 1nat) as nat) / 16nat) + 1nat) as nat }
}
pub open spec fn valid_cursor_spec(d: nat, c: nat, cursor: nat) -> bool {
    valid_steps_spec(d, c) && cursor < batches_spec(d, c)
}
pub open spec fn window_end_spec(d: nat, c: nat, cursor: nat) -> nat {
    min_nat(((cursor + 1nat) * 16nat) as nat, (d + c) as nat)
}
pub open spec fn disconnect_start_spec(d: nat, cursor: nat) -> nat { min_nat((cursor * 16nat) as nat, d) }
pub open spec fn disconnect_end_spec(d: nat, c: nat, cursor: nat) -> nat { min_nat(window_end_spec(d, c, cursor), d) }
pub open spec fn connect_start_spec(d: nat, cursor: nat) -> nat { sub_nat((cursor * 16nat) as nat, d) }
pub open spec fn connect_end_spec(d: nat, c: nat, cursor: nat) -> nat { sub_nat(window_end_spec(d, c, cursor), d) }
pub open spec fn span_len_spec(ds: nat, de: nat, cs: nat, ce: nat) -> nat {
    (sub_nat(de, ds) + sub_nat(ce, cs)) as nat
}
pub open spec fn remaining_spec(d: nat, c: nat, ds: nat, cs: nat) -> nat {
    (sub_nat(d, ds) + sub_nat(c, cs)) as nat
}
pub open spec fn bounds_matches_spec(d: nat, c: nat, cursor: nat, b: Bounds) -> bool {
    (b.disconnect_start as nat) == disconnect_start_spec(d, cursor)
        && (b.disconnect_end as nat) == disconnect_end_spec(d, c, cursor)
        && (b.connect_start as nat) == connect_start_spec(d, cursor)
        && (b.connect_end as nat) == connect_end_spec(d, c, cursor)
        && b.final_chunk == (cursor + 1nat == batches_spec(d, c))
}
pub open spec fn covered_steps_spec(d: nat, c: nat, count: nat) -> nat
    decreases count,
{
    if count == 0nat {
        0nat
    } else {
        let prev = (count - 1nat) as nat;
        (covered_steps_spec(d, c, prev)
            + span_len_spec(
                disconnect_start_spec(d, prev),
                disconnect_end_spec(d, c, prev),
                connect_start_spec(d, prev),
                connect_end_spec(d, c, prev),
            )) as nat
    }
}

pub proof fn lemma_no_overlap(d: nat, c: nat, k1: nat, k2: nat)
    requires valid_steps_spec(d, c), k1 < k2, k2 < batches_spec(d, c),
    ensures
        disconnect_end_spec(d, c, k1) <= disconnect_start_spec(d, k2),
        connect_end_spec(d, c, k1) <= connect_start_spec(d, k2),
        remaining_spec(d, c, disconnect_end_spec(d, c, k2), connect_end_spec(d, c, k2))
            < remaining_spec(d, c, disconnect_end_spec(d, c, k1), connect_end_spec(d, c, k1)),
{
    assert((k1 + 1nat) * 16nat <= k2 * 16nat && k2 * 16nat < d + c);
    assert(window_end_spec(d, c, k1) <= k2 * 16nat && window_end_spec(d, c, k2) > k2 * 16nat);
}

pub proof fn lemma_contiguous_step(d: nat, c: nat, k: nat)
    requires valid_steps_spec(d, c), k + 1nat < batches_spec(d, c),
    ensures
        valid_cursor_spec(d, c, k) && valid_cursor_spec(d, c, (k + 1nat) as nat),
        disconnect_end_spec(d, c, k) == disconnect_start_spec(d, (k + 1nat) as nat),
        connect_end_spec(d, c, k) == connect_start_spec(d, (k + 1nat) as nat),
        remaining_spec(d, c, disconnect_end_spec(d, c, (k + 1nat) as nat), connect_end_spec(d, c, (k + 1nat) as nat))
            < remaining_spec(d, c, disconnect_end_spec(d, c, k), connect_end_spec(d, c, k)),
{
    let next = (k + 1nat) as nat;
    assert(next * 16nat < d + c && window_end_spec(d, c, k) == next * 16nat);
    assert(window_end_spec(d, c, next) > next * 16nat);
}

pub proof fn lemma_covered_steps(d: nat, c: nat, count: nat)
    requires valid_steps_spec(d, c), count <= batches_spec(d, c),
    ensures covered_steps_spec(d, c, count) == min_nat((count * 16nat) as nat, (d + c) as nat),
    decreases count,
{
    if count > 0nat {
        let prev = (count - 1nat) as nat;
        lemma_covered_steps(d, c, prev);
        assert(prev * 16nat < d + c);
        assert(span_len_spec(
            disconnect_start_spec(d, prev),
            disconnect_end_spec(d, c, prev),
            connect_start_spec(d, prev),
            connect_end_spec(d, c, prev),
        ) == min_nat((count * 16nat) as nat, (d + c) as nat) - prev * 16nat);
    }
}

pub proof fn lemma_endpoints_and_final(d: nat, c: nat)
    requires valid_steps_spec(d, c),
    ensures
        1nat <= batches_spec(d, c) && batches_spec(d, c) <= 255nat,
        disconnect_start_spec(d, 0nat) == 0nat && connect_start_spec(d, 0nat) == 0nat,
        disconnect_end_spec(d, c, (batches_spec(d, c) - 1nat) as nat) == d,
        connect_end_spec(d, c, (batches_spec(d, c) - 1nat) as nat) == c,
        remaining_spec(d, c, disconnect_end_spec(d, c, (batches_spec(d, c) - 1nat) as nat),
            connect_end_spec(d, c, (batches_spec(d, c) - 1nat) as nat)) == 0nat,
        covered_steps_spec(d, c, batches_spec(d, c)) == d + c,
{
    let n = batches_spec(d, c);
    assert(n * 16nat >= d + c);
    lemma_covered_steps(d, c, n);
}

pub proof fn lemma_disconnect_covered(d: nat, c: nat, i: nat) -> (k: nat)
    requires valid_steps_spec(d, c), i < d,
    ensures
        valid_cursor_spec(d, c, k),
        disconnect_start_spec(d, k) <= i && i < disconnect_end_spec(d, c, k),
        forall|other: nat| valid_cursor_spec(d, c, other)
            && #[trigger] disconnect_start_spec(d, other) <= i
            && i < disconnect_end_spec(d, c, other) ==> other == k,
{
    let k: nat = (i / 16nat) as nat;
    assert(k * 16nat <= i && i < (k + 1nat) * 16nat && valid_cursor_spec(d, c, k));
    assert forall|other: nat| valid_cursor_spec(d, c, other)
        && #[trigger] disconnect_start_spec(d, other) <= i
        && i < disconnect_end_spec(d, c, other) implies other == k by {
        if other < k { lemma_no_overlap(d, c, other, k); }
        else if k < other { lemma_no_overlap(d, c, k, other); }
    };
    k
}

pub proof fn lemma_connect_covered(d: nat, c: nat, j: nat) -> (k: nat)
    requires valid_steps_spec(d, c), j < c,
    ensures
        valid_cursor_spec(d, c, k),
        connect_start_spec(d, k) <= j && j < connect_end_spec(d, c, k),
        forall|other: nat| valid_cursor_spec(d, c, other)
            && #[trigger] connect_start_spec(d, other) <= j
            && j < connect_end_spec(d, c, other) ==> other == k,
{
    let k: nat = ((d + j) / 16nat) as nat;
    assert(k * 16nat <= d + j && d + j < (k + 1nat) * 16nat && valid_cursor_spec(d, c, k));
    assert forall|other: nat| valid_cursor_spec(d, c, other)
        && #[trigger] connect_start_spec(d, other) <= j
        && j < connect_end_spec(d, c, other) implies other == k by {
        if other < k { lemma_no_overlap(d, c, other, k); }
        else if k < other { lemma_no_overlap(d, c, k, other); }
    };
    k
}

}

/// Returns the batch count for `1..=MAX_STEPS` steps, or `None` on invalid or overflowing lengths.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result is None) <==> !valid_steps_spec(disconnect as nat, connect as nat),
        (result is Some) <==> valid_steps_spec(disconnect as nat, connect as nat),
        match result {
            Some(n) => (n as nat) == batches_spec(disconnect as nat, connect as nat)
                && 1nat <= (n as nat) && (n as nat) <= 255nat
                && ((n as nat) - 1nat) * 16nat < (disconnect as nat) + (connect as nat)
                && (disconnect as nat) + (connect as nat) <= (n as nat) * 16nat,
            None => true,
        }
))]
pub fn batches(disconnect: u64, connect: u64) -> Option<u64> {
    if disconnect > MAX_STEPS || connect > MAX_STEPS - disconnect {
        return None;
    }
    let steps = disconnect + connect;
    if steps == 0 {
        return None;
    }
    Some(((steps - 1) / BATCH_SIZE) + 1)
}

/// Returns disconnect and connect slice bounds for `cursor`, or `None` if lengths or cursor are invalid.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result is None) <==> !valid_cursor_spec(disconnect as nat, connect as nat, cursor as nat),
        (result is Some) <==> valid_cursor_spec(disconnect as nat, connect as nat, cursor as nat),
        match result {
            Some(b) => bounds_matches_spec(disconnect as nat, connect as nat, cursor as nat, b)
                && b.disconnect_start <= b.disconnect_end && b.disconnect_end <= disconnect
                && b.connect_start <= b.connect_end && b.connect_end <= connect
                && (b.disconnect_end < disconnect ==> (b.connect_start == 0 && b.connect_end == 0))
                && (b.connect_start > 0 ==> (b.disconnect_start == disconnect && b.disconnect_end == disconnect))
                && 1nat <= span_len_spec(b.disconnect_start as nat, b.disconnect_end as nat, b.connect_start as nat, b.connect_end as nat)
                && span_len_spec(b.disconnect_start as nat, b.disconnect_end as nat, b.connect_start as nat, b.connect_end as nat) <= 16nat
                && remaining_spec(disconnect as nat, connect as nat, b.disconnect_end as nat, b.connect_end as nat)
                    + span_len_spec(b.disconnect_start as nat, b.disconnect_end as nat, b.connect_start as nat, b.connect_end as nat)
                    == remaining_spec(disconnect as nat, connect as nat, b.disconnect_start as nat, b.connect_start as nat)
                && remaining_spec(disconnect as nat, connect as nat, b.disconnect_end as nat, b.connect_end as nat)
                    < remaining_spec(disconnect as nat, connect as nat, b.disconnect_start as nat, b.connect_start as nat)
                && (b.final_chunk <==> (cursor as nat) + 1nat == batches_spec(disconnect as nat, connect as nat))
                && (b.final_chunk <==> (b.disconnect_end == disconnect && b.connect_end == connect))
                && (b.final_chunk <==> remaining_spec(disconnect as nat, connect as nat, b.disconnect_end as nat, b.connect_end as nat) == 0nat),
            None => true,
        }
))]
pub fn bounds(disconnect: u64, connect: u64, cursor: u64) -> Option<Bounds> {
    let total_batches = batches(disconnect, connect)?;
    if cursor >= total_batches {
        return None;
    }
    let steps = disconnect + connect;
    let start = cursor * BATCH_SIZE;
    let end_raw = start + BATCH_SIZE;
    let end = if end_raw < steps { end_raw } else { steps };
    let disconnect_start = if start < disconnect {
        start
    } else {
        disconnect
    };
    let disconnect_end = if end < disconnect { end } else { disconnect };
    let connect_start = start.saturating_sub(disconnect);
    let connect_end = end.saturating_sub(disconnect);
    Some(Bounds {
        disconnect_start,
        disconnect_end,
        connect_start,
        connect_end,
        final_chunk: cursor + 1 == total_batches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_partition(d: u64, c: u64) {
        let n = batches(d, c).unwrap();
        assert!((1..=MAX_BATCHES).contains(&n));
        let (mut cur_d, mut cur_c, mut rem) = (0, 0, d + c);
        for cursor in 0..n {
            let b = bounds(d, c, cursor).unwrap();
            let s = cursor * BATCH_SIZE;
            let e = s + BATCH_SIZE;
            assert_eq!(b.disconnect_start, s.min(d));
            assert_eq!(b.disconnect_end, e.min(d));
            assert_eq!(b.connect_start, s.saturating_sub(d));
            assert_eq!(b.connect_end, e.saturating_sub(d).min(c));
            assert_eq!((b.disconnect_start, b.connect_start), (cur_d, cur_c));
            if b.disconnect_end < d {
                assert_eq!((b.connect_start, b.connect_end), (0, 0));
            }
            let work = (b.disconnect_end - b.disconnect_start) + (b.connect_end - b.connect_start);
            let next_rem = (d - b.disconnect_end) + (c - b.connect_end);
            assert!((1..=BATCH_SIZE).contains(&work));
            assert_eq!(next_rem + work, rem);
            assert!(next_rem < rem);
            assert_eq!(b.final_chunk, cursor + 1 == n);
            assert_eq!(b.final_chunk, next_rem == 0);
            (cur_d, cur_c, rem) = (b.disconnect_end, b.connect_end, next_rem);
        }
        assert_eq!((cur_d, cur_c, rem), (d, c, 0));
        assert_eq!(bounds(d, c, n), None);
    }

    #[test]
    fn invalid_and_overflow_inputs() {
        for (d, c) in [
            (0, 0),
            (MAX_STEPS + 1, 0),
            (0, MAX_STEPS + 1),
            (MAX_STEPS, 1),
            (1, MAX_STEPS),
            (u64::MAX, 0),
            (0, u64::MAX),
            (u64::MAX, 1),
            (1, u64::MAX),
            (u64::MAX, u64::MAX),
            (u64::MAX / 2 + 1, u64::MAX / 2 + 1),
        ] {
            assert_eq!(batches(d, c), None);
            assert_eq!(bounds(d, c, 0), None);
            assert_eq!(bounds(d, c, u64::MAX), None);
        }
        for (d, c, bad) in [
            (1, 0, 1),
            (16, 0, 1),
            (16, 0, u64::MAX / BATCH_SIZE + 1),
            (MAX_STEPS, 0, MAX_BATCHES),
            (0, MAX_STEPS, u64::MAX),
        ] {
            assert_eq!(bounds(d, c, bad), None);
        }
    }

    #[test]
    fn join_and_boundary_vectors() {
        assert_eq!(
            bounds(10, 10, 0),
            Some(Bounds {
                disconnect_start: 0,
                disconnect_end: 10,
                connect_start: 0,
                connect_end: 6,
                final_chunk: false
            })
        );
        assert_eq!(
            bounds(10, 10, 1),
            Some(Bounds {
                disconnect_start: 10,
                disconnect_end: 10,
                connect_start: 6,
                connect_end: 10,
                final_chunk: true
            })
        );
        assert_eq!(
            bounds(16, 16, 0),
            Some(Bounds {
                disconnect_start: 0,
                disconnect_end: 16,
                connect_start: 0,
                connect_end: 0,
                final_chunk: false
            })
        );
        assert_eq!(
            bounds(16, 16, 1),
            Some(Bounds {
                disconnect_start: 16,
                disconnect_end: 16,
                connect_start: 0,
                connect_end: 16,
                final_chunk: true
            })
        );
        assert_eq!(
            bounds(17, 1, 1),
            Some(Bounds {
                disconnect_start: 16,
                disconnect_end: 17,
                connect_start: 0,
                connect_end: 1,
                final_chunk: true
            })
        );
    }

    #[test]
    fn exhaustive_small_and_max_partitions() {
        for d in 0..=48 {
            for c in 0..=48 {
                if d + c > 0 {
                    check_partition(d, c);
                }
            }
        }
        for d in 0..=MAX_STEPS {
            check_partition(d, MAX_STEPS - d);
        }
        for total in [4063, 4064, 4065, 4079] {
            for d in [
                0,
                1,
                15,
                16,
                17,
                total / 2,
                total - 17,
                total - 16,
                total - 15,
                total - 1,
                total,
            ] {
                check_partition(d, total - d);
            }
        }
    }
}
