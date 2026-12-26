# AGENTS.md — Subcoin v2 Operating Rules

Before designing, implementing, or refactoring, consult the canonical document for your topic (see [docs/INDEX.md](docs/INDEX.md) for the full map):
1. **Scope, non-goals & priorities:** [docs/PRODUCT.md](docs/PRODUCT.md)
2. **Terminology, Rust style & Verus rules:** [docs/DESIGN.md](docs/DESIGN.md)
3. **Layers, crate DAG, invariants & flows:** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
4. **Threat model, TCB & security triggers:** [docs/SECURITY.md](docs/SECURITY.md)
5. **Per-crate APIs, usage & schemas:** `crates/*/README.md` and `bins/*/README.md`

## Hard Operating Rules
1. **Preserve architectural invariants:** Do not weaken Bitcoin Core `v31.0` consensus rules, SQLite durability pragmas ([crates/storage/README.md](crates/storage/README.md)), single publication authority, or `#![no_std]`/`#![forbid(unsafe_code)]` boundaries ([docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)).
2. **Respect mechanical gates:** All crate edges, exact `=version` pins, build scripts, and lockfile hashes are enforced by [boundaries.rs](tools/xtask/src/boundaries.rs). Never weaken allowlists or [trusted.csv](verification/trusted.csv) without independent audit.
3. **Formal verification honesty:** Follow [docs/DESIGN.md](docs/DESIGN.md) — strict Verus flags only (`--no-external-by-default --no-cheating`), `xtask erasure --scope native` MIR bijection, and never treat hash-pin updates as re-verification.
4. **No self-approval:** An author (human or model) does not independently sign off on consensus, security, or verification-boundary changes.

## Living-Documentation Rule (Single Canonical Home)
Whenever a change establishes or modifies a boundary, term, convention, lint, trust assumption, or verification rule:
1. Update its **one canonical home** in `docs/` (or the owning crate's `README.md`) in the **same PR**; update links elsewhere rather than duplicating text.
2. Promote enforceable rules to mechanical gates when practical (`[workspace.lints]`, [boundaries.rs](tools/xtask/src/boundaries.rs), `xtask erasure`, `xtask check-rule`).
3. Keep repository docs focused on stable, current contracts — never commit temporary checklists or personal notes.

## Required Checks Before Merging Code Changes
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
cargo test --workspace --all-targets --offline --locked
cargo run --release --offline --locked -p xtask -- boundaries
cargo run --release --offline --locked -p xtask -- coverage --neutral spec --cases conformance --profile profiles/rust --scope full
cargo run --release --offline --locked -p xtask -- erasure --scope leaf
cargo run --release --offline --locked -p xtask -- erasure --scope native
```
Run the pinned Verus (`verify --scope slice|selection|fragments` and `verification/verus/leaves.rs`), TLC (`model --suite all`), differential (`differential --suite slice|chainstate`), and storage fault (`faults --suite storage`) suites whenever touching consensus, chainstate, storage, P2P, or verification code (see [docs/guides/install.md](docs/guides/install.md)).
