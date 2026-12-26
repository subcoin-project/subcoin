use crate::{Crypto, Error, Hash, target};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) hash: Hash,
    pub(crate) parent: Hash,
    pub(crate) merkle: Hash,
    pub(crate) time: u32,
    pub(crate) version: i32,
    pub(crate) bits: u32,
}

pub(crate) fn parse(crypto: &impl Crypto, raw: &[u8]) -> Result<Header, Error> {
    let Ok(bytes): Result<&[u8; 80], _> = raw.try_into() else {
        return Err(Error::Invalid("bad-header-length"));
    };
    let version = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut parent = [0u8; 32];
    parent.copy_from_slice(&bytes[4..36]);
    let mut merkle = [0u8; 32];
    merkle.copy_from_slice(&bytes[36..68]);
    let time = u32::from_le_bytes([bytes[68], bytes[69], bytes[70], bytes[71]]);
    let bits = u32::from_le_bytes([bytes[72], bytes[73], bytes[74], bytes[75]]);

    let hash = crypto.sha256d(bytes);
    target::check_pow(&hash, bits, &target::POW_LIMIT_REGTEST)
        .map_err(|_| Error::Invalid("high-hash"))?;

    Ok(Header {
        hash,
        parent,
        merkle,
        time,
        version,
        bits,
    })
}

pub(crate) fn check_merkle(
    crypto: &impl Crypto,
    ids: &[Hash],
    expected: Hash,
) -> Result<(), Error> {
    let (root, mutated) = match ids {
        [] => ([0; 32], false),
        [a] => (*a, false),
        [a, b] => (hash_pair(crypto, a, b), a == b),
        [a, b, c] => {
            let left = hash_pair(crypto, a, b);
            let right = hash_pair(crypto, c, c);
            (hash_pair(crypto, &left, &right), a == b || left == right)
        }
        _ => return Err(Error::Unsupported("unsupported-tx-count")),
    };
    if root != expected {
        return Err(Error::Invalid("bad-txnmrklroot"));
    }
    if mutated {
        return Err(Error::Invalid("bad-txns-duplicate"));
    }
    Ok(())
}

fn hash_pair(crypto: &impl Crypto, left: &Hash, right: &Hash) -> Hash {
    let mut buf = [0u8; 64];
    buf[..32].copy_from_slice(left);
    buf[32..].copy_from_slice(right);
    crypto.sha256d(&buf)
}
