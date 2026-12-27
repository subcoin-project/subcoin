# Security Model & Threat Boundaries (`subcoin-v2`)

Canonical home for threat modeling, adversary boundaries, trusted computing base (TCB) inventory, and security-review triggers. Anchored to [verification/trusted.csv](../verification/trusted.csv), [spec/mainnet.md](../spec/mainnet.md), and [tools/xtask/src/boundaries.rs](../tools/xtask/src/boundaries.rs).

## 1. Security Goals
1. **Consensus safety:** Never accept an invalid Bitcoin block or diverge from Bitcoin Core `v31.0` tip, chainwork, or UTXO state under untrusted block or header inputs.
2. **Crash & persistence safety:** Never corrupt durable state, double-apply a block, resurrect a retired outcome, or silently roll back a committed tip across crashes, power loss, or concurrent reads.
3. **Authority & isolation:** Never allow a peer, RPC caller, or stale validation job to forge publication authority, bypass fencing, or access files outside the private `0700` datadir.
4. **Minimal TCB:** Prevent unreviewed dependencies, build scripts, or proc-macros from entering the workspace.

## 2. Adversaries & Trust Boundaries

| Boundary | Threat / Adversary | Enforced Defenses |
|---|---|---|
| **Untrusted P2P Peers & Raw Blocks** ([p2p](../crates/p2p/README.md), [subcoind](../bins/subcoind/README.md), [consensus](../crates/consensus/README.md)) | Malformed frames, bad checksums, oversize messages (> 4 MB), invalid PoW/headers, crafted Script/Tapscript DoS, deep/stale forks, lying peer flags/rules. | Bounded framing & checksum checks; `assumevalid=0`; strict consensus rules & `SigOpCost`/stack/op-count limits; peers suggest work only; bounded staging (`MAX_STEPS`) & `288`-block prune floor; recoverable refusals (`Admission::Refused`) never fence the node. |
| **Crash / Power-Loss / Disk Faults** ([storage](../crates/storage/README.md), [node](../crates/node/README.md)) | `SIGKILL` or power loss before, during, or after reserve, apply, prune, stage, or WAL checkpoint. | Verified SQLite durability pragmas & schema v5 checks ([crates/storage/README.md](../crates/storage/README.md)); exclusive `owner.lock` (`O_NOFOLLOW`); fail-closed `meta.coins_synced` guard rejecting unflushed buffered archive stores on open; fail-closed fencing on uncertain commit; storage fault cuts & crash-cut fault-driver suite. |
| **Concurrent Local Readers (`LOCAL-RPC`)** ([rpc](../crates/rpc/README.md), [handles.rs](../crates/storage/src/handles.rs)) | Stale reads across reorgs, long-lived readers blocking checkpoints/pruning, malformed NDJSON. | `query_only=ON` WAL snapshots under `Gate` with `5,000 ms` lease deadline (`Fault::Expired`); explicit `(boot, generation, tip, rules_id)` checks; bounded NDJSON framing; local socket only. |
| **Host Filesystem** ([storage](../crates/storage/README.md), [archive.rs](../crates/node/src/archive.rs)) | Symlink attacks, reusing dirty directories, concurrent writers on one DB. | `SQLITE_OPEN_NOFOLLOW`, `symlink_metadata()` checks, `create_new` on fresh init, exclusive `owner.lock`, `umask 0077`. External truncation of an active SQLite file under `mmap` is an out-of-model host violation. |
| **Build & Supply Chain** ([Cargo.lock](../Cargo.lock), [boundaries.rs](../tools/xtask/src/boundaries.rs)) | Unreviewed transitive crates, `build.rs` scripts, proc-macros, or `rust-bitcoin`/Substrate pull-in. | `xtask boundaries` enforces exact member graph, `=version` pins, [lock.sha256](../tools/xtask/src/boundaries/lock.sha256), and [build-code.txt](../tools/xtask/src/boundaries/build-code.txt); offline `--offline --locked` builds; `#![forbid(unsafe_code)]`. |

