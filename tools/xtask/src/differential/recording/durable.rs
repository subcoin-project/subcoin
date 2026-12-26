use super::*;
use std::path::PathBuf;
use subcoin_chainstate::{Answer, Fault, QueryPlan, Request, SnapshotReply, Tip};
use subcoin_storage::{Store, StoreError};

fn ensure(ok: bool, msg: &str) -> Res<()> {
    if ok { Ok(()) } else { Err(msg.into()) }
}

fn pool_busy<T>(r: Result<T, StoreError>) -> bool {
    matches!(r, Err(StoreError::Fault(Fault::Busy)))
}

fn is_pending(r: Result<Recovery, StoreError>, req: Request) -> bool {
    matches!(r, Ok(Recovery::Revalidate(x) | Recovery::NeedCancel(x)) if x == req)
}

fn pinned_coins(id: &str) -> Res<Vec<u8>> {
    let index = pinned(MANIFEST_FILE, MANIFEST_SHA256)?;
    let row = std::str::from_utf8(&index)?
        .lines()
        .find(|l| l.split('\t').next() == Some(id))
        .ok_or("missing case")?;
    let mut f = row.split('\t').skip(7);
    pinned(f.next().ok_or("coin file")?, f.next().ok_or("coin digest")?)
}

struct Durable {
    dir: PathBuf,
    store: Store,
    state: State,
}

impl Durable {
    fn create(label: &str) -> Res<Self> {
        let dir = std::env::temp_dir().join(format!("subcoin-v04-{}-{label}", std::process::id()));
        let (store, boot, image) = Store::create(&dir)?;
        let (state, eff) =
            State::open(&Host, boot, image, NOW).map_err(|e| format!("open {e:?}"))?;
        ensure(matches!(eff, Effect::Idle), "fresh open not idle")?;
        Ok(Self { dir, store, state })
    }

    fn open_with(dir: PathBuf, check: impl FnOnce(&Image) -> Res<()>) -> Res<(Self, Effect)> {
        let (store, boot, image) = Store::open(&dir)?;
        check(&image)?;
        let (state, eff) =
            State::open(&Host, boot, image, NOW).map_err(|e| format!("open {e:?}"))?;
        Ok((Self { dir, store, state }, eff))
    }

    fn close(self) -> PathBuf {
        self.dir
    }

    fn drive(&mut self, id: &str, stop_on_read: bool) -> Res<Effect> {
        let mut e = step(
            &mut self.state,
            Event::Submit {
                bytes: body(id)?,
                now: NOW,
            },
        );
        for _ in 0..8 {
            e = match e {
                Effect::Validate(job) => {
                    step(&mut self.state, Event::Done(Box::new(job.run(&Host))))
                }
                Effect::Read(p) if !stop_on_read => {
                    let r = self.store.pin_validation(*p)?.finish()?;
                    step(&mut self.state, Event::Read(r))
                }
                other => return Ok(other),
            };
        }
        Ok(e)
    }

    fn reserve(&mut self, e: Effect) -> Res<Write> {
        let Effect::Persist(res) = e else {
            return Err(format!("expected reserve, got {e:?}").into());
        };
        ensure(matches!(*res, Write::Reserve(_)), "not reserve permit")?;
        let r = self.store.persist(*res)?;
        ensure(r.result == ResultKind::Reserved, "expected reserved")?;
        let Effect::Persist(op) = step(&mut self.state, Event::Durable(r)) else {
            return Err("reserve did not yield op".into());
        };
        Ok(*op)
    }

    fn finish_accept(&mut self, e: Effect, kind: Kind) -> Res<Outcome> {
        let op = self.reserve(e)?;
        let r = self.store.persist(op)?;
        let ResultKind::Terminal(out) = &r.result else {
            return Err("expected terminal".into());
        };
        let out = **out;
        let done = step(&mut self.state, Event::Durable(r));
        ensure(
            out.kind == kind && matches!(done, Effect::Reply(Reply::Committed(o)) if o == out),
            "publish mismatch",
        )?;
        Ok(out)
    }

