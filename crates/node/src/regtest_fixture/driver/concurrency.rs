use super::*;
use std::sync::mpsc;

fn next(d: &mut Driver, trace: &mut Trace) -> Outcome {
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "missing completion"
        );
        if let Some(r) = d.poll(trace).unwrap() {
            return r;
        }
        std::thread::yield_now();
    }
}

#[test]
fn concurrency_pins_reads_and_cancelled_submits() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/regtest/plain/manifest.tsv")
        .canonicalize()
        .unwrap();
    let plan = Plan::load(&manifest, "fork").unwrap();
    let root = std::env::temp_dir().join(format!("subcoin-concurrency-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut trace = Trace::create(&root.join("observations")).unwrap();
    let (mut d, cursor) = Driver::open(&root.join("state"), "fork", &plan, &mut trace).unwrap();
    assert_eq!(cursor, 0);
    let first = &plan.items[0];
    let second = &plan.items[1];
    assert!(matches!(
        d.submit(first.bytes.clone(), 1, first.digest, &mut trace)
            .unwrap(),
        sc::Reply::Committed(_)
    ));

    let (pin_tx, pin_rx) = mpsc::channel();
    d.workers.delay_pin = Some(pin_rx);
    let blocked = d.begin_pin(100, &mut trace).unwrap();
    let ids: BTreeMap<_, _> = (101..132)
        .map(|op| (op, d.begin_pin(op, &mut trace).unwrap()))
        .collect();
    let mut expected = ids.clone();
    for _ in 0..31 {
        let Outcome::Pinned { op, id } = next(&mut d, &mut trace) else {
            panic!("pin failed")
        };
        assert_eq!(expected.remove(&op), Some(id));
    }
    assert_eq!(
        d.begin_pin(132, &mut trace).unwrap_err().to_string(),
        "Busy"
    );

    let (read_tx, read_rx) = mpsc::channel();
    let (sig_tx, sig_rx) = mpsc::channel();
    d.workers.delay_read = Some(read_rx);
    d.workers.before_read = Some(sig_tx);
    assert!(
        d.begin_submit(second.bytes.clone(), 200, second.digest, &mut trace)
            .unwrap()
            .is_none()
    );
    let start = Instant::now();
    let a = loop {
        if let Ok(id) = sig_rx.try_recv() {
            break id;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(d.poll(&mut trace).unwrap().is_none());
        std::thread::yield_now();
    };
    // Pin both validation readers before allowing either one to finish.
    let (other_tx, other_rx) = mpsc::channel();
    let (sig_tx, sig_rx) = mpsc::channel();
    d.workers.delay_read = Some(other_rx);
    d.workers.before_read = Some(sig_tx);
    assert!(
        d.begin_submit(second.bytes.clone(), 201, second.digest, &mut trace)
            .unwrap()
            .is_none()
    );
    loop {
        if let Ok(id) = sig_rx.try_recv() {
            assert_ne!(id, a);
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(d.poll(&mut trace).unwrap().is_none());
        std::thread::yield_now();
    }
    assert!(matches!(
        d.begin_submit(second.bytes.clone(), 202, second.digest, &mut trace)
            .unwrap(),
        Some(Outcome::Failed {
            fault: sc::Fault::Busy,
            ..
        })
    ));
    d.begin_finish(101, ids[&101]).unwrap();
    assert!(matches!(
        next(&mut d, &mut trace),
        Outcome::Answer { op: 101 }
    ));
    let replacement = d.begin_pin(132, &mut trace).unwrap();
    assert!(matches!(next(&mut d,&mut trace),Outcome::Pinned{op:132,id} if id==replacement));
    assert!(d.cancel_validation(a));
    assert!(!d.cancel_validation(a));
    other_tx.send(()).unwrap();
    assert!(matches!(
        next(&mut d, &mut trace),
        Outcome::Reply {
            op: 201,
            reply
        } if matches!(*reply,sc::Reply::Committed(_))
    ));
    let published = d.position();
    assert_eq!(published.1.height, 2);

    read_tx.send(()).unwrap();
    pin_tx.send(()).unwrap();
    assert!(matches!(
        next(&mut d, &mut trace),
        Outcome::Failed {
            op: 100,
            fault: sc::Fault::Stale
        }
    ));
    assert!(!d.pending.contains_key(&blocked));
    d.begin_finish(131, ids[&131]).unwrap();
    assert!(matches!(
        next(&mut d, &mut trace),
        Outcome::Answer { op: 131 }
    ));
    while d.pending.contains_key(&a) {
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(d.poll(&mut trace).unwrap().is_none());
        std::thread::yield_now();
    }
    assert_eq!(published, d.position());
    assert_eq!(d.pending.len(), 30);
    d.pending.get_mut(&replacement).unwrap().started -= Duration::from_secs(5);
    assert!(matches!(
        next(&mut d, &mut trace),
        Outcome::Failed {
            op: 132,
            fault: sc::Fault::Expired
        }
    ));
    assert!(d.begin_finish(132, replacement).is_err());
    d.shutdown().unwrap();
    trace.finish().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
