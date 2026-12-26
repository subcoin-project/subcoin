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
fn reopen_preserves_checkpoint_and_advances_once() {
    let root = std::env::temp_dir().join(format!(
        "reopen-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let original = *include_bytes!("../../../fixtures/mainnet/genesis.bin");
    assert!(Replay::create(&root, Network::Regtest, &original).is_err());
    assert!(!root.exists());
    let mut genesis = original;
    genesis[68..80].copy_from_slice(&[0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 2, 0, 0, 0]);
    let mut replay = Replay::create(&root, Network::Regtest, &genesis).unwrap();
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
    let (c001, expected1) = load("c001");
    let out = replay.connect(c001, NOW).unwrap();
    assert_eq!(out.tip.height, 1);
    assert_eq!(out.generation, 2);
    assert_eq!(
        out.tip
            .hash
            .iter()
            .rev()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        expected1
    );
    let first_tip = out.tip;
    assert_eq!(replay.position().unwrap(), (first_tip, 2));
    let mut before = Vec::new();
    assert_eq!(replay.write_checkpoint(&mut before).unwrap(), 1);
    assert_eq!(&before[48..80], &first_tip.hash);
    drop(replay);
    assert!(Replay::open(&root, Network::Mainnet, &original, NOW).is_err());
    let mut reopened = Replay::open(&root, Network::Regtest, &genesis, NOW).unwrap();
    assert!(Replay::open(&root, Network::Regtest, &genesis, NOW).is_err());
    assert_eq!(reopened.position().unwrap(), (first_tip, 2));
    let mut after = Vec::new();
    assert_eq!(reopened.write_checkpoint(&mut after).unwrap(), 1);
    assert_eq!(after, before);
    let (c002, expected2) = load("c002");
    let out = reopened.connect(c002, NOW).unwrap();
    assert_eq!(out.tip.height, 2);
    assert_eq!(out.generation, 3);
    assert_eq!(
        out.tip
            .hash
            .iter()
            .rev()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        expected2
    );
    let second_tip = out.tip;
    assert_eq!(reopened.position().unwrap(), (second_tip, 3));
    let mut final_checkpoint = Vec::new();
    assert_eq!(reopened.write_checkpoint(&mut final_checkpoint).unwrap(), 2);
    assert_eq!(&final_checkpoint[48..80], &second_tip.hash);
    assert_eq!(&final_checkpoint[80..88], &2u64.to_le_bytes());
    assert!(reopened.connect(load("c002").0, NOW).is_err());
    assert_eq!(reopened.position().unwrap(), (second_tip, 3));
    let mut retry_checkpoint = Vec::new();
    assert_eq!(reopened.write_checkpoint(&mut retry_checkpoint).unwrap(), 2);
    assert_eq!(retry_checkpoint, final_checkpoint);
    drop(reopened);
    fs::remove_dir_all(&root).unwrap();
    assert!(!root.exists());
}
