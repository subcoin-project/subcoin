# TASK-LOCAL-REC v1

- Task ID — `TASK-LOCAL-REC` v1 (`LOCAL-REC`), format `FMT-LOCAL-REC`, evidence `EV-LOCAL-REC`, status `proposed`
- Category — Subcoin local guarantee (Bitcoin Core analogies only)
- Owner — chainstate authorizes operations. Storage persists and checks identities. The host fences uncertain writes.
- Applicability — `M1b–M3`, `mainnet` (`00`) and `default regtest` (`01`), no overrides
- Activation — Local restart and reconciliation guarantee `M1b–M3`, independent of consensus softforks, bound to verified network, schema, ancestry, undo, and manifest at open
- Dependencies — None in seed. Reconciles interrupted cuts from `TASK-LOCAL-PUB`
- Proof obligations — `C2`, `C1` (host recovery also under `Q1`, `N1`, `X1`)
- Core analogy — `C/src/validation.cpp#L4805-L4828` (`ReplayBlocks` paired with `C/src/txdb.cpp#L100-L157`), `C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (feature_reindex.py is a historical comparison only)

## Scope and Exclusions

`TASK-LOCAL-REC` is a pure, deterministic, language-independent function projecting one local crash-recovery and operation-reconciliation decision with no host calls and no external changes. Exclusions cover consensus validation, full Bitcoin messages, production Rust, SDK, TBV, guests, and Rattle. Tests are projections only and never imply full historical validity or replace physical storage checks. Core `C/src/validation.cpp#L4805-L4828` replays interrupted block flushes from `DB_HEAD_BLOCKS`. Subcoin reconciles atomic SQLite `meta`, `pending`, and retained `outcomes` records across every cut point.

## Embedded Format FMT-LOCAL-REC

Contract v1 uses little-endian fixed-width integers, raw hash bytes where applicable, no trailing bytes, and hex tags. Input is 7 bytes.

- Byte 0 (`u8`) `version` — `01`
- Byte 1 (`u8`) `network` — `00` mainnet or `01` default regtest
- Byte 2 (`u8`) `integrityOk` — `00` false or `01` true
- Byte 3 (`u8`) `category` — `00` new, `01` retired or past unknown, `02` pending, `03` committed matching ID
- Byte 4 (`u8`) `sameDigest` — `00` false or `01` true
- Byte 5 (`u8`) `sameBase` — `00` false or `01` true
- Byte 6 (`u8`) `reconstructible` — `00` false or `01` true

Output is `01` (invalid frame), `05` (unavailable on integrity failure), `02` (stale retired or unknown past ID), `06` (digest conflict on pending or committed record), or `00` plus one action byte (`00` fresh, `01` replay recorded result even if active moved, `02` revalidate for resume, `03` require durable cancellation). Reserved Contract v1 codes `03` and `04` never emit here.

## Precedence, Predicate, and Decision Rules

Precedence 1 checks exact 7-byte length, `version == 01`, `network` in `{00, 01}`, `category` in `{00..03}`, and booleans in `{00, 01}`, returning `01` otherwise. Precedence 2 requires `integrityOk == 01`, returning `05` unavailable otherwise regardless of later fields. Precedence 3 resolves `category == 00` as `00 00` fresh, `category == 01` as `02` stale, and `category` in `{02, 03}` with `sameDigest == 00` as `06` conflict. Precedence 4 resolves matching-digest records as below.

- `category 03`, `sameDigest 01` -> `00 01` replay recorded generation-labelled result regardless of `sameBase` or `reconstructible`
- `category 02`, `sameDigest 01`, `sameBase 01`, `reconstructible 01` -> `00 02` revalidate for resume
- `category 02`, `sameDigest 01`, (`sameBase 00` or `reconstructible 00`) -> `00 03` require durable cancellation

## Ownership, Timeout, Retention, and Failures

Storage owns `resolve`, durable `meta`, `pending`, and `outcomes` tables, and restart integrity checks. Chainstate owns the recovery transition and rejects stale receipts or old boot incarnations. Node driver enforces shutdown and writer fencing.

On uncertain completion, stop admission, fence new mutations and new snapshots, request SQLite interruption via a safe handle, cancel queued jobs, and join every worker before closing connections. Never assume interruption succeeded or close live worker file descriptors. If any worker cannot join within 5 seconds, terminate the node process. The supervisor must observe process death and re-acquire the exclusive directory lock before reopening. If ownership or media recovery remains uncertain, stay offline and expose `05` unavailable, never opening a blank state over a corrupt database.

On restart verify network, schema, active ancestry, retained undo (at least 288 recent complete blocks and undo in `M3` before advertising limited service, local service precondition), and manifest consistency. Failed release of any of the 32 query leases or 2 validation handles blocks pruning and new work pending recovery. `outcomes` retains at least 4,096 terminal operations plus pending reconciliation and a persisted retirement watermark so committed IDs replay idempotently (`00 01`) while retired IDs return `02` stale. Local dispatch (`01`), operational integrity (`05`), local reconciliation (`02`, `06`), and consensus failures (none emitted) stay separate.

## Normative Clauses

- `R-LOCAL-REC-01` Return `01` on invalid version, network, length, trailing bytes, or field domain.
- `R-LOCAL-REC-02` Return `05` unavailable whenever `integrityOk` is `00`, taking precedence over all category checks.
- `R-LOCAL-REC-03` Return `00 00` fresh for `category 00` and `02` stale for `category 01` when `integrityOk` is `01`.
- `R-LOCAL-REC-04` Return `06` conflict whenever `category` is `02` or `03` and `sameDigest` is `00`.
- `R-LOCAL-REC-05` Return `00 01` replay for committed matching digest even when active tip or base moved.
- `R-LOCAL-REC-06` Return `00 02` revalidate for resume for pending matching digest only when `sameBase` and `reconstructible` are both `01`.
- `R-LOCAL-REC-07` Return `00 03` durable cancellation for pending matching digest when `sameBase` or `reconstructible` is `00`.
- `R-LOCAL-REC-08` Separate local dispatch (`01`), operational integrity (`05`), local reconciliation (`02`, `06`), and consensus failures.

## Annotated Field Examples

- Positive replay (`01 00 01 03 01 00 00`, integrity ok, committed, same digest, moved base) -> `00 01`.
- Positive resume (`01 01 01 02 01 01 01`, regtest, integrity ok, pending, same digest and base, reconstructible) -> `00 02`.
- Positive cancel (`01 00 01 02 01 00 01`, integrity ok, pending, same digest, base changed) -> `00 03`.
- Negative integrity (`01 00 00 03 01 01 01`, integrity failed overrides committed) -> `05`.
- Negative conflict (`01 00 01 02 00 01 01`, pending digest mismatch) -> `06`.
