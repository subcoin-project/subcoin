#![no_std]
extern crate alloc;

use alloc::vec::Vec;
use subcoin_consensus::{Change, Context, Hash};

pub type Work = [u64; 4];
const GENESIS_WORK: Work = [2, 0, 0, 0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tip {
    pub hash: Hash,
    pub height: u32,
    pub work: Work,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Busy,
    Stale,
    Unavailable,
    Expired,
    Fenced,
    Conflict,
    Retired,
    Corrupt,
    Overflow,
    Unsupported,
    NoService,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub tip: Tip,
    pub parent: Hash,
    pub context: Context,
    pub bytes: Vec<u8>,
    pub changes: Vec<Change>,
}

mod add_work;
mod batch_bounds;
mod branch;
pub mod candidates;
pub mod completion;
mod durable;
mod effect;
mod machine;
mod overlay;
mod query;
mod rebuild;
mod recover;
mod restart;
mod transition;
mod undo_check;
pub use transition::charge_block;
mod charge;
mod validation;
mod work;
pub use add_work::add_work;
pub mod lease;
pub mod native_audit;
pub mod native_overlay;
pub mod native_query;
pub mod native_route;
pub mod peer_read;
mod preference;
pub mod staging;

pub use branch::Route;
pub use effect::*;
pub use machine::State;
pub use query::{Answer, Query, QueryPlan, SnapshotReply, Value};
pub use recover::{Journal, Kind, Outcome, Recovery, Request};
pub use restart::{Image, StoredBlock};
pub use validation::{ActiveRead, Completion, ReadPlan, ValidationJob};

pub mod append;
pub mod extension;
pub mod lineage;

pub mod headers;
pub mod prune;
mod prune_history;
pub mod resume;
pub mod retention;