    fn accept(&mut self, id: &str, kind: Kind) -> Res<Outcome> {
        let e = self.drive(id, false)?;
        self.finish_accept(e, kind)
    }

    fn accept_chain(&mut self, from: u32, to: u32) -> Res<()> {
        for n in from..=to {
            self.accept(&format!("c{n:03}"), Kind::Apply)?;
        }
        Ok(())
    }

    fn plan_queries(&mut self, n: usize) -> Res<Vec<QueryPlan>> {
        (0..n)
            .map(|_| {
                self.state
                    .plan_query(Query::Tip)
                    .map_err(|e| format!("{e:?}").into())
            })
            .collect()
    }

    fn finish_query(&mut self, done: (QueryPlan, SnapshotReply)) -> Res<Answer> {
        let now = self.store.now_ms();
        self.state
            .finish_query(done.0, done.1, now)
            .map_err(|e| format!("{e:?}").into())
    }
}

fn reopen_and_cancel(
    d: Durable,
    pending: Request,
    tip: Tip,
    generation: u64,
) -> Res<(Durable, Outcome)> {
    let (mut d, eff) = Durable::open_with(d.close(), |img| {
        ensure(img.journal.pending == Some(pending), "missing pending")
    })?;
    let Effect::Persist(cancel) = eff else {
        return Err(format!("expected cancel, got {eff:?}").into());
    };
    ensure(
        matches!(*cancel, Write::Cancel(_)) && cancel.ticket().request == pending,
        "wrong cancel permit",
    )?;
    let r = d.store.persist(*cancel)?;
    let ResultKind::Terminal(out) = &r.result else {
        return Err("expected terminal cancel".into());
    };
    let out = **out;
    let done = step(&mut d.state, Event::Durable(r));
    ensure(
        out.kind == Kind::Cancel
            && out.request == pending
            && out.tip == tip
            && out.generation == generation
            && matches!(done, Effect::Idle | Effect::Reply(Reply::Committed(_)))
            && matches!(d.store.resolve(pending.sequence, pending.digest), Ok(Recovery::Replay(o)) if o == out),
        "cancel outcome mismatch",
    )?;
    Ok((d, out))
}

#[test]
fn leases_exhaustion_and_reopen_lock() -> Res<()> {
    let mut d = Durable::create("leases")?;
    let mut plans = d.plan_queries(34)?;
    let Effect::Read(read_plan) = d.drive("c001", true)? else {
        return Err("expected genesis read".into());
    };
    let p34 = plans.pop().ok_or("missing p34")?;
    let p33 = plans.pop().ok_or("missing p33")?;
    let mut queries = Vec::with_capacity(32);
    for p in plans {
        queries.push(d.store.pin(p)?);
    }
    ensure(pool_busy(d.store.pin(p33)), "33rd query pin must fail")?;
    let v1 = d.store.pin_validation((*read_plan).clone())?;
    let v2 = d.store.pin_validation((*read_plan).clone())?;
    ensure(
        pool_busy(d.store.pin_validation((*read_plan).clone())),
        "3rd validation pin must fail",
    )?;
    let released = queries.pop().ok_or("missing query")?;
    let ans = d.finish_query(released.finish()?)?;
    ensure(
        ans.tip == d.state.tip() && ans.value == Value::Tip,
        "released query mismatch",
    )?;
    queries.push(d.store.pin(p34)?);
    let a1 = v1.finish()?;
    let v3 = d.store.pin_validation(*read_plan)?;
    let a2 = v2.finish()?;
    ensure(
        a1.coins.is_some() && a1.coins == a2.coins,
        "validation read mismatch",
    )?;
    let dir = d.close();
    ensure(
        pool_busy(Store::open(&dir)),
        "reopen blocked by query and validation handles",
    )?;
    drop(queries);
    ensure(
        pool_busy(Store::open(&dir)),
        "reopen blocked by validation handle",
    )?;
    drop(v3);
    let (reopened, _, _) = Store::open(&dir)?;
    drop(reopened);
    Ok(())
}

