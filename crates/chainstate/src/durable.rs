//! Receipt authority ends at the decision. The owner still checks the plan and journal.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct TipKey {
    pub hash: [u8; 32],
    pub height: u32,
    pub work: [u64; 4],
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum OpKind {
    Apply,
    Catalog,
    Stage,
    Prune,
    Cancel,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct RequestKey {
    pub sequence: u64,
    pub digest: [u8; 32],
    pub generation: u64,
    pub base: TipKey,
    pub kind: OpKind,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct TicketKey {
    pub boot: u64,
    pub dispatch: u64,
    pub request: RequestKey,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct OutcomeKey {
    pub request: RequestKey,
    pub kind: OpKind,
    pub generation: u64,
    pub tip: TipKey,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum Phase {
    Reserving,
    Executing,
    Cancelling,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum ReceiptResult<'a> {
    Reserved,
    Terminal(&'a OutcomeKey),
    RolledBack,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct DurableGuard<'a> {
    pub boot: u64,
    pub generation: u64,
    pub tip: TipKey,
    pub journal_sequence: u64,
    pub flight: Option<(Phase, TicketKey)>,
    pub target: Option<TipKey>,
    pub ticket: TicketKey,
    pub result: ReceiptResult<'a>,
}
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub enum DurableAction {
    Idle,
    Fence,
    ReserveRejected,
    Cancel,
    Dispatch,
    Committed,
    Cancelled,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures (result <==> spec::hash_eq(*a, *b))))]
fn hash_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut i = 0usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant i <= 32, forall|j: int| 0 <= j < i ==> a@[j] == b@[j],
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

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures (result <==> spec::tip_eq(*a, *b))))]
fn tip_eq(a: &TipKey, b: &TipKey) -> bool {
    a.height == b.height
        && hash_eq(&a.hash, &b.hash)
        && a.work[0] == b.work[0]
        && a.work[1] == b.work[1]
        && a.work[2] == b.work[2]
        && a.work[3] == b.work[3]
}

#[cfg_attr(verus_keep_ghost,verus_spec(ok => ensures (ok <==> *a == *b)))]
fn kind_eq(a: &OpKind, b: &OpKind) -> bool {
    use OpKind::*;
    matches!(
        (a, b),
        (Apply, Apply) | (Catalog, Catalog) | (Stage, Stage) | (Prune, Prune) | (Cancel, Cancel)
    )
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures (result <==> spec::request_eq(*a, *b))))]
fn request_eq(a: &RequestKey, b: &RequestKey) -> bool {
    a.sequence == b.sequence
        && a.generation == b.generation
        && kind_eq(&a.kind, &b.kind)
        && hash_eq(&a.digest, &b.digest)
        && tip_eq(&a.base, &b.base)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures (result <==> spec::ticket_matches(boot, *expected, *actual))))]
fn ticket_matches(boot: u64, expected: &TicketKey, actual: &TicketKey) -> bool {
    boot != 0
        && actual.boot == boot
        && actual.boot == expected.boot
        && actual.dispatch != 0
        && actual.dispatch == expected.dispatch
        && request_eq(&expected.request, &actual.request)
}

#[cfg_attr(verus_keep_ghost,verus_spec(ok => ensures (ok <==> spec::live(*g,*phase,*r))))]
fn live(g: &DurableGuard, phase: &Phase, r: &RequestKey) -> bool {
    if r.generation == 0 || r.sequence == 0 || matches!(r.kind, OpKind::Cancel) {
        return false;
    }
    let current = r.generation == g.generation && tip_eq(&r.base, &g.tip);
    if matches!(phase, Phase::Cancelling) {
        return r.sequence == g.journal_sequence && (current || r.generation < g.generation);
    }
    if !current || matches!(r.kind, OpKind::Prune) || g.target.is_none() {
        return false;
    }
    match phase {
        Phase::Reserving => g.journal_sequence < u64::MAX && r.sequence == g.journal_sequence + 1,
        Phase::Executing => r.sequence == g.journal_sequence,
        Phase::Cancelling => false,
    }
}

#[cfg_attr(verus_keep_ghost,verus_spec(ok => ensures (ok <==> spec::terminal(*g,*phase,*o))))]
fn terminal(g: &DurableGuard, phase: &Phase, o: &OutcomeKey) -> bool {
    let r = &g.ticket.request;
    if !request_eq(r, &o.request) {
        return false;
    }
    let unchanged = o.generation == g.generation && tip_eq(&o.tip, &g.tip);
    if matches!(phase, Phase::Cancelling) {
        return unchanged && matches!(o.kind, OpKind::Cancel);
    }
    if !kind_eq(&r.kind, &o.kind) {
        return false;
    }
    let next = g.generation < u64::MAX && o.generation == g.generation + 1;
    match o.kind {
        OpKind::Apply => match &g.target {
            Some(t) => next && tip_eq(&o.tip, t) && !hash_eq(&o.tip.hash, &g.tip.hash),
            None => false,
        },
        OpKind::Catalog => next && tip_eq(&o.tip, &g.tip),
        OpKind::Stage => unchanged,
        OpKind::Cancel | OpKind::Prune => false,
    }
}

