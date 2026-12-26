#![forbid(unsafe_code)]
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use subcoin_node::regtest_fixture::replay;
use subcoin_storage::Store;

const MANIFEST_SHA: &str = "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2";
const GENESIS_HEX: &str = "0f9188f13cb7b2c71f2a335e3a4fc328bf5beb436012afca590b1a11466e2206";
const GENESIS_WORK: &str = "0000000000000000000000000000000000000000000000000000000000000002";
const PROFILE: &str = "regtest-v31-plain";
const FORK_TAIL: &[&str] = &["a101", "b101", "inv_dblspend_102", "c102"];
const ORDER_TAIL: &[&str] = &[
    "inv_neg_amount_101",
    "inv_over_max_money_101",
    "inv_dup_inputs_101",
    "inv_neg_fee_101",
    "inv_reverse_order_101",
    "inv_excess_subsidy_101",
    "order_valid_101",
];

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Result<Self, String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let p = std::env::temp_dir().join(format!(
                "subcoin-oracle-{tag}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&p) {
                Ok(()) => return Ok(Self(p)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{e}")),
            }
        }
        Err("exhausted exclusive temp dir attempts".into())
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    File::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?
        .take(max.checked_add(1).ok_or("limit")?)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if buf.len() as u64 > max {
        Err(format!("{} exceeds {max}", path.display()))
    } else {
        Ok(buf)
    }
}
fn hex_lower(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    b.iter()
        .flat_map(|&x| {
            [
                H[usize::from(x >> 4)] as char,
                H[usize::from(x & 15)] as char,
            ]
        })
        .collect()
}
fn sha256_hex(b: &[u8]) -> String {
    hex_lower(&Sha256::digest(b))
}
fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
fn flip_hex32(s: &str) -> Result<String, String> {
    if !is_hex64(s) {
        return Err(format!("bad hex32: {s}"));
    }
    Ok(s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .rev()
        .flat_map(|p| [p[0] as char, p[1] as char])
        .collect())
}
fn work_hex(w: [u64; 4]) -> String {
    format!("{:016x}{:016x}{:016x}{:016x}", w[3], w[2], w[1], w[0])
}

#[derive(Clone)]
struct Row {
    sha: String,
    expected: String,
    height: u32,
    tip_disp: String,
    tip_raw: String,
    work: String,
    coins: String,
    coins_sha: String,
}
struct Summary {
    generation: u64,
    accepted: usize,
    rejected: usize,
    tip_row: Row,
}
struct CoinRow<'a> {
    txid: [u8; 32],
    vout: u32,
    sats_le: [u8; 8],
    height: u32,
    coinbase: bool,
    script: &'a [u8],
}

fn parse_manifest(raw: &[u8]) -> Result<BTreeMap<String, Row>, String> {
    let body = std::str::from_utf8(raw)
        .map_err(|e| e.to_string())?
        .strip_suffix('\n')
        .ok_or("manifest LF")?;
    let mut out = BTreeMap::new();
    for (i, line) in body.split('\n').enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let &[id, _, sha, exp, h, tip, work, coins, csha] = f.as_slice() else {
            return Err(format!("line {}: cols", i + 1));
        };
        let ok_c = (coins == "-" && csha == "-") || (coins != "-" && is_hex64(csha));
        if !is_hex64(sha) || !is_hex64(work) || !ok_c || exp.is_empty() {
            return Err(format!("line {}: col", i + 1));
        }
        let row = Row {
            sha: sha.into(),
            expected: exp.into(),
            height: h.parse().map_err(|_| "height")?,
            tip_disp: tip.into(),
            tip_raw: flip_hex32(tip)?,
            work: work.into(),
            coins: coins.into(),
            coins_sha: csha.into(),
        };
        if out.insert(id.into(), row).is_some() {
            return Err(format!("dup {id}"));
        }
    }
    Ok(out)
}
fn case_ids(case: &str) -> Result<Vec<String>, String> {
    match case {
        "order" => Ok((1..=99)
            .map(|i| format!("c{i:03}"))
            .chain(["inv_age99_100".into(), "c100".into()])
            .chain(ORDER_TAIL.iter().map(|&s| s.into()))
            .collect()),
        "fork" => Ok((1..=100)
            .map(|i| format!("c{i:03}"))
            .chain(FORK_TAIL.iter().map(|&s| s.into()))
            .collect()),
        _ => Err(format!("unknown case {case}")),
    }
}

