# subcoin-p2p

Pure Bitcoin v1 peer protocol state machine and wire framing library (no sockets, no threads, no I/O).

## Scope
- **Owns:** bounded Bitcoin v1 wire framing and SHA256d checksums (`wire`, `message`, `packets`), outbound peer handshakes and sync state (`session`, `sync`, `options`, `inbound`), serving budgets (`budget`, `serving`, `retained`), and request reservation windows (`reservation`).
- **Out of scope:** TCP sockets, DNS seed discovery, inbound listeners, peer ban-scoring, mempool/tx relay, consensus validation, and storage persistence (peers suggest work only).

## Usage
The transport shell ([bins/subcoind](../../bins/subcoind/README.md)) owns TCP sockets and monotonic deadlines, feeding raw bytes and `subcoin_consensus::Crypto` into the pure protocol codecs and state machines:

```rust,ignore
use subcoin_p2p::{message, session, wire};

// Frame/deframe bounded Bitcoin v1 payloads via `wire` and `message`,
// drive handshake/sync state in `session`/`sync`, and enforce serving/request
// bounds via `budget`, `serving`, and `reservation`.
```

Malformed frames, bad checksums, oversize payloads, and unsupported feature offers are rejected without panicking or fabricating peer authority.

## Safety & Verification
- `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** `subcoin-consensus` (`default-features = false`; imports only `Crypto` and `compact`).
- **Verified:** Verus proofs + 1-to-1 MIR erasure (`xtask erasure --scope native`) on `budget.rs`, `serving.rs`, `options.rs`, `reservation.rs`; `NET-*` conformance rules (`xtask check-rule`); live two-Core-peer scenarios and malformed-frame controls.
- **Trusted boundary:** OS TCP transport and socket timing (`TR-NET`), and public-internet DoS hardening (out of current scope).
