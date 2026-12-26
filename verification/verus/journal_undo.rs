// Exact ordered UTXO journal and reverse-order undo model.
// Connects to `Change`/`Overlay`/`Transition` (`native.rs`), `apply_steps_in_place`/`build_steps`/`plan`
// (`transition.rs`), and `R-LOCAL-OVERLAY-04/05/07/11` (`TASK-LOCAL-OVERLAY.md`).
// Separate abstract model: DOES NOT discharge host simulation or executable Rust verification.
use vstd::prelude::*;

verus! {

pub struct Change { pub key: int, pub before: Option<int>, pub after: Option<int> }
pub struct BlockJournal { pub changes: Seq<Change>, pub overwrite: bool }
pub enum Publish { Committed(Map<int, int>), Rejected(Map<int, int>) }
pub enum ActivationMode { Delta, Rebuild }

pub open spec fn create(key: int, coin: int) -> Change { Change { key, before: Option::None, after: Option::Some(coin) } }
pub open spec fn spend(key: int, coin: int) -> Change { Change { key, before: Option::Some(coin), after: Option::None } }
pub open spec fn overwrite_pair(key: int, old: int, new: int) -> Seq<Change> { seq![spend(key, old), create(key, new)] }
pub open spec fn bip30_overwrite_block(key: int, old: int, new: int) -> BlockJournal { BlockJournal { changes: overwrite_pair(key, old, new), overwrite: true } }
pub open spec fn is_create_or_spend(c: Change) -> bool { (c.before.is_none() && c.after.is_some()) || (c.before.is_some() && c.after.is_none()) }
pub open spec fn invert_change(c: Change) -> Change { Change { key: c.key, before: c.after, after: c.before } }
pub open spec fn invert_journal(j: Seq<Change>) -> Seq<Change> { Seq::new(j.len(), |i: int| invert_change(j[j.len() - 1 - i])) }
pub open spec fn activation_mode(bj: BlockJournal, missing_undo: bool, pruned: bool) -> ActivationMode { if bj.overwrite || missing_undo || pruned { ActivationMode::Rebuild } else { ActivationMode::Delta } }

pub open spec fn apply_change(utxo: Map<int, int>, c: Change) -> Option<Map<int, int>> {
    match (c.before, c.after) {
        (Option::None, Option::Some(after)) =>
            if !utxo.contains_key(c.key) { Option::Some(utxo.insert(c.key, after)) } else { Option::None },
        (Option::Some(before), Option::None) =>
            if utxo.contains_key(c.key) && utxo[c.key] == before { Option::Some(utxo.remove(c.key)) } else { Option::None },
        (Option::None, Option::None) | (Option::Some(_), Option::Some(_)) => Option::None,
    }
}

pub open spec fn apply_journal(utxo: Map<int, int>, j: Seq<Change>) -> Option<Map<int, int>>
    decreases j.len(),
{
    if j.len() == 0 { Option::Some(utxo) } else {
        match apply_journal(utxo, j.drop_last()) { Option::Some(mid) => apply_change(mid, j.last()), Option::None => Option::None }
    }
}

pub open spec fn step_valid(utxo: Map<int, int>, j: Seq<Change>, idx: int) -> bool {
    match apply_journal(utxo, j.take(idx)) { Option::Some(mid) => apply_change(mid, j[idx]).is_some(), Option::None => false }
}

pub open spec fn publish_journal(utxo: Map<int, int>, j: Seq<Change>) -> Publish {
    match apply_journal(utxo, j) { Option::Some(next) => Publish::Committed(next), Option::None => Publish::Rejected(utxo) }
}

pub open spec fn overlay_get(base: Map<int, int>, entries: Map<int, Option<int>>, key: int) -> Option<int> {
    if entries.contains_key(key) { entries[key] } else if base.contains_key(key) { Option::Some(base[key]) } else { Option::None }
}

pub open spec fn overlay_entries(j: Seq<Change>) -> Map<int, Option<int>>
    decreases j.len(),
{
    if j.len() == 0 { Map::empty() } else { overlay_entries(j.drop_last()).insert(j.last().key, j.last().after) }
}

pub proof fn lemma_invert_change(utxo: Map<int, int>, c: Change, next: Map<int, int>)
    requires apply_change(utxo, c) == Option::Some(next),
    ensures is_create_or_spend(c) && is_create_or_spend(invert_change(c)), apply_change(next, invert_change(c)) == Option::Some(utxo),
{
    match (c.before, c.after) {
        (Option::None, Option::Some(after)) => { assert(next == utxo.insert(c.key, after) && next.remove(c.key) =~= utxo); },
        (Option::Some(before), Option::None) => { assert(next == utxo.remove(c.key) && next.insert(c.key, before) =~= utxo); },
        _ => {},
    }
}

pub proof fn lemma_apply_journal_concat(utxo: Map<int, int>, a: Seq<Change>, b: Seq<Change>)
    ensures apply_journal(utxo, a + b) == match apply_journal(utxo, a) { Option::Some(mid) => apply_journal(mid, b), Option::None => Option::None },
    decreases b.len(),
{
    if b.len() == 0 { assert(a + b =~= a); } else {
        let bp = b.drop_last();
        assert((a + b).drop_last() =~= a + bp && (a + b).last() == b.last());
        lemma_apply_journal_concat(utxo, a, bp);
    }
}

pub proof fn lemma_apply_pair(u: Map<int, int>, a: Change, b: Change)
    ensures
        apply_journal(u, seq![a]) == apply_change(u, a),
        apply_journal(u, seq![a, b]) == match apply_change(u, a) { Option::Some(m) => apply_change(m, b), Option::None => Option::None },
{
    reveal_with_fuel(apply_journal, 3);
    let s1 = seq![a]; let s2 = seq![a, b];
    assert(s1.drop_last() =~= Seq::empty() && s1.last() == a && s2.drop_last() =~= s1 && s2.last() == b);
}

pub proof fn lemma_preimage_every_step(utxo: Map<int, int>, j: Seq<Change>, idx: int)
    requires apply_journal(utxo, j).is_some(), 0 <= idx < j.len(),
    ensures step_valid(utxo, j, idx), is_create_or_spend(j[idx]),
    decreases j.len(),
{
    let prev = j.drop_last();
    if idx == j.len() - 1 { assert(j.take(idx) =~= prev); }
    else { assert(j.take(idx) =~= prev.take(idx)); lemma_preimage_every_step(utxo, prev, idx); }
}

pub proof fn theorem_journal_undo_inverse(utxo: Map<int, int>, j: Seq<Change>, next: Map<int, int>)
    requires apply_journal(utxo, j) == Option::Some(next),
    ensures apply_journal(next, invert_journal(j)) == Option::Some(utxo), invert_journal(invert_journal(j)) =~= j,
    decreases j.len(),
{
    assert forall|i: int| 0 <= i < j.len() implies invert_journal(invert_journal(j))[i] == j[i] by {
        assert(invert_journal(j)[j.len() - 1 - i] == invert_change(j[i]));
    }
    assert(invert_journal(invert_journal(j)) =~= j);
    if j.len() == 0 {
        assert(invert_journal(j) =~= Seq::empty());
    } else {
        let prev = j.drop_last();
        let inv_last = seq![invert_change(j.last())];
        let inv_prev = invert_journal(prev);
        assert forall|i: int| 0 <= i < j.len() implies invert_journal(j)[i] == (inv_last + inv_prev)[i] by {
            if i > 0 { assert(inv_prev[i - 1] == invert_change(prev[prev.len() - i])); }
        }
        assert(invert_journal(j) =~= inv_last + inv_prev);
        assert(inv_last.drop_last() =~= Seq::empty() && inv_last.last() == invert_change(j.last()));
        match apply_journal(utxo, prev) {
            Option::Some(mid) => {
                lemma_invert_change(mid, j.last(), next);
                lemma_apply_pair(next, invert_change(j.last()), j.last());
                assert(apply_journal(next, inv_last) == Option::Some(mid));
                lemma_apply_journal_concat(next, inv_last, inv_prev);
                theorem_journal_undo_inverse(utxo, prev, mid);
            },
            Option::None => {},
        }
    }
}

pub proof fn lemma_overlay_matches_replay(base: Map<int, int>, j: Seq<Change>, next: Map<int, int>, key: int)
    requires apply_journal(base, j) == Option::Some(next),
    ensures overlay_get(base, overlay_entries(j), key) == if next.contains_key(key) { Option::Some(next[key]) } else { Option::None },
    decreases j.len(),
{
    if j.len() > 0 {
        let prev = j.drop_last();
        assert(overlay_entries(j) == overlay_entries(prev).insert(j.last().key, j.last().after));
        match apply_journal(base, prev) {
            Option::Some(mid) => lemma_overlay_matches_replay(base, prev, mid, key),
            Option::None => {},
        }
    }
}

pub proof fn lemma_invalid_suffix_no_publication(utxo: Map<int, int>, prefix: Seq<Change>, mid: Map<int, int>, suffix: Seq<Change>)
    requires apply_journal(utxo, prefix) == Option::Some(mid), apply_journal(mid, suffix).is_none(),
    ensures apply_journal(utxo, prefix + suffix).is_none(), publish_journal(utxo, prefix + suffix) == Publish::Rejected(utxo),
{
    lemma_apply_journal_concat(utxo, prefix, suffix);
}

pub proof fn lemma_witness_invalid_single_changes(utxo: Map<int, int>, k: int, old: int, wrong: int, new: int)
    requires utxo.contains_key(k), utxo[k] == old, wrong != old,
    ensures
        apply_change(utxo, Change { key: k, before: Option::None, after: Option::None }).is_none(),
        apply_change(utxo, Change { key: k, before: Option::Some(old), after: Option::Some(new) }).is_none(),
        apply_change(utxo, spend(k, wrong)).is_none(),
        apply_change(utxo, create(k, new)).is_none(),
{}

pub proof fn lemma_witness_invalid_suffix_no_publication()
    ensures
        apply_journal(Map::<int, int>::empty().insert(1, 100), seq![spend(1, 100), create(2, 80)])
            == Option::Some(Map::<int, int>::empty().insert(2, 80)),
        apply_journal(Map::<int, int>::empty().insert(1, 100), seq![spend(1, 100), create(2, 80)] + seq![spend(2, 79)]).is_none(),
        publish_journal(Map::<int, int>::empty().insert(1, 100), seq![spend(1, 100), create(2, 80)] + seq![spend(2, 79)])
            == Publish::Rejected(Map::<int, int>::empty().insert(1, 100)),
{
    let u = Map::<int, int>::empty().insert(1, 100);
    let prefix = seq![spend(1, 100), create(2, 80)];
    let suffix = seq![spend(2, 79)];
    let mid = Map::<int, int>::empty().insert(2, 80);
    lemma_apply_pair(u, spend(1, 100), create(2, 80));
    assert(u.remove(1) =~= Map::<int, int>::empty() && u.remove(1).insert(2, 80) =~= mid);
    lemma_apply_pair(mid, spend(2, 79), spend(2, 79));
    assert(mid.contains_key(2) && mid[2] == 80 && apply_journal(mid, suffix).is_none());
    lemma_invalid_suffix_no_publication(u, prefix, mid, suffix);
}

pub proof fn lemma_witness_tombstone_created_and_spent(utxo: Map<int, int>, stale_base: Map<int, int>, k: int, c: int)
    requires !utxo.contains_key(k),
    ensures
        apply_journal(utxo, seq![create(k, c), spend(k, c)]) == Option::Some(utxo),
        overlay_entries(seq![create(k, c), spend(k, c)]).contains_key(k),
        overlay_entries(seq![create(k, c), spend(k, c)])[k].is_none(),
        overlay_get(stale_base, overlay_entries(seq![create(k, c), spend(k, c)]), k).is_none(),
        apply_journal(utxo, seq![create(k, c), spend(k, c), spend(k, c)]).is_none(),
        apply_journal(utxo, seq![spend(k, c), create(k, c)]).is_none(),
        apply_journal(utxo, invert_journal(seq![create(k, c), spend(k, c)])) == Option::Some(utxo),
{
    let j = seq![create(k, c), spend(k, c)];
    lemma_apply_pair(utxo, create(k, c), spend(k, c));
    assert(utxo.insert(k, c).remove(k) =~= utxo && j.last() == spend(k, c));
    theorem_journal_undo_inverse(utxo, j, utxo);
    let dup = seq![create(k, c), spend(k, c), spend(k, c)];
    assert(dup.drop_last() =~= j && dup.last() == spend(k, c));
    lemma_apply_pair(utxo, spend(k, c), create(k, c));
}

pub proof fn lemma_witness_bip30_overwrite_requires_rebuild(utxo: Map<int, int>, k: int, old: int, new: int)
    requires utxo.contains_key(k), utxo[k] == old, old != new,
    ensures
        apply_change(utxo, Change { key: k, before: Option::Some(old), after: Option::Some(new) }).is_none(),
        overwrite_pair(k, old, new).len() == 2 && overwrite_pair(k, old, new)[0] == spend(k, old) && overwrite_pair(k, old, new)[1] == create(k, new),
        apply_journal(utxo, overwrite_pair(k, old, new)) == Option::Some(utxo.insert(k, new)),
        invert_journal(overwrite_pair(k, old, new)) =~= seq![spend(k, new), create(k, old)],
        apply_journal(utxo.insert(k, new), invert_journal(overwrite_pair(k, old, new))) == Option::Some(utxo),
        activation_mode(bip30_overwrite_block(k, old, new), false, false) == ActivationMode::Rebuild,
{
    let pair = overwrite_pair(k, old, new);
    lemma_apply_pair(utxo, spend(k, old), create(k, new));
    assert(!utxo.remove(k).contains_key(k) && utxo.remove(k).insert(k, new) =~= utxo.insert(k, new));
    assert(invert_journal(pair) =~= seq![spend(k, new), create(k, old)]);
    theorem_journal_undo_inverse(utxo, pair, utxo.insert(k, new));
}

}
