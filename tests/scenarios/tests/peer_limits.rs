use subcoin_p2p::retained::{ReleaseOutcome, Token, Transfers, Waiter};
use subcoin_p2p::sync::{BlockHash, SessionId};
use subcoin_p2p::wire::can_read;

const TSV: &str = include_str!("../../../conformance/dispatch/peer-limits.tsv");

fn hash(b: u8) -> BlockHash {
    [b; 32]
}

fn pair() -> (Transfers, Token, Token) {
    let mut t = Transfers::new();
    let w = Waiter {
        job: 1,
        consumer: 1,
    };
    let e1 = t
        .handoff(SessionId(1), hash(0xA1), 81, &[w], 81)
        .unwrap()
        .pop()
        .unwrap();
    let e2 = t
        .handoff(SessionId(2), hash(0xB2), 86, &[w], 86)
        .unwrap()
        .pop()
        .unwrap();
    (t, e1, e2)
}

#[test]
fn read_limits() {
    let mut seen = Vec::new();
    for row in TSV.lines().skip(1) {
        let [id, before, event, after, effect]: [&str; 5] =
            row.split('\t').collect::<Vec<_>>().try_into().unwrap();
        let Some(size) = event.strip_prefix("RX(") else {
            continue;
        };
        seen.push(id);
        let [outside, owned, unread]: [usize; 3] = before
            .split('/')
            .map(|n| n.parse().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let chunk = size.strip_suffix(')').unwrap().parse::<usize>().unwrap();
        let read = can_read(outside, owned, unread, chunk);
        assert_eq!(effect, if read { "read" } else { "backpressure" }, "{id}");
        let n = if read { unread + chunk } else { unread };
        assert_eq!(after, format!("{outside}/{owned}/{n}"), "{id}");
    }
    assert_eq!(seen, ["PL-part", "PL-max", "PL-over"]);
}

#[test]
fn read_overflow() {
    assert!(!can_read(usize::MAX, 0, 0, 1));
    assert!(!can_read(0, 0, usize::MAX, 1));
    assert!(!can_read(0, 0, 1, usize::MAX));
    assert!(can_read(536_870_912, 0, 0, 0));
}

#[test]
fn pl_return_frees_pre_disconnect_token_once() {
    let (mut t, e1, e2) = pair();
    assert_eq!((e1.tid(), e1.origin(), e1.bytes()), (1, SessionId(1), 81));
    assert_eq!((e2.tid(), e2.origin(), e2.bytes()), (2, SessionId(2), 86));
    assert_eq!(
        (t.charged(), t.active_bodies(), t.active_tokens()),
        (167, 2, 2)
    );
    assert_eq!(t.release(e1, 81), ReleaseOutcome::Freed(81));
    assert_eq!(
        (t.charged(), t.active_bodies(), t.active_tokens()),
        (86, 1, 1)
    );
    assert_eq!(t.release(e2, 86), ReleaseOutcome::Freed(86));
    assert_eq!(
        (t.charged(), t.active_bodies(), t.active_tokens()),
        (0, 0, 0)
    );
}

#[test]
fn pl_repeat_stale_after_release() {
    let (mut t, e1, e2) = pair();
    assert_eq!(t.release(e1, 81), ReleaseOutcome::Freed(81));
    assert_eq!(t.release(e1, 81), ReleaseOutcome::Stale);
    assert_eq!(
        (t.charged(), t.active_bodies(), t.active_tokens()),
        (86, 1, 1)
    );
    assert_eq!(t.release(e2, 86), ReleaseOutcome::Freed(86));
}

#[test]
fn pl_wrong_length_is_stale() {
    let (mut t, e1, e2) = pair();
    assert_eq!(t.release(e1, 81), ReleaseOutcome::Freed(81));
    assert_eq!(t.release(e2, 85), ReleaseOutcome::Stale);
    assert_eq!(
        (t.charged(), t.active_bodies(), t.active_tokens()),
        (86, 1, 1)
    );
    assert_eq!(t.release(e2, 86), ReleaseOutcome::Freed(86));
    assert_eq!(t.charged(), 0);
}
