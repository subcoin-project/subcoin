# subcoin-node

Live publication coordinator (`direct::Replay`), offline mainnet archive runner (`archive::replay`), and trusted cryptographic adapter (`crypto::ScriptVerifier`).

## Scope
- **Owns:** `Crypto`/`ScriptCrypto` implementation over `secp256k1` (alloc-only) and `sha2`/`sha1`/`ripemd` with 16-worker deterministic `verify_batch`; sole publication authority `direct::Replay` (anchored validation, two-phase durable commit/prune/cancel, snapshot-pinned queries, fail-closed fencing); offline mainnet archive replay (`archive::replay`); and the local regtest fixture replay harness (`replay()`).
- **Out of scope:** TCP/Unix socket I/O ([bins/subcoind](../../bins/subcoind/README.md)), consensus rule logic ([subcoin-consensus](../consensus/README.md)), and SQLite DDL ([subcoin-storage](../storage/README.md)).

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
- `#![forbid(unsafe_code)]` · **Dependencies:** `subcoin-consensus`, `subcoin-chainstate`, `subcoin-storage`, `secp256k1 = "=0.31.1"` (`default-features = false, features = ["alloc"]`), `sha2 = "=0.10.9"`, `sha1 = "=0.10.7"`, `ripemd = "=0.1.3"`.
- **Verified:** historical signature-binding & `dersig` negative controls, `verify_batch` earliest-error unit test, full mainnet differential replay, live two-Core-peer suite, crash-cut fault matrix, and TLC trace projection (`xtask model --suite all`).
- **Trusted boundary:** `libsecp256k1`/hash crate internals (`TR-CRYPTO`) and SQLite/OS persistence (`TR-SQLITE`, `TR-IO`).
