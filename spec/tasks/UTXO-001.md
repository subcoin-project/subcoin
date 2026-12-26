# Task Specification UTXO-001 v1 Spend and Undo

## Identity and ownership

| Field | Value |
|---|---|
| Task ID | `UTXO-001` |
| Version | `1` |
| Status | Frozen neutral spec for M0a |
| Scope | `M1a` (full coverage through M4 pending M0b) |
| Logical owner | `coin-validator` |
| Primary rule | `U1-FRAME` |
| Partial dependency rules | `TX-BASE`, `TX-MAT`, `COIN-VIEW` |
| Task dependencies | None (`TASK-TX-BASE`, `TASK-TX-MAT`, `TASK-COIN-VIEW` are pending M0b) |
| Supported contexts | `mainnet`, `default regtest` |
| Byte schema | `FMT-U1` (`spec/formats/FMT-U1.md`) |
| Error catalog | `spec/errors.csv` |
| Obligations | `H1`, `T1`, `U1`, `X1` (`spec/obligations.csv`) |
| Expected evidence | `EV-U1-FRAME` |
| Trace | `spec/protocol.md`, `spec/observations.md`, `spec/rules.csv`, `spec/references/pins.csv` |

## Preconditions and bounds

1. Pure decision `decide` accepts any byte sequence `raw` of length `0` through `45` inclusive and returns exactly `65` bytes.
2. Under `BND-U1`, the trusted stream shim receives a finite binary input file on standard input (never an interactive stream) and reads to EOF or `45` bytes, whichever comes first, continuing across short reads.
3. Heights start at `0`. `MAX_MONEY = 2100000000000000` satoshis. `COINBASE_MATURITY = 100` blocks. Synthetic boundary states including height `0` are valid without historical reachability inference.
4. Internal function `undo` requires a valid `(result_view, undo_view)` pair produced by a status-0 `decide` transition where every slot present in `undo_view` is absent in `result_view`.

## State read and write sets

| Function | Read set | Write set | Persistent host writes |
|---|---|---|---|
| `decide` | Input prefix `raw[0..min(len, 45)]`, decoded request fields and parent view `(slot_0, slot_1)` | Canonical 65-byte output frame `(status, result_view, undo_view, fee)` | None |
| `undo` | Decoded `(result_view, undo_view)` from a matching status-0 output | Restored parent view `(slot_0, slot_1)` | None |

## Transition equations

### Decision DEC-U1

Let `L = len(raw)` with `0 <= L <= 45`. Evaluate predicates `1` through `7` over the entire request in strict order.

1. Malformed (`status 1`). Reject iff `L != 44`, or `version != 1`, or `input_count` not in `{1, 2}`, or `key_0` not in `{0, 1}`, or (`input_count = 1` and `key_1 != 0xff`), or (`input_count = 2` and `key_1` not in `{0, 1}`), or either starting slot in `parent` is invalid (absent slot has any non-zero byte, flag outside `{0, 1}`, present `amount > 2100000000000000`, or present `creation_height > spend_height`). Emit `0x01` followed by `64` zero bytes.
2. Repeated key (`status 2`). Reject iff `input_count = 2` and `key_0 = key_1`. Emit `(2, parent, EMPTY_VIEW, 0)`.
3. Output over monetary limit (`status 3`). Reject iff `total_output_amount > 2100000000000000`. Emit `(3, parent, EMPTY_VIEW, 0)`.
4. Absent requested slot (`status 4`). Let `keys = [key_0]` if `input_count = 1` else `[key_0, key_1]`. Reject iff there exists `k` in `keys` with `parent[k].presence = 0`. Emit `(4, parent, EMPTY_VIEW, 0)`.
5. Immature coinbase (`status 5`). Reject iff there exists `k` in `keys` with `parent[k].coinbase = 1` and `spend_height - parent[k].creation_height < 100`. Emit `(5, parent, EMPTY_VIEW, 0)`.
6. Input sum over monetary limit (`status 6`). Let `S = sum_{k in keys} parent[k].amount` in exact integer arithmetic. Reject iff `S > 2100000000000000`. Emit `(6, parent, EMPTY_VIEW, 0)`.
7. Insufficient inputs (`status 7`). Reject iff `total_output_amount > S`. Emit `(7, parent, EMPTY_VIEW, 0)`.
8. Success (`status 0`). Compute `fee = S - total_output_amount`. For `i` in `{0, 1}`, set `result_view[i] = EMPTY_SLOT` and `undo_view[i] = parent[i]` when `i` is in `keys`, else set `result_view[i] = parent[i]` and `undo_view[i] = EMPTY_SLOT`. Emit `(0, result_view, undo_view, fee)`.

