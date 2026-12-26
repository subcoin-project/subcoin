use super::*;
use crate::Activation;
use alloc::vec;
use core::cell::Cell;
use subcoin_consensus::Change;

const BODY_LEN: usize = 80;
const OP_PREIMAGE_BYTES: u64 = 163;
const PLAN_FIXED_BYTES: u64 = 162;
const PER_STEP_PLAN_BYTES: u64 = 132;

#[derive(Default)]
struct CountingCrypto {
    calls: Cell<usize>,
    bytes: Cell<u64>,
}

impl Crypto for CountingCrypto {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        self.calls
            .set(self.calls.get().checked_add(1).expect("calls"));
        let len = u64::try_from(msg.len()).expect("len");
        self.bytes
            .set(self.bytes.get().checked_add(len).expect("bytes"));
        let mut out = [0u8; 32];
        let mut acc = 0xcbf2_9ce4_8422_2325u64;
        for (i, &b) in msg.iter().enumerate() {
            acc = acc.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b);
            out[i & 31] ^= acc as u8;
        }
        out[..8]
            .iter_mut()
            .zip(len.to_le_bytes())
            .for_each(|(s, b)| *s ^= b);
        out
    }
}

fn durable(ticket: Ticket, result: ResultKind) -> Event {
    Event::Durable(Receipt { ticket, result })
}

fn expect_write(effect: Effect) -> Write {
    let Effect::Persist(write) = effect else {
        panic!("expected persist, got {effect:?}")
    };
    *write
}

fn step_write(state: &mut State, crypto: &CountingCrypto, event: Event) -> Write {
    expect_write(state.step(crypto, event))
}

// Synthetic Plan::Apply fixture for staging cursor and crypto-byte accounting.
// This test bypasses block admission. The regtest slice stops at 149.
fn synthetic_plan(base: Tip, count: usize) -> (Plan, Vec<Hash>, Tip) {
    assert!(count > 0);
    let mut connect = Vec::with_capacity(count);
    let mut steps = Vec::with_capacity(count);
    let (mut parent, mut prev, mut last_body) = (base.hash, base.hash, Vec::new());
    for i in 0..count {
        let no = u32::try_from(i).expect("idx").checked_add(1).expect("no");
        let mut hash = [0u8; 32];
        hash[0] = 0x5a;
        hash[1..5].copy_from_slice(&no.to_le_bytes());
        assert_ne!(hash, base.hash);
        let mut body = vec![0u8; BODY_LEN];
        body[..4].copy_from_slice(&no.to_le_bytes());
        body[4..36].copy_from_slice(&prev);
        let coin = Coin {
            sats: 5_000_000_000,
            height: no,
            coinbase: true,
            script: vec![0x51],
        };
        let changes = vec![Change {
            key: OutPoint {
                txid: hash,
                vout: 0,
            },
            before: None,
            after: Some(coin),
        }];
        connect.push(hash);
        steps.push(Step { hash, changes });
        (parent, prev, last_body) = (prev, hash, body);
    }
    let work_add = u64::try_from(count)
        .expect("count")
        .checked_mul(2)
        .expect("work");
    let work = [
        base.work[0].checked_add(work_add).expect("tip work"),
        0,
        0,
        0,
    ];
    let target = Tip {
        hash: prev,
        height: u32::try_from(count).expect("height"),
        work,
    };
    let block = Block {
        tip: target,
        parent,
        context: Context::genesis(),
        bytes: last_body,
        changes: steps.last().expect("step").changes.clone(),
    };
    let route = branch::Route {
        fork: base.hash,
        disconnect: Vec::new(),
        connect: connect.clone(),
    };
    (
        Plan::Apply(Activation {
            rebuild: true,
            block,
            route,
            steps,
            staged: None,
        }),
        connect,
        target,
    )
}

