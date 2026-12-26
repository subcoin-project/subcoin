#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use subcoin_consensus::flags::Network;
use subcoin_node::direct::Replay;

const NOW: u64 = 1_780_000_000;

#[test]
fn direct_replay_and_competing_admissions_match_core_coins() {
    let root = std::env::temp_dir().join(format!(
        "direct-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut genesis = *include_bytes!("../../../fixtures/mainnet/genesis.bin");
    assert!(Replay::create(&root, Network::Regtest, &genesis).is_err());
    assert!(!root.exists());
    genesis[68..80].copy_from_slice(&[0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 2, 0, 0, 0]);
    let mut replay = Replay::create(&root, Network::Regtest, &genesis).unwrap();
    assert!(Replay::create(&root, Network::Regtest, &genesis).is_err());
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/regtest/plain");
    let manifest = fs::read(base.join("manifest.tsv")).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&manifest)),
        "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2"
    );
    let load = |name: &str| {
        let raw = fs::read(base.join(format!("{name}.bin"))).unwrap();
        let row = std::str::from_utf8(&manifest)
            .unwrap()
            .lines()
            .find(|line| line.split('\t').next() == Some(name))
            .unwrap()
            .split('\t')
            .collect::<Vec<_>>();
        assert_eq!(format!("{:x}", Sha256::digest(&raw)), row[2]);
        (raw, row[5].to_owned())
    };
    let mut bad = load("c001").0;
    *bad.last_mut().unwrap() ^= 1;
    assert!(replay.connect(bad, NOW).is_err());
    assert_eq!(replay.position().unwrap().0.height, 0);
    let mut empty = Vec::new();
    assert_eq!(replay.write_checkpoint(&mut empty).unwrap(), 0);
    assert_eq!(empty.len(), 88);
    for h in 1..=101 {
        let (block, expected) = load(&if h == 101 {
            "a101".into()
        } else {
            format!("c{h:03}")
        });
        let out = replay.connect(block, NOW).unwrap();
        assert_eq!(out.tip.height, h);
        assert_eq!(out.generation, u64::from(h) + 1);
        assert_eq!(
            out.tip
                .hash
                .iter()
                .rev()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            expected
        );
    }
    let mut before = Vec::new();
    replay.write_checkpoint(&mut before).unwrap();
    assert!(replay.connect(load("b101").0, NOW).is_err());
    assert_eq!(replay.position().unwrap().1, 102);
    let mut after = Vec::new();
    replay.write_checkpoint(&mut after).unwrap();
    assert_eq!(before, after);
    let checkpoint = |name: &str| {
        let row = std::str::from_utf8(&manifest)
            .unwrap()
            .lines()
            .find(|s| s.split('\t').next() == Some(name))
            .unwrap()
            .split('\t')
            .collect::<Vec<_>>();
        let bytes = fs::read(base.join(row[7])).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), row[8]);
        bytes
    };
    assert_eq!(before, checkpoint("a101"));
    let tied = replay.admit(load("b101").0, NOW).unwrap();
    assert_eq!(tied.kind, subcoin_chainstate::Kind::Catalog);
    assert_eq!(tied.generation, 103);
    drop(replay);
    let mut replay = Replay::regtest(&root, NOW).unwrap();
    assert_eq!(replay.position().unwrap(), (tied.tip, 103));
    assert!(replay.admit(load("inv_dblspend_102").0, NOW).is_err());
    let mut tied_coins = Vec::new();
    replay.write_checkpoint(&mut tied_coins).unwrap();
    assert_eq!(before, tied_coins);
    let applied = replay.admit(load("c102").0, NOW).unwrap();
    assert_eq!(applied.kind, subcoin_chainstate::Kind::Apply);
    assert_eq!(applied.generation, 104);
    drop(replay);
    let mut replay = Replay::regtest(&root, NOW).unwrap();
    assert_eq!(replay.position().unwrap(), (applied.tip, 104));
    let mut reorg = Vec::new();
    replay.write_checkpoint(&mut reorg).unwrap();
    assert_eq!(reorg, checkpoint("c102"));
    drop(replay);
    assert!(subcoin_storage::Store::open(&root).is_err());
    fs::remove_dir_all(root).unwrap();
}
