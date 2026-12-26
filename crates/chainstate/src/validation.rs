use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use subcoin_consensus::{
    Coin, Context, Crypto, Decision, Hash, Input, Need, OutPoint, Pending, ReadReply, Validated,
    View, ViewId, begin, resume,
};

use crate::branch::Route;
use crate::{Block, Fault, Step, overlay, rebuild};

const MAX_JOBS: usize = 2;
const MAX_BLOCK_BYTES: usize = 4096;

use crate::completion::{Binding, DoneAction, DoneGuard, Phase, SlotState, ViewKey, guard_done};

// Destructure exhaustively so a new ruleset or identity field must be bound here.
impl From<ViewId> for ViewKey {
    fn from(view: ViewId) -> Self {
        let ViewId {
            rules: subcoin_consensus::RulesId::RegtestV31Plain,
            generation,
            active,
            parent,
            snapshot,
        } = view;
        Self {
            generation,
            active,
            parent,
            snapshot,
        }
    }
}

#[derive(Debug)]
enum Task {
    Begin {
        view: Box<View>,
        input: Input,
    },
    Resume {
        pending: Box<Pending>,
        reply: Box<ReadReply>,
    },
}

#[derive(Debug)]
pub struct ValidationJob {
    binding: Binding,
    task: Task,
}
impl ValidationJob {
    fn new(binding: Binding, task: Task) -> Self {
        Self { binding, task }
    }
    pub fn id(&self) -> u64 {
        self.binding.job
    }