#[test]
fn fork_publication_overlapping_pins_and_reopen_coins() -> Res<()> {
    fork_case(false)?;
    fork_case(true)
}
fn fork_case(rebuild: bool) -> Res<()> {
    let mut expected = Driver::fork()?;
    let (y_key, y_coin) = expected
        .disk
        .coins
        .iter()
        .find(|(_, c)| !c.coinbase)
        .map(|(k, c)| (*k, c.clone()))
        .ok_or("missing Y")?;
    let mut d = Durable::create(if rebuild {
        "fork-rebuild"
    } else {
        "fork-delta"
    })?;
    d.accept_chain(1, 100)?;
    d.accept("a101", Kind::Apply)?;
    d.accept("b101", Kind::Catalog)?;
    let (mut d, eff) = Durable::open_with(d.close(), |img| {
        ensure(img.coins == expected.disk.coins, "fork coins mismatch")
    })?;
    let (before_tip, before_gen) = (d.state.tip(), d.state.generation());
    ensure(
        matches!(eff, Effect::Idle)
            && before_tip == expected.state.tip()
            && before_gen == expected.state.generation(),
        "fork reopen",
    )?;
    if rebuild {
        d.state.without_undo().map_err(|e| format!("{e:?}"))?;
    }
    let old_h = d.store.pin(
        d.state
            .plan_query(Query::Coin(y_key))
            .map_err(|e| format!("{e:?}"))?,
    )?;
    ensure(
        matches!(
            d.drive("inv_dblspend_102", false)?,
            Effect::Reply(Reply::Reject("bad-txns-inputs-missingorspent"))
        ) && d.state.tip() == before_tip
            && d.state.generation() == before_gen,
        "invalid sibling mismatch",
    )?;
    let mut next = d.drive("c102", false)?;
    if rebuild {
        for cursor in 0..102 {
            let op = d.reserve(next)?;
            ensure(
                matches!(&op,Write::Stage(p) if p.payload().rebuild && p.payload().cursor==cursor),
                "missing rebuild step",
            )?;
            let receipt = d.store.persist(op)?;
            next = step(&mut d.state, Event::Durable(receipt));
            ensure(
                d.state.tip() == before_tip && d.state.generation() == before_gen,
                "staging visible",
            )?;
        }
    }
    let c102 = d.finish_accept(next, Kind::Apply)?;
    expected.accept("c102", Kind::Apply)?;
    let cur_h = d.store.pin(
        d.state
            .plan_query(Query::Coin(y_key))
            .map_err(|e| format!("{e:?}"))?,
    )?;
    let cur_a = d.finish_query(cur_h.finish()?)?;
    let old_a = d.finish_query(old_h.finish()?)?;
    ensure(
        cur_a.tip == c102.tip
            && cur_a.generation == c102.generation
            && cur_a.value == Value::Coin(None),
        "current pin",
    )?;
    ensure(
        old_a.tip == before_tip
            && old_a.generation == before_gen
            && old_a.value == Value::Coin(Some(y_coin)),
        "old pin",
    )?;
    let (d, eff) = Durable::open_with(d.close(), |img| {
        ensure(
            img.coins == expected.disk.coins
                && encode_coins(Context::genesis().tip(), img.tip.hash, &img.coins)?
                    == pinned_coins("c102")?,
            "reopened c102 coins mismatch",
        )
    })?;
    ensure(
        matches!(eff, Effect::Idle)
            && d.state.tip() == c102.tip
            && d.state.generation() == c102.generation,
        "c102 reopen",
    )
}

