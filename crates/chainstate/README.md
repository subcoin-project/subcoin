# subcoin-chainstate

Pure `#![no_std]` (+ `alloc`) chainstate machine: branch selection, lineage/header validation, staged reorg planning, pruning windows, reservation/outcome journal, and snapshot-pinned read plans.

## Scope
- **Owns:** cumulative-work fork choice (incumbent wins ties; lowest raw hash among tied non-incumbents), header/lineage validation, block extension and staged reorg permits (`Write`), `288`-block pruning plans, `4,096`-outcome reservation/recovery journal, and snapshot read plans (`native_query`, `lease`).
- **Out of scope:** SQLite/file I/O, sockets, threads, system clocks, and concrete crypto FFI (parameterized over `subcoin_consensus::Crypto`).

## Usage
The host drives `append::Direct` sequentially under an exclusive writer lock, persisting each authorized `Write` permit and returning its `Receipt`:

```rust,ignore
use subcoin_chainstate::{append::Direct, lineage::Lineage};

let lineage = Lineage::genesis(&crypto, network, Lineage::genesis_bytes(network))?;
let mut direct = Direct::open(boot, 1, lineage, Default::default())?;
let anchor = direct.issue(now_secs)?;
// Validate against a pinned read-only snapshot, then call `direct.propose_from(...)`
// and persist each emitted `Write` permit before calling `direct.durable(&crypto, receipt)`.
```

Errors are typed via `Fault` (`Busy`, `Stale`, `Unavailable`, `Expired`, `Fenced`, `Conflict`, `Retired`, `Corrupt`, `Overflow`, `Unsupported`, `NoService`).

## Safety & Verification
- `#![no_std]` (with `alloc`) · `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** `subcoin-consensus` (`default-features = false`).
- **Verified:** Verus proofs for selection (`verify --scope selection`), publication/atomic/journal/undo/outcomes/readers (`verify --scope fragments`), and `9` native chainstate leaf modules; 1-to-1 MIR erasure (`xtask erasure --scope native`); TLC models (`Node`, `Storage`, `Ledger`, `NativeTrace`).
- **Trusted boundary:** physical SQLite atomicity/fsync (`TR-SQLITE`) and host scheduling (`TR-IO`, `TR-NET`).
