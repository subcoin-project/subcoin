use super::{
    NOW, Y,
    config::Plan,
    observe::Trace,
    workers::{Completion, Workers},
};
use crate::{Result, db, hex, sc};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use subcoin_crypto::{Sha256d as Hashing, sha256 as hash};
type Position = (u64, sc::Tip);
enum Phase {
    Validate,
    Read,
    Writer(sc::Ticket),
    Pin(Position),
    Held(Position),
    Finish(Position),
}
impl Phase {
    fn is_query(&self) -> bool {
        matches!(self, Self::Pin(_) | Self::Held(..) | Self::Finish(_))
    }
}
struct Work {
    op: u64,
    phase: Phase,
    step: u16,
    digest: [u8; 32],
    detail: String,
    started: Instant,
    retired: bool,
}
#[derive(Debug)]
enum Outcome {
    Pinned { op: u64, id: u64 },
    Answer { op: u64 },
    Reply { op: u64, reply: Box<sc::Reply> },
    Failed { op: u64, fault: sc::Fault },
}
pub(crate) struct Driver {
    state: sc::State,
    store: Arc<db::Store>,
    workers: Workers,
    pending: BTreeMap<u64, Work>,
}
fn describe(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}
impl Driver {
    pub(crate) fn open(
        dir: &Path,
        case: &str,
        plan: &Plan,
        trace: &mut Trace,
    ) -> Result<(Self, usize)> {
        let mut profile = format!("regtest-v31-plain/2/{case}/{NOW}/").into_bytes();
        for input in &plan.items {
            profile.extend(input.digest);
        }
        let digest = hash(&profile);
        let marker = dir.join("replay.id");
        let fresh = !dir.try_exists().map_err(describe)?;
        let mut own = |(store, boot, image)| -> Result<_> {
            let store = Arc::new(store);
            let workers = Workers::new(Arc::clone(&store))?;
            trace.attach(store.clone(), workers.shutdown_start.clone());
            Ok((store, workers, boot, image))
        };
        let (store, workers, boot, image) = if fresh {
            let db = own(db::Store::create(dir).map_err(describe)?)?;
            let mut file = File::create_new(marker).map_err(describe)?;
            file.write_all(&digest)
                .and_then(|_| file.sync_all())
                .map_err(describe)?;
            File::open(dir)
                .and_then(|f| f.sync_all())
                .map_err(describe)?;
            db
        } else {
            if !dir.symlink_metadata().map_err(describe)?.is_dir()
                || !marker.symlink_metadata().map_err(describe)?.is_file()
            {
                return Err("invalid replay directory".into());
            }
            let mut actual = Vec::new();
            File::open(marker)
                .map_err(describe)?
                .take(33)
                .read_to_end(&mut actual)
                .map_err(describe)?;
            if actual != digest {
                return Err("replay profile mismatch".into());
            }
            own(db::Store::open(dir).map_err(describe)?)?
        };
        // Only successful admissions advance the cursor. A rejected tail is retried.
        let mut cursor = 0;
        for b in &image.blocks {
            while plan
                .items
                .get(cursor)
                .is_some_and(|x| x.id.starts_with("inv_"))
            {
                cursor += 1;
            }
            let expected = plan.items.get(cursor).ok_or("unknown admission")?;
            if b.bytes != expected.bytes {
                return Err("wrong durable input order".into());
            }
            cursor += 1;
        }
        let (state, effect) = sc::State::open(&Hashing, boot, image, NOW).map_err(describe)?;
        let mut driver = Self {
            state,
            store,
            workers,
            pending: BTreeMap::new(),
        };
        let pos = driver.position();
        trace.row(
            0,
            if fresh { "open" } else { "recover" },
            digest,
            pos,
            pos,
            &format!("{case}.{boot}.{cursor}"),
        )?;
        if !matches!(effect, sc::Effect::Idle) {
            let first = driver.schedule(effect, 0, digest, 0, trace)?;
            let Outcome::Reply {
                op: 0,
                reply: result,
            } = driver.serial(first, trace)?
            else {
                return Err("wrong recovery outcome".into());
            };
            if !matches!(*result,sc::Reply::Committed(o) if o.kind==sc::Kind::Cancel) {
                return Err("unresolved pending operation".into());
            }
            trace.row(0, "reconciled", digest, pos, driver.position(), "cancelled")?;
        }
        Ok((driver, cursor))
    }
    pub(crate) fn position(&self) -> Position {
        (self.state.generation(), self.state.tip())
    }
    fn begin_submit(
        &mut self,
        bytes: Vec<u8>,
        op: u64,
        raw: [u8; 32],
        trace: &mut Trace,
    ) -> Result<Option<Outcome>> {
        if self
            .pending
            .values()
            .filter(|x| matches!(x.phase, Phase::Validate | Phase::Read))
            .count()
            >= 2
        {
            return Ok(Some(Outcome::Failed {
                op,
                fault: sc::Fault::Busy,
            }));
        }
        let effect = self
            .state
            .step(&Hashing, sc::Event::Submit { bytes, now: NOW });
        self.schedule(effect, op, raw, 0, trace)
    }