## 3. Trusted Computing Base (Anchored to [trusted.csv](../verification/trusted.csv))
Components below sit **outside formal proofs** and are protected by version pins, narrow interfaces, and negative controls:
- **`TR-CRYPTO`:** Pinned `secp256k1 =0.31.1` (alloc-only, `secp256k1-sys`), `sha2 =0.10.9` (`asm` feature enabled, `sha2-asm 0.6.4`), `sha1 =0.10.7`, `ripemd =0.1.3`, and [crates/crypto](../crates/crypto/README.md) (historical signature-binding vectors + mutated amount/signature/sighash/`dersig` controls; `verify_batch` worker count bounded by `SUBCOIN_SCRIPT_THREADS` in `1..=30`, defaulting to `available_parallelism().clamp(1, 24)`).
- **`TR-SQLITE`:** Pinned `rusqlite =0.32.1` + system SQLite implementing `WAL`/`FULL`/`fullfsync`/`owner.lock` (storage fault cuts, crash-cut fault-driver, late-chain capacity pilot). Opt-in `--ibd-cache` buffers dirty UTXOs only during startup IBD and checkpoints `meta.coins_synced` periodically; after startup sync it calls `flush_coins()` (switching to write-through) before serving live peers/RPC; an unclean crash leaves `coins_synced = 0` and buffered reopen fails closed.
- **`TR-NET` / `TR-IO`:** OS TCP/Unix sockets, monotonic clocks, and finite file I/O (two-Core-peer suite, malformed-frame rejections, watchdog controls). Explicit outbound `--connect` mainnet support (any nonzero port); `--rpc-bind` is loopback-only; serving (`--serve-peer`) is regtest-only. Two peer-discovery trust regimes: the formally verified/modeled `NAT-HOST` / `TASK-NET-155` isolation guarantees apply to the pinned private/explicit-peer boundary (`!cfg.dns_seeds`); public-internet mainnet discovery mode (`cfg.dns_seeds`, Bitcoin Core v31.0 DNS seeds, BIP 155 `addrv2`/`addr` learning, `/16`/`/32` netgroup diversity, persistent live tip-watch) lives in the host `TR-NET` boundary — outbound-only (no inbound-listener surface), bounded address/ban tables and per-session decode caps, 24h protocol-misbehavior IP banning — tested via unit, mock-peer, and live mainnet soak tests, NOT formally proved against adversarial public-internet eclipse/DoS.
- **`TR-BUILD` / `TR-U1-FRAME` / `TR-MODEL`:** Pinned Rust toolchain, Verus, Z3, and TLC (leaf + native MIR erasure bijection, negative mutants, TLC mutant counterexamples).
- **`TR-CORE` / `TR-HISTORY` / `TR-INDEX` / `TR-HARNESS` / `TR-CAP`:** Pinned Bitcoin Core `v31.0` reference, authenticated mainnet ancestry manifest, and independent read-only checker.

## 4. Explicitly Unproved Scope
For what *is* formally proved per layer, see the Layer Map in [docs/ARCHITECTURE.md](ARCHITECTURE.md). The following remain outside formal proofs:
- SQLite C internals, `crates/storage` SQL queries, `bins/subcoind` socket loops, and `crates/crypto` FFI internals (verified via fault injection, differential replay, and binding controls).
- Public-internet P2P DoS/eclipse resistance in `cfg.dns_seeds` mode (bounded tables and decode caps are implemented and soak-tested, but not formally proved) — full eclipse protection, peer bucketing, and compact blocks remain mandatory before enabling inbound listeners or further public P2P hardening.

## 5. Rules for Security-Sensitive Changes
- Never relax a trust check, schema constraint, pragma verification, or [boundaries.rs](../tools/xtask/src/boundaries.rs) allowlist to make a test pass.
- Avoid redundant defensive checks between trusted internal layers that already enforce invariants at the boundary.
- Any change to [crates/crypto/src/lib.rs](../crates/crypto/src/lib.rs), [schema.rs](../crates/storage/src/schema.rs), [peer.rs](../bins/subcoind/src/peer.rs), [local.rs](../bins/subcoind/src/local.rs), [boundaries.rs](../tools/xtask/src/boundaries.rs), or [trusted.csv](../verification/trusted.csv) must update this document and pass independent review.
