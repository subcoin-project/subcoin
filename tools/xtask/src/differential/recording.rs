//! Pure driver. This checks state transitions without giving a receipt durability credit.
use super::{Host, MANIFEST_FILE, MANIFEST_SHA256, NOW, Res, apply_changes, encode_coins, pinned};
use std::collections::BTreeMap;
use subcoin_chainstate::{
    ActiveRead, Effect, Event, Image, Journal, Kind, Outcome, Query, ReadPlan, Receipt, Recovery,
    Reply, ResultKind, SnapshotReply, State, StoredBlock, Ticket, Value, Write,
};
use subcoin_consensus::{Context, RulesId};

struct Driver {
    state: State,
    disk: Image,
    trace: Vec<Outcome>,
}

fn step(state: &mut State, event: Event) -> Effect {
    state.step(&Host, event)
}

fn receipt(state: &mut State, ticket: Ticket, result: ResultKind) -> Effect {
    step(state, Event::Durable(Receipt { ticket, result }))
}

fn body(id: &str) -> Res<Vec<u8>> {
    let index = pinned(MANIFEST_FILE, MANIFEST_SHA256)?;
    let row = std::str::from_utf8(&index)?
        .lines()
        .find(|line| line.split('\t').next() == Some(id))
        .ok_or("missing case")?;
    pinned(
        &format!("{id}.bin"),
        row.split('\t').nth(2).ok_or("missing digest")?,
    )
}

impl Driver {
    fn new() -> Self {
        let state = State::genesis(1).unwrap();
        let disk = Image {
            rules: RulesId::RegtestV31Plain,
            genesis: state.tip().hash,
            generation: 1,
            tip: state.tip(),
            blocks: vec![],
            coins: BTreeMap::new(),
            journal: Journal::default(),
        };
        Self {
            state,
            disk,
            trace: Vec::new(),
        }
    }
    fn read(&self, p: &ReadPlan) -> ActiveRead {
        ActiveRead {
            request: p.need().clone(),
            coins: Some(
                p.keys()
                    .iter()
                    .map(|k| (*k, self.disk.coins.get(k).cloned()))
                    .collect(),
            ),
        }
    }
    fn propose(&mut self, id: &str) -> Res<Effect> {
        self.submit(body(id)?)
    }

    fn submit(&mut self, bytes: Vec<u8>) -> Res<Effect> {
        let mut e = step(&mut self.state, Event::Submit { bytes, now: NOW });
        for _ in 0..3 {
            e = match e {
                Effect::Validate(job) => {
                    step(&mut self.state, Event::Done(Box::new(job.run(&Host))))
                }
                Effect::Read(p) => {
                    let reply = self.read(&p);
                    step(&mut self.state, Event::Read(reply))
                }
                other => return Ok(other),
            }
        }
        Ok(e)
    }
    fn reserve(&mut self, e: Effect) -> Res<Write> {
        let Effect::Persist(w) = e else {
            return Err(format!("expected reserve, got {e:?}").into());
        };
        let Write::Reserve(p) = *w else {
            return Err("operation without reservation".into());
        };
        let t = p.ticket();
        if self.disk.journal.pending.is_some()
            || t.request.base != self.disk.tip
            || t.request.generation != self.disk.generation
            || t.request.sequence != self.disk.journal.sequence + 1
        {
            return Err("reservation identity".into());
        }
        self.disk.journal.pending = Some(t.request);
        self.disk.journal.sequence = t.request.sequence;
        let Effect::Persist(op) = receipt(&mut self.state, t, ResultKind::Reserved) else {
            return Err("reservation did not yield operation".into());
        };
        if op.ticket().request != t.request || op.ticket().dispatch == t.dispatch {
            return Err("permit binding".into());
        }
        Ok(*op)
    }
    fn record(&mut self, op: Write) -> Res<Outcome> {
        let t = op.ticket();
        if self.disk.journal.pending != Some(t.request) {
            return Err("unreserved operation".into());
        }
        let mut kind = t.request.kind;
        let rebuilt = matches!(&op,Write::Apply(p) if p.payload().rebuild);
        let admitted = match op {
            Write::Apply(p) if kind == Kind::Apply => {
                let a = p.payload();
                let mut coins = if rebuilt {
                    Default::default()
                } else {
                    self.disk.coins.clone()
                };
                for s in &a.steps {
                    apply_changes("recording", &mut coins, &s.changes)?
                }
                self.disk.coins = coins;
                self.disk.tip = a.block.tip;
                Some(a.block.clone())
            }
            Write::Catalog(p) if kind == Kind::Catalog => Some(p.payload().clone()),
            Write::Stage(_) if kind == Kind::Stage => None,
            Write::Cancel(_) => {
                kind = Kind::Cancel;
                None
            }
            _ => return Err("wrong operation".into()),
        };
        if let Some(block) = admitted {
            self.disk.generation += 1;
            self.disk.blocks.push(StoredBlock {
                rebuilt,
                bytes: block.bytes,
                tip: block.tip,
                changes: block.changes,
            });
        }
        let outcome = Outcome {
            request: t.request,
            kind,
            generation: self.disk.generation,
            tip: self.disk.tip,
        };
        self.disk.journal.pending = None;
        self.disk.journal.outcomes.push_back(outcome);
        self.trace.push(outcome);
        Ok(outcome)
    }
    fn accept(&mut self, id: &str, kind: Kind) -> Res<()> {
        let next = self.propose(id)?;
        let op = self.reserve(next)?;
        let t = op.ticket();
        let result = self.record(op)?;
        if result.kind != kind
            || !matches!(receipt(&mut self.state,t,ResultKind::Terminal(Box::new(result))),Effect::Reply(Reply::Committed(o)) if o==result)
        {
            return Err(format!("{id} publication mismatch").into());
        }
        if self.state.tip() != self.disk.tip || self.state.generation() != self.disk.generation {
            return Err("wrong generation".into());
        }
        Ok(())
    }
    fn compare(&self, id: &str) -> Res<()> {
        let index = pinned(MANIFEST_FILE, MANIFEST_SHA256)?;
        let row = std::str::from_utf8(&index)?
            .lines()
            .find(|line| line.split('\t').next() == Some(id))
            .ok_or("missing case")?;
        let mut fields = row.split('\t').skip(7);
        let bytes = pinned(
            fields.next().ok_or("coin file")?,
            fields.next().ok_or("coin digest")?,
        )?;
        if encode_coins(
            Context::genesis().tip(),
            self.disk.tip.hash,
            &self.disk.coins,
        )? != bytes
        {
            return Err(format!("{id} wrong published coins").into());
        }
        Ok(())
    }
    fn fork() -> Res<Self> {
        let mut d = Self::new();
        for n in 1..=100 {
            d.accept(&format!("c{n:03}"), Kind::Apply)?;
        }
        d.compare("c100")?;
        d.accept("a101", Kind::Apply)?;
        d.compare("a101")?;
        d.accept("b101", Kind::Catalog)?;
        d.compare("a101")?;
        Ok(d)
    }
}

