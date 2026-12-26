use alloc::vec::Vec;

use crate::{Crypto, Error, Hash, OutPoint};

use crate::{MAX_MONEY, OP_TRUE, header};
const MIN_COINBASE_SCRIPT: usize = 2;
const MAX_COINBASE_SCRIPT: usize = 100;
const MAX_SLICE_TXS: usize = 3;
const MAX_SLICE_INPUTS: usize = 2;
const SLICE_TX_VERSION: i32 = 2;
const SEQUENCE_FINAL: u32 = u32::MAX;
const NULL_OUTPOINT: OutPoint = OutPoint {
    txid: [0u8; 32],
    vout: u32::MAX,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Transaction {
    pub id: Hash,
    pub inputs: Vec<OutPoint>,
    pub script: Vec<u8>,
    pub sats: u64,
    pub coinbase: bool,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let Some((head, tail)) = self.0.split_at_checked(n) else {
            return Err(Error::Invalid("unexpected-eof"));
        };
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        self.take(N)?
            .try_into()
            .map_err(|_| Error::Invalid("unexpected-eof"))
    }

    fn compact_size(&mut self) -> Result<u64, Error> {
        use crate::compact::{CompactSizeError, decode};
        let item = decode(self.0, u64::MAX).map_err(|e| match e {
            CompactSizeError::Truncated => Error::Invalid("unexpected-eof"),
            CompactSizeError::NonCanonical => Error::Invalid("non-canonical-compact-size"),
            CompactSizeError::LimitExceeded => Error::Unsupported("compact-size-limit"),
        })?;
        self.take(item.consumed)?;
        Ok(item.value)
    }

    fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let n =
            usize::try_from(self.compact_size()?).map_err(|_| Error::Invalid("unexpected-eof"))?;
        self.take(n)
    }
}

struct RawIn<'a> {
    prevout: OutPoint,
    script: &'a [u8],
    sequence: u32,
}

#[derive(Copy, Clone)]
struct RawOut<'a> {
    value: i64,
    script: &'a [u8],
}

struct RawTx<'a> {
    raw: &'a [u8],
    version: i32,
    inputs: Vec<RawIn<'a>>,
    outputs: Vec<RawOut<'a>>,
    locktime: u32,
}

impl RawTx<'_> {
    fn is_coinbase(&self) -> bool {
        matches!(self.inputs.as_slice(), [inp] if inp.prevout == NULL_OUTPOINT)
    }
}

