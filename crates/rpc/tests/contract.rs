//! Codec checks against supplied pinned views.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::str::FromStr;

use subcoin_chainstate::Tip;
use subcoin_primitives::{Coin, Hash, OutPoint};
use subcoin_rpc::codec::{
    Found, HEADER_BYTES, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, Malformed, Method, PinContext,
    PostPin, PostPinStatus, PrePinError, Reply, decode, encode,
};

const RPC_TSV: &str = include_str!("../../../conformance/dispatch/rpc.tsv");
const RPC_STATE_TSV: &str = include_str!("../../../conformance/dispatch/rpc-state.tsv");
const RPC_HEADER: &str = "id\tbefore\trequest_hex\treply_hex\teffects";
const STATE_HEADER: &str = "id\tnetwork\tgeneration\ttip\theight\trules_id\theader\tchainwork\tcoin_txid\tvout\tvalue_sat\tbirth\tcoinbase\tscript";

struct StateRow {
    network: u8,
    generation: u64,
    context: PinContext,
    header: [u8; HEADER_BYTES],
    coin: Option<(OutPoint, Coin)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureClass {
    OverCap,
    MissingLf,
    Pipelined,
    Malformed,
}

fn parse_str<T: FromStr>(s: &str) -> Result<T, String>
where
    T::Err: Display,
{
    s.parse().map_err(|e| format!("parse `{s}`: {e}"))
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    let nib = |b: u8| match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(format!("invalid lowercase hex byte 0x{b:02x}")),
    };
    let (chunks, tail) = hex.as_bytes().as_chunks::<2>();
    if !tail.is_empty() {
        return Err("odd hex length".into());
    }
    chunks
        .iter()
        .map(|p| Ok((nib(p[0])? << 4) | nib(p[1])?))
        .collect()
}

fn decode_fixed<const N: usize>(hex: &str) -> Result<[u8; N], String> {
    decode_hex(hex)?
        .try_into()
        .map_err(|v: Vec<u8>| format!("expected {N}B, got {}B", v.len()))
}

fn parse_work_be(hex: &str) -> Result<[u64; 4], String> {
    let bytes = decode_fixed::<32>(hex)?;
    let mut work = [0u64; 4];
    for (i, chunk) in bytes.as_chunks::<8>().0.iter().enumerate() {
        work[3 - i] = u64::from_be_bytes(*chunk);
    }
    Ok(work)
}

fn rev(mut h: Hash) -> Hash {
    h.reverse();
    h
}

fn parse_before(raw: &str) -> Result<BTreeMap<&str, &str>, String> {
    let mut map = BTreeMap::new();
    for pair in raw.split(';') {
        let (k, v) = pair
            .split_once('=')
            .ok_or_else(|| format!("bad before: {pair}"))?;
        if k.is_empty() || v.is_empty() || map.insert(k, v).is_some() {
            return Err(format!("invalid/duplicate before key `{k}`"));
        }
    }
    Ok(map)
}

fn load_states(tsv: &str) -> Result<BTreeMap<&str, StateRow>, String> {
    let mut lines = tsv.lines();
    if lines.next() != Some(STATE_HEADER) {
        return Err("unexpected rpc-state.tsv header".into());
    }
    let mut out = BTreeMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 14 {
            return Err(format!("expected 14 state cols, got {}", c.len()));
        }
        let coin = if c[8] == "-" {
            if !c[9..14].iter().all(|&x| x == "-") {
                return Err(format!("{}: partial coin row", c[0]));
            }
            None
        } else {
            let coinbase = match c[12] {
                "0" => false,
                "1" => true,
                other => return Err(format!("{}: bad coinbase `{other}`", c[0])),
            };
            let script = if c[13] == "empty" {
                Vec::new()
            } else {
                decode_hex(c[13])?
            };
            Some((
                OutPoint {
                    txid: decode_fixed(c[8])?,
                    vout: parse_str(c[9])?,
                },
                Coin {
                    sats: parse_str(c[10])?,
                    height: parse_str(c[11])?,
                    coinbase,
                    script,
                },
            ))
        };
        let row = StateRow {
            network: parse_str(c[1])?,
            generation: parse_str(c[2])?,
            context: PinContext {
                rules_id: decode_fixed(c[5])?,
                tip: Tip {
                    hash: decode_fixed(c[3])?,
                    height: parse_str(c[4])?,
                    work: parse_work_be(c[7])?,
                },
            },
            header: decode_fixed(c[6])?,
            coin,
        };
        if out.insert(c[0], row).is_some() {
            return Err(format!("duplicate state id {}", c[0]));
        }
    }
    Ok(out)
}