pub fn check() -> Res<()> {
    let mut d = Driver::fork()?;
    let before = d.state.tip();
    let y = d
        .disk
        .coins
        .iter()
        .find(|(_, c)| !c.coinbase)
        .ok_or("missing Y")?;
    let key = *y.0;
    let q = d
        .state
        .plan_query(Query::Coin(key))
        .map_err(|e| format!("{e:?}"))?;
    let old = SnapshotReply {
        boot: q.boot(),
        id: q.id(),
        rules: q.rules(),
        generation: q.generation(),
        tip: q.tip(),
        query: q.query().clone(),
        pinned_ms: 100,
        result: Ok(Value::Coin(Some(y.1.clone()))),
    };
    if !matches!(
        d.propose("inv_dblspend_102")?,
        Effect::Reply(Reply::Reject("bad-txns-inputs-missingorspent"))
    ) {
        return Err("invalid sibling".into());
    }
    d.compare("a101")?;
    let e = d.propose("c102")?;
    let op = d.reserve(e)?;
    let Write::Apply(plan) = &op else {
        return Err("expected apply".into());
    };
    let path = &plan.payload().route;
    if path.disconnect != [before.hash]
        || path.connect != [d.disk.blocks[101].tip.hash, plan.payload().block.tip.hash]
        || d.state.tip() != before
    {
        return Err("wrong fork path".into());
    }
    let ticket = op.ticket();
    let outcome = d.record(op)?;
    if d.state.tip() != before
        || !matches!(receipt(&mut d.state,ticket,ResultKind::Terminal(Box::new(outcome))),Effect::Reply(Reply::Committed(o)) if o==outcome)
    {
        return Err("publish boundary".into());
    }
    d.compare("c102")?;
    if d.disk.coins.contains_key(&key)
        || d.state.tip() != outcome.tip
        || !matches!(d.state.finish_query(q,old,5099),Ok(a) if a.tip==before && matches!(a.value,Value::Coin(Some(_))))
    {
        return Err("delayed read".into());
    }
    let (reopened, e) = State::open(&Host, 2, d.disk, NOW).map_err(|e| format!("restart {e:?}"))?;
    if !matches!(e, Effect::Idle)
        || reopened.tip() != outcome.tip
        || reopened.generation() != outcome.generation
    {
        return Err("restart mismatch".into());
    }
    println!(
        "recording driver: {} terminal outcomes, A retained on tie, invalid sibling rejected, A -> C, delayed Y read, clean reopen",
        d.trace.len()
    );
    Ok(())
}

pub(crate) mod cuts;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod durable;
