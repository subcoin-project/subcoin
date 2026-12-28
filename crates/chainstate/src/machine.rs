use crate::{
    Block, Fault, Tip,
    branch::{self, Link, Status},
    durable::{self, DurableAction, Phase},
    effect::{
        Cancellation, Effect, Event, Permit, Receipt, Reply, ResultKind, Stage, Step, Ticket, Write,
    },
    query::{self, Query, QueryPlan},
    recover::{Journal, Kind, Outcome, Recovery, Request},
    transition::{self, Plan},
    validation::{Cursor, Jobs, Next},
};
use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};
use subcoin_consensus::{Coin, Context, Crypto, Hash, Input, OutPoint, RulesId, View, ViewId};

type Coins = BTreeMap<OutPoint, Coin>;

const RULES: RulesId = RulesId::RegtestV31Plain;
const MAX_BLOCKS: usize = 256;

fn increment(n: u64) -> Result<u64, Fault> {
    n.checked_add(1).ok_or(Fault::Overflow)
}

struct Flight {
    seed: Option<Box<Cursor>>,
    ticket: Ticket,
    phase: Phase,
    plan: Option<(Plan, Hash)>,
    cursor: usize,
}

fn tip_key(Tip { hash, height, work }: Tip) -> durable::TipKey {
    durable::TipKey { hash, height, work }
}

fn op_kind(kind: Kind) -> durable::OpKind {
    match kind {
        Kind::Apply => durable::OpKind::Apply,
        Kind::Catalog => durable::OpKind::Catalog,
        Kind::Stage => durable::OpKind::Stage,
        Kind::Prune => durable::OpKind::Prune,
        Kind::Cancel => durable::OpKind::Cancel,
    }
}

fn request_key(r: Request) -> durable::RequestKey {
    let Request {
        sequence,
        digest,
        generation,
        base,
        kind,
    } = r;
    durable::RequestKey {
        sequence,
        digest,
        generation,
        base: tip_key(base),
        kind: op_kind(kind),
    }
}

fn ticket_key(t: Ticket) -> durable::TicketKey {
    let Ticket {
        boot,
        dispatch,
        request,
    } = t;
    durable::TicketKey {
        boot,
        dispatch,
        request: request_key(request),
    }
}

pub struct State {
    boot: u64,
    serial: u64,
    generation: u64,
    tip: Tip,
    index: BTreeMap<Hash, Link>,
    blocks: BTreeMap<Hash, Block>,
    coins: Coins,
    jobs: Jobs,
    flight: Option<Flight>,
    journal: Journal,
    fenced: bool,
    without_undo: bool,
}

impl State {
    /// For a new store only. The driver must assign a fresh nonzero incarnation.
    pub fn genesis(boot: u64) -> Result<Self, Fault> {
        if boot == 0 {
            return Err(Fault::Corrupt);
        }
        let tip = Tip {
            hash: Context::genesis().tip(),
            height: 0,
            work: crate::GENESIS_WORK,
        };
        let root = Link {
            tip,
            parent: None,
            block_work: tip.work,
            status: Status::Valid,
        };
        Ok(Self {
            boot,
            serial: 0,
            generation: 1,
            tip,
            index: BTreeMap::from([(tip.hash, root)]),
            blocks: BTreeMap::new(),
            coins: BTreeMap::new(),
            jobs: Jobs::default(),
            flight: None,
            journal: Journal::default(),
            fenced: false,
            without_undo: false,
        })
    }

