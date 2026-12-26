use crate::flags::Network;
use core::fmt;

pub type Hash = [u8; 32];

/// Mainnet genesis hash in internal wire byte order.
pub const MAINNET_GENESIS_HASH: Hash = [
    0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7, 0x4f,
    0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Default regtest genesis hash in internal wire byte order.
pub const REGTEST_GENESIS_HASH: Hash = [
    0x06, 0x22, 0x6e, 0x46, 0x11, 0x1a, 0x0b, 0x59, 0xca, 0xaf, 0x12, 0x60, 0x43, 0xeb, 0x5b, 0xbf,
    0x28, 0xc3, 0x4f, 0x3a, 0x5e, 0x33, 0x2a, 0x1f, 0xc7, 0xb2, 0xb7, 0x3c, 0xf1, 0x88, 0x91, 0x0f,
];

// Bitcoin Core v31.0 `powLimit` constants (`src/kernel/chainparams.cpp`).
const POW_LIMIT_MAINNET: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00,
];
const POW_LIMIT_REGTEST: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
];

impl Network {
    pub const fn pow_limit(self) -> &'static [u8; 32] {
        match self {
            Self::Mainnet => &POW_LIMIT_MAINNET,
            Self::Regtest => &POW_LIMIT_REGTEST,
        }
    }
}

/// Returns the genesis block hash in wire byte order for the given network.
pub const fn genesis_hash(network: Network) -> Hash {
    match network {
        Network::Mainnet => MAINNET_GENESIS_HASH,
        Network::Regtest => REGTEST_GENESIS_HASH,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RulesId {
    RegtestV31Plain,
}

/// Error returned when decoding a 64-character lowercase hexadecimal hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HexError {
    Length,
    Digit,
}

impl fmt::Display for HexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length => f.write_str("expected 64 lowercase hex digits"),
            Self::Digit => f.write_str("invalid lowercase hex digit"),
        }
    }
}

impl core::error::Error for HexError {}

fn decode_display_hex(hex: &str) -> Result<[u8; 32], HexError> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err(HexError::Length);
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(HexError::Digit),
    };
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = nibble(bytes[i * 2])?;
        let lo = nibble(bytes[i * 2 + 1])?;
        out[31 - i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn fmt_display_hex(bytes: &[u8; 32], f: &mut fmt::Formatter<'_>) -> fmt::Result {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (i, &b) in bytes.iter().rev().enumerate() {
        out[i * 2] = HEX[usize::from(b >> 4)];
        out[i * 2 + 1] = HEX[usize::from(b & 0x0f)];
    }
    let s = core::str::from_utf8(&out).unwrap_or("");
    f.write_str(s)
}

macro_rules! define_hash_newtype {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[repr(transparent)]
        #[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; 32]);

        impl $name {
            /// Wraps a 32-byte hash already in Bitcoin wire (internal) byte order.
            pub const fn from_wire_bytes(bytes: [u8; 32]) -> Self {
                Self(bytes)
            }

            /// Returns the underlying 32 bytes in wire (internal) byte order.
            pub const fn as_wire_bytes(&self) -> &[u8; 32] {
                &self.0
            }

            /// Consumes the wrapper and returns the 32 bytes in wire byte order.
            pub const fn to_wire_bytes(self) -> [u8; 32] {
                self.0
            }

            /// Parses a 64-character lowercase Bitcoin display-order hex string
            /// (byte-reversed relative to wire order).
            pub fn from_display_hex(hex: &str) -> Result<Self, HexError> {
                decode_display_hex(hex).map(Self)
            }
        }

        impl From<[u8; 32]> for $name {
            fn from(bytes: [u8; 32]) -> Self {
                Self(bytes)
            }
        }

        impl From<$name> for [u8; 32] {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt_display_hex(&self.0, f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self)
            }
        }
    };
}

define_hash_newtype!(
    /// Bitcoin block header hash (`SHA256d(header_80B)`).
    ///
    /// Stored internally in wire byte order; [`fmt::Display`] and
    /// [`BlockHash::from_display_hex`] use Bitcoin Core's reversed display order.
    ///
    /// ```
    /// use subcoin_primitives::BlockHash;
    ///
    /// let hex = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
    /// let hash = BlockHash::from_display_hex(hex).unwrap();
    /// assert_eq!(hash.as_wire_bytes()[0], 0x6f);
    /// assert_eq!(hash.as_wire_bytes()[31], 0x00);
    /// assert_eq!(hash.to_string(), hex);
    /// ```
    BlockHash
);

