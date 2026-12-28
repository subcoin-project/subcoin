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

#[test]
fn buffered_store_fails_closed_until_flush_and_matches_checkpoints() {
    let dir = path("buffered-lifecycle");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (mut store, boot) = Store::create_native_buffered(&dir, &genesis).unwrap();

    // Buffered mode rejects branch reconstruction.
    let anchor = sc::extension::Anchor {
        boot,
        generation: 1,
        snapshot: 1,
        job: 1,
        now: 1,
    };
    assert!(matches!(
        store.with_branch(
            &DummyCrypto,
            genesis.tip(),
            anchor,
            genesis.tip().hash,
            |_, _| ()
        ),
        Err(StoreError::Fault(Fault::Unsupported))
    ));

    // Seed two coins across distinct shards (key[0] = 0xff vs 0x01) at height 1 / generation 2.
    let tip1 = sc::Tip {
        hash: [0x11; 32],
        height: 1,
        work: [4, 0, 0, 0],
    };
    let req = sc::Request {
        sequence: 1,
        digest: [0x22; 32],
        generation: 1,
        base: genesis.tip(),
        kind: sc::Kind::Apply,
    };
    let out = sc::Outcome {
        request: req,
        kind: sc::Kind::Apply,
        generation: 2,
        tip: tip1,
    };
    {
        let db = store.writer.lock().unwrap();
        db.execute(
            "INSERT INTO outcomes (seq, result) VALUES (?1, ?2)",
            params![
                1u64.to_be_bytes().as_slice(),
                codec::outcome(&out).as_slice()
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE meta SET seq = ?1, generation = ?2, tip = ?3, coins_synced = 0 WHERE id = 1",
            params![
                1u64.to_be_bytes().as_slice(),
                2u64.to_be_bytes().as_slice(),
                codec::tip(&tip1).as_slice()
            ],
        )
        .unwrap();
    }
    let k_hi = btc::OutPoint {
        txid: [0xff; 32],
        vout: 7,
    };
    let k_lo = btc::OutPoint {
        txid: [0x01; 32],
        vout: 0,
    };
    let c_hi = btc::Coin {
        sats: 1234,
        height: 1,
        coinbase: false,
        script: vec![0x51, 0x52],
    };
    let c_lo = btc::Coin {
        sats: 5000,
        height: 1,
        coinbase: true,
        script: vec![0x53],
    };
    {
        let mut cache = store.coin_cache.as_ref().unwrap().write().unwrap();
        let prep = cache
            .prepare_changes(
                &[
                    btc::Change {
                        key: k_hi,
                        before: None,
                        after: Some(c_hi.clone()),
                    },
                    btc::Change {
                        key: k_lo,
                        before: None,
                        after: Some(c_lo.clone()),
                    },
                ],
                |_| Ok(None),
            )
            .unwrap();
        cache.apply_prepared(prep, 2);
    }

    // write_checkpoint synchronizes the buffered delta and streams canonical (txid, vout_be) order.
    let mut cached_ckpt = Vec::new();
    assert_eq!(
        store.write_checkpoint(tip1, 2, &mut cached_ckpt).unwrap(),
        2
    );

    // Preflight reader contention returns Busy without fencing; dropping the pin allows flush.
    let active_pin = store.pin_native().unwrap();
    assert!(matches!(
        store.flush_coins(),
        Err(StoreError::Fault(Fault::Busy))
    ));
    store.gate.check().unwrap();
    drop(active_pin);

    // Flushing coins writes sorted rows into SQLite, sets coins_synced=1, clears RAM cache,
    // and produces a byte-identical SQLite checkpoint.
    store.flush_coins().unwrap();
    assert!(store.coin_cache.is_none());
    let mut flushed_ckpt = Vec::new();
    assert_eq!(
        store.write_checkpoint(tip1, 2, &mut flushed_ckpt).unwrap(),
        2
    );
    assert_eq!(cached_ckpt, flushed_ckpt);
    let synced: i64 = store
        .writer
        .lock()
        .unwrap()
        .query_row("SELECT coins_synced FROM meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(synced, 1);

    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

fn synced_of(store: &Store) -> i64 {
    store
        .writer
        .lock()
        .unwrap()
        .query_row("SELECT coins_synced FROM meta WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap()
}

fn reopen_buffered(
    dir: &Path,
    genesis: &sc::lineage::Lineage,
) -> std::result::Result<(Store, u64, Recovered), StoreError> {
    Store::reopen_native_buffered(
        dir,
        genesis,
        &DummyCrypto,
        1,
        |_, _| Err(StoreError::Fault(Fault::Unavailable)),
        |_, _, _, _| Err(StoreError::Fault(Fault::Corrupt)),
    )
}

// Manual Extend stand-in: persist() cannot be driven from storage tests (Permit is
// chainstate-crate-private), so bump meta + apply cache changes, flipping
// coins_synced to 0 in the same meta update as persist does for non-empty changes.
fn extend_manual(
    store: &mut Store,
    seq: u64,
    generation: u64,
    tip: sc::Tip,
    changes: Vec<btc::Change>,
) {
    {
        let db = store.writer.lock().unwrap();
        let prev_synced: i64 = db
            .query_row("SELECT coins_synced FROM meta WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        let base = schema::meta(&db).unwrap().tip;
        let req = sc::Request {
            sequence: seq,
            digest: [0x22; 32],
            generation: generation - 1,
            base,
            kind: sc::Kind::Apply,
        };
        let out = sc::Outcome {
            request: req,
            kind: sc::Kind::Apply,
            generation,
            tip,
        };
        db.execute(
            "INSERT INTO outcomes (seq, result) VALUES (?1, ?2)",
            params![
                seq.to_be_bytes().as_slice(),
                codec::outcome(&out).as_slice()
            ],
        )
        .unwrap();
        db.execute(
            "UPDATE meta SET seq = ?1, generation = ?2, tip = ?3, coins_synced = ?4 WHERE id = 1",
            params![
                seq.to_be_bytes().as_slice(),
                generation.to_be_bytes().as_slice(),
                codec::tip(&tip).as_slice(),
                i64::from(prev_synced == 1 && changes.is_empty())
            ],
        )
        .unwrap();
    }
    {
        let mut cache = store.coin_cache.as_ref().unwrap().write().unwrap();
        let db = store.writer.lock().unwrap();
        let ns = schema::meta(&db).unwrap().namespace.to_be_bytes();
        let prep = cache
            .prepare_changes(&changes, |raw_key| {
                Ok(db
                    .query_row(
                        "SELECT v FROM coins WHERE namespace = ?1 AND k = ?2",
                        params![ns.as_slice(), raw_key.as_slice()],
                        |r| r.get(0),
                    )
                    .optional()?)
            })
            .unwrap();
        cache.apply_prepared(prep, generation);
    }
}

#[test]
fn checkpoint_then_extend_fails_closed_on_reopen_buffered() {
    let dir = path("checkpoint-fail-closed");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (mut store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    let k1 = btc::OutPoint {
        txid: [0x11; 32],
        vout: 0,
    };
    let c1 = btc::Coin {
        sats: 50,
        height: 1,
        coinbase: true,
        script: vec![0x51],
    };
    extend_manual(
        &mut store,
        1,
        2,
        sc::Tip {
            hash: [0x11; 32],
            height: 1,
            work: [4, 0, 0, 0],
        },
        vec![btc::Change {
            key: k1,
            before: None,
            after: Some(c1.clone()),
        }],
    );
    store.checkpoint_coins().unwrap();
    assert_eq!(synced_of(&store), 1);
    assert!(store.coin_cache.is_some());
    assert_eq!(
        store
            .coin_cache
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .dirty_len(),
        0
    );
    // Warm cache still serves after checkpoint.
    let mut ckpt = Vec::new();
    assert_eq!(
        store
            .write_checkpoint(
                sc::Tip {
                    hash: [0x11; 32],
                    height: 1,
                    work: [4, 0, 0, 0]
                },
                2,
                &mut ckpt
            )
            .unwrap(),
        1
    );
    // Idempotent checkpoint when clean.
    store.checkpoint_coins().unwrap();
    assert_eq!(synced_of(&store), 1);
    // Extend block 2 (spend block 1 coin, create new) flips coins_synced back to 0.
    let k2 = btc::OutPoint {
        txid: [0x22; 32],
        vout: 0,
    };
    extend_manual(
        &mut store,
        2,
        3,
        sc::Tip {
            hash: [0x33; 32],
            height: 2,
            work: [8, 0, 0, 0],
        },
        vec![
            btc::Change {
                key: k1,
                before: Some(c1),
                after: None,
            },
            btc::Change {
                key: k2,
                before: None,
                after: Some(btc::Coin {
                    sats: 25,
                    height: 2,
                    coinbase: true,
                    script: vec![0x52],
                }),
            },
        ],
    );
    assert_eq!(synced_of(&store), 0);
    assert_eq!(
        store
            .coin_cache
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .dirty_len(),
        2
    );
    drop(store);
    assert!(matches!(
        reopen_buffered(&dir, &genesis),
        Err(StoreError::Fault(Fault::Corrupt))
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_reopen_buffered_then_second_checkpoint_and_flush() {
    let dir = path("checkpoint-reopen-buffered");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (mut store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    let k1 = btc::OutPoint {
        txid: [0x11; 32],
        vout: 0,
    };
    let c1 = btc::Coin {
        sats: 50,
        height: 1,
        coinbase: true,
        script: vec![0x51],
    };
    extend_manual(
        &mut store,
        1,
        2,
        sc::Tip {
            hash: [0x11; 32],
            height: 1,
            work: [4, 0, 0, 0],
        },
        vec![btc::Change {
            key: k1,
            before: None,
            after: Some(c1.clone()),
        }],
    );
    store.checkpoint_coins().unwrap();
    // Idempotent second checkpoint with no dirty entries stays clean.
    store.checkpoint_coins().unwrap();
    assert_eq!(synced_of(&store), 1);
    assert_eq!(
        store
            .coin_cache
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .dirty_len(),
        0
    );
    let mut ckpt1 = Vec::new();
    assert_eq!(
        store
            .write_checkpoint(
                sc::Tip {
                    hash: [0x11; 32],
                    height: 1,
                    work: [4, 0, 0, 0]
                },
                2,
                &mut ckpt1
            )
            .unwrap(),
        1
    );
    // Extend block 2: spend block 1 coin, BIP30 re-create same key + new coin.
    let c1b = btc::Coin {
        sats: 50,
        height: 2,
        coinbase: true,
        script: vec![0x51],
    };
    let k2 = btc::OutPoint {
        txid: [0x22; 32],
        vout: 0,
    };
    extend_manual(
        &mut store,
        2,
        3,
        sc::Tip {
            hash: [0x33; 32],
            height: 2,
            work: [8, 0, 0, 0],
        },
        vec![
            btc::Change {
                key: k1,
                before: Some(c1),
                after: None,
            },
            btc::Change {
                key: k1,
                before: None,
                after: Some(c1b),
            },
            btc::Change {
                key: k2,
                before: None,
                after: Some(btc::Coin {
                    sats: 25,
                    height: 2,
                    coinbase: true,
                    script: vec![0x52],
                }),
            },
        ],
    );
    store.checkpoint_coins().unwrap();
    assert_eq!(synced_of(&store), 1);
    let mut ckpt2 = Vec::new();
    assert_eq!(
        store
            .write_checkpoint(
                sc::Tip {
                    hash: [0x33; 32],
                    height: 2,
                    work: [8, 0, 0, 0]
                },
                3,
                &mut ckpt2
            )
            .unwrap(),
        2
    );
    // flush_coins after earlier checkpoints drops the cache and keeps coins.
    store.flush_coins().unwrap();
    assert!(store.coin_cache.is_none());
    assert_eq!(synced_of(&store), 1);
    let mut ckpt2f = Vec::new();
    assert_eq!(
        store
            .write_checkpoint(
                sc::Tip {
                    hash: [0x33; 32],
                    height: 2,
                    work: [8, 0, 0, 0]
                },
                3,
                &mut ckpt2f
            )
            .unwrap(),
        2
    );
    assert_eq!(ckpt2, ckpt2f);
    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn checkpoint_genesis_reopens_native() {
    let dir = path("checkpoint-genesis-native");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    store.checkpoint_coins().unwrap();
    assert_eq!(synced_of(&store), 1);
    drop(store);
    let (mut store, _, _) = Store::reopen_native(
        &dir,
        &genesis,
        &DummyCrypto,
        1,
        |_, _| Err(StoreError::Fault(Fault::Unavailable)),
        |_, _, _, _| Err(StoreError::Fault(Fault::Corrupt)),
    )
    .unwrap();
    let mut ckpt = Vec::new();
    assert_eq!(
        store.write_checkpoint(genesis.tip(), 1, &mut ckpt).unwrap(),
        0
    );
    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn store_open_rejects_native_store() {
    let dir = path("open-rejects-native");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    store.checkpoint_coins().unwrap();
    drop(store);
    assert!(matches!(
        Store::open(&dir),
        Err(StoreError::Fault(Fault::Corrupt))
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reopen_native_buffered_fails_closed_on_dirty_and_succeeds_with_pending() {
    // Dirty: extend_manual flips coins_synced to 0.
    let dir = path("reopen-buffered-dirty");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (mut store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    extend_manual(
        &mut store,
        1,
        2,
        sc::Tip {
            hash: [0x11; 32],
            height: 1,
            work: [4, 0, 0, 0],
        },
        vec![btc::Change {
            key: btc::OutPoint {
                txid: [0x11; 32],
                vout: 0,
            },
            before: None,
            after: Some(btc::Coin {
                sats: 50,
                height: 1,
                coinbase: true,
                script: vec![0x51],
            }),
        }],
    );
    drop(store);
    assert!(matches!(
        reopen_buffered(&dir, &genesis),
        Err(StoreError::Fault(Fault::Corrupt))
    ));
    let _ = fs::remove_dir_all(&dir);

    // Pending ReserveExtension (kind Apply) with coins_synced=1: reopen succeeds.
    let dir = path("reopen-buffered-pending");
    let _ = fs::remove_dir_all(&dir);
    let (store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    store.checkpoint_coins().unwrap();
    {
        let db = store.writer.lock().unwrap();
        let req = sc::Request {
            sequence: 1,
            digest: [0x22; 32],
            generation: 1,
            base: genesis.tip(),
            kind: sc::Kind::Apply,
        };
        db.execute(
            "INSERT INTO pending(id, request) VALUES (1, ?1)",
            params![codec::request(&req).as_slice()],
        )
        .unwrap();
        db.execute(
            "UPDATE meta SET seq = ?1 WHERE id = 1",
            params![1u64.to_be_bytes().as_slice()],
        )
        .unwrap();
    }
    drop(store);
    let (store, _, recovered) = reopen_buffered(&dir, &genesis).unwrap();
    assert_eq!(
        recovered.journal.pending.map(|r| r.kind),
        Some(sc::Kind::Apply)
    );
    assert_eq!(
        store
            .coin_cache
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .dirty_len(),
        0
    );
    drop(store);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn direct_pin_clean_populates_and_disk_filter_survives_checkpoint_and_reopen() {
    let dir = path("direct-pin-filter-clean");
    let _ = fs::remove_dir_all(&dir);
    let network = btc::flags::Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis(
        &DummyCrypto,
        network,
        sc::lineage::Lineage::genesis_bytes(network),
    )
    .unwrap();
    let (mut store, _) = Store::create_native_buffered(&dir, &genesis).unwrap();
    // 256 MiB budget enables a 16 MiB DiskFilter.
    store.set_dbcache_bytes(256 * 1024 * 1024);
    assert_eq!(
        store
            .coin_cache
            .as_ref()
            .unwrap()
            .read()
            .unwrap()
            .filter_bytes(),
        16 * 1024 * 1024
    );

    let key1 = btc::OutPoint {
        txid: [0x33; 32],
        vout: 0,
    };
    let coin1 = btc::Coin {
        sats: 50,
        height: 1,
        coinbase: true,
        script: vec![0x51],
    };
    let tip1 = sc::Tip {
        hash: [0x33; 32],
        height: 1,
        work: [4, 0, 0, 0],
    };
    extend_manual(
        &mut store,
        1,
        2,
        tip1,
        vec![btc::Change {
            key: key1,
            before: None,
            after: Some(coin1.clone()),
        }],
    );
    // Checkpoint flushes key1 to SQLite and marks it monotonically in DiskFilter.
    store.checkpoint_coins().unwrap();

    // Simulate a cold cache rebuild from SQLite `coins` (as on reopen):
    // key1 must be found via SQLite fallback AND clean-populated into CoinCache on finish().
    store
        .coin_cache
        .as_ref()
        .unwrap()
        .write()
        .unwrap()
        .invalidate_all(2);
    store.set_dbcache_bytes(256 * 1024 * 1024);
    let cache = store.coin_cache.as_ref().unwrap();
    assert!(matches!(
        cache.read().unwrap().lookup(&codec::key_bytes(&key1)),
        cache::CacheLookup::Miss
    ));
    assert!(
        !cache
            .read()
            .unwrap()
            .disk_definitely_absent(&codec::key_bytes(&key1))
    );

    let pin = store.pin_direct(tip1, 2).unwrap();
    assert_eq!(pin.coin(&key1).unwrap(), Some(coin1.clone()));
    let absent = btc::OutPoint {
        txid: [0x44; 32],
        vout: 0,
    };
    assert_eq!(pin.coin(&absent).unwrap(), None);
    pin.finish().unwrap();

    // After DirectReadPin::finish(), key1 is cached clean in CoinCache (zero double SQLite read).
    assert!(matches!(
        cache.read().unwrap().lookup(&codec::key_bytes(&key1)),
        cache::CacheLookup::Present(_)
    ));
    drop(store);
    let _ = fs::remove_dir_all(&dir);

    // Genuine reopen path: `reopen_native_buffered` -> `catch_up_coins_redo` rebuilds
    // `DiskFilter` from SQLite `coins` after `coins_synced == 1`.
    let dir2 = path("direct-pin-filter-reopen");
    let _ = fs::remove_dir_all(&dir2);
    let (store, _) = Store::create_native_buffered(&dir2, &genesis).unwrap();
    store.checkpoint_coins().unwrap();
    {
        let db = store.writer.lock().unwrap();
        let m = schema::meta(&db).unwrap();
        db.execute(
            "INSERT INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)",
            params![
                m.namespace.to_be_bytes().as_slice(),
                codec::key_bytes(&key1).as_slice(),
                utxo::coin(&coin1).as_slice()
            ],
        )
        .unwrap();
    }
    drop(store);
    let (reopened, _, _) = reopen_buffered(&dir2, &genesis).unwrap();
    let cache2 = reopened.coin_cache.as_ref().unwrap();
    assert!(cache2.read().unwrap().filter_bytes() > 0);
    assert!(
        !cache2
            .read()
            .unwrap()
            .disk_definitely_absent(&codec::key_bytes(&key1))
    );
    assert!(
        cache2
            .read()
            .unwrap()
            .disk_definitely_absent(&codec::key_bytes(&absent))
    );
    drop(reopened);
    let _ = fs::remove_dir_all(&dir2);
}