    /// Use retained bodies for reorganizations when disconnect data is unavailable.
    pub fn without_undo(&mut self) -> Result<(), Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if self.flight.is_some() {
            return Err(Fault::Busy);
        }
        self.jobs = Jobs::default();
        self.without_undo = true;
        Ok(())
    }
    pub fn tip(&self) -> Tip {
        self.tip
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn fenced(&self) -> bool {
        self.fenced
    }
    pub fn resolve(&self, sequence: u64, digest: Hash) -> Result<Recovery, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        self.journal
            .resolve(sequence, digest, self.generation, self.tip)
    }
    fn serial(&mut self) -> Result<u64, Fault> {
        self.serial = increment(self.serial)?;
        Ok(self.serial)
    }

    pub fn plan_query(&mut self, q: Query) -> Result<QueryPlan, Fault> {
        if self.fenced
            || self
                .flight
                .as_ref()
                .is_some_and(|f| f.phase == Phase::Cancelling)
        {
            return Err(Fault::Fenced);
        }
        let id = self.serial()?;
        query::plan_query(self.boot, id, self.generation, self.tip, q)
    }
    fn view(&self, parent: Hash) -> ViewId {
        ViewId {
            rules: RULES,
            generation: self.generation,
            active: self.tip.hash,
            parent,
            snapshot: self.generation,
        }
    }
    fn live(&self, id: u64) -> Result<ViewId, Fault> {
        let view = self.jobs.view(id).ok_or(Fault::Stale)?;
        Ok(self.view(view.parent))
    }

    pub fn step(&mut self, crypto: &impl Crypto, event: Event) -> Effect {
        if self.fenced {
            return Effect::Reply(Reply::Failed(Fault::Fenced));
        }
        let res = match event {
            Event::Durable(receipt) => self.complete(crypto, receipt),
            Event::Uncertain(t) if self.flight.as_ref().is_some_and(|x| x.ticket == t) => {
                Ok(self.fence(t.request))
            }
            Event::Uncertain(_) => Ok(Effect::Idle),
            Event::CancelJob(id) => {
                self.jobs.cancel(id);
                Ok(Effect::Idle)
            }
            _ if self.flight.is_some() => Err(Fault::Busy),
            ev => self.validate(crypto, ev),
        };
        res.unwrap_or_else(|e| Effect::Reply(Reply::Failed(e)))
    }

    fn fence(&mut self, request: Request) -> Effect {
        self.fenced = true;
        self.jobs = Jobs::default();
        Effect::Reconcile(request)
    }

    fn validate(&mut self, crypto: &impl Crypto, event: Event) -> Result<Effect, Fault> {
        let next = match event {
            Event::Submit { bytes, now } => {
                if bytes.len() > 4096 {
                    return Err(Fault::Unsupported);
                }
                let Some(raw) = bytes.get(4..36) else {
                    return Ok(Effect::Reply(Reply::Reject("bad-header-length")));
                };
                let parent = Hash::try_from(raw).map_err(|_| Fault::Corrupt)?;
                let context = if parent == Context::genesis().tip() {
                    Context::genesis()
                } else if let Some(b) = self.blocks.get(&parent) {
                    b.context.clone()
                } else {
                    return Ok(Effect::Reply(Reply::Defer("prev-blk-not-found")));
                };
                let path = branch::route(&self.index, self.tip.hash, parent)?;
                let view = View {
                    id: self.view(parent),
                    context,
                    now,
                };
                let job = self.serial()?;
                self.jobs.start(
                    crypto,
                    view,
                    Input {
                        bytes,
                        boot: self.boot,
                        job,
                    },
                    path,
                    self.without_undo,
                )?
            }
            Event::Done(c) => {
                let live = self.live(c.id())?;
                self.jobs.done(*c, live, &self.blocks)?
            }
            Event::Read(r) => {
                let live = self.live(r.request.job)?;
                self.jobs.read(crypto, r, live, &self.blocks, &self.coins)?
            }
            _ => return Err(Fault::Stale),
        };
        Ok(match next {
            Next::Validate(v) => Effect::Validate(v),
            Next::Read(p) => Effect::Read(Box::new(p)),
            Next::Reject(s) => Effect::Reply(Reply::Reject(s)),
            Next::Defer(s) => Effect::Reply(Reply::Defer(s)),
            Next::Unsupported(s) => Effect::Reply(Reply::Unsupported(s)),
            Next::Accepted {
                result,
                bytes,
                seed,
            } => {
                let parent = result.need().view.parent;
                if result.need().view != self.view(parent)
                    || result.need().boot != self.boot
                    || result.need().digest != crypto.sha256d(&bytes)
                {
                    return Err(Fault::Stale);
                }
                let link = self.index.get(&parent).ok_or(Fault::Corrupt)?;
                let context = result.context().clone();
                let tip = Tip {
                    hash: context.tip(),
                    height: context.height(),
                    work: branch::add_work(link.tip.work, result.work())?,
                };
                if self.index.contains_key(&tip.hash) {
                    return Ok(Effect::Idle);
                }
                if self.index.len() >= MAX_BLOCKS {
                    return Err(Fault::Busy);
                }
                let block = Block {
                    tip,
                    parent,
                    context,
                    bytes,
                    changes: result.changes().to_vec(),
                };
                let cursor = seed.as_deref().or(self.jobs.cursor.as_deref());
                let prefix = if self.without_undo && parent != self.tip.hash {
                    Some(
                        cursor
                            .and_then(|c| c.steps.as_deref())
                            .ok_or(Fault::Corrupt)?,
                    )
                } else {
                    None
                };
                let plan = self.propose(block, prefix)?;
                let catalog = matches!(plan, Plan::Catalog(_));
                let next = self.reserve(crypto, plan)?;
                if catalog {
                    self.flight.as_mut().ok_or(Fault::Corrupt)?.seed = seed;
                }
                next
            }
        })
    }

    fn propose(&self, block: Block, prefix: Option<&[Step]>) -> Result<Plan, Fault> {
        transition::plan(
            &self.index,
            &self.blocks,
            self.tip,
            &self.coins,
            block,
            prefix,
        )
    }

    fn reserve(&mut self, crypto: &impl Crypto, mut plan: Plan) -> Result<Effect, Fault> {
        let sequence = increment(self.journal.sequence)?;
        increment(self.generation)?;
        if let Plan::Apply(a) = &mut plan
            && transition::needs_stage(a)
        {
            a.staged = Some(sequence);
        }
        let root = plan.commitment(crypto);
        self.issue(crypto, plan, root, 0)
    }

    fn issue(
        &mut self,
        crypto: &impl Crypto,
        plan: Plan,
        root: Hash,
        cursor: usize,
    ) -> Result<Effect, Fault> {
        let sequence = increment(self.journal.sequence)?;
        let request = plan.request(crypto, root, self.tip, self.generation, sequence, cursor)?;
        let ticket = Ticket {
            boot: self.boot,
            dispatch: self.serial()?,
            request,
        };
        self.jobs.clear();
        self.flight = Some(Flight {
            seed: None,
            ticket,
            plan: Some((plan, root)),
            cursor,
            phase: Phase::Reserving,
        });
        Ok(Effect::Persist(Box::new(Write::Reserve(Permit {
            ticket,
            payload: (),
        }))))
    }

    fn cancel(&mut self, request: Request) -> Result<Effect, Fault> {
        let ticket = Ticket {
            boot: self.boot,
            dispatch: self.serial()?,
            request,
        };
        let payload = Cancellation {
            generation: self.generation,
            tip: self.tip,
        };
        self.flight = Some(Flight {
            seed: None,
            ticket,
            plan: None,
            cursor: 0,
            phase: Phase::Cancelling,
        });
        Ok(Effect::Persist(Box::new(Write::Cancel(Permit {
            ticket,
            payload,
        }))))
    }

    fn complete(&mut self, crypto: &impl Crypto, receipt: Receipt) -> Result<Effect, Fault> {
        let Receipt { ticket, result } = receipt;
        let active = self.flight.as_ref();
        let terminal;
        let action = durable::classify(&durable::DurableGuard {
            boot: self.boot,
            generation: self.generation,
            tip: tip_key(self.tip),
            journal_sequence: self.journal.sequence,
            flight: active.map(|f| (f.phase, ticket_key(f.ticket))),
            target: active
                .and_then(|f| f.plan.as_ref())
                .map(|(plan, _)| tip_key(plan.block().tip)),
            ticket: ticket_key(ticket),
            result: match &result {
                ResultKind::Reserved => durable::ReceiptResult::Reserved,
                ResultKind::RolledBack => durable::ReceiptResult::RolledBack,
                ResultKind::Terminal(o) => {
                    let Outcome {
                        request,
                        kind,
                        generation,
                        tip,
                    } = **o;
                    terminal = durable::OutcomeKey {
                        request: request_key(request),
                        kind: op_kind(kind),
                        generation,
                        tip: tip_key(tip),
                    };
                    durable::ReceiptResult::Terminal(&terminal)
                }
                ResultKind::TerminalBatch(_) => return Ok(self.fence(ticket.request)),
            },
        });
        if action == DurableAction::Idle {
            return Ok(Effect::Idle);
        }
        let flight = self.flight.take().ok_or(Fault::Corrupt)?;
        // Any ambiguous completion requires reopening the durable state.
        match self.advance(crypto, flight, action, result) {
            Ok(e) => Ok(e),
            Err(_) => Ok(self.fence(ticket.request)),
        }
    }

    fn advance(
        &mut self,
        crypto: &impl Crypto,
        mut f: Flight,
        action: DurableAction,
        result: ResultKind,
    ) -> Result<Effect, Fault> {
        let request = f.ticket.request;
        match (action, result) {
            (DurableAction::ReserveRejected, ResultKind::RolledBack) => {
                Ok(Effect::Reply(Reply::Failed(Fault::Unavailable)))
            }
            (DurableAction::Cancel, ResultKind::RolledBack) => self.cancel(request),
            (DurableAction::Dispatch, ResultKind::Reserved) => {
                // Flight owns the immutable plan. No admissions can change its
                // eligibility until the writer releases it.
                let (plan, root) = f.plan.as_ref().ok_or(Fault::Corrupt)?;
                if plan.request(
                    crypto,
                    *root,
                    self.tip,
                    self.generation,
                    increment(self.journal.sequence)?,
                    f.cursor,
                )? != request
                {
                    return Err(Fault::Corrupt);
                }
                self.journal.reserve(request)?;
                f.ticket.dispatch = self.serial()?;
                let write = plan.authorize(f.ticket, f.cursor)?;
                f.phase = Phase::Executing;
                self.flight = Some(f);
                Ok(Effect::Persist(Box::new(write)))
            }
            (DurableAction::Cancelled, ResultKind::Terminal(o)) => {
                self.journal.record(*o)?;
                Ok(Effect::Reply(Reply::Committed(*o)))
            }
            (DurableAction::Committed, ResultKind::Terminal(o)) => {
                let o = *o;
                let (plan, root) = f.plan.ok_or(Fault::Corrupt)?;
                let coins = match &plan {
                    Plan::Apply(a) if request.kind == Kind::Apply => {
                        let mut next = if a.rebuild {
                            Coins::new()
                        } else {
                            self.coins.clone()
                        };
                        transition::apply_steps_in_place(&mut next, &a.steps)?;
                        Some(next)
                    }
                    _ => None,
                };
                self.journal.record(o)?;
                if request.kind == Kind::Stage {
                    return self.issue(
                        crypto,
                        plan,
                        root,
                        f.cursor.checked_add(1).ok_or(Fault::Overflow)?,
                    );
                }
                if let Some(coins) = coins {
                    self.coins = coins
                }
                let block = match plan {
                    Plan::Apply(a) => a.block,
                    Plan::Catalog(b) => b,
                };
                self.jobs.cursor = if request.kind == Kind::Catalog {
                    let mut cursor = f
                        .seed
                        .or_else(|| self.jobs.cursor.take())
                        .ok_or(Fault::Corrupt)?;
                    cursor.extend(self.view(block.parent), &block, o.generation)?;
                    Some(cursor)
                } else {
                    None
                };
                self.insert(block);
                self.tip = o.tip;
                self.generation = o.generation;
                Ok(Effect::Reply(Reply::Committed(o)))
            }
            _ => Err(Fault::Corrupt),
        }
    }

    fn insert(&mut self, b: Block) {
        self.index.insert(
            b.tip.hash,
            Link {
                tip: b.tip,
                parent: Some(b.parent),
                block_work: [2, 0, 0, 0],
                status: Status::Valid,
            },
        );
        self.blocks.insert(b.tip.hash, b);
    }
}