fn verify_trace(
    case: &str,
    ids: &[String],
    rows: &BTreeMap<String, Row>,
    raw: &[u8],
) -> Result<Summary, String> {
    let body = std::str::from_utf8(raw)
        .map_err(|e| e.to_string())?
        .strip_suffix('\n')
        .ok_or("trace LF")?;
    let (mut epoch, mut tip, mut work) = (1u64, flip_hex32(GENESIS_HEX)?, GENESIS_WORK.to_owned());
    let (mut idx, mut accepted, mut rejected, mut active_row, mut closed) =
        (0usize, 0usize, 0usize, None::<Row>, false);
    let (mut pending, open_det) = (
        None::<(u64, &Row, bool, u64, String, String, bool)>,
        format!("{case}.1.0"),
    );
    for (n, line) in body.split('\n').enumerate() {
        if closed {
            return Err("rows after shutdown".into());
        }
        let f: Vec<&str> = line.split('\t').collect();
        let &[seq_s, op_s, ev, dig, bg_s, bt, ag_s, at, prof, det] = f.as_slice() else {
            return Err("trace cols".into());
        };
        let (seq, op, bg, ag): (u64, u64, u64, u64) = (
            seq_s.parse().map_err(|_| "seq")?,
            op_s.parse().map_err(|_| "op")?,
            bg_s.parse().map_err(|_| "bg")?,
            ag_s.parse().map_err(|_| "ag")?,
        );
        if seq != (n as u64).checked_add(1).ok_or("seq")?
            || prof != PROFILE
            || !is_hex64(dig)
            || !is_hex64(bt)
            || !is_hex64(at)
        {
            return Err(format!("row {seq}: hdr"));
        }
        if n == 0 {
            if (op, ev, bg, bt, ag, at, det)
                != (
                    0,
                    "open",
                    1,
                    tip.as_str(),
                    1,
                    tip.as_str(),
                    open_det.as_str(),
                )
            {
                return Err("open".into());
            }
            continue;
        }
        match ev {
            "invoke" => {
                if pending.is_some() {
                    return Err("nested invoke".into());
                }
                let (id, want_op) = (
                    ids.get(idx).ok_or("extra invoke")?,
                    (idx as u64).checked_add(1).ok_or("op")?,
                );
                let row = rows.get(id).ok_or("missing row")?;
                if (op, dig, bg, bt, ag, at, det)
                    != (
                        want_op,
                        row.sha.as_str(),
                        epoch,
                        tip.as_str(),
                        epoch,
                        tip.as_str(),
                        id.as_str(),
                    )
                {
                    return Err(format!("invoke {id}"));
                }
                let (ok, act) = (
                    row.expected == "ok",
                    row.expected == "ok" && row.work.as_str() > work.as_str(),
                );
                let (ng, (nt, nw)) = (
                    if ok {
                        epoch.checked_add(1).ok_or("epoch")?
                    } else {
                        epoch
                    },
                    if act {
                        (row.tip_raw.clone(), row.work.clone())
                    } else {
                        (tip.clone(), work.clone())
                    },
                );
                pending = Some((op, row, act, ng, nt, nw, false));
            }
            "publish" => {
                let p = pending.as_mut().ok_or("orphan publish")?;
                if p.0 != op
                    || p.1.expected != "ok"
                    || p.6
                    || (bg, bt, ag, at) != (epoch, tip.as_str(), p.3, p.4.as_str())
                {
                    return Err(format!("publish {op}"));
                }
                p.6 = true;
            }
            "return" => {
                let (pop, row, act, ng, nt, nw, pubd) = pending.take().ok_or("orphan return")?;
                if pop != op || (bg, bt, ag, at) != (epoch, tip.as_str(), ng, nt.as_str()) {
                    return Err(format!("return pos {op}"));
                }
                if row.expected == "ok" {
                    if !pubd
                        || det
                            .strip_prefix(if act { "Apply." } else { "Catalog." })
                            .and_then(|s| s.parse::<u64>().ok())
                            .is_none()
                    {
                        return Err(format!("ok return {op}: {det}"));
                    }
                    (epoch, tip, work, accepted) =
                        (ng, nt, nw, accepted.checked_add(1).ok_or("acc")?);
                    if act {
                        active_row = Some(row.clone());
                    }
                } else {
                    if pubd || det != row.expected || dig != sha256_hex(row.expected.as_bytes()) {
                        return Err(format!("reject {op}: {det}"));
                    }
                    rejected = rejected.checked_add(1).ok_or("rej")?;
                }
                idx = idx.checked_add(1).ok_or("idx")?;
            }
            "shutdown" => {
                if pending.is_some()
                    || idx != ids.len()
                    || (op, bg, bt, ag, at, det)
                        != (0, epoch, tip.as_str(), epoch, tip.as_str(), "joined")
                    || dig != sha256_hex(case.as_bytes())
                {
                    return Err("shutdown".into());
                }
                closed = true;
            }
            "query" | "pin" | "answer" => {
                if case != "fork"
                    || pending.is_some()
                    || !matches!(op, 201 | 202)
                    || (ag, at) != (epoch, tip.as_str())
                    || (ev != "answer" && (bg, bt) != (ag, at))
                {
                    return Err(format!("query {seq}"));
                }
            }
            "validate" | "read" | "reserve" | "apply" | "catalog" | "stage" | "cancel"
            | "validated-step" | "read-complete" | "reserved" | "durable" | "rolled-back" => {
                if pending.as_ref().is_none_or(|p| p.0 != op) || (bg, bt) != (ag, at) {
                    return Err(format!("step {seq}"));
                }
            }
            _ => return Err(format!("unexpected event {ev}")),
        }
    }
    if !closed || idx != ids.len() {
        return Err("incomplete trace".into());
    }
    Ok(Summary {
        generation: epoch,
        accepted,
        rejected,
        tip_row: active_row.ok_or("no active tip")?,
    })
}

