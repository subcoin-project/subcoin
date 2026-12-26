pub use crate::budget::can_read;
use crate::session::{FrameHeader, MAX_PROTOCOL_MESSAGE_LENGTH, Network, is_valid_command};
use subcoin_primitives::Crypto;

const HEADER: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    BadMagic,
    BadCommand,
    Oversize,
    BadChecksum,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub command: [u8; 12],
    pub payload: &'a [u8],
    pub rest: &'a [u8],
}

pub fn parse_header(network: Network, raw: &[u8; HEADER]) -> Result<FrameHeader, WireError> {
    let magic = network.magic();
    if raw[..4] != magic {
        return Err(WireError::BadMagic);
    }
    let mut command = [0; 12];
    command.copy_from_slice(&raw[4..16]);
    if !is_valid_command(&command) {
        return Err(WireError::BadCommand);
    }
    let payload_len = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);
    if payload_len > MAX_PROTOCOL_MESSAGE_LENGTH {
        return Err(WireError::Oversize);
    }
    Ok(FrameHeader {
        magic,
        command,
        payload_len,
    })
}

/// Incomplete frames consume nothing. The caller keeps the buffer charged until release.
pub fn decode<'a>(
    network: Network,
    input: &'a [u8],
    crypto: &impl Crypto,
) -> Result<Option<Frame<'a>>, WireError> {
    let Some((raw, body)) = input.split_first_chunk::<HEADER>() else {
        return Ok(None);
    };
    let header = parse_header(network, raw)?;
    let Some((payload, rest)) = body.split_at_checked(header.payload_len as usize) else {
        return Ok(None);
    };
    if crypto.sha256d(payload)[..4] != raw[20..24] {
        return Err(WireError::BadChecksum);
    }
    Ok(Some(Frame {
        command: header.command,
        payload,
        rest,
    }))
}

pub fn encode_header(
    network: Network,
    command: [u8; 12],
    payload: &[u8],
    crypto: &impl Crypto,
) -> Result<[u8; HEADER], WireError> {
    if !is_valid_command(&command) {
        return Err(WireError::BadCommand);
    }
    if payload.len() > MAX_PROTOCOL_MESSAGE_LENGTH as usize {
        return Err(WireError::Oversize);
    }
    let mut header = [0; HEADER];
    header[..4].copy_from_slice(&network.magic());
    header[4..16].copy_from_slice(&command);
    header[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[20..].copy_from_slice(&crypto.sha256d(payload)[..4]);
    Ok(header)
}

pub fn encode_frame(
    network: Network,
    command: [u8; 12],
    payload: &[u8],
    crypto: &impl Crypto,
) -> Result<Vec<u8>, WireError> {
    let header = encode_header(network, command, payload, crypto)?;
    let mut frame = Vec::with_capacity(HEADER + payload.len());
    frame.extend(header);
    frame.extend(payload);
    Ok(frame)
}
