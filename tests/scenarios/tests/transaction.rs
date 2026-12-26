use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use subcoin_consensus::wiretx::{decode_block, read_stripped, read_tx};
use subcoin_consensus::{Crypto, Error, Hash, money, sanity};

struct Sha256d;

impl Crypto for Sha256d {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        let first = Sha256::digest(msg);
        Sha256::digest(first).into()
    }
}

fn nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Some(out)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// wiretx stores raw serialized hash order; Core GetHex() in decoded.tsv reverses 32B hashes.
fn hex_display_hash(hash: &Hash) -> String {
    let mut rev = *hash;
    rev.reverse();
    encode_hex(&rev)
}

fn eval_tx_base(frame: &[u8]) -> Vec<u8> {
    let Some((&ver, rest)) = frame.split_first() else {
        return vec![0x01];
    };
    let Some((&net, body)) = rest.split_first() else {
        return vec![0x01];
    };
    if ver != 1 || net > 1 || !(10..=4_000_000).contains(&body.len()) {
        return vec![0x01];
    }
    let Ok(tx) = read_stripped(&Sha256d, body) else {
        return vec![0x01];
    };
    if let Err(err) = sanity::check_transaction(&tx) {
        let tag = match err {
            Error::Invalid("bad-txns-vin-empty") => 0x02,
            Error::Invalid("bad-txns-vout-empty") => 0x05,
            Error::Invalid("bad-txns-oversize") => 0x06,
            Error::Invalid("bad-txns-vout-negative") => 0x07,
            Error::Invalid("bad-txns-vout-toolarge") => 0x08,
            Error::Invalid("bad-txns-txouttotal-toolarge") => 0x09,
            Error::Invalid("bad-txns-inputs-duplicate") => 0x0a,
            Error::Invalid("bad-cb-length") => 0x0b,
            Error::Invalid("bad-txns-prevout-null") => 0x0c,
            _ => 0x01,
        };
        return vec![tag];
    }
    let mut total_out = 0u64;
    for out in &tx.outputs {
        let Some(sum) = money::add_output(total_out, out.value) else {
            return vec![0x09];
        };
        total_out = sum;
    }
    let mut resp = Vec::with_capacity(10);
    resp.push(0x00);
    resp.extend_from_slice(&total_out.to_le_bytes());
    resp.push(u8::from(sanity::is_coinbase(&tx)));
    resp
}

fn decode_err_class(err: &Error) -> &'static str {
    match err {
        Error::Invalid("truncated input" | "truncated compact size") => "TruncatedInput",
        Error::Invalid("non-canonical compact size") => "NonCanonicalCompactSize",
        Error::Invalid("compact size exceeds MAX_SIZE" | "compact size exceeds usize") => {
            "SizeTooLarge"
        }
        Error::Invalid("superfluous witness record") => "SuperfluousWitness",
        Error::Invalid("unknown transaction flags") => "UnknownTxFlags",
        Error::Invalid("trailing bytes after block" | "trailing bytes after transaction") => {
            "TrailingBytes"
        }
        _ => "UnexpectedError",
    }
}

fn eval_decoding(kind: &str, wire: &[u8]) -> String {
    match kind {
        "D" => match read_tx(&Sha256d, wire) {
            Ok((tx, n)) if n == wire.len() => {
                format!(
                    "{} {}",
                    hex_display_hash(&tx.txid),
                    hex_display_hash(&tx.wtxid)
                )
            }
            Ok(_) => "TrailingBytes".to_string(),
            Err(err) => decode_err_class(&err).to_string(),
        },
        "B" => match decode_block(&Sha256d, wire) {
            Ok((hdr, txs)) => format!("{} {}", txs.len(), hex_display_hash(&Sha256d.sha256d(&hdr))),
            Err(err) => decode_err_class(&err).to_string(),
        },
        _ => "UnknownKind".to_string(),
    }
}

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

fn parse_tsv(path: &Path) -> Vec<Vec<String>> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').map(|c| c.trim().to_string()).collect())
        .collect()
}

#[test]
fn task_tx_base_conformance_44() {
    let dir = conformance_dir().join("TASK-TX-BASE");
    let mut count = 0;
    for e in fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        let raw = fs::read(path.join("case.in")).unwrap();
        let expected = fs::read(path.join("case.out")).unwrap();
        assert_eq!(eval_tx_base(&raw), expected, "{path:?}");
        count += 1;
    }
    assert_eq!(count, 44);
}

#[test]
fn dispatch_decoding_conformance() {
    let dir = conformance_dir().join("dispatch");
    let inputs = parse_tsv(&dir.join("decoding.tsv"));
    let expected = parse_tsv(&dir.join("decoded.tsv"));
    assert_eq!(inputs[0], ["id", "kind", "wire_hex"]);
    assert_eq!(expected[0], ["id", "clause", "result"]);
    assert_eq!((inputs.len(), expected.len()), (36, 36));
    let mut exp_map: BTreeMap<&str, &str> = expected[1..]
        .iter()
        .map(|r| {
            assert_eq!(r.len(), 3, "decoded.tsv row shape");
            (r[0].as_str(), r[2].as_str())
        })
        .collect();
    assert_eq!(
        inputs.len() - 1,
        exp_map.len(),
        "decoding/decoded row count mismatch"
    );
    for row in &inputs[1..] {
        assert_eq!(row.len(), 3, "decoding.tsv row shape");
        let wire = decode_hex(&row[2]).unwrap_or_else(|| panic!("bad wire_hex for {}", row[0]));
        let want = exp_map
            .remove(row[0].as_str())
            .unwrap_or_else(|| panic!("missing {}", row[0]));
        assert_eq!(
            eval_decoding(&row[1], &wire),
            want,
            "decoding case {}",
            row[0]
        );
    }
}
