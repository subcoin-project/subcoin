#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::prune::MAX_BATCH;
use super::retention::RETAIN;

// Verus cannot unfold constants owned by sibling modules. Pin the caller's contract in Rust.
#[cfg(not(verus_keep_ghost))]
const _: () = assert!(MAX_BATCH == 16 && RETAIN == 288);

/// Necessary aggregate bound for a direct replay with no reorg or rehydration.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    requires MAX_BATCH == 16, RETAIN == 288,
    ensures
        ok == feasible_spec(retired as nat, height as nat, generation as nat, floor as nat),
        !ok <==> (generation as nat != height as nat + 1
            || (retired as nat) < height as nat + min_prunes_spec(floor as nat)
            || (floor as nat) > max_floor_spec(height as nat)),
))]
pub(crate) fn retired_prefix_feasible(
    retired: u64,
    height: u32,
    generation: u64,
    floor: u32,
) -> bool {
    let min_prunes = (floor as u64 + (MAX_BATCH - 1) as u64) / MAX_BATCH as u64;
    let needed = height as u64 + min_prunes;
    generation == height as u64 + 1 && retired >= needed && floor <= height.saturating_sub(RETAIN)
}

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn min_prunes_spec(floor: nat) -> nat { (floor + 15) / 16 }
pub open spec fn max_floor_spec(height: nat) -> nat { if height >= 288 { (height - 288) as nat } else { 0 } }
pub open spec fn feasible_spec(retired: nat, height: nat, generation: nat, floor: nat) -> bool {
    generation == height + 1 && retired >= height + min_prunes_spec(floor) && floor <= max_floor_spec(height)
}
pub ghost enum Step { Admit, Cancel, Prune(nat) }
pub ghost struct State { pub retired: nat, pub height: nat, pub generation: nat, pub floor: nat }
pub open spec fn init_state() -> State { State { retired: 0, height: 0, generation: 1, floor: 0 } }
pub open spec fn step_valid(st: State, step: Step) -> bool {
    match step {
        Step::Admit | Step::Cancel => true,
        Step::Prune(n) => 1 <= n <= 16 && st.floor + n <= max_floor_spec(st.height),
    }
}
pub open spec fn apply_step(st: State, step: Step) -> State {
    match step {
        Step::Admit => State { retired: st.retired + 1, height: st.height + 1, generation: st.generation + 1, floor: st.floor },
        Step::Cancel => State { retired: st.retired + 1, height: st.height, generation: st.generation, floor: st.floor },
        Step::Prune(n) => State { retired: st.retired + 1, height: st.height, generation: st.generation, floor: st.floor + n },
    }
}
pub open spec fn replay(h: Seq<Step>) -> State decreases h.len() {
    if h.len() == 0 { init_state() } else { apply_step(replay(h.drop_last()), h.last()) }
}
pub open spec fn valid_history(h: Seq<Step>) -> bool decreases h.len() {
    if h.len() == 0 { true } else { valid_history(h.drop_last()) && step_valid(replay(h.drop_last()), h.last()) }
}
pub open spec fn count_admits(h: Seq<Step>) -> nat decreases h.len() {
    if h.len() == 0 { 0 } else { count_admits(h.drop_last()) + match h.last() { Step::Admit => 1nat, _ => 0nat } }
}
pub open spec fn count_cancels(h: Seq<Step>) -> nat decreases h.len() {
    if h.len() == 0 { 0 } else { count_cancels(h.drop_last()) + match h.last() { Step::Cancel => 1nat, _ => 0nat } }
}
pub open spec fn count_prunes(h: Seq<Step>) -> nat decreases h.len() {
    if h.len() == 0 { 0 } else { count_prunes(h.drop_last()) + match h.last() { Step::Prune(_) => 1nat, _ => 0nat } }
}
pub proof fn lemma_valid_history_feasible(h: Seq<Step>)
    requires valid_history(h),
    ensures
        replay(h).retired == h.len() && replay(h).retired == count_admits(h) + count_cancels(h) + count_prunes(h),
        replay(h).height == count_admits(h) && replay(h).generation == replay(h).height + 1 && replay(h).floor <= 16 * count_prunes(h),
        feasible_spec(replay(h).retired, replay(h).height, replay(h).generation, replay(h).floor),
    decreases h.len(),
{
    if h.len() > 0 {
        lemma_valid_history_feasible(h.drop_last());
    }
}
pub open spec fn admissions(n: nat) -> Seq<Step> { Seq::new(n, |_i: int| Step::Admit) }