    pub fn run(self, crypto: &impl Crypto) -> Completion {
        let Self { binding, task } = self;
        let decision = match task {
            Task::Begin { view, input } => begin(crypto, *view, input),
            Task::Resume { pending, reply } => resume(crypto, *pending, *reply),
        };
        Completion { binding, decision }
    }
}
#[derive(Debug)]
pub struct Completion {
    binding: Binding,
    decision: Decision,
}
impl Completion {
    pub fn id(&self) -> u64 {
        self.binding.job
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPlan {
    need: Box<Need>,
    keys: Vec<OutPoint>,
}

impl ReadPlan {
    pub fn need(&self) -> &Need {
        &self.need
    }

    pub fn keys(&self) -> &[OutPoint] {
        &self.keys
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRead {
    pub request: Need,
    pub coins: Option<Vec<(OutPoint, Option<Coin>)>>,
}

#[derive(Debug)]
pub(crate) enum Next {
    Validate(Box<ValidationJob>),
    Read(ReadPlan),
    Accepted {
        result: Box<Validated>,
        seed: Option<Box<Cursor>>,
        bytes: Vec<u8>,
    },
    Reject(&'static str),
    Defer(&'static str),
    Unsupported(&'static str),
}

#[derive(Debug)]
enum Expected {
    Begin,
    Resume {
        need: Box<Need>,
        reads: Vec<(OutPoint, Option<Coin>)>,
    },
}

#[derive(Debug)]
enum Stage {
    Run {
        phase: Phase,
        expected: Expected,
    },
    Need {
        pending: Box<Pending>,
        keys: Vec<OutPoint>,
    },
}

#[derive(Debug)]
struct Slot {
    boot: u64,
    view: ViewId,
    context: Context,
    digest: Hash,
    now: u64,
    bytes: Vec<u8>,
    path: Route,
    rebuild: bool,
    seed: Option<Box<Cursor>>,
    step: u32,
    stage: Stage,
}

impl Slot {
    fn binding(&self, job: u64, phase: Phase) -> Binding {
        Binding {
            boot: self.boot,
            job,
            view: self.view.into(),
            digest: self.digest,
            now: self.now,
            phase,
        }
    }
}

// One committed side tip. A missing Delta entry reads through to the active view.
// Rebuild is complete, so a missing key is absent.
#[derive(Debug)]
pub(crate) struct Cursor {
    boot: u64,
    now: u64,
    view: ViewId,
    fork: Hash,
    coins: overlay::Changes,
    pub(crate) steps: Option<Vec<Step>>,
}

impl Cursor {
    fn matches(&self, slot: &Slot) -> bool {
        self.boot == slot.boot
            && self.now == slot.now
            && self.view == slot.view
            && self.fork == slot.path.fork
            && self.steps.is_some() == slot.rebuild
    }

    fn read(&self, need: &Need, base: &[(OutPoint, Option<Coin>)]) -> Result<ReadReply, Fault> {
        let mut active = base.iter();
        let mut reads = Vec::with_capacity(need.keys.len());
        for &key in &need.keys {
            let value = match self.coins.get(&key) {
                Some(c) => c.clone(),
                None if self.steps.is_some() => None,
                None => {
                    let (k, c) = active.next().ok_or(Fault::Corrupt)?;
                    if k != &key {
                        return Err(Fault::Corrupt);
                    }
                    c.clone()
                }
            };
            reads.push((key, value));
        }
        if active.next().is_some() {
            return Err(Fault::Corrupt);
        }
        Ok(ReadReply {
            request: need.clone(),
            coins: Some(reads),
        })
    }

    pub(crate) fn extend(
        &mut self,
        parent: ViewId,
        block: &Block,
        generation: u64,
    ) -> Result<(), Fault> {
        if self.view != parent || parent.parent != block.parent {
            return Err(Fault::Corrupt);
        }
        // The bounded slice admits at most 256 bodies of 4096 bytes. Each output
        // takes at least ten bytes and each input at least 41.
        if self
            .coins
            .len()
            .checked_add(block.changes.len())
            .is_none_or(|n| n > 256 * 410)
        {
            return Err(Fault::Overflow);
        }
        for ch in &block.changes {
            if let Some(c) = self.coins.get(&ch.key) {
                if c != &ch.before {
                    return Err(Fault::Corrupt);
                }
            } else if self.steps.is_some() && ch.before.is_some() {
                return Err(Fault::Corrupt);
            }
            self.coins.insert(ch.key, ch.after.clone());
        }
        if let Some(steps) = &mut self.steps {
            steps.push(Step {
                hash: block.tip.hash,
                changes: block.changes.clone(),
            });
        }
        self.view = ViewId {
            parent: block.tip.hash,
            generation,
            snapshot: generation,
            ..parent
        };
        Ok(())
    }
}

#[derive(Debug, Default)]
pub(crate) struct Jobs {
    pub(crate) cursor: Option<Box<Cursor>>,
    slots: BTreeMap<u64, Slot>,
    boot: u64,
    last_id: u64,
}

impl Jobs {
    pub(crate) fn start(
        &mut self,
        crypto: &impl Crypto,
        view: View,
        input: Input,
        path: Route,
        without_undo: bool,
    ) -> Result<Next, Fault> {
        if input.boot == 0 || input.job == 0 {
            return Err(Fault::Corrupt);
        }
        if input.bytes.len() > MAX_BLOCK_BYTES {
            return Err(Fault::Overflow);
        }
        if self.boot != 0 && input.boot != self.boot {
            return Err(Fault::Stale);
        }
        if self.slots.contains_key(&input.job)
            || (input.boot == self.boot && input.job <= self.last_id)
        {
            return Err(Fault::Conflict);
        }
        if self.slots.len() >= MAX_JOBS {
            return Err(Fault::Busy);
        }

        let boot = input.boot;
        let id = input.job;
        let digest = crypto.sha256d(&input.bytes);
        let bytes = input.bytes.clone();
        let context = view.context.clone();
        let view_id = view.id;
        let now = view.now;

        let slot = Slot {
            boot,
            view: view_id,
            context,
            digest,
            now,
            bytes,
            rebuild: without_undo && !path.disconnect.is_empty(),
            seed: None,
            path,
            step: 0,
            stage: Stage::Run {
                phase: Phase::Begin,
                expected: Expected::Begin,
            },
        };
        let binding = slot.binding(id, Phase::Begin);

        if boot > self.boot {
            self.boot = boot;
        }
        self.last_id = id;
        self.slots.insert(id, slot);

        Ok(Next::Validate(Box::new(ValidationJob::new(
            binding,
            Task::Begin {
                view: Box::new(view),
                input,
            },
        ))))
    }

    pub(crate) fn done(
        &mut self,
        completion: Completion,
        live: ViewId,
        blocks: &BTreeMap<Hash, Block>,
    ) -> Result<Next, Fault> {
        let Completion { binding, decision } = completion;
        let id = binding.job;

        let expected = match self.slots.get(&id) {
            None => SlotState::Missing,
            Some(slot) => match &slot.stage {
                Stage::Run { phase, .. } => SlotState::Running(slot.binding(id, *phase)),
                Stage::Need { .. } => SlotState::WaitingRead,
            },
        };
        let action = guard_done(&DoneGuard {
            jobs_boot: self.boot,
            slot: expected,
            actual: binding,
            live: live.into(),
        });
        if action == DoneAction::StaleKeep {
            return Err(Fault::Stale);
        }
        let mut slot = self.slots.remove(&id).ok_or(Fault::Corrupt)?;
        if action == DoneAction::StaleDrop {
            return Err(Fault::Stale);
        }

        let Stage::Run { expected, .. } = &slot.stage else {
            return Err(Fault::Corrupt);
        };

        match decision {
            Decision::Need(pending) => {
                let need = pending.need();
                if need.step != 1 || !matches_slot(need, &slot, id) || !is_sorted_unique(&need.keys)
                {
                    return Err(Fault::Corrupt);
                }
                if matches!(
                    &expected,
                    Expected::Resume { need: prev, .. } if need.step <= prev.step
                ) {
                    return Err(Fault::Corrupt);
                }

                let keys = if slot.rebuild {
                    Vec::new()
                } else {
                    if let Some(c) = self.cursor.as_deref().filter(|c| c.matches(&slot)) {
                        need.keys
                            .iter()
                            .filter(|k| !c.coins.contains_key(*k))
                            .copied()
                            .collect()
                    } else {
                        overlay::read_keys(need, &slot.path, blocks)?
                    }
                };
                let plan = ReadPlan {
                    need: Box::new(need.clone()),
                    keys: keys.clone(),
                };
                slot.stage = Stage::Need {
                    pending: Box::new(pending),
                    keys,
                };
                self.slots.insert(id, slot);
                Ok(Next::Read(plan))
            }
            Decision::Validated(validated) => {
                let valid = match &expected {
                    Expected::Begin => false,
                    Expected::Resume { need, reads } => {
                        validated.need() == need.as_ref() && validated.reads() == reads.as_slice()
                    }
                };
                if !valid {
                    return Err(Fault::Corrupt);
                }
                Ok(Next::Accepted {
                    result: Box::new(validated),
                    bytes: slot.bytes,
                    seed: slot.seed,
                })
            }
            Decision::Reject(reason) => Ok(Next::Reject(reason)),
            Decision::Defer(reason) => Ok(Next::Defer(reason)),
            Decision::Unsupported(reason) => Ok(Next::Unsupported(reason)),
        }
    }

    pub(crate) fn read(
        &mut self,
        crypto: &impl Crypto,
        reply: ActiveRead,
        live: ViewId,
        blocks: &BTreeMap<Hash, Block>,
        active: &BTreeMap<OutPoint, Coin>,
    ) -> Result<Next, Fault> {
        let id = reply.request.job;

        let Some(slot) = self.slots.get(&id) else {
            return Err(Fault::Stale);
        };
        let Stage::Need { pending, keys } = &slot.stage else {
            return Err(Fault::Stale);
        };
        if reply.request != *pending.need()
            || slot.view != live
            || reply
                .coins
                .as_ref()
                .is_some_and(|base| !keys_match(base, keys))
        {
            return Err(Fault::Stale);
        }

        let mut slot = self.slots.remove(&id).ok_or(Fault::Stale)?;
        let cached = self.cursor.as_deref().filter(|c| c.matches(&slot));
        let Stage::Need { pending, .. } = slot.stage else {
            return Err(Fault::Corrupt);
        };
        let Some(base) = reply.coins else {
            return Ok(Next::Defer("read unavailable"));
        };
        if base.iter().any(|(k, c)| active.get(k) != c.as_ref()) {
            return Err(Fault::Corrupt);
        }

        let need = pending.need().clone();
        let read_reply = if let Some(c) = cached {
            c.read(&need, &base)?
        } else {
            let (read, steps, coins) = if slot.rebuild {
                let (r, steps, coins) = rebuild::reply(crypto, &need, blocks)?;
                (r, Some(steps), coins)
            } else {
                let (r, coins) = overlay::reconstruct(crypto, &need, &slot.path, blocks, &base)?;
                (r, None, coins)
            };
            if !slot.path.disconnect.is_empty() {
                slot.seed = Some(Box::new(Cursor {
                    boot: slot.boot,
                    now: slot.now,
                    view: slot.view,
                    fork: slot.path.fork,
                    coins,
                    steps,
                }));
            }
            read
        };
        if read_reply.request != need {
            return Err(Fault::Corrupt);
        }
        let Some(coins) = &read_reply.coins else {
            return Ok(Next::Defer("read unavailable"));
        };
        if !keys_match(coins, &need.keys) {
            return Err(Fault::Corrupt);
        }
        let reads = coins.clone();

        let step = slot.step.checked_add(1).ok_or(Fault::Overflow)?;
        slot.step = step;
        let phase = Phase::Resume(step);
        slot.stage = Stage::Run {
            phase,
            expected: Expected::Resume {
                need: Box::new(need),
                reads,
            },
        };
        let binding = slot.binding(id, phase);
        self.slots.insert(id, slot);

        Ok(Next::Validate(Box::new(ValidationJob::new(
            binding,
            Task::Resume {
                pending,
                reply: Box::new(read_reply),
            },
        ))))
    }

    pub(crate) fn cancel(&mut self, id: u64) -> bool {
        self.slots.remove(&id).is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.slots.clear();
    }

    pub(crate) fn view(&self, id: u64) -> Option<ViewId> {
        self.slots.get(&id).map(|slot| slot.view)
    }
}

fn matches_slot(need: &Need, slot: &Slot, id: u64) -> bool {
    need.boot == slot.boot
        && need.job == id
        && need.view == slot.view
        && need.context == slot.context
        && need.digest == slot.digest
        && need.now == slot.now
}

fn is_sorted_unique(keys: &[OutPoint]) -> bool {
    keys.windows(2).all(|pair| pair[0] < pair[1])
}

fn keys_match(coins: &[(OutPoint, Option<Coin>)], keys: &[OutPoint]) -> bool {
    coins.len() == keys.len() && coins.iter().zip(keys).all(|((k, _), want)| k == want)
}
