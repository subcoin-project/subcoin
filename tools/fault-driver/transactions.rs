// Compiled only in the isolated copy made by transaction-cuts.py.
use super::super::config::Item;
use super::*;
use crate::btc::{Context, Crypto};
use std::{env, fs};

fn fixture() -> Plan {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/regtest/plain/manifest.tsv")
        .canonicalize()
        .unwrap();
    let mut plan = Plan::load(&manifest, "fork").unwrap();
    plan.items.truncate(17);
    let mut parent = Context::genesis().tip();
    for i in 0..18 {
        let mut b = if i < 17 {
            plan.items[i].bytes.clone()
        } else {
            Plan::load(&manifest, "fork").unwrap().items[i]
                .bytes
                .clone()
        };
        b[4..36].copy_from_slice(&parent);
        let tag = 122 + usize::from(b[122]);
        assert_eq!(b[tag], 0x42);
        b[tag] = 0x57;
        let txid = Hashing.sha256d(&b[81..]);
        b[36..68].copy_from_slice(&txid);
        parent = (0..256u32)
            .find_map(|n| {
                b[76..80].copy_from_slice(&n.to_le_bytes());
                let h = Hashing.sha256d(&b[..80]);
                (h[31] < 127).then_some(h)
            })
            .unwrap();
        plan.items.push(Item {
            id: format!("alt{i}"),
            digest: hash(&b),
            bytes: b,
        });
    }
    plan
}

#[test]
fn cut_case() {
    let role = env::var("CUT_ROLE").unwrap();
    let plan = fixture();
    let root = std::path::PathBuf::from(env::var_os("CUT_WORK").unwrap());
    let dir = root.join("db");
    let mut trace = Trace::create(&root.join(format!("{role}.trace"))).unwrap();
    let opened = Driver::open(&dir, "fork", &plan, &mut trace);
    if role == "cancel-fence" {
        assert!(matches!(opened, Err(e) if e.to_string().contains("exclusive reopen required")));
        return;
    }
    let (mut d, cursor) = opened.unwrap();
    if role == "trace-only" {
        fill_trace(&mut trace, d.position(), &root);
        d.shutdown().unwrap();
        assert!(matches!(
            db::Store::open(&dir),
            Err(db::StoreError::Fault(sc::Fault::Busy))
        ));
        fs::write(root.join("draining"), b"").unwrap();
        trace.finish().unwrap();
        panic!("stalled trace escaped shutdown");
    }
    if role.starts_with("stall-") {
        return stall(d, &mut trace, &plan, &role, &root);
    }
    let rebuild = env::var("CUT_MODE").unwrap() == "rebuild";
    if rebuild {
        d.state.without_undo().unwrap();
    }
    if role == "pin" {
        d.pin(201, &mut trace).unwrap();
        panic!("pin cut not reached");
    }
    let end = match role.as_str() {
        "prepare33" => 33,
        "prepare" => 34,
        _ => 35,
    };
    assert!(cursor <= end);
    let stale = role == "recover" && root.join("catalog-34.ticket").try_exists().unwrap();
    if stale {
        assert_eq!(cursor, 34);
    }
    for (index, item) in plan.items[cursor..end].iter().enumerate() {
        if stale {
            submit_with_stale(&mut d, item, &root, &mut trace);
            continue;
        }
        let out = d.submit(
            item.bytes.clone(),
            (cursor + index + 1) as u64,
            item.digest,
            &mut trace,
        );
        if role == "close-lost" {
            assert!(
                out.unwrap_err()
                    .to_string()
                    .contains("exclusive reopen required")
            );
            assert!(d.state.fenced());
            return;
        }
        if role == "fence" {
            assert!(
                out.unwrap_err()
                    .to_string()
                    .contains("exclusive reopen required")
            );
            assert!(d.state.fenced());
            assert!(d.begin_pin(201, &mut trace).is_err());
            assert!(matches!(
                d.submit(item.bytes.clone(), 202, item.digest, &mut trace)
                    .unwrap(),
                sc::Reply::Failed(sc::Fault::Fenced)
            ));
            assert!(db::Store::open(&dir).is_err());
            d.shutdown().unwrap();
            trace.finish().unwrap();
            return;
        }
        assert!(matches!(out.unwrap(), sc::Reply::Committed(_)));
    }
    assert_eq!(d.position().0, 1 + end as u64);
    assert_eq!(d.position().1.height, if end < 35 { 17 } else { 18 });
    d.shutdown().unwrap();
    trace.finish().unwrap();
    let (store, boot, image) = db::Store::open(&dir).unwrap();
    assert!(image.journal.pending.is_none());
    assert_eq!(image.generation, 1 + end as u64);
    assert_eq!(image.blocks.len(), end);
    for (i, (stored, item)) in image.blocks.iter().zip(&plan.items[..end]).enumerate() {
        assert_eq!(stored.bytes, item.bytes);
        assert_eq!(stored.rebuilt, rebuild && i == 34);
    }
    assert_eq!(image.coins.len(), if end < 35 { 17 } else { 18 });
    let outcomes = image.journal.outcomes.clone();
    let (state, e) = sc::State::open(&Hashing, boot, image, NOW).unwrap();
    assert!(matches!(e, sc::Effect::Idle));
    let mut report = String::new();
    for o in outcomes {
        let r = o.request;
        assert_eq!(
            store.resolve(r.sequence, r.digest).unwrap(),
            sc::Recovery::Replay(o)
        );
        assert_eq!(
            state.resolve(r.sequence, r.digest).unwrap(),
            sc::Recovery::Replay(o)
        );
        let mut other = r.digest;
        other[31] ^= 1;
        assert!(matches!(
            store.resolve(r.sequence, other),
            Err(db::StoreError::Fault(sc::Fault::Conflict))
        ));
        report.push_str(&format!(
            "{} {:?} {} {}\n",
            r.sequence,
            o.kind,
            o.generation,
            hex(&r.digest)
        ));
    }
    fs::write(root.join(format!("{role}.journal")), report).unwrap();
}

