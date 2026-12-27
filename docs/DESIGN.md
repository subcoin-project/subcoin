# Engineering & Code Design Principles (`subcoin-v2`)

Canonical home for terminology, Rust/workspace conventions, formal-verification coding rules, and optimization guardrails. For system layers and flows see [docs/ARCHITECTURE.md](ARCHITECTURE.md); for security boundaries see [docs/SECURITY.md](SECURITY.md).

## 1. Terminology Alignment (Bitcoin Core / BIP vs. Subcoin Host)
Keep consensus and P2P vocabulary aligned with Bitcoin Core and BIPs, and keep Subcoin host/durability vocabulary clearly separate:

| Domain | Canonical Terms | Avoid |
|---|---|---|
| Consensus primitives | `OutPoint`, `Txid`, `Wtxid`, `BlockHash`, `Coin`, `value`, `script_pubkey`, `CompactSize`, `MAX_MONEY`, `COINBASE_MATURITY` | Untyped `[u8; 32]` conflating distinct hashes; `UTXO-001` slice terms (`Slot`, `Frame`, `birth`) in native APIs |
| Script & activations | `ScriptFlags` (`p2sh`, `dersig`, `cltv`, `csv`, `witness`, `nulldummy`, `taproot`), `SigOpCost`, `WitnessProgram`, `Bip30ConnectClass`, `parent_mtp` | Custom aliases for standard BIP flags |
| UTXO delta & undo | `UtxoView`, `UtxoDelta` / `BlockUndo` | Ambiguous generic names (`Change`) in new public APIs |
| Byte order | Explicit wire/internal byte order vs. reversed display-hex byte order | Implicit byte-order assumptions on raw byte arrays |
| Subcoin host / durability | `boot`, `generation`, `ticket`, `lease`, `owner.lock`, `Catalog`, `Stage`, `Apply`, `Prune`, `LOCAL-RPC` | Mixing host durability terms into consensus crates |

## 2. Rust & Workspace Conventions
- **Workspace single source of truth:** Prefer workspace-level inheritance in [Cargo.toml](../Cargo.toml) for package metadata (`version`, `edition = "2024"`, `publish = false`), exact `=version` dependency pins, internal path dependencies (`default-features = false`), and shared lints. Every workspace crate carries a 1-line `description` and a contract `README.md`.
- **Purity & safety:** Pure core crates stay `#![no_std]` (+ `alloc`); production crates and binaries forbid `unsafe` code (`#![forbid(unsafe_code)]`).
- **Module & import layout:** Place top-level `mod` and `use` declarations at the top of files (preserving `#[cfg(...)]` blocks). Avoid new `pub use *` glob re-exports; expose minimal, explicit public APIs.
- **Minimalism:** Do not add abstractions, traits, crates, or knobs unless they earn their cost through dependency isolation, bug prevention, or verified safety.
- **Errors & proc-macros:** Prefer narrow, typed domain error enums over `Result<T, String>` or `Error::Invalid(&'static str)` at crate boundaries. Keep `thiserror` deferred unless manual error boilerplate becomes substantial and explicitly approved ([boundaries.rs](../tools/xtask/src/boundaries.rs)).
- **Strong types selectively:** Wrap primitives where confusion causes real bugs (`BlockHash` vs. `Txid` vs. `Wtxid`, wire vs. display hex, `Network` vs. `u8`). Check Verus `vstd` compatibility before wrapping types used in verified leaves.

## 3. Formal Verification & Verus Rules
- **Strict verification:** Always run Verus with `--no-external-by-default --no-cheating` on the pinned toolchain ([rust-toolchain.toml](../rust-toolchain.toml), [verification/pins.toml](../verification/pins.toml)). Never use `admit()`, `assume(...)`, or unreviewed `#[verifier::external_body]`.
- **Erasure integrity:** Every executable function in verified native leaf modules must pass `xtask erasure --scope native` (1-to-1 name-bound MIR bijection plus negative mutant rejection). Do not widen `GHOST_ARROW_PROJECTORS` or `GHOST_ENUM_CONSTRUCTORS` in [mir.rs](../tools/xtask/src/mir.rs) without independent audit.
- **Pin honesty:** Updating `verification/verus/*.sha256` is valid only after Verus passes on the updated files.
- **Spec readability:** Any extraction of `spec fn`/`proof fn` into sibling `*_spec.rs` files must preserve Verus triggers, MIR erasure, and negative-mutant rejection without weakening visibility.

## 4. Storage & Performance Guardrails
- Subcoin uses embedded SQLite ([crates/storage/README.md](../crates/storage/README.md)) rather than a client/server DB (such as PostgreSQL) to maintain single-directory exclusive ownership, in-process durability verification, and a minimal TCB.
- Performance optimizations (`ScriptCrypto::verify_batch`, SQLite `cache_size`/`mmap_size`/`wal_autocheckpoint`, `prepare_cached`) must preserve sequential observable semantics, all durability invariants in [crates/storage/README.md](../crates/storage/README.md), and [verification/budgets.toml](../verification/budgets.toml).
- Schema v6 storage keeps block bodies/undo in append-only, SHA-256-framed `blk*.dat`/`rev*.dat` segments reference-counted by the `segments` table, with fast trusted-local reopen (journal + segment reconcile + bounded tail check + linear redo catch-up) and explicit `--reindex` for full `integrity_check` + genesis revalidation. The bounded `CoinCache` (`--dbcache`, default 1024 MiB) flushes via atomic single-transaction `checkpoint_coins()`; redo lag stays bounded, never open-time genesis replay.

## 5. `UTXO-001` Slice Boundary
- Keep the allocation-free `UTXO-001` (`#[cfg(subcoin_leaf)]`) slice isolated from native production paths until native correspondence ([correspondence.csv](../verification/correspondence.csv)) and `xtask` supersede every `UTXO-001` obligation.