impl Plan {
    fn block(&self) -> &Block {
        match self {
            Self::Catalog(b) => b,
            Self::Apply(a) => &a.block,
        }
    }
    fn authorize(&self, ticket: Ticket, cursor: usize) -> Result<Write, Fault> {
        Ok(match (self, ticket.request.kind) {
            (Self::Catalog(b), Kind::Catalog) => Write::Catalog(Permit {
                ticket,
                payload: b.clone(),
            }),
            (Self::Apply(a), Kind::Apply) => Write::Apply(Permit {
                ticket,
                payload: a.clone(),
            }),
            (Self::Apply(a), Kind::Stage) => Write::Stage(Permit {
                ticket,
                payload: Stage {
                    rebuild: a.rebuild,
                    namespace: a.staged.ok_or(Fault::Corrupt)?,
                    cursor: u32::try_from(cursor).map_err(|_| Fault::Overflow)?,
                    target: a.block.tip.hash,
                    step: a.steps.get(cursor).ok_or(Fault::Corrupt)?.clone(),
                },
            }),
            _ => return Err(Fault::Corrupt),
        })
    }

    // Staging and final apply hold the writer continuously. Recreate the retained
    // suffix from revalidated blocks, never from digests supplied by storage.
    fn check_recorded(
        mut self,
        crypto: &impl Crypto,
        journal: &Journal,
        base: Tip,
        generation: u64,
        last: u64,
    ) -> Result<(), Fault> {
        let start = match &mut self {
            Self::Apply(a) if transition::needs_stage(a) => {
                let first = last
                    .checked_sub(a.steps.len() as u64)
                    .filter(|n| *n != 0)
                    .ok_or(Fault::Corrupt)?;
                a.staged = Some(first);
                first
            }
            _ => last,
        };
        let root = self.commitment(crypto);
        for sequence in start.max(increment(journal.retired)?)..=last {
            let index = (sequence - journal.retired - 1) as usize;
            let o = journal.outcomes.get(index).ok_or(Fault::Corrupt)?;
            let expected = self.request(
                crypto,
                root,
                base,
                generation,
                sequence,
                (sequence - start) as usize,
            )?;
            if o.request != expected || o.kind != expected.kind {
                return Err(Fault::Corrupt);
            }
        }
        Ok(())
    }

