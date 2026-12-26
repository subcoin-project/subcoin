use std::collections::BTreeMap;
use subcoin_consensus::{
    Coin, Error, Hash,
    checker::SigCache,
    compact,
    engine::ScriptCrypto,
    flags::ScriptFlags,
    spend::verify_input,
    tapsighash::{TapSighashCache, TapscriptExt, parse_signature, tapleaf_hash},
    wiretx::{read_stripped, read_tx},
};
use subcoin_node::crypto::ScriptVerifier;

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2));
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn masks(mask: u8) -> ScriptFlags {
    ScriptFlags {
        p2sh: mask & 1 != 0,
        witness: mask & 2 != 0,
        taproot: mask & 4 != 0,
        dersig: mask & 8 != 0,
        cltv: mask & 16 != 0,
        csv: mask & 32 != 0,
        nulldummy: mask & 64 != 0,
    }
}

#[test]
fn test_script_masks() {
    let crypto = ScriptVerifier::new();
    let input = include_str!("../../../conformance/dispatch/spends.tsv");
    let expected = include_str!("../../../conformance/dispatch/outcomes.tsv");
    check_masks(
        &crypto,
        input,
        expected,
        1222,
        "id\tvector_flags\tvector_error\t00\t07\t0f\t1f\t3f\t7b\t7f",
    );
    check_masks(
        &crypto,
        include_str!("../../../conformance/dispatch/witness.tsv"),
        include_str!("../../../conformance/dispatch/verdicts.tsv"),
        44,
        "id\t00\t07\t0f\t1f\t3f\t7b\t7f",
    );
}
fn original_mask(flags: &str) -> Option<u8> {
    let mut result = 0;
    for name in flags.split(',') {
        result |= match name {
            "-" => 0,
            "P2SH" => 1,
            "WITNESS" => 2,
            "TAPROOT" => 4,
            "DERSIG" => 8,
            "CHECKLOCKTIMEVERIFY" => 16,
            "CHECKSEQUENCEVERIFY" => 32,
            "NULLDUMMY" => 64,
            _ => return None,
        };
    }
    Some(result)
}

fn check_masks(crypto: &ScriptVerifier, input: &str, expected: &str, rows: usize, header: &str) {
    let mut errors = BTreeMap::new();
    let mut verdict_errors = Vec::new();
    let mut count = 0;
    let mut original = 0;
    let mut policy = 0;
    assert_eq!(input.lines().count(), rows + 1);
    assert_eq!(expected.lines().count(), rows + 1);
    let masks_order = [0, 7, 15, 31, 63, 123, 127];
    assert_eq!(expected.lines().next().unwrap(), header);
    for (i, e) in input.lines().zip(expected.lines()).skip(1) {
        let row: Vec<_> = i.split('\t').collect();
        let outcomes: Vec<_> = e.split('\t').collect();
        assert_eq!(outcomes.len(), header.split('\t').count());
        assert_eq!(row[0], outcomes[0]);
        let credit = hex(row[1]);
        let spend = hex(row[2]);
        let (fund, n) = read_tx(crypto, &credit).unwrap();
        assert_eq!(n, credit.len());
        let (tx, n) = read_tx(crypto, &spend).unwrap();
        assert_eq!(n, spend.len());
        assert_eq!(tx.inputs.len(), 1);
        assert_eq!(tx.inputs[0].prev.txid, fund.txid);
        let out = &fund.outputs[tx.inputs[0].prev.vout as usize];
        let coins = [Coin {
            sats: out.value.try_into().unwrap(),
            height: 0,
            coinbase: true,
            script: out.script.to_vec(),
        }];
        let extra = if outcomes.len() == 10 {
            match original_mask(outcomes[1]) {
                Some(mask) => {
                    original += 1;
                    Some((mask, outcomes[2]))
                }
                None => {
                    policy += 1;
                    None
                }
            }
        } else {
            None
        };
        for (mask, want) in masks_order
            .into_iter()
            .zip(outcomes[outcomes.len() - 7..].iter().copied())
            .chain(extra)
        {
            let cache = SigCache::new(crypto, &tx, &coins, masks(mask)).unwrap();
            let got = match verify_input(&cache, 0) {
                Ok(()) => "OK",
                Err(Error::Invalid(x)) => x,
                Err(x) => panic!("{} {x:?}", row[0]),
            };
            count += 1;
            if got != want {
                *errors.entry((want, got)).or_insert(0) += 1;
                if (want == "OK") != (got == "OK") {
                    verdict_errors.push((row[0], mask, want, got));
                }
            }
        }
    }
    assert_eq!(
        (original, policy),
        if rows == 1222 { (240, 982) } else { (0, 0) }
    );
    assert_eq!(count, rows * 7 + original);
    assert!(
        verdict_errors.is_empty(),
        "{} verdict failures {:?}  {:?}",
        verdict_errors.len(),
        &verdict_errors[..verdict_errors.len().min(8)],
        errors
    );
    assert!(errors.is_empty(), "diagnostic mismatches {errors:?}");
}

