# Subcoin v2 Neutral Contract for UTXO-001

## Scope and ownership

This document defines the closed language-neutral protocol slice for task `UTXO-001` version `1`. It excludes Subcoin implementation code, language profiles, generated bindings, proof scripts, and source-language proof hints. Full consensus coverage through M4 is pending M0b.

| Property | Value |
|---|---|
| Contract slice | M0a closed UTXO-001 v1 |
| Primary rule | `U1-FRAME` |
| Partial source dependency rules | `TX-BASE`, `TX-MAT`, `COIN-VIEW` |
| Logical owner | `coin-validator` |
| Supported networks | `mainnet`, `default regtest` |
| Wire format | `FMT-U1` in `spec/formats/FMT-U1.md` |
| Expected evidence | `EV-U1-FRAME` |
| Delivered spec files | `spec/protocol.md`, `spec/observations.md`, `spec/rules.csv`, `spec/tasks.csv`, `spec/assumptions.csv`, `spec/errors.csv`, `spec/obligations.csv`, `spec/references/pins.csv`, `spec/tasks/UTXO-001.md`, `spec/formats/FMT-U1.md` |
| Outside the blinded specification | Conformance byte fixtures, `conformance/cases.csv`, expected vector answers, hash-pinned manifest, full M0b task files |