    fn commitment(&self, crypto: &impl Crypto) -> Hash {
        let mut data = b"subcoin/regtest-v31-plain/plan/2\0".to_vec();
        data.extend(Context::genesis().tip());
        data.extend(crypto.sha256d(&self.block().bytes));
        match self {
            Self::Catalog(b) => {
                data.push(0);
                append(&mut data, &b.changes);
            }
            Self::Apply(a) => {
                data.push(if a.rebuild { 2 } else { 1 });
                data.extend(a.staged.unwrap_or(0).to_le_bytes());
                data.extend(a.route.fork);
                for path in [&a.route.disconnect, &a.route.connect] {
                    data.extend((path.len() as u64).to_le_bytes());
                    for hash in path {
                        data.extend(hash);
                    }
                }
                data.extend((a.steps.len() as u64).to_le_bytes());
                for step in &a.steps {
                    data.extend(step.hash);
                    append(&mut data, &step.changes);
                }
            }
        }
        crypto.sha256d(&data)
    }

    fn request(
        &self,
        crypto: &impl Crypto,
        root: Hash,
        base: Tip,
        generation: u64,
        sequence: u64,
        cursor: usize,
    ) -> Result<Request, Fault> {
        let kind = match self {
            Self::Catalog(_) if cursor == 0 => Kind::Catalog,
            Self::Apply(a) if a.staged.is_none() && cursor == 0 => Kind::Apply,
            Self::Apply(a)
                if cursor <= a.steps.len()
                    && a.staged.and_then(|n| n.checked_add(cursor as u64)) == Some(sequence) =>
            {
                if cursor == a.steps.len() {
                    Kind::Apply
                } else {
                    Kind::Stage
                }
            }
            _ => return Err(Fault::Corrupt),
        };
        let mut data = b"subcoin/regtest-v31-plain/operation/2\0".to_vec();
        data.extend(root);
        data.extend(sequence.to_le_bytes());
        data.extend(generation.to_le_bytes());
        data.extend(base.hash);
        data.extend(base.height.to_le_bytes());
        for limb in base.work {
            data.extend(limb.to_le_bytes());
        }
        data.extend((cursor as u64).to_le_bytes());
        data.push(match kind {
            Kind::Catalog => 1,
            Kind::Stage => 2,
            Kind::Apply => 3,
            _ => return Err(Fault::Corrupt),
        });
        Ok(Request {
            sequence,
            digest: crypto.sha256d(&data),
            generation,
            base,
            kind,
        })
    }
}

