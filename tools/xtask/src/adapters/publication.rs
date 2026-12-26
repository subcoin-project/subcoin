//! AUTH and PUB check abstract trace cuts. They cannot mint permits or attest to storage.
//! REC uses the live journal with distinct tags for matching and moved identities.
use std::collections::VecDeque;

use subcoin_chainstate::{Fault, Journal, Kind, Outcome, Recovery, Request, Tip};

const TAG_OK: u8 = 0x00;
const TAG_INVALID: u8 = 0x01;
const TAG_STALE: u8 = 0x02;
const TAG_BUSY: u8 = 0x03;
const TAG_QUARANTINE: u8 = 0x05;
const TAG_UNAVAILABLE: u8 = 0x05;
const TAG_STOP: u8 = 0x06;
const TAG_CONFLICT: u8 = 0x06;

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    match rule {
        "LOCAL-AUTH" => Ok(local_auth(input)),
        "LOCAL-PUB" => Ok(local_pub(input)),
        "LOCAL-REC" => Ok(local_rec(input)),
        _ => Err(format!("unsupported publication rule: {rule}")),
    }
}

fn valid_header(version: u8, network: u8) -> bool {
    version == 1 && network <= 1
}

fn parse_bool(byte: u8) -> Option<bool> {
    match byte {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

fn read_u64_le(bytes: Option<&[u8]>) -> Option<u64> {
    Some(u64::from_le_bytes(bytes?.try_into().ok()?))
}

fn abstract_tip(tag: u8) -> Tip {
    Tip {
        hash: [tag; 32],
        height: 0,
        work: [0; 4],
    }
}

fn make_req(sequence: u64, kind: Kind, base: Tip) -> Request {
    Request {
        sequence,
        digest: [0u8; 32],
        generation: 1,
        base,
        kind,
    }
}

fn apply_outcome(base: Tip, tip: Tip) -> Outcome {
    let request = make_req(1, Kind::Apply, base);
    Outcome {
        request,
        kind: Kind::Apply,
        generation: 2,
        tip,
    }
}

fn local_auth(input: &[u8]) -> Vec<u8> {
    let Ok(f) = <[u8; 23]>::try_from(input) else {
        return vec![TAG_INVALID];
    };
    let (
        Some(cur),
        Some(plan),
        Some(eq_tip),
        Some(best),
        Some(same_ctx),
        Some(pending),
        Some(before_ok),
    ) = (
        read_u64_le(f.get(2..10)),
        read_u64_le(f.get(10..18)),
        parse_bool(f[18]),
        parse_bool(f[19]),
        parse_bool(f[20]),
        parse_bool(f[21]),
        parse_bool(f[22]),
    )
    else {
        return vec![TAG_INVALID];
    };
    if !valid_header(f[0], f[1]) || cur == 0 || plan == 0 {
        return vec![TAG_INVALID];
    }
    if pending {
        return vec![TAG_BUSY];
    }
    if plan != cur || !eq_tip || !best || !same_ctx {
        return vec![TAG_STALE];
    }
    if !before_ok {
        return vec![TAG_QUARANTINE];
    }
    let Some(next) = cur.checked_add(1) else {
        return vec![TAG_STOP];
    };
    let mut out = Vec::with_capacity(9);
    out.push(TAG_OK);
    out.extend_from_slice(&next.to_le_bytes());
    out
}

fn local_pub(input: &[u8]) -> Vec<u8> {
    let Ok([ver, net, op, cut, permit, gen_ok]) = <[u8; 6]>::try_from(input) else {
        return vec![TAG_INVALID];
    };
    let (Some(permit), Some(gen_ok)) = (parse_bool(permit), parse_bool(gen_ok)) else {
        return vec![TAG_INVALID];
    };
    if !valid_header(ver, net) || op > 3 || cut > 2 {
        return vec![TAG_INVALID];
    }
    if !permit || !gen_ok {
        return vec![TAG_STALE];
    }
    if cut == 0 {
        return vec![TAG_OK, u8::from(op != 0), 0, 0, 0, 0];
    }
    let replied = u8::from(cut == 2);
    let (pending, batch, published, terminal) = match op {
        0 => (1, 0, 0, 0),
        1 => (0, 1, 0, 1),
        2 => (0, 0, 1, 1),
        3 => (0, 0, 0, 1),
        _ => return vec![TAG_INVALID],
    };
    vec![TAG_OK, pending, batch, published, terminal, replied]
}

fn local_rec(input: &[u8]) -> Vec<u8> {
    let Ok([ver, net, integrity, cat, same_dig, same_base, recon]) = <[u8; 7]>::try_from(input)
    else {
        return vec![TAG_INVALID];
    };
    let (Some(integrity), Some(same_dig), Some(same_base), Some(recon)) = (
        parse_bool(integrity),
        parse_bool(same_dig),
        parse_bool(same_base),
        parse_bool(recon),
    ) else {
        return vec![TAG_INVALID];
    };
    if !valid_header(ver, net) || cat > 3 {
        return vec![TAG_INVALID];
    }
    if !integrity {
        return vec![TAG_UNAVAILABLE];
    }
    let query = [u8::from(!same_dig); 32];
    let (base, moved) = (abstract_tip(0), abstract_tip(1));
    let (journal, seq, generation, active) = match cat {
        0 => (Journal::default(), 1, 1, base),
        1 => (Journal::default(), 0, 1, base),
        2 if same_base => (
            Journal {
                sequence: 1,
                pending: Some(make_req(1, Kind::Apply, base)),
                ..Journal::default()
            },
            1,
            1,
            base,
        ),
        2 => (
            Journal {
                sequence: 2,
                pending: Some(make_req(2, Kind::Apply, base)),
                outcomes: VecDeque::from([apply_outcome(base, moved)]),
                ..Journal::default()
            },
            2,
            2,
            moved,
        ),
        3 if same_base => {
            let request = make_req(1, Kind::Stage, base);
            let outcome = Outcome {
                request,
                kind: Kind::Stage,
                generation: 1,
                tip: base,
            };
            (
                Journal {
                    sequence: 1,
                    outcomes: VecDeque::from([outcome]),
                    ..Journal::default()
                },
                1,
                1,
                base,
            )
        }
        3 => (
            Journal {
                sequence: 1,
                outcomes: VecDeque::from([apply_outcome(base, moved)]),
                ..Journal::default()
            },
            1,
            2,
            moved,
        ),
        _ => return vec![TAG_INVALID],
    };
    match journal.resolve(seq, query, generation, active) {
        Ok(Recovery::Fresh) => vec![TAG_OK, 0x00],
        Ok(Recovery::Replay(_)) => vec![TAG_OK, 0x01],
        Ok(Recovery::Revalidate(_)) => vec![TAG_OK, if recon { 0x02 } else { 0x03 }],
        Ok(Recovery::NeedCancel(_)) => vec![TAG_OK, 0x03],
        Err(Fault::Retired) => vec![TAG_STALE],
        Err(Fault::Conflict) => vec![TAG_CONFLICT],
        Err(_) => vec![TAG_INVALID],
    }
}