fn evaluate_case(
    id: &str,
    before: &BTreeMap<&str, &str>,
    req_bytes: &[u8],
    states: &BTreeMap<&str, StateRow>,
) -> (Option<FailureClass>, Vec<u8>) {
    let flag = |k, v| before.get(k).copied() == Some(v);
    if let Some(len_str) = before.get("len") {
        assert_eq!(
            req_bytes.len(),
            parse_str::<usize>(len_str).expect("len"),
            "{id}: req len"
        );
    }
    let expect_malformed = before.contains_key("malformed")
        || before.contains_key("len")
        || flag("scope", "mutating_method");
    let req = match decode(req_bytes) {
        Err(Malformed) => {
            assert!(expect_malformed, "{id}: unexpected decode rejection");
            let class = if req_bytes.len() > MAX_REQUEST_BYTES {
                FailureClass::OverCap
            } else if !req_bytes.ends_with(b"\n") {
                FailureClass::MissingLf
            } else if req_bytes.iter().filter(|&&b| b == b'\n').count() > 1 {
                FailureClass::Pipelined
            } else {
                FailureClass::Malformed
            };
            return (
                Some(class),
                encode(&Reply::PrePin(PrePinError::Malformed)).expect("encode"),
            );
        }
        Ok(req) => {
            assert!(!expect_malformed, "{id}: expected decode rejection");
            req
        }
    };
    let net: u8 = parse_str(before.get("net").copied().expect("net")).expect("net");
    let generation: u64 = parse_str(before.get("gen").copied().expect("gen")).expect("gen");
    let state = states.get(id);
    if let Some(st) = state {
        assert_eq!(
            (st.network, st.generation),
            (net, generation),
            "{id}: state mismatch"
        );
    }
    match req.method {
        Method::Tip => {}
        Method::Header(h) => {
            assert_ne!(h, rev(h), "{id}: palindromic header hash");
            if flag("order", "reversed_hash") {
                let tip = states.get("RP-V01").expect("RP-V01").context.tip.hash;
                assert_eq!(h, rev(tip), "{id}: expected display-reversed header hash");
            } else if let Some(st) = state {
                assert_eq!(h, st.context.tip.hash, "{id}: header hash order");
            }
        }
        Method::Coin(op) => {
            assert_ne!(op.txid, rev(op.txid), "{id}: palindromic txid");
            if flag("order", "reversed_txid") {
                let txid = states
                    .get("RP-V05")
                    .expect("RP-V05")
                    .coin
                    .as_ref()
                    .expect("coin")
                    .0
                    .txid;
                assert_eq!(op.txid, rev(txid), "{id}: expected display-reversed txid");
            } else if let Some(st) = state {
                assert_eq!(
                    op,
                    st.coin.as_ref().expect("state coin").0,
                    "{id}: coin outpoint"
                );
            }
        }
    }
    let reply = if flag("pool", "32/32") {
        Reply::PrePin(PrePinError::Busy { id: req.id })
    } else if flag("fence", "1") {
        Reply::PrePin(PrePinError::Unavailable { id: req.id })
    } else {
        let expired = before
            .get("lease_ms")
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|ms| ms >= 5_000);
        let body = if flag("snap", "unavail") {
            PostPin::Status {
                method: req.method.kind(),
                status: PostPinStatus::Unavailable,
            }
        } else if expired {
            PostPin::Status {
                method: req.method.kind(),
                status: PostPinStatus::Expired,
            }
        } else if flag("post_busy", "1") {
            PostPin::Status {
                method: req.method.kind(),
                status: PostPinStatus::Busy,
            }
        } else {
            match (req.method, state) {
                (Method::Tip, Some(st)) => PostPin::Found {
                    context: &st.context,
                    payload: Found::Tip,
                },
                (Method::Header(hash), Some(st)) if st.context.tip.hash == hash => PostPin::Found {
                    context: &st.context,
                    payload: Found::Header {
                        hash,
                        header: st.header,
                    },
                },
                (Method::Coin(outpoint), Some(st)) => match &st.coin {
                    Some((op, coin)) if *op == outpoint => PostPin::Found {
                        context: &st.context,
                        payload: Found::Coin {
                            outpoint,
                            coin: coin.clone(),
                        },
                    },
                    _ => PostPin::Status {
                        method: req.method.kind(),
                        status: PostPinStatus::Absent,
                    },
                },
                (Method::Header(_) | Method::Coin(_), _) => PostPin::Status {
                    method: req.method.kind(),
                    status: PostPinStatus::Absent,
                },
                (Method::Tip, None) => panic!("{id}: missing state row for found get_tip"),
            }
        };
        Reply::PostPin {
            id: req.id,
            generation,
            body,
        }
    };
    (None, encode(&reply).expect("encode reply"))
}

