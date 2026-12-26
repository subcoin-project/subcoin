#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct ViewKey {
    pub generation: u64,
    pub active: [u8; 32],
    pub parent: [u8; 32],
    pub snapshot: u64,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum Phase {
    Begin,
    Resume(u32),
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct Binding {
    pub boot: u64,
    pub job: u64,
    pub view: ViewKey,
    pub digest: [u8; 32],
    pub now: u64,
    pub phase: Phase,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum SlotState {
    Missing,
    WaitingRead,
    Running(Binding),
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct DoneGuard {
    pub jobs_boot: u64,
    pub slot: SlotState,
    pub actual: Binding,
    pub live: ViewKey,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum DoneAction {
    StaleKeep,
    StaleDrop,
    Proceed,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result <==> spec::hash_eq(*a, *b))
))]
fn hash_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut i = 0usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= 32,
            forall|j: int| 0 <= j < i ==> a@[j] == b@[j],
        decreases 32 - i,
    ))]
    while i < 32 {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result <==> spec::view_eq(*a, *b))
))]
fn view_eq(a: &ViewKey, b: &ViewKey) -> bool {
    a.generation == b.generation
        && a.snapshot == b.snapshot
        && hash_eq(&a.active, &b.active)
        && hash_eq(&a.parent, &b.parent)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result <==> spec::phase_eq(*expected, *actual))
))]
fn phase_eq(expected: &Phase, actual: &Phase) -> bool {
    match expected {
        Phase::Begin => match actual {
            Phase::Begin => true,
            Phase::Resume(_) => false,
        },
        Phase::Resume(exp_step) => match actual {
            Phase::Begin => false,
            Phase::Resume(act_step) => *exp_step != 0 && *exp_step == *act_step,
        },
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (result <==> spec::binding_matches(jobs_boot, *expected, *actual))
))]
fn binding_matches(jobs_boot: u64, expected: &Binding, actual: &Binding) -> bool {
    jobs_boot != 0
        && actual.boot == jobs_boot
        && actual.boot == expected.boot
        && actual.job != 0
        && actual.job == expected.job
        && actual.now == expected.now
        && hash_eq(&actual.digest, &expected.digest)
        && view_eq(&actual.view, &expected.view)
        && phase_eq(&expected.phase, &actual.phase)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures (
        result == spec::guard_spec(*g)
            && (result == DoneAction::StaleKeep <==> !spec::is_bound(*g))
            && (result == DoneAction::StaleDrop <==> (spec::is_bound(*g) && !spec::is_live(*g)))
            && (result == DoneAction::Proceed <==> (spec::is_bound(*g) && spec::is_live(*g)))
    )
))]
pub fn guard_done(g: &DoneGuard) -> DoneAction {
    match &g.slot {
        SlotState::Missing => DoneAction::StaleKeep,
        SlotState::WaitingRead => DoneAction::StaleKeep,
        SlotState::Running(expected) => {
            if !binding_matches(g.jobs_boot, expected, &g.actual) {
                DoneAction::StaleKeep
            } else if !view_eq(&expected.view, &g.live) {
                DoneAction::StaleDrop
            } else {
                DoneAction::Proceed
            }
        }
    }
}

#[cfg(verus_keep_ghost)]
pub mod spec {
    use super::*;
    use vstd::prelude::*;

