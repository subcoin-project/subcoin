# Architecture (`subcoin-v2`)

Canonical home for Subcoin v2's verifiable-by-construction design, layer-to-verification map, crate dependency DAG, architectural invariants, and runtime flows. For scope/priorities see [docs/PRODUCT.md](PRODUCT.md); for threat model/TCB see [docs/SECURITY.md](SECURITY.md).

## 1. Core Thesis: Verifiable by Construction from Day One

Subcoin v2 is **designed to be verifiable from day one**, not retrofitted with proofs after implementation. Every architectural boundary exists to keep the formally verified core small, pure, deterministic, and mechanically tied to the compiled binaries:

- **Pure `#![no_std]` core (`primitives`, `script`, `consensus`, `chainstate`):** Zero filesystem I/O, sockets, clocks, randomness, or C FFI, keeping the Verus SMT verification boundary self-contained.
- **Trait-isolated cryptography (`Crypto`, `ScriptCrypto`):** Hash and curve implementations live behind pure traits in a thin adapter (`TR-CRYPTO`), separating abstract consensus proofs from concrete C/Rust crypto code.
- **Pure permit / thin executor split (`chainstate` -> `storage`):** Fork choice, state transitions, pruning plans, and recovery rules are computed purely as typed `Write` permits and executed atomically by a thin SQLite WAL backend (`TR-SQLITE`), enabling TLC model checking and Verus refinement proofs.
- **Mechanically enforced TCB:** Dependency edges and lockfile integrity are gated by [boundaries.rs](../tools/xtask/src/boundaries.rs), and verified native leaf functions are checked for 1-to-1 MIR equivalence (`xtask erasure --scope native`).

## 2. Layer Map & Formal-Verification Scope

Pure, I/O-free logic crates carry formal proofs (Verus + MIR erasure + TLC); thin physical/FFI adapters and daemon shells form the minimal TCB verified by differential replay, crash-cut fault injection, and binding controls.

| Layer | Crates / Binaries | Formally Verified? | Primary Assurance Mechanisms | Trust Boundary ([trusted.csv](../verification/trusted.csv)) |
|---|---|:---:|---|---|
| **1. Pure Consensus** | [crates/primitives](../crates/primitives/README.md), [crates/script](../crates/script/README.md), [crates/consensus](../crates/consensus/README.md) (`#![no_std]` + `alloc`, 0 external deps) | **Yes** | Verus leaves, `xtask erasure` MIR bijection, `48`-rule conformance, Bitcoin Core `v31.0` mainnet differential replay | `TR-BUILD`, `TR-U1-FRAME`, `TR-CORE` |
| **2. Pure Chainstate** | [crates/chainstate](../crates/chainstate/README.md) (`#![no_std]` + `alloc`) | **Yes** | Verus selection/publication/journal/undo/reader proofs, MIR erasure, TLC (`Node`, `Storage`, `Ledger`, `NativeTrace`) | `TR-MODEL`, `TR-BUILD` |
| **3. Protocol & Codec Shells** | [crates/p2p](../crates/p2p/README.md), [crates/rpc](../crates/rpc/README.md) (pure, no sockets) | **Bounds (`p2p`)** | Verus leaves (`budget`, `serving`, `options`, `reservation`) + MIR erasure, `NET-*`/`LOCAL-RPC` conformance | `TR-NET` |
| **4. Physical Adapters** | [crates/crypto](../crates/crypto/README.md), [crates/storage](../crates/storage/README.md), [crates/node](../crates/node/README.md) | **No (TCB)** | Storage fault cuts, crash-cut fault-driver matrix, late-chain capacity pilot, historical crypto binding controls | `TR-SQLITE`, `TR-CRYPTO`, `TR-IO`, `TR-CAP` |
| **5. Executables** | [bins/subcoind](../bins/subcoind/README.md), [bins/replay](../bins/replay/README.md) | **No (TCB)** | Live two-Core-peer suite, full mainnet differential replay, CLI tests | `TR-NET`, `TR-HISTORY`, `TR-INDEX` |

## 3. Crate Dependency DAG (Enforced by [boundaries.rs](../tools/xtask/src/boundaries.rs))

Dependencies flow strictly downward; cycles, upward edges, and forbidden external packages are rejected mechanically:

```
subcoin-primitives (0 external deps, #![no_std])
  ├── subcoin-crypto (secp256k1/sha2/sha1/ripemd — sole crypto FFI crate)
  ├── subcoin-p2p
  ├── subcoin-script (#![no_std])
  │     └── subcoin-consensus (#![no_std], + primitives)
  │           └── subcoin-chainstate (#![no_std])
  │                 ├── subcoin-rpc (+ primitives)
  │                 └── subcoin-storage (+ primitives, rusqlite =0.32.1)
  │                       └── subcoin-node (+ consensus, chainstate, crypto)
  │                             ├── subcoin-replay
  │                             └── subcoind (+ crypto, p2p, rpc)
```

