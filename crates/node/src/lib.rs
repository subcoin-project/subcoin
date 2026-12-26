#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::{fmt::Write, path::Path};
use subcoin_chainstate as sc;
use subcoin_consensus as btc;
use subcoin_storage as db;
pub mod archive;
mod config;
pub mod crypto;
pub mod direct;
mod driver;
mod observe;
mod workers;

pub type Result<T> = std::result::Result<T, String>;
const NOW: u64 = 1780000000;
struct Hashing;
fn hash(bytes: &[u8]) -> btc::Hash {
    Sha256::digest(bytes).into()
}
impl btc::Crypto for Hashing {
    fn sha256d(&self, bytes: &[u8]) -> btc::Hash {
        hash(&hash(bytes))
    }
}
fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

// The fork workload queries output zero of the ordinary transaction in A.
const Y: btc::OutPoint = btc::OutPoint {
    txid: [
        0xc5, 0x24, 0x03, 0x4b, 0xfe, 0xf6, 0xd1, 0xcd, 0x3e, 0xfb, 0xa7, 0x7d, 0xff, 0xe7, 0xa2,
        0x37, 0xa1, 0x09, 0xdb, 0x62, 0x3f, 0x1e, 0xf5, 0x78, 0x51, 0xc7, 0x7f, 0xa7, 0x6e, 0xad,
        0xe1, 0xf9,
    ],
    vout: 0,
};

/// Replay one fixed, local regtest workload. No network services are started.
pub fn replay(manifest: &Path, case: &str, dir: &Path, trace: &Path) -> Result<()> {
    let plan = config::Plan::load(manifest, case)?;
    let mut trace = observe::Trace::create(trace)?;
    let (mut driver, cursor) = driver::Driver::open(dir, case, &plan, &mut trace)?;
    let mut delayed = None;
    for (i, item) in plan.items.into_iter().enumerate().skip(cursor) {
        if item.id == "inv_dblspend_102" {
            delayed = Some(driver.pin(201, &mut trace)?);
        }
        let op = i as u64 + 1;
        let pre = driver.position();
        trace.row(op, "invoke", item.digest, pre, pre, &item.id)?;
        let result = driver.submit(item.bytes, op, item.digest, &mut trace)?;
        let (digest, detail) = match result {
            sc::Reply::Committed(o) if matches!(o.kind, sc::Kind::Apply | sc::Kind::Catalog) => (
                o.request.digest,
                format!("{:?}.{}", o.kind, o.request.sequence),
            ),
            sc::Reply::Reject(reason) => (hash(reason.as_bytes()), reason.into()),
            other => return Err(format!("unexpected replay outcome {other:?}")),
        };
        trace.row(op, "return", digest, pre, driver.position(), &detail)?;
    }
    if let Some(old) = delayed {
        driver.finish(201, old, &mut trace)?;
        let fresh = driver.pin(202, &mut trace)?;
        driver.finish(202, fresh, &mut trace)?;
    }
    let end = driver.position();
    driver.shutdown()?;
    trace.row(0, "shutdown", hash(case.as_bytes()), end, end, "joined")?;
    trace.finish()
}
