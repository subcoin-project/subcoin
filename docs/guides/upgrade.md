# Upgrade — Subcoin v2 M4-12

## Scope
- Platform: Studio macOS `aarch64-apple-darwin`.
- Storage: SQLite 3.54.0, WAL, `FULL` synchronous, macOS `fullfsync` and `checkpoint_fullfsync`; schema v6 (`SCHEMA_VERSION = 6`) with append-only `blk*.dat`/`rev*.dat` segments in `segments/`.
- Lock: exclusive `owner.lock`.
- Outcome retention: 4096 operations.
- Prune floor: 288 blocks (standalone pruning; `--history-peer` only for heavier forks below the floor).
- Reference: Core v31.0, commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

## Invalidation pins
1. Pin schema version: v6 (`SCHEMA_VERSION = 6`).
2. Pin RulesId.
3. Pin network.
4. Pin SQLite version: 3.54.0.
5. Pin OS, filesystem, and lock behavior.
6. Pin crypto crate versions, features, and adapters.
7. Pin rustc, Verus, and observer.
8. Any pin drift invalidates reuse.
9. Re-test after any pin change.

## Refuse unknown reuse
1. Unknown schema: refuse reuse.
2. Unknown RulesId: refuse reuse.
3. Unknown network: refuse reuse.
4. Do not guess a mapping.
5. Do not migrate silently.
6. Do not open and then correct.
7. Build a new store from a verified source.
8. A wrong schema can misread state.
9. A wrong RulesId can accept bad blocks.
10. A wrong network can mix chains.

## Activation and rule drift
1. Record the activation height and RulesId.
2. Re-check deployment state at the candidate parent.
3. Re-check script flags at the candidate parent.
4. If flags differ, stop.
5. Do not activate by height alone.
6. Do not carry old flags into a new height.

## Consensus fallback
1. Fallback only if a critical mismatch appears.
2. Critical means tip, work, UTXO, script result, or hash differs.
3. Minor trace drift alone is not critical.
4. Compare against Core v31.0 at commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
5. Use two isolated runs.
6. Mutate one input and re-check.
7. If both runs agree and mutation changes the result, keep the result.
8. If runs disagree, stop. Do not publish.

## Owners per layer
- Verification: TR-U1-FRAME, TR-BUILD, TR-MODEL.
- Host: TR-IO, TR-NET.
- Reference: TR-CORE, TR-HISTORY.
- Coordinator: TR-INDEX.
- Storage: TR-SQLITE, TR-CAP.
- Consensus: TR-CRYPTO.
- Test: TR-HARNESS.

## Conditional M4 local GO
1. GO is local only.
2. GO is conditional only.
3. GO covers M4-12 on Studio macOS `aarch64-apple-darwin`.
4. GO rests on `trusted.csv` and `correspondence.csv`.
5. GO requires all listed correspondence edges to pass.
6. GO does not prove hardware power loss.
7. GO does not prove production scale.
8. GO does not cover unpinned tools, OS, crates, schema, RulesId, or network.
9. Any listed invalidation drift cancels GO.
10. Re-verify before any reuse.

## Reindex
1. Fast trusted-local reopen uses journal + segment reconcile + bounded 11-header tail check + linear `rev*.dat` redo catch-up.
2. Use `--reindex` for full `PRAGMA integrity_check` + active-history revalidation from genesis.
3. Do not treat hash-pin updates as re-verification.

## Do not do
- Do not upgrade by renaming a store.
- Do not reuse unknown schema, RulesId, or network.
- Do not claim GO beyond M4-12 local scope.
- Do not change a pin without re-testing.
