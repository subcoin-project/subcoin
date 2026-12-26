use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
use subcoin_node::regtest_fixture::replay;

fn manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("fixtures/regtest/plain/manifest.tsv")
}

#[test]
fn ordered_publications_overlap_and_restart() {
    let root = std::env::temp_dir().join(format!("subcoin-fork-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("state");
    let trace = root.join("observations");
    replay(&manifest(), "fork", &dir, &trace).unwrap();
    let bytes = fs::read(&trace).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let mut published = Vec::new();
    let mut answers = Vec::new();
    let mut rejection = false;
    for line in text.lines() {
        let f: Vec<_> = line.split('\t').collect();
        match f[2] {
            "publish" => published.push((f[1], f[6], f[7])),
            "answer" => answers.push((f[4], f[6], f[9])),
            "return" if f[1] == "103" => {
                assert_eq!(f[9], "bad-txns-inputs-missingorspent");
                assert_eq!(&f[4..6], &f[6..8]);
                rejection = true;
            }
            _ => (),
        }
    }
    assert!(rejection);
    assert_eq!(published.len(), 103);
    assert_eq!(published[100].0, "101");
    assert_eq!(published[101].0, "102");
    assert_eq!(published[100].2, published[101].2);
    assert_eq!(published[102].0, "104");
    assert_eq!(published[102].1, "104");
    assert_ne!(published[101].2, published[102].2);
    assert_eq!(answers.len(), 2);
    assert_eq!((answers[0].0, answers[0].1), ("103", "104"));
    assert!(answers[0].2.ends_with(".103.4999999000.101.0.51"));
    assert!(answers[1].2.ends_with(".104.absent"));
    let saved = Sha256::digest(&bytes);
    assert!(replay(&manifest(), "fork", &dir, &trace).is_err());
    assert_eq!(Sha256::digest(fs::read(trace).unwrap()), saved);
    assert!(replay(&manifest(), "order", &dir, &root.join("wrong")).is_err());
    let restart = root.join("restart");
    replay(&manifest(), "fork", &dir, &restart).unwrap();
    let resumed = fs::read_to_string(restart).unwrap();
    assert_eq!(resumed.lines().count(), 2);
    assert!(resumed.contains("\trecover\t") && resumed.contains("fork.2.104\n"));
    fs::remove_dir_all(root).unwrap();
}