define_hash_newtype!(
    /// Non-witness Bitcoin transaction ID (`SHA256d(legacy_tx)`).
    ///
    /// Stored internally in wire byte order; [`fmt::Display`] and
    /// [`Txid::from_display_hex`] use Bitcoin Core's reversed display order.
    Txid
);

define_hash_newtype!(
    /// Witness Bitcoin transaction ID (`SHA256d(witness_tx)`).
    ///
    /// Stored internally in wire byte order; [`fmt::Display`] and
    /// [`Wtxid::from_display_hex`] use Bitcoin Core's reversed display order.
    Wtxid
);

pub trait Crypto {
    fn sha256d(&self, msg: &[u8]) -> Hash;
}

/// Deterministic digest and signature verification primitives required by Script execution.
pub trait ScriptCrypto: Crypto {
    fn sha256(&self, data: &[u8]) -> Hash;
    fn sha1(&self, data: &[u8]) -> [u8; 20];
    fn ripemd160(&self, data: &[u8]) -> [u8; 20];
    fn verify_ecdsa(&self, digest: Hash, rs: &[u8; 64], pubkey: &[u8]) -> bool;
    fn verify_schnorr(&self, digest: Hash, sig: &[u8; 64], key: &Hash) -> bool;
    fn check_tweak(&self, internal: &Hash, tweak: Hash, output: &Hash, odd: bool) -> bool;

    /// Executes `count` independent verification jobs and returns the earliest
    /// index's error if any fails. Default is sequential; `std` hosts may run
    /// jobs in parallel while preserving earliest-index error precedence.
    fn verify_batch(
        &self,
        count: usize,
        check: &(dyn Fn(usize) -> Result<(), Error> + Sync),
    ) -> Result<(), Error> {
        for i in 0..count {
            check(i)?;
        }
        Ok(())
    }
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

impl Coin {
    /// Output value in satoshis (Bitcoin Core `CTxOut::nValue`).
    pub const fn value(&self) -> u64 {
        self.sats
    }

    /// Locking script bytes (Bitcoin Core `CTxOut::scriptPubKey`).
    pub fn script_pubkey(&self) -> &[u8] {
        &self.script
    }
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

impl Error {
    /// Returns the stable Bitcoin Core / consensus rejection reason code.
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::Invalid(r) | Self::Deferred(r) | Self::Unsupported(r) => r,
        }
    }

    pub const fn is_invalid(&self) -> bool {
        matches!(self, Self::Invalid(_))
    }

    pub const fn is_deferred(&self) -> bool {
        matches!(self, Self::Deferred(_))
    }

    pub const fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(r) => write!(f, "invalid: {r}"),
            Self::Deferred(r) => write!(f, "deferred: {r}"),
            Self::Unsupported(r) => write!(f, "unsupported: {r}"),
        }
    }
}

impl core::error::Error for Error {}

pub const MAX_MONEY: u64 = 2_100_000_000_000_000;
pub const OP_TRUE: u8 = 0x51;

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn hash_newtypes_roundtrip_display_and_wire_order() {
        let genesis = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
        let bh = BlockHash::from_display_hex(genesis).unwrap();
        assert_eq!(bh.as_wire_bytes()[0], 0x6f);
        assert_eq!(bh.as_wire_bytes()[31], 0x00);
        assert_eq!(format!("{bh}"), genesis);
        assert_eq!(
            Txid::from_wire_bytes(bh.to_wire_bytes()).as_wire_bytes(),
            bh.as_wire_bytes()
        );
        assert_eq!(
            format!("{}", Wtxid::from_display_hex(genesis).unwrap()),
            genesis
        );
    }

    #[test]
    fn hash_newtypes_reject_uppercase_and_bad_length() {
        assert_eq!(BlockHash::from_display_hex("00"), Err(HexError::Length));
        let upper = "000000000019D6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
        assert_eq!(BlockHash::from_display_hex(upper), Err(HexError::Digit));
    }

    #[test]
    fn error_helpers_and_display() {
        let e = Error::Invalid("bad-txns-BIP30");
        assert!(e.is_invalid() && !e.is_deferred() && !e.is_unsupported());
        assert_eq!(e.reason(), "bad-txns-BIP30");
        assert_eq!(format!("{e}"), "invalid: bad-txns-BIP30");
    }
}
