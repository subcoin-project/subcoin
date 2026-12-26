# Faults — Subcoin v2 M4-12

## Scope
- Platform: Studio macOS `aarch64-apple-darwin`.
- Storage: SQLite 3.54.0, WAL, `FULL` synchronous, macOS `fullfsync` and `checkpoint_fullfsync`.
- Lock: exclusive `owner.lock`.
- Outcome retention: 4096 operations.
- Prune floor: 288 blocks.
- Reference: Core v31.0, commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

## Run `fault-driver` in isolation
1. Use a test directory only.
2. Do not point `fault-driver` at a production store.
3. Run the B2 matrix only in that directory.
4. The B2 matrix has 13 Delta/Rebuild crash cuts.
5. It also tests 4098-block outcome retirement.
6. 4098 exceeds the 4096-operation retention limit by 2.
7. Expect old outcomes to retire after 4096 operations.
8. Do not run `subcoind` on the same store at the same time.
9. Wait for `owner.lock` release before the next cut.

## Verify shipped `subcoind`
1. Count fault hooks in shipped `subcoind`: zero.
2. Any fault hook makes the build non-shipped.
3. Compute SHA-256 for `subcoind`.
4. Compute SHA-256 for `fault-driver`.
5. The digests must differ.
6. Equal digests mean wrong binary or wrong label.
7. Do not ship `fault-driver` as `subcoind`.

## Fault classes
### Simulated and process faults
- Crash cuts stop a process at a defined point.
- They test Delta and Rebuild paths.
- They do not remove power.
- They do not test disk, cable, or power hardware.
- A passing cut does not prove hardware power-loss safety.

### Hardware power loss
- Power loss can interrupt WAL and checkpoint writes.
- It can interrupt `fullfsync` and `checkpoint_fullfsync`.
- Only a real power-loss test proves that class.
- Do not claim power-loss proof from B2 alone.

## Uncertain commit
1. Stop all writes.
2. Assume the tip is unknown.
3. Preserve the store and its generation.
4. Reopen with the single writer only.
5. Check whether tip, coin, undo, and outcome data match.
6. If any part is uncertain, fence writes.
7. Keep the old generation until recovery proves the new tip.
8. Do not publish a second tip from memory.

## Rollback failure
1. Stop all writes.
2. Do not reopen as a blank store.
3. Do not overwrite the failed store.
4. Preserve the failed directory unchanged.
5. Restore a known backup into a new directory.
6. Verify the restored store before use.

## Watchdog exit 75
1. Exit code 75 means the 5 s watchdog fired.
2. Stop the process.
3. Check `owner.lock` ownership.
4. Check whether the store is still owned.
5. Do not restart until the lock state is known.
6. Restart once, in isolation.
7. If exit 75 repeats, stop. Treat the store as suspect.

## Do not do
- Do not reuse a cut store without verification.
- Do not claim hardware proof from simulated cuts.
- Do not mix `fault-driver` and `subcoind` on one store.