    fn schedule(
        &mut self,
        effect: sc::Effect,
        op: u64,
        raw: [u8; 32],
        step: u16,
        trace: &mut Trace,
    ) -> Result<Option<Outcome>> {
        use sc::{Effect, Write};
        let pos = self.position();
        let (id, label, digest, detail, phase) = match &effect {
            Effect::Validate(job) => (
                job.id(),
                "validate",
                raw,
                job.id().to_string(),
                Phase::Validate,
            ),
            Effect::Read(p) => {
                let id = p.need().job;
                (
                    id,
                    "read",
                    raw,
                    format!("{id}.{}.{}", p.need().step, p.keys().len()),
                    Phase::Read,
                )
            }
            Effect::Persist(w) => {
                let t = w.ticket();
                let label = match w.as_ref() {
                    Write::Reserve(_) => "reserve",
                    Write::Apply(_) => "apply",
                    Write::Catalog(_) => "catalog",
                    Write::Stage(_) => "stage",
                    Write::Cancel(_) => "cancel",
                    Write::Prune(_)
                    | Write::ReserveExtension(_)
                    | Write::Extend(_)
                    | Write::ExtendBatch(_)
                    | Write::AdvanceBranch(_) => {
                        return Err("unexpected native permit".into());
                    }
                };
                (
                    t.dispatch,
                    label,
                    t.request.digest,
                    format!("{}.{}", t.dispatch, t.request.sequence),
                    Phase::Writer(t),
                )
            }
            Effect::Reconcile(r) => {
                trace.row(op, "fence", r.digest, pos, pos, &r.sequence.to_string())?;
                return Err("uncertain write, exclusive reopen required".into());
            }
            Effect::Reply(_) => {
                let Effect::Reply(reply) = effect else {
                    unreachable!()
                };
                return Ok(Some(Outcome::Reply {
                    op,
                    reply: Box::new(reply),
                }));
            }
            Effect::Idle => {
                return Ok(Some(Outcome::Failed {
                    op,
                    fault: sc::Fault::Stale,
                }));
            }
        };
        if step >= 520 {
            return Err("operation step bound exceeded".into());
        }
        trace.row(op, label, digest, pos, pos, &detail)?;
        self.reserve(
            id,
            Work {
                op,
                phase,
                step: step + 1,
                digest,
                detail,
                started: Instant::now(),
                retired: false,
            },
        )?;
        let spawn = match effect {
            Effect::Validate(job) => self.workers.start(id, job),
            Effect::Read(plan) => self.workers.read(id, plan),
            Effect::Persist(w) => self.workers.persist(id, w),
            _ => unreachable!(),
        };
        if let Err(e) = spawn {
            let work = self.pending.remove(&id).ok_or("missing reservation")?;
            if let Phase::Writer(t) = work.phase {
                self.state.step(&Hashing, sc::Event::Uncertain(t));
            } else {
                self.state.step(&Hashing, sc::Event::CancelJob(id));
            }
            return Err(e);
        }
        Ok(None)
    }

