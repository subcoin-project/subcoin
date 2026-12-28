use super::*;
use btc::flags::Network;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn lost_receipt_fences_reads_until_reconciliation() {
    let mut genesis = *include_bytes!("../../../../fixtures/mainnet/genesis.bin");
    genesis[68..80].copy_from_slice(&[0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 2, 0, 0, 0]);
    let raw = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    for terminal in [false, true] {
        let now = 1_780_000_000;
        let root = std::env::temp_dir().join(format!(
            "lost-{}-{}-{terminal}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut replay = Replay::create(&root, Network::Regtest, &genesis).unwrap();
        let anchor = replay.direct.issue(now).unwrap();
        let Ok(ext) = pool::validate(
            &replay.crypto,
            &replay.store,
            replay.direct.parent(),
            anchor,
            raw,
        ) else {
            panic!("invalid fixture")
        };
        let first = replay
            .direct
            .propose(&replay.crypto, raw.to_vec(), ext)
            .unwrap();
        let req = first.ticket().request;
        let reserved = replay.store.persist(first).unwrap();
        let sc::Effect::Persist(write) = replay.direct.durable(&replay.crypto, reserved).unwrap()
        else {
            panic!("missing write")
        };
        if terminal {
            replay.store.persist(*write).unwrap();
        }
        replay.fence("receipt lost");
        assert_eq!(replay.resolve(req.sequence, req.digest), Err(Fault::Fenced));
        assert!(replay.position().is_err());
        assert!(replay.write_checkpoint(&mut Vec::new()).is_err());
        assert!(replay.connect(raw.to_vec(), now).is_err());
        drop(replay);
        let mut recovered = Replay::open(&root, Network::Regtest, &genesis, now).unwrap();
        let sc::Recovery::Replay(out) = recovered.resolve(req.sequence, req.digest).unwrap() else {
            panic!("unresolved request")
        };
        assert_eq!(
            out.kind,
            if terminal {
                sc::Kind::Apply
            } else {
                sc::Kind::Cancel
            }
        );
        assert_eq!(recovered.position().unwrap(), (out.tip, out.generation));
        assert_eq!(out.tip.height, u32::from(terminal));
        assert_eq!(recovered.connect(raw.to_vec(), now).is_err(), terminal);
        assert_eq!(recovered.position().unwrap().0.height, 1);
        drop(recovered);
        let clean = Replay::open(&root, Network::Regtest, &genesis, now).unwrap();
        assert_eq!(clean.position().unwrap().0.height, 1);
        drop(clean);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn native_read_preserves_the_acquired_view_and_fences_on_uncertain_release() {
    let now = 1_780_000_000;
    let root = std::env::temp_dir().join(format!(
        "readerr-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert!(!root.exists());
    let mut replay = Replay::regtest(&root, now).unwrap();
    let (base, base_gen) = replay.position().unwrap();
    let plan = replay.direct.plan_query(Query::Tip).unwrap();
    let busy = ReadFailure::Before(Fault::Busy);
    assert_eq!(replay.finish_read(plan, Err(busy)), Err(busy));
    assert_eq!(
        replay.query(Query::ActiveHash(1)).unwrap_err(),
        ReadFailure::Pinned {
            tip: base,
            generation: base_gen,
            fault: Fault::Unavailable
        }
    );
    let stale = replay.direct.plan_query(Query::Tip).unwrap();
    replay
        .connect(
            include_bytes!("../../../../fixtures/regtest/plain/c001.bin").to_vec(),
            now,
        )
        .unwrap();
    let (tip, generation) = replay.position().unwrap();
    assert_ne!(base_gen, generation);
    let mut reply = replay.store.read_native(&stale).unwrap();
    assert_eq!(reply.result, Err(Fault::Stale));
    reply.result = Ok(Value::Tip);
    assert_eq!(
        replay.finish_read(stale, Ok(reply)),
        Err(ReadFailure::Pinned {
            tip,
            generation,
            fault: Fault::Stale
        })
    );
    let (answer, _) = replay.query(Query::Tip).unwrap();
    assert_eq!((answer.tip, answer.generation), (tip, generation));
    let plan = replay.direct.plan_query(Query::Tip).unwrap();
    let fenced = ReadFailure::Pinned {
        tip,
        generation,
        fault: Fault::Fenced,
    };
    assert_eq!(replay.finish_read(plan, Err(fenced)), Err(fenced));
    assert!(replay.position().unwrap_err().is_fenced());
    assert!(replay.position().is_err());
    assert_eq!(
        replay.query(Query::Tip).unwrap_err(),
        ReadFailure::Before(Fault::Fenced)
    );
    drop(replay);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn workers_pin_before_publish_and_reject_other_stores_with_matching_counters() {
    let now = 1_780_000_000;
    let root = std::env::temp_dir().join(format!(
        "owner-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let raw = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    let mut a = Replay::regtest(&root.join("a"), now).unwrap();
    let mut b = Replay::regtest(&root.join("b"), now).unwrap();
    let before = a.position().unwrap();
    assert_eq!(b.position().unwrap(), before);
    let old = a.begin_query(Query::Tip).unwrap();
    let other = b.begin_query(Query::Tip).unwrap();
    assert_eq!(
        a.complete_query(other.read()),
        Err(ReadFailure::Before(Fault::Stale))
    );
    let lhs = a.prepare(raw.to_vec(), now).unwrap();
    let rhs = b.prepare(raw.to_vec(), now).unwrap();
    assert!(a.prepare(raw.to_vec(), now).is_err());
    assert!(a.publish(rhs.verify(&ScriptVerifier::new())).is_err());
    assert_eq!(a.position().unwrap(), before);
    let validated = std::thread::spawn(move || lhs.verify(&ScriptVerifier::new()))
        .join()
        .unwrap();
    assert!(a.prune().unwrap().is_none());
    let old = std::thread::spawn(move || old.read()).join().unwrap();
    // No read lease remains, but a checked block still owns the publication slot.
    let deferred = a.prune();
    let result = a.publish(validated);
    let read = a.complete_query(old);
    let after = a.position();
    drop((a, b));
    std::fs::remove_dir_all(root).unwrap();
    assert!(matches!(deferred, Ok(None)), "prune: {deferred:?}");
    assert!(matches!(result, Ok(Admission::Accepted(_))));
    let answer = read.unwrap().0;
    assert_eq!((answer.tip, answer.generation), before);
    assert_eq!(after.unwrap().1, before.1 + 1);
}

#[test]
fn buffered_replay_matches_write_through_checkpoints_and_reopens_only_after_flush() {
    let now = 1_780_000_000;
    let network = Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis_bytes(network);
    let c001 = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    let c002 = include_bytes!("../../../../fixtures/regtest/plain/c002.bin");
    let root = std::env::temp_dir().join(format!(
        "buffered-replay-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();

    let dir_wt = root.join("wt");
    let dir_buf = root.join("buf");
    let dir_unflushed = root.join("unflushed");

    let mut wt = Replay::create(&dir_wt, network, genesis).unwrap();
    let mut buf = Replay::create_buffered(&dir_buf, network, genesis).unwrap();

    let o_wt = wt.connect(c001.to_vec(), now).unwrap();
    let o_buf = buf.connect(c001.to_vec(), now).unwrap();
    assert_eq!((o_buf.tip, o_buf.generation), (o_wt.tip, o_wt.generation));

    // A Coin query pinned at height 1 fails closed with Fault::Stale after height 2 commits to CoinCache.
    let stale_coin = buf
        .begin_query(Query::Coin(btc::OutPoint {
            txid: [0; 32],
            vout: 0,
        }))
        .unwrap();

    let o_wt = wt.connect(c002.to_vec(), now).unwrap();
    let o_buf = buf.connect(c002.to_vec(), now).unwrap();
    assert_eq!((o_buf.tip, o_buf.generation), (o_wt.tip, o_wt.generation));
    assert!(matches!(
        buf.complete_query(stale_coin.read()),
        Err(ReadFailure::Pinned {
            fault: Fault::Expired,
            ..
        })
    ));

    let (tip2, gen2) = buf.position().unwrap();
    assert_eq!((tip2.height, gen2), (2, 3));

    let mut ckpt_wt = Vec::new();
    let mut ckpt_buf = Vec::new();
    assert_eq!(wt.write_checkpoint(&mut ckpt_wt).unwrap(), 2);
    assert_eq!(buf.write_checkpoint(&mut ckpt_buf).unwrap(), 2);
    assert_eq!(ckpt_buf, ckpt_wt);

    // Flush buffered store -> coins_synced = 1 -> checkpoint matches and Replay::open succeeds.
    buf.flush_coins().unwrap();
    let mut ckpt_flushed = Vec::new();
    assert_eq!(buf.write_checkpoint(&mut ckpt_flushed).unwrap(), 2);
    assert_eq!(ckpt_flushed, ckpt_wt);
    drop(buf);
    let mut reopened = Replay::open(&dir_buf, network, genesis, now).unwrap();
    assert_eq!(reopened.position().unwrap(), (tip2, gen2));
    let mut ckpt_reopened = Vec::new();
    assert_eq!(reopened.write_checkpoint(&mut ckpt_reopened).unwrap(), 2);
    assert_eq!(ckpt_reopened, ckpt_wt);
    drop((wt, reopened));

    // Unflushed buffered store recovers via rev*.dat redo on Replay::open and matches write-through.
    let mut unflushed = Replay::create_buffered(&dir_unflushed, network, genesis).unwrap();
    unflushed.connect(c001.to_vec(), now).unwrap();
    drop(unflushed);
    let mut recovered = Replay::open(&dir_unflushed, network, genesis, now).unwrap();
    assert_eq!(recovered.position().unwrap().0.height, 1);
    assert!(recovered.coins_synced().unwrap());
    let mut ckpt_redo = Vec::new();
    assert_eq!(recovered.write_checkpoint(&mut ckpt_redo).unwrap(), 1);
    drop(recovered);

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn checkpoint_coins_persist_extend_flips_synced_and_buffered_reopen_recovers() {
    let now = 1_780_000_000;
    let network = Network::Regtest;
    let genesis = sc::lineage::Lineage::genesis_bytes(network);
    let c001 = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    let c002 = include_bytes!("../../../../fixtures/regtest/plain/c002.bin");
    let c003 = include_bytes!("../../../../fixtures/regtest/plain/c003.bin");
    let root = std::env::temp_dir().join(format!(
        "checkpoint-persist-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();

    // Flip proof: checkpoint (synced=1), then real persist(Extend) flips to 0.
    let dir_flip = root.join("flip");
    let mut flip = Replay::create_buffered(&dir_flip, network, genesis).unwrap();
    flip.connect(c001.to_vec(), now).unwrap();
    assert!(!flip.coins_synced().unwrap());
    flip.checkpoint_coins().unwrap();
    assert!(flip.coins_synced().unwrap());
    flip.connect(c002.to_vec(), now).unwrap();
    assert!(!flip.coins_synced().unwrap());
    drop(flip);
    // Dirty buffered store recovers cleanly via linear rev*.dat redo.
    let flip_reopened = Replay::reopen_buffered_regtest(&dir_flip, now).unwrap();
    assert_eq!(flip_reopened.position().unwrap().0.height, 2);
    assert!(flip_reopened.coins_synced().unwrap());
    drop(flip_reopened);

    // Recovery proof: checkpoint, buffered reopen succeeds, connect + checkpoint,
    // reopen again and match write-through checkpoints.
    let dir_buf = root.join("buf");
    let dir_wt = root.join("wt");
    let mut wt = Replay::create(&dir_wt, network, genesis).unwrap();
    let mut buf = Replay::create_buffered(&dir_buf, network, genesis).unwrap();
    let o = wt.connect(c001.to_vec(), now).unwrap();
    assert_eq!(buf.connect(c001.to_vec(), now).unwrap(), o);
    buf.checkpoint_coins().unwrap();
    drop(buf);
    let mut reopened = Replay::reopen_buffered_regtest(&dir_buf, now).unwrap();
    assert_eq!(reopened.position().unwrap().0.height, 1);
    let o = wt.connect(c002.to_vec(), now).unwrap();
    assert_eq!(reopened.connect(c002.to_vec(), now).unwrap(), o);
    reopened.checkpoint_coins().unwrap();
    drop(reopened);
    let mut reopened = Replay::reopen_buffered_regtest(&dir_buf, now).unwrap();
    assert_eq!(reopened.position().unwrap().0.height, 2);
    let o = wt.connect(c003.to_vec(), now).unwrap();
    assert_eq!(reopened.connect(c003.to_vec(), now).unwrap(), o);
    reopened.checkpoint_coins().unwrap();
    let mut ckpt_buf = Vec::new();
    let mut ckpt_wt = Vec::new();
    assert_eq!(reopened.write_checkpoint(&mut ckpt_buf).unwrap(), 3);
    assert_eq!(wt.write_checkpoint(&mut ckpt_wt).unwrap(), 3);
    assert_eq!(ckpt_buf, ckpt_wt);

    std::fs::remove_dir_all(root).unwrap();
}

fn temp_root(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn side_branch_verify_is_snapshot_free_and_busy_is_retryable() {
    let now = 1_780_000_000;
    let root = temp_root("side-branch");
    let c001 = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    let c002 = include_bytes!("../../../../fixtures/regtest/plain/c002.bin");
    let mut replay = Replay::regtest(&root, now).unwrap();
    replay.connect(c001.to_vec(), now).unwrap();
    // Re-validating c001 from genesis is a side branch: verify must complete
    // Script outside the snapshot lease and leave the active tip untouched.
    let job = replay.prepare(c001.to_vec(), now).unwrap();
    let anchor = job.anchor;
    let checked = job.verify(&ScriptVerifier::new());
    assert!(matches!(checked.validated, Ok((_, Some(_)))), "side branch");
    assert_eq!(replay.position().unwrap().0.height, 1);
    replay.direct.abandon(anchor).unwrap();
    // Saturate validation pins (MAX_VALIDATION = 2) so with_branch is Busy.
    let parent = replay.direct.parent().clone();
    let anchor = replay.direct.issue(now).unwrap();
    let cid = sc::extension::start(&replay.crypto, &parent, anchor, c002)
        .unwrap()
        .id();
    replay.direct.abandon(anchor).unwrap();
    let p1 = replay.store.pin_extension(cid).unwrap();
    let p2 = replay.store.pin_extension(cid).unwrap();
    let unknown = [0u8; 80];
    assert!(matches!(
        replay.try_download_headers(&[unknown], now),
        Ok(Admission::Busy(_))
    ));
    assert_eq!(replay.position().unwrap().0.height, 1);
    drop((p1, p2));
    assert!(matches!(
        replay.try_download_headers(&[unknown], now),
        Ok(Admission::Refused(_))
    ));
    drop(replay);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn shared_checkpoint_and_status_helpers_and_mainnet_history() {
    let now = 1_780_000_000;
    let root = temp_root("shared-checkpoint");
    // &self checkpoint_coins (no Arc::get_mut) and read-only status helpers.
    let replay = Replay::regtest(&root, now).unwrap();
    replay.checkpoint_coins().unwrap();
    assert_eq!(replay.coins_height().unwrap(), 0);
    assert_eq!(replay.current_floor().unwrap(), 0);
    let _ = (replay.wal_bytes(), replay.dbcache_bytes());
    drop(replay);
    std::fs::remove_dir_all(root).unwrap();

    let root = temp_root("mainnet-history");
    let mut chain = Replay::mainnet(&root, now).unwrap();
    let (tip, _) = chain.position().unwrap();
    assert!(chain.missing_history(tip.hash).unwrap().is_none());
    assert!(chain.deep_plan(tip.hash).unwrap().is_none());
    assert!(matches!(
        chain.restore_streaming(|_, _| Ok(Vec::new()), now),
        Ok(Admission::Accepted(()))
    ));
    assert!(matches!(
        chain.try_admit(vec![0u8; 81], now),
        Ok(Admission::Refused(_))
    ));
    drop(chain);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn empty_private_datadir_claims_and_nonempty_unknown_dir_fails() {
    let now = 1_780_000_000;
    let empty_dir = temp_root("empty-private-claim");
    std::fs::create_dir(&empty_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&empty_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let replay = Replay::open_buffered_network_with_progress(
        &empty_dir,
        btc::flags::Network::Regtest,
        now,
        || {},
    )
    .unwrap();
    assert_eq!(replay.position().unwrap().0.height, 0);
    drop(replay);
    std::fs::remove_dir_all(empty_dir).unwrap();

    let stray_dir = temp_root("nonempty-unknown");
    std::fs::create_dir(&stray_dir).unwrap();
    std::fs::write(stray_dir.join("stray.txt"), b"x").unwrap();
    assert!(
        Replay::open_network(&stray_dir, btc::flags::Network::Regtest, now).is_err(),
        "nonempty directory without valid store must fail closed"
    );
    std::fs::remove_dir_all(stray_dir).unwrap();
}

#[test]
fn buffered_query_returns_expired_on_concurrent_publish_and_audit_checks_lineage_ctx() {
    let now = 1_780_000_000;
    let root = temp_root("buffered-expired-and-audit");
    let mut replay = Replay::open_buffered_network_with_progress(
        &root,
        btc::flags::Network::Regtest,
        now,
        || {},
    )
    .unwrap();
    let c001 = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    let c002 = include_bytes!("../../../../fixtures/regtest/plain/c002.bin");
    replay.admit(c001.to_vec(), now).unwrap();

    // Pin a coin query at gen 2 while dirty, publish c002 (gen 3), then read:
    // must return retryable Fault::Expired (not Stale).
    let snap = replay
        .begin_query(Query::Coin(btc::OutPoint {
            txid: [0u8; 32],
            vout: 0,
        }))
        .unwrap();
    replay.admit(c002.to_vec(), now).unwrap();
    let res = replay.complete_query(snap.read());
    assert!(
        matches!(
            res,
            Err(ReadFailure::Pinned {
                fault: Fault::Expired,
                ..
            })
        ),
        "expected retryable Expired on buffered gen advance: {res:?}"
    );

    // Dirty buffered store recovers redo cleanly under reopen_audited (--reindex).
    drop(replay);
    let audited = Replay::reopen_audited(&root, btc::flags::Network::Regtest, now, |_, _| {
        Err("unexpected history fetch".into())
    })
    .unwrap();
    assert_eq!(audited.position().unwrap().0.height, 2);
    drop(audited);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn header_chain_advances_across_pages_and_compares_work_high_limb_first() {
    // Limb-carry check: [0, 1, 0, 0] > [u64::MAX, 0, 0, 0] (Rust array Ord would get this backwards).
    assert!(chainwork_greater([0, 1, 0, 0], [u64::MAX, 0, 0, 0]));
    assert!(!chainwork_greater([u64::MAX, 0, 0, 0], [0, 1, 0, 0]));
    assert!(chainwork_greater(
        [0, 0, 0, 2],
        [u64::MAX, u64::MAX, u64::MAX, 1]
    ));
    assert!(!chainwork_greater([1, 2, 3, 4], [1, 2, 3, 4]));

    let now = 1_780_000_000;
    let root = temp_root("header-chain-multi-page");
    let mut replay = Replay::regtest(&root, now).unwrap();
    let (genesis_tip, _) = replay.position().unwrap();
    let c001 = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
    let c002 = include_bytes!("../../../../fixtures/regtest/plain/c002.bin");
    let h1: [u8; 80] = c001[..80].try_into().unwrap();
    let h2: [u8; 80] = c002[..80].try_into().unwrap();

    let Admission::Accepted(mut hc) = replay.start_header_chain(genesis_tip.hash, now).unwrap()
    else {
        panic!("expected accepted header chain at genesis");
    };
    let page1 = hc.advance(&[h1], now).unwrap();
    assert_eq!(page1.len(), 1);
    assert_eq!(page1[0].1, 1);
    let page2 = hc.advance(&[h2], now).unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0].1, 2);
    assert_eq!(hc.tip().height, 2);
    assert!(hc.beats_work(genesis_tip.work));
    // Re-feeding h1 after h2 must fail ancestry check without advancing.
    assert!(hc.advance(&[h1], now).is_err());
    assert_eq!(hc.tip().height, 2);

    // Unknown parent returns Refused.
    assert!(matches!(
        replay.start_header_chain([0xaa; 32], now),
        Ok(Admission::Refused(_))
    ));
    drop(replay);
    std::fs::remove_dir_all(root).unwrap();
}
