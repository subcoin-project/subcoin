#![forbid(unsafe_code)]

use btc::Crypto;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use subcoin_chainstate as sc;
use subcoin_consensus as btc;
use subcoin_storage as db;

const NOW: u64 = 1_780_000_000;
const MAX_QUERY_LEASES: usize = 32;
const MANIFEST_SHA256: &str = "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2";
const C001_SHA256: &str = "72d578ce56118062b21d65ef426ff7b5b41fb941a6b39e273bdaca2cbd28eb2b";
const C001_TIP_HEX: &str = "6f712b9815e62a8331deeddaa72ab54028b2b1a83491e23ca02ba2a0ab157365";

struct Hashing;

impl btc::Crypto for Hashing {
    fn sha256d(&self, data: &[u8]) -> btc::Hash {
        let first = Sha256::digest(data);
        Sha256::digest(first).into()
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn unique(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("subcoin-retry-{tag}-{pid}-{nanos}-{seq}"));
        assert!(
            !path.exists(),
            "temporary directory already exists: {}",
            path.display()
        );
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn load_pinned_c001() -> Vec<u8> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/regtest/plain");
    let manifest_bytes = fs::read(base.join("manifest.tsv")).expect("read manifest.tsv");
    assert_eq!(hex_lower(&sha256(&manifest_bytes)), MANIFEST_SHA256);

    let manifest = std::str::from_utf8(&manifest_bytes).expect("manifest utf-8");
    let row = manifest
        .lines()
        .find(|line| line.starts_with("c001\t"))
        .expect("c001 entry in manifest");
    let cols: Vec<&str> = row.split('\t').collect();
    assert_eq!(cols.len(), 9);
    assert_eq!(cols[0], "c001");
    assert_eq!(cols[1], "genesis");
    assert_eq!(cols[2], C001_SHA256);
    assert_eq!(cols[3], "ok");
    assert_eq!(cols[4], "1");
    assert_eq!(cols[5], C001_TIP_HEX);

    let block_path = base.join("c001.bin");
    let bytes = fs::read(&block_path).expect("read c001.bin");
    assert_eq!(hex_lower(&sha256(&bytes)), C001_SHA256);
    assert!(bytes.len() >= 80);
    bytes
}

fn drive_begin_to_read(state: &mut sc::State, bytes: Vec<u8>) -> Box<sc::ReadPlan> {
    let job = match state.step(&Hashing, sc::Event::Submit { bytes, now: NOW }) {
        sc::Effect::Validate(job) => job,
        other => panic!("expected begin Validate effect, got {other:?}"),
    };
    let done = job.run(&Hashing);
    match state.step(&Hashing, sc::Event::Done(Box::new(done))) {
        sc::Effect::Read(plan) => plan,
        other => panic!("expected Read effect after begin, got {other:?}"),
    }
}

#[test]
fn retry_overlapping_readers_cancel_publish_and_reopen() {
    let c001 = load_pinned_c001();
    let c001_hash = Hashing.sha256d(&c001[..80]);
    let mut c001_hash_rev = c001_hash;
    c001_hash_rev.reverse();
    assert!(
        hex_lower(&c001_hash_rev) == C001_TIP_HEX,
        "c001 header hash does not match manifest"
    );

    let genesis_tip = sc::Tip {
        hash: btc::Context::genesis().tip(),
        height: 0,
        work: [2, 0, 0, 0],
    };

    let dir = TempDir::unique("c001");
    let (store, boot, image) = db::Store::create(dir.path()).expect("create private store");
    assert_eq!(boot, 1);
    let (mut state, initial) = sc::State::open(&Hashing, boot, image, NOW).unwrap();
    assert!(matches!(initial, sc::Effect::Idle));

    let read_a = drive_begin_to_read(&mut state, c001.clone());
    let read_b = drive_begin_to_read(&mut state, c001);
    let job_a = read_a.need().job;
    let job_b = read_b.need().job;
    assert_ne!(job_a, job_b);

    let stale_plan = state.plan_query(sc::Query::Tip).expect("plan stale query");
    assert_eq!(stale_plan.generation(), 1);
    assert_eq!(stale_plan.tip(), genesis_tip);

    let mut readers = Vec::with_capacity(MAX_QUERY_LEASES);
    for _ in 0..MAX_QUERY_LEASES {
        let plan = state.plan_query(sc::Query::Tip).expect("plan tip lease");
        readers.push(store.pin(plan).expect("pin tip lease"));
    }
    let plan33 = state.plan_query(sc::Query::Tip).expect("plan 33rd query");
    assert!(matches!(
        store.pin(plan33),
        Err(db::StoreError::Fault(sc::Fault::Busy))
    ));

    let val_a = store.pin_validation(*read_a).expect("pin validation A");
    let val_b = store.pin_validation(*read_b).expect("pin validation B");

    drop(readers.pop().expect("pop one query lease"));
    let fresh_plan = state.plan_query(sc::Query::Tip).expect("plan fresh query");
    let fresh_handle = store.pin(fresh_plan).expect("pin fresh query");
    let (fresh_plan, fresh_reply) = fresh_handle.finish().expect("finish fresh query");
    let fresh_ans = state
        .finish_query(fresh_plan, fresh_reply, store.now_ms())
        .expect("verify fresh query");
    assert_eq!(fresh_ans.generation, 1);
    assert_eq!(fresh_ans.rules, btc::RulesId::RegtestV31Plain);
    assert_eq!(fresh_ans.tip, genesis_tip);
    assert_eq!(fresh_ans.value, sc::Value::Tip);

    assert!(matches!(
        state.step(&Hashing, sc::Event::CancelJob(job_a)),
        sc::Effect::Idle
    ));
    let cancelled_read = val_a.finish().expect("finish cancelled validation handle");
    assert!(matches!(
        state.step(&Hashing, sc::Event::Read(cancelled_read)),
        sc::Effect::Reply(sc::Reply::Failed(sc::Fault::Stale))
    ));

    let active_b = val_b.finish().expect("finish validation handle B");
    let mut effect = state.step(&Hashing, sc::Event::Read(active_b));
    let mut persists = 0usize;
    let mut iterations = 0;
    let outcome = loop {
        iterations += 1;
        assert!(iterations <= 4);
        match effect {
            sc::Effect::Validate(job) => {
                let done = job.run(&Hashing);
                effect = state.step(&Hashing, sc::Event::Done(Box::new(done)));
            }
            sc::Effect::Persist(write) => {
                persists += 1;
                let receipt = store.persist(*write).expect("persist c001");
                effect = state.step(&Hashing, sc::Event::Durable(receipt));
            }
            sc::Effect::Reply(sc::Reply::Committed(outcome)) => break outcome,
            other => panic!("unexpected effect while publishing c001: {other:?}"),
        }
    };
    assert_eq!(persists, 2);
    assert_eq!(outcome.kind, sc::Kind::Apply);
    assert_eq!(outcome.request.sequence, 1);
    assert_eq!(outcome.request.generation, 1);
    assert_eq!(outcome.request.base, genesis_tip);
    assert_eq!(outcome.generation, 2);
    assert_eq!(outcome.tip.hash, c001_hash);
    assert_eq!(outcome.tip.height, 1);
    assert_eq!(outcome.tip.work, [4, 0, 0, 0]);

    let old_handle = readers.pop().expect("pop overlapping old reader");
    let (old_plan, old_reply) = old_handle.finish().expect("finish old reader");
    let old_ans = state
        .finish_query(old_plan, old_reply, store.now_ms())
        .expect("verify old reader");
    assert_eq!(old_ans.generation, 1);
    assert_eq!(old_ans.rules, btc::RulesId::RegtestV31Plain);
    assert_eq!(old_ans.tip, genesis_tip);
    assert_eq!(old_ans.value, sc::Value::Tip);

    let new_plan = state.plan_query(sc::Query::Tip).expect("plan new tip");
    assert_eq!(new_plan.generation(), 2);
    assert_eq!(new_plan.tip(), outcome.tip);
    let new_handle = store.pin(new_plan).expect("pin new tip");
    let (new_plan, new_reply) = new_handle.finish().expect("finish new tip");
    let new_ans = state
        .finish_query(new_plan, new_reply, store.now_ms())
        .expect("verify new tip");
    assert_eq!(new_ans.generation, 2);
    assert_eq!(new_ans.rules, btc::RulesId::RegtestV31Plain);
    assert_eq!(new_ans.tip, outcome.tip);
    assert_eq!(new_ans.value, sc::Value::Tip);

    assert!(matches!(
        store.pin(stale_plan),
        Err(db::StoreError::Fault(sc::Fault::Stale))
    ));

    assert!(matches!(
        db::Store::open(dir.path()),
        Err(db::StoreError::Fault(sc::Fault::Busy))
    ));

    drop(readers);
    drop(state);
    drop(store);

    let (store2, boot2, image2) = db::Store::open(dir.path()).expect("exclusive reopen");
    assert_eq!(boot2, boot + 1);
    assert_eq!(
        store2
            .resolve(outcome.request.sequence, outcome.request.digest)
            .expect("resolve recorded outcome"),
        sc::Recovery::Replay(outcome)
    );

    let (mut state2, initial) = sc::State::open(&Hashing, boot2, image2, NOW).unwrap();
    assert!(matches!(initial, sc::Effect::Idle));
    let reopen_plan = state2
        .plan_query(sc::Query::Tip)
        .expect("plan reopened query");
    assert_eq!(reopen_plan.boot(), boot2);
    assert_eq!(reopen_plan.generation(), 2);
    assert_eq!(reopen_plan.tip(), outcome.tip);
    let reopen_handle = store2.pin(reopen_plan).expect("pin reopened query");
    let (reopen_plan, reopen_reply) = reopen_handle.finish().expect("finish reopened query");
    let reopen_ans = state2
        .finish_query(reopen_plan, reopen_reply, store2.now_ms())
        .expect("verify reopened query");
    assert_eq!(reopen_ans.generation, 2);
    assert_eq!(reopen_ans.rules, btc::RulesId::RegtestV31Plain);
    assert_eq!(reopen_ans.tip, outcome.tip);
    assert_eq!(reopen_ans.value, sc::Value::Tip);
}

#[test]
fn late_validation_cannot_consume_a_reused_job_after_restart() {
    let dir = TempDir::unique("late");
    let bytes = load_pinned_c001();
    let start = |state: &mut sc::State| {
        let event = sc::Event::Submit {
            bytes: bytes.clone(),
            now: NOW,
        };
        let sc::Effect::Validate(job) = state.step(&Hashing, event) else {
            panic!("no job")
        };
        job
    };
    let (store, boot, image) = db::Store::create(dir.path()).unwrap();
    let (mut first, _) = sc::State::open(&Hashing, boot, image, NOW).unwrap();
    let old = start(&mut first);
    let cancelled = start(&mut first);
    assert!(matches!(
        first.step(&Hashing, sc::Event::CancelJob(cancelled.id())),
        sc::Effect::Idle
    ));
    let done = |job: Box<sc::ValidationJob>| sc::Event::Done(Box::new(job.run(&Hashing)));
    assert!(matches!(
        first.step(&Hashing, done(cancelled)),
        sc::Effect::Reply(sc::Reply::Failed(sc::Fault::Stale))
    ));
    drop(first);
    drop(store);
    let (store, new_boot, image) = db::Store::open(dir.path()).unwrap();
    assert_eq!(new_boot, boot + 1);
    let (mut second, _) = sc::State::open(&Hashing, new_boot, image, NOW).unwrap();
    let live = start(&mut second);
    assert_eq!(old.id(), live.id());
    assert!(matches!(
        second.step(&Hashing, done(old)),
        sc::Effect::Reply(sc::Reply::Failed(sc::Fault::Stale))
    ));
    let sc::Effect::Read(plan) = second.step(&Hashing, done(live)) else {
        panic!("fresh job lost")
    };
    assert_eq!(plan.need().boot, new_boot);
    let pinned = store.pin_validation(*plan).unwrap();
    assert!(pinned.finish().unwrap().coins.is_some());
    assert_eq!(second.plan_query(sc::Query::Tip).unwrap().generation(), 1);
}
