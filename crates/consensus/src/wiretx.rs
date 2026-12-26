// Native block wire model. Borrow immutable input until the decision finishes.
// Owned by crate::wiretx. txid, hashes and outpoints use raw serialized order.
use crate::{Hash, OutPoint};
use alloc::vec::Vec;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxIn<'a> {
    pub prev: OutPoint,
    pub script: &'a [u8],
    pub sequence: u32,
    pub witness: Vec<&'a [u8]>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxOut<'a> {
    pub value: i64,
    pub script: &'a [u8],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tx<'a> {
    pub version: u32,
    pub inputs: Vec<TxIn<'a>>,
    pub outputs: Vec<TxOut<'a>>,
    pub lock_time: u32,
    pub txid: Hash,
    pub wtxid: Hash,
    pub stripped: usize,
    pub total: usize,
}

#[path = "codec/tx_frame.rs"]
mod tx_frame;

use crate::compact::{self, CompactSizeError};
use crate::{Crypto, Error};
use tx_frame::{EXTENDED_BODY_START, MAX_WIRE_BYTES, TxFrameError, TxFrameKind};

const MIN_IN_BYTES: usize = 41;
const MIN_OUT_BYTES: usize = 9;
const MIN_TX_BYTES: usize = 10;
const MIN_WITNESS_ITEM_BYTES: usize = 1;

struct Reader<'a> {
    raw: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(raw: &'a [u8]) -> Self {
        Self { raw, pos: 0 }
    }

    fn rem(&self) -> usize {
        self.raw.len().saturating_sub(self.pos)
    }

    fn tail(&self) -> Result<&'a [u8], Error> {
        self.raw
            .get(self.pos..)
            .ok_or(Error::Invalid("truncated input"))
    }

    fn advance(&mut self, n: usize) -> Result<(), Error> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(Error::Invalid("truncated input"))?;
        if end > self.raw.len() {
            return Err(Error::Invalid("truncated input"));
        }
        self.pos = end;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(Error::Invalid("truncated input"))?;
        let slice = self
            .raw
            .get(self.pos..end)
            .ok_or(Error::Invalid("truncated input"))?;
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        self.take(N)?
            .try_into()
            .map_err(|_| Error::Invalid("truncated input"))
    }

    fn u32_le(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn i64_le(&mut self) -> Result<i64, Error> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    fn compact(&mut self) -> Result<usize, Error> {
        let dec = compact::decode(self.tail()?, compact::MAX_SIZE).map_err(compact_error)?;
        self.advance(dec.consumed)?;
        count_usize(dec.value)
    }

    fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let len = self.compact()?;
        self.take(len)
    }
}

fn compact_error(error: CompactSizeError) -> Error {
    match error {
        CompactSizeError::Truncated => Error::Invalid("truncated compact size"),
        CompactSizeError::NonCanonical => Error::Invalid("non-canonical compact size"),
        CompactSizeError::LimitExceeded => Error::Invalid("compact size exceeds MAX_SIZE"),
    }
}

fn frame_error(error: TxFrameError) -> Error {
    match error {
        TxFrameError::Oversized => Error::Unsupported("transaction exceeds 4M byte cap"),
        TxFrameError::Truncated => Error::Invalid("truncated input"),
        TxFrameError::Compact(e) => compact_error(e),
        TxFrameError::SuperfluousWitness => Error::Invalid("superfluous witness record"),
        TxFrameError::UnknownFlags => Error::Invalid("unknown transaction flags"),
    }
}

fn count_usize(n: u64) -> Result<usize, Error> {
    usize::try_from(n).map_err(|_| Error::Invalid("compact size exceeds usize"))
}

fn bounded_cap(count: usize, rem: usize, min_width: usize) -> usize {
    count.min(rem.checked_div(min_width).unwrap_or(0))
}

fn read_inputs<'a>(r: &mut Reader<'a>, count: u64) -> Result<Vec<TxIn<'a>>, Error> {
    let count = count_usize(count)?;
    let mut inputs = Vec::with_capacity(bounded_cap(count, r.rem(), MIN_IN_BYTES));
    for _ in 0..count {
        let txid = r.array::<32>()?;
        let vout = r.u32_le()?;
        let script = r.bytes()?;
        let sequence = r.u32_le()?;
        inputs.push(TxIn {
            prev: OutPoint { txid, vout },
            script,
            sequence,
            witness: Vec::new(),
        });
    }
    Ok(inputs)
}

fn read_outputs<'a>(r: &mut Reader<'a>) -> Result<Vec<TxOut<'a>>, Error> {
    let count = r.compact()?;
    let mut outputs = Vec::with_capacity(bounded_cap(count, r.rem(), MIN_OUT_BYTES));
    for _ in 0..count {
        let value = r.i64_le()?;
        let script = r.bytes()?;
        outputs.push(TxOut { value, script });
    }
    Ok(outputs)
}

