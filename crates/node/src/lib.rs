#![forbid(unsafe_code)]

pub mod archive;
pub mod direct;
pub mod regtest_fixture;

use std::fmt::Write;
use subcoin_chainstate as sc;
use subcoin_consensus as btc;
use subcoin_storage as db;

pub type Result<T> = std::result::Result<T, String>;

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}
