#![forbid(unsafe_code)]

use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use subcoin_chainstate::{
    extension::{Anchor, Step, start},
    lineage::Lineage,
};
use subcoin_consensus::flags::Network;
use subcoin_node::crypto::ScriptVerifier;
use subcoin_storage::Store;

const NOW: u64 = 1_780_000_000;

#[test]
fn pin_extension_binds_coins_and_mtps_to_one_request() {
    let root = std::env::temp_dir().join(format!(
        "pins-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut genesis = *include_bytes!("../../../fixtures/mainnet/genesis.bin");
    genesis[68..80].copy_from_slice(&[0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 2, 0, 0, 0]);
    let crypto = ScriptVerifier::new();
    let parent = Lineage::genesis(&crypto, Network::Regtest, &genesis).unwrap();
    let (store, boot) = Store::create_native(&root, &parent).unwrap();
    let c001 = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/regtest/plain/c001.bin"),
    )
    .unwrap();
    let a1 = Anchor {
        boot,
        generation: 1,
        snapshot: 1,
        job: 1,
        now: NOW,
    };
    let a2 = Anchor {
        boot,
        generation: 1,
        snapshot: 2,
        job: 2,
        now: NOW,
    };
    assert!(
        store
            .pin_extension(
                start(&crypto, &parent, Anchor { boot: 2, ..a1 }, &c001)
                    .unwrap()
                    .id()
            )
            .is_err()
    );
    assert!(
        store
            .pin_extension(
                start(
                    &crypto,
                    &parent,
                    Anchor {
                        generation: 2,
                        ..a1
                    },
                    &c001
                )
                .unwrap()
                .id()
            )
            .is_err()
    );
    let p1 = start(&crypto, &parent, a1, &c001).unwrap();
    let id1 = p1.id();
    let keys1 = p1.keys().to_vec();
    let p2 = start(&crypto, &parent, a2, &c001).unwrap();
    let id2 = p2.id();
    let keys2 = p2.keys().to_vec();
    assert_ne!(id1, id2);
    assert_eq!((id1.anchor().boot, id2.anchor().boot), (1, 1));
    assert_ne!(id1.anchor().job, id2.anchor().job);
    assert_ne!(id1.anchor().snapshot, id2.anchor().snapshot);
    let mut b1 = store.pin_extension(id1).unwrap();
    let mut b2 = store.pin_extension(id2).unwrap();
    assert!(b1.coins(id2, &keys1).is_err());
    let reply1 = b1.coins(id1, &keys1).unwrap();
    assert!(b1.coins(id1, &keys1).is_err());
    let reply2 = b2.coins(id2, &keys2).unwrap();
    let m1 = p1.coins(id1, reply1).unwrap();
    let mtp1 = m1.id();
    let m2 = p2.coins(id2, reply2).unwrap();
    let mtp2 = m2.id();
    assert_eq!(
        (mtp1.anchor(), mtp1.parent(), mtp1.network(), mtp1.digest()),
        (id1.anchor(), id1.parent(), id1.network(), id1.digest())
    );
    assert_eq!((id1.step(), mtp1.step()), (Step::Coins, Step::Mtp));
    assert!(b1.mtps(mtp2, m1.heights()).is_err());
    let mut fresh = store.pin_extension(id1).unwrap();
    assert_eq!(fresh.coins(id1, &keys1).unwrap().len(), keys1.len());
    assert_eq!(fresh.mtps(mtp1, &[0]).unwrap(), vec![(0, 1296688602)]);
    let r2 = b2.mtps(mtp2, m2.heights()).unwrap();
    m2.complete(&crypto, mtp2, r2).unwrap();
    let a = store.pin_extension(id1).unwrap();
    let last = store.pin_extension(id2).unwrap();
    assert!(store.pin_extension(id1).is_err());
    drop(a);
    assert!(store.pin_extension(id1).is_ok());
    drop(last);
    drop(store);
    fs::remove_dir_all(root).unwrap();
}
