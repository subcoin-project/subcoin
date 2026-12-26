use super::*;
use sc::{Fault, Query, State};
use std::process::{self, Command};

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("subcoin-store-{}-{name}", process::id()))
}

#[test]
fn open_never_initializes_over_unknown_state() {
    let dir = path("corrupt");
    fs::create_dir(&dir).unwrap();
    let bytes = b"unfinished database";
    let path = dir.join("state.sqlite");
    fs::write(&path, bytes).unwrap();
    assert!(Store::open(&dir).is_err());
    assert!(Store::create(&dir).is_err());
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert!(!dir.join("owner.lock").exists());
}

#[test]
fn physical_corruption_prevents_service() {
    for (label, sql) in [
        ("index", "DELETE FROM active WHERE height=0"),
        (
            "network",
            "UPDATE active SET hash=zeroblob(32) WHERE height=0; UPDATE meta SET genesis=zeroblob(32), tip=CAST(zeroblob(32)||substr(tip,33) AS BLOB)",
        ),
        (
            "rules",
            "PRAGMA ignore_check_constraints=ON; UPDATE meta SET rules='unknown'",
        ),
        (
            "layout",
            "CREATE TRIGGER swallow BEFORE INSERT ON coins BEGIN SELECT RAISE(IGNORE); END;",
        ),
        ("wrap", "UPDATE meta SET boot=X'FFFFFFFFFFFFFFFF'"),
        ("counter", "UPDATE meta SET seq=X'0000000000000001'"),
    ] {
        let dir = path(label);
        let (s, _, _) = Store::create(&dir).unwrap();
        s.writer.lock().unwrap().execute_batch(sql).unwrap();
        drop(s);
        assert!(Store::open(&dir).is_err(), "{label}");
    }
}

#[test]
fn stale_and_cancelled_pins_release_their_own_capacity() {
    let dir = path("lease");
    let (store, boot, _) = Store::create(&dir).unwrap();
    let mut old = State::genesis(boot).unwrap();
    drop(store);
    let (store, current, _) = Store::open(&dir).unwrap();
    assert_eq!(current, boot + 1);
    for _ in 0..34 {
        assert!(matches!(
            store.pin(old.plan_query(Query::Tip).unwrap()),
            Err(StoreError::Fault(Fault::Stale))
        ));
    }
    let mut live = State::genesis(current).unwrap();
    let mut pins: Vec<_> = (0..32)
        .map(|_| store.pin(live.plan_query(Query::Tip).unwrap()).unwrap())
        .collect();
    assert!(matches!(
        store.pin(live.plan_query(Query::Tip).unwrap()),
        Err(StoreError::Fault(Fault::Busy))
    ));
    drop(pins.pop());
    let pin = store.pin(live.plan_query(Query::Tip).unwrap()).unwrap();
    drop(pins);
    drop(store);
    assert!(matches!(
        Store::open(&dir),
        Err(StoreError::Fault(Fault::Busy))
    ));
    drop(pin);
    assert_eq!(Store::open(&dir).unwrap().1, current + 1);
}

#[test]
fn uncertain_writer_fences_existing_and_future_reads() {
    let dir = path("uncertain");
    let (store, boot, _) = Store::create(&dir).unwrap();
    let mut state = State::genesis(boot).unwrap();
    let handle = store.pin(state.plan_query(Query::Tip).unwrap()).unwrap();
    let failure: Result<()> = store.gate.writer(|| Err(StoreError::Uncertain));
    assert!(matches!(failure, Err(StoreError::Uncertain)));
    assert!(matches!(
        handle.finish(),
        Err(StoreError::Fault(Fault::Fenced))
    ));
    assert!(matches!(
        store.pin(state.plan_query(Query::Tip).unwrap()),
        Err(StoreError::Fault(Fault::Fenced))
    ));
    assert!(matches!(
        store.resolve(1, [0; 32]),
        Err(StoreError::Fault(Fault::Fenced))
    ));
    drop(store);
    assert_eq!(Store::open(&dir).unwrap().2.generation, 1);
}

#[test]
fn interrupted_sql_transaction_keeps_old_generation() {
    const CUT: &str = "SUBCOIN_INNER_STORAGE_TEST";
    const EXIT: i32 = 84;
    if std::env::var_os(CUT).is_some() {
        let (store, _, _) = Store::create(Path::new("uncommitted")).unwrap();
        let mut db = store.writer.lock().unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute_batch("DELETE FROM active;UPDATE meta SET generation=X'0000000000000002'")
            .unwrap();
        assert_eq!(
            tx.query_row("SELECT count(*) FROM active", [], |r| r.get::<_, u32>(0))
                .unwrap(),
            0
        );
        process::exit(EXIT)
    }
    let root = path("partial");
    fs::create_dir(&root).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .current_dir(&root)
        .args([
            "--exact",
            "tests::interrupted_sql_transaction_keeps_old_generation",
        ])
        .env(CUT, "1")
        .status()
        .unwrap();
    assert_eq!(child.code(), Some(EXIT));
    let (_, boot, image) = Store::open(&root.join("uncommitted")).unwrap();
    assert_eq!((boot, image.generation, image.tip.height), (2, 1, 0));
    assert!(image.coins.is_empty());
}

struct DummyCrypto;

impl btc::Crypto for DummyCrypto {
    fn sha256d(&self, _: &[u8]) -> btc::Hash {
        [0; 32]
    }
}