pub(crate) fn parse(
    crypto: &impl Crypto,
    bytes: &[u8],
    merkle: Hash,
) -> Result<Vec<Transaction>, Error> {
    let mut r = Reader(bytes);
    let tx_count = r.compact_size()?;
    if tx_count > MAX_SLICE_TXS as u64 {
        return Err(Error::Unsupported("unsupported-tx-count"));
    }
    let count = tx_count as usize;
    let mut raw_txs = Vec::with_capacity(count);
    for _ in 0..count {
        raw_txs.push(parse_raw_tx(&mut r)?);
    }
    if !r.0.is_empty() {
        return Err(Error::Invalid("trailing-bytes"));
    }
    let ids: Vec<_> = raw_txs.iter().map(|tx| crypto.sha256d(tx.raw)).collect();
    header::check_merkle(crypto, &ids, merkle)?;
    let Some((first, rest)) = raw_txs.split_first() else {
        return Err(Error::Invalid("bad-blk-length"));
    };
    if !first.is_coinbase() {
        return Err(Error::Invalid("bad-cb-missing"));
    }
    if rest.iter().any(RawTx::is_coinbase) {
        return Err(Error::Invalid("bad-cb-multiple"));
    }
    // 4096 bytes, one OP_TRUE per tx and data-only scriptSigs imply both weight and sigop bounds.
    let mut txs = Vec::with_capacity(raw_txs.len());
    for (tx, id) in raw_txs.into_iter().zip(ids) {
        check_tx(&tx)?;
        let coinbase = tx.is_coinbase();
        if tx.version != SLICE_TX_VERSION {
            return Err(Error::Unsupported("unsupported-tx-version"));
        }
        if tx.locktime != 0 {
            return Err(Error::Unsupported("unsupported-locktime"));
        }
        if tx.inputs.iter().any(|i| i.sequence != SEQUENCE_FINAL) {
            return Err(Error::Unsupported("unsupported-sequence"));
        }
        if !coinbase && tx.inputs.iter().any(|i| !i.script.is_empty()) {
            return Err(Error::Unsupported("unsupported-script-sig"));
        }
        let &[out] = tx.outputs.as_slice() else {
            return Err(Error::Unsupported("unsupported-output-count"));
        };
        if out.script != [OP_TRUE] {
            return Err(Error::Unsupported("unsupported-script-pubkey"));
        }
        let script = if coinbase {
            tx.inputs
                .first()
                .map(|i| i.script.to_vec())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        txs.push(Transaction {
            id,
            inputs: tx.inputs.into_iter().map(|i| i.prevout).collect(),
            script,
            sats: out.value as u64,
            coinbase,
        });
    }
    Ok(txs)
}

fn parse_raw_tx<'a>(r: &mut Reader<'a>) -> Result<RawTx<'a>, Error> {
    let start = r.0;
    let version = i32::from_le_bytes(r.array()?);
    let vin_count = r.compact_size()?;
    if vin_count == 0 {
        return Err(Error::Unsupported("unsupported-witness-or-empty-inputs"));
    }
    if vin_count > MAX_SLICE_INPUTS as u64 {
        return Err(Error::Unsupported("unsupported-input-count"));
    }
    let mut inputs = Vec::with_capacity(vin_count as usize);
    for _ in 0..vin_count {
        let prevout = OutPoint {
            txid: r.array::<32>()?,
            vout: u32::from_le_bytes(r.array()?),
        };
        let script = r.bytes()?;
        let sequence = u32::from_le_bytes(r.array()?);
        inputs.push(RawIn {
            prevout,
            script,
            sequence,
        });
    }
    let vout_count = r.compact_size()?;
    if vout_count > 1 {
        return Err(Error::Unsupported("unsupported-output-count"));
    }
    let mut outputs = Vec::with_capacity(vout_count as usize);
    for _ in 0..vout_count {
        let value = i64::from_le_bytes(r.array()?);
        let script = r.bytes()?;
        outputs.push(RawOut { value, script });
    }
    let locktime = u32::from_le_bytes(r.array()?);
    let raw = start
        .get(..start.len() - r.0.len())
        .ok_or(Error::Invalid("unexpected-eof"))?;
    Ok(RawTx {
        raw,
        version,
        inputs,
        outputs,
        locktime,
    })
}

fn check_tx(tx: &RawTx<'_>) -> Result<(), Error> {
    if tx.outputs.is_empty() {
        return Err(Error::Invalid("bad-txns-vout-empty"));
    }
    let value = tx.outputs[0].value;
    if value < 0 {
        return Err(Error::Invalid("bad-txns-vout-negative"));
    }
    if value as u64 > MAX_MONEY {
        return Err(Error::Invalid("bad-txns-vout-toolarge"));
    }
    if matches!(tx.inputs.as_slice(), [a,b] if a.prevout == b.prevout) {
        return Err(Error::Invalid("bad-txns-inputs-duplicate"));
    }
    if tx.is_coinbase() {
        let len = tx.inputs.first().map_or(0, |i| i.script.len());
        if !(MIN_COINBASE_SCRIPT..=MAX_COINBASE_SCRIPT).contains(&len) {
            return Err(Error::Invalid("bad-cb-length"));
        }
    } else if tx.inputs.iter().any(|i| i.prevout == NULL_OUTPOINT) {
        return Err(Error::Invalid("bad-txns-prevout-null"));
    }
    Ok(())
}
