//! Pure `#![no_std]` Bitcoin Core `v31.0` Script, SegWit v0, and Taproot/Tapscript VM.
//!
//! ```
//! use subcoin_script::number::ScriptNum;
//!
//! let n = ScriptNum::from_bytes(&[0x2a], true).unwrap();
//! assert_eq!(n.as_i64(), 42);
//! ```
#![no_std]
extern crate alloc;

pub(crate) mod advance;
pub(crate) mod arithmetic;
pub mod checker;
pub mod control;
pub(crate) mod cost;
pub(crate) mod decode_num;
pub mod der;
pub(crate) mod drive;
pub mod ecdsa_args;
pub(crate) mod encode_num;
pub mod encoding;
pub mod engine;
pub mod eval;
pub(crate) mod eval_one;
pub(crate) mod fetch;
#[path = "../../../verification/verus/fragment.rs"]
pub mod fragment;
pub(crate) mod initial;
pub mod legacy;
pub mod math;
pub mod number;
#[path = "dispatch.rs"]
mod opcode;
pub mod operand;
pub mod push;
pub(crate) mod result_stack;
mod sighash_plan;
pub mod signature;
pub mod sigops;
pub mod spend;
pub mod stack;
pub(crate) mod stack_index;
pub(crate) mod step;
pub mod tapsighash;
pub mod timelock;
pub mod truth;
mod v0_bind;
pub mod v0_bytes;
pub mod witness;

pub(crate) use subcoin_primitives::{Coin, Crypto, Error, Hash, OutPoint, compact, flags, wiretx};
