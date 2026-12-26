# TASK-TX-68 RelativeLocks (BIP68)

## Identity and Ownership

- Task `TASK-TX-68`, rule `TX-68` (`RelativeLocks`, `T1`), format `FMT-TX-68`, evidence `EV-TX-68`.
- Consensus rule, `Specification` and `Deployed`, `M1b subset / M2 native`, flag source TASK-SCR-FLAGS.
- Spec `B/bip-0068.mediawiki` at `bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc`.
- Core `C` at Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
- Locations `C/src/consensus/tx_verify.cpp#L39-L110`, `C/src/primitives/transaction.h#L93-L114`, `C/src/primitives/transaction.h#L291-L294`, `C/src/kernel/chainparams.cpp#L93-L93`, `C/src/kernel/chainparams.cpp#L572-L572`, `C/src/validation.cpp#L2478-L2478`.
- Owner — consensus validation.

## Activation Context

`LOCKTIME_VERIFY_SEQUENCE` activates at height `419328` on mainnet (`network=0`) and `1` on default regtest (`network=1`) without overrides. Enforcement requires `H >= activation` and unsigned `version >= 2`.

## Format FMT-TX-68

Deterministic v1 test frame, little-endian fixed-width integers, raw hash bytes (none in this frame), exact length `18 + 12 * n` bytes, no trailing bytes.

1. `u8 contract_version` (`1`).
2. `u8 network` (`0` mainnet or `1` default regtest).
3. `u32 H` candidate height (`1..2147418112`).
4. `u32 parentMTP` parent block median time past.
5. `u32 version` unsigned transaction version.
6. `u32 n` input count (`1..24390`).
7. `n` tuples `(u32 sequence, u32 coinHeight, u32 coinPrevMTP)` with `coinHeight` in `1..H` and `coinPrevMTP` from candidate-branch ancestor `max(coinHeight - 1, 0)`.

Output is one hex tag byte with empty payload.

- `00` consensus pass (locks met, pre-activation, or `version < 2`).
- `01` local dispatch or domain failure (envelope, length, count, `coinHeight`, or safe-stop `H`).
- `02` consensus failure (relative lock unmet).
- `03` operational missing context (reserved, unused).
- `04` operational future time (reserved, unused).

## Normative Clauses and Precedence

- R-TX-68-01 Return `01` if length `< 18`, `contract_version != 1`, `network` not in `{0, 1}`, `H` outside `1..2147418112`, `n` outside `1..24390`, length `!= 18 + 12 * n`, or any `coinHeight` outside `1..H`.
- R-TX-68-02 Classify `H > 2147418112` as a safe stop returning `01` to avoid signed 32-bit height overflow in Core.
- R-TX-68-03 Complete R-TX-68-01 before activation, version, or disable-bit short-circuits.
- R-TX-68-04 Set `activation = 419328` (`network=0`) or `1` (`network=1`) and return `00` when `H < activation`.
- R-TX-68-05 Return `00` when unsigned `version < 2`.
- R-TX-68-06 Initialize signed 64-bit `minHeight = -1` and `minTime = -1`.
- R-TX-68-07 Skip any tuple where `(sequence & 0x80000000) != 0`.
- R-TX-68-08 If `(sequence & 0x00400000) != 0`, set `minTime = max(minTime, i64(coinPrevMTP) + (i64(sequence & 0x0000ffff) << 9) - 1)`.
- R-TX-68-09 Else set `minHeight = max(minHeight, i64(coinHeight) + i64(sequence & 0x0000ffff) - 1)`.
- R-TX-68-10 Return `02` if `minHeight >= i64(H)` or `minTime >= i64(parentMTP)`, else `00`.

## State, Invariants, and Failure Effects

Pure rule with no host calls, state writes, or side effects beyond returning one hex tag. Core's in-place `prevHeights` zeroing on disabled inputs is excluded. Consensus (`02`), operational (`03`, `04`), and local dispatch (`01`) failures remain separate. Unassigned sequence bits (`16..21`, `23..30`) are ignored. Passing `00` proves only BIP68 satisfaction for projected inputs and never full transaction or historical block validity.

## Applicability and Exclusions

Applies to non-coinbase transactions on mainnet and default regtest across all script types. Excludes coinbase transactions, `H == 0` and `H > 2147418112`, regtest overrides, MTP calculation, UTXO lookup, mempool policy, `nLockTime`, and `OP_CHECKSEQUENCEVERIFY`.

## Field Annotation Examples

- Positive (elapsed) — `contract_version=1`, `network=0`, `H=419328`, `parentMTP=1467000000`, `version=2`, `n=1`, `(sequence=0x0000000a, coinHeight=419318, coinPrevMTP=1466990000)` gives `minHeight=419327 < 419328` (`00`).
- Negative (one unit early) — same fields with `coinHeight=419319` gives `minHeight=419328 >= 419328` (`02`).

## Proof Obligations

- Domain checks precede activation, version, and disable-bit checks and classify `H > 2147418112` as `01`.
- Height and 512-second time boundaries separate elapsed from one unit early, including zero locks, `coinHeight == H`, and branch-specific `coinPrevMTP` for `coinHeight == 1` (ancestor `0`).
- Unsigned `version >= 2` (including `>= 0x80000000`) matches `C/src/consensus/tx_verify.cpp#L51-L57`.
