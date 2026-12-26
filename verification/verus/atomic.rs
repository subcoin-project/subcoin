// Single writer publication over admitted view pairs. A prune consumes its reservation
// without changing the active chain. The host binds each permit to a checked interval
// and supplies the current aggregate protection mask under the publication barrier.
// No proof here of consensus, physical deletion, journal records, leases or Rust refinement.

use vstd::prelude::*;

verus! {

pub struct View {
    pub tip: u64,
    pub coins: u64,
}

pub enum Mode {
    Open,
    Fenced,
    Crashed,
}

pub enum OpKind {
    Apply,
    Catalog,
    Stage,
    Prune,
}

pub enum WritePhase {
    Reserved,
    InFlight,
    Uncertain,
}

pub struct Pending {
    pub op: u64,
    pub kind: OpKind,
    pub base: u64,
    pub dig: u64,
    pub phase: WritePhase,
    pub owner_inst: u64,
}

pub struct Stage {
    pub key: u64,
    pub base: u64,
    pub cursor: u32,
    pub coins: u64,
}

pub struct State {
    pub inst: u64,
    pub mode: Mode,
    pub recovery_required: bool,
    pub generation: u64,
    pub views: Map<u64, View>,
    pub active_key: u64,
    pub max_key: u64,
    pub seq: u64,
    pub pending: Option<Pending>,
    pub stage: Option<Stage>,
}

pub enum Event {
    Reserve { kind: OpKind, dig: u64, uncertain_reply: bool },
    Dispatch { op: u64 },
    PublishApply { op: u64, new_view: View, swap_stage: bool, uncertain_reply: bool },
    PublishCatalog { op: u64, uncertain_reply: bool },
    PublishStage { op: u64, fresh: bool, staged_coins: u64, uncertain_reply: bool },
    PublishPrune { permit: Pending, mask: u8, uncertain_reply: bool },
    Cancel { op: u64, uncertain_reply: bool },
    MarkUncertain { op: u64 },
    Crash,
    Reopen,
}

pub open spec fn init(init_view: View) -> State {
    State {
        inst: 1,
        mode: Mode::Open,
        recovery_required: false,
        generation: 1,
        views: Map::<u64, View>::empty().insert(1u64, init_view),
        active_key: 1,
        max_key: 1,
        seq: 0,
        pending: None,
        stage: None,
    }
}

pub open spec fn pending_count(s: State) -> nat {
    if s.pending.is_some() { 1 } else { 0 }
}

pub open spec fn post_mode(uncertain: bool) -> Mode {
    if uncertain { Mode::Fenced } else { Mode::Open }
}

pub open spec fn pending_ready(s: State, op: u64, kind: OpKind) -> bool {
    match s.pending {
        Some(p) => p.op == op && p.op == s.seq && p.kind == kind
            && p.base == s.generation && p.owner_inst == s.inst && p.phase == WritePhase::InFlight,
        None => false,
    }
}

pub open spec fn event_op(ev: Event) -> Option<u64> {
    match ev {
        Event::Dispatch { op } => Some(op),
        Event::PublishApply { op, .. } => Some(op),
        Event::PublishCatalog { op, .. } => Some(op),
        Event::PublishStage { op, .. } => Some(op),
        Event::PublishPrune { permit, .. } => Some(permit.op),
        Event::Cancel { op, .. } => Some(op),
        Event::MarkUncertain { op } => Some(op),
        Event::Reserve { .. } | Event::Crash | Event::Reopen => None,
    }
}

pub open spec fn inv(s: State, admitted: Set<(View, View)>) -> bool {
    &&& 1 <= s.inst && 1 <= s.generation && 1 <= s.active_key && s.active_key <= s.max_key
    &&& pending_count(s) <= 1
    &&& forall|g: u64| #[trigger] s.views.contains_key(g) <==> (1 <= g && g <= s.generation)
    &&& forall|g: u64| 1 <= g && g < s.generation ==> (
        #[trigger] s.views.contains_key(g)
        && (s.views[(g + 1) as u64] == s.views[g]
            || admitted.contains((s.views[g], s.views[(g + 1) as u64])))
    )
    &&& match s.stage {
        Some(st) => 1 <= st.key && st.key <= s.max_key && st.key != s.active_key
            && 1 <= st.base && st.base <= s.generation && 1 <= st.cursor,
        None => true,
    }
    &&& match s.pending {
        Some(p) => 1 <= p.op && p.op == s.seq && 1 <= p.base && p.base <= s.generation
            && 1 <= p.owner_inst && p.owner_inst <= s.inst
            && (p.phase == WritePhase::InFlight ==> (
                s.mode == Mode::Open && !s.recovery_required
                && p.owner_inst == s.inst && p.base == s.generation))
            && (p.phase == WritePhase::Uncertain ==> (s.mode != Mode::Open && s.recovery_required)),
        None => true,
    }
    &&& match s.mode {
        Mode::Open => !s.recovery_required && match s.pending {
            Some(p) => p.owner_inst == s.inst && p.base == s.generation && p.phase != WritePhase::Uncertain,
            None => true,
        },
        Mode::Fenced => !s.recovery_required ==> match s.pending {
            Some(p) => p.phase == WritePhase::Reserved && p.owner_inst == s.inst,
            None => false,
        },
        Mode::Crashed => s.recovery_required && match s.pending {
            Some(p) => p.phase == WritePhase::Uncertain,
            None => true,
        },
    }
}

pub open spec fn views_monotone(pre: State, post: State) -> bool {
    &&& pre.generation <= post.generation
    &&& forall|g: u64| #[trigger] pre.views.contains_key(g) ==> (
        post.views.contains_key(g) && post.views[g] == pre.views[g]
    )
}

