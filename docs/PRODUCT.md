# Product Principles & Scope (`subcoin-v2`)

Canonical home for Subcoin v2's mission, reference pin, tradeoff priority order, supported scope, permanent non-goals, and deferred future scope.

## Mission & Reference Pin
Subcoin v2 is a clean-room, formally verified Bitcoin full validation node in Rust with a minimal trusted computing base (TCB), targeting exact consensus equivalence with **Bitcoin Core `v31.0`** (commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`; see [spec/mainnet.md](../spec/mainnet.md) and [spec/references/pins.csv](../spec/references/pins.csv)).

## Priority Order (How to Resolve Tradeoffs)
When engineering tradeoffs conflict, resolve them strictly in this order:
1. **Consensus equivalence** with Bitcoin Core `v31.0` (`assumevalid=0`, full Script/Tapscript execution, deterministic error precedence).
2. **Crash safety & durability** (enforced by [crates/storage](../crates/storage/README.md) and [docs/ARCHITECTURE.md](ARCHITECTURE.md)).
3. **Formal verification & auditability** (Verus proofs, MIR erasure, TLC models, minimal TCB in [docs/SECURITY.md](SECURITY.md)).
4. **Clarity & idiomatic Bitcoin/Rust structure** ([docs/DESIGN.md](DESIGN.md)).
5. **Throughput & resource efficiency** — optimize freely **only** when priorities 1–3 remain completely intact and resource usage fits [verification/budgets.toml](../verification/budgets.toml).

## Supported Scope
- **Networks & Rules:** `mainnet-v31` and `regtest-v31` (plus the bounded `regtest-v31-plain` `UTXO-001` slice).
- **Executables:**
  - [subcoin-replay](../bins/replay/README.md) — deterministic offline historical replay: streaming 2-pass archive replay with `--validation-time` and no 935,001-row cap, with synchronized UTXO checkpoints.
  - [subcoind](../bins/subcoind/README.md) — full-node daemon with outbound-only Bitcoin v1 P2P: `regtest` (loopback-only explicit peers) and `mainnet` (explicit `--connect` or default outbound public-mainnet discovery via Bitcoin Core `v31.0` DNS seeds, BIP 155 `addrv2`/`addr` peer learning, exponential transport backoff, and 24h protocol-misbehavior IP banning); persistent multi-peer `DownloadPool` with 4-way dial races and credit-bounded pipelined block download, `peers.json` persistence, 4-netgroup diversity reseed, and secondary-peer higher-work promotion; fork/reorg handling, standalone block pruning (`--prune-retain` / `--prune-target-mib` / `--min-free-mib`, `--history-peer` only for heavier forks below the prune floor), bounded `CoinCache` (`--dbcache`, default 1024 MiB), fast trusted-local reopen with explicit `--reindex`, graceful `SIGTERM`/`SIGINT` shutdown, and local NDJSON `LOCAL-RPC` (`stop`/`get_status` available immediately after recovery, before IBD finishes; continuous daemon decoupled from `--rpc-bind`, `--oneshot` for sync-and-exit, unified `--config` with CLI overrides, empty `0700` datadir support).
- **Verification Tooling:** `xtask`, `fault-driver`, `oracle`, `conformance-runner`, and `storage-pilot`.

## Permanent Non-Goals
These contradict Subcoin v2's mission and are intentionally excluded:
- **No `assumevalid`, hardcoded checkpoints, or assumeUTXO validation shortcuts** — every block validates fully from genesis.
- **No custom networks or consensus/wire deviations** from pinned Bitcoin Core `v31.0` rules.
- **No external blockchain SDKs** (`rust-bitcoin`, Substrate/Polkadot) or unreviewed build-time/proc-macro dependencies ([boundaries.rs](../tools/xtask/src/boundaries.rs)).

## Not Yet Implemented (Deferred Future Scope)
These are outside the current implementation ([spec/mainnet.md](../spec/mainnet.md)), though they may be designed, threat-modeled in [docs/SECURITY.md](SECURITY.md), and added in future phases:
- **Inbound mainnet P2P listeners** (`--serve-peer` is regtest-only) and public-internet eclipse/DoS hardening; outbound mainnet discovery (DNS seeds, `addrv2`/`addr`, netgroup diversity, banning) is implemented.
- **BIP 152 compact blocks** (deferred to M6 alongside mempool: 0% short-txid hit rate without a mempool).
- **Mempool, transaction relay, fee estimation, and mining/block templates.**
- **Bitcoin Core JSON-RPC compatibility layer** ([crates/rpc](../crates/rpc/README.md) currently serves narrow, snapshot-pinned NDJSON `LOCAL-RPC` over a local socket).
- **Wallet / key management** (or external wallet interfaces).