fn read_witness_stack<'a>(r: &mut Reader<'a>) -> Result<Vec<&'a [u8]>, Error> {
    let count = r.compact()?;
    let mut stack = Vec::with_capacity(bounded_cap(count, r.rem(), MIN_WITNESS_ITEM_BYTES));
    for _ in 0..count {
        stack.push(r.bytes()?);
    }
    Ok(stack)
}

/// Decodes one witness-aware Bitcoin transaction prefix and returns `(tx, consumed)`.
pub fn read_tx<'a>(crypto: &impl Crypto, raw: &'a [u8]) -> Result<(Tx<'a>, usize), Error> {
    decode_transaction(crypto, raw, true)
}

/// The stripped fixture format cannot contain a witness marker.
pub fn read_stripped<'a>(crypto: &impl Crypto, raw: &'a [u8]) -> Result<Tx<'a>, Error> {
    let (tx, n) = decode_transaction(crypto, raw, false)?;
    if n != raw.len() {
        return Err(Error::Invalid("trailing bytes after transaction"));
    }
    Ok(tx)
}

fn decode_transaction<'a>(
    crypto: &impl Crypto,
    raw: &'a [u8],
    witness: bool,
) -> Result<(Tx<'a>, usize), Error> {
    let prefix = tx_frame::decode_prefix(raw, witness).map_err(frame_error)?;
    let mut r = Reader {
        raw,
        pos: prefix.next_offset,
    };
    let (inputs, outputs, stripped_body) = match prefix.kind {
        TxFrameKind::EmptyLegacy => (Vec::new(), Vec::new(), None),
        TxFrameKind::Legacy { in_count } => {
            let inputs = read_inputs(&mut r, in_count)?;
            (inputs, read_outputs(&mut r)?, None)
        }
        TxFrameKind::Extended { flags, in_count } => {
            let mut inputs = read_inputs(&mut r, in_count)?;
            let outputs = read_outputs(&mut r)?;
            let body = EXTENDED_BODY_START..r.pos;
            let mut has_witness = false;
            if tx_frame::expects_witness(flags) {
                for input in &mut inputs {
                    input.witness = read_witness_stack(&mut r)?;
                    has_witness |= !input.witness.is_empty();
                }
            }
            tx_frame::validate_flags(flags, has_witness).map_err(frame_error)?;
            (inputs, outputs, Some(body))
        }
    };

    let lock_start = r.pos;
    let lock_time = r.u32_le()?;
    let total = r.pos;
    let wire = raw.get(..total).ok_or(Error::Invalid("truncated input"))?;
    let (txid, wtxid, stripped) = if let Some(body_range) = stripped_body {
        let ver = raw.get(..4).ok_or(Error::Invalid("truncated input"))?;
        let body = raw
            .get(body_range)
            .ok_or(Error::Invalid("truncated input"))?;
        let lock = raw
            .get(lock_start..total)
            .ok_or(Error::Invalid("truncated input"))?;
        let stripped = ver
            .len()
            .checked_add(body.len())
            .and_then(|n| n.checked_add(lock.len()))
            .ok_or(Error::Invalid("stripped size overflow"))?;
        let mut buf = Vec::with_capacity(stripped);
        buf.extend_from_slice(ver);
        buf.extend_from_slice(body);
        buf.extend_from_slice(lock);
        (crypto.sha256d(&buf), crypto.sha256d(wire), stripped)
    } else {
        let txid = crypto.sha256d(wire);
        (txid, txid, total)
    };

    Ok((
        Tx {
            version: prefix.version,
            inputs,
            outputs,
            lock_time,
            txid,
            wtxid,
            stripped,
            total,
        },
        total,
    ))
}

/// Decodes a complete Bitcoin wire block and rejects any trailing bytes.
pub fn decode_block<'a>(
    crypto: &impl Crypto,
    raw: &'a [u8],
) -> Result<([u8; 80], Vec<Tx<'a>>), Error> {
    if raw.len() > MAX_WIRE_BYTES {
        return Err(Error::Unsupported("block exceeds 4M byte cap"));
    }
    let mut r = Reader::new(raw);
    let header = r.array::<80>()?;
    let count = r.compact()?;
    let mut txs = Vec::with_capacity(bounded_cap(count, r.rem(), MIN_TX_BYTES));
    for _ in 0..count {
        let (tx, consumed) = read_tx(crypto, r.tail()?)?;
        r.advance(consumed)?;
        txs.push(tx);
    }
    if r.rem() != 0 {
        return Err(Error::Invalid("trailing bytes after block"));
    }
    Ok((header, txs))
}