fn append(data: &mut Vec<u8>, changes: &[subcoin_consensus::Change]) {
    data.extend((changes.len() as u64).to_le_bytes());
    for c in changes {
        data.extend(c.key.txid);
        data.extend(c.key.vout.to_le_bytes());
        for side in [&c.before, &c.after] {
            data.push(u8::from(side.is_some()));
            if let Some(v) = side {
                data.extend(v.sats.to_le_bytes());
                data.extend(v.height.to_le_bytes());
                data.push(u8::from(v.coinbase));
                data.extend((v.script.len() as u64).to_le_bytes());
                data.extend_from_slice(&v.script);
            }
        }
    }
}

impl State {
    /// This bounded restart replays every retained admission. Only open after the old owner exits.
    pub fn open(
        crypto: &impl Crypto,
        boot: u64,
        image: crate::Image,
        now: u64,
    ) -> Result<(Self, Effect), Fault> {
        let mut state = Self::genesis(boot)?;
        if image.rules != RULES
            || image.genesis != state.tip.hash
            || image.blocks.len() >= MAX_BLOCKS
            || image.generation != 1 + image.blocks.len() as u64
        {
            return Err(Fault::Corrupt);
        }
        image.journal.check(image.generation, image.tip)?;
        let mut views = BTreeMap::from([(image.genesis, Coins::new())]);
        for stored in image.blocks {
            if stored.bytes.len() > 4096 {
                return Err(Fault::Corrupt);
            }
            let parent: Hash = stored
                .bytes
                .get(4..36)
                .ok_or(Fault::Corrupt)?
                .try_into()
                .map_err(|_| Fault::Corrupt)?;
            let index = state.index.get(&parent).ok_or(Fault::Corrupt)?;
            let parent_work = index.tip.work;
            let context = if parent == image.genesis {
                Context::genesis()
            } else {
                state
                    .blocks
                    .get(&parent)
                    .ok_or(Fault::Corrupt)?
                    .context
                    .clone()
            };
            let view = View {
                id: state.view(parent),
                context,
                now,
            };
            let input = Input {
                boot,
                job: state.serial()?,
                bytes: stored.bytes,
            };
            let base = views.get(&parent).ok_or(Fault::Corrupt)?;
            let b = crate::restart::revalidate(crypto, view, input, parent_work, base)?;
            if b.changes != stored.changes
                || b.tip != stored.tip
                || state.index.contains_key(&b.tip.hash)
            {
                return Err(Fault::Corrupt);
            }
            let next = transition::apply_steps(
                base,
                &[Step {
                    hash: b.tip.hash,
                    changes: b.changes.clone(),
                }],
            )?;
            let prefix = if stored.rebuilt {
                // Earlier admissions were revalidated from bodies on this boot.
                let path = branch::route(&state.index, image.genesis, parent)?;
                Some(
                    path.connect
                        .iter()
                        .map(|hash| {
                            let block = state.blocks.get(hash).ok_or(Fault::Corrupt)?;
                            Ok(Step {
                                hash: *hash,
                                changes: block.changes.clone(),
                            })
                        })
                        .collect::<Result<Vec<_>, Fault>>()?,
                )
            } else {
                None
            };
            let plan = state.propose(b.clone(), prefix.as_deref())?;
            if stored.rebuilt && !matches!(&plan,Plan::Apply(a) if a.rebuild) {
                return Err(Fault::Corrupt);
            }
            let kind = if matches!(plan, Plan::Apply(_)) {
                Kind::Apply
            } else {
                Kind::Catalog
            };
            let expected = if kind == Kind::Apply {
                b.tip
            } else {
                state.tip
            };
            let generation = increment(state.generation)?;
            if let Some(o) = image.journal.outcomes.iter().find(|o| {
                o.generation == generation && matches!(o.kind, Kind::Apply | Kind::Catalog)
            }) {
                if o.tip != expected || o.kind != kind {
                    return Err(Fault::Corrupt);
                }
                plan.check_recorded(
                    crypto,
                    &image.journal,
                    state.tip,
                    state.generation,
                    o.request.sequence,
                )?;
            }
            if kind == Kind::Apply {
                state.coins = next.clone()
            }
            views.insert(b.tip.hash, next);
            state.insert(b);
            state.tip = expected;
            state.generation = generation;
        }
        if image.tip != state.tip || image.coins != state.coins {
            return Err(Fault::Corrupt);
        }
        state.journal = image.journal;
        // A reservation retains the digest only. Never reconstruct authority from the digest.
        let effect = match state.journal.pending {
            Some(request) => state.cancel(request)?,
            None => Effect::Idle,
        };
        Ok((state, effect))
    }

