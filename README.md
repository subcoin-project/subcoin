# Subcoin v2

A clean-room, formally verified Bitcoin full validation node in Rust with a minimal trusted computing base (TCB), targeting exact consensus equivalence with Bitcoin Core `v31.0` (see [docs/PRODUCT.md](docs/PRODUCT.md) for scope, pinned reference, and non-goals).

## Documentation
Start at [docs/INDEX.md](docs/INDEX.md) for the full canonical-home map:
- [AGENTS.md](AGENTS.md) — operating rules and required checks
- [docs/PRODUCT.md](docs/PRODUCT.md) — mission, priority order, scope, and non-goals
- [docs/DESIGN.md](docs/DESIGN.md) — terminology, Rust conventions, and Verus rules
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — verifiable-by-construction layers, crate DAG, invariants, and runtime flows
- [docs/SECURITY.md](docs/SECURITY.md) — threat model, TCB ([verification/trusted.csv](verification/trusted.csv)), and proof limits

## Quick Build & Verification (Offline & Locked)
```bash
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
cargo test --workspace --offline --locked
cargo run --release --offline --locked -p xtask -- boundaries
cargo run --release --offline --locked -p xtask -- coverage --neutral spec --cases conformance --profile profiles/rust --scope full
```
See [docs/guides/install.md](docs/guides/install.md) for pinned Verus, TLC, and MIR-erasure commands, and [docs/guides/regtest.md](docs/guides/regtest.md) / [docs/guides/replay.md](docs/guides/replay.md) to run the binaries.
