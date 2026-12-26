#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const MAX_JOBS: usize = 2;
pub const MAX_BLOCK_BYTES: usize = 4096;
pub const STAGE_NONE: u8 = 0;
pub const STAGE_BEGIN: u8 = 1;
pub const STAGE_NEED: u8 = 2;
pub const STAGE_RESUME: u8 = 3;
pub const DEC_NEED: u8 = 0;
pub const DEC_VALIDATED: u8 = 1;
pub const DEC_REJECT: u8 = 2;
pub const DEC_DEFER: u8 = 3;
pub const DEC_UNSUPPORTED: u8 = 4;
pub const ACCEPT_WRITE: u8 = 0;
pub const STALE_KEEP: u8 = 1;
pub const STALE_DROP: u8 = 2;
pub const CORRUPT_DROP: u8 = 3;
pub const NEED_READ: u8 = 4;
pub const TERMINAL_DROP: u8 = 5;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct ViewTag { pub snapshot: u64, pub generation: u64, pub active: u64, pub parent: u64 }

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct BindTag {
    pub boot: u64, pub job: u64, pub digest: u64, pub view: ViewTag, pub now: u64, pub phase: u8, pub step: u32,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct DoneGuard {
    pub jobs_boot: u64, pub stage: u8, pub slot: BindTag, pub comp: BindTag, pub live: ViewTag,
    pub decision: u8, pub need_step: u32, pub expected_reads: u64, pub comp_reads: u64,
    pub need_matches_slot: bool, pub keys_sorted: bool,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures ({
        let view_eq = g.comp.view.snapshot == g.slot.view.snapshot && g.comp.view.generation == g.slot.view.generation
            && g.comp.view.active == g.slot.view.active && g.comp.view.parent == g.slot.view.parent;
        let live_eq = g.slot.view.snapshot == g.live.snapshot && g.slot.view.generation == g.live.generation
            && g.slot.view.active == g.live.active && g.slot.view.parent == g.live.parent;
        let phase_ok = (g.stage == 1 && g.slot.phase == 1 && g.comp.phase == 1 && g.slot.step == 0 && g.comp.step == 0)
            || (g.stage == 3 && g.slot.phase == 3 && g.comp.phase == 3 && g.slot.step != 0 && g.comp.step == g.slot.step);
        let bound = g.jobs_boot != 0 && g.comp.boot == g.jobs_boot && g.comp.boot == g.slot.boot
            && g.comp.job != 0 && g.comp.job == g.slot.job && g.comp.digest == g.slot.digest
            && g.comp.now == g.slot.now && view_eq && phase_ok;
        let need_ok = g.decision == 0 && g.stage == 1 && g.need_step == 1 && g.need_matches_slot && g.keys_sorted;
        let val_ok = g.decision == 1 && g.stage == 3 && g.need_step == 1 && g.comp_reads == g.expected_reads;
        let term_ok = g.decision == 2 || g.decision == 3 || g.decision == 4;
        result <= 5 && (result == 1 <==> !bound) && (result == 2 <==> (bound && !live_eq))
            && (result == 4 <==> (bound && live_eq && need_ok)) && (result == 0 <==> (bound && live_eq && val_ok))
            && (result == 5 <==> (bound && live_eq && term_ok))
            && (result == 3 <==> (bound && live_eq && !need_ok && !val_ok && !term_ok))
    })
))]
pub fn guard_done(g: DoneGuard) -> u8 {
    let view_eq = g.comp.view.snapshot == g.slot.view.snapshot && g.comp.view.generation == g.slot.view.generation
        && g.comp.view.active == g.slot.view.active && g.comp.view.parent == g.slot.view.parent;
    let live_eq = g.slot.view.snapshot == g.live.snapshot && g.slot.view.generation == g.live.generation
        && g.slot.view.active == g.live.active && g.slot.view.parent == g.live.parent;
    let phase_ok = (g.stage == STAGE_BEGIN && g.slot.phase == STAGE_BEGIN && g.comp.phase == STAGE_BEGIN
        && g.slot.step == 0 && g.comp.step == 0)
        || (g.stage == STAGE_RESUME && g.slot.phase == STAGE_RESUME && g.comp.phase == STAGE_RESUME
        && g.slot.step != 0 && g.comp.step == g.slot.step);
    let bound = g.jobs_boot != 0 && g.comp.boot == g.jobs_boot && g.comp.boot == g.slot.boot
        && g.comp.job != 0 && g.comp.job == g.slot.job && g.comp.digest == g.slot.digest
        && g.comp.now == g.slot.now && view_eq && phase_ok;
    if !bound { 1 } else if !live_eq { 2 }
    else if g.decision == DEC_NEED { if g.stage == STAGE_BEGIN && g.need_step == 1 && g.need_matches_slot && g.keys_sorted { 4 } else { 3 } }
    else if g.decision == DEC_VALIDATED { if g.stage == STAGE_RESUME && g.need_step == 1 && g.comp_reads == g.expected_reads { 0 } else { 3 } }
    else if g.decision == DEC_REJECT || g.decision == DEC_DEFER || g.decision == DEC_UNSUPPORTED { 5 } else { 3 }
}