Verification and qualification tools (`tools/{xtask,fault-driver,oracle,conformance-runner,storage-pilot}`, `tests/scenarios`) sit outside shipped runtime binaries and are independently allowlisted.

## 4. Architectural Invariants (Must Always Hold)

1. **Consensus Ground Truth:** Validation matches Bitcoin Core `v31.0` ([docs/PRODUCT.md](PRODUCT.md)) with `assumevalid=0` and full Script/Tapscript execution. Parallel `ScriptCrypto::verify_batch` must preserve the exact lowest-index error precedence of sequential execution.
2. **Untrusted Input Isolation:** Peers and local RPC callers suggest work or request reads only; they can never supply a rules identity, bypass a check, or mutate durable state directly. Recoverable refusals (`Admission::Refused`) never fence the node.
3. **Single Publication Authority:** One exclusive `Replay` writer owns each datadir (`owner.lock`). Durable changes follow a two-phase permit protocol (`ReserveExtension` -> `Extend`/`Prune`/`AdvanceBranch`/`Cancel`) under the verified SQLite durability settings defined in [crates/storage/README.md](../crates/storage/README.md). Schema v6 stores block bodies/undo in append-only `blk*.dat`/`rev*.dat` segment files under `segments/`, reference-counted by the `segments` table; reopen reconciles uncommitted segment tails without zero-extension.
4. **Fail-Closed Fencing:** Any uncertain commit or rollback failure immediately fences the writer (`self.fenced = true`, `interrupt_writer()`), rejecting all further writes and reads until exclusive reopen and crash recovery (`reopen_native` + `Direct::recover`).
5. **Snapshot-Pinned Read Isolation:** Every read pins a `query_only=ON` WAL snapshot under `Gate` with a `5,000 ms` lease deadline, authenticating `(boot, generation, tip, rules_id)` atomically so readers never observe torn state or block pruning indefinitely.
6. **Verified-to-Binary Correspondence:** Production crates never silently drift from verified leaves (`xtask erasure --scope native` MIR bijection plus failing negative mutants).

## 5. Core Runtime Flows

### Block Admission (`subcoind` / `subcoin-replay`)
1. **Receive & Frame:** `bins/subcoind` (TCP peer) or `bins/replay` (framed stdin) delivers raw block bytes to `node::direct::Replay`.
2. **Anchored Read-Only Validation:** `Replay::prepare` issues an anchored `Validation` job; `Store::pin_extension` pins a `query_only=ON` WAL snapshot to read input coins and ancestor MTPs; `consensus` validates header, transaction, UTXO, and parallel `verify_batch` scripts. Invalid blocks return `Admission::Refused`.
3. **Atomic Publication:** `chainstate::append::Direct` issues `Write::ReserveExtension` (`F_FULLFSYNC` #1 -> `pending` + `meta.seq`) followed by `Write::Extend` (`F_FULLFSYNC` #2 -> `blocks`/`active` rows plus SHA-256-framed `segments/` records, `coins` UTXO delta (or bounded `CoinCache` dirty deltas), `outcomes`, clear `pending`, retire outcomes beyond `4,096`, advance `meta.{generation,tip}`). `checkpoint_coins()` flushes dirty `CoinCache` deltas atomically in one transaction.
4. **Pruning & Recovery:** Standalone pruning (`--prune-retain` / `--prune-target-mib` / `--min-free-mib`) trims block bodies and undo data older than the `288`-block retention floor while keeping headers; `--history-peer` is only needed if a heavier fork crosses below the prune floor (`MissingHistory` -> resumable streaming rehydration). Trusted-local reopen is fast: schema + journal + segment reconcile + bounded 11-header tail check + linear `rev*.dat` redo catch-up when `coins_height < tip.height`, with no open-time `PRAGMA quick_check(1)` or genesis replay. Explicit `--reindex` runs full `PRAGMA integrity_check` + active-history revalidation from genesis. Slow-operation diagnostics are non-fatal; only uncertain commits/rollbacks fence the writer.

### Snapshot-Pinned Local Queries (`LOCAL-RPC`)
- `bins/subcoind::local` decodes bounded NDJSON via [subcoin-rpc](../crates/rpc/README.md), calls `Replay::begin_query` to pin a `query_only=ON` WAL snapshot under `Gate`, executes the read, verifies `(boot, generation, tip, rules_id)` and lease expiry, and returns an encoded `Reply::PostPin` or `Reply::PrePin`. `stop` and `get_status` are served immediately after recovery, before IBD finishes, as line-delimited NDJSON without EOF half-close. Continuous daemon mode is decoupled from `--rpc-bind` (with `--oneshot` for sync-and-exit); `SIGTERM`/`SIGINT` drain and flush cleanly on first signal and force default termination on second.
