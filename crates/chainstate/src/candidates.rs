use crate::preference::preferred;
use crate::work::greater;

#[cfg(verus_keep_ghost)]
use crate::preference::{
    hash_eq_spec, hash_lt_spec, lemma_preferred_order, lemma_work_dominance, preferred_spec,
    work_eq_spec, work_gt_spec,
};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// The state is 0 for eligible, 1 for missing material, or 2 for excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub hash: [u8; 32],
    pub work: [u64; 4],
    pub state: u8,
}

/// Zero-based winner and whether a missing-material candidate has more work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub winner: u8,
    pub lag: bool,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn valid_candidate_spec(c: Candidate) -> bool {
    work_gt_spec(c.work, [0, 0, 0, 0]) && c.state <= 2
}

pub open spec fn distinct_hashes_spec(records: Seq<Candidate>) -> bool {
    forall|i: int, j: int| #![trigger records[i], records[j]]
        0 <= i && i < records.len() && 0 <= j && j < records.len() && i != j
            ==> !hash_eq_spec(records[i].hash, records[j].hash)
}

pub open spec fn valid_records_spec(records: Seq<Candidate>) -> bool {
    1 <= records.len() && records.len() <= 64
        && records[0].state == 0
        && (forall|i: int| #![trigger records[i]]
            0 <= i && i < records.len() ==> valid_candidate_spec(records[i]))
        && distinct_hashes_spec(records)
}

pub open spec fn beats(records: Seq<Candidate>, i: int, j: int) -> bool {
    preferred_spec(
        records[i].work, records[i].hash, records[j].work, records[j].hash, records[0].hash,
    )
}

pub open spec fn is_winner_spec(records: Seq<Candidate>, w: int) -> bool {
    0 <= w && w < records.len()
        && records[w].state == 0
        && (forall|i: int| #![trigger records[i]]
            0 <= i && i < records.len() && records[i].state == 0
                ==> !beats(records, i, w))
        && (forall|i: int| #![trigger records[i]]
            0 <= i && i < records.len() && records[i].state == 0 && i != w
                ==> beats(records, w, i))
}

pub open spec fn has_lag_spec(records: Seq<Candidate>, w: int) -> bool {
    exists|i: int| #![trigger records[i]]
        0 <= i && i < records.len()
            && records[i].state == 1
            && work_gt_spec(records[i].work, records[w].work)
}

proof fn lemma_hash_eq_sym(a: [u8; 32], b: [u8; 32])
    requires hash_eq_spec(a, b),
    ensures hash_eq_spec(b, a),
{
    assert forall|k: int| 0 <= k && k < 32 implies b@[k] == a@[k] by {
        assert(a@[k] == b@[k]);
    }
}

proof fn lemma_distinct_upper_to_all(records: Seq<Candidate>)
    requires
        forall|a: int, b: int| #![trigger records[a], records[b]]
            0 <= a && a < records.len() && a < b && b < records.len()
                ==> !hash_eq_spec(records[a].hash, records[b].hash),
    ensures
        distinct_hashes_spec(records),
{
    assert forall|i: int, j: int| #![trigger records[i], records[j]]
        0 <= i && i < records.len() && 0 <= j && j < records.len() && i != j
        implies !hash_eq_spec(records[i].hash, records[j].hash)
    by {
        if j < i && hash_eq_spec(records[i].hash, records[j].hash) {
            lemma_hash_eq_sym(records[i].hash, records[j].hash);
            assert(!hash_eq_spec(records[j].hash, records[i].hash));
        }
    }
}

proof fn lemma_winner_replace(records: Seq<Candidate>, best: int, cand: int)
    requires
        valid_records_spec(records),
        0 <= best && best < cand && cand < records.len(),
        records[best].state == 0,
        records[cand].state == 0,
        beats(records, cand, best),
        forall|k: int| #![trigger records[k]]
            0 <= k && k < cand && records[k].state == 0 && k != best
                ==> beats(records, best, k),
    ensures
        forall|k: int| #![trigger records[k]]
            0 <= k && k <= cand && records[k].state == 0
                ==> !beats(records, k, cand),
        forall|k: int| #![trigger records[k]]
            0 <= k && k <= cand && records[k].state == 0 && k != cand
                ==> beats(records, cand, k),
{
    let active = records[0].hash;
    assert forall|k: int| #![trigger records[k]]
        0 <= k && k <= cand && records[k].state == 0 && k != cand
        implies beats(records, cand, k)
    by {
        if k != best {
            lemma_preferred_order(
                records[cand].work,
                records[cand].hash,
                records[best].work,
                records[best].hash,
                records[k].work,
                records[k].hash,
                active,
            );
        }
    }
    assert forall|k: int| #![trigger records[k]]
        0 <= k && k <= cand && records[k].state == 0
        implies !beats(records, k, cand)
    by {
        lemma_preferred_order(
            records[cand].work,
            records[cand].hash,
            records[k].work,
            records[k].hash,
            records[k].work,
            records[k].hash,
            active,
        );
    }
}