pub open spec fn step_monotone(pre: State, post: State) -> bool {
    pre.inst <= post.inst && pre.seq <= post.seq
    && pre.max_key <= post.max_key && views_monotone(pre, post)
}

// Reopening leaves pending reservations fenced until cancellation.
pub open spec fn op_spent(s: State, op: u64) -> bool {
    s.seq >= op && match s.pending {
        Some(p) => p.op > op || (p.op == op && (s.mode != Mode::Open || p.phase != WritePhase::Reserved)),
        None => true,
    }
}

pub open spec fn op_retired(s: State, op: u64) -> bool {
    s.seq >= op && match s.pending { Some(p) => p.op > op, None => true }
}

pub open spec fn step_reserve(s: State, kind: OpKind, dig: u64, unc: bool, s2: State) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required && s.pending.is_none()
    &&& s.seq < u64::MAX && ((kind == OpKind::Apply || kind == OpKind::Catalog) ==> s.generation < u64::MAX)
    &&& s2 == State {
        mode: post_mode(unc),
        recovery_required: unc,
        seq: (s.seq + 1) as u64,
        pending: Some(Pending {
            op: (s.seq + 1) as u64, kind, base: s.generation, dig,
            phase: if unc { WritePhase::Uncertain } else { WritePhase::Reserved },
            owner_inst: s.inst,
        }),
        ..s
    }
}

pub open spec fn step_dispatch(s: State, op: u64, s2: State) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required
    &&& match s.pending {
        Some(p) => p.op == op && p.op == s.seq && p.base == s.generation
            && p.owner_inst == s.inst && p.phase == WritePhase::Reserved
            && s2 == State { pending: Some(Pending { phase: WritePhase::InFlight, ..p }), ..s },
        None => false,
    }
}

pub open spec fn step_publish_apply(
    s: State, op: u64, new_view: View, swap_stage: bool, unc: bool, s2: State,
    admitted: Set<(View, View)>,
) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required && s.generation < u64::MAX
    &&& pending_ready(s, op, OpKind::Apply) && admitted.contains((s.views[s.generation], new_view))
    &&& if swap_stage {
        match s.stage {
            Some(st) => st.base == s.generation && new_view.coins == st.coins && s2 == State {
                mode: post_mode(unc), recovery_required: unc, generation: (s.generation + 1) as u64,
                views: s.views.insert((s.generation + 1) as u64, new_view),
                active_key: st.key, pending: None, stage: None, ..s
            },
            None => false,
        }
    } else {
        s2 == State {
            mode: post_mode(unc), recovery_required: unc, generation: (s.generation + 1) as u64,
            views: s.views.insert((s.generation + 1) as u64, new_view), pending: None, stage: None, ..s
        }
    }
}

pub open spec fn step_publish_catalog(s: State, op: u64, unc: bool, s2: State) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required && s.generation < u64::MAX
    &&& pending_ready(s, op, OpKind::Catalog)
    &&& s2 == State {
        mode: post_mode(unc), recovery_required: unc, generation: (s.generation + 1) as u64,
        views: s.views.insert((s.generation + 1) as u64, s.views[s.generation]), pending: None, stage: None, ..s
    }
}

pub open spec fn step_publish_stage(
    s: State, op: u64, fresh: bool, staged_coins: u64, unc: bool, s2: State,
) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required && pending_ready(s, op, OpKind::Stage)
    &&& if fresh {
        &&& match s.stage { Some(st) => st.base != s.generation, None => true }
        &&& s.max_key < u64::MAX
        &&& s2 == State {
            mode: post_mode(unc), recovery_required: unc, max_key: (s.max_key + 1) as u64,
            pending: None,
            stage: Some(Stage {
                key: (s.max_key + 1) as u64, base: s.generation, cursor: 1u32, coins: staged_coins,
            }),
            ..s
        }
    } else {
        match s.stage {
            Some(st) => st.base == s.generation && st.cursor < u32::MAX && s2 == State {
                mode: post_mode(unc), recovery_required: unc, pending: None,
                stage: Some(Stage { cursor: (st.cursor + 1) as u32, coins: staged_coins, ..st }),
                ..s
            },
            None => false,
        }
    }
}

