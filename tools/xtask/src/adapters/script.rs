use subcoin_consensus::{compact, encoding, flags::script_flags, push, witness};

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(net) = super::parse_header(input) else {
        return Ok(vec![1]);
    };
    if rule == "SCR-16" {
        return Ok(p2sh(input).unwrap_or_else(|| vec![1]));
    }
    let Some(height) = super::read_height(input, false) else {
        return Ok(vec![1]);
    };
    if rule == "SCR-FLAGS" {
        let Ok(hash) = <&[u8; 32]>::try_from(&input[6..]) else {
            return Ok(vec![1]);
        };
        let f = script_flags(net, height, hash);
        let mask = u8::from(f.p2sh)
            | (u8::from(f.witness) << 1)
            | (u8::from(f.taproot) << 2)
            | (u8::from(f.dersig) << 3)
            | (u8::from(f.cltv) << 4)
            | (u8::from(f.csv) << 5)
            | (u8::from(f.nulldummy) << 6);
        return Ok(vec![0, mask]);
    }
    let [lo, hi, bytes @ ..] = &input[6..] else {
        return Ok(vec![1]);
    };
    if usize::from(u16::from_le_bytes([*lo, *hi])) != bytes.len() || bytes.len() > 520 {
        return Ok(vec![1]);
    }
    let f = script_flags(net, height, &[0; 32]);
    let valid = match rule {
        "SCR-66" => encoding::check_signature_encoding_consensus(bytes, f.dersig).is_ok(),
        "SCR-147" => encoding::valid_multisig_dummy(f.nulldummy, bytes),
        _ => return Err(format!("unknown script rule {rule}")),
    };
    Ok(vec![if valid { 0 } else { 2 }])
}

fn scripts(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let size = compact::decode(raw, 10_000).ok()?;
    raw.get(size.consumed..)?
        .split_at_checked(size.value as usize)
}

fn p2sh(raw: &[u8]) -> Option<Vec<u8>> {
    let enabled = *raw.get(2)?;
    let (locking, tail) = scripts(&raw[3..])?;
    let (unlocking, rest) = scripts(tail)?;
    if enabled > 1 || !rest.is_empty() {
        return None;
    }
    let apply = enabled == 1 && witness::is_p2sh(locking);
    Some(if apply && !push::is_push_only(unlocking) {
        vec![2]
    } else {
        vec![0, u8::from(apply)]
    })
}
