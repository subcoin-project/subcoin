// The completed journal only. The host checks pending work and sequence overflow separately.
use vstd::prelude::*;

verus! {

pub struct Record { pub digest: int, pub generation: int, pub tip: int, pub kind: int }

pub enum Resolve { Retired, Replay(Record), Conflict, Fresh }

pub open spec fn retired(last: int) -> int { if last > 4096 { last - 4096 } else { 0 } }

pub open spec fn wf(last: int, m: Map<int, Record>) -> bool {
    last >= 0 && forall|i: int| #[trigger] m.contains_key(i) <==> (0 < i <= last && i > last - 4096)
}

pub open spec fn append(last: int, m: Map<int, Record>, rec: Record) -> Map<int, Record> {
    m.remove(last - 4095).insert(last + 1, rec)
}

pub open spec fn resolve(last: int, m: Map<int, Record>, seq_id: int, digest: int) -> Resolve {
    if seq_id <= retired(last) {
        Resolve::Retired
    } else if m.contains_key(seq_id) {
        if m[seq_id].digest == digest { Resolve::Replay(m[seq_id]) } else { Resolve::Conflict }
    } else if seq_id == last + 1 {
        Resolve::Fresh
    } else {
        Resolve::Conflict
    }
}

pub open spec fn resolved_exact(last: int, m: Map<int, Record>, seq_id: int, digest: int) -> bool {
    let res = resolve(last, m, seq_id, digest);
    (seq_id <= retired(last) ==> (!m.contains_key(seq_id) && res == Resolve::Retired))
        && ((0 < seq_id <= last && seq_id > last - 4096) ==> (
            m.contains_key(seq_id)
            && (digest == m[seq_id].digest ==> res == Resolve::Replay(m[seq_id]))
            && (digest != m[seq_id].digest ==> res == Resolve::Conflict)
        ))
        && (seq_id == last + 1 ==> (!m.contains_key(seq_id) && res == Resolve::Fresh))
        && (seq_id > last + 1 ==> (!m.contains_key(seq_id) && res == Resolve::Conflict))
}

pub open spec fn run_trace(trace: Seq<Record>) -> Map<int, Record>
    decreases trace.len(),
{
    if trace.len() == 0 {
        Map::empty()
    } else {
        let prev = trace.drop_last();
        append(prev.len() as int, run_trace(prev), trace.last())
    }
}

pub proof fn lemma_empty_wf()
    ensures wf(0, Map::empty()),
{
    let m = Map::<int, Record>::empty();
    assert forall|i: int| #[trigger] m.contains_key(i) <==> (0 < i <= 0 && i > -4096) by {}
}

pub proof fn lemma_append_preserves_wf(last: int, m: Map<int, Record>, rec: Record)
    requires wf(last, m),
    ensures
        wf(last + 1, append(last, m, rec)),
        append(last, m, rec).contains_key(last + 1),
        append(last, m, rec)[last + 1] == rec,
        !append(last, m, rec).contains_key(last - 4095),
        forall|i: int| #[trigger] append(last, m, rec).contains_key(i) && i != last + 1 ==>
            (m.contains_key(i) && append(last, m, rec)[i] == m[i]),
{
    let m1 = m.remove(last - 4095);
    let m2 = append(last, m, rec);
    assert forall|i: int| #[trigger] m2.contains_key(i)
        <==> (0 < i <= last + 1 && i > (last + 1) - 4096)
    by {
        assert(m.contains_key(i) <==> (0 < i <= last && i > last - 4096));
        assert(m1.contains_key(i) <==> (m.contains_key(i) && i != last - 4095));
        assert(m2.contains_key(i) <==> (i == last + 1 || m1.contains_key(i)));
    }
    assert(m2.contains_key(last + 1) && !m2.contains_key(last - 4095));
    assert forall|i: int| #[trigger] m2.contains_key(i) && i != last + 1 implies
        (m.contains_key(i) && m2[i] == m[i])
    by {
        assert(m1.contains_key(i) && i != last - 4095 && m.contains_key(i));
        assert(m2[i] == m1[i] && m1[i] == m[i]);
    }
}

pub proof fn lemma_trace_invariant(trace: Seq<Record>)
    ensures
        wf(trace.len() as int, run_trace(trace)),
        forall|i: int| #[trigger] run_trace(trace).contains_key(i) ==>
            run_trace(trace)[i] == trace[i - 1],
    decreases trace.len(),
{
    if trace.len() == 0 {
        lemma_empty_wf();
        assert forall|i: int| #[trigger] run_trace(trace).contains_key(i) implies
            run_trace(trace)[i] == trace[i - 1]
        by { assert(wf(0, Map::<int, Record>::empty())); }
    } else {
        let prev = trace.drop_last();
        let last = prev.len() as int;
        let m_prev = run_trace(prev);
        let m = run_trace(trace);
        lemma_trace_invariant(prev);
        lemma_append_preserves_wf(last, m_prev, trace.last());
        assert(m == append(last, m_prev, trace.last()));
        assert forall|i: int| #[trigger] m.contains_key(i) implies m[i] == trace[i - 1] by {
            if i == last + 1 {
                assert(m[i] == trace.last());
            } else {
                assert(m_prev.contains_key(i) && m[i] == m_prev[i]);
                assert(m_prev[i] == prev[i - 1] && prev[i - 1] == trace[i - 1]);
            }
        }
    }
}