fn encode_coins<'a>(
    genesis: [u8; 32],
    tip: [u8; 32],
    rows: impl IntoIterator<Item = CoinRow<'a>>,
) -> Result<Vec<u8>, String> {
    let (mut out, z, mut count, mut prev) = (
        Vec::with_capacity(88),
        0u64.to_le_bytes(),
        0u64,
        None::<([u8; 32], u32)>,
    );
    for s in [&b"subcoin/coins/1\0"[..], &genesis[..], &tip[..], &z[..]] {
        out.extend_from_slice(s);
    }
    for r in rows {
        if prev.is_some_and(|p| p >= (r.txid, r.vout)) {
            return Err("coin order".into());
        }
        prev = Some((r.txid, r.vout));
        let (v, h, c, l) = (
            r.vout.to_le_bytes(),
            r.height.to_le_bytes(),
            [u8::from(r.coinbase)],
            u32::try_from(r.script.len())
                .map_err(|_| "script len")?
                .to_le_bytes(),
        );
        for s in [
            &r.txid[..],
            &v[..],
            &r.sats_le[..],
            &h[..],
            &c[..],
            &l[..],
            r.script,
        ] {
            out.extend_from_slice(s);
        }
        count = count.checked_add(1).ok_or("coin count")?;
    }
    out[80..88].copy_from_slice(&count.to_le_bytes());
    Ok(out)
}

