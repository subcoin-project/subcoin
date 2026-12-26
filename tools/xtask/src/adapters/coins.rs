use super::{Network, parse_header, read_height};
use subcoin_chainstate::{Fault, native_overlay};
use subcoin_consensus::{bip30, money, native, precheck::PrecheckError};

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(network) = parse_header(input) else {
        return Ok(vec![1]);
    };
    match rule {
        "COIN-VIEW" => insert(network, input),
        "LOCAL-OVERLAY" => lookup(input),
        _ => Err(format!("unsupported coin rule: {rule}")),
    }
}

fn insert(network: Network, input: &[u8]) -> Result<Vec<u8>, String> {
    let (
        Some(height),
        Some(
            [
                coinbase @ 0..=1,
                occupied @ 0..=1,
                authorized @ 0..=1,
                lo,
                hi,
                script @ ..,
            ],
        ),
    ) = (read_height(input, false), input.get(6..))
    else {
        return Ok(vec![1]);
    };
    if script.len() > 10_001 || script.len() != usize::from(u16::from_le_bytes([*lo, *hi])) {
        return Ok(vec![1]);
    }
    if native::is_unspendable(script) {
        return Ok(vec![0, 0]);
    }
    if *occupied == 0 {
        return Ok(vec![0, 1]);
    }
    // The frame supplies the hash-check result. The block caller checks the hash itself.
    let repeat = *authorized == 1
        && network == Network::Mainnet
        && matches!(
            height,
            bip30::MAINNET_REPEAT_91842_HEIGHT | bip30::MAINNET_REPEAT_91880_HEIGHT
        );
    match native::check_overwrite(*coinbase == 1, repeat) {
        Ok(()) => Ok(vec![0, 2]),
        Err(PrecheckError::Unsupported("unexpected-utxo-overwrite")) => {
            Ok(vec![if *authorized == 0 { 2 } else { 3 }])
        }
        Err(e) => Err(format!("unexpected collision error: {e:?}")),
    }
}

fn lookup(input: &[u8]) -> Result<Vec<u8>, String> {
    let [
        _,
        _,
        generation @ 0..=1,
        entry @ 0..=2,
        base @ 0..=2,
        ancestor @ 0..=1,
        values @ ..,
    ] = input
    else {
        return Ok(vec![1]);
    };
    let ([overlay_sats, base_sats], []) = values.as_chunks::<8>() else {
        return Ok(vec![1]);
    };
    let (overlay_sats, base_sats) = (
        u64::from_le_bytes(*overlay_sats),
        u64::from_le_bytes(*base_sats),
    );
    for (kind, sats) in [(*entry, overlay_sats), (*base, base_sats)] {
        if !money::in_money_range(sats) || (kind != 2 && sats != 0) {
            return Ok(vec![1]);
        }
    }
    if *generation == 0 || *ancestor == 0 {
        return Ok(vec![2]);
    }
    let slot = (*entry != 0).then_some((*entry == 2).then_some(overlay_sats));
    match native_overlay::lookup(slot, || match base {
        0 => Err(Fault::Unavailable),
        1 => Ok(None),
        _ => Ok(Some(base_sats)),
    }) {
        Ok(None) => Ok(vec![0, 0]),
        Ok(Some(sats)) => {
            let mut value = vec![0, 1];
            value.extend_from_slice(&sats.to_le_bytes());
            Ok(value)
        }
        Err(Fault::Unavailable) => Ok(vec![3]),
        Err(e) => Err(format!("unexpected overlay error: {e:?}")),
    }
}
