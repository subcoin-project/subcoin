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
    fn sha256d(&self, msg: &[u8]) -> btc::Hash {
        let bytes = sc::lineage::Lineage::genesis_bytes(btc::flags::Network::Regtest);
        if msg == &bytes[..80] {
            btc::genesis_hash(btc::flags::Network::Regtest)
        } else if msg == &bytes[81..] {
            bytes[36..68].try_into().unwrap()
        } else {
            [0; 32]
        }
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
fn persist_truncates_wal_blocks_overlapping_pins_and_checks_ceiling() {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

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

    // 2. Under hard WAL pressure, active readers complete Pin::check() lock-free while the writer
    //    gate is held; new query and overlapping validation snapshots return Fault::Busy
    //    immediately (non-blocking), and dropping the active reader lets the next snapshot
    //    clear pressure and truncate WAL to 0 bytes.
    let dir2 = path("wal-persist-pressure");
    let (mut store, _, cancel) = open_with_pending_cancel(&dir2);
    store.wal_soft_bytes = 1;
    store.wal_hard_bytes = 1;
    store.wal_ceiling_bytes = u64::MAX;
    let store = Arc::new(store);
    let v1 = store.snapshot(true).unwrap();
    store.persist(*cancel).unwrap();
    assert!(store.gate.has_wal_pressure());
    assert!(fs::metadata(&store.wal_path).unwrap().len() > 0);
    assert!(matches!(
        store.snapshot(false),
        Err(StoreError::Fault(Fault::Busy))
    ));
    assert!(matches!(
        store.snapshot(true),
        Err(StoreError::Fault(Fault::Busy))
    ));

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

    drop(v1);
    let v2 = store.snapshot(true).unwrap();
    assert!(!store.gate.has_wal_pressure());
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    drop(v2);
    drop(store);
    let _ = fs::remove_dir_all(&dir2);

    // 3. Ceiling check reports busy while a pinned reader blocks truncation, recovers to false
    //    (WAL truncated to 0) once released, and has_block stays non-blocking under pressure.
    let dir3 = path("wal-persist-ceiling");
    let _ = fs::remove_dir_all(&dir3);
    let lineage = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        btc::flags::Network::Regtest,
        sc::lineage::Lineage::genesis_bytes(btc::flags::Network::Regtest),
    )
    .unwrap();
    let (mut store, _) = Store::create_native(&dir3, &lineage).unwrap();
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
        store.maintain_wal(&db);
    }
    assert!(store.gate.has_wal_pressure());
    assert!(store.wal_at_ceiling().unwrap());
    assert!(!store.has_block(lineage.tip(), 1, [9; 32]).unwrap());
    drop(pin);
    assert!(!store.wal_at_ceiling().unwrap());
    assert!(!store.gate.has_wal_pressure());
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    drop(store);
    let _ = fs::remove_dir_all(&dir3);
}

#[test]
fn pooled_readers_reuse_connections_without_blocking_wal_truncation_and_coins_is_clustered() {
    let dir = path("reader-pool");
    let (mut store, _, cancel) = open_with_pending_cancel(&dir);
    store.wal_soft_bytes = 1;

    // Verify coins uses clustered WITHOUT ROWID primary key scan (no DeferredSeek).
    let plan: String = store
        .writer
        .lock()
        .unwrap()
        .query_row(
            "EXPLAIN QUERY PLAN SELECT k, v FROM coins WHERE namespace = X'0000000000000000' ORDER BY k",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(
        plan.contains("USING PRIMARY KEY"),
        "unexpected plan: {plan}"
    );

    // Dropping a snapshot pools the verified autocommit connection.
    let p1 = store.snapshot(true).unwrap();
    drop(p1);
    assert_eq!(store.readers.lock().unwrap().len(), 1);

    // Reusing the pooled connection succeeds and returns it on drop.
    let p2 = store.snapshot(true).unwrap();
    assert_eq!(store.readers.lock().unwrap().len(), 0);
    drop(p2);
    assert_eq!(store.readers.lock().unwrap().len(), 1);

    // An idle pooled connection holds zero WAL read-mark, so persist() truncates WAL to 0 bytes.
    store.persist(*cancel).unwrap();
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    assert_eq!(store.readers.lock().unwrap().len(), 1);

    // Dropping store closes pooled connections before releasing owner.lock.
    drop(store);
    let _ = Store::open(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_pool_enforces_cap_and_open_rejects_v4_schema() {
    let dir = path("reader-pool-cap");
    let _ = fs::remove_dir_all(&dir);
    let (store, _, _) = Store::create(&dir).unwrap();
    let pins: Vec<_> = (0..=MAX_POOLED_READERS)
        .map(|_| store.snapshot(false).unwrap())
        .collect();
    drop(pins);
    assert_eq!(store.readers.lock().unwrap().len(), MAX_POOLED_READERS);

    // Mutate coins back to v4 rowid layout and verify Store::open fails closed without migrating.
    {
        let db = store.writer.lock().unwrap();
        db.execute_batch(
            "DROP TABLE coins;
             CREATE TABLE coins (namespace BLOB NOT NULL CHECK (length(namespace) = 8), k BLOB NOT NULL CHECK (length(k) = 36), v BLOB NOT NULL CHECK (length(v) BETWEEN 14 AND 10015), PRIMARY KEY (namespace, k)) STRICT;",
        )
        .unwrap();
    }
    drop(store);
    assert!(matches!(
        Store::open(&dir),
        Err(StoreError::Fault(Fault::Corrupt))
    ));
    let _ = fs::remove_dir_all(&dir);
}