proof fn lemma_winner_keep(records: Seq<Candidate>, best: int, cand: int)
    requires
        valid_records_spec(records),
        0 <= best && best < cand && cand < records.len(),
        records[best].state == 0,
        records[cand].state == 0,
        !beats(records, cand, best),
    ensures
        beats(records, best, cand),
{
    assert(!hash_eq_spec(records[best].hash, records[cand].hash));
    lemma_preferred_order(
        records[best].work,
        records[best].hash,
        records[cand].work,
        records[cand].hash,
        records[cand].work,
        records[cand].hash,
        records[0].hash,
    );
}

pub proof fn lemma_winner_properties(records: Seq<Candidate>, w: int)
    requires
        valid_records_spec(records),
        is_winner_spec(records, w),
    ensures
        w != 0 ==> work_gt_spec(records[w].work, records[0].work),
        forall|i: int| #![trigger records[i]]
            0 <= i && i < records.len() && records[i].state == 0
                ==> !work_gt_spec(records[i].work, records[w].work),
        forall|i: int| #![trigger records[i]]
            0 <= i && i < records.len() && records[i].state == 0
                && i != w && work_eq_spec(records[i].work, records[w].work)
                ==> (w == 0 || hash_lt_spec(records[w].hash, records[i].hash)),
        forall|w2: int| #![trigger is_winner_spec(records, w2)]
            is_winner_spec(records, w2) ==> w2 == w,
{
    if w != 0 {
        assert(beats(records, w, 0));
        assert(hash_eq_spec(records[0].hash, records[0].hash));
    }
    assert forall|i: int| #![trigger records[i]]
        0 <= i && i < records.len() && records[i].state == 0
        implies !work_gt_spec(records[i].work, records[w].work)
    by {
        lemma_work_dominance(
            records[i].work,
            records[i].hash,
            records[w].work,
            records[w].hash,
            records[0].hash,
        );
    }
    assert forall|i: int| #![trigger records[i]]
        0 <= i && i < records.len() && records[i].state == 0
            && i != w && work_eq_spec(records[i].work, records[w].work)
        implies (w == 0 || hash_lt_spec(records[w].hash, records[i].hash))
    by {
        assert(beats(records, w, i));
        if w != 0 {
            assert(!hash_eq_spec(records[w].hash, records[0].hash));
        }
    }
    assert forall|w2: int| #![trigger is_winner_spec(records, w2)]
        is_winner_spec(records, w2)
        implies w2 == w
    by {
        if w2 != w {
            assert(beats(records, w, w2));
            assert(!beats(records, w, w2));
        }
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        records@.len() <= 64,
    ensures
        result <==> distinct_hashes_spec(records@),
))]
fn has_distinct_hashes(records: &[Candidate]) -> bool {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            records@.len() <= 64,
            i as int <= records@.len(),
            forall|a: int, b: int| #![trigger records@[a], records@[b]]
                0 <= a && a < i as int && a < b && b < records@.len()
                    ==> !hash_eq_spec(records@[a].hash, records@[b].hash),
        decreases records@.len() - i as int,
    ))]
    while i < records.len() {
        let mut j: usize = i + 1;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                records@.len() <= 64,
                (i as int) < records@.len(),
                i as int + 1 <= j as int && j as int <= records@.len(),
                forall|a: int, b: int| #![trigger records@[a], records@[b]]
                    0 <= a && a < i as int && a < b && b < records@.len()
                        ==> !hash_eq_spec(records@[a].hash, records@[b].hash),
                forall|b: int| #![trigger records@[b]]
                    (i as int) < b && b < j as int
                        ==> !hash_eq_spec(records@[i as int].hash, records@[b].hash),
            decreases records@.len() - j as int,
        ))]
        while j < records.len() {
            if records[i].hash == records[j].hash {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        lemma_distinct_upper_to_all(records@);
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> valid_records_spec(records@),
))]
fn valid_records(records: &[Candidate]) -> bool {
    if records.is_empty() || records.len() > 64 {
        return false;
    }
    if records[0].state != 0 {
        return false;
    }
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            1 <= records@.len() && records@.len() <= 64,
            records@[0].state == 0,
            i as int <= records@.len(),
            forall|k: int| #![trigger records@[k]]
                0 <= k && k < i as int ==> valid_candidate_spec(records@[k]),
        decreases records@.len() - i as int,
    ))]
    while i < records.len() {
        if !greater(records[i].work, [0, 0, 0, 0]) || records[i].state > 2 {
            return false;
        }
        i += 1;
    }
    has_distinct_hashes(records)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        valid_records_spec(records@),
    ensures
        is_winner_spec(records@, result as int),
))]
fn select_winner(records: &[Candidate]) -> u8 {
    let mut best: usize = 0;
    let mut i: usize = 1;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            valid_records_spec(records@),
            1 <= i as int && i as int <= records@.len(),
            best < i,
            records@[best as int].state == 0,
            forall|k: int| #![trigger records@[k]]
                0 <= k && k < i as int && records@[k].state == 0
                    ==> !beats(records@, k, best as int),
            forall|k: int| #![trigger records@[k]]
                0 <= k && k < i as int && records@[k].state == 0 && k != best as int
                    ==> beats(records@, best as int, k),
        decreases records@.len() - i as int,
    ))]
    while i < records.len() {
        if records[i].state == 0 {
            if preferred(
                records[i].work,
                records[i].hash,
                records[best].work,
                records[best].hash,
                records[0].hash,
            ) {
                #[cfg(verus_keep_ghost)]
                proof! {
                    lemma_winner_replace(records@, best as int, i as int);
                }
                best = i;
            } else {
                #[cfg(verus_keep_ghost)]
                proof! {
                    lemma_winner_keep(records@, best as int, i as int);
                }
            }
        }
        i += 1;
    }
    best as u8
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        records@.len() <= 64,
        (winner as int) < records@.len(),
    ensures
        result <==> has_lag_spec(records@, winner as int),
))]
fn has_lag(records: &[Candidate], winner: u8) -> bool {
    let win_work = records[winner as usize].work;
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            records@.len() <= 64,
            (winner as int) < records@.len(),
            win_work == records@[winner as int].work,
            i as int <= records@.len(),
            forall|k: int| #![trigger records@[k]]
                0 <= k && k < i as int
                    ==> !(records@[k].state == 1 && work_gt_spec(records@[k].work, win_work)),
        decreases records@.len() - i as int,
    ))]
    while i < records.len() {
        if records[i].state == 1 && greater(records[i].work, win_work) {
            return true;
        }
        i += 1;
    }
    false
}

