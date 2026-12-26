use super::{Network, ok_payload, parse_header, read_height, read_u32};
use subcoin_consensus::{
    Error, Hash, ancestry, merkle,
    precheck::{self, PrecheckError},
};
use subcoin_node::crypto::ScriptVerifier;

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(network) = parse_header(input) else {
        return Ok(vec![1]);
    };
    if rule == "BLK-BASE" {
        return base(input);
    }
    let Some(height) = read_height(input, false) else {
        return Ok(vec![1]);
    };
    match rule {
        "BLK-34" => {
            let Some((&len, script)) = input[6..].split_first() else {
                return Ok(vec![1]);
            };
            if !(2..=100).contains(&len) || script.len() != usize::from(len) {
                return Ok(vec![1]);
            }
            match ancestry::check_coinbase_height(network, height, Some(script)) {
                Ok(()) => Ok(vec![0]),
                Err(PrecheckError::Invalid("bad-cb-height")) => Ok(vec![2]),
                Err(e) => Err(format!("unexpected height error: {e:?}")),
            }
        }
        "BLK-141" => witness(network, height, input),
        _ => Err(format!("unsupported block rule: {rule}")),
    }
}

fn base(input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(count @ 0..=1_000_000) = read_u32(input, 34) else {
        return Ok(vec![1]);
    };
    let (leaves, tail) = input[38..].as_chunks::<32>();
    if !tail.is_empty() || leaves.len() != count as usize {
        return Ok(vec![1]);
    }
    // FMT-BLK-BASE checks count first. Full block validation checks the root first.
    if !precheck::valid_tx_count(leaves.len()) {
        return Ok(vec![2]);
    }
    match merkle::check_txids(&ScriptVerifier::new(), &input[2..34], leaves.to_vec()) {
        Ok(()) => Ok(vec![0]),
        Err(Error::Invalid("bad-txnmrklroot")) => Ok(vec![5]),
        Err(Error::Invalid("bad-txns-duplicate")) => Ok(vec![6]),
        Err(e) => Err(format!("unexpected merkle error: {e:?}")),
    }
}

struct Witness<'a> {
    any: bool,
    nonce: Option<&'a Hash>,
    root: &'a Hash,
    scripts: Vec<&'a [u8]>,
}

fn parse_witness(input: &[u8]) -> Option<Witness<'_>> {
    let [any @ 0..=1, shape @ 0..=2, rest @ ..] = input.get(6..)? else {
        return None;
    };
    if input.len() > 4_000_100 || (*any == 0 && *shape != 0) {
        return None;
    }
    let (nonce, rest) = if *shape == 1 {
        let (nonce, rest) = rest.split_first_chunk::<32>()?;
        (Some(nonce), rest)
    } else {
        (None, rest)
    };
    let (root, rest) = rest.split_first_chunk::<32>()?;
    let (count, mut rows) = rest.split_first_chunk::<4>()?;
    let count = u32::from_le_bytes(*count) as usize;
    if !(1..=111_111).contains(&count) || count > rows.len() / 4 {
        return None;
    }
    let mut scripts = Vec::with_capacity(count);
    for _ in 0..count {
        let (len, rest) = rows.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len);
        if len > 1_000_000 {
            return None;
        }
        let (script, rest) = rest.split_at_checked(len as usize)?;
        scripts.push(script);
        rows = rest;
    }
    rows.is_empty().then_some(Witness {
        any: *any == 1,
        nonce,
        root,
        scripts,
    })
}

fn witness(network: Network, height: u32, input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(w) = parse_witness(input) else {
        return Ok(vec![1]);
    };
    match merkle::check_commitment(
        &ScriptVerifier::new(),
        subcoin_consensus::buried::active(network, height).segwit,
        w.scripts.into_iter(),
        || w.any,
        w.nonce,
        || Ok(*w.root),
    ) {
        Ok(index) => ok_payload(&index.map_or(u32::MAX, |i| i as u32).to_le_bytes()),
        Err(Error::Invalid("unexpected-witness")) => Ok(vec![2]),
        Err(Error::Invalid("bad-witness-nonce-size")) => Ok(vec![5]),
        Err(Error::Invalid("bad-witness-merkle-match")) => Ok(vec![6]),
        Err(e) => Err(format!("unexpected commitment error: {e:?}")),
    }
}
