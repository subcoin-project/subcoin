//! Check authenticated bodies and spends whose entire input set is in the same block.
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::Read, path::PathBuf};
use subcoin_consensus::{
    Coin, Error, OutPoint,
    checker::SigCache,
    flags::{Network, script_flags},
    precheck::Block,
    spend::verify_input,
};
use subcoin_node::crypto::ScriptVerifier;

fn main() {
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("expected block directory"),
    );
    let crypto = ScriptVerifier::new();
    for (height, sha) in [
        (
            385044,
            "d3ce3ed0dc143ba2c31d165daf319f4362fcf76e47f1f86f904f653156b7437b",
        ),
        (
            413567,
            "71964cee18c58675784846d498944b35daa41e36b6f65a7e8feb291def924cce",
        ),
        (
            935000,
            "1919a9338cc26c94c01ae5613387266328922089405ab1464ebb2bde8c79f221",
        ),
    ] {
        let mut raw = Vec::new();
        File::open(dir.join(format!("{height}.bin")))
            .unwrap()
            .take(4_000_001)
            .read_to_end(&mut raw)
            .unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&raw)), sha);
        let block = Block::check(&crypto, &raw, Network::Mainnet).unwrap();
        block
            .check_witness_and_weight(&crypto, height >= 481824)
            .unwrap();
        let flags = script_flags(Network::Mainnet, height, &block.hash());
        let mut available = BTreeMap::new();
        let (mut checks, mut missing, mut control) = (0, 0, false);
        for (i, tx) in block.txs().iter().enumerate().skip(1) {
            let sources: Vec<_> = tx
                .inputs
                .iter()
                .map(|input| available.remove(&input.prev))
                .collect();
            if let Some(coins) = sources.into_iter().collect::<Option<Vec<Coin>>>() {
                let cache = SigCache::new(&crypto, tx, &coins, flags).unwrap();
                for j in 0..tx.inputs.len() {
                    verify_input(&cache, j).unwrap_or_else(|e| panic!("{height}/{i}/{j}: {e:?}"));
                    checks += 1;
                }
                if height == 385044 && i == 36 {
                    assert_eq!(
                        tx.inputs[0].prev,
                        OutPoint {
                            txid: block.txs()[35].txid,
                            vout: 1
                        }
                    );
                    assert_eq!(coins[0].sats, 295600000);
                    let mut altered = tx.inputs[0].script.to_vec();
                    altered[8] ^= 1;
                    let mut bad = tx.clone();
                    bad.inputs[0].script = &altered;
                    let cache = SigCache::new(&crypto, &bad, &coins, flags).unwrap();
                    assert!(matches!(verify_input(&cache, 0), Err(Error::Invalid(_))));
                    control = true;
                }
            } else {
                missing += 1;
            }
            for (vout, out) in tx.outputs.iter().enumerate() {
                let key = OutPoint {
                    txid: tx.txid,
                    vout: vout.try_into().unwrap(),
                };
                assert!(
                    available
                        .insert(
                            key,
                            Coin {
                                height,
                                coinbase: false,
                                sats: out.value.try_into().unwrap(),
                                script: out.script.to_vec()
                            }
                        )
                        .is_none()
                );
            }
        }
        assert_eq!(control, height == 385044);
        println!(
            "height={height} txs={} inputs_checked={checks} transactions_requiring_parent={missing} negative_control={control}",
            block.txs().len()
        );
    }
}