    fn reserve(&mut self, id: u64, work: Work) -> Result<()> {
        if self.pending.len() >= 35 || self.pending.contains_key(&id) {
            return Err("invalid worker reservation".into());
        }
        self.pending.insert(id, work);
        Ok(())
    }

    fn begin_pin(&mut self, op: u64, trace: &mut Trace) -> Result<u64> {
        if self.pending.values().filter(|w| w.phase.is_query()).count() >= 32 {
            return Err(describe(sc::Fault::Busy).into());
        }
        let pos = self.position();
        let q = self
            .state
            .plan_query(sc::Query::Coin(Y))
            .map_err(describe)?;
        let id = q.id();
        trace.row(op, "query", Y.txid, pos, pos, "vout.0")?;
        self.reserve(
            id,
            Work {
                op,
                phase: Phase::Pin(pos),
                step: 0,
                digest: Y.txid,
                detail: id.to_string(),
                started: Instant::now(),
                retired: false,
            },
        )?;
        if let Err(e) = self.workers.pin(id, q) {
            self.pending.remove(&id);
            return Err(e);
        }
        Ok(id)
    }

    fn begin_finish(&mut self, op: u64, id: u64) -> Result<()> {
        let w = self.pending.get_mut(&id).ok_or("missing query")?;
        let Phase::Held(pos) = w.phase else {
            return Err("invalid query token".into());
        };
        if w.op != op || w.retired {
            return Err("invalid query token".into());
        }
        self.workers.finish(id)?;
        w.phase = Phase::Finish(pos);
        Ok(())
    }

    fn cancel_validation(&mut self, id: u64) -> bool {
        let Some(w) = self.pending.get_mut(&id) else {
            return false;
        };
        if w.retired || !matches!(w.phase, Phase::Validate | Phase::Read) {
            return false;
        }
        w.retired = true;
        self.state.step(&Hashing, sc::Event::CancelJob(id));
        true
    }

    fn expire(&mut self, id: u64, trace: &mut Trace) -> Result<Option<Outcome>> {
        let w = self.pending.get_mut(&id).ok_or("missing deadline")?;
        let op = w.op;
        match w.phase {
            Phase::Writer(ticket) => {
                self.store.interrupt_writer();
                w.retired = true;
                let effect = self.state.step(&Hashing, sc::Event::Uncertain(ticket));
                return self.schedule(effect, op, ticket.request.digest, 0, trace);
            }
            Phase::Validate | Phase::Read => {
                self.cancel_validation(id);
            }
            Phase::Pin(_) | Phase::Held(_) | Phase::Finish(_) => {
                w.retired = true;
                self.workers.cancel_pin(id);
            }
        }
        Ok(Some(Outcome::Failed {
            op,
            fault: sc::Fault::Expired,
        }))
    }