fn length(raw: &mut &[u8]) -> usize {
    let len = compact::decode(raw, 4_000_000).unwrap();
    *raw = &raw[len.consumed..];
    len.value as usize
}

fn coins(mut raw: &[u8]) -> Vec<Coin> {
    let mut values = Vec::new();
    for _ in 0..length(&mut raw) {
        let sats = u64::from_le_bytes(raw[..8].try_into().unwrap());
        raw = &raw[8..];
        let n = length(&mut raw);
        values.push(Coin {
            sats,
            coinbase: false,
            height: 0,
            script: raw[..n].to_vec(),
        });
        raw = &raw[n..];
    }
    assert!(raw.is_empty());
    values
}

#[test]
fn taproot_digest_matrix() {
    let crypto = ScriptVerifier::new();
    let sha = |x: &[u8]| crypto.sha256(x);
    let raw = include_str!("../../../conformance/dispatch/tap-input.tsv");
    let expected = include_str!("../../../conformance/dispatch/tap-output.tsv");
    assert_eq!(raw.lines().count(), 322);
    assert_eq!(expected.lines().count(), 322);
    for (i, e) in raw.lines().zip(expected.lines()).skip(1) {
        let r: Vec<_> = i.split('\t').collect();
        let (id, want) = e.split_once('\t').unwrap();
        assert_eq!(r[0], id);
        let tx_bytes = hex(r[1]);
        let tx = read_stripped(&crypto, &tx_bytes).unwrap();
        let prev = coins(&hex(r[2]));
        let cache = TapSighashCache::new(&tx, &prev, &sha).unwrap();
        let idx = r[3].parse().unwrap();
        let sig = hex(r[4]);
        let annex = (r[5] != "-").then(|| hex(r[5]));
        let ext = (r[6] != "-").then(|| TapscriptExt {
            tapleaf_hash: tapleaf_hash(0xc0, &hex(r[6]), &sha).unwrap(),
            codesep_pos: r[7].parse().unwrap(),
        });
        let digest = parse_signature(&sig)
            .and_then(|(_, mode)| cache.sighash(idx, mode, annex.as_deref(), ext, &sha));
        match (want, digest) {
            ("SIZE", Err(Error::Invalid("SCHNORR_SIG_SIZE"))) => (),
            (
                "HASHTYPE",
                Err(Error::Invalid("SCHNORR_SIG_HASHTYPE" | "missing SIGHASH_SINGLE output")),
            ) => (),
            (_, Ok(hash)) => assert_eq!(hash, Hash::try_from(hex(want)).unwrap(), "{id}"),
            (_, other) => panic!("{id} expected {want} got {other:?}"),
        }
    }
}

// Core's transaction unit harness also checks the dummy inputs in coinbase examples.
#[test]
fn core_transaction_vectors() {
    let crypto = ScriptVerifier::new();
    let mut counts = [0; 3];
    let rows = include_str!("../../../fixtures/script/tx-consensus.tsv");
    for line in rows.lines().skip(1) {
        let row: [&str; 12] = line.split('\t').collect::<Vec<_>>().try_into().unwrap();
        let id = (row[0], row[1]);
        let bytes = hex(row[2]);
        let (tx, n) = read_tx(&crypto, &bytes).unwrap_or_else(|e| panic!("{id:?} {e:?}"));
        assert_eq!(n, bytes.len(), "{id:?}");
        let verdict = subcoin_consensus::sanity::check_transaction(&tx);
        if row[3] != "OK" {
            assert_eq!(verdict, Err(Error::Invalid(row[3])), "{id:?}");
            counts[0] += 1;
            continue;
        }
        assert_eq!(verdict, Ok(()), "{id:?}");
        let coins: Vec<_> = row[4]
            .split(',')
            .map(|p| {
                let (value, script) = p.split_once(':').unwrap();
                Coin {
                    sats: value.parse().unwrap(),
                    script: hex(script),
                    height: 0,
                    coinbase: false,
                }
            })
            .collect();
        assert_eq!(coins.len(), tx.inputs.len(), "{id:?}");
        counts[1] += 1;
        for (mask, expected) in [0, 7, 15, 31, 63, 123, 127].into_iter().zip(&row[5..]) {
            let cache = SigCache::new(&crypto, &tx, &coins, masks(mask)).unwrap();
            let mut result = String::from("OK");
            for i in 0..coins.len() {
                match verify_input(&cache, i) {
                    Ok(()) => (),
                    Err(Error::Invalid(reason)) => {
                        result = format!("{i}:{reason}");
                        break;
                    }
                    Err(e) => panic!("{id:?} {mask} {i}: {e:?}"),
                }
            }
            assert_eq!(result, *expected, "{id:?} {mask}");
            counts[2] += 1;
        }
    }
    assert_eq!(counts, [9, 205, 1435]);
}
