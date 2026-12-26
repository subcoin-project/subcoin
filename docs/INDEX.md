# Documentation Index (`subcoin-v2`)

Single navigation hub and canonical-home map for all repository documentation. **Each topic has one canonical home; other documents link to it rather than repeating it.**

## 1. Canonical Homes (`docs/` & Root)

| Document | Canonical Home For |
|---|---|
| [README.md](../README.md) | Project overview, quick build/verify commands, and entry links |
| [AGENTS.md](../AGENTS.md) | Agent/contributor workflow, living-doc rule, and required merge checks |
| [docs/PRODUCT.md](PRODUCT.md) | Mission, Bitcoin Core `v31.0` pin, tradeoff priority order, current scope, permanent non-goals, and deferred scope |
| [docs/DESIGN.md](DESIGN.md) | Bitcoin Core/BIP vs. host terminology glossary, Rust/workspace conventions, Verus coding/erasure rules, and performance invariants |
| [docs/ARCHITECTURE.md](ARCHITECTURE.md) | Verifiable-by-construction thesis, layer-to-verification map, crate dependency DAG, architectural invariants, and runtime block/RPC flows |
| [docs/SECURITY.md](SECURITY.md) | Threat model, adversary trust boundaries, trusted computing base (TCB), proved vs. unproved scope, and security-review triggers |

## 2. Crates & Binaries (Canonical Home for Per-Crate APIs, Usage & Schemas)
- **Library crates:**
  - [crates/primitives/README.md](../crates/primitives/README.md) — pure `#![no_std]` Bitcoin wire types, typed hashes, coins, `CompactSize`, flags, and crypto traits
  - [crates/script/README.md](../crates/script/README.md) — pure `#![no_std]` Bitcoin Core `v31.0` Script, SegWit v0, and Taproot/Tapscript VM
  - [crates/consensus/README.md](../crates/consensus/README.md) — pure `#![no_std]` Bitcoin header, transaction, and block consensus validation & `UTXO-001` slice
  - [crates/chainstate/README.md](../crates/chainstate/README.md) — pure `#![no_std]` branch selection, lineage, staged reorgs, pruning plans, journal, and read plans
  - [crates/storage/README.md](../crates/storage/README.md) — single-process SQLite v5 schema, durability pragmas, `owner.lock`, and snapshot lease gate
  - [crates/p2p/README.md](../crates/p2p/README.md) — pure Bitcoin v1 peer framing, sessions, serving budgets, and reservation windows
  - [crates/rpc/README.md](../crates/rpc/README.md) — bounded NDJSON `LOCAL-RPC` codec
  - [crates/crypto/README.md](../crates/crypto/README.md) — isolated trusted cryptographic adapter (`secp256k1`, `sha2`, `sha1`, `ripemd`)
  - [crates/node/README.md](../crates/node/README.md) — sole publication coordinator `Replay` and archive replay runner
- **Binaries:**
  - [bins/subcoind/README.md](../bins/subcoind/README.md) — full-node daemon executable (outbound-only P2P + local RPC)
  - [bins/replay/README.md](../bins/replay/README.md) — deterministic offline replay CLI

## 3. Operator Guides (`docs/guides/`)
- [docs/guides/install.md](guides/install.md) — offline locked builds and pinned verification toolchain setup
- [docs/guides/regtest.md](guides/regtest.md) — running `subcoind` on private regtest peers and querying `LOCAL-RPC`
- [docs/guides/replay.md](guides/replay.md) — running deterministic offline mainnet and fixture replay (`subcoin-replay`)
- [docs/guides/faults.md](guides/faults.md) — crash-cut and storage fault injection workflows
- [docs/guides/recovery.md](guides/recovery.md) — crash recovery, fencing, and pruned-history reopen procedures
- [docs/guides/upgrade.md](guides/upgrade.md) — upgrade and schema/rules compatibility procedures

## 4. Specifications (`spec/` — Canonical Home for Consensus & Wire Rules)
- **Core contracts:**
  - [spec/mainnet.md](../spec/mainnet.md) — mainnet and default regtest state/transition order and audit rules
  - [spec/protocol.md](../spec/protocol.md) — language-neutral `UTXO-001` spend-and-undo slice specification
  - [spec/observations.md](../spec/observations.md) — Core v31.0 reference observations and differential boundaries
  - [spec/formats/FMT-U1.md](../spec/formats/FMT-U1.md) · [spec/formats/dispatch.md](../spec/formats/dispatch.md) — binary frame and conformance dispatch formats
  - Registries: [spec/rules.csv](../spec/rules.csv) · [spec/tasks.csv](../spec/tasks.csv) · [spec/obligations.csv](../spec/obligations.csv) · [spec/assumptions.csv](../spec/assumptions.csv) · [spec/errors.csv](../spec/errors.csv) · [spec/production.csv](../spec/production.csv)
- **Protocol reference specs (`spec/references/`):**
  - [initial-state.md](../spec/references/initial-state.md) · [wire-decoding.md](../spec/references/wire-decoding.md) · [block-order.md](../spec/references/block-order.md) · [connect-order.md](../spec/references/connect-order.md)
  - [opcode-effects.md](../spec/references/opcode-effects.md) · [signature-dispatch.md](../spec/references/signature-dispatch.md) · [legacy-signature-hash.md](../spec/references/legacy-signature-hash.md) · [witness-dispatch.md](../spec/references/witness-dispatch.md) · [taproot-digest.md](../spec/references/taproot-digest.md) · [sigops.md](../spec/references/sigops.md)
  - [reorganization.md](../spec/references/reorganization.md) · [host-effects.md](../spec/references/host-effects.md) · [rpc-wire.md](../spec/references/rpc-wire.md) · [peer-session.md](../spec/references/peer-session.md)
- **Rule task specs:** `spec/tasks/TASK-*.md` (`48` rule definitions) and [spec/tasks/UTXO-001.md](../spec/tasks/UTXO-001.md).

## 5. Verification, Trust & Mechanical Gates
- **Trust & correspondence:** [verification/trusted.csv](../verification/trusted.csv) · [verification/correspondence.csv](../verification/correspondence.csv) · [verification/pins.toml](../verification/pins.toml)
- **Formal models:** `verification/verus/` · `verification/tla/`
- **Resource & dependency gates:** [verification/budgets.toml](../verification/budgets.toml) · [tools/xtask/src/boundaries.rs](../tools/xtask/src/boundaries.rs) · [tools/xtask/src/boundaries/build-code.txt](../tools/xtask/src/boundaries/build-code.txt)
- **Language profile & fixtures:** `profiles/rust/` · [fixtures/reference/history.md](../fixtures/reference/history.md) · [fixtures/reference/regtest.md](../fixtures/reference/regtest.md) · [fixtures/script/core/README.md](../fixtures/script/core/README.md)
