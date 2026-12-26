#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const WITNESS_COMMITMENT_PREFIX_LEN: usize = 6;
pub const MIN_WITNESS_COMMITMENT_LEN: usize = 38;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairPlan {
    pub write_idx: usize,
    pub left_idx: usize,
    pub right_idx: usize,
    pub duplicated_last: bool,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_next_len(len: nat) -> nat {
    if len <= 1 { len } else { len / 2 + len % 2 }
}

pub open spec fn spec_next_level_len(len: usize) -> Option<usize> {
    if len <= 1 { None } else { Some(spec_next_len(len as nat) as usize) }
}

pub open spec fn spec_plan_pair(len: usize, pair: usize) -> Option<PairPlan> {
    if len <= 1 || (pair as nat) >= spec_next_len(len as nat) {
        None
    } else {
        let left_idx = (pair * 2) as usize;
        let duplicated_last = left_idx as int == len as int - 1;
        let right_idx = if duplicated_last { left_idx } else { (left_idx + 1) as usize };
        Some(PairPlan { write_idx: pair, left_idx, right_idx, duplicated_last })
    }
}

pub open spec fn spec_pair_sets_mutation(
    plan: PairPlan, detect_mutation: bool, siblings_equal: bool,
) -> bool {
    detect_mutation && !plan.duplicated_last && plan.left_idx != plan.right_idx && siblings_equal
}

pub open spec fn spec_pow2(k: nat) -> nat
    decreases k,
{
    if k == 0 { 1nat } else { 2 * spec_pow2((k - 1) as nat) }
}

pub open spec fn spec_len_after(len: nat, rounds: nat) -> nat
    decreases rounds,
{
    if rounds == 0 { len } else { spec_len_after(spec_next_len(len), (rounds - 1) as nat) }
}

pub open spec fn spec_is_witness_commitment_script(script: Seq<u8>) -> bool {
    script.len() >= 38
        && script[0] == 0x6au8 && script[1] == 0x24u8 && script[2] == 0xaau8
        && script[3] == 0x21u8 && script[4] == 0xa9u8 && script[5] == 0xedu8
}

proof fn lemma_len_after_fixed(len: nat, rounds: nat)
    requires len <= 1,
    ensures spec_len_after(len, rounds) == len,
    decreases rounds,
{
    if rounds > 0 { lemma_len_after_fixed(len, (rounds - 1) as nat); }
}

pub proof fn lemma_len_after_pow2_bound(len: nat, rounds: nat)
    requires len <= spec_pow2(rounds),
    ensures spec_len_after(len, rounds) <= 1,
    decreases rounds,
{
    if len <= 1 {
        lemma_len_after_fixed(len, rounds);
    } else if rounds > 0 {
        lemma_len_after_pow2_bound(spec_next_len(len), (rounds - 1) as nat);
    }
}

proof fn lemma_pow2_step4(k: nat)
    ensures spec_pow2(k + 4) == 16 * spec_pow2(k),
{
    assert(spec_pow2(k + 1) == 2 * spec_pow2(k));
    assert(spec_pow2(k + 2) == 2 * spec_pow2(k + 1));
    assert(spec_pow2(k + 3) == 2 * spec_pow2(k + 2));
    assert(spec_pow2(k + 4) == 2 * spec_pow2(k + 3));
}

proof fn lemma_pow2_step16(k: nat)
    ensures spec_pow2(k + 16) == 65_536 * spec_pow2(k),
{
    lemma_pow2_step4(k);
    lemma_pow2_step4(k + 4);
    lemma_pow2_step4(k + 8);
    lemma_pow2_step4(k + 12);
}

pub proof fn lemma_usize_fits_bits_rounds(len: usize)
    ensures spec_len_after(len as nat, usize::BITS as nat) <= 1,
{
    assert(spec_pow2(0) == 1);
    lemma_pow2_step16(0);
    lemma_pow2_step16(16);
    if usize::BITS == 32 {
        lemma_len_after_pow2_bound(len as nat, 32);
    } else {
        lemma_pow2_step16(32);
        lemma_pow2_step16(48);
        lemma_len_after_pow2_bound(len as nat, 64);
    }
}

pub proof fn lemma_plan_level_invariants(
    len: usize, pair1: usize, pair2: usize, pos: usize,
    detect_mutation: bool, siblings_equal: bool,
)
    requires len > 1,
    ensures
        1 <= spec_next_len(len as nat) && spec_next_len(len as nat) < len as nat,
        ((pair1 as nat) < spec_next_len(len as nat)) ==> match spec_plan_pair(len, pair1) {
            Some(p) =>
                p.write_idx == pair1 && (p.write_idx as nat) < spec_next_len(len as nat)
                && p.write_idx <= p.left_idx && p.left_idx <= p.right_idx && p.right_idx < len
                && (p.duplicated_last ==> !spec_pair_sets_mutation(p, detect_mutation, siblings_equal))
                && (spec_pair_sets_mutation(p, detect_mutation, siblings_equal)
                    <==> (detect_mutation && siblings_equal && 2 * (pair1 as int) + 1 < len as int)),
            None => false,
        },
        (pos % 2 == 0 && (pos as int) + 1 < len as int) ==> {
            let k = (pos / 2) as usize;
            (k as nat) < spec_next_len(len as nat)
            && spec_plan_pair(len, k) == Some(PairPlan {
                write_idx: k, left_idx: pos, right_idx: (pos + 1) as usize, duplicated_last: false,
            })
        },
        (len % 2 == 1) ==> {
            let last = (len / 2) as usize;
            (last as nat) < spec_next_len(len as nat)
            && spec_plan_pair(len, last) == Some(PairPlan {
                write_idx: last, left_idx: (len - 1) as usize, right_idx: (len - 1) as usize, duplicated_last: true,
            })
        },
        ((pair1 as nat) < (pair2 as nat) && (pair2 as nat) < spec_next_len(len as nat)) ==>
            match spec_plan_pair(len, pair1) {
                Some(p1) => match spec_plan_pair(len, pair2) {
                    Some(p2) =>
                        p1.write_idx < p2.write_idx && p1.write_idx < p2.left_idx
                        && p1.write_idx < p2.right_idx && p1.right_idx < p2.left_idx,
                    None => false,
                },
                None => false,
            },
{
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_next_level_len(len),
        match result {
            Some(next) =>
                len > 1 && next as nat == spec_next_len(len as nat) && 1 <= next && next < len
                && 2 * (next as int) - 1 <= len as int && len as int <= 2 * (next as int),
            None => len <= 1,
        },
))]
pub fn next_level_len(len: usize) -> Option<usize> {
    if len <= 1 {
        return None;
    }
    Some(len / 2 + len % 2)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_plan_pair(len, pair),
        match result {
            Some(p) => {
                let next = spec_next_len(len as nat);
                len > 1 && (pair as nat) < next && p.write_idx == pair
                && p.left_idx as int == 2 * (pair as int)
                && p.write_idx <= p.left_idx && p.left_idx <= p.right_idx && p.right_idx < len
                && (p.write_idx as nat) < next
                && if p.duplicated_last {
                    p.right_idx == p.left_idx && p.left_idx as int == len as int - 1
                        && len % 2 == 1 && pair as int == next as int - 1
                } else {
                    p.right_idx as int == p.left_idx as int + 1
                        && p.left_idx != p.right_idx && p.left_idx % 2 == 0
                }
            },
            None => len <= 1 || (pair as nat) >= spec_next_len(len as nat),
        },
))]
pub fn plan_pair(len: usize, pair: usize) -> Option<PairPlan> {
    let next_len = next_level_len(len)?;
    if pair >= next_len {
        return None;
    }
    let left_idx = pair * 2;
    let duplicated_last = left_idx == len - 1;
    let right_idx = if duplicated_last {
        left_idx
    } else {
        left_idx + 1
    };
    Some(PairPlan {
        write_idx: pair,
        left_idx,
        right_idx,
        duplicated_last,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_pair_sets_mutation(plan, detect_mutation, siblings_equal),
        plan.duplicated_last ==> !result,
        plan.left_idx == plan.right_idx ==> !result,
        !detect_mutation ==> !result,
        !siblings_equal ==> !result,
))]
pub fn pair_sets_mutation(plan: PairPlan, detect_mutation: bool, siblings_equal: bool) -> bool {
    detect_mutation && !plan.duplicated_last && plan.left_idx != plan.right_idx && siblings_equal
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result == spec_is_witness_commitment_script(script@), result ==> script@.len() >= 38,
))]
pub fn is_witness_commitment_script(script: &[u8]) -> bool {
    script.len() >= MIN_WITNESS_COMMITMENT_LEN
        && script[0] == 0x6a
        && script[1] == 0x24
        && script[2] == 0xaa
        && script[3] == 0x21
        && script[4] == 0xa9
        && script[5] == 0xed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combine(l: u64, r: u64) -> u64 {
        l.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(13)
            ^ r.wrapping_mul(0xbf58_476d_1ce4_e5b9).wrapping_add(1)
    }

    fn rounds_to_root(mut len: usize) -> u32 {
        let mut rounds = 0u32;
        while let Some(next) = next_level_len(len) {
            assert!(next < len);
            len = next;
            rounds += 1;
        }
        assert!(len <= 1);
        rounds
    }

    fn reduce_in_place(leaves: &[u64], detect_mutation: bool) -> (u64, bool) {
        let mut buf = [0u64; 17];
        let mut len = leaves.len();
        buf[..len].copy_from_slice(leaves);
        let mut mutated = false;
        for _ in 0..usize::BITS {
            let Some(next_len) = next_level_len(len) else {
                break;
            };
            for pair in 0..next_len {
                let p = plan_pair(len, pair).unwrap();
                let (l, r) = (buf[p.left_idx], buf[p.right_idx]);
                if pair_sets_mutation(p, detect_mutation, l == r) {
                    mutated = true;
                }
                buf[p.write_idx] = combine(l, r);
            }
            len = next_len;
        }
        (if len == 0 { 0 } else { buf[0] }, mutated)
    }

    fn reduce_out_of_place(leaves: &[u64], detect_mutation: bool) -> (u64, bool) {
        let mut cur = [0u64; 17];
        let mut len = leaves.len();
        cur[..len].copy_from_slice(leaves);
        let mut mutated = false;
        while len > 1 {
            let mut next = [0u64; 17];
            let (mut out, mut pos) = (0usize, 0usize);
            while pos < len {
                let l = cur[pos];
                let r = if pos + 1 < len {
                    if detect_mutation && l == cur[pos + 1] {
                        mutated = true;
                    }
                    cur[pos + 1]
                } else {
                    l
                };
                next[out] = combine(l, r);
                out += 1;
                pos += 2;
            }
            cur[..out].copy_from_slice(&next[..out]);
            len = out;
        }
        (if len == 0 { 0 } else { cur[0] }, mutated)
    }

    #[test]
    fn next_len_and_usize_bits_bound() {
        assert_eq!(next_level_len(0), None);
        assert_eq!(next_level_len(1), None);
        assert_eq!(next_level_len(2), Some(1));
        assert_eq!(next_level_len(3), Some(2));
        assert_eq!(next_level_len(usize::MAX - 1), Some(usize::MAX / 2));
        assert_eq!(next_level_len(usize::MAX), Some(usize::MAX / 2 + 1));
        assert_eq!(rounds_to_root(0), 0);
        assert_eq!(rounds_to_root(1), 0);
        assert_eq!(rounds_to_root(5), 3);
        let hi = 1usize << (usize::BITS - 1);
        assert_eq!(rounds_to_root(hi), usize::BITS - 1);
        assert_eq!(rounds_to_root(hi + 1), usize::BITS);
        assert_eq!(rounds_to_root(usize::MAX), usize::BITS);
    }

    #[test]
    fn pair_plan_mutation_and_in_place_order() {
        assert_eq!(plan_pair(0, 0), None);
        assert_eq!(plan_pair(1, 0), None);
        assert_eq!(plan_pair(2, 1), None);
        assert_eq!(plan_pair(3, 2), None);
        let last = usize::MAX / 2;
        let max_last = plan_pair(usize::MAX, last).unwrap();
        assert_eq!(
            max_last,
            PairPlan {
                write_idx: last,
                left_idx: usize::MAX - 1,
                right_idx: usize::MAX - 1,
                duplicated_last: true
            }
        );
        assert_eq!(plan_pair(usize::MAX, last + 1), None);
        assert!(!pair_sets_mutation(max_last, true, true));
        let bogus_self = PairPlan {
            write_idx: 0,
            left_idx: 2,
            right_idx: 2,
            duplicated_last: false,
        };
        assert!(!pair_sets_mutation(bogus_self, true, true));
        let sib = plan_pair(3, 0).unwrap();
        assert!(pair_sets_mutation(sib, true, true));
        assert!(!pair_sets_mutation(sib, false, true));
        assert!(!pair_sets_mutation(sib, true, false));

        for len in 0..=17usize {
            let mut leaves = [0u64; 17];
            for (i, slot) in leaves[..len].iter_mut().enumerate() {
                *slot = (i as u64) + 1;
            }
            assert_eq!(
                reduce_in_place(&leaves[..len], true),
                reduce_out_of_place(&leaves[..len], true)
            );
        }
        let (r6, m6) = reduce_in_place(&[1, 2, 3, 4, 5, 6], true);
        let (r8, m8) = reduce_in_place(&[1, 2, 3, 4, 5, 6, 5, 6], true);
        assert_eq!(r6, r8);
        assert!(!m6 && m8);
        assert!(!reduce_in_place(&[1, 2, 2], true).1);
        assert!(reduce_in_place(&[7, 7], true).1);
        assert!(!reduce_in_place(&[7, 7], false).1);
    }

    #[test]
    fn witness_commitment_script_prefix_and_len() {
        let mut s = [0u8; 40];
        s[..6].copy_from_slice(&[0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed]);
        assert!(is_witness_commitment_script(
            &s[..MIN_WITNESS_COMMITMENT_LEN]
        ));
        assert!(is_witness_commitment_script(&s));
        assert!(!is_witness_commitment_script(
            &s[..MIN_WITNESS_COMMITMENT_LEN - 1]
        ));
        assert!(!is_witness_commitment_script(&[]));
        assert!(!is_witness_commitment_script(&s[..5]));
        for i in 0..WITNESS_COMMITMENT_PREFIX_LEN {
            let mut bad = s;
            bad[i] ^= 1;
            assert!(!is_witness_commitment_script(
                &bad[..MIN_WITNESS_COMMITMENT_LEN]
            ));
        }
    }
}