#[cfg(verus_keep_ghost)]
pub mod model {
    use vstd::prelude::*;
    verus! {
    pub struct ViewId { pub snapshot: int, pub generation: int, pub active: int, pub parent: int }
    pub enum Phase { Begin, Resume(int) }
    pub struct Binding { pub boot: int, pub job: int, pub view: ViewId, pub digest: int, pub now: int, pub phase: Phase }
    pub struct NeedId { pub boot: int, pub job: int, pub view: ViewId, pub digest: int, pub now: int, pub step: int, pub keys_id: int }
    pub enum Expected { Begin, Resume { need_step: int, reads_id: int } }
    pub enum Stage { Run { phase: Phase, expected: Expected }, Need { need: NeedId } }
    pub struct Slot { pub boot: int, pub view: ViewId, pub digest: int, pub now: int, pub step: int, pub stage: Stage }
    pub struct Jobs { pub slots: Map<int, Slot>, pub boot: int, pub last_id: int }
    pub struct StartInput { pub boot: int, pub job: int, pub view: ViewId, pub digest: int, pub now: int, pub bytes_len: int }
    pub enum Decision { Need { need: NeedId, keys_sorted: bool }, Validated { need_step: int, reads_id: int }, Reject, Defer, Unsupported }
    pub struct Completion { pub binding: Binding, pub decision: Decision }
    pub struct ReadReply { pub need: NeedId, pub base_present: bool, pub base_keys_match: bool, pub base_utxo: int, pub reads_id: int, pub reads_present: bool }
    pub enum Fault { Corrupt, Overflow, Stale, Conflict, Busy }
    pub enum Effect {
        Validate(Binding), Read { job: int, view: ViewId, need: NeedId },
        AcceptWrite { boot: int, job: int, view: ViewId, digest: int, reads_id: int },
        Reject, Defer, Unsupported, Cancelled(bool), Restarted(int), Err(Fault),
    }
    pub open spec fn slot_binding(s: Slot, job: int, phase: Phase) -> Binding { Binding { boot: s.boot, job, view: s.view, digest: s.digest, now: s.now, phase } }
    pub open spec fn need_matches(n: NeedId, s: Slot, id: int) -> bool { n.boot == s.boot && n.job == id && n.view == s.view && n.digest == s.digest && n.now == s.now }
    pub open spec fn is_accept(e: Effect) -> bool { match e { Effect::AcceptWrite { .. } => true, _ => false } }
    pub open spec fn is_validate(e: Effect) -> bool { match e { Effect::Validate(_) => true, _ => false } }
    pub open spec fn slot_wf(boot: int, last_id: int, id: int, s: Slot) -> bool {
        0 < id <= last_id && s.boot == boot && boot > 0 && 0 <= s.step <= 0xffff_ffff && match s.stage {
            Stage::Run { phase, expected } => match (phase, expected) {
                (Phase::Begin, Expected::Begin) => s.step == 0,
                (Phase::Resume(st), Expected::Resume { need_step, .. }) => st == s.step && s.step >= 1 && need_step == 1,
                _ => false,
            },
            Stage::Need { need } => s.step == 0 && need.step == 1 && need_matches(need, s, id),
        }
    }
    pub open spec fn wf(j: Jobs) -> bool {
        j.boot >= 0 && j.last_id >= 0 && j.slots.dom().finite() && j.slots.dom().len() <= 2
        && (j.boot == 0 ==> (j.last_id == 0 && j.slots.dom() =~= Set::empty()))
        && forall|id: int| #[trigger] j.slots.contains_key(id) ==> slot_wf(j.boot, j.last_id, id, j.slots[id])
    }
    pub open spec fn start(j: Jobs, i: StartInput) -> (Jobs, Effect) {
        if i.boot <= 0 || i.job <= 0 { (j, Effect::Err(Fault::Corrupt)) }
        else if i.bytes_len < 0 || i.bytes_len > 4096 { (j, Effect::Err(Fault::Overflow)) }
        else if j.boot != 0 && i.boot != j.boot { (j, Effect::Err(Fault::Stale)) }
        else if j.slots.contains_key(i.job) || (i.boot == j.boot && i.job <= j.last_id) { (j, Effect::Err(Fault::Conflict)) }
        else if j.slots.dom().len() >= 2 { (j, Effect::Err(Fault::Busy)) }
        else {
            let s = Slot { boot: i.boot, view: i.view, digest: i.digest, now: i.now, step: 0, stage: Stage::Run { phase: Phase::Begin, expected: Expected::Begin } };
            (Jobs { slots: j.slots.insert(i.job, s), boot: i.boot, last_id: i.job }, Effect::Validate(slot_binding(s, i.job, Phase::Begin)))
        }
    }
    pub open spec fn done(j: Jobs, c: Completion, live: ViewId) -> (Jobs, Effect) {
        let id = c.binding.job;
        if !j.slots.contains_key(id) { (j, Effect::Err(Fault::Stale)) } else {
            let s = j.slots[id];
            match s.stage {
                Stage::Need { .. } => (j, Effect::Err(Fault::Stale)),
                Stage::Run { phase, expected } => if c.binding.boot != j.boot || c.binding != slot_binding(s, id, phase) { (j, Effect::Err(Fault::Stale)) } else {
                    let b = Jobs { slots: j.slots.remove(id), boot: j.boot, last_id: j.last_id };
                    if s.view != live { (b, Effect::Err(Fault::Stale)) } else { match c.decision {
                        Decision::Need { need, keys_sorted } => if need.step == 1 && need_matches(need, s, id) && keys_sorted && expected == Expected::Begin {
                            let ns = Slot { boot: s.boot, view: s.view, digest: s.digest, now: s.now, step: s.step, stage: Stage::Need { need } };
                            (Jobs { slots: b.slots.insert(id, ns), boot: b.boot, last_id: b.last_id }, Effect::Read { job: id, view: s.view, need })
                        } else { (b, Effect::Err(Fault::Corrupt)) },
                        Decision::Validated { need_step, reads_id } => match expected {
                            Expected::Resume { need_step: en, reads_id: er } if need_step == en && reads_id == er =>
                                (b, Effect::AcceptWrite { boot: s.boot, job: id, view: s.view, digest: s.digest, reads_id }),
                            _ => (b, Effect::Err(Fault::Corrupt)),
                        },
                        Decision::Reject => (b, Effect::Reject), Decision::Defer => (b, Effect::Defer), Decision::Unsupported => (b, Effect::Unsupported),
                    }}
                }
            }
        }
    }
    pub open spec fn read(j: Jobs, r: ReadReply, live: ViewId, active_utxo: int) -> (Jobs, Effect) {
        let id = r.need.job;
        if !j.slots.contains_key(id) { (j, Effect::Err(Fault::Stale)) } else {
            let s = j.slots[id];
            match s.stage {
                Stage::Run { .. } => (j, Effect::Err(Fault::Stale)),
                Stage::Need { need } => if r.need != need || s.view != live || (r.base_present && !r.base_keys_match) { (j, Effect::Err(Fault::Stale)) } else {
                    let b = Jobs { slots: j.slots.remove(id), boot: j.boot, last_id: j.last_id };
                    if !r.base_present { (b, Effect::Defer) } else if r.base_utxo != active_utxo { (b, Effect::Err(Fault::Corrupt)) }
                    else if !r.reads_present { (b, Effect::Defer) } else if s.step >= 0xffff_ffff { (b, Effect::Err(Fault::Overflow)) } else {
                        let ph = Phase::Resume(s.step + 1);
                        let ns = Slot { boot: s.boot, view: s.view, digest: s.digest, now: s.now, step: s.step + 1,
                            stage: Stage::Run { phase: ph, expected: Expected::Resume { need_step: need.step, reads_id: r.reads_id } } };
                        (Jobs { slots: b.slots.insert(id, ns), boot: b.boot, last_id: b.last_id }, Effect::Validate(slot_binding(ns, id, ph)))
                    }
                }
            }
        }
    }
    pub open spec fn cancel(j: Jobs, id: int) -> (Jobs, Effect) { (Jobs { slots: j.slots.remove(id), boot: j.boot, last_id: j.last_id }, Effect::Cancelled(j.slots.contains_key(id))) }
    pub open spec fn restart(j: Jobs, new_boot: int) -> (Jobs, Effect) {
        if new_boot <= j.boot || new_boot <= 0 { (j, Effect::Err(Fault::Stale)) } else { (Jobs { slots: Map::empty(), boot: new_boot, last_id: 0 }, Effect::Restarted(new_boot)) }
    }
    pub proof fn lemma_start_wf(j: Jobs, i: StartInput) requires wf(j), ensures wf(start(j, i).0), {
        let next = start(j, i).0;
        if next != j {
            assert(next.slots.dom() =~= j.slots.dom().insert(i.job) && !j.slots.dom().contains(i.job));
            assert forall|id: int| #[trigger] next.slots.contains_key(id) implies slot_wf(next.boot, next.last_id, id, next.slots[id]) by {
                if id != i.job { assert(j.slots.contains_key(id) && slot_wf(j.boot, j.last_id, id, j.slots[id])); }
            }
        }
    }
    pub proof fn lemma_done_safety(j: Jobs, c: Completion, live: ViewId) requires wf(j), ensures ({
        let (j1, e) = done(j, c, live); let id = c.binding.job;
        let wrong = !j.slots.contains_key(id) || match j.slots[id].stage { Stage::Need { .. } => true, Stage::Run { phase, .. } => c.binding.boot != j.boot || c.binding != slot_binding(j.slots[id], id, phase) };
        wf(j1) && (wrong ==> (j1 == j && e == Effect::Err(Fault::Stale) && !is_accept(e)))
        && ((j.slots.contains_key(id) && j.slots[id].view != live) ==> !is_accept(e))
        && (is_accept(e) ==> (j.slots.contains_key(id) && !j1.slots.contains_key(id) && j.slots[id].view == live && c.binding.boot == j.boot
            && match j.slots[id].stage {
                Stage::Run { phase: Phase::Resume(st), expected: Expected::Resume { need_step, reads_id } } =>
                    st >= 1 && c.binding == slot_binding(j.slots[id], id, Phase::Resume(st)) && c.decision == Decision::Validated { need_step, reads_id }
                    && e == Effect::AcceptWrite { boot: j.slots[id].boot, job: id, view: live, digest: j.slots[id].digest, reads_id },
                _ => false,
            }))
    }), {
        let (j1, _) = done(j, c, live); let id = c.binding.job;
        if j.slots.contains_key(id) {
            assert(slot_wf(j.boot, j.last_id, id, j.slots[id]) && j.slots.remove(id).dom() =~= j.slots.dom().remove(id));
            if j1.slots.contains_key(id) { assert(j1.slots.dom() =~= j.slots.dom()); }
            assert forall|k: int| #[trigger] j1.slots.contains_key(k) implies slot_wf(j1.boot, j1.last_id, k, j1.slots[k]) by {
                if k != id { assert(j.slots.contains_key(k) && j1.slots[k] == j.slots[k]); }
            }
        }
    }
    pub proof fn lemma_read_safety(j: Jobs, r: ReadReply, live: ViewId, active_utxo: int) requires wf(j), ensures ({
        let (j1, e) = read(j, r, live, active_utxo); let id = r.need.job;
        wf(j1) && ((j.slots.contains_key(id) && j.slots[id].view != live) ==> (j1 == j && e == Effect::Err(Fault::Stale)))
        && ((j.slots.contains_key(id) && r.base_present && r.base_utxo != active_utxo) ==> !is_validate(e))
    }), {
        let (j1, _) = read(j, r, live, active_utxo); let id = r.need.job;
        if j.slots.contains_key(id) {
            assert(slot_wf(j.boot, j.last_id, id, j.slots[id]) && j.slots.remove(id).dom() =~= j.slots.dom().remove(id));
            if j1.slots.contains_key(id) { assert(j1.slots.dom() =~= j.slots.dom()); }
            assert forall|k: int| #[trigger] j1.slots.contains_key(k) implies slot_wf(j1.boot, j1.last_id, k, j1.slots[k]) by {
                if k != id { assert(j.slots.contains_key(k) && j1.slots[k] == j.slots[k]); }
            }
        }
    }
    pub proof fn lemma_cancel_removes(j: Jobs, id: int, c: Completion, live: ViewId) requires wf(j), ensures
        wf(cancel(j, id).0), !cancel(j, id).0.slots.contains_key(id), cancel(j, id).1 == Effect::Cancelled(j.slots.contains_key(id)),
        forall|k: int| #[trigger] cancel(j, id).0.slots.contains_key(k) <==> (k != id && j.slots.contains_key(k)),
        forall|k: int| #[trigger] cancel(j, id).0.slots.contains_key(k) ==> cancel(j, id).0.slots[k] == j.slots[k],
        c.binding.job == id ==> done(cancel(j, id).0, c, live) == (cancel(j, id).0, Effect::Err(Fault::Stale)),
    {
        assert(j.slots.remove(id).dom() =~= j.slots.dom().remove(id));
        if j.boot == 0 { assert(j.slots.remove(id).dom() =~= Set::empty()); }
    }
    pub proof fn lemma_restart_reuse_refreshes_boot(j: Jobs, old_id: int, new_boot: int, i: StartInput, old_c: Completion, live: ViewId)
        requires wf(j), j.boot > 0, 0 < old_id <= j.last_id, i.job == old_id, 0 <= i.bytes_len <= 4096,
        ensures
            i.boot == j.boot ==> start(cancel(j, old_id).0, i) == (cancel(j, old_id).0, Effect::Err(Fault::Conflict)),
            new_boot <= j.boot ==> restart(j, new_boot) == (j, Effect::Err(Fault::Stale)),
            (new_boot > j.boot && i.boot == new_boot) ==> ({
                let j1 = restart(j, new_boot).0; let (j2, e) = start(j1, i);
                wf(j1) && wf(j2) && j2.slots.contains_key(old_id) && j2.slots[old_id].boot == new_boot
                && e == Effect::Validate(slot_binding(j2.slots[old_id], old_id, Phase::Begin))
                && (old_c.binding.job == old_id && old_c.binding.boot != new_boot ==> done(j2, old_c, live) == (j2, Effect::Err(Fault::Stale)))
            }),
    { if new_boot > j.boot && i.boot == new_boot { let j1 = restart(j, new_boot).0; assert(j1.slots.dom() =~= Set::empty()); lemma_start_wf(j1, i); } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view() -> ViewTag { ViewTag { snapshot: 10, generation: 5, active: 100, parent: 99 } }
    fn resume_ok() -> DoneGuard {
        let b = BindTag { boot: 2, job: 7, digest: 42, view: view(), now: 1_000, phase: STAGE_RESUME, step: 1 };
        DoneGuard { jobs_boot: 2, stage: STAGE_RESUME, slot: b, comp: b, live: view(), decision: DEC_VALIDATED, need_step: 1, expected_reads: 77, comp_reads: 77, need_matches_slot: true, keys_sorted: true }
    }
    #[test]
    fn guard_done_vectors() {
        let ok = resume_ok();
        let begin = BindTag { phase: STAGE_BEGIN, step: 0, ..ok.slot };
        let bg = DoneGuard { stage: STAGE_BEGIN, slot: begin, comp: begin, decision: DEC_NEED, ..ok };
        assert_eq!(guard_done(ok), ACCEPT_WRITE);
        assert_eq!(guard_done(bg), NEED_READ);
        for g in [DoneGuard { decision: DEC_VALIDATED, ..bg }, DoneGuard { need_step: 2, ..bg }, DoneGuard { keys_sorted: false, ..bg }, DoneGuard { need_matches_slot: false, ..bg }, DoneGuard { decision: DEC_NEED, ..ok }, DoneGuard { comp_reads: 78, ..ok }, DoneGuard { need_step: 0, ..ok }, DoneGuard { decision: 9, ..ok }] { assert_eq!(guard_done(g), CORRUPT_DROP); }
        for d in [DEC_REJECT, DEC_DEFER, DEC_UNSUPPORTED] { assert_eq!(guard_done(DoneGuard { decision: d, ..ok }), TERMINAL_DROP); }
        for g in [DoneGuard { stage: STAGE_NONE, ..ok }, DoneGuard { stage: STAGE_NEED, ..ok }, DoneGuard { jobs_boot: 0, ..ok }, DoneGuard { comp: BindTag { boot: 1, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { job: 8, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { digest: 43, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { now: 1_001, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { phase: STAGE_BEGIN, step: 0, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { step: 2, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { view: ViewTag { snapshot: 11, ..view() }, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { view: ViewTag { generation: 6, ..view() }, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { view: ViewTag { active: 101, ..view() }, ..ok.comp }, ..ok }, DoneGuard { comp: BindTag { view: ViewTag { parent: 98, ..view() }, ..ok.comp }, ..ok }] { assert_eq!(guard_done(g), STALE_KEEP); }
        for v in [ViewTag { snapshot: 11, ..view() }, ViewTag { generation: 6, ..view() }, ViewTag { active: 101, ..view() }, ViewTag { parent: 98, ..view() }] { assert_eq!(guard_done(DoneGuard { live: v, ..ok }), STALE_DROP); }
    }
}
