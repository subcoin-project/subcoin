use vstd::prelude::*;

verus! {

pub const PIN_TTL_MS: u64 = 5_000;
pub const MAX_READS: usize = 32;

#[derive(Clone, Copy)]
pub struct ReadView { pub tip: u64, pub coins: u64 }

#[derive(Clone, Copy)]
pub struct PendingRead {
    pub boot: u64,
    pub id: u64,
    pub generation: u64,
    pub key: u64,
    pub start_ms: u64,
}

#[derive(Clone, Copy)]
pub struct PinnedSlot { pub read: PendingRead, pub view: ReadView }

#[derive(Clone, Copy)]
pub struct ReadReply {
    pub boot: u64,
    pub id: u64,
    pub generation: u64,
    pub key: u64,
    pub view: ReadView,
}

#[derive(Clone, Copy)]
pub struct ReadAnswer {
    pub read: PendingRead,
    pub pinned_view: ReadView,
    pub current_gen: u64,
    pub current_view: ReadView,
}

#[derive(Clone, Copy)]
pub enum ReadErr { Corrupt, Fenced, Busy, Overflow, Expired, Stale, Conflict, NotFound }

pub struct ReaderTable {
    pub boot: u64,
    pub fenced: bool,
    pub current_gen: u64,
    pub current_view: ReadView,
    pub next_id: u64,
    pub pending: Vec<PinnedSlot>,
    pub hist: Ghost<Map<u64, ReadView>>,
}

pub open spec fn hist_extends(old_h: Map<u64, ReadView>, new_h: Map<u64, ReadView>) -> bool {
    forall|g: u64| #[trigger] old_h.dom().contains(g) ==> new_h.dom().contains(g) && new_h[g] == old_h[g]
}

pub open spec fn apply_appends(st: ReaderTable, appends: Seq<ReadView>) -> ReaderTable
    decreases appends.len(),
{
    if appends.len() == 0 {
        st
    } else {
        let prev = apply_appends(st, appends.drop_last());
        let g = (prev.current_gen + 1) as u64;
        let v = appends.last();
        ReaderTable {
            boot: prev.boot, fenced: prev.fenced, current_gen: g, current_view: v,
            next_id: prev.next_id, pending: prev.pending, hist: Ghost(prev.hist@.insert(g, v)),
        }
    }
}

impl ReaderTable {
    pub open spec fn wf(&self) -> bool {
        &&& self.boot >= 1u64 && self.current_gen >= 1u64 && self.next_id >= 1u64
        &&& self.pending@.len() <= MAX_READS
        &&& (forall|g: u64| #[trigger] self.hist@.dom().contains(g) <==> (1u64 <= g && g <= self.current_gen))
        &&& self.hist@[self.current_gen] == self.current_view
        &&& (forall|i: int| 0 <= i < self.pending@.len() ==> {
            let s = #[trigger] self.pending@[i];
            1u64 <= s.read.boot && s.read.boot <= self.boot
            && 1u64 <= s.read.id && s.read.id < self.next_id
            && 1u64 <= s.read.generation && s.read.generation <= self.current_gen
            && self.hist@.dom().contains(s.read.generation)
            && s.view == self.hist@[s.read.generation]
        })
        &&& (forall|i: int, j: int|
            0 <= i < self.pending@.len() && 0 <= j < self.pending@.len() && i != j ==>
            #[trigger] self.pending@[i].read.id != #[trigger] self.pending@[j].read.id)
    }

    pub open spec fn has_id(&self, id: u64) -> bool {
        exists|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id
    }

    pub open spec fn slot_of(&self, id: u64) -> PinnedSlot recommends self.has_id(id) {
        let i = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
        self.pending@[i]
    }

    pub open spec fn pinned_views(&self) -> Map<u64, ReadView> {
        Map::new(self.pending@.map(|_i: int, slot:PinnedSlot| slot.read.id).to_set(), |id: u64| self.slot_of(id).view)
    }

    proof fn domain(&self,id:u64)
        ensures self.pinned_views().dom().contains(id) <==> self.has_id(id),
    {
        let ids=self.pending@.map(|_i: int, slot:PinnedSlot| slot.read.id);
        assert(ids.to_set().contains(id) <==> ids.contains(id));
        if ids.contains(id) {
            let k=choose|i:int| 0<=i<ids.len() && ids[i]==id;
            assert(self.pending@[k].read.id==id);
        }
        if self.has_id(id) {
            let k=choose|i:int| 0<=i<self.pending@.len() && #[trigger] self.pending@[i].read.id==id;
            assert(ids[k]==id);
        }
    }

    pub open spec fn is_pinned_gen(&self, g: u64) -> bool {
        exists|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.generation == g
    }

    proof fn lemma_slot_unique(&self, idx: int)
        requires self.wf(), 0 <= idx < self.pending@.len(),
        ensures
            self.has_id(self.pending@[idx].read.id),
            self.slot_of(self.pending@[idx].read.id) == self.pending@[idx],
    {
        let id = self.pending@[idx].read.id;
        let j = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
        assert(self.pending@[j].read.id == self.pending@[idx].read.id);
    }

    proof fn lemma_same_pending_views(&self, other: ReaderTable)
        requires self.wf(), other.wf(), self.pending@ == other.pending@,
        ensures self.pinned_views() =~= other.pinned_views(),
    {
        assert forall|id: u64| #[trigger] self.pinned_views().dom().contains(id) implies
            self.pinned_views()[id] == other.pinned_views()[id] by {
            let k = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
            self.lemma_slot_unique(k);
            other.lemma_slot_unique(k);
        };
    }

    proof fn lemma_begin_post(&self, old_st: ReaderTable, read: PendingRead)
        requires
            old_st.wf(), !old_st.fenced, old_st.pending@.len() < MAX_READS, old_st.next_id < u64::MAX,
            read == (PendingRead { boot: old_st.boot, id: old_st.next_id, generation: old_st.current_gen, key: read.key, start_ms: read.start_ms }),
            self.boot == old_st.boot, self.fenced == old_st.fenced,
            self.current_gen == old_st.current_gen, self.current_view == old_st.current_view,
            self.next_id == old_st.next_id + 1, self.hist@ == old_st.hist@,
            self.pending@ == old_st.pending@.push(PinnedSlot { read, view: old_st.current_view }),
        ensures
            self.wf(), !old_st.has_id(read.id), self.has_id(read.id),
            self.slot_of(read.id) == (PinnedSlot { read, view: self.hist@[read.generation] }),
            self.pinned_views() =~= old_st.pinned_views().insert(read.id, self.hist@[read.generation]),
    {
        let n = old_st.pending@.len();
        assert(self.wf());
        self.lemma_slot_unique(n as int);
        let tgt = old_st.pinned_views().insert(read.id, self.hist@[read.generation]);
        assert forall|id: u64| self.pinned_views().dom().contains(id) <==> tgt.dom().contains(id) by {
            self.domain(id); old_st.domain(id);
            if self.has_id(id) && id != read.id {
                let k = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
                assert(k < n && old_st.pending@[k].read.id == id);
            }
            if old_st.has_id(id) {
                let k = choose|i: int| 0 <= i < old_st.pending@.len() && #[trigger] old_st.pending@[i].read.id == id;
                assert(self.pending@[k].read.id == id);
            }
        };
        assert forall|id: u64| #[trigger] self.pinned_views().dom().contains(id) implies self.pinned_views()[id] == tgt[id] by {
            self.domain(id); old_st.domain(id);
            if id != read.id {
                let k = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
                self.lemma_slot_unique(k);
                old_st.lemma_slot_unique(k);
            }
        };
    }

    proof fn lemma_remove_post(&self, old_st: ReaderTable, idx: int)
        requires
            old_st.wf(), 0 <= idx < old_st.pending@.len(),
            self.boot == old_st.boot, self.fenced == old_st.fenced,
            self.current_gen == old_st.current_gen, self.current_view == old_st.current_view,
            self.next_id == old_st.next_id, self.hist@ == old_st.hist@,
            self.pending@ == old_st.pending@.remove(idx),
        ensures
            self.wf(),
            !self.has_id(old_st.pending@[idx].read.id),
            self.pinned_views() =~= old_st.pinned_views().remove(old_st.pending@[idx].read.id),
    {
        let rem_id = old_st.pending@[idx].read.id;
        assert forall|i: int| 0 <= i < self.pending@.len() implies {
            let s = #[trigger] self.pending@[i];
            1u64 <= s.read.boot && s.read.boot <= self.boot
            && 1u64 <= s.read.id && s.read.id < self.next_id
            && 1u64 <= s.read.generation && s.read.generation <= self.current_gen
            && self.hist@.dom().contains(s.read.generation) && s.view == self.hist@[s.read.generation]
        } by { let oi = if i < idx { i } else { i + 1 }; assert(self.pending@[i] == old_st.pending@[oi]); };
        assert forall|i: int, j: int| 0 <= i < self.pending@.len() && 0 <= j < self.pending@.len() && i != j implies
            #[trigger] self.pending@[i].read.id != #[trigger] self.pending@[j].read.id by {
            let oi = if i < idx { i } else { i + 1 };
            let oj = if j < idx { j } else { j + 1 };
            assert(oi != oj && self.pending@[i] == old_st.pending@[oi] && self.pending@[j] == old_st.pending@[oj]);
        };
        assert(!self.has_id(rem_id)) by {
            if self.has_id(rem_id) {
                let k = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == rem_id;
                let ok = if k < idx { k } else { k + 1 };
                assert(ok != idx && old_st.pending@[ok].read.id == rem_id);
            }
        };
        let tgt = old_st.pinned_views().remove(rem_id);
        assert forall|id: u64| self.pinned_views().dom().contains(id) <==> tgt.dom().contains(id) by {
            self.domain(id); old_st.domain(id);
            if self.has_id(id) {
                let k = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
                let ok = if k < idx { k } else { k + 1 };
                assert(old_st.pending@[ok].read.id == id);
            }
            if old_st.has_id(id) && id != rem_id {
                let ok = choose|i: int| 0 <= i < old_st.pending@.len() && #[trigger] old_st.pending@[i].read.id == id;
                let k = if ok < idx { ok } else { ok - 1 };
                assert(ok != idx && self.pending@[k].read.id == id);
            }
        };
        assert forall|id: u64| #[trigger] self.pinned_views().dom().contains(id) implies self.pinned_views()[id] == tgt[id] by {
            self.domain(id); old_st.domain(id);
            let k = choose|i: int| 0 <= i < self.pending@.len() && #[trigger] self.pending@[i].read.id == id;
            let ok = if k < idx { k } else { k + 1 };
            assert(self.pending@[k] == old_st.pending@[ok]);
            self.lemma_slot_unique(k);
            old_st.lemma_slot_unique(ok);
        };
    }

    pub fn new(boot: u64, initial_view: ReadView) -> (res: Result<Self, ReadErr>)
        ensures
            boot == 0 ==> res == Err::<Self, ReadErr>(ReadErr::Corrupt),
            boot != 0 ==> match res {
                Ok(t) => t.wf() && t.boot == boot && !t.fenced && t.current_gen == 1
                    && t.current_view == initial_view && t.next_id == 1
                    && t.pending@.len() == 0 && t.pinned_views() =~= Map::empty(),
                Err(_) => false,
            },
    {
        if boot == 0 { return Err(ReadErr::Corrupt); }
        Ok(ReaderTable {
            boot, fenced: false, current_gen: 1, current_view: initial_view,
            next_id: 1, pending: Vec::new(), hist: Ghost(Map::empty().insert(1u64, initial_view)),
        })
    }

    pub fn append(&mut self, view: ReadView) -> (res: Result<u64, ReadErr>)
        requires old(self).wf(),
        ensures
            final(self).wf(), final(self).boot == old(self).boot, final(self).fenced == old(self).fenced,
            final(self).next_id == old(self).next_id, final(self).pending@ == old(self).pending@,
            hist_extends(old(self).hist@, final(self).hist@),
            final(self).pinned_views() =~= old(self).pinned_views(),
            old(self).current_gen == u64::MAX ==> res == Err::<u64, ReadErr>(ReadErr::Overflow) && *final(self) == *old(self),
            old(self).current_gen < u64::MAX ==> res == Ok::<u64, ReadErr>(final(self).current_gen)
                && final(self).current_gen == old(self).current_gen + 1
                && final(self).current_view == view && final(self).hist@[final(self).current_gen] == view,
    {
        if self.current_gen == u64::MAX { return Err(ReadErr::Overflow); }
        let ghost old_st = *self;
        let next_gen = self.current_gen + 1;
        self.current_gen = next_gen;
        self.current_view = view;
        self.hist = Ghost(self.hist@.insert(next_gen, view));
        proof { self.lemma_same_pending_views(old_st); }
        Ok(next_gen)
    }

    pub fn fence(&mut self)
        requires old(self).wf(),
        ensures
            final(self).wf(), final(self).fenced, final(self).boot == old(self).boot,
            final(self).current_gen == old(self).current_gen, final(self).current_view == old(self).current_view,
            final(self).next_id == old(self).next_id, final(self).pending@ == old(self).pending@,
            final(self).hist@ == old(self).hist@, final(self).pinned_views() =~= old(self).pinned_views(),
    {
        let ghost old_st = *self;
        self.fenced = true;
        proof { self.lemma_same_pending_views(old_st); }
    }

    pub fn reboot(&mut self) -> (res: Result<u64, ReadErr>)
        requires old(self).wf(),
        ensures
            final(self).wf(), final(self).current_gen == old(self).current_gen,
            final(self).current_view == old(self).current_view, final(self).next_id == old(self).next_id,
            final(self).hist@ == old(self).hist@,
            old(self).boot == u64::MAX ==> res == Err::<u64, ReadErr>(ReadErr::Overflow) && *final(self) == *old(self),
            old(self).boot < u64::MAX ==> res == Ok::<u64, ReadErr>(final(self).boot)
                && final(self).boot == old(self).boot + 1 && !final(self).fenced
                && final(self).pending@.len() == 0 && final(self).pinned_views() =~= Map::empty(),
    {
        if self.boot == u64::MAX { return Err(ReadErr::Overflow); }
        self.boot = self.boot + 1;
        self.fenced = false;
        self.pending.clear();
        Ok(self.boot)
    }

    pub fn begin(&mut self, key: u64, start_ms: u64) -> (res: Result<PendingRead, ReadErr>)
        requires old(self).wf(),
        ensures
            final(self).wf(), final(self).boot == old(self).boot, final(self).fenced == old(self).fenced,
            final(self).current_gen == old(self).current_gen, final(self).current_view == old(self).current_view,
            final(self).hist@ == old(self).hist@,
            old(self).fenced ==> res == Err::<PendingRead, ReadErr>(ReadErr::Fenced) && *final(self) == *old(self),
            !old(self).fenced && old(self).pending@.len() >= MAX_READS
                ==> res == Err::<PendingRead, ReadErr>(ReadErr::Busy) && *final(self) == *old(self),
            !old(self).fenced && old(self).pending@.len() < MAX_READS && old(self).next_id == u64::MAX
                ==> res == Err::<PendingRead, ReadErr>(ReadErr::Overflow) && *final(self) == *old(self),
            !old(self).fenced && old(self).pending@.len() < MAX_READS && old(self).next_id < u64::MAX ==> match res {
                Ok(r) => r == (PendingRead { boot: old(self).boot, id: old(self).next_id, generation: old(self).current_gen, key, start_ms })
                    && !old(self).has_id(r.id) && final(self).has_id(r.id)
                    && final(self).slot_of(r.id) == (PinnedSlot { read: r, view: final(self).hist@[r.generation] })
                    && final(self).next_id == old(self).next_id + 1
                    && final(self).pinned_views() =~= old(self).pinned_views().insert(r.id, final(self).hist@[r.generation]),
                Err(_) => false,
            },
    {
        if self.fenced { return Err(ReadErr::Fenced); }
        if self.pending.len() >= MAX_READS { return Err(ReadErr::Busy); }
        if self.next_id == u64::MAX { return Err(ReadErr::Overflow); }
        let ghost old_st = *self;
        let id = self.next_id;
        self.next_id = id + 1;
        let read = PendingRead { boot: self.boot, id, generation: self.current_gen, key, start_ms };
        self.pending.push(PinnedSlot { read, view: self.current_view });
        proof { self.lemma_begin_post(old_st, read); }
        Ok(read)
    }

    pub fn answer(&mut self, reply: ReadReply, now_ms: u64) -> (res: Result<ReadAnswer, ReadErr>)
        requires old(self).wf(),
        ensures
            final(self).wf(), final(self).boot == old(self).boot, final(self).fenced == old(self).fenced,
            final(self).current_gen == old(self).current_gen, final(self).current_view == old(self).current_view,
            final(self).next_id == old(self).next_id, final(self).hist@ == old(self).hist@,
            old(self).fenced ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Fenced) && *final(self) == *old(self),
            !old(self).fenced && (reply.boot == 0 || reply.id == 0 || reply.generation == 0)
                ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Corrupt) && *final(self) == *old(self),
            !old(self).fenced && reply.boot != 0 && reply.id != 0 && reply.generation != 0 && reply.boot != old(self).boot
                ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Stale) && *final(self) == *old(self),
            !old(self).fenced && reply.boot == old(self).boot && reply.id != 0 && reply.generation != 0 && !old(self).has_id(reply.id)
                ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::NotFound) && *final(self) == *old(self),
            (!old(self).fenced && reply.boot == old(self).boot && reply.id != 0 && reply.generation != 0 && old(self).has_id(reply.id)) ==> {
                let s = old(self).slot_of(reply.id);
                let live = s.read.boot == old(self).boot && now_ms >= s.read.start_ms
                    && (now_ms as int) < (s.read.start_ms as int) + (PIN_TTL_MS as int);
                &&& (s.read.boot != old(self).boot ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Stale) && *final(self) == *old(self))
                &&& (s.read.boot == old(self).boot && now_ms < s.read.start_ms ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Corrupt) && *final(self) == *old(self))
                &&& (s.read.boot == old(self).boot && now_ms >= s.read.start_ms && (now_ms as int) >= (s.read.start_ms as int) + (PIN_TTL_MS as int)
                    ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Expired) && !final(self).has_id(reply.id)
                        && final(self).pinned_views() =~= old(self).pinned_views().remove(reply.id))
                &&& (live && reply.key != s.read.key ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Conflict) && *final(self) == *old(self))
                &&& (live && reply.key == s.read.key && (reply.generation != s.read.generation || reply.view != old(self).hist@[s.read.generation])
                    ==> res == Err::<ReadAnswer, ReadErr>(ReadErr::Stale) && *final(self) == *old(self))
                &&& (live && reply.key == s.read.key && reply.generation == s.read.generation && reply.view == old(self).hist@[s.read.generation]
                    ==> res == Ok::<ReadAnswer, ReadErr>(ReadAnswer {
                            read: s.read, pinned_view: old(self).hist@[s.read.generation],
                            current_gen: final(self).current_gen, current_view: final(self).hist@[final(self).current_gen],
                        }) && !final(self).has_id(reply.id) && final(self).pinned_views() =~= old(self).pinned_views().remove(reply.id))
            },
            match res {
                Ok(ans) => !old(self).fenced && old(self).has_id(reply.id) && !final(self).has_id(reply.id)
                    && ans.read == old(self).slot_of(reply.id).read && ans.read.boot == final(self).boot && reply.boot == final(self).boot
                    && reply.key == ans.read.key && reply.generation == ans.read.generation
                    && ans.read.generation <= ans.current_gen && ans.current_gen == final(self).current_gen
                    && ans.pinned_view == final(self).hist@[ans.read.generation] && reply.view == ans.pinned_view
                    && ans.current_view == final(self).hist@[ans.current_gen]
                    && (ans.read.generation == ans.current_gen ==> ans.pinned_view == ans.current_view)
                    && ans.read.start_ms <= now_ms && (now_ms as int) < (ans.read.start_ms as int) + (PIN_TTL_MS as int)
                    && final(self).pinned_views() =~= old(self).pinned_views().remove(reply.id),
                Err(_) => true,
            },
    {
        if self.fenced { return Err(ReadErr::Fenced); }
        if reply.boot == 0 || reply.id == 0 || reply.generation == 0 { return Err(ReadErr::Corrupt); }
        if reply.boot != self.boot { return Err(ReadErr::Stale); }
        let ghost old_st = *self;
        let len = self.pending.len();
        let mut idx: usize = 0;
        while idx < len && self.pending[idx].read.id != reply.id
            invariant
                self.wf(), len == self.pending@.len(), 0 <= idx <= len,
                forall|j: int| 0 <= j < idx ==> #[trigger] self.pending@[j].read.id != reply.id,
            decreases len - idx,
        {
            idx = idx + 1;
        }
        if idx == len { return Err(ReadErr::NotFound); }
        let slot = self.pending[idx];
        proof {
            assert(self.pending@[idx as int].read.id == reply.id);
            self.lemma_slot_unique(idx as int);
            assert(self.has_id(reply.id));
        }
        if slot.read.boot != self.boot { return Err(ReadErr::Stale); }
        if now_ms < slot.read.start_ms { return Err(ReadErr::Corrupt); }
        if now_ms - slot.read.start_ms >= PIN_TTL_MS {
            self.pending.remove(idx);
            proof { self.lemma_remove_post(old_st, idx as int); }
            return Err(ReadErr::Expired);
        }
        if reply.key != slot.read.key { return Err(ReadErr::Conflict); }
        if reply.generation != slot.read.generation || self.current_gen < slot.read.generation { return Err(ReadErr::Stale); }
        if reply.view.tip != slot.view.tip || reply.view.coins != slot.view.coins { return Err(ReadErr::Stale); }
        self.pending.remove(idx);
        proof {
            assert(reply.view == slot.view);
            self.lemma_remove_post(old_st, idx as int);
        }
        Ok(ReadAnswer { read: slot.read, pinned_view: slot.view, current_gen: self.current_gen, current_view: self.current_view })
    }
}

