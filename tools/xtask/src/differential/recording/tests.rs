use super::*;
use subcoin_chainstate::Fault;
use subcoin_consensus::{Coin, Crypto, Hash};

fn first() -> Event {
    Event::Submit {
        bytes: body("c001").unwrap(),
        now: NOW,
    }
}

#[test]
fn stale_validation_does_not_cancel_the_live_job() {
    let mut d = Driver::new();
    let Effect::Validate(job) = step(&mut d.state, first()) else {
        panic!()
    };
    let stale = job.run(&Host);
    let (mut fresh, _) = State::open(&Host, 2, d.disk.clone(), NOW).unwrap();
    let Effect::Validate(live) = step(&mut fresh, first()) else {
        panic!()
    };
    assert_eq!(live.id(), stale.id());
    assert!(matches!(
        step(&mut fresh, Event::Done(Box::new(stale))),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    let Effect::Read(plan) = step(&mut fresh, Event::Done(Box::new(live.run(&Host)))) else {
        panic!()
    };
    let good = d.read(&plan);
    let mut stale = good.clone();
    stale.request.boot = 1;
    assert!(matches!(
        step(&mut fresh, Event::Read(stale)),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    let Effect::Validate(resume) = step(&mut fresh, Event::Read(good.clone())) else {
        panic!()
    };
    assert!(matches!(
        step(&mut fresh, Event::Read(good)),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    assert!(matches!(
        step(&mut fresh, Event::Done(Box::new(resume.run(&Host)))),
        Effect::Persist(_)
    ));
}

#[test]
fn capacity_cancellation_and_false_coin() {
    let mut d = Driver::new();
    let Effect::Validate(one) = step(&mut d.state, first()) else {
        panic!()
    };
    let Effect::Validate(two) = step(&mut d.state, first()) else {
        panic!()
    };
    assert!(matches!(
        step(&mut d.state, first()),
        Effect::Reply(Reply::Failed(Fault::Busy))
    ));
    step(&mut d.state, Event::CancelJob(one.id()));
    assert!(matches!(
        step(&mut d.state, Event::Done(Box::new(one.run(&Host)))),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    let Effect::Read(read) = step(&mut d.state, Event::Done(Box::new(two.run(&Host)))) else {
        panic!()
    };
    let mut reply = d.read(&read);
    reply.coins.as_mut().unwrap()[0].1 = Some(Coin {
        height: 1,
        sats: 100,
        coinbase: true,
        script: vec![81],
    });
    assert!(matches!(
        step(&mut d.state, Event::Read(reply)),
        Effect::Reply(Reply::Failed(Fault::Corrupt))
    ));
    d.accept("c001", Kind::Apply).unwrap();
}

#[test]
fn rolled_back_reserve_does_not_mint_a_permit_on_redelivery() {
    let mut d = Driver::new();
    let Effect::Persist(p) = d.propose("c001").unwrap() else {
        panic!()
    };
    let old = p.ticket();
    assert!(matches!(
        step(&mut d.state, first()),
        Effect::Reply(Reply::Failed(Fault::Busy))
    ));
    assert!(matches!(
        receipt(&mut d.state, old, ResultKind::RolledBack),
        Effect::Reply(Reply::Failed(Fault::Unavailable))
    ));
    let next = d.propose("c001").unwrap();
    assert!(matches!(
        receipt(&mut d.state, old, ResultKind::Reserved),
        Effect::Idle
    ));
    let op = d.reserve(next).unwrap();
    assert_eq!(old.request, op.ticket().request);
    let Effect::Persist(cancel) = receipt(&mut d.state, op.ticket(), ResultKind::RolledBack) else {
        panic!()
    };
    assert!(matches!(*cancel, Write::Cancel(_)));
    let t = cancel.ticket();
    let cancelled = d.record(*cancel).unwrap();
    assert!(
        matches!(receipt(&mut d.state,t,ResultKind::Terminal(Box::new(cancelled))),Effect::Reply(Reply::Committed(r)) if r.kind==Kind::Cancel)
    );
    assert_eq!(d.state.tip().height, 0);
}

#[test]
fn lost_reply_reconciles_without_reapplying() {
    let mut d = Driver::new();
    let e = d.propose("c001").unwrap();
    let op = d.reserve(e).unwrap();
    let t = op.ticket();
    let mut pending = d.disk.clone();
    let o = d.record(op).unwrap();
    assert!(matches!(step(&mut d.state,Event::Uncertain(t)),Effect::Reconcile(r) if r==o.request));
    assert!(matches!(d.state.plan_query(Query::Tip), Err(Fault::Fenced)));
    let (fresh, fx) = State::open(&Host, 2, d.disk.clone(), NOW).unwrap();
    assert!(matches!(fx, Effect::Idle));
    d.state = fresh;
    d.accept("c002", Kind::Apply).unwrap();
    assert_eq!(
        d.state.resolve(1, o.request.digest),
        Ok(Recovery::Replay(o))
    );
    assert_eq!(d.state.resolve(1, [0; 32]), Err(Fault::Conflict));
    assert!(matches!(
        receipt(&mut d.state, t, ResultKind::Terminal(Box::new(o))),
        Effect::Idle
    ));
    assert_eq!(d.state.tip().height, 2);
    let mut corrupt = d.disk.clone();
    corrupt.coins.clear();
    assert!(matches!(
        State::open(&Host, 3, corrupt, NOW),
        Err(Fault::Corrupt)
    ));
    let (mut reopened, e) = State::open(&Host, 3, pending.clone(), NOW).unwrap();
    let Effect::Persist(c) = e else { panic!() };
    assert!(matches!(*c, Write::Cancel(_)));
    assert!(reopened.plan_query(Query::Tip).is_err());
    let cancel = Outcome {
        request: t.request,
        kind: Kind::Cancel,
        generation: pending.generation,
        tip: pending.tip,
    };
    assert!(
        matches!(receipt(&mut reopened,c.ticket(),ResultKind::Terminal(Box::new(cancel))),Effect::Reply(Reply::Committed(r)) if r==cancel)
    );
    assert!(reopened.plan_query(Query::Tip).is_ok());
    pending.journal.pending = None;
    assert!(State::open(&Host, 4, pending, NOW).is_err());
}

pub(super) fn alternate(n: u32, parent: Hash) -> Vec<u8> {
    let mut b = body(&format!("c{n:03}")).unwrap();
    b[4..36].copy_from_slice(&parent);
    let tag = 122 + b[122] as usize;
    assert_eq!(b[tag], 0x42);
    b[tag] = 0x57;
    let id = Host.sha256d(&b[81..]);
    b[36..68].copy_from_slice(&id);
    for nonce in 0u32..256 {
        b[76..80].copy_from_slice(&nonce.to_le_bytes());
        if Host.sha256d(&b[..80])[31] < 127 {
            return b;
        }
    }
    panic!("failed to mine the tiny regtest fixture")
}

#[test]
fn reorg_from_genesis_stages_each_step_then_publishes_once() {
    let mut d = Driver::new();
    for h in 1..=17 {
        d.accept(&format!("c{h:03}"), Kind::Apply).unwrap();
    }
    let old = d.state.tip();
    let mut parent = Context::genesis().tip();
    for h in 1..=17 {
        let b = alternate(h, parent);
        parent = Host.sha256d(&b[..80]);
        let e = d.submit(b).unwrap();
        let op = d.reserve(e).unwrap();
        let t = op.ticket();
        let o = d.record(op).unwrap();
        assert_eq!(o.kind, Kind::Catalog);
        assert!(matches!(
            receipt(&mut d.state, t, ResultKind::Terminal(Box::new(o))),
            Effect::Reply(Reply::Committed(_))
        ));
    }
    let g = d.state.generation();
    let mut e = d.submit(alternate(18, parent)).unwrap();
    #[derive(Default)]
    struct Measured(std::cell::Cell<usize>);
    impl Crypto for Measured {
        fn sha256d(&self, data: &[u8]) -> Hash {
            self.0.set(self.0.get() + data.len());
            Host.sha256d(data)
        }
    }
    let measured = Measured::default();
    for cursor in 0..35 {
        let op = d.reserve(e).unwrap();
        let t = op.ticket();
        let Write::Stage(p) = &op else {
            panic!("expected private step")
        };
        assert_eq!(p.payload().cursor, cursor);
        assert_eq!(p.payload().namespace, 35);
        let o = d.record(op).unwrap();
        e = d.state.step(
            &measured,
            Event::Durable(Receipt {
                ticket: t,
                result: ResultKind::Terminal(Box::new(o)),
            }),
        );
        assert_eq!((d.state.generation(), d.state.tip()), (g, old));
    }
    let bytes = measured.0.get();
    eprintln!("{bytes} bytes hashed across 35 cursor advances");
    assert!(
        bytes > 0 && bytes <= 35 * 256,
        "{bytes} bytes hashed across 35 cursor advances"
    );
    let op = d.reserve(e).unwrap();
    let Write::Apply(p) = &op else { panic!() };
    assert_eq!(p.payload().staged, Some(35));
    let t = op.ticket();
    let o = d.record(op).unwrap();
    assert!(matches!(
        receipt(&mut d.state, t, ResultKind::Terminal(Box::new(o))),
        Effect::Reply(Reply::Committed(_))
    ));
    assert_eq!((d.state.generation(), d.state.tip().height), (g + 1, 18));
    assert_eq!(
        State::open(&Host, 2, d.disk.clone(), NOW).unwrap().0.tip(),
        o.tip
    );
    for i in [17, 34, 53, 69] {
        let mut bad = d.disk.clone();
        bad.journal.outcomes[i].request.digest[0] ^= 1;
        assert!(
            matches!(State::open(&Host, 3, bad, NOW), Err(Fault::Corrupt)),
            "entry {i}"
        );
    }
}

#[test]
fn stale_read_data_cannot_retire_a_live_request() {
    let mut d = Driver::new();
    let Effect::Validate(job) = step(&mut d.state, first()) else {
        panic!()
    };
    let Effect::Read(p) = step(&mut d.state, Event::Done(Box::new(job.run(&Host)))) else {
        panic!()
    };
    let good = d.read(&p);
    let mut wrong = good.clone();
    wrong.request.digest[0] ^= 1;
    wrong.coins.as_mut().unwrap()[0].1 = Some(Coin {
        height: 1,
        sats: 1,
        coinbase: true,
        script: vec![81],
    });
    assert!(matches!(
        step(&mut d.state, Event::Read(wrong)),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    let mut wrong = good.clone();
    wrong.request.keys.clear();
    assert!(matches!(
        step(&mut d.state, Event::Read(wrong)),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    let mut wrong = good.clone();
    wrong.coins.as_mut().unwrap().clear();
    assert!(matches!(
        step(&mut d.state, Event::Read(wrong)),
        Effect::Reply(Reply::Failed(Fault::Stale))
    ));
    assert!(matches!(
        step(&mut d.state, Event::Read(good)),
        Effect::Validate(_)
    ));
}

#[test]
fn unresolved_reservation_fences_lookup() {
    let mut d = Driver::new();
    let Effect::Persist(p) = d.propose("c001").unwrap() else {
        panic!()
    };
    let ticket = p.ticket();
    assert!(matches!(
        step(&mut d.state, Event::Uncertain(ticket)),
        Effect::Reconcile(_)
    ));
    assert_eq!(
        d.state
            .resolve(ticket.request.sequence, ticket.request.digest),
        Err(Fault::Fenced)
    );
}

#[test]
fn restart_rejects_relabelled_publication() {
    let mut d = Driver::new();
    d.accept("c001", Kind::Apply).unwrap();
    d.disk.journal.outcomes[0].request.digest[0] ^= 1;
    assert!(matches!(
        State::open(&Host, 2, d.disk, NOW),
        Err(Fault::Corrupt)
    ));
}

#[test]
fn disconnected_output_cannot_fall_through_to_the_active_view() {
    let mut d = Driver::fork().unwrap();
    let y = d
        .disk
        .coins
        .iter()
        .find(|(_, coin)| !coin.coinbase)
        .unwrap()
        .0;
    let mut bytes = body("inv_dblspend_102").unwrap();
    // Replace X with Y and lower the reward for the smaller fee.
    assert_eq!(bytes.len(), 207);
    let split = bytes.len() - 61;
    bytes[split + 5..split + 37].copy_from_slice(&y.txid);
    bytes[split - 14..split - 6].copy_from_slice(&5_000_000_000u64.to_le_bytes());
    let left = Host.sha256d(&bytes[81..split]);
    let right = Host.sha256d(&bytes[split..]);
    let root = Host.sha256d(&[left, right].concat());
    bytes[36..68].copy_from_slice(&root);
    for nonce in 0u32..256 {
        bytes[76..80].copy_from_slice(&nonce.to_le_bytes());
        if Host.sha256d(&bytes[..80])[31] < 127 {
            assert!(
                matches!(
                    d.submit(bytes).unwrap(),
                    Effect::Reply(Reply::Reject("bad-txns-inputs-missingorspent"))
                ),
                "disconnected Y became live"
            );
            return;
        }
    }
    panic!("fixture nonce");
}

#[test]
fn admission_visits_each_side_body_once_until_restart() {
    #[derive(Default)]
    struct Visits(std::cell::RefCell<BTreeMap<Hash, usize>>);
    impl Crypto for Visits {
        fn sha256d(&self, bytes: &[u8]) -> Hash {
            let h = Host.sha256d(bytes);
            if bytes.len() == 80 {
                *self.0.borrow_mut().entry(h).or_default() += 1;
            }
            h
        }
    }
    fn submit(d: &mut Driver, crypto: &Visits, bytes: Vec<u8>) -> Effect {
        let mut e = d.state.step(crypto, Event::Submit { bytes, now: NOW });
        for _ in 0..3 {
            let event = match e {
                Effect::Validate(j) => Event::Done(Box::new(j.run(crypto))),
                Effect::Read(p) => Event::Read(d.read(&p)),
                other => return other,
            };
            e = d.state.step(crypto, event);
        }
        e
    }
    for rebuild in [false, true] {
        let mut d = Driver::new();
        for h in 1..=17 {
            d.accept(&format!("c{h:03}"), Kind::Apply).unwrap();
        }
        if rebuild {
            d.state.without_undo().unwrap();
        }
        let mut parent = Context::genesis().tip();
        let visits = Visits::default();
        let mut side = Vec::new();
        for h in 1..=18 {
            let bytes = alternate(h, parent);
            if h == 12 {
                let mut invalid = bytes.clone();
                invalid.pop();
                assert!(matches!(
                    submit(&mut d, &visits, invalid),
                    Effect::Reply(Reply::Reject(_) | Reply::Unsupported(_))
                ));
                visits.0.borrow_mut().remove(&Host.sha256d(&bytes[..80]));
            }
            if h == 18 {
                let (mut state, Effect::Idle) = State::open(&Host, 2, d.disk.clone(), NOW).unwrap()
                else {
                    panic!("reopen")
                };
                if rebuild {
                    state.without_undo().unwrap();
                }
                let mut cold = Driver {
                    state,
                    disk: d.disk.clone(),
                    trace: vec![],
                };
                let after = Visits::default();
                assert!(matches!(
                    submit(&mut cold, &after, bytes.clone()),
                    Effect::Persist(_)
                ));
                assert!(side.iter().all(|h| after.0.borrow().contains_key(h)));
            }
            parent = Host.sha256d(&bytes[..80]);
            side.push(parent);
            let mut e = submit(&mut d, &visits, bytes);
            loop {
                let op = d.reserve(e).unwrap();
                let t = op.ticket();
                let o = d.record(op).unwrap();
                e = receipt(&mut d.state, t, ResultKind::Terminal(Box::new(o)));
                if o.kind != Kind::Stage {
                    assert_eq!(o.kind, if h < 18 { Kind::Catalog } else { Kind::Apply });
                    assert!(matches!(e, Effect::Reply(Reply::Committed(_))));
                    break;
                }
            }
        }
        for h in side {
            assert_eq!(visits.0.borrow().get(&h), Some(&1), "rebuild={rebuild}");
        }
        assert_eq!(d.state.tip().hash, parent);
        assert_eq!(
            State::open(&Host, 3, d.disk, NOW).unwrap().0.tip(),
            d.state.tip()
        );
    }
}
