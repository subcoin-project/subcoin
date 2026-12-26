// The catalog fixes trusted anchors, ancestry, chainwork and ordered, validated deltas.
// Coin handles have immutable meanings independent of tips. Only the initial pair must agree.
// This model excludes chain validation, Rust refinement and physical crash guarantees.
use crate::{atomic as a, journal_undo as j};
use vstd::prelude::*;

verus! {
broadcast use {Set::lemma_map_by_contains, Set::lemma_map_flatten_by_contains};

pub type Coins = Map<int, int>;
pub type Store = Map<u64, Coins>;
pub type Catalog = Map<u64, TipEntry>;
type Pair = (a::View, a::View);

pub struct TipEntry {
    pub parent: Option<u64>,
    pub delta: Seq<j::Change>,
    pub expected_utxo: Coins,
    pub work: nat,
}

pub struct EdgeWitness {
    pub fork: u64,
    pub old_suffix: Seq<u64>,
    pub new_suffix: Seq<u64>,
}

pub open spec fn catalog_entry_valid(cat: Catalog, tip: u64) -> bool {
    match cat[tip].parent {
        Some(p) => cat.contains_key(p) && cat[p].work < cat[tip].work
            && j::apply_journal(cat[p].expected_utxo, cat[tip].delta) == Some(cat[tip].expected_utxo),
        None => true,
    }
}

pub open spec fn catalog_valid(cat: Catalog) -> bool {
    forall|tip: u64| #[trigger] cat.contains_key(tip) ==> catalog_entry_valid(cat, tip)
}

pub open spec fn view_agrees(cat: Catalog, store: Store, v: a::View) -> bool {
    cat.contains_key(v.tip) && store.contains_key(v.coins) && store[v.coins] == cat[v.tip].expected_utxo
}

pub open spec fn path_valid(cat: Catalog, fork: u64, path: Seq<u64>, tip: u64) -> bool
    decreases path.len(),
{
    if path.len() == 0 {
        cat.contains_key(fork) && tip == fork
    } else {
        let prev = path.drop_last();
        let parent = if prev.len() == 0 { fork } else { prev.last() };
        path.last() == tip && cat.contains_key(tip) && cat[tip].parent == Some(parent)
            && path_valid(cat, fork, prev, parent)
    }
}

pub open spec fn path_journal(cat: Catalog, path: Seq<u64>) -> Seq<j::Change>
    decreases path.len(),
{
    if path.len() == 0 { Seq::empty() }
    else { path_journal(cat, path.drop_last()) + cat[path.last()].delta }
}

// Move the actual store through the fork. No comparison to the candidate's expected map.
pub open spec fn legal_edge_via(cat: Catalog, store: Store, before: a::View, after: a::View, w: EdgeWitness) -> bool {
    &&& cat.contains_key(before.tip) && cat.contains_key(after.tip)
    &&& store.contains_key(before.coins) && store.contains_key(after.coins)
    &&& cat[after.tip].work > cat[before.tip].work
    &&& path_valid(cat, w.fork, w.old_suffix, before.tip)
    &&& path_valid(cat, w.fork, w.new_suffix, after.tip)
    &&& j::apply_journal(store[before.coins],
        j::invert_journal(path_journal(cat, w.old_suffix)) + path_journal(cat, w.new_suffix))
        == Some(store[after.coins])
}

pub open spec fn admitted_edges(cat: Catalog, store: Store) -> Set<Pair> {
    let views = cat.dom().map_flatten_by(
        |tip: u64| store.dom().map_by(|coins: u64| a::View { tip, coins }, |v: a::View| v.coins),
        |v: a::View| v.tip);
    views.map_flatten_by(
        |v: a::View| views.map_by(|u: a::View| (v, u), |p: Pair| p.1), |p: Pair| p.0)
        .filter(|p: Pair| exists|w: EdgeWitness| #[trigger] legal_edge_via(cat, store, p.0, p.1, w))
}

pub proof fn lemma_path_journal_reaches_expected(cat: Catalog, fork: u64, path: Seq<u64>, tip: u64)
    requires catalog_valid(cat), path_valid(cat, fork, path, tip),
    ensures cat.contains_key(fork), cat.contains_key(tip),
        j::apply_journal(cat[fork].expected_utxo, path_journal(cat, path)) == Some(cat[tip].expected_utxo),
    decreases path.len(),
{
    if path.len() > 0 {
        let prev = path.drop_last();
        let parent = if prev.len() == 0 { fork } else { prev.last() };
        lemma_path_journal_reaches_expected(cat, fork, prev, parent);
        assert(cat.contains_key(tip) && catalog_entry_valid(cat, tip));
        j::lemma_apply_journal_concat(cat[fork].expected_utxo, path_journal(cat, prev), cat[tip].delta);
    }
}

pub proof fn lemma_edge_exact(cat: Catalog, store: Store, before: a::View, after: a::View, w: EdgeWitness)
    requires catalog_valid(cat), view_agrees(cat, store, before),
        path_valid(cat, w.fork, w.old_suffix, before.tip), path_valid(cat, w.fork, w.new_suffix, after.tip),
    ensures legal_edge_via(cat, store, before, after, w) <==>
            (cat[after.tip].work > cat[before.tip].work && view_agrees(cat, store, after)),
        legal_edge_via(cat, store, before, after, w) ==> j::apply_journal(store[after.coins],
            j::invert_journal(path_journal(cat, w.new_suffix)) + path_journal(cat, w.old_suffix))
            == Some(store[before.coins]),
{
    let old = path_journal(cat, w.old_suffix);
    let new = path_journal(cat, w.new_suffix);
    let fork = cat[w.fork].expected_utxo;
    lemma_path_journal_reaches_expected(cat, w.fork, w.old_suffix, before.tip);
    lemma_path_journal_reaches_expected(cat, w.fork, w.new_suffix, after.tip);
    j::theorem_journal_undo_inverse(fork, old, cat[before.tip].expected_utxo);
    j::theorem_journal_undo_inverse(fork, new, cat[after.tip].expected_utxo);
    j::lemma_apply_journal_concat(store[before.coins], j::invert_journal(old), new);
    j::lemma_apply_journal_concat(cat[after.tip].expected_utxo, j::invert_journal(new), old);
}

pub proof fn lemma_legal_edge_preserves_agreement(cat: Catalog, store: Store, before: a::View, after: a::View)
    requires catalog_valid(cat), view_agrees(cat, store, before), admitted_edges(cat, store).contains((before, after)),
    ensures view_agrees(cat, store, after), cat[after.tip].work > cat[before.tip].work,
{
    let w = choose|w: EdgeWitness| legal_edge_via(cat, store, before, after, w);
    lemma_edge_exact(cat, store, before, after, w);
}

proof fn lemma_inv_generation_agrees(cat: Catalog, store: Store, s: a::State, g: u64)
    requires catalog_valid(cat), a::inv(s, admitted_edges(cat, store)),
        view_agrees(cat, store, s.views[1u64]), 1 <= g <= s.generation,
    ensures s.views.contains_key(g), view_agrees(cat, store, s.views[g]),
    decreases g,
{
    if g > 1 {
        let prev = (g - 1) as u64;
        lemma_inv_generation_agrees(cat, store, s, prev);
        assert((prev + 1) as u64 == g && s.views.contains_key(g));
        if s.views[g] != s.views[prev] {
            lemma_legal_edge_preserves_agreement(cat, store, s.views[prev], s.views[g]);
        }
    }
}

pub proof fn theorem_trace_views_agree(cat: Catalog, store: Store, initial: a::View,
    states: Seq<a::State>, events: Seq<a::Event>)
    requires catalog_valid(cat), view_agrees(cat, store, initial), states.len() > 0,
        states[0] == a::init(initial), a::trace_valid(states, events, admitted_edges(cat, store)),
    ensures forall|k: int| 0 <= k < states.len() ==> (
        a::inv(#[trigger] states[k], admitted_edges(cat, store))
        && view_agrees(cat, store, states[k].views[states[k].generation])),
        forall|k: int, g: u64| 0 <= k < states.len() && 1 <= g <= states[k].generation ==>
            #[trigger] states[k].views.contains_key(g) && view_agrees(cat, store, states[k].views[g]),
{
    let edges = admitted_edges(cat, store);
    a::lemma_init_inv(initial, edges);
    a::lemma_trace_preserves_inv(states, events, edges);
    assert forall|k: int, g: u64| 0 <= k < states.len() && 1 <= g <= states[k].generation implies
        #[trigger] states[k].views.contains_key(g) && view_agrees(cat, store, states[k].views[g])
    by {
        assert(a::step_monotone(states[0], states[k]) && states[0].views.contains_key(1u64));
        assert(states[k].views[1u64] == initial);
        lemma_inv_generation_agrees(cat, store, states[k], g);
    }
    assert forall|k: int| 0 <= k < states.len() implies
        view_agrees(cat, store, #[trigger] states[k].views[states[k].generation])
    by { assert(states[k].views.contains_key(states[k].generation)); }
}

pub proof fn lemma_publish_apply_rejects_wrong_coins(cat: Catalog, store: Store, s: a::State,
    op: u64, bad: a::View, swap_stage: bool, uncertain_reply: bool, s2: a::State)
    requires catalog_valid(cat), a::inv(s, admitted_edges(cat, store)),
        view_agrees(cat, store, s.views[s.generation]), !view_agrees(cat, store, bad),
    ensures !a::step(s, a::Event::PublishApply { op, new_view: bad, swap_stage, uncertain_reply },
        s2, admitted_edges(cat, store)),
{
    let before = s.views[s.generation];
    if admitted_edges(cat, store).contains((before, bad)) {
        lemma_legal_edge_preserves_agreement(cat, store, before, bad);
    }
}

proof fn vector_reorg_stutter_crash_reopen_and_rejections() {
    let root = Coins::empty().insert(1, 100);
    let left = Coins::empty().insert(2, 90);
    let right = Coins::empty().insert(3, 80);
    let next = right.insert(4, 50);
    let x = j::spend(1, 100);
    let l = j::create(2, 90);
    let r = j::create(3, 80);
    let y = j::create(4, 50);
    j::lemma_apply_pair(root, x, l);
    j::lemma_apply_pair(root, x, r);
    j::lemma_apply_pair(right, y, y);
    assert(root.remove(1) =~= Coins::empty());
    let cat = Catalog::empty()
        .insert(0, TipEntry { parent:None, delta:seq![], expected_utxo:root, work:0 })
        .insert(1, TipEntry { parent:Some(0), delta:seq![x,l], expected_utxo:left, work:10 })
        .insert(2, TipEntry { parent:Some(0), delta:seq![x,r], expected_utxo:right, work:10 })
        .insert(3, TipEntry { parent:Some(2), delta:seq![y], expected_utxo:next, work:20 });
    assert forall|tip: u64| #[trigger] cat.contains_key(tip) implies catalog_entry_valid(cat, tip) by {
        if tip == 0 {} else if tip == 1 {} else if tip == 2 {} else { assert(tip == 3); }
    }
    let store = Store::empty().insert(11, left).insert(12, right).insert(13, next);
    let old = a::View { tip:1, coins:11 };
    let tie = a::View { tip:2, coins:12 };
    let new = a::View { tip:3, coins:13 };
    let bad = a::View { tip:3, coins:12 };
    let w = EdgeWitness { fork:0, old_suffix:seq![1u64], new_suffix:seq![2u64,3u64] };
    reveal_with_fuel(path_valid, 3);
    assert(w.old_suffix.drop_last() =~= Seq::empty() && w.new_suffix.drop_last() =~= seq![2u64]);
    lemma_edge_exact(cat, store, old, new, w);
    let edges = admitted_edges(cat, store);
    assert(legal_edge_via(cat, store, old, new, w));
    assert(exists|p: EdgeWitness| #[trigger] legal_edge_via(cat, store, old, new, p));
    assert(edges.contains((old, new)));
    assert(view_agrees(cat, store, tie) && !edges.contains((old, tie)) && !edges.contains((new, old)));
    assert(next.contains_key(4) && !right.contains_key(4) && !view_agrees(cat, store, bad));

    let p = a::Pending { op:1, kind:a::OpKind::Catalog, base:1, dig:7, phase:a::WritePhase::Reserved, owner_inst:1 };
    let q = a::Pending { op:2, kind:a::OpKind::Apply, base:2, dig:8, ..p };
    let s0 = a::init(old);
    let s1 = a::State { seq:1, pending:Some(p), ..s0 };
    let s2 = a::State { pending:Some(a::Pending { phase:a::WritePhase::InFlight, ..p }), ..s1 };
    let s3 = a::State { generation:2, views:s0.views.insert(2u64, old), pending:None, ..s2 };
    let s4 = a::State { seq:2, pending:Some(q), ..s3 };
    let s5 = a::State { pending:Some(a::Pending { phase:a::WritePhase::InFlight, ..q }), ..s4 };
    let s6 = a::State { mode:a::Mode::Fenced, recovery_required:true, generation:3,
        views:s3.views.insert(3u64, new), pending:None, ..s5 };
    let s7 = a::State { mode:a::Mode::Crashed, ..s6 };
    let s8 = a::State { inst:2, mode:a::Mode::Open, recovery_required:false, ..s7 };
    let states = seq![s0,s1,s2,s3,s4,s5,s6,s7,s8];
    let events = seq![
        a::Event::Reserve { kind:p.kind, dig:p.dig, uncertain_reply:false }, a::Event::Dispatch { op:1 },
        a::Event::PublishCatalog { op:1, uncertain_reply:false },
        a::Event::Reserve { kind:q.kind, dig:q.dig, uncertain_reply:false }, a::Event::Dispatch { op:2 },
        a::Event::PublishApply { op:2, new_view:new, swap_stage:false, uncertain_reply:true },
        a::Event::Crash, a::Event::Reopen,
    ];
    assert forall|i: int| 0 <= i < events.len() implies
        a::step(states[i], #[trigger] events[i], states[i+1], edges)
    by {
        if i == 0 {} else if i == 1 {} else if i == 2 {} else if i == 3 {}
        else if i == 4 {} else if i == 5 {} else if i == 6 {} else {}
    }
    theorem_trace_views_agree(cat, store, old, states, events);
    assert(states[5] == s5 && states[8] == s8 && s8.mode == a::Mode::Open);
    assert(s8.views[2u64] == old && s8.views[3u64] == new && view_agrees(cat, store, s8.views[3u64]));
    assert forall|post: a::State| !#[trigger] a::step(s5, a::Event::PublishApply {
        op:2, new_view:bad, swap_stage:false, uncertain_reply:true }, post, edges)
    by { lemma_publish_apply_rejects_wrong_coins(cat, store, s5, 2, bad, false, true, post); }
}
}
