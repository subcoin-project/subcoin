use subcoin_consensus::Error;
use subcoin_consensus::difficulty;
use subcoin_consensus::target::{self, TargetError};

const TAG_OK: u8 = 0x00;
const TAG_DISPATCH_ERR: u8 = 0x01;
const TAG_CONSENSUS_ERR: u8 = 0x02;
const TAG_MISSING_CTX: u8 = 0x03;
const TAG_HIGH_HASH: u8 = 0x05;

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    match rule {
        "HDR-DIFF" => hdr_diff(input),
        "HDR-POW" => hdr_pow(input),
        "HDR-WORK" => hdr_work(input),
        _ => Err(format!("unsupported header conformance rule: {rule}")),
    }
}

fn hdr_diff(input: &[u8]) -> Result<Vec<u8>, String> {
    let Ok(frame) = <&[u8; 27]>::try_from(input) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    let Some(network) = super::parse_header(frame) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    let candidate_height = u32::from_le_bytes([frame[2], frame[3], frame[4], frame[5]]);
    let Some(parent_height) = candidate_height.checked_sub(1) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    // Bytes 6..10 hold candidateTime, unused on mainnet and default regtest.
    let parent_time = u32::from_le_bytes([frame[10], frame[11], frame[12], frame[13]]);
    let parent_bits = u32::from_le_bytes([frame[14], frame[15], frame[16], frame[17]]);
    let first_time = u32::from_le_bytes([frame[18], frame[19], frame[20], frame[21]]);
    let epoch_first_time = match frame[22] {
        0 if first_time == 0 => None,
        1 => Some(first_time),
        _ => return Ok(vec![TAG_DISPATCH_ERR]),
    };
    let candidate_bits = u32::from_le_bytes([frame[23], frame[24], frame[25], frame[26]]);

    match difficulty::next_bits(
        network,
        parent_height,
        parent_bits,
        parent_time,
        epoch_first_time,
    ) {
        Ok(expected_bits) if candidate_bits == expected_bits => {
            let mut out = Vec::with_capacity(5);
            out.push(TAG_OK);
            out.extend_from_slice(&expected_bits.to_le_bytes());
            Ok(out)
        }
        Ok(_) => Ok(vec![TAG_CONSENSUS_ERR]),
        Err(Error::Invalid(_)) => Ok(vec![TAG_DISPATCH_ERR]),
        Err(Error::Deferred(_)) => Ok(vec![TAG_MISSING_CTX]),
        Err(err) => Err(format!("HDR-DIFF unexpected consensus error: {err:?}")),
    }
}

fn hdr_pow(input: &[u8]) -> Result<Vec<u8>, String> {
    let Ok(frame) = <&[u8; 38]>::try_from(input) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    let Some(network) = super::parse_header(frame) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    let bits = u32::from_le_bytes([frame[2], frame[3], frame[4], frame[5]]);
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&frame[6..38]);

    match target::check_pow(&hash, bits, network.pow_limit()) {
        Ok(target_bytes) => {
            let mut out = Vec::with_capacity(33);
            out.push(TAG_OK);
            out.extend_from_slice(&target_bytes);
            Ok(out)
        }
        Err(
            TargetError::Negative
            | TargetError::Overflow
            | TargetError::Zero
            | TargetError::ExceedsPowLimit,
        ) => Ok(vec![TAG_CONSENSUS_ERR]),
        Err(TargetError::HighHash) => Ok(vec![TAG_HIGH_HASH]),
    }
}

fn hdr_work(input: &[u8]) -> Result<Vec<u8>, String> {
    let Ok(frame) = <&[u8; 6]>::try_from(input) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    let Some(network) = super::parse_header(frame) else {
        return Ok(vec![TAG_DISPATCH_ERR]);
    };
    let bits = u32::from_le_bytes([frame[2], frame[3], frame[4], frame[5]]);

    match difficulty::block_work(network, bits) {
        Ok(limbs) => {
            let mut out = Vec::with_capacity(33);
            out.push(TAG_OK);
            for limb in limbs {
                out.extend_from_slice(&limb.to_le_bytes());
            }
            Ok(out)
        }
        Err(Error::Invalid(_)) => Ok(vec![TAG_CONSENSUS_ERR]),
        Err(err) => Err(format!("HDR-WORK unexpected consensus error: {err:?}")),
    }
}
