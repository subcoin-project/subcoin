#![no_std]
extern crate alloc;

mod add_work;
pub mod append;
mod batch_bounds;
mod branch;
pub mod candidates;
mod charge;
pub mod completion;
mod durable;
mod effect;
pub mod extension;
pub mod headers;
pub mod lease;
pub mod lineage;
mod machine;
pub mod native_audit;
pub mod native_overlay;
pub mod native_query;
pub mod native_route;
mod overlay;
pub mod peer_read;
mod preference;
pub mod prune;
mod prune_history;
mod query;
mod rebuild;
mod recover;
mod restart;
pub mod resume;
pub mod retention;
pub mod staging;
mod transition;
mod undo_check;
mod validation;
mod work;

use alloc::vec::Vec;
use subcoin_consensus::{Change, Context, Hash};

pub use add_work::add_work;
pub use branch::Route;
pub use effect::{
    Activation, CancelPermit, Cancellation, CatalogPermit, CommitPermit, Effect, Event, Permit,
    Receipt, Reply, ReservePermit, ResultKind, Stage, StagePermit, Step, Ticket, Write,
};
pub use machine::State;
pub use query::{Answer, Query, QueryPlan, SnapshotReply, Value};
pub use recover::{Journal, Kind, Outcome, Recovery, Request};
pub use restart::{Image, StoredBlock};
pub use transition::charge_block;
pub use validation::{ActiveRead, Completion, ReadPlan, ValidationJob};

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
