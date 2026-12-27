# Recovery — Subcoin v2 M4-12

## Scope
- Platform: Studio macOS `aarch64-apple-darwin`.
- Storage: SQLite 3.54.0, WAL, `FULL` synchronous, macOS `fullfsync` and `checkpoint_fullfsync`; schema v6 (`SCHEMA_VERSION = 6`) with append-only `blk*.dat`/`rev*.dat` segments in `segments/` (`0700` datadir & `segments/`, `0600` files, SHA-256 framed records, `segments` table reference-counting).
- Lock: exclusive `owner.lock`.
- Outcome retention: 4096 operations.
- Prune floor: 288 blocks (standalone pruning via `--prune-retain` / `--prune-target-mib` / `--min-free-mib`; `--history-peer` only for heavier forks below the floor).
- Reference: Core v31.0, commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

## Backup
1. Stop the writer.
2. Wait until `owner.lock` is released.
3. Copy the complete store directory.
4. Do not copy part of the store.
5. Label the backup with its tip and generation.
6. Verify the backup with `PRAGMA quick_check(1)`.
7. `quick_check(1)` must return `ok` (use `--reindex` for full `PRAGMA integrity_check` + active-history revalidation).
8. Store backups offline and read-only where possible.

## Restore
1. Use a new, empty directory.
2. Copy the verified backup into it.
3. Do not open a blank store over a corrupt directory.
4. A blank store hides the corrupt data.
5. A blank store does not repair the corrupt data.
6. Run `PRAGMA quick_check(1)` again.
7. If it does not return `ok`, discard the restore.
8. Use another backup.

## Cold restart (fast trusted-local reopen)
1. Stop all writers.
2. Wait for exclusive `owner.lock`.
3. Do not force the lock.
4. A forced lock can allow two writers.
5. Reconcile any pending journal first.
6. Apply or roll back the journal as its state requires.
7. Do not assume commit from a pending journal alone.
8. Reconcile `segments/` against the `segments` table (truncate uncommitted tails, unlink orphans; never zero-extend).
9. Run the bounded 11-header tail check and linear `rev*.dat` redo catch-up when `coins_height < tip.height`.
10. Do not run open-time `PRAGMA quick_check(1)` or genesis replay; use `--reindex` for full `integrity_check` + genesis revalidation.

## Deep fork rehydration
1. A 289-block fork exceeds the 288-block prune floor by 1.
2. Standalone pruning needs no `--history-peer` for normal restarts; use `--regtest-history-peer` only if a competing heavier fork crosses below the prune floor.
3. Supply the history peer the full 289 blocks.
4. Do not rely on pruned local history.
5. Rehydrate from the peer, not from memory; `MissingHistory` rehydration is resumable streaming.
6. Verify the new tip after rehydration.

## `Fault::Unavailable`
1. The store or peer is not ready.
2. Stop writes.
3. Wait for readiness.
4. Re-run `PRAGMA quick_check(1)`.
5. Do not treat absence as a valid tip.

## `Fault::Fenced`
1. Writes are fenced.
2. The old generation is preserved.
3. Do not write until a new generation is proven.
4. Do not publish from the fenced generation.
5. Reconcile, verify, then resume.

## Stop rules
- Do not open a blank store over a corrupt directory.
- Do not force `owner.lock`.
- Do not skip segment reconciliation on reopen.
- Do not use a 288-block floor for a 289-block fork (use `--history-peer` only when a heavier fork crosses the floor).
- Do not resume on `Fault::Fenced`.