proof fn lemma_append_admissions(prefix: Seq<Step>, n: nat)
    ensures
        replay(prefix + admissions(n)) == (State {
            retired: replay(prefix).retired + n,
            height: replay(prefix).height + n,
            generation: replay(prefix).generation + n,
            floor: replay(prefix).floor,
        }),
        valid_history(prefix + admissions(n)) == valid_history(prefix),
    decreases n,
{
    let full = prefix + admissions(n);
    if n == 0 {
        assert(full =~= prefix);
    } else {
        lemma_append_admissions(prefix, (n - 1) as nat);
        assert(full.drop_last() =~= prefix + admissions((n - 1) as nat));
        assert(full.last() == Step::Admit);
    }
}

pub open spec fn ordered_witness() -> Seq<Step> {
    admissions(289).push(Step::Prune(1))
}

pub open spec fn reordered_invalid() -> Seq<Step> {
    seq![Step::Prune(1)] + admissions(289)
}

pub proof fn lemma_reordered_and_boundary_witnesses()
    ensures
        valid_history(ordered_witness()),
        !valid_history(reordered_invalid()),
        replay(ordered_witness()) == replay(reordered_invalid()),
        replay(ordered_witness()) == (State { retired: 290, height: 289, generation: 290, floor: 1 }),
        feasible_spec(290, 289, 290, 1),
        !feasible_spec(289, 289, 290, 1),
        !feasible_spec(308, 307, 308, 17),
        feasible_spec(309, 307, 308, 17),
{
    let empty = Seq::<Step>::empty();
    let a = admissions(289);
    let first = seq![Step::Prune(1)];
    lemma_append_admissions(empty, 289);
    assert(empty + a =~= a);
    assert(ordered_witness().drop_last() =~= a);
    assert(ordered_witness().last() == Step::Prune(1));
    assert(first.drop_last() =~= empty);
    assert(first.last() == Step::Prune(1));
    lemma_append_admissions(first, 289);
}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admissions_and_pruning_need_distinct_requests() {
        assert!(retired_prefix_feasible(0, 0, 1, 0));
        assert!(!retired_prefix_feasible(289, 288, 289, 1));
        assert!(!retired_prefix_feasible(289, 289, 290, 1));
        assert!(retired_prefix_feasible(290, 289, 290, 1));
        assert!(!retired_prefix_feasible(290, 289, 289, 1));
        assert!(!retired_prefix_feasible(290, 289, 291, 1));
        assert!(retired_prefix_feasible(308, 307, 308, 16));
        assert!(!retired_prefix_feasible(308, 307, 308, 17));
        assert!(retired_prefix_feasible(309, 307, 308, 17));
    }

    #[test]
    fn maximum_height_and_extra_cancellations() {
        let h = u32::MAX;
        let f = h - RETAIN;
        let g = u64::from(h) + 1;
        let needed = u64::from(h) + u64::from(f.div_ceil(MAX_BATCH));
        assert!(retired_prefix_feasible(needed, h, g, f));
        assert!(!retired_prefix_feasible(needed - 1, h, g, f));
        assert!(retired_prefix_feasible(u64::MAX, h, g, f));
        assert!(!retired_prefix_feasible(u64::MAX, h, g, u32::MAX));
    }
}