pub proof fn lemma_resolve_wf(last: int, m: Map<int, Record>, seq_id: int, digest: int)
    requires wf(last, m),
    ensures resolved_exact(last, m, seq_id, digest),
{
    assert(m.contains_key(seq_id) <==> (0 < seq_id <= last && seq_id > last - 4096));
}

pub proof fn lemma_trace_resolve(trace: Seq<Record>, seq_id: int, digest: int)
    ensures
        resolved_exact(trace.len() as int, run_trace(trace), seq_id, digest),
        (0 < seq_id <= trace.len() as int && seq_id > trace.len() as int - 4096) ==> (
            run_trace(trace)[seq_id] == trace[seq_id - 1]
            && (digest == trace[seq_id - 1].digest ==> resolve(trace.len() as int, run_trace(trace), seq_id, digest) == Resolve::Replay(trace[seq_id - 1]))
            && (digest != trace[seq_id - 1].digest ==> resolve(trace.len() as int, run_trace(trace), seq_id, digest) == Resolve::Conflict)
        ),
{
    lemma_trace_invariant(trace);
    lemma_resolve_wf(trace.len() as int, run_trace(trace), seq_id, digest);
    if 0 < seq_id <= trace.len() as int && seq_id > trace.len() as int - 4096 {
        assert(run_trace(trace).contains_key(seq_id));
    }
}

pub proof fn lemma_retire_at_4097(trace: Seq<Record>, rec: Record, other_digest: int)
    requires trace.len() == 4096, other_digest != trace[0].digest,
    ensures
        retired(4096) == 0 && retired(4097) == 1,
        run_trace(trace.push(rec)) == append(4096, run_trace(trace), rec),
        resolve(4096, run_trace(trace), 1, trace[0].digest) == Resolve::Replay(trace[0]),
        resolve(4096, run_trace(trace), 1, other_digest) == Resolve::Conflict,
        !run_trace(trace.push(rec)).contains_key(1),
        resolve(4097, run_trace(trace.push(rec)), 1, trace[0].digest) == Resolve::Retired,
        resolve(4097, run_trace(trace.push(rec)), 2, trace[1].digest) == Resolve::Replay(trace[1]),
        resolve(4097, run_trace(trace.push(rec)), 4097, rec.digest) == Resolve::Replay(rec),
{
    let next = trace.push(rec);
    assert(next.drop_last() =~= trace);
    assert(next.len() == 4097 && next.last() == rec);
    assert(next[0] == trace[0] && next[1] == trace[1] && next[4096] == rec);
    lemma_trace_resolve(trace, 1, trace[0].digest);
    lemma_trace_resolve(trace, 1, other_digest);
    lemma_trace_resolve(next, 1, trace[0].digest);
    lemma_trace_resolve(next, 2, trace[1].digest);
    lemma_trace_resolve(next, 4097, rec.digest);
}
}
