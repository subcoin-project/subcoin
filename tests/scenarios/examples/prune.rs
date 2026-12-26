#![forbid(unsafe_code)]
//! Core regtest blocks in left/0.raw..291.raw and right/0.raw..293.raw, common through height 2.
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};
use subcoin_chainstate::Kind;
use subcoin_consensus::{Hash, OutPoint};
use subcoin_node::direct::{Query, Replay, Value};

const NOW: u64 = 1_780_000_000;

fn hash(raw: &[u8]) -> Hash {
    Sha256::digest(Sha256::digest(&raw[..80])).into()
}

fn visible(chain: &mut Replay, height: u32, raw: &[u8], active: bool) {
    let header = raw[..80].try_into().unwrap();
    // These fixtures have one coinbase transaction. Its txid is the merkle root.
    assert_eq!(raw[80], 1);
    let coin = OutPoint {
        txid: raw[36..68].try_into().unwrap(),
        vout: 0,
    };
    let (tip, generation) = chain.position().unwrap();
    let mut read = |q| {
        let answer = chain.query(q).unwrap().0;
        assert_eq!((answer.tip, answer.generation), (tip, generation));
        answer.value
    };
    if active {
        assert_eq!(
            read(Query::ActiveHash(height)),
            Value::ActiveHash(hash(raw))
        );
        assert_eq!(read(Query::Header(hash(raw))), Value::Header(Some(header)));
        assert!(
            matches!(read(Query::Coin(coin)),Value::Coin(Some(c)) if c.height==height && c.coinbase)
        );
    } else {
        assert_eq!(read(Query::Coin(coin)), Value::Coin(None));
    }
}

fn main() -> subcoin_node::Result<()> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let root = args.next().expect("vectors_dir");
    let store = args.next().expect("fresh store_dir");
    assert!(args.next().is_none() && !store.try_exists().unwrap());
    let read = |side: &str, h: u32| {
        let path = root.join(side).join(format!("{h}.raw"));
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file() && (81..=4_000_000).contains(&meta.len()));
        fs::read(path).unwrap()
    };
    let left = |h| read("left", h);
    let right = |h| read("right", h);
    let mut r = Replay::regtest(&store, NOW)?;
    assert_eq!(r.position()?.0.hash, hash(&left(0)));
    for h in 1..=291 {
        let raw = left(h);
        let id = hash(&raw);
        let out = r.connect(raw, NOW)?;
        assert_eq!(
            (out.tip.height, out.tip.hash, out.generation),
            (h, id, u64::from(h) + 1)
        );
        if h == 287 || h == 288 {
            assert_eq!(r.prune()?, None);
        }
    }
    let original = r.position()?;
    let prune = r.prune()?.expect("prune 1..=3");
    assert_eq!(
        (prune.kind, prune.tip, prune.generation),
        (Kind::Prune, original.0, original.1)
    );
    assert_eq!(r.prune()?, None);
    for h in [1, 2, 3, 4, 291] {
        visible(&mut r, h, &left(h), true);
    }
    assert_eq!(left(2), right(2));
    assert_ne!(left(3), right(3));
    let err = r.admit(right(3), NOW).unwrap_err();
    assert!(err.to_string().contains("Unavailable"), "{err}");
    assert_eq!(r.position()?, original);
    visible(&mut r, 291, &left(291), true);
    drop(r);
    println!("pruned 1..3, active tip unchanged after missing-history fork");
    assert!(Replay::regtest(&store, NOW).is_err());
    for mode in 0..=3 {
        let mut count = 0;
        let attempted = Replay::recover_regtest(&store, NOW, |h, id| {
            count += 1;
            let mut raw = left(h);
            assert_eq!((h, hash(&raw)), (count, id));
            if h == 3 {
                match mode {
                    0 => return Err("peer disconnected".into()),
                    1 => raw = right(h),
                    2 => *raw.last_mut().unwrap() ^= 1,
                    _ => {}
                }
            }
            Ok(raw)
        });
        assert_eq!(count, 3);
        if mode < 3 {
            assert!(attempted.is_err());
            continue;
        }
        r = attempted?;
        assert_eq!(r.position()?, original);
        visible(&mut r, 3, &left(3), true);
        println!(
            "restore rolled back on disconnect, wrong header, and changed body, then succeeded"
        );
        for h in 3..=292 {
            let block = right(h);
            let id = hash(&block);
            let out = r.admit(block, NOW)?;
            assert_eq!(out.generation, original.1 + u64::from(h - 2));
            if h <= 291 {
                assert_eq!((out.kind, out.tip), (Kind::Catalog, original.0));
            } else {
                assert_eq!((out.kind, out.tip.hash), (Kind::Apply, id));
            }
        }
        visible(&mut r, 2, &left(2), true);
        visible(&mut r, 3, &left(3), false);
        visible(&mut r, 291, &left(291), false);
        visible(&mut r, 292, &right(292), true);
        let winner = r.position()?;
        drop(r);
        r = Replay::regtest(&store, NOW)?;
        assert_eq!(r.position()?, winner);
        let out = r.connect(right(293), NOW)?;
        assert_eq!((out.tip.hash, out.generation), (hash(&right(293)), 583));
        visible(&mut r, 293, &right(293), true);
        println!(
            "289-block switch, durable reopen and next block at generation {}",
            out.generation
        );
        return Ok(());
    }
    unreachable!()
}
