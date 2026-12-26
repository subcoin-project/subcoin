# M0 Rust v1 Inventory Policy and Index

## Ownership and Scope

`profiles/rust/inventory.md` owns the M0 exclusion policy, acceptance boundary, and verification checks for Subcoin v1 material under `profiles/rust/`. Scope covers Studio macOS arm64 Rust evaluation of pinned `subcoin-project/subcoin` commit `38e39fb281685d08f67f3cbae1704d1eef5b7f01` with root `Cargo.toml` SHA-256 `82ff6823c1355f26c49caad28f33b2108206fec691f807c50cec5dc072f597e9` and `Cargo.lock` SHA-256 `d27f5a0d69c777896b6123c62ee63922e0b8397422ad473a6875c0ac89314fee`.

## Register Index

- [v1-reuse.md](v1-reuse.md) records crate-level proposals across 19 v1 members, prohibited dependencies, and fixture notes.
- [v1-sources.md](v1-sources.md) indexes per-crate direct, build, and test dependencies, SDK paths, and literal tests per file.
- [function-migration.md](function-migration.md) lists 58 OPEN `M0-INV` candidates, removal bounds, and `MIG-<ID>` closure rules against Bitcoin Core pin `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
- [migration-lines.csv](migration-lines.csv) pins 82 inclusive ranges (`migration_id`, `v1_file`, `symbol`, `first_line`, `last_line`, `sha256_raw_lines`).

## Default Exclusion and Invariants

All 19 v1 crates, 58 candidates, and 82 source ranges are excluded by default and remain OPEN.

- No v1 source code or fixture transfers into v2.
- No license clearance is claimed for any crate, snippet, or fixture.
- No v1 workspace crate, `subcoin-project/polkadot-sdk` (`23d8aa7eb88855ef39aab780276773fbc6e0e1f8`), `liuchengxu/rust-bitcoin` fork (`1a24197c4ad4065963a006ef553cb1eec993720e` or `e38bc26da49fded5158b43b5f1cfa530bc47716e`), `bitcoin-explorer` (`a9fbe3e07f20edb7970ff04954cb9ce9a70507d1`), `txoutset` (`a36f204308816f6f7444cd7a5b5f248561d6135d`), `bitcoinconsensus` `0.105.0+25.1`, or production Core binding may enter v2.
- No port work enters the M1a `UTXO-001` probe.

## Inventory vs Later Acceptance

Inventory catalogs pinned v1 locations and proposed dispositions only. It grants zero build, semantic, or legal approval. Later acceptance is a separate per-candidate gate requiring cleared license provenance, offline dependency reconciliation, independent expectation derivation, passing `MIG-<ID>` and linked obligation checks with zero unexplained differences, and independent sign-off in `evidence/migration/<ID>/`. Replaced or deferred items require absence evidence proving old paths and dependencies cannot reach v2 builds.

## Reconstruction, Checks, and Failure Effects

Fetch `38e39fb281685d08f67f3cbae1704d1eef5b7f01` into an isolated read-only checkout and verify root `Cargo.toml` and `Cargo.lock` SHA-256 digests. For each [migration-lines.csv](migration-lines.csv) row, slice inclusive `first_line` through `last_line` in `v1_file` and verify `sha256_raw_lines`. Reconcile all 19 members, features, build scripts, dev edges, patches, and targets offline on Studio macOS arm64 Rust, and verify zero prohibited edges in v2.

Any digest mismatch, pin drift, missing disposition, unverified license or fixture origin, or prohibited dependency edge fails verification and blocks promotion until inventory and evidence are refreshed.

## Coverage

The source check at the pinned revision matched all 19 member names, 58 candidates, and 82 symbol ranges and line hashes. License clearance, transfer, behavioral compatibility and resolved feature equivalence are separate. None is asserted here.