    pub fn finish_query(
        &self,
        plan: QueryPlan,
        reply: query::SnapshotReply,
        now_ms: u64,
    ) -> Result<query::Answer, Fault> {
        if self.fenced {
            return Err(Fault::Fenced);
        }
        if plan.boot() != self.boot || plan.generation() > self.generation {
            return Err(Fault::Stale);
        }
        query::finish_query(plan, reply, now_ms, self.generation)
    }
}

#[cfg(test)]
mod visits;

#[cfg(test)]
#[test]
fn recovered_cancellation_matches_old_request_and_current_view() {
    struct NoHash;
    impl Crypto for NoHash {
        fn sha256d(&self, _: &[u8]) -> Hash {
            panic!("cancellation must not revalidate a block")
        }
    }
    let mut state = State::genesis(8).unwrap();
    let request = Request {
        sequence: 1,
        digest: [7; 32],
        generation: 1,
        base: state.tip,
        kind: Kind::Catalog,
    };
    state.journal.reserve(request).unwrap();
    state.generation = 2;
    state
        .journal
        .record(Outcome {
            request,
            kind: Kind::Catalog,
            generation: 2,
            tip: state.tip,
        })
        .unwrap();
    let request = Request {
        sequence: 2,
        digest: [8; 32],
        ..request
    };
    state.journal.pending = Some(request);
    state.journal.sequence = request.sequence;
    assert_eq!(
        state.resolve(request.sequence, request.digest),
        Ok(Recovery::NeedCancel(request))
    );
    let Effect::Persist(write) = state.cancel(request).unwrap() else {
        panic!()
    };
    let ticket = write.ticket();
    let outcome = Outcome {
        request,
        kind: Kind::Cancel,
        generation: 2,
        tip: state.tip,
    };
    let ack = |ticket| {
        Event::Durable(Receipt {
            ticket,
            result: ResultKind::Terminal(Box::new(outcome)),
        })
    };
    for mutate in [
        |t: &mut Ticket| t.boot -= 1,
        |t: &mut Ticket| t.dispatch += 1,
        |t: &mut Ticket| t.request.sequence += 1,
        |t: &mut Ticket| t.request.generation += 1,
        |t: &mut Ticket| t.request.kind = Kind::Apply,
        |t: &mut Ticket| t.request.digest[31] ^= 1,
        |t: &mut Ticket| t.request.base.hash[31] ^= 1,
        |t: &mut Ticket| t.request.base.height += 1,
        |t: &mut Ticket| t.request.base.work[3] += 1,
    ] {
        let mut stale = ticket;
        mutate(&mut stale);
        assert!(matches!(state.step(&NoHash, ack(stale)), Effect::Idle));
    }
    assert!(
        matches!(state.step(&NoHash, ack(ticket)), Effect::Reply(Reply::Committed(o)) if o == outcome)
    );
    assert!(matches!(state.step(&NoHash, ack(ticket)), Effect::Idle));
    assert_eq!(
        state.resolve(request.sequence, request.digest),
        Ok(Recovery::Replay(outcome))
    );
}
