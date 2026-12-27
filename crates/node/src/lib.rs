#![forbid(unsafe_code)]

pub mod archive;
pub mod direct;
pub mod regtest_fixture;

use std::fmt::{self, Write};
use subcoin_chainstate as sc;
use subcoin_consensus as btc;
pub use subcoin_consensus::flags::Network;
use subcoin_storage as db;
pub use subcoin_storage::MissingHistoryRange;

/// Structured error returned by `subcoin-node` coordinators and runners.
#[derive(Debug)]
pub enum NodeError {
    /// Fatal host or storage fence; no further reads or writes may proceed until reopen.
    Fenced(String),
    /// Recoverable input refusal (e.g. invalid block or header batch).
    Refused(String),
    /// Storage layer error.
    Storage(db::StoreError),
    /// Chainstate machine fault.
    Fault(sc::Fault),
    /// Operating-system I/O error.
    Io(std::io::Error),
    /// General configuration, format, or runtime message.
    Message(String),
}

impl NodeError {
    /// Returns `true` when the node writer must be treated as fenced.
    pub fn is_fenced(&self) -> bool {
        matches!(
            self,
            Self::Fenced(_)
                | Self::Storage(
                    db::StoreError::Uncertain | db::StoreError::Fault(sc::Fault::Fenced)
                )
                | Self::Fault(sc::Fault::Fenced)
        )
    }

    /// Returns `true` when the failure is a recoverable input refusal.
    pub fn is_refused(&self) -> bool {
        matches!(self, Self::Refused(_))
    }
}

impl fmt::Display for NodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fenced(msg) | Self::Refused(msg) | Self::Message(msg) => f.write_str(msg),
            Self::Storage(err) => write!(f, "{err}"),
            Self::Fault(fault) => write!(f, "{fault:?}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for NodeError {}

impl From<String> for NodeError {
    fn from(msg: String) -> Self {
        Self::Message(msg)
    }
}

impl From<&str> for NodeError {
    fn from(msg: &str) -> Self {
        Self::Message(msg.to_owned())
    }
}

impl From<db::StoreError> for NodeError {
    fn from(err: db::StoreError) -> Self {
        Self::Storage(err)
    }
}

impl From<sc::Fault> for NodeError {
    fn from(fault: sc::Fault) -> Self {
        Self::Fault(fault)
    }
}

impl From<std::io::Error> for NodeError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

pub type Result<T> = std::result::Result<T, NodeError>;

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_error_classifies_fenced_vs_refused() {
        assert!(NodeError::Fenced("host: boom".into()).is_fenced());
        assert!(NodeError::Storage(db::StoreError::Uncertain).is_fenced());
        assert!(NodeError::Fault(sc::Fault::Fenced).is_fenced());
        assert!(!NodeError::Refused("bad-block".into()).is_fenced());
        assert!(NodeError::Refused("bad-block".into()).is_refused());
        assert!(!NodeError::Message("config".into()).is_fenced());
    }
}