    // Process at most one ready event. Timed-out tasks keep their slot until joined.
    fn poll(&mut self, trace: &mut Trace) -> Result<Option<Outcome>> {
        if self.state.fenced() {
            return Err("exclusive reopen required".into());
        }
        if let Some((&id, _)) = self
            .pending
            .iter()
            .find(|(_, w)| !w.retired && w.started.elapsed() >= Duration::from_secs(5))
        {
            return self.expire(id, trace);
        }
        let Some((id, completion)) = self.workers.poll()? else {
            return Ok(None);
        };
        let mut w = self.pending.remove(&id).ok_or("unknown worker")?;
        if w.retired {
            return Ok(None);
        }
        let op = w.op;
        let pos = self.position();
        match completion {
            Completion::Failed(fault) => {
                if matches!(w.phase, Phase::Validate | Phase::Read) {
                    self.state.step(&Hashing, sc::Event::CancelJob(id));
                }
                Ok(Some(Outcome::Failed { op, fault }))
            }
            Completion::Pinned => {
                let Phase::Pin(at) = w.phase else {
                    return Err("wrong pin completion".into());
                };
                trace.row(op, "pin", Y.txid, at, pos, &w.detail)?;
                w.phase = Phase::Held(at);
                self.reserve(id, w)?;
                Ok(Some(Outcome::Pinned { op, id }))
            }
            Completion::Query(done) => {
                let Phase::Finish(at) = w.phase else {
                    return Err("wrong query completion".into());
                };
                if done.0.id() != id || *done.0.query() != sc::Query::Coin(Y) {
                    return Err("query identity".into());
                }
                let answer = match self.state.finish_query(done.0, done.1, self.store.now_ms()) {
                    Ok(a) => a,
                    Err(fault) => return Ok(Some(Outcome::Failed { op, fault })),
                };
                if (answer.generation, answer.tip) != at {
                    return Err("snapshot mismatch".into());
                }
                let value = match answer.value {
                    sc::Value::Coin(Some(c)) => format!(
                        "{}.{}.{}.{}",
                        c.sats,
                        c.height,
                        u8::from(c.coinbase),
                        hex(&c.script)
                    ),
                    sc::Value::Coin(None) => "absent".into(),
                    _ => return Err("wrong query answer".into()),
                };
                let detail = format!("{id}.{}.{value}", answer.generation);
                trace.row(op, "answer", hash(detail.as_bytes()), at, pos, &detail)?;
                Ok(Some(Outcome::Answer { op }))
            }
            Completion::Event(e) => {
                let result = match (&w.phase, &*e) {
                    (Phase::Validate, sc::Event::Done(r)) if r.id() == id => "validated-step",
                    (Phase::Read, sc::Event::Read(r)) if r.request.job == id => "read-complete",
                    (Phase::Writer(t), sc::Event::Durable(r)) if t == &r.ticket => {
                        match &r.result {
                            sc::ResultKind::Reserved => "reserved",
                            sc::ResultKind::Terminal(_) | sc::ResultKind::TerminalBatch(_) => {
                                "durable"
                            }
                            sc::ResultKind::RolledBack => "rolled-back",
                        }
                    }
                    (Phase::Writer(t), sc::Event::Uncertain(r)) if t == r => "uncertain",
                    _ => return Err("wrong completion identity".into()),
                };
                trace.row(op, result, w.digest, pos, pos, &w.detail)?;
                let effect = self.state.step(&Hashing, *e);
                if self.position() != pos {
                    trace.row(op, "publish", w.digest, pos, self.position(), &w.detail)?;
                }
                self.schedule(effect, op, w.digest, w.step, trace)
            }
        }
    }

    // The replay CLI submits one operation at a time to preserve the fixture trace.
    fn serial(&mut self, first: Option<Outcome>, trace: &mut Trace) -> Result<Outcome> {
        let mut result = first;
        loop {
            if let Some(out) = result {
                return match out {
                    Outcome::Failed { op, fault } => {
                        Err(format!("operation {op} failed {fault:?}").into())
                    }
                    other => Ok(other),
                };
            }
            result = self.poll(trace)?;
            if result.is_none() {
                std::thread::sleep(Duration::from_micros(50));
            }
        }
    }

    pub(crate) fn submit(
        &mut self,
        bytes: Vec<u8>,
        op: u64,
        digest: [u8; 32],
        trace: &mut Trace,
    ) -> Result<sc::Reply> {
        let first = self.begin_submit(bytes, op, digest, trace)?;
        match self.serial(first, trace)? {
            Outcome::Reply { op: n, reply } if n == op => Ok(*reply),
            _ => Err("wrong submission result".into()),
        }
    }

    pub(crate) fn pin(&mut self, op: u64, trace: &mut Trace) -> Result<u64> {
        let expected = self.begin_pin(op, trace)?;
        match self.serial(None, trace)? {
            Outcome::Pinned { op: n, id } if op == n && id == expected => Ok(id),
            _ => Err("missing pin".into()),
        }
    }

    pub(crate) fn finish(&mut self, op: u64, id: u64, trace: &mut Trace) -> Result<()> {
        self.begin_finish(op, id)?;
        match self.serial(None, trace)? {
            Outcome::Answer { op: n } if op == n => Ok(()),
            _ => Err("missing answer".into()),
        }
    }
    pub(crate) fn shutdown(self) -> Result<()> {
        self.workers.shutdown()
    }
}

#[cfg(test)]
mod concurrency;