/// Record zero is the incumbent. Return None for invalid domains, including
/// repeated hashes or counts outside 1..=64. The caller supplies validated work.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(c) => valid_records_spec(records@)
                && is_winner_spec(records@, c.winner as int)
                && (c.lag <==> has_lag_spec(records@, c.winner as int)),
            None => !valid_records_spec(records@),
        },
))]
pub fn choose(records: &[Candidate]) -> Option<Choice> {
    if !valid_records(records) {
        return None;
    }
    let winner = select_winner(records);
    let lag = has_lag(records, winner);
    Some(Choice { winner, lag })
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Choice, choose};

    fn hash(b0: u8, b31: u8) -> [u8; 32] {
        let mut h = [0x10u8; 32];
        h[0] = b0;
        h[31] = b31;
        h
    }

    fn cand(b0: u8, b31: u8, work: [u64; 4], state: u8) -> Candidate {
        Candidate {
            hash: hash(b0, b31),
            work,
            state,
        }
    }

    #[test]
    fn rejects_invalid_domains() {
        assert_eq!(choose(&[]), None);
        assert_eq!(choose(&[cand(1, 0, [0, 0, 0, 0], 0)]), None);
        assert_eq!(choose(&[cand(1, 0, [1, 0, 0, 0], 1)]), None);
        assert_eq!(choose(&[cand(1, 0, [1, 0, 0, 0], 2)]), None);
        assert_eq!(choose(&[cand(1, 0, [1, 0, 0, 0], 3)]), None);
        assert_eq!(
            choose(&[cand(1, 0, [1, 0, 0, 0], 0), cand(2, 0, [0, 0, 0, 0], 1)]),
            None
        );
        assert_eq!(
            choose(&[cand(1, 0, [1, 0, 0, 0], 0), cand(2, 0, [2, 0, 0, 0], 3)]),
            None
        );
        assert_eq!(
            choose(&[cand(1, 0, [1, 0, 0, 0], 0), cand(1, 0, [2, 0, 0, 0], 1)]),
            None
        );
        assert_eq!(
            choose(&[
                cand(1, 0, [1, 0, 0, 0], 0),
                cand(2, 9, [2, 0, 0, 0], 1),
                cand(2, 9, [3, 0, 0, 0], 2),
            ]),
            None
        );
        let mut over = [cand(0, 0, [1, 0, 0, 0], 0); 65];
        for (i, rec) in over.iter_mut().enumerate() {
            rec.hash[0] = i as u8;
        }
        assert_eq!(choose(&over), None);
    }

    #[track_caller]
    fn expect_choice(records: &[Candidate], winner: u8, lag: bool) {
        assert_eq!(choose(records), Some(Choice { winner, lag }));
    }

    #[test]
    fn single_and_work_dominance_across_limbs() {
        expect_choice(&[cand(0xff, 0xff, [1, 0, 0, 0], 0)], 0, false);
        for limb in 1..4 {
            let (mut hi, mut lo) = ([0u64; 4], [0u64; 4]);
            hi[limb] = 1;
            lo[..limb].fill(u64::MAX);
            expect_choice(
                &[
                    cand(0x00, 0x00, lo, 0),
                    cand(0xff, 0xff, [u64::MAX; 4], 2),
                    cand(0xfe, 0xfe, hi, 0),
                ],
                2,
                false,
            );
        }
    }

    #[test]
    fn tie_policy_keeps_incumbent_then_lowest_raw_hash() {
        expect_choice(
            &[
                cand(0xff, 0xff, [10, 0, 0, 0], 0),
                cand(0x00, 0x00, [10, 0, 0, 0], 0),
            ],
            0,
            false,
        );
        expect_choice(
            &[
                cand(0x00, 0x00, [10, 0, 0, 0], 0),
                cand(0x20, 0x02, [20, 0, 0, 0], 0),
                cand(0x20, 0x01, [20, 0, 0, 0], 0),
                cand(0x21, 0x00, [20, 0, 0, 0], 0),
            ],
            2,
            false,
        );
        expect_choice(
            &[
                cand(0x00, 0x00, [10, 0, 0, 0], 0),
                cand(0x20, 0x01, [20, 0, 0, 0], 0),
                cand(0x20, 0x02, [20, 0, 0, 0], 0),
            ],
            1,
            false,
        );
    }

    #[test]
    fn lag_requires_strictly_ahead_missing_material_over_winner() {
        expect_choice(
            &[
                cand(1, 0, [10, 0, 0, 0], 0),
                cand(2, 0, [10, 0, 0, 0], 1),
                cand(3, 0, [u64::MAX; 4], 2),
            ],
            0,
            false,
        );
        expect_choice(
            &[cand(1, 0, [10, 0, 0, 0], 0), cand(2, 0, [11, 0, 0, 0], 1)],
            0,
            true,
        );
        expect_choice(
            &[
                cand(1, 0, [10, 0, 0, 0], 0),
                cand(2, 0, [15, 0, 0, 0], 1),
                cand(3, 0, [15, 0, 0, 0], 0),
            ],
            2,
            false,
        );
        expect_choice(
            &[
                cand(1, 0, [10, 0, 0, 0], 0),
                cand(2, 0, [15, 0, 0, 0], 0),
                cand(3, 0, [0, 1, 0, 0], 1),
            ],
            1,
            true,
        );
    }

    #[test]
    fn accepts_max_64_records() {
        let mut recs = [cand(0, 0, [1, 0, 0, 0], 0); 64];
        for (i, rec) in recs.iter_mut().enumerate() {
            rec.hash[0] = i as u8;
            rec.work = [(i as u64) + 1, 0, 0, 0];
            rec.state = if i == 63 { 1 } else { 0 };
        }
        expect_choice(&recs, 62, true);
    }
}
