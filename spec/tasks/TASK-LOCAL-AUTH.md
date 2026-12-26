# TASK-LOCAL-AUTH v1

Pure language-independent rule function for Subcoin single-writer replay-safe authorization, not production Rust or a Bitcoin message.

## Metadata

- **Task** `TASK-LOCAL-AUTH` v1 with embedded `FMT-LOCAL-AUTH`
- **Class** Subcoin guarantee, Authorize stage, `M1b–M3`
- **Status** `proposed`, no Bitcoin Core permit equivalent
- **Spec** `spec/protocol.md`
- **Owner** Chainstate. Storage rechecks authorization before writing.
- **Dependencies** None in seed consensus table, upstream selection and storage recheck
- **Evidence** `EV-LOCAL-AUTH`
- **Proof obligations** `C1`, `F1` (`C2` at storage commit and recovery boundary)
- **Applicability** `mainnet` and default `regtest`, no overrides
- **Activation** Always active local invariant, no BIP, bound to `RulesId` and deployment context
- **Core pin** `C` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`
- **Core location** `C/src/validation.cpp#L3145-L3171`, `C/src/validation.cpp#L3222-L3239` (lock-based selection and activation, no permit model)
- Core chooses work candidates at `C/src/validation.cpp#L3141-L3155`. Permits are local.

## Ownership, Boundaries, and Exclusions

`chainstate` owns selection, expected generation, admission freeze, permit issuance, and retry recovery. `storage` rechecks expected generation and before-images in its single-writer transaction and never selects a branch.

Exclusions cover consensus validation, chainwork, overlays, SQLite locks, and permit minting. Valid projection never implies full historical chain validity. Test-only summaries never create real authority.

## FMT-LOCAL-AUTH

Deterministic v1 test-only frame using little-endian fixed-width integers, exact length 23 bytes, no trailing bytes.

| Offset | Type | Field | Domain |
|---|---|---|---|
| 0 | `u8` | `version` | `1` |
| 1 | `u8` | `network` | `0` mainnet, `1` default regtest |
| 2..10 | `u64` LE | `currentGeneration` | `1` to `0xFFFFFFFFFFFFFFFF` |
| 10..18 | `u64` LE | `planGeneration` | `1` to `0xFFFFFFFFFFFFFFFF` |
| 18 | `u8` | `equalTip` | `0` or `1` |
| 19 | `u8` | `selectedStillBest` | `0` or `1` |
| 20 | `u8` | `sameContextAndAncestor` | `0` or `1` |
| 21 | `u8` | `pending` | `0` or `1` |
| 22 | `u8` | `correctBeforeImages` | `0` or `1` |

Output tags are hex. `00` returns 9 bytes (`00` plus `u64` LE `nextGeneration`). Failures return 1 byte. `04` (future time) is unused.

## Predicate, Precedence, and Failure Classes

Evaluate in strict order, stopping at first match.

1. Local dispatch `01` when length != 23, `version` != `1`, `network` not in `{0, 1}`, either generation is `0`, or any boolean not in `{0, 1}`.
2. Operational `03` (`busy`) when `pending` is `1`.
3. Authorization predicate `02` (`stale plan`) when `planGeneration` != `currentGeneration`, `equalTip` is `0`, `selectedStillBest` is `0`, or `sameContextAndAncestor` is `0`.
4. Operational `05` (`quarantine`) when `correctBeforeImages` is `0`.
5. Operational `06` (`stop`) when `currentGeneration` is `0xFFFFFFFFFFFFFFFF`.
6. Success `00` followed by `u64` LE `currentGeneration + 1`.

No consensus failures occur here because consensus runs upstream.

## Normative Clauses

- `R-LOCAL-AUTH-01` The function is pure with no host calls or state mutations.
- `R-LOCAL-AUTH-02` Malformed envelope, length, or field domain fails first with `01`.
- `R-LOCAL-AUTH-03` While `pending` is `1`, admission freeze returns `03` and queues competing admissions.
- `R-LOCAL-AUTH-04` Generation mismatch, unequal tip, lost leadership, or changed `RulesId`, deployment context, or ancestor fails with `02`.
- `R-LOCAL-AUTH-05` Stale plans fail with `02` even if an older tip hash recurs.
- `R-LOCAL-AUTH-06` Bad before-images return `05` to quarantine the transition without altering active state.
- `R-LOCAL-AUTH-07` Published catalog or state changes bump generation by 1 without wrapping while reservations never bump generation and `0xFFFFFFFFFFFFFFFF` stops with `06`.
- `R-LOCAL-AUTH-08` Only the serialized chainstate driver mints single-use private-field permits, and `storage` rechecks generation and before-images in its transaction.
- `R-LOCAL-AUTH-09` After crash or uncertain receipt, `Reconcile` resolves durable state before clearing `pending` so a matching terminal retry returns its saved outcome without new authorization. Only a fresh submission of the old plan fails with `02` after a generation change.
- `R-LOCAL-AUTH-10` Every failure preserves `currentGeneration`, emits no permit, and leaves active state unchanged.

## Field Annotations

- Positive `version=1`, `network=0`, `currentGeneration=1`, `planGeneration=1`, `equalTip=1`, `selectedStillBest=1`, `sameContextAndAncestor=1`, `pending=0`, `correctBeforeImages=1` returns `00` plus `nextGeneration=2`.
- Negative `currentGeneration=0` or `equalTip=2` returns `01` before policy checks.
- Negative `pending=1` with mismatched `planGeneration` returns `03` before `02`.
- Negative `pending=0`, mismatched `planGeneration`, `correctBeforeImages=0` returns `02` before `05`.
- Negative `pending=0`, matching plan, `correctBeforeImages=0`, `currentGeneration=0xFFFFFFFFFFFFFFFF` returns `05` before `06`.
