# Recovery — Subcoin v2 M4-12

## Scope
- Platform: Studio macOS `aarch64-apple-darwin`.
- Storage: SQLite 3.54.0, WAL, `FULL` synchronous, macOS `fullfsync` and `checkpoint_fullfsync`.
- Lock: exclusive `owner.lock`.
- Outcome retention: 4096 operations.
- Prune floor: 288 blocks.
- Reference: Core v31.0, commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

## Backup
1. Stop the writer.
2. Wait until `owner.lock` is released.
3. Copy the complete store directory.
4. Do not copy part of the store.
5. Label the backup with its tip and generation.
6. Verify the backup with `PRAGMA quick_check(1)`.
7. `quick_check(1)` must return `ok`.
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

## Cold restart
1. Stop all writers.
2. Wait for exclusive `owner.lock`.
3. Do not force the lock.
4. A forced lock can allow two writers.
5. Reconcile any pending journal first.
6. Apply or roll back the journal as its state requires.
7. Do not assume commit from a pending journal alone.
8. Run `PRAGMA quick_check(1)`.
9. Open only after the check returns `ok`.

## Deep fork rehydration
1. A 289-block fork exceeds the 288-block prune floor by 1.
2. Use `--regtest-history-peer` for this test.
3. Supply the history peer the full 289 blocks.
4. Do not rely on pruned local history.
5. Rehydrate from the peer, not from memory.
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
- Do not skip `PRAGMA quick_check(1)`.
- Do not use a 288-block floor for a 289-block fork.
- Do not resume on `Fault::Fenced`.