#[test]
fn lost_replies_cancel_replay_and_conflict() -> Res<()> {
    let mut d = Durable::create("recovery")?;
    let genesis = d.state.tip();
    let Effect::Persist(unwritten) = d.drive("c001", false)? else {
        return Err("expected reserve".into());
    };
    let req0 = unwritten.ticket().request;
    ensure(
        matches!(*unwritten, Write::Reserve(_))
            && matches!(
                d.store.resolve(req0.sequence, req0.digest),
                Ok(Recovery::Fresh)
            )
            && matches!(step(&mut d.state, Event::Uncertain(unwritten.ticket())), Effect::Reconcile(r) if r == req0),
        "before-reserve mismatch",
    )?;
    let (mut d, eff) = Durable::open_with(d.close(), |img| {
        ensure(
            img.journal.pending.is_none() && img.tip == genesis && img.generation == 1,
            "unwritten reserve leaked",
        )
    })?;
    ensure(
        matches!(eff, Effect::Idle)
            && matches!(
                d.store.resolve(req0.sequence, req0.digest),
                Ok(Recovery::Fresh)
            )
            && matches!(
                d.store.persist(*unwritten),
                Err(StoreError::Fault(Fault::Fenced))
            ),
        "reopen after unwritten reserve mismatch",
    )?;
    let Effect::Persist(res1) = d.drive("c001", false)? else {
        return Err("expected reserve 1".into());
    };
    let t_res1 = res1.ticket();
    let req1 = t_res1.request;
    let r1 = d.store.persist(*res1)?;
    let mut bad1 = req1.digest;
    bad1[0] ^= 1;
    ensure(
        r1.result == ResultKind::Reserved
            && is_pending(d.store.resolve(req1.sequence, req1.digest), req1)
            && matches!(
                d.store.resolve(req1.sequence, bad1),
                Err(StoreError::Fault(Fault::Conflict))
            )
            && matches!(step(&mut d.state, Event::Uncertain(t_res1)), Effect::Reconcile(r) if r == req1),
        "after-reserve mismatch",
    )?;
    let (mut d, cancel1) = reopen_and_cancel(d, req1, genesis, 1)?;
    let e2 = d.drive("c001", false)?;
    let app2 = d.reserve(e2)?;
    let t_app2 = app2.ticket();
    let req2 = t_app2.request;
    ensure(
        matches!(app2, Write::Apply(_))
            && is_pending(d.store.resolve(req2.sequence, req2.digest), req2)
            && matches!(step(&mut d.state, Event::Uncertain(t_app2)), Effect::Reconcile(r) if r == req2),
        "before-apply mismatch",
    )?;
    let (mut d, _) = reopen_and_cancel(d, req2, genesis, 1)?;
    let e3 = d.drive("c001", false)?;
    let app3 = d.reserve(e3)?;
    let t_app3 = app3.ticket();
    let req3 = t_app3.request;
    let committed = d.store.persist(app3)?;
    let ResultKind::Terminal(o_c1) = committed.result else {
        return Err("expected terminal apply".into());
    };
    let o_c1 = *o_c1;
    ensure(
        o_c1.kind == Kind::Apply
            && d.state.tip() == genesis
            && matches!(d.store.resolve(req3.sequence, req3.digest), Ok(Recovery::Replay(o)) if o == o_c1)
            && matches!(step(&mut d.state, Event::Uncertain(t_app3)), Effect::Reconcile(r) if r == req3),
        "after-apply mismatch",
    )?;
    let (mut d, eff) = Durable::open_with(d.close(), |img| {
        ensure(
            img.journal.pending.is_none()
                && img.tip == o_c1.tip
                && img.generation == o_c1.generation,
            "apply missing",
        )
    })?;
    ensure(
        matches!(eff, Effect::Idle)
            && d.state.tip() == o_c1.tip
            && d.state.generation() == o_c1.generation,
        "reopen after apply",
    )?;
    let o_c2 = d.accept("c002", Kind::Apply)?;
    ensure(
        matches!(d.store.resolve(req3.sequence, req3.digest), Ok(Recovery::Replay(o)) if o == o_c1)
            && matches!(d.store.resolve(req1.sequence, req1.digest), Ok(Recovery::Replay(o)) if o == cancel1)
            && matches!(d.store.resolve(o_c2.request.sequence, o_c2.request.digest), Ok(Recovery::Replay(o)) if o == o_c2)
            && matches!(
                d.store.resolve(req3.sequence, o_c2.request.digest),
                Err(StoreError::Fault(Fault::Conflict))
            )
            && matches!(
                d.store.resolve(o_c2.request.sequence, req3.digest),
                Err(StoreError::Fault(Fault::Conflict))
            )
            && matches!(
                d.store.resolve(req1.sequence, bad1),
                Err(StoreError::Fault(Fault::Conflict))
            ),
        "replay or conflict mismatch",
    )
}
