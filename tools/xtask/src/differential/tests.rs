use super::Host;
use std::collections::BTreeMap;
use subcoin_consensus::{
    Change, Coin, Context, Crypto, Decision, Error, Input, OutPoint, ReadReply, RulesId, View,
    ViewId, begin, overlay, resume,
};

const FIRST: &[u8] = include_bytes!("../../../../fixtures/regtest/plain/c001.bin");
const EARLIEST: u64 = 1_700_000_001 - 7200;

fn start(bytes: &[u8], now: u64) -> Decision {
    let context = Context::genesis();
    let id = ViewId {
        rules: RulesId::RegtestV31Plain,
        generation: 0,
        active: context.tip(),
        parent: context.tip(),
        snapshot: 4,
    };
    begin(
        &Host,
        View { id, context, now },
        Input {
            bytes: bytes.to_vec(),
            boot: 7,
            job: 1,
        },
    )
}

#[test]
fn future_block_retries_at_inclusive_boundary() {
    assert!(matches!(
        start(FIRST, EARLIEST - 1),
        Decision::Defer("time-too-new")
    ));
    let Decision::Need(p) = start(FIRST, EARLIEST) else {
        panic!()
    };
    let request = p.need().clone();
    let key = request.keys[0];
    let d = resume(
        &Host,
        p,
        ReadReply {
            request,
            coins: Some(vec![(key, None)]),
        },
    );
    assert!(matches!(d,Decision::Validated(v) if v.context().mtp()==1_700_000_001));
}

#[test]
fn exact_read_required() {
    for i in 0..15 {
        let Decision::Need(p) = start(FIRST, EARLIEST + 1) else {
            panic!()
        };
        let mut request = p.need().clone();
        let key = request.keys[0];
        let mut coins = Some(vec![(key, None)]);
        match i {
            0 => request.boot += 1,
            1 => request.job += 1,
            2 => request.step += 1,
            3 => request.view.snapshot += 1,
            4 => request.view.generation += 1,
            5 => request.view.parent[0] ^= 1,
            6 => request.view.active[0] ^= 1,
            7 => request.now += 1,
            8 => request.digest[0] ^= 1,
            9 => request.keys.clear(),
            10 => coins = None,
            11 => coins = Some(vec![]),
            12 => coins = Some(vec![(key, None), (key, None)]),
            13 => coins = Some(vec![(OutPoint { vout: 1, ..key }, None)]),
            _ => {
                coins = Some(vec![(
                    key,
                    Some(Coin {
                        sats: 1,
                        height: 1,
                        coinbase: true,
                        script: vec![81],
                    }),
                )])
            }
        }
        let d = resume(&Host, p, ReadReply { request, coins });
        assert!(matches!(d, Decision::Defer(_)), "case {i} produced {d:?}");
    }
}

#[test]
fn no_truncated_or_ambiguous_input_can_advance() {
    for end in 0..FIRST.len() {
        assert!(!matches!(
            start(&FIRST[..end], EARLIEST),
            Decision::Need(_) | Decision::Validated(_)
        ));
    }
    assert!(matches!(
        start(&[0; 4097], EARLIEST),
        Decision::Unsupported("input-too-large")
    ));
    let mut bad = FIRST.to_vec();
    bad[81] ^= 1;
    assert!(matches!(
        start(&bad, EARLIEST),
        Decision::Reject("bad-txnmrklroot")
    ));
    bad = FIRST.to_vec();
    bad.splice(80..81, [253, 1, 0]);
    assert!(matches!(
        start(&bad, EARLIEST),
        Decision::Reject("non-canonical-compact-size")
    ));
    bad = FIRST.to_vec();
    bad[85] = 0;
    assert!(matches!(start(&bad, EARLIEST), Decision::Unsupported(_)));
    bad = FIRST.to_vec();
    bad[72..76].fill(0);
    assert!(matches!(
        start(&bad, EARLIEST),
        Decision::Reject("high-hash")
    ));
    bad = FIRST.to_vec();
    bad[68..72].copy_from_slice(&Context::genesis().mtp().to_le_bytes());
    for nonce in 0u32..256 {
        bad[76..80].copy_from_slice(&nonce.to_le_bytes());
        if Host.sha256d(&bad[..80])[31] < 0x7f {
            break;
        }
    }
    assert!(matches!(
        start(&bad, EARLIEST),
        Decision::Reject("time-too-old")
    ));
}

#[test]
fn undo_mismatch_leaves_even_the_verified_suffix_intact() {
    let key = OutPoint {
        txid: [7; 32],
        vout: 0,
    };
    let coin = Coin {
        sats: 100,
        height: 10,
        coinbase: false,
        script: vec![81],
    };
    let other = OutPoint { vout: 1, ..key };
    let mut view = BTreeMap::from([(other, coin.clone())]);
    let create = |key| Change {
        key,
        before: None,
        after: Some(coin.clone()),
    };
    let before = view.clone();
    assert_eq!(
        overlay::undo(&mut view, &[create(key), create(other)]),
        Err(Error::Deferred("undo-mismatch"))
    );
    assert_eq!(view, before);
}