fn wait_for(marker: &Path) {
    let started = Instant::now();
    while !marker.exists() {
        assert!(started.elapsed() < Duration::from_secs(3), "{marker:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn fill_trace(trace: &mut Trace, pos: Position, root: &Path) {
    for op in 0..64 {
        trace.row(op, "padding", [0; 32], pos, pos, "ok").unwrap();
    }
    wait_for(&root.join("observer"));
}

fn stall(mut d: Driver, trace: &mut Trace, plan: &Plan, role: &str, root: &Path) {
    let held = role != "stall-unreaped";
    let id = if held {
        d.pin(201, trace).unwrap()
    } else {
        let id = d.begin_pin(201, trace).unwrap();
        wait_for(&root.join("pinned"));
        id
    };
    let mut effect = d.state.step(
        &Hashing,
        sc::Event::Submit {
            bytes: plan.items[0].bytes.clone(),
            now: NOW,
        },
    );
    for _ in 0..3 {
        let next = match effect {
            sc::Effect::Validate(job) => sc::Event::Done(Box::new(job.run(&Hashing))),
            sc::Effect::Read(read) => {
                sc::Event::Read(d.store.pin_validation(*read).unwrap().finish().unwrap())
            }
            _ => panic!("expected validation"),
        };
        effect = d.state.step(&Hashing, next);
    }
    let sc::Effect::Persist(write) = effect else {
        panic!("expected reserve")
    };
    let writer = write.ticket().dispatch;
    if role == "stall-trace" {
        assert!(
            d.schedule(
                sc::Effect::Persist(write),
                202,
                plan.items[0].digest,
                0,
                trace
            )
            .unwrap()
            .is_none()
        );
    } else {
        d.workers.persist(id + 1, write).unwrap();
    }
    wait_for(&root.join("writer"));
    assert!(matches!(
        db::Store::open(&root.join("db")),
        Err(db::StoreError::Fault(sc::Fault::Busy))
    ));
    if role == "stall-trace" {
        fill_trace(trace, d.position(), root);
        d.pending.get_mut(&writer).unwrap().started -= Duration::from_secs(6);
        assert!(matches!(d.poll(trace), Err(s) if s.to_string().contains("exclusive reopen")));
        assert!(d.state.fenced() && d.pending[&writer].retired);
        assert!(matches!(
            db::Store::open(&root.join("db")),
            Err(db::StoreError::Fault(sc::Fault::Busy))
        ));
        fs::write(root.join("expired"), b"").unwrap();
    } else if held {
        d.pending.get_mut(&id).unwrap().started -= Duration::from_secs(6);
        assert!(matches!(
            d.poll(trace).unwrap(),
            Some(Outcome::Failed {
                op: 201,
                fault: sc::Fault::Expired
            })
        ));
    }
    fs::write(root.join("draining"), b"").unwrap();
    d.shutdown().unwrap();
    panic!("shutdown returned despite stalled writer");
}

fn submit_with_stale(d: &mut Driver, item: &Item, root: &Path, trace: &mut Trace) {
    let raw = fs::read(root.join("catalog-34.ticket")).unwrap();
    let boot = u64::from_be_bytes(raw[..8].try_into().unwrap());
    let dispatch = u64::from_be_bytes(raw[8..16].try_into().unwrap());
    let digest = raw[16..].try_into().unwrap();
    let sc::Recovery::Replay(saved) = d.state.resolve(34, digest).unwrap() else {
        panic!("missing committed Catalog");
    };
    assert_eq!(saved.kind, sc::Kind::Catalog);
    assert_eq!((saved.generation, saved.tip), d.position());
    assert!(
        d.begin_submit(item.bytes.clone(), 35, item.digest, trace)
            .unwrap()
            .is_none()
    );
    let child = loop {
        if let Some(ticket) = d.pending.values().find_map(|w| match w.phase {
            Phase::Writer(t) => Some(t),
            _ => None,
        }) {
            break ticket;
        }
        assert!(d.poll(trace).unwrap().is_none());
        std::thread::sleep(Duration::from_micros(50));
    };
    assert!(boot < child.boot && dispatch > 0);
    assert_eq!(child.request.sequence, 35);
    let stale = sc::Receipt {
        ticket: sc::Ticket {
            boot,
            dispatch,
            request: saved.request,
        },
        result: sc::ResultKind::Terminal(Box::new(saved)),
    };
    // Only the old boot distinguishes the second event from the live writer.
    for event in [
        sc::Event::Durable(stale),
        sc::Event::Uncertain(sc::Ticket { boot, ..child }),
    ] {
        assert!(matches!(d.state.step(&Hashing, event), sc::Effect::Idle));
        assert!(!d.state.fenced());
        assert_eq!(d.position(), (saved.generation, saved.tip));
    }
    assert_eq!(
        d.state.resolve(34, digest).unwrap(),
        sc::Recovery::Replay(saved)
    );
    eprintln!("INJECTED stale-34-catalog");
    assert!(matches!(
        d.serial(None, trace).unwrap(),
        Outcome::Reply { op: 35, reply } if matches!(*reply, sc::Reply::Committed(o) if o.kind == sc::Kind::Apply)
    ));
}