### Arithmetic safety bounds

1. Subtraction `spend_height - parent[k].creation_height` at step `5` cannot underflow because step `1` enforces `creation_height <= spend_height` on all present slots and step `4` enforces `parent[k].presence = 1`.
2. Addition `S = sum_{k in keys} parent[k].amount` at step `6` sums at most `2` distinct present slots each `<= 2100000000000000`, so `0 <= S <= 4200000000000000 < 2^64 - 1`. Implementations must still prove exact mathematical equivalence without unchecked wrap.
3. Subtraction `fee = S - total_output_amount` at step `8` cannot underflow or exceed `2100000000000000` because steps `6` and `7` enforce `0 <= total_output_amount <= S <= 2100000000000000`.

### Internal undo UNDO-U1

Given `(result_view, undo_view)` from a status-0 transition, define `restored = undo(result_view, undo_view)` slot-by-slot for `i` in `{0, 1}`.

1. If `undo_view[i].presence = 1`, then `restored[i] = undo_view[i]`.
2. If `undo_view[i].presence = 0`, then `restored[i] = result_view[i]`.

`undo` is an internal function only and has no wire command in `UTXO-001`.

## Allowed effects in order and retry behavior

1. Read stdin into a 45-byte buffer until EOF or `45` bytes are read, looping across short reads.
2. Execute pure `decide` on the exact read prefix with zero side effects.
3. Write all `65` canonical bytes to stdout, looping across short writes.
4. Exit with code `0`.

If step `1` or step `3` encounters a host I/O error, emit optional diagnostics to stderr and exit nonzero without emitting a fabricated canonical frame. Retry behavior is external idempotent re-execution on the same immutable input file because `UTXO-001` performs zero persistent writes.

## Error precedence and mixed-error behavior

Precedence is strictly `1 > 2 > 3 > 4 > 5 > 6 > 7`. Every check ranges over the entire request before the next check runs.

| Precedence | Code | Error ID | Mixed-error rule |
|---|---|---|---|
| `1` | `1` | `ERR-U1-01` | Preempts all semantic errors including repeated keys and `output > MAX_MONEY` |
| `2` | `2` | `ERR-U1-02` | Preempts `output > MAX_MONEY`, absent slot, immature coinbase, input sum limit, and insufficient inputs |
| `3` | `3` | `ERR-U1-03` | Preempts absent slot, immature coinbase, input sum limit, and insufficient inputs |
| `4` | `4` | `ERR-U1-04` | Preempts immature coinbase on another key, input sum limit, and insufficient inputs |
| `5` | `5` | `ERR-U1-05` | Preempts input sum limit and insufficient inputs regardless of key spend order |
| `6` | `6` | `ERR-U1-06` | Preempts insufficient inputs |
| `7` | `7` | `ERR-U1-07` | Checked only when all prior checks pass |

## Invariants and proof obligations

`INV-U1` is decomposed into four obligations recorded in `spec/obligations.csv` under expected evidence `EV-U1-FRAME`.

1. `H1` proves totality of `decide` on `Bytes_{0..=45}`, exact `FMT-U1` decoder acceptance and encoding equivalence, at-most-45-byte inspection, prefix-projection preservation for all files `>= 45` bytes, and absence of any observable effect beyond the 65-byte response.
2. `T1` proves exact `DEC-U1` precedence, arithmetic safety, single consumption of named live coins, preservation of unrequested slots, exact value conservation `S = total_output_amount + fee`, and unchanged state on every failure.
3. `U1` proves disjointness of `result_view` and `undo_view` on status `0` and direct internal inversion `undo(result_view, undo_view) = parent` consuming the encoded result and undo bytes without relying on the runner.
4. `X1` requires refinement of the executable decision and a checked build correspondence. Test the trusted stream shim on split reads, extra bytes, premature EOF and write failure. Compare eligible cases per `spec/observations.md`. These tests leave the compiler and shim trusted.

Each candidate implementation must supply its own independent representation, refinement, termination, arithmetic, undo, and effect evidence. Neither proof success nor failure transfers across languages.

## Exclusions and pending artifacts

Excluded behaviors (transaction decoding, Script, locktime, duplicate txids, output insertion, block rewards, host writes, branch choice, crash recovery, concurrency) are owned by pending M0b tasks as listed in `spec/protocol.md`. Conformance fixture byte files, expected vector answers, and the hash-pinned manifest are in the separate conformance suite.
