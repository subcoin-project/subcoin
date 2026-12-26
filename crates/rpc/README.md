# subcoin-rpc

Bounded NDJSON codec for Subcoin's local `LOCAL-RPC` read protocol.

## Scope
- **Owns:** decoding bounded local read requests (`Tip`, `Coin`, `Header`) with explicit request IDs, and encoding snapshot-pinned replies (`Reply::PostPin`, `Reply::PrePin`) carrying `(generation, rules_id, tip)` context or status (`Absent`, `Busy`, `Expired`, `Unavailable`).
- **Out of scope:** Bitcoin Core JSON-RPC compatibility, HTTP serving, write/wallet/mining endpoints, socket I/O, and storage reads.

## Usage
```rust,ignore
use subcoin_rpc::codec::{self, Reply};

let req = codec::decode(line_bytes)?; // returns `Result<RpcRead, Malformed>`
// Execute `req.method` against a pinned WAL snapshot, build `Reply`, then encode:
let bytes = codec::encode(&reply)?;   // returns `Result<Vec<u8>, EncodeError>`
```

Rejects malformed, oversize, or non-canonical JSON lines cleanly without panicking.

## Safety & Verification
- `#![forbid(unsafe_code)]` · **Dependencies:** `subcoin-primitives`, `subcoin-chainstate` (`default-features = false`).
- **Verified:** `LOCAL-RPC` conformance rule checks (`xtask check-rule`), unit tests, and live two-Core-peer RPC-while-syncing/refusal tests.
- **Trusted boundary:** local socket framing and timeouts (`TR-NET`, owned by [bins/subcoind](../../bins/subcoind/README.md)).
