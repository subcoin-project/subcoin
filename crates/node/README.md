# subcoin-node

Live publication coordinator (`direct::Replay`), offline mainnet archive runner (`archive::replay`), and isolated local regtest fixture runner (`regtest_fixture::replay`).

## Scope
- **Owns:** sole publication authority `direct::Replay` (anchored validation, two-phase durable commit/prune/cancel, snapshot-pinned queries, fail-closed fencing), offline mainnet archive replay (`archive::replay`), and the isolated local regtest fixture harness (`regtest_fixture::replay`).
- **Out of scope:** concrete crypto FFI ([subcoin-crypto](../crypto/README.md)), TCP/Unix socket I/O ([bins/subcoind](../../bins/subcoind/README.md)), consensus rule logic ([subcoin-consensus](../consensus/README.md)), and SQLite DDL ([subcoin-storage](../storage/README.md)).

## Usage
```rust,ignore
use subcoin_node::direct::{Admission, Query, Replay};

let mut chain = Replay::regtest(datadir, now_secs)?;
match chain.try_admit(raw_block_bytes, now_secs)? {
    Admission::Accepted(outcome) => { /* durably committed */ }
    Admission::Refused(reason)   => { /* recoverable bad input; node stays unfenced */ }
}
let (answer, rules_id) = chain.query(Query::Tip)?;
```

One `Replay` owns one exclusive datadir; outer `Err` indicates a fatal/fenced host or storage failure, whereas `Ok(Admission::Refused(_))` is a recoverable rejection.

## Safety & Verification
- `#![forbid(unsafe_code)]` · **Dependencies:** `subcoin-consensus`, `subcoin-chainstate`, `subcoin-crypto`, `subcoin-storage` (zero direct crypto FFI dependencies).
- **Verified:** full mainnet differential replay, live two-Core-peer suite, crash-cut fault matrix, and TLC trace projection (`xtask model --suite all`).
- **Trusted boundary:** delegated crypto adapter (`TR-CRYPTO` in [subcoin-crypto](../crypto/README.md)) and SQLite/OS persistence (`TR-SQLITE`, `TR-IO`).