pub proof fn lemma_append_seq(st: ReaderTable, appends: Seq<ReadView>)
    requires st.wf(), st.current_gen as int + appends.len() <= u64::MAX as int,
    ensures
        apply_appends(st, appends).wf(),
        apply_appends(st, appends).boot == st.boot,
        apply_appends(st, appends).fenced == st.fenced,
        apply_appends(st, appends).next_id == st.next_id,
        apply_appends(st, appends).pending@ == st.pending@,
        apply_appends(st, appends).current_gen as int == st.current_gen as int + appends.len(),
        hist_extends(st.hist@, apply_appends(st, appends).hist@),
        apply_appends(st, appends).pinned_views() =~= st.pinned_views(),
        appends.len() > 0 ==> apply_appends(st, appends).current_view == appends.last(),
    decreases appends.len(),
{
    if appends.len() > 0 {
        let prefix = appends.drop_last();
        lemma_append_seq(st, prefix);
        let prev = apply_appends(st, prefix);
        let next = apply_appends(st, appends);
        assert(forall|g: u64| #[trigger] prev.hist@.dom().contains(g) ==> g != next.current_gen);
        next.lemma_same_pending_views(prev);
    }
}

pub proof fn lemma_pinned_view_conserved(st: ReaderTable, id: u64, appends: Seq<ReadView>)
    requires st.wf(), st.has_id(id), st.current_gen as int + appends.len() <= u64::MAX as int,
    ensures
        apply_appends(st, appends).has_id(id),
        apply_appends(st, appends).slot_of(id) == st.slot_of(id),
        apply_appends(st, appends).hist@[st.slot_of(id).read.generation] == st.hist@[st.slot_of(id).read.generation],
        apply_appends(st, appends).pinned_views()[id] == st.hist@[st.slot_of(id).read.generation],
        apply_appends(st, appends).is_pinned_gen(st.slot_of(id).read.generation),
{
    lemma_append_seq(st, appends);
    let after = apply_appends(st, appends);
    let k = choose|i: int| 0 <= i < st.pending@.len() && #[trigger] st.pending@[i].read.id == id;
    st.lemma_slot_unique(k);
    after.lemma_slot_unique(k);
    st.domain(id);after.domain(id);
}

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_append_answer_validates_pinned_vs_current_and_consumes_id() {
        let v1 = ReadView { tip: 10, coins: 100 };
        let v2 = ReadView { tip: 20, coins: 200 };
        assert!(matches!(ReaderTable::new(0, v1), Err(ReadErr::Corrupt)));
        let Ok(mut t) = ReaderTable::new(1, v1) else { panic!("new") };
        let Ok(r) = t.begin(7, 1_000) else { panic!("begin") };
        let Ok(g2) = t.append(v2) else { panic!("append") };
        assert_eq!(g2, 2);
        let rep = ReadReply { boot: r.boot, id: r.id, generation: r.generation, key: r.key, view: v1 };
        assert!(matches!(t.answer(ReadReply { view: v2, ..rep }, 1_100), Err(ReadErr::Stale)));
        assert!(matches!(t.answer(ReadReply { generation: 2, view: v2, ..rep }, 1_100), Err(ReadErr::Stale)));
        assert!(matches!(t.answer(ReadReply { key: 8, ..rep }, 1_100), Err(ReadErr::Conflict)));
        let Ok(ans) = t.answer(rep, 5_999) else { panic!("answer") };
        assert_eq!((ans.read.generation, ans.pinned_view.tip, ans.pinned_view.coins), (1, 10, 100));
        assert_eq!((ans.current_gen, ans.current_view.tip, ans.current_view.coins), (2, 20, 200));
        assert!(matches!(t.answer(rep, 5_999), Err(ReadErr::NotFound)));
    }

    #[test]
    fn ttl_clock_regression_fence_boot_and_capacity() {
        let v1 = ReadView { tip: 1, coins: 11 };
        let Ok(mut t) = ReaderTable::new(1, v1) else { panic!("new") };
        let Ok(r1) = t.begin(3, u64::MAX - 5_000) else { panic!("r1") };
        let rep1 = ReadReply { boot: r1.boot, id: r1.id, generation: r1.generation, key: r1.key, view: v1 };
        assert!(matches!(t.answer(rep1, u64::MAX - 5_001), Err(ReadErr::Corrupt)));
        assert!(matches!(t.answer(ReadReply { generation: 99, ..rep1 }, u64::MAX), Err(ReadErr::Expired)));
        assert!(matches!(t.answer(rep1, u64::MAX - 4_999), Err(ReadErr::NotFound)));
        let Ok(r2) = t.begin(4, u64::MAX - 4_999) else { panic!("r2") };
        let rep2 = ReadReply { boot: r2.boot, id: r2.id, generation: r2.generation, key: r2.key, view: v1 };
        assert!(matches!(t.answer(rep2, u64::MAX), Ok(_)));
        let Ok(r3) = t.begin(5, 100) else { panic!("r3") };
        let rep3 = ReadReply { boot: r3.boot, id: r3.id, generation: r3.generation, key: r3.key, view: v1 };
        t.fence();
        assert!(matches!(t.begin(6, 100), Err(ReadErr::Fenced)));
        assert!(matches!(t.answer(rep3, 100), Err(ReadErr::Fenced)));
        let Ok(b2) = t.reboot() else { panic!("reboot") };
        assert_eq!(b2, 2);
        assert!(matches!(t.answer(rep3, 100), Err(ReadErr::Stale)));
        for i in 0..MAX_READS { assert!(matches!(t.begin(i as u64, 10), Ok(_))); }
        assert!(matches!(t.begin(99, 10), Err(ReadErr::Busy)));
    }
}
