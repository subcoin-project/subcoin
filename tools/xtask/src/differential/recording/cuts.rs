//! Exit a child without dropping its SQLite handles. This tests process loss, not power failure.
use super::{
    Driver, Effect, Event, Host, Kind, NOW, Outcome, Query, Recovery, Reply, Res, ResultKind,
    State, body, encode_coins, step,
};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::Path,
    process::{self, Command},
    time::{Duration, Instant},
};
use subcoin_storage::Store;

const CUTS: [&str; 4] = ["proposal", "reserved", "committed", "acknowledged"];
const STOP: i32 = 86;

fn drive(state: &mut State, store: &Store, mut e: Effect, cut: &str) -> Res<Outcome> {
    for _ in 0..12 {
        e = match e {
            Effect::Validate(job) => step(state, Event::Done(Box::new(job.run(&Host)))),
            Effect::Read(p) => {
                let r = store.pin_validation(*p)?.finish()?;
                step(state, Event::Read(r))
            }
            Effect::Persist(p) => {
                if cut == "proposal" {
                    process::exit(STOP)
                }
                let r = store.persist(*p)?;
                if matches!(
                    (cut, &r.result),
                    ("reserved", ResultKind::Reserved) | ("committed", ResultKind::Terminal(_))
                ) {
                    process::exit(STOP)
                }
                step(state, Event::Durable(r))
            }
            Effect::Reply(Reply::Committed(o)) => {
                if cut == "acknowledged" {
                    process::exit(STOP)
                }
                return Ok(o);
            }
            other => return Err(format!("unexpected effect {other:?}").into()),
        }
    }
    Err("recording step bound".into())
}

pub fn child(cut: &str) -> Res<()> {
    if !CUTS.contains(&cut) {
        return Err("unknown cut".into());
    }
    let (store, boot, image) = Store::create(Path::new(cut))?;
    let (mut state, init) = State::open(&Host, boot, image, NOW).map_err(|e| format!("{e:?}"))?;
    if !matches!(init, Effect::Idle) {
        return Err("genesis recovery".into());
    }
    for i in 1..=103 {
        let id = match i {
            101 => "a101".into(),
            102 => "b101".into(),
            103 => "c102".into(),
            _ => format!("c{i:03}"),
        };
        let e = step(
            &mut state,
            Event::Submit {
                bytes: body(&id)?,
                now: NOW,
            },
        );
        let o = drive(&mut state, &store, e, if i == 103 { cut } else { "" })?;
        if o.request.sequence != i || o.kind != if i == 102 { Kind::Catalog } else { Kind::Apply } {
            return Err("wrong pre-cut trace".into());
        }
    }
    Err("missed storage cut".into())
}

fn interrupt(dir: &Path, cut: &str) -> Res<()> {
    let mut child = Command::new(env::current_exe()?)
        .current_dir(dir)
        .args(["storage-child", cut])
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.code() == Some(STOP) => return Ok(()),
            Ok(Some(status)) => return Err(format!("unreached {cut} {status}").into()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                child.wait()?;
                return Err(format!("stalled {cut}").into());
            }
        }
    }
}

