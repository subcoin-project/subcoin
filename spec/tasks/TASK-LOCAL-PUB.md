# TASK-LOCAL-PUB v1

- Task ID — `TASK-LOCAL-PUB` v1 (`LOCAL-PUB`), format `FMT-LOCAL-PUB`, evidence `EV-LOCAL-PUB`, status `proposed`
- Category — Subcoin local guarantee (Bitcoin Core analogies only)
- Owner — chainstate authorizes operations. Storage persists and checks identities. The host fences uncertain writes.
- Applicability — `M1b–M3`, `mainnet` (`00`) and `default regtest` (`01`), no overrides
- Activation — Local guarantee `M1b–M3`, independent of consensus softforks, bound to verified `RulesId` and schema at open
- Dependencies — None in seed. Pairs with `TASK-LOCAL-REC` for interrupted cuts
- Proof obligations — `C2`, `X1` (host boundaries also under `C1`, `Q1`, `N1`, `F1`)
- Core analogy — `C/src/txdb.cpp#L85-L157` (`BatchWrite` at `C/src/txdb.cpp#L100-L157`), `C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (feature_reindex.py is a historical comparison only)

## Scope and Exclusions

`TASK-LOCAL-PUB` is a pure, deterministic, language-independent function projecting one local single-writer publication step with no host calls and no external changes. Exclusions cover consensus validation, full Bitcoin messages, production Rust, SDK, TBV, guests, and Rattle. Tests are projections only and never imply full historical validity, physical fsync durability, or OS lock safety. Core `C/src/txdb.cpp#L100-L157` erases `DB_BEST_BLOCK` and writes `DB_HEAD_BLOCKS` across multi-batch flushes. Subcoin commits one atomic SQLite WAL transaction under a publication barrier.

## Embedded Format FMT-LOCAL-PUB

Contract v1 uses little-endian fixed-width integers, raw hash bytes where applicable, no trailing bytes, and hex tags. Input is 6 bytes.

- Byte 0 (`u8`) `version` — `01`
- Byte 1 (`u8`) `network` — `00` mainnet or `01` default regtest
- Byte 2 (`u8`) `operation` — `00` reserve, `01` stage, `02` apply, `03` cancel
- Byte 3 (`u8`) `durableCut` — `00` before commit, `01` committed before reply, `02` after reply
- Byte 4 (`u8`) `matchingPermit` — `00` false or `01` true
- Byte 5 (`u8`) `generationMatches` — `00` false or `01` true

Output is `01` (invalid frame), `02` (failed check, state untouched), or `00` plus five `u8` booleans (`pendingAfter`, `privateBatchAdded`, `activeTransitionPublished`, `terminalRecorded`, `replied`, 6 bytes total). Reserved Contract v1 codes `03` and `04` never emit here.

## Precedence, Predicate, and Step Effects

Precedence 1 checks exact 6-byte length, `version == 01`, `network` in `{00, 01}`, `operation` in `{00..03}`, `durableCut` in `{00..02}`, and booleans in `{00, 01}`, returning `01` otherwise. Precedence 2 requires `matchingPermit == 01` and `generationMatches == 01`, returning `02` untouched otherwise. Precedence 3 begins with `pendingBefore = 00` for `reserve` and `01` for `stage`, `apply`, and `cancel`, reporting facts about this step only. At `durableCut == 00`, no commit occurs so `pendingAfter = pendingBefore` and the remaining four flags are `00`. For `durableCut >= 01`, `replied = 01` iff `durableCut == 02`, and committed flags follow each operation.

- `00` reserve (`before 00`) -> `pendingAfter 01`, `privateBatchAdded 00`, `activeTransitionPublished 00`, `terminalRecorded 00`
- `01` stage (`before 01`) -> `pendingAfter 00`, `privateBatchAdded 01`, `activeTransitionPublished 00`, `terminalRecorded 01`
- `02` apply (`before 01`) -> `pendingAfter 00`, `privateBatchAdded 00`, `activeTransitionPublished 01`, `terminalRecorded 01`
- `03` cancel (`before 01`) -> `pendingAfter 00`, `privateBatchAdded 00`, `activeTransitionPublished 00`, `terminalRecorded 01`

## Ownership, Invariants, and Failures

Chainstate owns branch selection, job state, monotone sequence proposals, and single-use private-field permits (`ReservePermit`, `StagePermit`, `CommitPermit`, `CancelPermit`, `CatalogPermit`, `PrunePermit`). Storage owns the exclusive local directory lock, single writer, publication barrier, and SQLite WAL transaction (`synchronous=FULL`, foreign keys, macOS `fullfsync` and `checkpoint_fullfsync`, require verification at open and adapter evidence at M3). Node driver dispatches one effect per step and accepts completions only for the active boot incarnation and request ID.

At most one reservation and one unresolved write exist at once, and peers never choose operation IDs. `reserve` writes pending intent without bumping generation, and rollback before reserve authorizes nothing. `stage` consumes its reservation, adds one private rebuild batch under its checked cursor and base without aliasing active keys, and records its outcome. `apply` consumes its reservation, atomically commits `meta`, `blocks`, `active`, `coins`, `undo`, and `outcomes`, clears `pending`, and bumps non-wrapping generation. `cancel` consumes its reservation and records a terminal outcome without changing active state. `outcomes` retains at least 4,096 terminal operations plus pending reconciliation and a retirement watermark.

Storage holds the publication barrier across commit and visible generation update. Readers acquire up to 32 query leases (5-second lease, bounded bytes) or 2 dedicated validation handles under that barrier via `SELECT meta`, giving one linearization point without rebinding old data. Local dispatch (`01`), local authority (`02`), operational failures (cut `01`, timeout, failed 5-second worker join forcing process exit, lock loss, backend mismatch, fenced until `TASK-LOCAL-REC`), and consensus failures (none emitted) stay separate.

## Normative Clauses

- `R-LOCAL-PUB-01` Return `01` on invalid version, network, length, trailing bytes, or field domain.
- `R-LOCAL-PUB-02` Return `02` untouched when `matchingPermit` or `generationMatches` is `00`.
- `R-LOCAL-PUB-03` Begin `reserve` with empty pending and `stage`, `apply`, and `cancel` with matching pending.
- `R-LOCAL-PUB-04` Commit durable effects only for `durableCut >= 01`, keeping prior pending untouched at `00`.
- `R-LOCAL-PUB-05` Set `privateBatchAdded` only on committed `stage` and `activeTransitionPublished` only on committed `apply`.
- `R-LOCAL-PUB-06` Clear pending and set `terminalRecorded` atomically on committed `stage`, `apply`, or `cancel`.
- `R-LOCAL-PUB-07` Set `replied` only at `durableCut == 02` so replies imply durable commit.
- `R-LOCAL-PUB-08` Separate local dispatch (`01`), local authority (`02`), operational fencing, and consensus failures.

## Annotated Field Examples

- Positive apply (`01 00 02 01 01 01`, v1, mainnet, apply, cut 1, checks ok) -> `00 00 00 01 01 00`.
- Positive cancel (`01 01 03 02 01 01`, v1, regtest, cancel, cut 2, checks ok) -> `00 00 00 00 01 01`.
- Negative stale generation (`01 00 02 02 01 00`, v1, mainnet, apply, cut 2, gen mismatch) -> `02`.
- Negative bad cut (`01 00 00 03 01 01`, v1, mainnet, reserve, cut out of domain) -> `01`.
