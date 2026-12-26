use subcoin_consensus::engine::ScriptCrypto;
use subcoin_consensus::sigops::script_sigops;
use subcoin_consensus::{Error, legacy, push, wiretx};
use subcoin_node::crypto::ScriptVerifier;

const MAX_SCR_143_TX_LEN: u32 = 1_000_000;
const MAX_MONEY: u64 = 2_100_000_000_000_000;
const MAX_SCR_143_CODE_LEN: u16 = 10_000;
const SCR_340_FRAME_LEN: usize = 130;
const MAX_SCR_BASE_SCRIPT_LEN: u32 = 1_000_000;
const MAX_SCR_342_STACK_COUNT: u32 = 1_000_000;
const MAX_SCR_342_ITEM_LEN: u32 = 4_000_000;
const MAX_SCR_342_SCRIPT_LEN: u32 = 4_000_000;
const MAX_TAPSCRIPT_STACK_ITEMS: u32 = 1_000;
const MAX_TAPSCRIPT_ELEMENT_SIZE: u32 = 520;

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    match rule {
        "SCR-143" => run_scr_143(input),
        "SCR-340" => run_scr_340(input),
        "SCR-BASE" => run_scr_base(input),
        "SCR-342" => run_scr_342(input),
        _ => Err(format!("unsupported signature rule: {rule}")),
    }
}

fn read_array<const N: usize>(input: &[u8], off: usize) -> Option<[u8; N]> {
    let end = off.checked_add(N)?;
    input.get(off..end)?.try_into().ok()
}

struct WitnessInput<'a> {
    tx: &'a [u8],
    input: usize,
    amount: u64,
    hash_type: u32,
    code: &'a [u8],
}

fn parse_witness(input: &[u8]) -> Option<WitnessInput<'_>> {
    super::parse_header(input)?;
    let size = super::read_u32(input, 2)?;
    if !(1..=MAX_SCR_143_TX_LEN).contains(&size) {
        return None;
    }
    let (tx, rest) = input.get(6..)?.split_at_checked(size as usize)?;
    let amount = u64::from_le_bytes(read_array(rest, 4)?);
    let size = u16::from_le_bytes(read_array(rest, 13)?);
    let code = rest.get(15..)?;
    if amount > MAX_MONEY || size > MAX_SCR_143_CODE_LEN || code.len() != size as usize {
        return None;
    }
    Some(WitnessInput {
        tx,
        input: super::read_u32(rest, 0)? as usize,
        amount,
        hash_type: u32::from(rest[12]),
        code,
    })
}

fn run_scr_143(input: &[u8]) -> Result<Vec<u8>, String> {
    let Some(w) = parse_witness(input) else {
        return Ok(vec![1]);
    };
    let crypto = ScriptVerifier::new();
    let tx = match wiretx::read_stripped(&crypto, w.tx) {
        Ok(tx) => tx,
        Err(Error::Invalid(_)) => return Ok(vec![1]),
        Err(err) => return Err(format!("SCR-143 transaction decode error: {err:?}")),
    };
    if w.input >= tx.inputs.len() || tx.outputs.is_empty() {
        return Ok(vec![1]);
    }
    let digest =
        legacy::witness_v0_sighash(&tx, w.input, w.code, w.amount, w.hash_type, None, &crypto)
            .map_err(|err| format!("SCR-143 sighash error: {err:?}"))?;
    let mut out = vec![0];
    out.extend_from_slice(&digest);
    Ok(out)
}

fn run_scr_340(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.len() != SCR_340_FRAME_LEN || super::parse_header(input).is_none() {
        return Ok(vec![0x01]);
    }
    let (Some(pk), Some(msg), Some(sig)) = (
        read_array::<32>(input, 2),
        read_array::<32>(input, 34),
        read_array::<64>(input, 66),
    ) else {
        return Ok(vec![0x01]);
    };

    let valid = ScriptVerifier::new().verify_schnorr(msg, &sig, &pk);
    Ok(vec![if valid { 0x00 } else { 0x02 }])
}

fn run_scr_base(input: &[u8]) -> Result<Vec<u8>, String> {
    if super::parse_header(input).is_none() {
        return Ok(vec![0x01]);
    }
    let Some(script_len_u32) = super::read_u32(input, 2) else {
        return Ok(vec![0x01]);
    };
    if script_len_u32 > MAX_SCR_BASE_SCRIPT_LEN {
        return Ok(vec![0x01]);
    }
    let Ok(script_len) = usize::try_from(script_len_u32) else {
        return Ok(vec![0x01]);
    };
    if 6usize.checked_add(script_len) != Some(input.len()) {
        return Ok(vec![0x01]);
    }
    let Some(script) = input.get(6..) else {
        return Ok(vec![0x01]);
    };

    let legacy_count = script_sigops(script, false)
        .map_err(|err| format!("SCR-BASE legacy sigops error: {err:?}"))?;
    let accurate_count = script_sigops(script, true)
        .map_err(|err| format!("SCR-BASE accurate sigops error: {err:?}"))?;
    let legacy_u32 =
        u32::try_from(legacy_count).map_err(|_| "SCR-BASE legacy sigops overflow".to_string())?;
    let accurate_u32 = u32::try_from(accurate_count)
        .map_err(|_| "SCR-BASE accurate sigops overflow".to_string())?;

    let mut out = Vec::with_capacity(9);
    out.push(0x00);
    out.extend_from_slice(&legacy_u32.to_le_bytes());
    out.extend_from_slice(&accurate_u32.to_le_bytes());
    Ok(out)
}

fn run_scr_342(input: &[u8]) -> Result<Vec<u8>, String> {
    if super::parse_header(input).is_none() {
        return Ok(vec![0x01]);
    }
    let (Some(initial_stack_count), Some(largest_item_len), Some(script_len_u32)) = (
        super::read_u32(input, 2),
        super::read_u32(input, 6),
        super::read_u32(input, 10),
    ) else {
        return Ok(vec![0x01]);
    };
    if initial_stack_count > MAX_SCR_342_STACK_COUNT
        || largest_item_len > MAX_SCR_342_ITEM_LEN
        || script_len_u32 > MAX_SCR_342_SCRIPT_LEN
        || (initial_stack_count == 0 && largest_item_len != 0)
    {
        return Ok(vec![0x01]);
    }
    let Ok(script_len) = usize::try_from(script_len_u32) else {
        return Ok(vec![0x01]);
    };
    if 14usize.checked_add(script_len) != Some(input.len()) {
        return Ok(vec![0x01]);
    }
    let Some(script) = input.get(14..) else {
        return Ok(vec![0x01]);
    };

    match push::scan_tapscript_op_success(script) {
        Ok(Some(_)) => Ok(vec![0x00, 0x01]),
        Err(_) => Ok(vec![0x02]),
        Ok(None) => {
            if initial_stack_count > MAX_TAPSCRIPT_STACK_ITEMS {
                Ok(vec![0x05])
            } else if largest_item_len > MAX_TAPSCRIPT_ELEMENT_SIZE {
                Ok(vec![0x06])
            } else {
                Ok(vec![0x00, 0x00])
            }
        }
    }
}