fn drive_staged(count: usize, finalize: bool) -> (usize, usize, u64, u64) {
    let crypto = CountingCrypto::default();
    let mut state = State::genesis(1).expect("genesis");
    let (base, base_gen) = (state.tip(), state.generation());
    let (plan, hashes, target) = synthetic_plan(base, count);
    let mut write = expect_write(state.reserve(&crypto, plan).expect("reserve"));
    let mut visited = vec![0usize; count];
    let mut per_stage = 0u64;
    for (cursor, &expected_hash) in hashes.iter().enumerate() {
        let Write::Reserve(res) = write else {
            panic!("expected Reserve")
        };
        let seq = u64::try_from(cursor)
            .expect("cursor")
            .checked_add(1)
            .expect("seq");
        assert_eq!(
            (res.ticket().request.kind, res.ticket().request.sequence),
            (Kind::Stage, seq)
        );
        assert_eq!(
            (res.ticket().request.generation, res.ticket().request.base),
            (base_gen, base)
        );
        assert_eq!((state.tip(), state.generation()), (base, base_gen));
        let before = crypto.bytes.get();
        let Write::Stage(st) = step_write(
            &mut state,
            &crypto,
            durable(res.ticket(), ResultKind::Reserved),
        ) else {
            panic!("expected Stage")
        };
        assert_eq!(
            (
                st.payload().rebuild,
                st.payload().namespace,
                st.payload().target
            ),
            (true, 1, target.hash)
        );
        assert_eq!(
            (st.payload().cursor, st.payload().step.hash),
            (u32::try_from(cursor).expect("u32"), expected_hash)
        );
        visited[cursor] = visited[cursor].checked_add(1).expect("visit");
        assert_eq!((state.tip(), state.generation()), (base, base_gen));
        let out = Outcome {
            request: st.ticket().request,
            kind: Kind::Stage,
            generation: base_gen,
            tip: base,
        };
        write = step_write(
            &mut state,
            &crypto,
            durable(st.ticket(), ResultKind::Terminal(Box::new(out))),
        );
        let delta = crypto.bytes.get().checked_sub(before).expect("delta");
        if cursor == 0 {
            per_stage = delta;
        } else {
            assert_eq!(delta, per_stage);
        }
        assert_eq!((state.tip(), state.generation()), (base, base_gen));
    }
    assert!(visited.iter().all(|&v| v == 1));
    let Write::Reserve(apply_res) = write else {
        panic!("expected Apply Reserve")
    };
    let apply_seq = u64::try_from(count)
        .expect("count")
        .checked_add(1)
        .expect("apply seq");
    assert_eq!(
        (
            apply_res.ticket().request.kind,
            apply_res.ticket().request.sequence
        ),
        (Kind::Apply, apply_seq)
    );
    assert_eq!(
        (
            apply_res.ticket().request.generation,
            apply_res.ticket().request.base
        ),
        (base_gen, base)
    );
    let Write::Apply(app) = step_write(
        &mut state,
        &crypto,
        durable(apply_res.ticket(), ResultKind::Reserved),
    ) else {
        panic!("expected Apply")
    };
    assert_eq!(
        (app.payload().steps.len(), app.payload().staged),
        (count, Some(1))
    );
    assert_eq!(
        (state.tip(), state.generation(), state.coins.len()),
        (base, base_gen, 0)
    );
    assert_eq!(state.journal.check(state.generation(), state.tip()), Ok(()));
    if finalize {
        let next_gen = base_gen.checked_add(1).expect("next gen");
        let out = Outcome {
            request: app.ticket().request,
            kind: Kind::Apply,
            generation: next_gen,
            tip: target,
        };
        let done = state.step(
            &crypto,
            durable(app.ticket(), ResultKind::Terminal(Box::new(out))),
        );
        assert!(matches!(done, Effect::Reply(Reply::Committed(o)) if o == out));
        assert_eq!(
            (state.tip(), state.generation(), state.coins.len()),
            (target, next_gen, count)
        );
        assert_eq!(state.journal.check(state.generation(), state.tip()), Ok(()));
    }
    (
        visited.iter().sum(),
        crypto.calls.get(),
        crypto.bytes.get(),
        per_stage,
    )
}

#[test]
fn staged_visits_and_crypto_bytes_scale_linearly_100_and_200() {
    let expected = |n: u64| {
        let plan = (BODY_LEN as u64)
            .checked_add(PLAN_FIXED_BYTES)
            .expect("p")
            .checked_add(PER_STEP_PLAN_BYTES.checked_mul(n).expect("s"))
            .expect("plan");
        let ops = n.checked_add(1).expect("n+1").checked_mul(2).expect("2n+2");
        let calls = usize::try_from(ops.checked_add(2).expect("calls")).expect("usize");
        (
            calls,
            plan.checked_add(ops.checked_mul(OP_PREIMAGE_BYTES).expect("op"))
                .expect("tot"),
        )
    };
    let (v100, c100, b100, step100) = drive_staged(100, true);
    let (v200, c200, b200, step200) = drive_staged(200, false);
    assert_eq!((v100, v200), (100, 200));
    assert_eq!((c100, b100), expected(100));
    assert_eq!((c200, b200), expected(200));
    let per_stage = OP_PREIMAGE_BYTES.checked_mul(2).expect("2op");
    assert_eq!((step100, step200), (per_stage, per_stage));
    assert!(b200 < b100.checked_mul(2).expect("2x"));
}

#[test]
fn stale_and_early_publish_stage_receipts_never_revisit_or_publish() {
    let crypto = CountingCrypto::default();
    let mut state = State::genesis(1).expect("genesis");
    let (base, base_gen) = (state.tip(), state.generation());
    let (plan, _, target) = synthetic_plan(base, 20);
    let Write::Reserve(r0) = expect_write(state.reserve(&crypto, plan).expect("reserve")) else {
        panic!()
    };
    let Write::Stage(s0) = step_write(
        &mut state,
        &crypto,
        durable(r0.ticket(), ResultKind::Reserved),
    ) else {
        panic!()
    };
    let o0 = Outcome {
        request: s0.ticket().request,
        kind: Kind::Stage,
        generation: base_gen,
        tip: base,
    };
    let Write::Reserve(r1) = step_write(
        &mut state,
        &crypto,
        durable(s0.ticket(), ResultKind::Terminal(Box::new(o0))),
    ) else {
        panic!()
    };
    let calls_before = crypto.calls.get();
    assert!(matches!(
        state.step(&crypto, durable(r0.ticket(), ResultKind::Reserved)),
        Effect::Idle
    ));
    assert!(matches!(
        state.step(
            &crypto,
            durable(s0.ticket(), ResultKind::Terminal(Box::new(o0)))
        ),
        Effect::Idle
    ));
    assert_eq!(crypto.calls.get(), calls_before);
    let Write::Stage(s1) = step_write(
        &mut state,
        &crypto,
        durable(r1.ticket(), ResultKind::Reserved),
    ) else {
        panic!()
    };
    let forged = Outcome {
        request: s1.ticket().request,
        kind: Kind::Stage,
        generation: base_gen,
        tip: target,
    };
    assert!(
        matches!(state.step(&crypto, durable(s1.ticket(), ResultKind::Terminal(Box::new(forged)))), Effect::Reconcile(req) if req == s1.ticket().request)
    );
    assert!(state.fenced());
    assert_eq!((state.tip(), state.generation()), (base, base_gen));
}