#[cfg_attr(verus_keep_ghost,verus_spec(a => ensures
    a == spec::classify_spec(*g),
    (a == DurableAction::Idle <==> !spec::bound(*g)),
    (a == DurableAction::Dispatch ==> g.result == ReceiptResult::Reserved),
    (a == DurableAction::Cancel ==> g.result == ReceiptResult::RolledBack),
))]
pub fn classify(g: &DurableGuard) -> DurableAction {
    use DurableAction::*;
    use Phase::*;
    use ReceiptResult::*;
    let Some((phase, expected)) = &g.flight else {
        return Idle;
    };
    if !ticket_matches(g.boot, expected, &g.ticket) {
        return Idle;
    }
    let r = &g.ticket.request;
    if !live(g, phase, r) {
        return Fence;
    }
    match (phase, &g.result) {
        (Reserving, RolledBack) => ReserveRejected,
        (Reserving, Reserved) => match (&r.kind, &g.target) {
            (OpKind::Stage, _) => Dispatch,
            (OpKind::Apply, Some(t)) if hash_eq(&t.hash, &g.tip.hash) => Fence,
            _ if g.generation < u64::MAX => Dispatch,
            _ => Fence,
        },
        (Executing, RolledBack) => Cancel,
        (Executing, Terminal(o)) if terminal(g, phase, o) => Committed,
        (Cancelling, Terminal(o)) if terminal(g, phase, o) => Cancelled,
        _ => Fence,
    }
}

#[cfg(verus_keep_ghost)]
pub mod spec {
    use super::*;
    verus! {
        pub open spec fn hash_eq(a: [u8;32], b: [u8;32]) -> bool {
            forall|i:int| 0 <= i < 32 ==> a@[i] == b@[i]
        }
        pub open spec fn tip_eq(a: TipKey,b: TipKey) -> bool {
            a.height == b.height && hash_eq(a.hash,b.hash) && (forall|i:int| 0 <= i < 4 ==> a.work@[i] == b.work@[i])
        }
        pub open spec fn request_eq(a: RequestKey,b: RequestKey) -> bool {
            a.sequence == b.sequence && a.generation == b.generation && a.kind == b.kind
                && hash_eq(a.digest,b.digest) && tip_eq(a.base,b.base)
        }
        pub open spec fn ticket_matches(boot: u64,e: TicketKey,a: TicketKey) -> bool {
            boot != 0 && a.boot == boot && a.boot == e.boot && a.dispatch != 0
                && a.dispatch == e.dispatch && request_eq(e.request,a.request)
        }
        pub open spec fn bound(g: DurableGuard) -> bool {
            match g.flight { None => false, Some((_,e)) => ticket_matches(g.boot,e,g.ticket) }
        }
        pub open spec fn live(g: DurableGuard,p: Phase,r: RequestKey) -> bool {
            let current = r.generation == g.generation && tip_eq(r.base,g.tip);
            r.generation != 0 && r.sequence != 0 && r.kind != OpKind::Cancel
            && if p == Phase::Cancelling {
                r.sequence == g.journal_sequence && (current || r.generation < g.generation)
            } else {
                current && r.kind != OpKind::Prune && g.target.is_some()
                    && r.sequence == g.journal_sequence + (if p == Phase::Reserving { 1int } else { 0int })
            }
        }
        pub open spec fn terminal(g: DurableGuard,p: Phase,o: OutcomeKey) -> bool {
            let r = g.ticket.request;
            request_eq(r,o.request) && (o.kind == OpKind::Cancel <==> p == Phase::Cancelling)
            && o.kind == (if p == Phase::Cancelling { OpKind::Cancel } else { r.kind })
            && match o.kind {
                OpKind::Apply => o.generation == g.generation + 1 && !hash_eq(o.tip.hash,g.tip.hash)
                    && match g.target { Some(t) => tip_eq(o.tip,t), None => false },
                OpKind::Catalog => o.generation == g.generation + 1 && tip_eq(o.tip,g.tip),
                OpKind::Cancel | OpKind::Stage => o.generation == g.generation && tip_eq(o.tip,g.tip),
                OpKind::Prune => false,
            }
        }
        pub open spec fn classify_spec(g: DurableGuard) -> DurableAction {
            let p = match g.flight { None => Phase::Reserving, Some((phase,_)) => phase };
            if !bound(g) { DurableAction::Idle }
            else if !live(g,p,g.ticket.request) { DurableAction::Fence }
            else { match (p,g.result) {
                (Phase::Reserving,ReceiptResult::RolledBack) => DurableAction::ReserveRejected,
                (Phase::Reserving,ReceiptResult::Reserved) => {
                    let k = g.ticket.request.kind;
                    if k == OpKind::Stage || (g.generation < u64::MAX
                        && (k != OpKind::Apply || !hash_eq(g.target.unwrap().hash,g.tip.hash))) {
                        DurableAction::Dispatch
                    } else { DurableAction::Fence }
                },
                (Phase::Executing,ReceiptResult::RolledBack) => DurableAction::Cancel,
                (Phase::Executing,ReceiptResult::Terminal(o)) if terminal(g,p,*o) => DurableAction::Committed,
                (Phase::Cancelling,ReceiptResult::Terminal(o)) if terminal(g,p,*o) => DurableAction::Cancelled,
                _ => DurableAction::Fence,
            } }
        }
        pub proof fn lemma_fresh_dispatch(g: DurableGuard,next: u64)
            requires next > g.ticket.dispatch,
                     classify_spec(g) == DurableAction::Dispatch || classify_spec(g) == DurableAction::Cancel,
            ensures ({
                let issued = classify_spec(g) == DurableAction::Dispatch;
                let p = if issued { Phase::Executing } else { Phase::Cancelling };
                let t = TicketKey { dispatch: next, ..g.ticket };
                let after = DurableGuard { flight: Some((p,t)), journal_sequence: t.request.sequence, ..g };
                live(after,p,t.request) && classify_spec(after) == DurableAction::Idle
            })
        {}
    }
}