pub fn check() -> Res<()> {
    let root = env::temp_dir().join(format!("subcoin-cuts-{}", process::id()));
    fs::create_dir(&root)?;
    let mut reference = Driver::fork()?;
    let a = reference.disk.clone();
    reference.accept("c102", Kind::Apply)?;
    reference.compare("c102")?;
    let operation = reference.trace.last().ok_or("missing C")?;
    for cut in CUTS {
        interrupt(&root, cut)?;
        let (store, boot, image) = Store::open(&root.join(cut))?;
        let committed = matches!(cut, "committed" | "acknowledged");
        let expected = if committed { &reference.disk } else { &a };
        if image.generation != expected.generation
            || image.tip != expected.tip
            || image.coins != expected.coins
            || image.journal.pending
                != if cut == "reserved" {
                    Some(operation.request)
                } else {
                    None
                }
        {
            return Err(format!("mixed state at {cut}").into());
        }
        let bytes = encode_coins(image.genesis, image.tip.hash, &image.coins)?;
        let (mut state, init) =
            State::open(&Host, boot, image, NOW).map_err(|e| format!("reopen {cut} {e:?}"))?;
        let retry = if cut == "reserved" {
            let cancel = drive(&mut state, &store, init, "")?;
            if cancel.kind != Kind::Cancel {
                return Err("pending operation published".into());
            }
            Recovery::Replay(cancel)
        } else {
            if !matches!(init, Effect::Idle) {
                return Err("unexpected recovery effect".into());
            }
            if committed {
                Recovery::Replay(*operation)
            } else {
                Recovery::Fresh
            }
        };
        if store.resolve(operation.request.sequence, operation.request.digest)? != retry {
            return Err(format!("wrong retry {cut}").into());
        }
        let plan = state.plan_query(Query::Tip).map_err(|e| format!("{e:?}"))?;
        let (plan, r) = store.pin(plan)?.finish()?;
        let answer = state
            .finish_query(plan, r, store.now_ms())
            .map_err(|e| format!("{e:?}"))?;
        if (answer.generation, answer.tip) != (expected.generation, expected.tip) {
            return Err("restart query".into());
        }
        println!(
            "cut={cut} initial={} expected={} observed={} height={} coins={} sha256={:x}",
            a.generation,
            expected.generation,
            answer.generation,
            answer.tip.height,
            expected.coins.len(),
            Sha256::digest(bytes)
        );
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn durable_stages_are_private_and_abandoned_on_restart() {
    use super::tests::alternate;
    use subcoin_chainstate::Write;
    use subcoin_consensus::{Context, Crypto};
    let root = env::temp_dir().join(format!("subcoin-stage-{}", process::id()));
    let (s, boot, image) = Store::create(&root).unwrap();
    let (mut state, _) = State::open(&Host, boot, image, NOW).unwrap();
    let mut parent = Context::genesis().tip();
    for h in 1..=34 {
        let bytes = if h <= 17 {
            body(&format!("c{h:03}")).unwrap()
        } else {
            let b = alternate(h - 17, parent);
            parent = Host.sha256d(&b[..80]);
            b
        };
        let e = step(&mut state, Event::Submit { bytes, now: NOW });
        let o = drive(&mut state, &s, e, "").unwrap();
        assert_eq!(o.kind, if h <= 17 { Kind::Apply } else { Kind::Catalog });
    }
    let old = state.tip();
    let target = alternate(18, parent);
    let mut s = s;
    for attempt in 0..2 {
        let mut e = step(
            &mut state,
            Event::Submit {
                bytes: target.clone(),
                now: NOW,
            },
        );
        let mut staged = 0;
        for _ in 0..80 {
            e = match e {
                Effect::Validate(job) => step(&mut state, Event::Done(Box::new(job.run(&Host)))),
                Effect::Read(r) => step(
                    &mut state,
                    Event::Read(s.pin_validation(*r).unwrap().finish().unwrap()),
                ),
                Effect::Persist(p) => {
                    let is_stage = matches!(*p, Write::Stage(_));
                    if attempt == 0 && staged == 14 && is_stage {
                        let pending = p.ticket();
                        drop(s);
                        let (new, boot, image) = Store::open(&root).unwrap();
                        assert_eq!(image.tip, old);
                        assert_eq!(image.journal.pending, Some(pending.request));
                        assert_eq!(image.coins.len(), 17);
                        let (fresh, cancel) = State::open(&Host, boot, image, NOW).unwrap();
                        state = fresh;
                        s = new;
                        assert!(s.persist(*p).is_err());
                        let o = drive(&mut state, &s, cancel, "").unwrap();
                        assert_eq!(o.kind, Kind::Cancel);
                        assert_eq!(
                            s.resolve(pending.request.sequence, pending.request.digest)
                                .unwrap(),
                            Recovery::Replay(o)
                        );
                        break;
                    }
                    let r = s.persist(*p).unwrap();
                    if is_stage {
                        staged += 1;
                        let q = state.plan_query(Query::Tip).unwrap();
                        let (q, reply) = s.pin(q).unwrap().finish().unwrap();
                        let a = state.finish_query(q, reply, s.now_ms()).unwrap();
                        assert_eq!((a.generation, a.tip), (35, old));
                    }
                    step(&mut state, Event::Durable(r))
                }
                Effect::Reply(Reply::Committed(o)) => {
                    assert_eq!(o.kind, Kind::Apply);
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(staged, if attempt == 0 { 14 } else { 35 });
    }
    assert_eq!(state.tip().height, 18);
    drop(s);
    let (_, boot, image) = Store::open(&root).unwrap();
    assert_eq!((image.coins.len(), image.generation), (18, 36));
    assert_eq!(
        State::open(&Host, boot, image, NOW).unwrap().0.tip(),
        state.tip()
    );
}