fn open_with_pending_cancel(dir: &Path) -> (Store, State, Box<sc::Write>) {
    let _ = fs::remove_dir_all(dir);
    let (store, _, image) = Store::create(dir).unwrap();
    let req = sc::Request {
        sequence: 1,
        digest: [7; 32],
        generation: image.generation,
        base: image.tip,
        kind: sc::Kind::Apply,
    };
    {
        let mut db = store.writer.lock().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO pending(id, request) VALUES (1, ?1)",
            [codec::request(&req)],
        )
        .unwrap();
        tx.execute(
            "UPDATE meta SET seq = ?1 WHERE id = 1",
            [1u64.to_be_bytes()],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    drop(store);
    let (store, boot, image) = Store::open(dir).unwrap();
    let (state, effect) = State::open(&DummyCrypto, boot, image, 1).unwrap();
    let sc::Effect::Persist(write) = effect else {
        panic!("expected cancel permit on reopen");
    };
    (store, state, write)
}

#[test]
fn persist_truncates_wal_drains_validation_pins_and_enforces_ceiling() {
    use std::sync::mpsc;
    use std::thread;

    // 1. Direct persist() with zero readers must truncate WAL to 0 bytes.
    let dir1 = path("wal-persist-idle");
    let (mut store, _, cancel) = open_with_pending_cancel(&dir1);
    store.wal_soft_bytes = 1;
    store.wal_hard_bytes = 1;
    store.wal_ceiling_bytes = u64::MAX;
    store.persist(*cancel).unwrap();
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    assert!(!store.gate.has_wal_pressure());
    drop(store);
    let _ = fs::remove_dir_all(&dir1);

    // 2. Under hard WAL pressure, an active reader completes Pin::check() without blocking on
    //    the writer gate, while a second validation snapshot waits outside gate.fenced, drains
    //    the first reader, and truncates WAL to 0 bytes before proceeding.
    let dir2 = path("wal-persist-drain-validation");
    let (mut store, _, cancel) = open_with_pending_cancel(&dir2);
    store.wal_soft_bytes = 1;
    store.wal_hard_bytes = 1;
    store.wal_ceiling_bytes = u64::MAX;
    store.wal_drain_wait = Duration::from_secs(2);
    let store = Arc::new(store);
    let v1 = store.snapshot(true).unwrap();
    store.persist(*cancel).unwrap();
    assert!(store.gate.has_wal_pressure());
    assert!(fs::metadata(&store.wal_path).unwrap().len() > 0);
    assert!(matches!(
        store.snapshot(false),
        Err(StoreError::Fault(Fault::Busy))
    ));

    let (v2_entered_tx, v2_entered_rx) = mpsc::channel();
    let (v2_done_tx, v2_done_rx) = mpsc::channel();
    let s2 = Arc::clone(&store);
    let v2_worker = thread::spawn(move || {
        v2_entered_tx.send(()).unwrap();
        let v2 = s2.snapshot(true).unwrap();
        let wal_after = fs::metadata(&s2.wal_path).unwrap().len();
        v2.check().unwrap();
        drop(v2);
        v2_done_tx.send(wal_after).unwrap();
    });
    v2_entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    // Active reader completes check() while writer gate is held (lock-free check invariant).
    let (writer_in_tx, writer_in_rx) = mpsc::channel();
    let (writer_out_tx, writer_out_rx) = mpsc::channel();
    let s_writer = Arc::clone(&store);
    let writer_holder = thread::spawn(move || {
        s_writer
            .gate
            .writer(|| {
                writer_in_tx.send(()).unwrap();
                writer_out_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                Ok(())
            })
            .unwrap();
    });
    writer_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    v1.check().unwrap();
    writer_out_tx.send(()).unwrap();
    writer_holder.join().unwrap();

    // Releasing v1 wakes v2, which truncates WAL to 0 and clears pressure.
    drop(v1);
    let wal_seen_by_v2 = v2_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    v2_worker.join().unwrap();
    assert_eq!(wal_seen_by_v2, 0);
    assert!(!store.gate.has_wal_pressure());
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    drop(store);
    let _ = fs::remove_dir_all(&dir2);

    // 3. Hard ceiling rejects persist() with Fault::Busy before starting a transaction while a
    //    pinned reader keeps WAL >= wal_ceiling_bytes; dropping the reader allows truncation.
    let dir3 = path("wal-persist-ceiling");
    let (mut store, _, cancel) = open_with_pending_cancel(&dir3);
    store.wal_soft_bytes = 1;
    store.wal_hard_bytes = 1;
    store.wal_ceiling_bytes = 1;
    let pin = store.snapshot(false).unwrap();
    {
        let mut db = store.writer.lock().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO outcomes(seq, result) VALUES (X'0000000000000009', zeroblob(194))",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    assert!(fs::metadata(&store.wal_path).unwrap().len() > 0);
    assert!(matches!(
        store.persist(*cancel),
        Err(StoreError::Fault(Fault::Busy))
    ));
    // Refusal occurred before modifying state: pending row remains intact.
    let pending: i64 = store
        .writer
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM pending", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, 1);
    drop(pin);
    let recovered = store.snapshot(false).unwrap();
    assert!(!store.gate.has_wal_pressure());
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    drop(recovered);
    drop(store);
    let _ = fs::remove_dir_all(&dir3);
}
