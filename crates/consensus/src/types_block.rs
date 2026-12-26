pub type Hash = [u8; 32];

pub trait Crypto {
    fn sha256d(&self, msg: &[u8]) -> Hash;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutPoint {
    pub txid: Hash,
    pub vout: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coin {
    pub sats: u64,
    pub height: u32,
    pub coinbase: bool,
    pub script: alloc::vec::Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub key: OutPoint,
    pub before: Option<Coin>,
    pub after: Option<Coin>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Deferred(&'static str),
    Unsupported(&'static str),
}

pub(crate) const MAX_MONEY: u64 = 2_100_000_000_000_000;
pub(crate) const OP_TRUE: u8 = 0x51;
