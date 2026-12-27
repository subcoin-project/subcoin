//! Pure Bitcoin v1 wire framing, peer sessions, serving budgets, and reservations.
//!
//! ```
//! use subcoin_p2p::session::{Network, is_valid_command};
//!
//! assert_eq!(Network::Mainnet.magic(), [0xf9, 0xbe, 0xb4, 0xd9]);
//! assert!(is_valid_command(b"version\0\0\0\0\0"));
//! ```

pub mod addr;
mod budget;
pub mod inbound;
pub mod message;
pub mod options;
pub mod packets;
pub mod reservation;
pub mod retained;
pub mod serving;
pub mod session;
pub mod sync;
pub mod wire;
