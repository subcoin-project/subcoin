use std::cmp::Ordering;

use crate::session::MAX_PROTOCOL_MESSAGE_LENGTH;
use crate::sync::{
    BlockHash, HeaderLocator, InvVector, MAX_BLOCKS_IN_TRANSIT_PER_PEER, MAX_GETDATA_SZ,
    MAX_HEADERS_RESULTS, MAX_INV_SZ, MAX_LOCATOR_HASHES, MIN_BLOCK_LEN, MSG_WITNESS_BLOCK,
};
use subcoin_primitives::Crypto;
use subcoin_primitives::compact::{self, CompactSizeError, MAX_SIZE};

const HEADER_LEN: usize = 80;
const HASH_LEN: usize = 32;
const INV_VECTOR_LEN: usize = 4 + HASH_LEN;
const MAX_OUTBOUND_GETDATA: usize = MAX_BLOCKS_IN_TRANSIT_PER_PEER as usize;

const _: () = assert!(HEADER_LEN < MIN_BLOCK_LEN as usize);
const _: () = assert!(MAX_OUTBOUND_GETDATA <= MAX_GETDATA_SZ);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    CompactSize(CompactSizeError),
    Truncated,
    TrailingBytes,
    Empty,
    TooManyItems,
    InvalidInvType(u32),
    InvalidBlockLength,
}

impl From<CompactSizeError> for PacketError {
    fn from(err: CompactSizeError) -> Self {
        Self::CompactSize(err)
    }
}

pub fn decode_headers(payload: &[u8]) -> Result<Vec<[u8; HEADER_LEN]>, PacketError> {
    let decoded = compact::decode(payload, MAX_HEADERS_RESULTS as u64)?;
    let count = usize::try_from(decoded.value).map_err(|_| PacketError::TooManyItems)?;
    let mut rest = payload
        .get(decoded.consumed..)
        .ok_or(PacketError::Truncated)?;
    let min_bytes = count
        .checked_mul(HEADER_LEN + 1)
        .ok_or(PacketError::TooManyItems)?;
    if rest.len() < min_bytes {
        return Err(PacketError::Truncated);
    }

    let mut headers = Vec::with_capacity(count);
    for _ in 0..count {
        let (header, after_hdr) = rest
            .split_first_chunk::<HEADER_LEN>()
            .ok_or(PacketError::Truncated)?;
        let tx_count = compact::decode(after_hdr, MAX_SIZE)?;
        rest = after_hdr
            .get(tx_count.consumed..)
            .ok_or(PacketError::Truncated)?;
        headers.push(*header);
    }
    if !rest.is_empty() {
        return Err(PacketError::TrailingBytes);
    }
    Ok(headers)
}

pub fn decode_inv(payload: &[u8]) -> Result<Vec<InvVector>, PacketError> {
    let decoded = compact::decode(payload, MAX_INV_SZ as u64)?;
    let count = usize::try_from(decoded.value).map_err(|_| PacketError::TooManyItems)?;
    let rest = payload
        .get(decoded.consumed..)
        .ok_or(PacketError::Truncated)?;
    let expected = count
        .checked_mul(INV_VECTOR_LEN)
        .ok_or(PacketError::TooManyItems)?;
    match rest.len().cmp(&expected) {
        Ordering::Less => return Err(PacketError::Truncated),
        Ordering::Greater => return Err(PacketError::TrailingBytes),
        Ordering::Equal => {}
    }

    let mut items = Vec::with_capacity(count);
    for chunk in rest.as_chunks::<INV_VECTOR_LEN>().0 {
        let (ty, hash_bytes) = chunk
            .split_first_chunk::<4>()
            .ok_or(PacketError::Truncated)?;
        let (hash, _) = hash_bytes
            .split_first_chunk::<HASH_LEN>()
            .ok_or(PacketError::Truncated)?;
        items.push(InvVector {
            inv_type: u32::from_le_bytes(*ty),
            hash: *hash,
        });
    }
    Ok(items)
}