pub open spec fn step_publish_prune(s: State, permit: Pending, mask: u8, unc: bool, s2: State) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required
    &&& pending_ready(s, permit.op, OpKind::Prune) && s.pending == Some(permit)
    &&& s.stage.is_none() && mask == 0
    &&& s2 == State { mode: post_mode(unc), recovery_required: unc, pending: None, ..s }
}

pub open spec fn step_cancel(s: State, op: u64, unc: bool, s2: State) -> bool {
    &&& (s.mode == Mode::Open || s.mode == Mode::Fenced) && !s.recovery_required
    &&& match s.pending {
        Some(p) => p.op == op && p.op == s.seq && p.owner_inst == s.inst
            && p.phase != WritePhase::Uncertain
            && s2 == State { mode: post_mode(unc), recovery_required: unc, pending: None, stage: None, ..s },
        None => false,
    }
}

pub open spec fn step_mark_uncertain(s: State, op: u64, s2: State) -> bool {
    &&& s.mode == Mode::Open && !s.recovery_required
    &&& match s.pending {
        Some(p) => p.op == op && p.op == s.seq && p.owner_inst == s.inst
            && p.phase != WritePhase::Uncertain
            && s2 == State {
                mode: Mode::Fenced, recovery_required: true,
                pending: Some(Pending { phase: WritePhase::Uncertain, ..p }), ..s
            },
        None => false,
    }
}

pub open spec fn step_crash(s: State, s2: State) -> bool {
    &&& s.mode != Mode::Crashed
    &&& s2 == State {
        mode: Mode::Crashed, recovery_required: true,
        pending: match s.pending {
            Some(p) => Some(Pending { phase: WritePhase::Uncertain, ..p }),
            None => None,
        },
        ..s
    }
}

pub open spec fn step_reopen(s: State, s2: State) -> bool {
    &&& (s.mode == Mode::Crashed || (s.mode == Mode::Fenced && s.recovery_required))
    &&& s.inst < u64::MAX
    &&& s2 == State {
        inst: (s.inst + 1) as u64,
        stage: None,
        mode: if s.pending.is_some() { Mode::Fenced } else { Mode::Open },
        recovery_required: false,
        pending: match s.pending {
            Some(p) => Some(Pending {
                phase: WritePhase::Reserved, owner_inst: (s.inst + 1) as u64, ..p
            }),
            None => None,
        },
        ..s
    }
}

pub open spec fn step(s: State, ev: Event, s2: State, admitted: Set<(View, View)>) -> bool {
    match ev {
        Event::Reserve { kind, dig, uncertain_reply } => step_reserve(s, kind, dig, uncertain_reply, s2),
        Event::Dispatch { op } => step_dispatch(s, op, s2),
        Event::PublishApply { op, new_view, swap_stage, uncertain_reply } =>
            step_publish_apply(s, op, new_view, swap_stage, uncertain_reply, s2, admitted),
        Event::PublishCatalog { op, uncertain_reply } => step_publish_catalog(s, op, uncertain_reply, s2),
        Event::PublishStage { op, fresh, staged_coins, uncertain_reply } =>
            step_publish_stage(s, op, fresh, staged_coins, uncertain_reply, s2),
        Event::PublishPrune { permit, mask, uncertain_reply } =>
            step_publish_prune(s, permit, mask, uncertain_reply, s2),
        Event::Cancel { op, uncertain_reply } => step_cancel(s, op, uncertain_reply, s2),
        Event::MarkUncertain { op } => step_mark_uncertain(s, op, s2),
        Event::Crash => step_crash(s, s2),
        Event::Reopen => step_reopen(s, s2),
    }
}

pub open spec fn trace_valid(states: Seq<State>, events: Seq<Event>, admitted: Set<(View, View)>) -> bool {
    &&& states.len() == events.len() + 1
    &&& forall|i: int| 0 <= i < events.len() ==> step(states[i], #[trigger] events[i], states[i + 1], admitted)
}

pub proof fn lemma_init_inv(init_view: View, admitted: Set<(View, View)>)
    ensures inv(init(init_view), admitted),
{
    let s = init(init_view);
    assert forall|g: u64| #[trigger] s.views.contains_key(g) <==> (1 <= g && g <= s.generation) by {
        assert(s.views == Map::<u64, View>::empty().insert(1u64, init_view));
    }
}

proof fn lemma_step_monotone_refl(s: State)
    ensures step_monotone(s, s),
{}

