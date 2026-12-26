#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#![no_std]
#[path = "../../crates/chainstate/src/work.rs"]
pub mod work;
#[path = "../../crates/chainstate/src/add_work.rs"]
pub mod add_work;
#[path = "../../crates/chainstate/src/preference.rs"]
pub mod preference;
#[path = "../../crates/chainstate/src/lease.rs"]
pub mod lease;
#[path = "../../crates/chainstate/src/candidates.rs"]
pub mod candidates;
