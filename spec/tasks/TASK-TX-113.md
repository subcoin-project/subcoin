# TASK-TX-113 LockCutoff (v1)

Normative language-independent rule-level function for BIP113 locktime cutoff selection. Pure and deterministic with no host calls, persistent state, or side effects.

## Metadata

- **Task and Format** — `TASK-TX-113` (`LockCutoff`), `FMT-TX-113` (Contract v1 test-only deterministic frame), Consensus (`M1b` subset / `M2` native)
- **Ownership** — Transaction validation owns `FMT-TX-113`.
- **Spec and Status** — `B/bip-0113.mediawiki` (Specification, Deployed). Use the pinned deployment heights below.
- **Core Reference** — `C/src/validation.cpp#L4165-L4174` at Bitcoin Core v31.0 (`C` = `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- **Applicability and Activation** — Mainnet (`0`, `CSVHeight = 419328`, block `000000000000000004a1b34462cb8aeebd5799177f7a29cf28f2d1961716b5b5`) and default regtest (`1`, `CSVHeight = 1`), no overrides (`C/src/kernel/chainparams.cpp#L93-L93`, `C/src/kernel/chainparams.cpp#L572-L572`, `C/src/deploymentstatus.h#L14-L18` and `C/src/consensus/params.h#L139-L149`)
- **Dependencies** — Caller-supplied `parentMTP` (upper median of the first min(H, 11) ancestors starting at the parent, as in TASK-HDR-TIME) when CSV active. Output feeds `TASK-TX-FINAL`.
- **Evidence** — `EV-TX-113` (see also `C/test/functional/feature_csv_activation.py#L10-L10`)

## FMT-TX-113 Wire Frame

All integers are little-endian fixed-width unsigned values. Exact input length is `15` bytes with no trailing bytes.

| Offset | Bytes | Field | Valid Domain |
| --- | --- | --- | --- |
| `0` | `1` | `version` (`u8`) | `1` |
| `1` | `1` | `network` (`u8`) | `0` mainnet or `1` default regtest |
| `2` | `4` | `H` (`u32`) | `1..2147483647` |
| `6` | `4` | `blockTime` (`u32`) | `0..4294967295` |
| `10` | `4` | `parentMTP` (`u32`) | `0..4294967295` if `hasMTP = 1`, else `0` |
| `14` | `1` | `hasMTP` (`u8`) | `0` absent or `1` present |

Outputs use hex status tags with no extra bytes.
- `00` + `u32` little-endian `cutoff` (`5` bytes total) on success.
- `01` (`1` byte) on local dispatch or frame failure.
- `03` (`1` byte) on missing required `parentMTP` context.

## Normative Clauses and Precedence

- `R-TX-113-01` Validate exact length `15`, `version = 1`, `network` in `{0, 1}`, `H` in `1..2147483647`, `hasMTP` in `{0, 1}`, and `hasMTP = 0` requires `parentMTP = 0`, returning `01` on failure before any other check.
- `R-TX-113-02` Set `csvHeight = 419328` for `network = 0` and `csvHeight = 1` for `network = 1` with no activation overrides.
- `R-TX-113-03` When `H < csvHeight`, return `00` plus `u32` `blockTime`, ignoring `parentMTP` for either `hasMTP` value.
- `R-TX-113-04` When `H >= csvHeight` and `hasMTP = 0`, return `03`.
- `R-TX-113-05` When `H >= csvHeight` and `hasMTP = 1`, return `00` plus `u32` `parentMTP`.
- `R-TX-113-06` Never emit `02` or `04`, mutate state, invoke host calls, or read wall-clock time.

## Boundaries and Failure Separation

- Mainnet transitions from `blockTime` at `H = 419327` to `parentMTP` at `H = 419328`.
- Default regtest sets `csvHeight = 1`, so all valid `H` are CSV-active and `H < csvHeight` is unreachable.
- Local dispatch failure (`01`) covers bad envelope, wrong length, trailing bytes, out-of-domain fields, or nonzero `parentMTP` when `hasMTP = 0`.
- Operational failure (`03`) covers omitted `parentMTP` at `H >= csvHeight`.
- Consensus rejections (`02`, `04`) are not produced here (`TASK-TX-FINAL` handles non-final transactions and header rules handle future timestamps).

## Field-Annotated Examples

- Positive pre-CSV (`network = 0`, `H = 419327`, `blockTime = T`, `parentMTP = 0`, `hasMTP = 0`) selects `blockTime` (`00` + `T`).
- Positive at-CSV (`network = 0`, `H = 419328`, `blockTime = T`, `parentMTP = M`, `hasMTP = 1`) selects `parentMTP` (`00` + `M`).
- Negative missing context (`network = 1`, `H = 1`, `blockTime = T`, `parentMTP = 0`, `hasMTP = 0`) fails with `03`.
- Negative frame invariant (`network = 0`, `H = 419328`, `blockTime = T`, `parentMTP = 1`, `hasMTP = 0`) fails with `01`, preceding `03`.

## Proof Obligations and Exclusions

- Obligations `H1` and `T1` require proving `CSV-before` / `CSV-at` parity, totality over `FMT-TX-113`, determinism, and strict `01`-before-`03` precedence.
- Exclusions cover ancestor median computation, timestamp monotonicity, future-time checks, `H = 0` genesis, BIP68, BIP112, and non-default regtest overrides.
- Returning `00` proves only cutoff selection on this projection and does not imply full historical block or chain validity.