fn verify_db(fixtures: &Path, db_dir: &Path, s: &Summary) -> Result<Vec<u8>, String> {
    let (store, boot, img) = Store::open(db_dir).map_err(|e| format!("reopen: {e}"))?;
    let (got_gen, got_tip) = (
        flip_hex32(&hex_lower(&img.genesis))?,
        flip_hex32(&hex_lower(&img.tip.hash))?,
    );
    if boot != 2
        || got_gen != GENESIS_HEX
        || img.generation != s.generation
        || img.blocks.len() != s.accepted
        || img.tip.height != s.tip_row.height
        || got_tip != s.tip_row.tip_disp
        || work_hex(img.tip.work) != s.tip_row.work
    {
        return Err("db meta mismatch".into());
    }
    let actual = encode_coins(
        img.genesis,
        img.tip.hash,
        img.coins.iter().map(|(op, c)| CoinRow {
            txid: op.txid,
            vout: op.vout,
            sats_le: c.sats.to_le_bytes(),
            height: c.height,
            coinbase: c.coinbase,
            script: &c.script,
        }),
    )?;
    drop(store);
    let pinned = read_bounded(&fixtures.join(&s.tip_row.coins), 1_048_576)?;
    if sha256_hex(&pinned) != s.tip_row.coins_sha || actual != pinned {
        Err("coins mismatch".into())
    } else {
        Ok(actual)
    }
}

#[test]
fn order_and_fork_corpora_match_manifest_and_reopened_coins() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("fixtures/regtest/plain");
    let (manifest_path, raw) = (
        fixtures.join("manifest.tsv"),
        read_bounded(&fixtures.join("manifest.tsv"), 131_072).unwrap(),
    );
    let rows = parse_manifest(&raw).unwrap();
    assert_eq!((sha256_hex(&raw).as_str(), rows.len()), (MANIFEST_SHA, 112));
    let (od, fd) = (
        TempDir::new("order").unwrap(),
        TempDir::new("fork").unwrap(),
    );
    let (o_db, o_tr, f_db, f_tr) = (
        od.0.join("db"),
        od.0.join("tr"),
        fd.0.join("db"),
        fd.0.join("tr"),
    );
    for (c, db, tr) in [("order", &o_db, &o_tr), ("fork", &f_db, &f_tr)] {
        replay(&manifest_path, c, db, tr).unwrap();
    }
    let o_sum = verify_trace(
        "order",
        &case_ids("order").unwrap(),
        &rows,
        &read_bounded(&o_tr, 33_554_432).unwrap(),
    )
    .unwrap();
    let f_sum = verify_trace(
        "fork",
        &case_ids("fork").unwrap(),
        &rows,
        &read_bounded(&f_tr, 33_554_432).unwrap(),
    )
    .unwrap();
    assert_eq!(
        (
            o_sum.generation,
            o_sum.accepted,
            o_sum.rejected,
            o_sum.tip_row.coins.as_str()
        ),
        (102, 101, 7, "order_valid_101.coins")
    );
    assert_eq!(
        (
            f_sum.generation,
            f_sum.accepted,
            f_sum.rejected,
            f_sum.tip_row.coins.as_str()
        ),
        (104, 103, 1, "c102.coins")
    );
    let (o_coins, f_coins) = (
        verify_db(&fixtures, &o_db, &o_sum).unwrap(),
        verify_db(&fixtures, &f_db, &f_sum).unwrap(),
    );
    assert!(o_coins != f_coins && o_sum.tip_row.tip_disp != f_sum.tip_row.tip_disp);
}

