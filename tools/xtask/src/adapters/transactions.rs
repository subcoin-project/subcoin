use super::{Network, parse_header, read_height, read_u32};
use sha2::{Digest, Sha256};
use subcoin_consensus::locks::{LockDeployment, MAX_BIP68_INPUTS, RelativeLockInput};
use subcoin_consensus::spend_step::{CoinSpend, SpendStepError};
use subcoin_consensus::{Crypto, Error, locks, money, sanity, spend_step, wiretx};

struct Sha256d;

impl Crypto for Sha256d {
    fn sha256d(&self, msg: &[u8]) -> [u8; 32] {
        Sha256::digest(Sha256::digest(msg)).into()
    }
}

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    match rule {
        "TX-BASE" => base(input),
        "TX-68" => Ok(vec![relative_locks(input)]),
        "TX-MAT" => maturity(input),
        _ => Err(format!("unsupported transaction rule: {rule}")),
    }
}

fn base(input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(body) = input
        .get(2..)
        .filter(|b| (10..=4_000_000).contains(&b.len()))
    else {
        return Ok(vec![1]);
    };
    if parse_header(input).is_none() {
        return Ok(vec![1]);
    }
    let Ok(tx) = wiretx::read_stripped(&Sha256d, body) else {
        return Ok(vec![1]);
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
            other => return Err(format!("unexpected check_transaction error: {other:?}")),
        };
        return Ok(vec![tag]);
    }
    let mut total_out = 0u64;
    for out in &tx.outputs {
        let Some(sum) = money::add_output(total_out, out.value) else {
            return Err("validated transaction outputs exceeded money range".to_string());
        };
        total_out = sum;
    }
    let mut resp = Vec::with_capacity(10);
    resp.push(0x00);
    resp.extend_from_slice(&total_out.to_le_bytes());
    resp.push(u8::from(sanity::is_coinbase(&tx)));
    Ok(resp)
}

// Both fixed-width frames have the record count at offset 14.
fn records<const N: usize>(input: &[u8], max: usize) -> Option<&[[u8; N]]> {
    let count = read_u32(input, 14)? as usize;
    let (rows, rest) = input.get(18..)?.as_chunks::<N>();
    ((1..=max).contains(&count) && rows.len() == count && rest.is_empty()).then_some(rows)
}

fn relative_locks(input: &[u8]) -> u8 {
    let (Some(net), Some(height), Some(mtp), Some(version), Some(rows)) = (
        parse_header(input),
        read_height(input, false),
        read_u32(input, 6),
        read_u32(input, 10),
        records::<12>(input, MAX_BIP68_INPUTS),
    ) else {
        return 1;
    };
    let deployment = match net {
        Network::Mainnet => LockDeployment::Mainnet,
        Network::Regtest => LockDeployment::Regtest,
    };
    let inputs: Vec<_> = rows
        .iter()
        .map(|row| {
            let (fields, _) = row.as_chunks::<4>();
            RelativeLockInput {
                sequence: u32::from_le_bytes(fields[0]),
                coin_height: u32::from_le_bytes(fields[1]),
                coin_prev_mtp: u32::from_le_bytes(fields[2]),
            }
        })
        .collect();
    match locks::check_sequence_locks(deployment, height, mtp, version, &inputs) {
        Ok(true) => 0,
        Ok(false) => 2,
        Err(_) => 1,
    }
}

fn maturity(input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(_), Some(height), Some(total), Some(rows)) = (
        parse_header(input),
        read_height(input, false),
        input.get(6..).and_then(|b| b.first_chunk::<8>()),
        records::<13>(input, 24_390),
    ) else {
        return Ok(vec![1]);
    };
    let total = u64::from_le_bytes(*total);
    if !money::in_money_range(total) {
        return Ok(vec![1]);
    }

    // Validate every slot before reporting unavailable or absent coins.
    let slots = rows.iter().map(|row| {
        let kind = row[0];
        let (values, _) = row[1..].as_chunks::<8>();
        let (heights, _) = row[9..].as_chunks::<4>();
        let coin = CoinSpend {
            height: u32::from_le_bytes(heights[0]),
            coinbase: kind == 2,
            sats: u64::from_le_bytes(values[0]),
        };
        (kind, coin)
    });
    let mut missing = 0;
    for (kind, coin) in slots.clone() {
        match kind {
            0 | 3 if coin.height == 0 && coin.sats == 0 => {
                missing = missing.max(if kind == 3 { 3 } else { 2 });
            }
            1 | 2 if money::in_money_range(coin.sats) && (1..=height).contains(&coin.height) => {}
            _ => return Ok(vec![1]),
        }
    }
    if missing != 0 {
        return Ok(vec![missing]);
    }

    let mut value_in = 0;
    for (_, coin) in slots {
        if let Err(err) = spend_step::spend_coin(&mut value_in, height, coin) {
            return match err {
                SpendStepError::PrematureCoinbaseSpend => Ok(vec![5]),
                SpendStepError::InputValueOutOfRange => Ok(vec![6]),
                _ => Err(format!("unexpected spend_coin error: {err:?}")),
            };
        }
    }
    let mut fees = 0;
    match spend_step::accumulate_tx_fee(&mut fees, value_in, total) {
        Ok(fee) => super::ok_payload(&fee.to_le_bytes()),
        Err(SpendStepError::InputsBelowOutputs) => Ok(vec![7]),
        Err(other) => Err(format!("unexpected accumulate_tx_fee error: {other:?}")),
    }
}
