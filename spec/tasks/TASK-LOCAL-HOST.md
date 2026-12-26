# TASK-LOCAL-HOST Driver Event Ordering

## Metadata

- **Task ID** `TASK-LOCAL-HOST`
- **Format ID** `FMT-LOCAL-HOST`
- **Evidence ID** `EV-LOCAL-HOST`
- **Owner** `spec/protocol.md` (`Drive`, Subcoin guarantee, M1b to M3)
- **Status** `proposed`
- **Applicability** Mainnet (`00`) and default regtest (`01`), single-writer driver
- **Dependencies** `TASK-LOCAL-SPEC`, `RulesId`, storage barrier and lock, worker lifecycle
- **Inputs** Contract v1 8-byte frame
- **Proof obligations** `N1` state machine (1+1 pool isolation, barrier, writer fence, cancel, restart). `X1` ordered and duplicate replies, 32-query vs 2-validation saturation
- **Activation context** Genesis onward on mainnet (`00`) and default regtest (`01`), no overrides. Restart verifies `RulesId`, schema, ancestry, undo, and manifest
- **Core location and status** Local Subcoin guarantee, not Core consensus. Core analogue `C/src/txdb.cpp#L85-L115` (`BatchWrite` at `C/src/txdb.cpp#L100-L115` detecting crash-inconsistent heads), `C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`. Seed test `feature_reindex.py` is an analogue only
- **Exclusions** Unverified SQLite, adapter, OS, filesystem, drive behavior, network liveness, and full historical validity. Event loop, wiring, and storage adapter remain in trust register

## FMT-LOCAL-HOST

Contract v1 test-only little-endian raw-byte frame, exact length 8 bytes, no trailing bytes.

- Byte 0 `version` (`u8`) `01`
- Byte 1 `network` (`u8`) `00` mainnet or `01` default regtest, no overrides
- Bytes 2 to 6 (`u8` booleans, `00` or `01`) four identity bits `knownRequest`, `currentInstance`, `currentStep`, `contextMatches`, then `writerUncertain`
- Byte 7 `kind` (`u8`) `00` validation result, `01` pinned query result, `02` new mutation, `03` new snapshot

Returns one hex tag byte, empty task payload, no other effects, fixed precedence.

1. Length `!= 8`, any out-of-domain byte, or `kind` in `02..03` with any of the four identity bits equal to `00` returns `01`
2. `kind` in `00..01` with `knownRequest`, `currentInstance`, or `currentStep` equal to `00` returns `02` ignore
3. `kind` in `00..01` with `contextMatches == 00` returns `05`. `kind 01` matches pinned context even if the tip changed
4. `kind` in `02..03` with `writerUncertain == 01` returns `03` fence
5. Otherwise returns `00` admit for further checking

Contract v1 tag `04` (future time) is unused here.

## Predicate, State, and Effects

Pure admission gate with no host calls, I/O, or state mutation. Chainstate owns jobs and single-use permits, storage owns transactions and publication locks, and adapters submit only bounded requests.

Consensus rejections stay distinct from operational failures (conflict, uncertain write, expired snapshot, failed release, unavailable data) and local dispatch outcomes (`01`, `02`, `03`, `05`).

Trust relies on assumptions A2 (compiler, runtime), A3 (single writer, access control, atomic isolated storage, truthful sync, no rollback), and A4 (untrusted stale peers, RPC, clocks, workers).

## Normative Clauses

- `R-LOCAL-HOST-01` One driver owns the private event queue and dispatches one effect per step without blocking while polling completions and deadlines.
- `R-LOCAL-HOST-02` Jobs bind immutable context and `(instance, sequence, view, input_digest, step)`, bumping `instance` on restart and retiring `step` when consumed or cancelled.
- `R-LOCAL-HOST-03` Validation results (`kind 00`) ignore unknown request or stale instance or step (`02`) and reject active context mismatch (`05`).
- `R-LOCAL-HOST-04` Pinned queries (`kind 01`) check pinned `RulesId`, plan, generation, and tip, remaining valid even after the active tip advances.
- `R-LOCAL-HOST-05` Mutations (`kind 02`) and snapshots (`kind 03`) require all four identity bits `01` by framing (`01`) and fence (`03`) when `writerUncertain == 01`.
- `R-LOCAL-HOST-06` Concurrency bounds one writer (one reserve, one unresolved write), 2 dedicated validation handles, 32 shared query leases (34 readers), and reserved completion slots.
- `R-LOCAL-HOST-07` Query leases expire at 5 seconds with bounded replies, separate queues prevent cross-class starvation, and storage holds the publication barrier across commit, generation update, and `SELECT meta`.
- `R-LOCAL-HOST-08` Uncertain outcomes cancel queued work, join workers before closing handles, terminate the process after 5 seconds if stuck, and never open blank state over corrupt storage.
- `R-LOCAL-HOST-09` Storage retains 4,096 terminal outcomes plus pending reconciliation, and M3 retains 288 recent complete blocks and undo before advertising limited service.
- `R-LOCAL-HOST-10` Admission (`00`) gates downstream chainstate and storage checks only and never proves physical adapter behavior or full historical validity.

## Field Annotation Examples

- Positive `version=01, network=00, knownRequest=01, currentInstance=01, currentStep=01, contextMatches=01, writerUncertain=01, kind=01` yields `00`
- Framing `version=01, network=00, knownRequest=01, currentInstance=00, currentStep=01, contextMatches=01, writerUncertain=01, kind=02` yields `01`
- Stale `version=01, network=01, knownRequest=01, currentInstance=01, currentStep=00, contextMatches=00, writerUncertain=00, kind=00` yields `02`
- Mismatch `version=01, network=00, knownRequest=01, currentInstance=01, currentStep=01, contextMatches=00, writerUncertain=00, kind=00` yields `05`
- Fenced `version=01, network=00, knownRequest=01, currentInstance=01, currentStep=01, contextMatches=01, writerUncertain=01, kind=03` yields `03`