#[cfg(test)]
mod regression {
    use super::*;
    #[test]
    fn side_branch_tip_and_rejection_vectors() {
        let (g, sha, w4) = (
            flip_hex32(GENESIS_HEX).unwrap(),
            "aa".repeat(32),
            format!("{}04", "00".repeat(31)),
        );
        let (ad, bd) = (
            format!("01{}", "00".repeat(31)),
            format!("02{}", "00".repeat(31)),
        );
        let (ar, br) = (flip_hex32(&ad).unwrap(), flip_hex32(&bd).unwrap());
        let rows = parse_manifest(format!("a\tgenesis\t{sha}\tok\t1\t{ad}\t{w4}\t-\t-\nb\tgenesis\t{sha}\tok\t1\t{bd}\t{w4}\t-\t-\ninv\tb\t{sha}\tbad-cb-amount\t1\t{bd}\t{w4}\t-\t-\n").as_bytes()).unwrap();
        let (rd, sd, ids) = (
            sha256_hex(b"bad-cb-amount"),
            sha256_hex(b"order"),
            ["a", "b", "inv"].map(str::to_owned),
        );
        let tr = format!(
            "1\t0\topen\t{sha}\t1\t{g}\t1\t{g}\t{PROFILE}\torder.1.0\n2\t1\tinvoke\t{sha}\t1\t{g}\t1\t{g}\t{PROFILE}\ta\n3\t1\tpublish\t{sha}\t1\t{g}\t2\t{ar}\t{PROFILE}\t1.1\n4\t1\treturn\t{sha}\t1\t{g}\t2\t{ar}\t{PROFILE}\tApply.1\n5\t2\tinvoke\t{sha}\t2\t{ar}\t2\t{ar}\t{PROFILE}\tb\n6\t2\tpublish\t{sha}\t2\t{ar}\t3\t{ar}\t{PROFILE}\t2.2\n7\t2\treturn\t{sha}\t2\t{ar}\t3\t{ar}\t{PROFILE}\tCatalog.2\n8\t3\tinvoke\t{sha}\t3\t{ar}\t3\t{ar}\t{PROFILE}\tinv\n9\t3\treturn\t{rd}\t3\t{ar}\t3\t{ar}\t{PROFILE}\tbad-cb-amount\n10\t0\tshutdown\t{sd}\t3\t{ar}\t3\t{ar}\t{PROFILE}\tjoined\n"
        );
        let s = verify_trace("order", &ids, &rows, tr.as_bytes()).unwrap();
        assert_eq!(
            (s.generation, s.accepted, s.rejected, s.tip_row.tip_disp),
            (3, 2, 1, ad)
        );
        assert!(
            verify_trace(
                "order",
                &ids,
                &rows,
                tr.replace(&format!("3\t{ar}"), &format!("3\t{br}"))
                    .as_bytes()
            )
            .is_err()
        );
        assert!(
            verify_trace(
                "order",
                &ids,
                &rows,
                tr.replace("bad-cb-amount", "bad-txns-in-belowout")
                    .as_bytes()
            )
            .is_err()
        );
    }
    #[test]
    fn coin_serialization_and_order_vectors() {
        let enc = encode_coins(
            [1; 32],
            [2; 32],
            [CoinRow {
                txid: [3; 32],
                vout: 7,
                sats_le: 50u64.to_le_bytes(),
                height: 10,
                coinbase: true,
                script: &[0x51],
            }],
        )
        .unwrap();
        assert_eq!(
            (
                enc.len(),
                &enc[..16],
                &enc[16..48],
                &enc[48..80],
                &enc[80..88]
            ),
            (
                142,
                &b"subcoin/coins/1\0"[..],
                &[1u8; 32][..],
                &[2u8; 32][..],
                &1u64.to_le_bytes()[..]
            )
        );
        assert_eq!(
            (
                &enc[88..120],
                &enc[120..124],
                &enc[124..132],
                &enc[132..136],
                enc[136],
                &enc[137..141],
                enc[141]
            ),
            (
                &[3u8; 32][..],
                &7u32.to_le_bytes()[..],
                &50u64.to_le_bytes()[..],
                &10u32.to_le_bytes()[..],
                1,
                &1u32.to_le_bytes()[..],
                0x51
            )
        );
        assert!(
            encode_coins(
                [1; 32],
                [2; 32],
                [
                    CoinRow {
                        txid: [3; 32],
                        vout: 1,
                        sats_le: [0; 8],
                        height: 1,
                        coinbase: false,
                        script: &[]
                    },
                    CoinRow {
                        txid: [3; 32],
                        vout: 1,
                        sats_le: [0; 8],
                        height: 1,
                        coinbase: false,
                        script: &[]
                    }
                ]
            )
            .is_err()
        );
    }
}
