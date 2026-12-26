use crate::work::greater;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn work_gt_spec(a: [u64; 4], b: [u64; 4]) -> bool {
    a@[3] > b@[3]
        || (a@[3] == b@[3] && a@[2] > b@[2])
        || (a@[3] == b@[3] && a@[2] == b@[2] && a@[1] > b@[1])
        || (a@[3] == b@[3] && a@[2] == b@[2] && a@[1] == b@[1] && a@[0] > b@[0])
}
pub open spec fn work_eq_spec(a: [u64; 4], b: [u64; 4]) -> bool {
    a@[3] == b@[3] && a@[2] == b@[2] && a@[1] == b@[1] && a@[0] == b@[0]
}
pub open spec fn hash_eq_spec(a: [u8; 32], b: [u8; 32]) -> bool {
    forall|i: int| 0 <= i && i < 32 ==> a@[i] == b@[i]
}
pub open spec fn hash_lt_spec(a: [u8; 32], b: [u8; 32]) -> bool {
    exists|k: int| 0 <= k && k < 32
        && (forall|j: int| 0 <= j && j < k ==> a@[j] == b@[j]) && a@[k] < b@[k]
}
pub open spec fn preferred_spec(
    cw: [u64; 4], ch: [u8; 32], bw: [u64; 4], bh: [u8; 32], active: [u8; 32],
) -> bool {
    work_gt_spec(cw, bw)
        || (work_eq_spec(cw, bw) && !hash_eq_spec(bh, active)
            && (hash_eq_spec(ch, active) || hash_lt_spec(ch, bh)))
}
proof fn lemma_hash_lt_asymmetric(a: [u8; 32], b: [u8; 32])
    requires hash_lt_spec(a, b),
    ensures !hash_lt_spec(b, a),
{
    let ka = choose|k: int| 0 <= k && k < 32
        && (forall|j: int| 0 <= j && j < k ==> a@[j] == b@[j]) && a@[k] < b@[k];
    if hash_lt_spec(b, a) {
        let kb = choose|k: int| 0 <= k && k < 32
            && (forall|j: int| 0 <= j && j < k ==> b@[j] == a@[j]) && b@[k] < a@[k];
        if ka < kb { assert(b@[ka] == a@[ka]); } else if kb < ka { assert(a@[kb] == b@[kb]); }
    }
}
proof fn lemma_hash_lt_transitive(a: [u8; 32], b: [u8; 32], c: [u8; 32])
    requires hash_lt_spec(a, b), hash_lt_spec(b, c),
    ensures hash_lt_spec(a, c),
{
    let k1 = choose|k: int| 0 <= k && k < 32
        && (forall|j: int| 0 <= j && j < k ==> a@[j] == b@[j]) && a@[k] < b@[k];
    let k2 = choose|k: int| 0 <= k && k < 32
        && (forall|j: int| 0 <= j && j < k ==> b@[j] == c@[j]) && b@[k] < c@[k];
    let k = if k1 <= k2 { k1 } else { k2 };
    assert forall|j: int| 0 <= j && j < k implies a@[j] == c@[j] by { assert(a@[j] == b@[j] && b@[j] == c@[j]); }
    if k1 < k2 { assert(b@[k1] == c@[k1]); } else if k2 < k1 { assert(a@[k2] == b@[k2]); }
    assert(a@[k] < c@[k]);
}
proof fn lemma_hash_trichotomy_from(a: [u8; 32], b: [u8; 32], i: int)
    requires 0 <= i && i <= 32, forall|j: int| 0 <= j && j < i ==> a@[j] == b@[j],
    ensures hash_eq_spec(a, b) || hash_lt_spec(a, b) || hash_lt_spec(b, a),
    decreases 32 - i,
{
    if i < 32 {
        if a@[i] < b@[i] {
            assert(a@[i] < b@[i]);
        } else if b@[i] < a@[i] {
            assert forall|j: int| 0 <= j && j < i implies b@[j] == a@[j] by { assert(a@[j] == b@[j]); }
            assert(b@[i] < a@[i]);
        } else {
            lemma_hash_trichotomy_from(a, b, i + 1);
        }
    }
}
pub proof fn lemma_no_equal_work_active_displacement(
    cw: [u64; 4], ch: [u8; 32], bw: [u64; 4], bh: [u8; 32], active: [u8; 32],
) requires work_eq_spec(cw, bw), hash_eq_spec(bh, active),
  ensures !preferred_spec(cw, ch, bw, bh, active), {}