proof fn lemma_step_monotone_trans(a: State, b: State, c: State)
    requires step_monotone(a, b), step_monotone(b, c),
    ensures step_monotone(a, c),
{
    assert forall|g: u64| #[trigger] a.views.contains_key(g) implies
        c.views.contains_key(g) && c.views[g] == a.views[g]
    by { assert(b.views.contains_key(g)); }
}

proof fn lemma_views_extend(s: State, s2: State, new_view: View, admitted: Set<(View, View)>)
    requires
        inv(s, admitted), s.generation < u64::MAX, s2.generation == (s.generation + 1) as u64,
        s2.views == s.views.insert(s2.generation, new_view),
        new_view == s.views[s.generation] || admitted.contains((s.views[s.generation], new_view)),
    ensures
        forall|g: u64| #[trigger] s2.views.contains_key(g) <==> (1 <= g && g <= s2.generation),
        forall|g: u64| 1 <= g && g < s2.generation ==> (
            #[trigger] s2.views.contains_key(g)
            && (s2.views[(g + 1) as u64] == s2.views[g]
                || admitted.contains((s2.views[g], s2.views[(g + 1) as u64])))
        ),
        views_monotone(s, s2),
{
    assert forall|g: u64| #[trigger] s2.views.contains_key(g) <==> (1 <= g && g <= s2.generation) by {
        assert(s.views.contains_key(g) <==> (1 <= g && g <= s.generation));
    }
    assert forall|g: u64| #[trigger] s.views.contains_key(g) implies
        s2.views.contains_key(g) && s2.views[g] == s.views[g]
    by { assert(g <= s.generation && g != s2.generation); }
    assert forall|g: u64| 1 <= g && g < s2.generation implies
        #[trigger] s2.views.contains_key(g)
        && (s2.views[(g + 1) as u64] == s2.views[g]
            || admitted.contains((s2.views[g], s2.views[(g + 1) as u64])))
    by {
        assert(s.views.contains_key(g) && s2.views[g] == s.views[g]);
        if g < s.generation {
            assert(s.views.contains_key((g + 1) as u64) && s2.views[(g + 1) as u64] == s.views[(g + 1) as u64]);
        } else {
            assert(g == s.generation && (g + 1) as u64 == s2.generation && s2.views[(g + 1) as u64] == new_view);
        }
    }
}