No complete BIP defines this spend-and-undo slice. Pinned Bitcoin Core `v31.0` commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` serves as an external reference only as specified in `spec/references/pins.csv` and `spec/observations.md`. A reference explains origin or differential applicability and never supplies a missing rule. The binary frame, local status codes, error priority, and two-slot undo layout are local test conventions.

## Separation of architectural layers

The neutral contract separates four concerns so pure validation stays isolated from physical effects and future consensus stages.

1. Pure validation computes the deterministic transition `decide` and internal inverse `undo` over projected UTXO views. This layer is active in `UTXO-001`.
2. Chain selection chooses an active branch across competing histories. This layer is out of domain for `UTXO-001` and pending M0b.
3. Physical effects cover host I/O, persistent storage writes, and process exit codes. In `UTXO-001`, physical effects are restricted to the trusted stream shim contract `BND-U1` that reads stdin, writes 65 canonical stdout bytes, and exits 0 or fails with nonzero exit on I/O error. Host storage writes are out of domain and pending M0b.
4. Queries expose read views over live or historical state. This layer is out of domain for `UTXO-001` and pending M0b.

## State components and initial states

All integers in the mathematical model are exact integers in `Z` unless a wire encoding bound is stated. Constants for both `mainnet` and `default regtest` are `VERSION_U1 = 1`, `SLOT_COUNT = 2`, `MAX_MONEY = 2100000000000000` satoshis, `COINBASE_MATURITY = 100` blocks, `KEY_PAD = 255`, `INPUT_EXACT_BYTES = 44`, `INPUT_BOUND_BYTES = 45`, and `OUTPUT_EXACT_BYTES = 65`. Block heights start at `0`.

The two projected slots represent a complete projection of exactly two outpoints.

| Key byte | Projected txid in consensus byte order | Projected vout | Implicit scriptPubKey |
|---|---|---|---|
| `0` (`0x00`) | 32 copies of `0x11` | `0` | `0x51` (`OP_TRUE`) |
| `1` (`0x01`) | 32 copies of `0x22` | `0` | `0x51` (`OP_TRUE`) |

No other outpoints or keys exist in `UTXO-001`. Every live coin has implicit `scriptPubKey = 0x51`.

A `Slot` is a 4-tuple `(presence, amount, creation_height, coinbase)` where `presence` and `coinbase` are in `{0, 1}`, `amount` is in `[0, 2^64 - 1]`, and `creation_height` is in `[0, 2^32 - 1]`. Let `EMPTY_SLOT = (0, 0, 0, 0)`.

A `View` is an ordered pair `(slot_0, slot_1)` indexed by slot position `0` and `1`. Let `EMPTY_VIEW = (EMPTY_SLOT, EMPTY_SLOT)`.

Relative to a `spend_height` in `[0, 2^32 - 1]`, a slot `s` is valid iff either `s = EMPTY_SLOT` or all of the following hold.

1. `s.presence = 1`
2. `s.coinbase` is in `{0, 1}`
3. `0 <= s.amount <= MAX_MONEY`
4. `s.creation_height <= spend_height`

A parent view `parent = (slot_0, slot_1)` is a valid initial state for `spend_height` iff both `slot_0` and `slot_1` are valid relative to `spend_height`. Synthetic boundary states including `spend_height = 0` and `creation_height = 0` are permitted. The validator makes no inference about historical chain reachability.

## Allowed input histories

An execution of `UTXO-001` consumes one finite byte sequence from standard input and terminates. There is no state carried across invocations, no second wire command, no interactive stream, and no concurrency.

Under `BND-U1`, let `Bytes_{0..=45}` be the set of byte sequences of length `0` through `45` inclusive, and let `Bytes_{65}` be the set of byte sequences of exact length `65`. For any finite input file `x`, the trusted stream shim forms `raw = prefix(x, 45)` by reading until EOF or `45` bytes, whichever comes first, and invokes `decide(raw)`.

## Transition relation

### FrameDecision and DEC-U1

The pure total function `decide` maps `Bytes_{0..=45}` to `Bytes_{65}` and includes length verification, `FMT-U1` decoding, `DEC-U1` evaluation, result construction, undo construction, and canonical output encoding.

Given `raw` of length `L` in `[0, 45]`, `DEC-U1` evaluates seven rejection predicates over the entire request in strict precedence order `1` through `7`. The first failing check determines the status code.

1. Status `1` (`ERR-U1-01`, malformed input) fires iff `L != 44`, or `raw` fails any `FMT-U1` structural check (`version != 1`, `input_count` not in `{1, 2}`, `key_0` not in `{0, 1}`, `input_count = 1` with `key_1 != 0xff`, `input_count = 2` with `key_1` not in `{0, 1}`), or either starting slot in `parent` is invalid relative to `spend_height` (including non-zero fields in an absent slot, flags outside `{0, 1}`, present `amount > MAX_MONEY`, or present `creation_height > spend_height`). The output is status byte `1` followed by `64` zero bytes, with no decoded state and no write.
2. Status `2` (`ERR-U1-02`, repeated key) fires iff `input_count = 2` and `key_0 = key_1`.
3. Status `3` (`ERR-U1-03`, output above monetary limit) fires iff `total_output_amount > MAX_MONEY`.
4. Status `4` (`ERR-U1-04`, absent requested slot) fires iff there exists `k` in `keys` with `parent[k].presence = 0`.
5. Status `5` (`ERR-U1-05`, immature requested coinbase) fires iff there exists `k` in `keys` with `parent[k].coinbase = 1` and `spend_height - parent[k].creation_height < COINBASE_MATURITY`.
6. Status `6` (`ERR-U1-06`, input sum above monetary limit) fires iff the exact mathematical sum `S = sum_{k in keys} parent[k].amount` satisfies `S > MAX_MONEY`.
7. Status `7` (`ERR-U1-07`, output above input sum) fires iff `total_output_amount > S`.

For any rejection with status `c` in `{2, 3, 4, 5, 6, 7}`, the canonical output encodes `(c, parent, EMPTY_VIEW, 0)`.

If none of checks `1` through `7` fire, the decision succeeds with status `0` (`OK`).

1. Compute exact fee `fee = S - total_output_amount`.
2. For each slot index `i` in `{0, 1}`, set `result_view[i] = EMPTY_SLOT` if `i` is in `keys`, else `result_view[i] = parent[i]`.
3. For each slot index `i` in `{0, 1}`, set `undo_view[i] = parent[i]` if `i` is in `keys`, else `undo_view[i] = EMPTY_SLOT`.
4. Emit the canonical 65-byte encoding of `(0, result_view, undo_view, fee)`.

Slot positions in `result_view` and `undo_view` remain fixed at `0` and `1` regardless of whether `keys` is `[0, 1]` or `[1, 0]`. No unchecked integer wrap, underflow, partial debit, or slot reordering is permitted.

Arithmetic safety holds by construction once prior steps succeed. At step `5`, step `1` guarantees `parent[k].creation_height <= spend_height` and step `4` guarantees `parent[k].presence = 1`, so `spend_height - parent[k].creation_height` is in `[0, 2^32 - 1]`. At step `6`, `keys` has `1` or `2` distinct elements and each `parent[k].amount <= MAX_MONEY`, so `0 <= S <= 2 * MAX_MONEY = 4200000000000000`. On success, steps `6` and `7` guarantee `0 <= total_output_amount <= S <= MAX_MONEY`, so `fee` is in `[0, MAX_MONEY]`.

### SpendUndo and UNDO-U1

`undo` is an internal pure function with no second wire command in `UTXO-001`. It is defined only on a matching successful transition pair `(result_view, undo_view)` produced from a status-0 decision, where for every `i` in `{0, 1}` if `undo_view[i].presence = 1` then `result_view[i] = EMPTY_SLOT`.

For each `i` in `{0, 1}`, `restored[i] = undo_view[i]` when `undo_view[i].presence = 1`, else `restored[i] = result_view[i]`.

Inverse law. For every well-formed 44-byte input whose parent view is `parent` and whose `decide` output decodes to `(0, result_view, undo_view, fee)`, `undo(result_view, undo_view) = parent`. The implementation proof of obligation `U1` must consume the encoded result and undo state internally and cannot rely on the conformance runner.

## Ordering, linearization, and observation equivalence

`UTXO-001` is strictly sequential and deterministic with no nondeterminism. Its sole linearization point is completion of the atomic 65-byte write to standard output followed by process exit `0`.

Two candidate implementations are observationally equivalent on `UTXO-001` iff for every finite input file without host I/O error they emit identical 65-byte stdout payloads, exit with status `0`, leave the isolated working directory unchanged, and satisfy internal `undo` inversion on every status-0 output. Standard error diagnostics are non-normative and excluded from equivalence.

## Progress, trust assumptions, and failure effects

Progress and trust assumptions are cataloged in `spec/assumptions.csv` (`ASM-U1-01` through `ASM-U1-07`). Error classes (`reject`, `defer`, `absent`, `unavailable`, `unsupported`, `stale`) and failure effects are cataloged in `spec/errors.csv`.

1. Rule rejections (`status 1` through `7`) are normal deterministic completions that emit 65 canonical bytes on stdout and exit `0`.
2. Host I/O errors in the trusted stream shim (`ERR-IO-FAIL`) are `unavailable` failures that emit no canonical verdict, write optional diagnostics to stderr, and exit nonzero.
3. Unknown contract versions, unknown schema versions, or mismatched fixture digests (`ERR-RUNNER-DISPATCH`) fail in the runner before candidate dispatch.

## Out-of-domain behavior

Every behavior excluded from `UTXO-001` has an explicit owner, rationale, and safe boundary rule below.

| Excluded behavior | Owner | Rationale | Boundary handling in UTXO-001 |
|---|---|---|---|
| Transaction wire decoding | transaction validation (M0b) | Replaced by fixed 44-byte `FMT-U1` projection | Any non-`FMT-U1` frame fails with `ERR-U1-01` |
| Script execution and validation | Script (M0b) | Every live coin has fixed unexecuted `0x51` | Not executed in `UTXO-001` |
| Locktime and sequence checks | transaction validation (M0b) | Spend phase projection omits timing fields | Fixed `nLockTime = 0` and final sequence in Core translation only |
| Duplicate transaction IDs | UTXO view (M0b) | Projection has two fixed distinct outpoints | Key repetition within request fails with `ERR-U1-02` |
| Inserting new outputs | UTXO view (M0b) | Spend phase only with aggregate output total | Projected post-spend view omits new outputs |
| Block rewards and subsidy | block validation (M0b) | Single-transaction debit projection only | Coinbase flag is pre-populated in synthetic slots |
| Genesis reward and unspendables | UTXO view (M0b) | Excluded by `COIN-VIEW` full-chain rules | Not modeled in two-slot projection |
| Host storage writes | storage (M0b) | Pure functional slice with stdout-only effect | Forbidden by `H1` and checked by isolated empty directory |
| Branch choice and reorgs | chainstate (M0b) | Single-step stateless decision | `stale` and `defer` classes inactive in `UTXO-001` |
| Crash recovery and durability | storage (M0b) | No persistent state or host writes | External idempotent rerun only |
| Concurrency and event tapes | chainstate (M0b) | `UTXO-001` has zero nondeterminism | Deterministic stdin-to-stdout contract only |

## Reference scope

The pin register hashes each complete upstream file and the raw annotated tag object payload. Checked source locations establish applicability only. Full production rules remain pending M0b.