pub proof fn lemma_work_dominance(
    cw: [u64; 4], ch: [u8; 32], bw: [u64; 4], bh: [u8; 32], active: [u8; 32],
) ensures
    work_gt_spec(cw, bw) ==> preferred_spec(cw, ch, bw, bh, active),
    work_gt_spec(bw, cw) ==> !preferred_spec(cw, ch, bw, bh, active),
    (work_eq_spec(cw, bw) && !hash_eq_spec(bh, active) && hash_eq_spec(ch, active))
        ==> preferred_spec(cw, ch, bw, bh, active),
{}
pub proof fn lemma_preferred_order(
    w1: [u64; 4], h1: [u8; 32], w2: [u64; 4], h2: [u8; 32], w3: [u64; 4], h3: [u8; 32],
    active: [u8; 32],
) ensures
    !preferred_spec(w1, h1, w1, h1, active),
    preferred_spec(w1, h1, w2, h2, active) ==> !preferred_spec(w2, h2, w1, h1, active),
    (preferred_spec(w1, h1, w2, h2, active) && preferred_spec(w2, h2, w3, h3, active))
        ==> preferred_spec(w1, h1, w3, h3, active),
    !(work_eq_spec(w1, w2) && hash_eq_spec(h1, h2))
        ==> (preferred_spec(w1, h1, w2, h2, active) || preferred_spec(w2, h2, w1, h1, active)),
{
    if hash_lt_spec(h1, h2) {
        lemma_hash_lt_asymmetric(h1, h2);
        if hash_lt_spec(h2, h3) { lemma_hash_lt_transitive(h1, h2, h3); }
    }
    if work_eq_spec(w1, w2) && !hash_eq_spec(h1, h2) {
        lemma_hash_trichotomy_from(h1, h2, 0);
        if hash_eq_spec(h1, active) && hash_eq_spec(h2, active) {
            assert forall|i: int| 0 <= i && i < 32 implies h1@[i] == h2@[i] by { assert(h1@[i] == active@[i] && h2@[i] == active@[i]); }
        }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result as int == -1) || (result as int == 0) || (result as int == 1),
        (result as int == -1) <==> hash_lt_spec(a, b),
        (result as int == 0) <==> hash_eq_spec(a, b),
        (result as int == 1) <==> hash_lt_spec(b, a),
))]
fn hash_cmp(a: [u8; 32], b: [u8; 32]) -> i8 {
    let mut i: usize = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= 32,
            forall|j: int| 0 <= j && j < i as int ==> a@[j] == b@[j],
        decreases 32 - i as int,
    ))]
    while i < 32 {
        if a[i] < b[i] {
            return -1;
        }
        if a[i] > b[i] {
            return 1;
        }
        i += 1;
    }
    0
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> preferred_spec(cw, ch, bw, bh, active),
        work_gt_spec(cw, bw) ==> result,
        work_gt_spec(bw, cw) ==> !result,
        (work_eq_spec(cw, bw) && hash_eq_spec(bh, active)) ==> !result,
        (work_eq_spec(cw, bw) && !hash_eq_spec(bh, active) && hash_eq_spec(ch, active)) ==> result,
))]
pub fn preferred(cw: [u64; 4], ch: [u8; 32], bw: [u64; 4], bh: [u8; 32], active: [u8; 32]) -> bool {
    if greater(cw, bw) {
        true
    } else if cw[3] == bw[3] && cw[2] == bw[2] && cw[1] == bw[1] && cw[0] == bw[0] {
        hash_cmp(bh, active) != 0 && (hash_cmp(ch, active) == 0 || hash_cmp(ch, bh) < 0)
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::preferred;

    #[test]
    fn work_dominance_and_active_protection() {
        let (lo, hi, act) = ([0x00; 32], [0xff; 32], [0x55; 32]);
        assert!(preferred([2, 0, 0, 0], hi, [1, 0, 0, 0], act, act));
        assert!(!preferred([1, 0, 0, 0], act, [2, 0, 0, 0], hi, act));
        for limb in 1..4 {
            let (mut high, mut low) = ([0u64; 4], [0u64; 4]);
            high[limb] = 1;
            low[..limb].fill(u64::MAX);
            assert!(preferred(high, hi, low, act, act));
            assert!(!preferred(low, act, high, hi, act));
        }
        let w = [4, 0, 0, 0];
        assert!(!preferred(w, lo, w, act, act));
        assert!(!preferred(w, act, w, act, act));
        assert!(preferred(w, act, w, lo, act));
        assert!(preferred(w, act, w, hi, act));
    }

    #[test]
    fn raw_lexicographic_all_32_bytes_and_order() {
        let (w, act) = ([4, 0, 0, 0], [0xaa; 32]);
        for idx in 0..32 {
            let (mut a, mut b) = ([0x10u8; 32], [0x10u8; 32]);
            a[idx] = 1;
            b[idx] = 2;
            a[idx + 1..].fill(0xff);
            b[idx + 1..].fill(0x00);
            assert!(preferred(w, a, w, b, act));
            assert!(!preferred(w, b, w, a, act));
            assert!(!preferred(w, a, w, a, act));
        }
        let tips = [
            ([3, 0, 0, 0], [0; 32]),
            (w, [0; 32]),
            (w, act),
            (w, [0xff; 32]),
            ([5, 0, 0, 0], [0xff; 32]),
        ];
        for (i, &(wi, hi)) in tips.iter().enumerate() {
            for (j, &(wj, hj)) in tips.iter().enumerate() {
                let ij = preferred(wi, hi, wj, hj, act);
                assert!(!(ij && preferred(wj, hj, wi, hi, act)));
                assert_eq!(ij || preferred(wj, hj, wi, hi, act), i != j);
                for &(wk, hk) in &tips {
                    if ij && preferred(wj, hj, wk, hk, act) {
                        assert!(preferred(wi, hi, wk, hk, act));
                    }
                }
            }
        }
    }
}