pub fn encode_getheaders(
    version: u32,
    locator: &HeaderLocator,
    hash_stop: &BlockHash,
) -> Result<Vec<u8>, PacketError> {
    let hashes = locator.hashes();
    if hashes.is_empty() {
        return Err(PacketError::Empty);
    }
    if hashes.len() > MAX_LOCATOR_HASHES {
        return Err(PacketError::TooManyItems);
    }
    let count = compact::encode(hashes.len() as u64);
    let count_bytes = count
        .bytes
        .get(..count.len)
        .ok_or(PacketError::TooManyItems)?;
    let total_len = hashes
        .len()
        .checked_mul(HASH_LEN)
        .and_then(|n| n.checked_add(4))
        .and_then(|n| n.checked_add(count_bytes.len()))
        .and_then(|n| n.checked_add(HASH_LEN))
        .ok_or(PacketError::TooManyItems)?;
    if total_len > MAX_PROTOCOL_MESSAGE_LENGTH as usize {
        return Err(PacketError::TooManyItems);
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(count_bytes);
    for hash in hashes {
        out.extend_from_slice(hash);
    }
    out.extend_from_slice(hash_stop);
    Ok(out)
}

pub fn encode_getdata(items: &[InvVector]) -> Result<Vec<u8>, PacketError> {
    if items.is_empty() {
        return Err(PacketError::Empty);
    }
    if items.len() > MAX_OUTBOUND_GETDATA {
        return Err(PacketError::TooManyItems);
    }
    for item in items {
        if item.inv_type != MSG_WITNESS_BLOCK {
            return Err(PacketError::InvalidInvType(item.inv_type));
        }
    }
    let count = compact::encode(items.len() as u64);
    let count_bytes = count
        .bytes
        .get(..count.len)
        .ok_or(PacketError::TooManyItems)?;
    let total_len = items
        .len()
        .checked_mul(INV_VECTOR_LEN)
        .and_then(|n| n.checked_add(count_bytes.len()))
        .ok_or(PacketError::TooManyItems)?;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(count_bytes);
    for item in items {
        out.extend_from_slice(&item.inv_type.to_le_bytes());
        out.extend_from_slice(&item.hash);
    }
    Ok(out)
}

fn block_header(payload: &[u8]) -> Result<&[u8; HEADER_LEN], PacketError> {
    if payload.len() < MIN_BLOCK_LEN as usize
        || payload.len() > MAX_PROTOCOL_MESSAGE_LENGTH as usize
    {
        return Err(PacketError::InvalidBlockLength);
    }
    payload
        .first_chunk::<HEADER_LEN>()
        .ok_or(PacketError::InvalidBlockLength)
}

pub fn block_hash(crypto: &impl Crypto, payload: &[u8]) -> Result<BlockHash, PacketError> {
    Ok(crypto.sha256d(block_header(payload)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{GETHEADERS_VERSION, MSG_BLOCK};

    #[test]
    fn headers_canonical_and_nonzero_txcount() {
        assert_eq!(decode_headers(&[0x00]), Ok(Vec::new()));
        let mut raw = vec![0x03];
        raw.extend_from_slice(&[0x11; HEADER_LEN]);
        raw.push(0x00);
        raw.extend_from_slice(&[0x22; HEADER_LEN]);
        raw.extend_from_slice(&[0xFD, 0xFD, 0x00]); // 253
        raw.extend_from_slice(&[0x33; HEADER_LEN]);
        raw.extend_from_slice(&[0xFE, 0x00, 0x00, 0x00, 0x02]); // MAX_SIZE
        assert_eq!(
            decode_headers(&raw),
            Ok(vec![[0x11; 80], [0x22; 80], [0x33; 80]])
        );

        let mut max_raw = vec![0xFD, 0xD0, 0x07]; // 2000
        for _ in 0..MAX_HEADERS_RESULTS {
            max_raw.extend_from_slice(&[0xAA; HEADER_LEN]);
            max_raw.push(0x00);
        }
        assert_eq!(
            decode_headers(&max_raw).map(|v| v.len()),
            Ok(MAX_HEADERS_RESULTS)
        );
    }

    #[test]
    fn headers_rejects_malformed_overlimit_and_trailing() {
        assert_eq!(
            decode_headers(&[]),
            Err(PacketError::CompactSize(CompactSizeError::Truncated))
        );
        assert_eq!(
            decode_headers(&[0xFD, 0x01, 0x00]),
            Err(PacketError::CompactSize(CompactSizeError::NonCanonical))
        );
        assert_eq!(
            decode_headers(&[0xFD, 0xD1, 0x07]),
            Err(PacketError::CompactSize(CompactSizeError::LimitExceeded))
        );
        assert_eq!(
            decode_headers(&[0xFD, 0xD0, 0x07]),
            Err(PacketError::Truncated)
        );

        let mut no_tx = vec![0x01];
        no_tx.extend_from_slice(&[0x11; HEADER_LEN]);
        assert_eq!(decode_headers(&no_tx), Err(PacketError::Truncated));

        let mut bad_tx = no_tx.clone();
        bad_tx.extend_from_slice(&[0xFD, 0x00, 0x00]); // non-canonical 0
        assert_eq!(
            decode_headers(&bad_tx),
            Err(PacketError::CompactSize(CompactSizeError::NonCanonical))
        );

        let mut over_tx = no_tx.clone();
        over_tx.extend_from_slice(&[0xFE, 0x01, 0x00, 0x00, 0x02]); // MAX_SIZE + 1
        assert_eq!(
            decode_headers(&over_tx),
            Err(PacketError::CompactSize(CompactSizeError::LimitExceeded))
        );

        let mut trunc_tx = no_tx.clone();
        trunc_tx.extend_from_slice(&[0xFD, 0xFF]);
        assert_eq!(
            decode_headers(&trunc_tx),
            Err(PacketError::CompactSize(CompactSizeError::Truncated))
        );

        let mut trailing = no_tx;
        trailing.extend_from_slice(&[0x00, 0x99]);
        assert_eq!(decode_headers(&trailing), Err(PacketError::TrailingBytes));
    }

    #[test]
    fn inv_preserves_unknown_types_and_enforces_bounds() {
        assert_eq!(decode_inv(&[0x00]), Ok(Vec::new()));
        let mut raw = vec![0x02];
        raw.extend_from_slice(&MSG_BLOCK.to_le_bytes());
        raw.extend_from_slice(&[0x10; HASH_LEN]);
        raw.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        raw.extend_from_slice(&[0x20; HASH_LEN]);
        let expected = vec![
            InvVector {
                inv_type: MSG_BLOCK,
                hash: [0x10; HASH_LEN],
            },
            InvVector {
                inv_type: 0xDEAD_BEEF,
                hash: [0x20; HASH_LEN],
            },
        ];
        assert_eq!(decode_inv(&raw), Ok(expected));
        assert_eq!(
            decode_inv(&raw[..raw.len() - 1]),
            Err(PacketError::Truncated)
        );
        raw.push(0x00);
        assert_eq!(decode_inv(&raw), Err(PacketError::TrailingBytes));
        assert_eq!(
            decode_inv(&[0xFD, 0x00, 0x00]),
            Err(PacketError::CompactSize(CompactSizeError::NonCanonical))
        );
        assert_eq!(
            decode_inv(&[0xFD, 0x51, 0xC3]),
            Err(PacketError::CompactSize(CompactSizeError::LimitExceeded))
        );
        assert_eq!(decode_inv(&[0xFD, 0x50, 0xC3]), Err(PacketError::Truncated));
    }

    #[test]
    fn encode_getheaders_and_getdata_bounds() {
        let loc = HeaderLocator::new(vec![[0xAA; HASH_LEN]]).unwrap();
        let stop = [0xBB; HASH_LEN];
        let wire = encode_getheaders(GETHEADERS_VERSION, &loc, &stop).unwrap();
        assert_eq!(wire.len(), 4 + 1 + HASH_LEN * 2);
        assert_eq!(&wire[..4], &GETHEADERS_VERSION.to_le_bytes());
        assert_eq!(wire[4], 1);
        assert_eq!(&wire[5..37], &[0xAA; HASH_LEN]);
        assert_eq!(&wire[37..69], &stop);

        let max_loc = HeaderLocator::new(vec![[0x01; HASH_LEN]; MAX_LOCATOR_HASHES]).unwrap();
        let max_wire = encode_getheaders(GETHEADERS_VERSION, &max_loc, &[0; HASH_LEN]).unwrap();
        assert_eq!(max_wire[4], MAX_LOCATOR_HASHES as u8);
        assert_eq!(
            max_wire.len(),
            4 + 1 + MAX_LOCATOR_HASHES * HASH_LEN + HASH_LEN
        );

        assert_eq!(encode_getdata(&[]), Err(PacketError::Empty));
        let witness = InvVector {
            inv_type: MSG_WITNESS_BLOCK,
            hash: [0x55; HASH_LEN],
        };
        assert_eq!(
            encode_getdata(&vec![witness; MAX_OUTBOUND_GETDATA + 1]),
            Err(PacketError::TooManyItems)
        );
        assert_eq!(
            encode_getdata(&[InvVector {
                inv_type: MSG_BLOCK,
                hash: [0; 32]
            }]),
            Err(PacketError::InvalidInvType(MSG_BLOCK))
        );
        let batch = vec![witness; MAX_OUTBOUND_GETDATA];
        let encoded = encode_getdata(&batch).unwrap();
        assert_eq!(decode_inv(&encoded), Ok(batch));
    }

    #[test]
    fn block_header_length_bounds() {
        // Offline gap: concrete `subcoin_primitives::Crypto` impl is not supplied here,
        // so tests cover `block_header` bounds directly; `block_hash` delegates to `crypto.sha256d`.
        assert_eq!(block_header(&[]), Err(PacketError::InvalidBlockLength));
        assert_eq!(
            block_header(&[0x77; HEADER_LEN]),
            Err(PacketError::InvalidBlockLength)
        );
        let mut min = vec![0x42; MIN_BLOCK_LEN as usize];
        min[HEADER_LEN] = 0xFF;
        assert_eq!(block_header(&min), Ok(&[0x42; HEADER_LEN]));
        let max = vec![0x13; MAX_PROTOCOL_MESSAGE_LENGTH as usize];
        assert_eq!(block_header(&max), Ok(&[0x13; HEADER_LEN]));
        let over = vec![0x13; MAX_PROTOCOL_MESSAGE_LENGTH as usize + 1];
        assert_eq!(block_header(&over), Err(PacketError::InvalidBlockLength));
    }
}
