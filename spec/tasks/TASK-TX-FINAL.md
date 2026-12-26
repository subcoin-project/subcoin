# TASK-TX-FINAL FinalTransaction (v1)

Normative language-independent rule-level projection of transaction finality for a context-free sane nonempty transaction. Pure and deterministic with no host calls, persistent state, or side effects.

## Metadata

- **Task and Format** — `TASK-TX-FINAL` (`FinalTransaction`), `FMT-TX-FINAL` (Contract v1 test-only deterministic frame), Consensus (`M1b` subset / `M2` native)
- **Ownership** — Transaction validation owns `FMT-TX-FINAL`.
- **Spec and Status** — No complete BIP used. Authoritative rule is Core `IsFinalTx`.
- **Core References** — `C/src/consensus/tx_verify.cpp#L17-L37`, `C/src/script/script.h#L47-L47`, `C/src/validation.cpp#L4176-L4181` at Bitcoin Core v31.0 (`C` = `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- **Applicability and Activation** — Mainnet (`0`) and default regtest (`1`) at all valid heights with `cutoff` selected separately by `TASK-TX-113`.
- **Dependencies** — External `H`, `cutoff` (from `TASK-TX-113`), `LOCKTIME_THRESHOLD = 500000000`, `SEQUENCE_FINAL = 0xffffffff`.
- **Evidence** — `EV-TX-FINAL` (see also `C/test/functional/feature_block.py#L891-L913`)

## FMT-TX-FINAL Wire Frame

All integers are little-endian fixed-width unsigned values. Exact input length is `18 + 4 * count` bytes (`22..400018`) with no trailing bytes.

| Offset | Bytes | Field | Valid Domain |
| --- | --- | --- | --- |
| `0` | `1` | `version` (`u8`) | `1` |
| `1` | `1` | `network` (`u8`) | `0` mainnet or `1` default regtest |
| `2` | `4` | `H` (`u32`) | `1..2147483647` |
| `6` | `4` | `cutoff` (`u32`) | `0..4294967295` |
| `10` | `4` | `nLockTime` (`u32`) | `0..4294967295` |
| `14` | `4` | `count` (`u32`) | `1..100000` |
| `18` | `4 * count` | `sequence[]` (`u32[count]`) | `0..4294967295` per entry |

Outputs use single-byte hex status tags with no payload.
- `00` when the projected transaction is final.
- `01` on local dispatch or frame failure.
- `02` on consensus finality failure (`bad-txns-nonfinal`).

## Normative Clauses and Precedence

- `R-TX-FINAL-01` Validate length `>= 18`, `version = 1`, `network` in `{0, 1}`, `H` in `1..2147483647`, `count` in `1..100000`, and exact length `18 + 4 * count`, returning `01` on failure before any consensus check.
- `R-TX-FINAL-02` If `nLockTime = 0`, return `00` regardless of `H`, `cutoff`, or `sequence[]`.
- `R-TX-FINAL-03` If `0 < nLockTime < 500000000`, return `00` when `nLockTime < H` in exact integer arithmetic.
- `R-TX-FINAL-04` If `nLockTime >= 500000000`, return `00` when `nLockTime < cutoff` in exact integer arithmetic.
- `R-TX-FINAL-05` If none of `R-TX-FINAL-02` through `R-TX-FINAL-04` returns `00`, return `00` when every `sequence[i] = 0xffffffff` (`SEQUENCE_FINAL`), else return `02`.
- `R-TX-FINAL-06` Never emit `03` or `04`, mutate state, invoke host calls, or re-derive `cutoff` from `network`.

## Boundaries, BIP113, and Historical Exception

- Strict threshold splits `499999999` (height lock `< H`) from `500000000` (`LOCKTIME_THRESHOLD`, time lock `< cutoff`).
- Equality (`nLockTime = H` or `nLockTime = cutoff`) is non-final (`02`) unless every `sequence[i] = 0xffffffff`.
- BIP113 alters only upstream `cutoff` selection in `TASK-TX-113` (`blockTime` vs `parentMTP`) and leaves `IsFinalTx` unchanged.
- The final-sequence rule lets all-final sequences (`0xffffffff`) bypass any unsatisfied `nLockTime`, including `0xffffffff` (see `C/src/script/interpreter.cpp#L1775-L1776` for the separate locktime opcode rule).
- Local dispatch failure (`01`) is separate from consensus rejection (`02`). Operational (`03`) and future-time (`04`) errors are not produced here.

## Field-Annotated Examples

- Positive zero lock (`nLockTime = 0`, `H = 1`, `cutoff = 0`, `sequence = [0]`) returns `00`.
- Positive time lock (`nLockTime = 500000000`, `cutoff = 500000001`, `sequence = [0]`) returns `00`.
- Positive all-final bypass (`nLockTime = H`, `sequence = [0xffffffff, 0xffffffff]`) returns `00`.
- Negative equality nonfinal (`nLockTime = 500000000`, `cutoff = 500000000`, `sequence = [0xffffffff, 0xfffffffe]`) returns `02`.
- Negative frame bound (`count = 0`, `count = 100001`, or trailing byte) returns `01`.

## Proof Obligations and Projection Limits

- Obligations `T1` and `H1` require proving zero-lock bypass, threshold split at `500000000`, strict `<` non-final equality, all-final bypass, and `01` precedence.
- Local projection limits reject `count = 0` (`01`, unlike Core's vacuous `true` on empty `vin` caught earlier), cap `count` at `100000` (frame cap, not consensus limit), and narrow `cutoff` to `u32` (Core uses `int64_t`).
- Exclusions cover `TASK-TX-113` derivation, BIP65, BIP68, BIP112, mempool policy, serialization, coinbase rules, UTXO checks, and scripts.
- Returning `00` proves only `IsFinalTx` on this projection and does not imply full historical transaction or block validity.
