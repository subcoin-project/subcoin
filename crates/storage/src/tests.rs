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

#[test]
fn wal_maintenance_truncates_and_breaks_reader_starvation() {
    let dir = path("wal-pressure");
    let _ = fs::remove_dir_all(&dir);
    let (mut store, boot, _) = Store::create(&dir).unwrap();
    store.wal_soft_bytes = 1;
    store.wal_hard_bytes = 1;

    // With zero active readers, maintain_wal truncates WAL to 0 bytes immediately.
    {
        let mut db = store.writer.lock().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO outcomes(seq, result) VALUES (X'0000000000000001', zeroblob(194))",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        assert!(fs::metadata(&store.wal_path).unwrap().len() > 0);
        store.maintain_wal(&db);
    }
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    assert!(!store.gate.has_wal_pressure());

    // With an active reader pin, WAL cannot truncate and query backpressure engages.
    let mut state = State::genesis(boot).unwrap();
    let pin = store.pin(state.plan_query(Query::Tip).unwrap()).unwrap();
    {
        let mut db = store.writer.lock().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO outcomes(seq, result) VALUES (X'0000000000000002', zeroblob(194))",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        store.maintain_wal(&db);
    }
    assert!(fs::metadata(&store.wal_path).unwrap().len() > 0);
    assert!(store.gate.has_wal_pressure());
    assert!(matches!(
        store.pin(state.plan_query(Query::Tip).unwrap()),
        Err(StoreError::Fault(Fault::Busy))
    ));

    // Dropping the blocking pin lets the next query clear backpressure and truncate WAL to 0.
    drop(pin);
    let recovered = store.pin(state.plan_query(Query::Tip).unwrap()).unwrap();
    assert!(!store.gate.has_wal_pressure());
    assert_eq!(fs::metadata(&store.wal_path).unwrap().len(), 0);
    drop(recovered);
    drop(store);
    let _ = fs::remove_dir_all(&dir);
}
