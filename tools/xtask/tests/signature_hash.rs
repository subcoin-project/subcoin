use serde_json::Value;
use sha2::{Digest, Sha256};
use subcoin_consensus::{Crypto, Hash, legacy::legacy_sighash, wiretx::read_stripped};

struct Hashes;
impl Crypto for Hashes {
    fn sha256d(&self, raw: &[u8]) -> Hash {
        Sha256::digest(Sha256::digest(raw)).into()
    }
}
fn hex(v: &Value) -> Vec<u8> {
    let s = v.as_str().unwrap();
    assert!(s.len().is_multiple_of(2));
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn vectors(file: &str, raw: &[u8]) -> Value {
    let pin = include_str!("../../../spec/references/upstream.tsv");
    let source = format!("src/test/data/{file}");
    let digest = format!("{:x}", Sha256::digest(raw));
    assert_eq!(
        pin.lines()
            .filter(|r| {
                let mut f = r.split('\t');
                f.next() == Some("6574cb40869b96b9ffc79c19dc8f4e467d60f321")
                    && f.next() == Some(source.as_str())
                    && f.next() == Some(digest.as_str())
            })
            .count(),
        1
    );
    serde_json::from_slice(raw).unwrap()
}

#[test]
fn core_v31_legacy_signatures() {
    let data = vectors(
        "sighash.json",
        include_bytes!("../../../fixtures/script/core/sighash.json"),
    );
    let rows = data.as_array().unwrap();
    assert_eq!(rows.len(), 501);
    for (i, row) in rows.iter().enumerate().skip(1) {
        let bytes = hex(&row[0]);
        let tx = read_stripped(&Hashes, &bytes).unwrap();
        let index = row[2].as_u64().unwrap() as usize;
        let ty = i32::try_from(row[3].as_i64().unwrap()).unwrap() as u32;
        let mut expected = hex(&row[4]);
        expected.reverse();
        let hash = legacy_sighash(&tx, index, &hex(&row[1]), ty, &Hashes).unwrap();
        assert_eq!(hash.as_slice(), expected, "Core vector {i}");
    }
}

#[test]
fn core_v31_taproot_key_path() {
    use subcoin_consensus::{Coin, tapsighash::TapSighashCache};
    let raw = include_bytes!("../../../fixtures/script/core/taproot-digests.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(raw)),
        "2de91ad12cd3c9162d087af08d424106eb74946455156d331cc2d112d2f4303e"
    );
    let v: Value = serde_json::from_slice(raw).unwrap();
    let bytes = hex(&v["given"]["rawUnsignedTx"]);
    let tx = read_stripped(&Hashes, &bytes).unwrap();
    let coins: Vec<_> = v["given"]["utxosSpent"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| Coin {
            sats: c["amountSats"].as_u64().unwrap(),
            script: hex(&c["scriptPubKey"]),
            height: 0,
            coinbase: false,
        })
        .collect();
    let sha = |msg: &[u8]| Sha256::digest(msg).into();
    let cache = TapSighashCache::new(&tx, &coins, &sha).unwrap();
    let cases = v["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 7);
    for c in cases {
        let idx = c["index"].as_u64().unwrap() as usize;
        let mode = u8::try_from(c["mode"].as_u64().unwrap()).unwrap();
        let digest = cache.sighash(idx, mode, None, None, &sha).unwrap();
        assert_eq!(digest.as_slice(), hex(&c["expected"]), "input {idx}");
    }
}
