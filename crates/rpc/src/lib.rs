//! Bounded NDJSON `LOCAL-RPC` request and reply wire codec.
//!
//! ```
//! use subcoin_rpc::codec::{Method, decode};
//!
//! let req = decode(b"{\"id\":\"1\",\"method\":\"get_tip\"}\n").unwrap();
//! assert_eq!(req.id, 1);
//! assert_eq!(req.method, Method::Tip);
//! ```
#![forbid(unsafe_code)]

pub mod codec;

pub use codec::{
    NodeStatus, RecoveryState, RpcRequest, decode_request, encode_status, encode_stop,
};