    verus! {
        pub open spec fn hash_eq(a: [u8; 32], b: [u8; 32]) -> bool {
            forall|i:int| 0 <= i < 32 ==> a@[i] == b@[i]
        }

        pub open spec fn view_eq(a: ViewKey, b: ViewKey) -> bool {
            a.generation == b.generation
                && a.snapshot == b.snapshot
                && hash_eq(a.active, b.active)
                && hash_eq(a.parent, b.parent)
        }

        pub open spec fn phase_eq(expected: Phase, actual: Phase) -> bool {
            match expected {
                Phase::Begin => match actual {
                    Phase::Begin => true,
                    Phase::Resume(_) => false,
                },
                Phase::Resume(exp_step) => match actual {
                    Phase::Begin => false,
                    Phase::Resume(act_step) => exp_step != 0 && exp_step == act_step,
                },
            }
        }

        pub open spec fn binding_matches(
            jobs_boot: u64,
            expected: Binding,
            actual: Binding,
        ) -> bool {
            jobs_boot != 0
                && actual.boot == jobs_boot
                && actual.boot == expected.boot
                && actual.job != 0
                && actual.job == expected.job
                && actual.now == expected.now
                && hash_eq(actual.digest, expected.digest)
                && view_eq(actual.view, expected.view)
                && phase_eq(expected.phase, actual.phase)
        }

        pub open spec fn is_bound(g: DoneGuard) -> bool {
            match g.slot {
                SlotState::Running(expected) => binding_matches(g.jobs_boot, expected, g.actual),
                SlotState::Missing => false,
                SlotState::WaitingRead => false,
            }
        }

        pub open spec fn is_live(g: DoneGuard) -> bool {
            match g.slot {
                SlotState::Running(expected) => view_eq(expected.view, g.live),
                SlotState::Missing => false,
                SlotState::WaitingRead => false,
            }
        }

        pub open spec fn guard_spec(g: DoneGuard) -> DoneAction {
            if !is_bound(g) {
                DoneAction::StaleKeep
            } else if !is_live(g) {
                DoneAction::StaleDrop
            } else {
                DoneAction::Proceed
            }
        }

        pub proof fn lemma_hash_eq_iff_seq(a: [u8; 32], b: [u8; 32])
            ensures
                hash_eq(a, b) <==> (a@ == b@),
                hash_eq(a, b) <==> (forall|i: int| #![trigger a@[i]] #![trigger b@[i]] 0 <= i < 32 ==> a@[i] == b@[i]),
        {
            if hash_eq(a, b) {
                assert(a@.len() == 32);
                assert(b@.len() == 32);
                assert(forall|i: int| #![trigger a@[i]] #![trigger b@[i]] 0 <= i < 32 ==> a@[i] == b@[i]);
                assert(a@ =~= b@);
            }
        }

        pub proof fn lemma_byte_diff_breaks_hash_eq(a: [u8; 32], b: [u8; 32], i: int)
            requires
                0 <= i < 32,
                a@[i] != b@[i],
            ensures
                !hash_eq(a, b),
        {
            lemma_hash_eq_iff_seq(a, b);
        }

        pub proof fn lemma_guard_proceed_exact(g: DoneGuard)
            requires
                guard_spec(g) == DoneAction::Proceed,
            ensures
                match g.slot {
                    SlotState::Running(expected) =>
                        g.jobs_boot != 0
                            && g.actual.boot == g.jobs_boot
                            && g.actual.boot == expected.boot
                            && g.actual.job != 0
                            && g.actual.job == expected.job
                            && g.actual.now == expected.now
                            && g.actual.digest@ == expected.digest@
                            && g.actual.view.generation == expected.view.generation
                            && expected.view.generation == g.live.generation
                            && g.actual.view.snapshot == expected.view.snapshot
                            && expected.view.snapshot == g.live.snapshot
                            && g.actual.view.active@ == expected.view.active@
                            && expected.view.active@ == g.live.active@
                            && g.actual.view.parent@ == expected.view.parent@
                            && expected.view.parent@ == g.live.parent@
                            && phase_eq(expected.phase, g.actual.phase),
                    SlotState::Missing => false,
                    SlotState::WaitingRead => false,
                },
        {
            match g.slot {
                SlotState::Running(expected) => {
                    lemma_hash_eq_iff_seq(g.actual.digest, expected.digest);
                    lemma_hash_eq_iff_seq(g.actual.view.active, expected.view.active);
                    lemma_hash_eq_iff_seq(expected.view.active, g.live.active);
                    lemma_hash_eq_iff_seq(g.actual.view.parent, expected.view.parent);
                    lemma_hash_eq_iff_seq(expected.view.parent, g.live.parent);
                }
                SlotState::Missing => {}
                SlotState::WaitingRead => {}
            }
        }

        pub proof fn lemma_stale_rejects_before_drop(g: DoneGuard)
            ensures
                !is_bound(g) ==> guard_spec(g) == DoneAction::StaleKeep,
                (is_bound(g) && !is_live(g)) ==> guard_spec(g) == DoneAction::StaleDrop,
                (is_bound(g) && is_live(g)) ==> guard_spec(g) == DoneAction::Proceed,
                guard_spec(g) == DoneAction::StaleDrop ==> (is_bound(g) && !is_live(g)),
        {}
    }
}