#[test]
fn rpc_tsv_exact_byte_fixtures() {
    let states = load_states(RPC_STATE_TSV).expect("parse rpc-state.tsv");
    assert_eq!(states.len(), 7, "expected 7 rpc-state.tsv contexts");
    let mut lines = RPC_TSV.lines();
    assert_eq!(lines.next(), Some(RPC_HEADER), "unexpected rpc.tsv header");

    let mut seen = BTreeSet::new();
    let mut matched_states = 0usize;
    for line in lines.filter(|l| !l.is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 5, "expected 5 rpc.tsv cols: {line}");
        let (id, before_raw, req_hex, reply_hex, effects) =
            (cols[0], cols[1], cols[2], cols[3], cols[4]);
        assert!(seen.insert(id), "duplicate rpc.tsv id {id}");
        if states.contains_key(id) {
            matched_states = matched_states.checked_add(1).expect("state count");
        }
        let before = parse_before(before_raw).expect("before");
        let req_bytes = decode_hex(req_hex).expect("request_hex");
        let (failure, actual_reply) = evaluate_case(id, &before, &req_bytes, &states);

        // Fixture output columns are read only here at assertion time.
        let expected_reply = decode_hex(reply_hex).expect("reply_hex");
        assert_eq!(
            actual_reply, expected_reply,
            "{id}: exact reply bytes mismatch"
        );
        assert!(
            actual_reply.len() <= MAX_REPLY_BYTES,
            "{id}: reply exceeds cap"
        );
        let has = |tag: &str| effects.split(';').any(|e| e == tag);
        match failure {
            Some(FailureClass::OverCap) => assert!(has("over_cap=4097"), "{id}: over_cap"),
            Some(FailureClass::MissingLf) => assert!(has("reject=missing_lf"), "{id}: missing_lf"),
            Some(FailureClass::Pipelined) => {
                assert!(has("reject=second_request"), "{id}: second_request");
            }
            Some(FailureClass::Malformed) | None => {
                assert!(!effects.contains("over_cap="), "{id}: unexpected over_cap");
            }
        }
    }
    assert_eq!(seen.len(), 35, "expected 35 rpc.tsv cases");
    assert_eq!(
        matched_states, 7,
        "expected all 7 rpc-state.tsv contexts matched"
    );
}

#[test]
fn fixture_parser_regressions() {
    assert!(decode_hex("0A").is_err());
    assert!(decode_hex("abc").is_err());
    assert!(parse_before("net=0;net=1").is_err());
    assert_eq!(
        parse_work_be("0000000000000000000000000000000000000000000000000000000100010001").unwrap(),
        [0x0000_0001_0001_0001, 0, 0, 0]
    );
    assert_eq!(
        parse_work_be("0102030405060708000000000000000000000000000000000000000000000002").unwrap(),
        [2, 0, 0, 0x0102_0304_0506_0708]
    );
}