proof fn lemma_step_reserve(s: State, k: OpKind, d: u64, u: bool, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_reserve(s, k, d, u, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

proof fn lemma_step_dispatch(s: State, op: u64, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_dispatch(s, op, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

proof fn lemma_step_publish_apply(
    s: State, op: u64, v: View, sw: bool, u: bool, s2: State, a: Set<(View, View)>,
)
    requires inv(s, a), step_publish_apply(s, op, v, sw, u, s2, a),
    ensures inv(s2, a), step_monotone(s, s2),
{ lemma_views_extend(s, s2, v, a); }

proof fn lemma_step_publish_catalog(s: State, op: u64, u: bool, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_publish_catalog(s, op, u, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{ lemma_views_extend(s, s2, s.views[s.generation], a); }

proof fn lemma_step_publish_stage(
    s: State, op: u64, f: bool, c: u64, u: bool, s2: State, a: Set<(View, View)>,
)
    requires inv(s, a), step_publish_stage(s, op, f, c, u, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

pub proof fn lemma_publish_prune_properties(
    s: State, permit: Pending, mask: u8, unc: bool, s2: State, a: Set<(View, View)>,
)
    requires inv(s, a), step(s, Event::PublishPrune { permit, mask, uncertain_reply: unc }, s2, a),
    ensures
        inv(s2, a), step_monotone(s, s2),
        s.pending == Some(permit), permit.phase == WritePhase::InFlight, permit.kind == OpKind::Prune,
        permit.owner_inst == s.inst, permit.base == s.generation, permit.op == s.seq,
        s.stage.is_none(), mask == 0,
        s2.generation == s.generation, s2.views == s.views, s2.active_key == s.active_key,
        s2.seq == s.seq, s2.pending.is_none(), op_retired(s2, permit.op),
        s2.mode == post_mode(unc), s2.recovery_required == unc,
{}

proof fn lemma_step_cancel(s: State, op: u64, u: bool, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_cancel(s, op, u, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

proof fn lemma_step_mark_uncertain(s: State, op: u64, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_mark_uncertain(s, op, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

proof fn lemma_step_crash(s: State, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_crash(s, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

proof fn lemma_step_reopen(s: State, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step_reopen(s, s2),
    ensures inv(s2, a), step_monotone(s, s2),
{}

pub proof fn lemma_step_preserves_inv(s: State, ev: Event, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step(s, ev, s2, a),
    ensures inv(s2, a), step_monotone(s, s2),
{
    match ev {
        Event::Reserve { kind, dig, uncertain_reply } => lemma_step_reserve(s, kind, dig, uncertain_reply, s2, a),
        Event::Dispatch { op } => lemma_step_dispatch(s, op, s2, a),
        Event::PublishApply { op, new_view, swap_stage, uncertain_reply } =>
            lemma_step_publish_apply(s, op, new_view, swap_stage, uncertain_reply, s2, a),
        Event::PublishCatalog { op, uncertain_reply } => lemma_step_publish_catalog(s, op, uncertain_reply, s2, a),
        Event::PublishStage { op, fresh, staged_coins, uncertain_reply } =>
            lemma_step_publish_stage(s, op, fresh, staged_coins, uncertain_reply, s2, a),
        Event::PublishPrune { permit, mask, uncertain_reply } =>
            lemma_publish_prune_properties(s, permit, mask, uncertain_reply, s2, a),
        Event::Cancel { op, uncertain_reply } => lemma_step_cancel(s, op, uncertain_reply, s2, a),
        Event::MarkUncertain { op } => lemma_step_mark_uncertain(s, op, s2, a),
        Event::Crash => lemma_step_crash(s, s2, a),
        Event::Reopen => lemma_step_reopen(s, s2, a),
    }
}

pub proof fn lemma_trace_preserves_inv(states: Seq<State>, events: Seq<Event>, a: Set<(View, View)>)
    requires states.len() > 0, inv(states[0], a), trace_valid(states, events, a),
    ensures
        forall|k: int| 0 <= k < states.len() ==> inv(#[trigger] states[k], a),
        forall|i: int, j: int| 0 <= i <= j < states.len() ==>
            step_monotone(#[trigger] states[i], #[trigger] states[j]),
    decreases events.len(),
{
    if events.len() == 0 {
        assert forall|i: int, j: int| 0 <= i <= j < states.len() implies
            step_monotone(#[trigger] states[i], #[trigger] states[j])
        by { lemma_step_monotone_refl(states[0]); }
    } else {
        let n = events.len() as int;
        let ps = states.subrange(0, n);
        let pe = events.subrange(0, n - 1);
        assert forall|i: int| 0 <= i < pe.len() implies
            step(ps[i], #[trigger] pe[i], ps[i + 1], a)
        by { assert(pe[i] == events[i] && ps[i] == states[i] && ps[i + 1] == states[i + 1]); }
        assert(ps[0] == states[0]);
        lemma_trace_preserves_inv(ps, pe, a);
        assert(ps[n - 1] == states[n - 1] && step(states[n - 1], events[n - 1], states[n], a));
        lemma_step_preserves_inv(states[n - 1], events[n - 1], states[n], a);
        assert forall|k: int| 0 <= k < states.len() implies inv(#[trigger] states[k], a) by {
            if k < n { assert(states[k] == ps[k]); }
        }
        assert forall|i: int, j: int| 0 <= i <= j < states.len() implies
            step_monotone(#[trigger] states[i], #[trigger] states[j])
        by {
            if j < n { assert(states[i] == ps[i] && states[j] == ps[j]); }
            else if i == n { lemma_step_monotone_refl(states[n]); }
            else {
                assert(states[i] == ps[i] && states[n - 1] == ps[n - 1]);
                lemma_step_monotone_trans(states[i], states[n - 1], states[n]);
            }
        }
    }
}

pub proof fn lemma_uncertain_requires_recovery(s: State, ev: Event, s2: State, a: Set<(View, View)>)
    requires inv(s, a), step(s, ev, s2, a),
    ensures
        s.recovery_required ==> (ev == Event::Crash || ev == Event::Reopen),
        (s.recovery_required && !s2.recovery_required) ==> (ev == Event::Reopen && s2.inst == (s.inst + 1) as u64),
        s.mode == Mode::Crashed ==> ev == Event::Reopen,
        s.mode == Mode::Fenced ==> match ev {
            Event::Cancel { .. } | Event::Crash | Event::Reopen => true,
            _ => false,
        },
{}

proof fn lemma_trace_op_spent(
    states: Seq<State>, events: Seq<Event>, a: Set<(View, View)>, start: int, k: int, op: u64,
)
    requires
        states.len() > 0, inv(states[0], a), trace_valid(states, events, a),
        0 <= start <= k < states.len(), op_spent(states[start], op),
    ensures op_spent(states[k], op),
    decreases k - start,
{
    if k > start {
        lemma_trace_op_spent(states, events, a, start, k - 1, op);
        lemma_trace_preserves_inv(states, events, a);
        assert(step(states[k - 1], events[k - 1], states[k], a));
        lemma_step_preserves_inv(states[k - 1], events[k - 1], states[k], a);
    }
}

pub proof fn lemma_trace_no_double_dispatch(
    states: Seq<State>, events: Seq<Event>, a: Set<(View, View)>, i: int, j: int, op: u64,
)
    requires
        states.len() > 0, inv(states[0], a), trace_valid(states, events, a),
        0 <= i < j < events.len(),
        events[i] == (Event::Dispatch { op }), events[j] == (Event::Dispatch { op }),
    ensures false,
{
    lemma_trace_preserves_inv(states, events, a);
    assert(step(states[i], events[i], states[i + 1], a));
    assert(step(states[j], events[j], states[j + 1], a));
    lemma_trace_op_spent(states, events, a, i + 1, j, op);
}

pub proof fn lemma_trace_op_retired(
    states: Seq<State>, events: Seq<Event>, a: Set<(View, View)>, start: int, k: int, op: u64,
)
    requires
        states.len() > 0, inv(states[0], a), trace_valid(states, events, a),
        0 <= start <= k < states.len(), op_retired(states[start], op),
    ensures op_retired(states[k], op),
    decreases k - start,
{
    if k > start {
        lemma_trace_op_retired(states, events, a, start, k - 1, op);
        lemma_trace_preserves_inv(states, events, a);
        assert(step(states[k - 1], events[k - 1], states[k], a));
        lemma_step_preserves_inv(states[k - 1], events[k - 1], states[k], a);
    }
}

pub proof fn lemma_trace_no_reuse_after_prune(
    states: Seq<State>, events: Seq<Event>, a: Set<(View, View)>,
    i: int, j: int, permit: Pending, mask: u8, unc: bool,
)
    requires
        states.len() > 0, inv(states[0], a), trace_valid(states, events, a),
        0 <= i < j < states.len(),
        events[i] == (Event::PublishPrune { permit, mask, uncertain_reply: unc }),
    ensures
        op_retired(states[j], permit.op),
        j < events.len() ==> event_op(events[j]) != Some(permit.op),
{
    lemma_trace_preserves_inv(states, events, a);
    assert(step(states[i], events[i], states[i + 1], a));
    lemma_publish_prune_properties(states[i], permit, mask, unc, states[i + 1], a);
    lemma_trace_op_retired(states, events, a, i + 1, j, permit.op);
    if j < events.len() { assert(step(states[j], events[j], states[j + 1], a)); }
}

proof fn vector_stage_swap_and_no_double_dispatch() {
    let v0 = View { tip: 10, coins: 100 };
    let v1 = View { tip: 20, coins: 200 };
    let a = Set::<(View, View)>::empty().insert((v0, v1));
    let s0 = init(v0);
    let e0 = Event::Reserve { kind: OpKind::Stage, dig: 1, uncertain_reply: false };
    let s1 = State { seq: 1, pending: Some(Pending { op: 1, kind: OpKind::Stage, base: 1, dig: 1, phase: WritePhase::Reserved, owner_inst: 1 }), ..s0 };
    let dispatched = Event::Dispatch { op: 1 };
    let flight = State { pending: Some(Pending { phase: WritePhase::InFlight, ..s1.pending.unwrap() }), ..s1 };
    let e1 = Event::PublishStage { op: 1, fresh: true, staged_coins: 200, uncertain_reply: false };
    let s2 = State { max_key: 2, pending: None, stage: Some(Stage { key: 2, base: 1, cursor: 1, coins: 200 }), ..s1 };
    let e2 = Event::Reserve { kind: OpKind::Apply, dig: 2, uncertain_reply: false };
    let s3 = State { seq: 2, pending: Some(Pending { op: 2, kind: OpKind::Apply, base: 1, dig: 2, phase: WritePhase::Reserved, owner_inst: 1 }), ..s2 };
    let e3 = Event::Dispatch { op: 2 };
    let s4 = State { pending: Some(Pending { op: 2, kind: OpKind::Apply, base: 1, dig: 2, phase: WritePhase::InFlight, owner_inst: 1 }), ..s3 };
    let e4 = Event::PublishApply { op: 2, new_view: v1, swap_stage: true, uncertain_reply: false };
    let s5 = State { generation: 2, views: s4.views.insert(2u64, v1), active_key: 2, pending: None, stage: None, ..s4 };
    let states = seq![s0, s1, flight, s2, s3, s4, s5];
    let events = seq![e0, dispatched, e1, e2, e3, e4];
    lemma_init_inv(v0, a);
    assert(s4.views[1u64] == v0 && a.contains((v0, v1)));
    assert forall|i: int| 0 <= i < events.len() implies step(states[i], #[trigger] events[i], states[i + 1], a) by {
        if i == 0 {} else if i == 1 {} else if i == 2 {} else if i == 3 {} else if i == 5 {} else if i == 2 {} else {}
    }
    lemma_trace_preserves_inv(states, events, a);
    assert(s2.stage.unwrap().key != s2.active_key && s5.active_key == 2 && s5.stage.is_none());
    assert(s5.generation == 2 && s5.views[1u64] == v0 && s5.views[2u64] == v1);
    assert(forall|sb: State| !#[trigger] step(s4, Event::Dispatch { op: 2 }, sb, a));
}

proof fn vector_uncertain_crash_reopen_cancel() {
    let v0 = View { tip: 10, coins: 100 };
    let a = Set::<(View, View)>::empty();
    let s0 = init(v0);
    let e0 = Event::Reserve { kind: OpKind::Apply, dig: 7, uncertain_reply: false };
    let s1 = State { seq: 1, pending: Some(Pending { op: 1, kind: OpKind::Apply, base: 1, dig: 7, phase: WritePhase::Reserved, owner_inst: 1 }), ..s0 };
    let e1 = Event::Dispatch { op: 1 };
    let s2 = State { pending: Some(Pending { op: 1, kind: OpKind::Apply, base: 1, dig: 7, phase: WritePhase::InFlight, owner_inst: 1 }), ..s1 };
    let e2 = Event::MarkUncertain { op: 1 };
    let s3 = State { mode: Mode::Fenced, recovery_required: true, pending: Some(Pending { op: 1, kind: OpKind::Apply, base: 1, dig: 7, phase: WritePhase::Uncertain, owner_inst: 1 }), ..s2 };
    let e3 = Event::Crash;
    let s4 = State { mode: Mode::Crashed, ..s3 };
    let e4 = Event::Reopen;
    let s5 = State { inst: 2, mode: Mode::Fenced, recovery_required: false, pending: Some(Pending { op: 1, kind: OpKind::Apply, base: 1, dig: 7, phase: WritePhase::Reserved, owner_inst: 2 }), ..s4 };
    let e5 = Event::Cancel { op: 1, uncertain_reply: false };
    let s6 = State { mode: Mode::Open, pending: None, ..s5 };
    let states = seq![s0, s1, s2, s3, s4, s5, s6];
    let events = seq![e0, e1, e2, e3, e4, e5];
    lemma_init_inv(v0, a);
    assert forall|i: int| 0 <= i < events.len() implies step(states[i], #[trigger] events[i], states[i + 1], a) by {
        if i == 0 {} else if i == 1 {} else if i == 2 {} else if i == 3 {} else if i == 4 {} else {}
    }
    lemma_trace_preserves_inv(states, events, a);
    assert(forall|sb: State| !#[trigger] step(s3, Event::Cancel { op: 1, uncertain_reply: false }, sb, a));
    assert(forall|sb: State| !#[trigger] step(s4, Event::Cancel { op: 1, uncertain_reply: false }, sb, a));
    assert(op_retired(s6, 1) && s6.mode == Mode::Open && s6.generation == 1 && s6.views[1u64] == v0);
}

proof fn vector_uncertain_commit_reopen() {
    let v0 = View { tip: 10, coins: 100 };
    let v1 = View { tip: 20, coins: 200 };
    let a = Set::<(View, View)>::empty().insert((v0, v1));
    let s0 = init(v0);
    let e0 = Event::Reserve { kind: OpKind::Apply, dig: 9, uncertain_reply: false };
    let s1 = State { seq: 1, pending: Some(Pending { op: 1, kind: OpKind::Apply, base: 1, dig: 9, phase: WritePhase::Reserved, owner_inst: 1 }), ..s0 };
    let dispatched = Event::Dispatch { op: 1 };
    let flight = State { pending: Some(Pending { phase: WritePhase::InFlight, ..s1.pending.unwrap() }), ..s1 };
    let e1 = Event::PublishApply { op: 1, new_view: v1, swap_stage: false, uncertain_reply: true };
    let s2 = State { mode: Mode::Fenced, recovery_required: true, generation: 2, views: s1.views.insert(2u64, v1), pending: None, ..s1 };
    let e2 = Event::Reopen;
    let s3 = State { inst: 2, mode: Mode::Open, recovery_required: false, ..s2 };
    let states = seq![s0, s1, flight, s2, s3];
    let events = seq![e0, dispatched, e1, e2];
    lemma_init_inv(v0, a);
    assert(s1.views[1u64] == v0 && a.contains((v0, v1)));
    assert forall|i: int| 0 <= i < events.len() implies step(states[i], #[trigger] events[i], states[i + 1], a) by {
        if i == 0 {} else if i == 1 {} else if i == 5 {} else if i == 2 {} else {}
    }
    lemma_trace_preserves_inv(states, events, a);
    assert(s2.mode == Mode::Fenced && s2.recovery_required && s2.pending.is_none());
    assert(s3.mode == Mode::Open && !s3.recovery_required && s3.generation == 2 && s3.views[1u64] == v0 && s3.views[2u64] == v1);
}

proof fn vector_uncertain_prune_recovery_and_no_double_consume() {
    let v0 = View { tip: 10, coins: 100 };
    let a = Set::<(View, View)>::empty();
    let s0 = init(v0);
    let e0 = Event::Reserve { kind: OpKind::Prune, dig: 11, uncertain_reply: false };
    let s1 = State { seq: 1, pending: Some(Pending { op: 1, kind: OpKind::Prune, base: 1, dig: 11, phase: WritePhase::Reserved, owner_inst: 1 }), ..s0 };
    let e1 = Event::Dispatch { op: 1 };
    let s2 = State { pending: Some(Pending { phase: WritePhase::InFlight, ..s1.pending.unwrap() }), ..s1 };
    let permit = s2.pending.unwrap();
    let e2 = Event::PublishPrune { permit, mask: 0, uncertain_reply: true };
    let s3 = State { mode: Mode::Fenced, recovery_required: true, pending: None, stage: None, ..s2 };
    let e3 = Event::Crash;
    let s4 = State { mode: Mode::Crashed, ..s3 };
    let e4 = Event::Reopen;
    let s5 = State { inst: 2, mode: Mode::Open, recovery_required: false, stage: None, ..s4 };
    let e5 = Event::Reserve { kind: OpKind::Prune, dig: 12, uncertain_reply: false };
    let s6 = State { seq: 2, pending: Some(Pending { op: 2, kind: OpKind::Prune, base: 1, dig: 12, phase: WritePhase::Reserved, owner_inst: 2 }), ..s5 };
    let e6 = Event::Dispatch { op: 2 };
    let s7 = State { pending: Some(Pending { phase: WritePhase::InFlight, ..s6.pending.unwrap() }), ..s6 };
    let e7 = Event::PublishPrune { permit: s7.pending.unwrap(), mask: 0, uncertain_reply: false };
    let s8 = State { pending: None, stage: None, ..s7 };
    let states = seq![s0, s1, s2, s3, s4, s5, s6, s7, s8];
    let events = seq![e0, e1, e2, e3, e4, e5, e6, e7];
    lemma_init_inv(v0, a);
    assert forall|i: int| 0 <= i < events.len() implies
        step(states[i], #[trigger] events[i], states[i + 1], a)
    by {
        if i == 0 {} else if i == 1 {} else if i == 2 {} else if i == 3 {}
        else if i == 4 {} else if i == 5 {} else if i == 6 {} else {}
    }
    lemma_trace_preserves_inv(states, events, a);
    lemma_trace_no_reuse_after_prune(states, events, a, 2, 5, permit, 0, true);
    lemma_trace_no_reuse_after_prune(states, events, a, 2, 8, permit, 0, true);
    let stale = Pending { dig: 12, ..permit };
    assert(forall|sb: State| !#[trigger] step(s2, Event::PublishPrune { permit: stale, mask: 0, uncertain_reply: true }, sb, a));
    assert(forall|sb: State| !#[trigger] step(s2, Event::PublishPrune { permit, mask: 1, uncertain_reply: true }, sb, a));
    let staged = State { max_key: 2, stage: Some(Stage { key: 2, base: 1, cursor: 1, coins: 200 }), ..s2 };
    assert(inv(staged, a) && pending_ready(staged, 1, OpKind::Prune));
    assert(forall|sb: State| !#[trigger] step(staged, e2, sb, a));
    assert(forall|sb: State| !#[trigger] step(s2, Event::Dispatch { op: 1 }, sb, a));
    assert(forall|sb: State| !#[trigger] step(s2, Event::PublishCatalog { op: 1, uncertain_reply: false }, sb, a));
    assert(s3.mode == Mode::Fenced && s3.recovery_required && s3.pending.is_none() && op_retired(s3, 1));
    assert(s3.views == s0.views && s3.generation == s0.generation && s3.active_key == s0.active_key);
    assert(forall|sb: State| !#[trigger] step(s3, Event::Cancel { op: 1, uncertain_reply: false }, sb, a));
    assert(forall|sb: State| !#[trigger] step(s3, Event::PublishPrune { permit, mask: 0, uncertain_reply: false }, sb, a));
    assert(forall|sb: State| !#[trigger] step(s3, Event::Reserve { kind: OpKind::Prune, dig: 12, uncertain_reply: false }, sb, a));
    assert(s5.inst == 2 && s5.mode == Mode::Open && !s5.recovery_required && op_retired(s5, 1));
    assert(forall|sb: State| !#[trigger] step(s5, Event::Dispatch { op: 1 }, sb, a));
    assert(forall|sb: State| !#[trigger] step(s5, Event::PublishPrune { permit, mask: 0, uncertain_reply: false }, sb, a));
    assert(s8.mode == Mode::Open && !s8.recovery_required && s8.generation == 1 && s8.views[1u64] == v0 && s8.seq == 2);
}

}
