//! Pure `#![no_std]` Bitcoin wire primitives, hashes, coins, flags, and crypto traits.
//!
//! ```
//! use subcoin_primitives::{BlockHash, MAINNET_GENESIS_HASH, flags::Network, genesis_hash};
//!
//! let genesis = BlockHash::from_wire_bytes(genesis_hash(Network::Mainnet));
//! assert_eq!(genesis.as_wire_bytes(), &MAINNET_GENESIS_HASH);
//! assert_eq!(
//!     genesis.to_string(),
//!     "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"
//! );
//! ```
#![no_std]
extern crate alloc;

pub mod buried;
#[path = "codec/compact.rs"]
pub mod compact;
pub mod flags;
mod types;
pub mod wiretx;

pub use types::{
    BlockHash, Change, Coin, Crypto, Error, Hash, HexError, MAINNET_GENESIS_HASH, MAX_MONEY,
    OP_TRUE, OutPoint, REGTEST_GENESIS_HASH, RulesId, ScriptCrypto, Txid, Wtxid, genesis_hash,
};
