# TASK-BLK-42 Block Subsidy

- **Task ID** `TASK-BLK-42` (`v1`, embedded format `FMT-BLK-42`)
- **Owner** block validation (`consensus`, `M1b subset / M2 native`, `Subsidy`)
- **Evidence ID** `EV-BLK-42`
- **Dependencies** None at runtime (pure rule-level function)
- **Status** `Deployed`
- **Core Pin** `C` at Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (authoritative)
- **BIP Pin** `B` at `79c931ea252c154f3afee2e2ca2c174f329e97cc` (`B/bip-0042.mediawiki`, Details)
- **Core Locations** `C/src/validation.cpp#L1836-L1847`, `C/src/validation.cpp#L2607-L2611`, `C/src/kernel/chainparams.cpp#L84-L93`, `C/src/kernel/chainparams.cpp#L567-L573`

## Applicability and Deployment Context

This normative language-independent function computes only `GetBlockSubsidy` in satoshis on `mainnet` (`network = 0`, `nSubsidyHalvingInterval = 210000`) and default `regtest` (`network = 1`, `nSubsidyHalvingInterval = 150`) with no parameter overrides. `C` is authoritative for applied behavior. BIP-42 applies unconditionally across all heights so `halvings >= 64` returns `0` instead of an undefined shift. A `00` output certifies only this subsidy value and never implies full block, coinbase, or historical validity.

## Format FMT-BLK-42

Test-only deterministic v1 frame using little-endian fixed-width integers with no trailing bytes.

| Offset | Size | Field | Domain |
| --- | --- | --- | --- |
| `0` | `1` | `version` (`u8`) | Must equal `01` |
| `1` | `1` | `network` (`u8`) | `00` (`mainnet`) or `01` (default `regtest`) |
| `2` | `4` | `height` (`u32` LE) | `0..2147483647` (`0x00000000..0x7fffffff`) |

Input length must be exactly `6` bytes. Success returns `9` bytes, hex tag `00` followed by `subsidy` (`u64` LE) in satoshis. Invalid input returns only `1` byte `01`.

## Rules and Precedence

- **R-BLK-42-01** Check total length `== 6`, `version == 1`, `network in {0, 1}`, and `height <= 2147483647` first, returning only `01` on any failure.
- **R-BLK-42-02** Select `interval = 210000` for `network == 0` (`mainnet`) and `interval = 150` for `network == 1` (default `regtest`).
- **R-BLK-42-03** Compute `halvings = floor(height / interval)` using exact integer division.
- **R-BLK-42-04** If `halvings >= 64`, set `subsidy = 0` directly without executing a right shift.
- **R-BLK-42-05** If `0 <= halvings <= 63`, compute `subsidy = 5000000000 >> halvings` (`50 * COIN` satoshis, `COIN = 100000000` in `C/src/consensus/amount.h#L15-L15`).
- **R-BLK-42-06** Return hex tag `00` followed by `subsidy` as 8 little-endian bytes (`u64` LE).

## Claim Cap and Genesis Coin Separation

`GetBlockSubsidy` computes only the newly minted subsidy portion of the block reward ceiling. Core enforces the payout cap separately as `coinbase_value_out <= fees + subsidy` (`bad-cb-amount` at `C/src/validation.cpp#L2607-L2611`), permitting miners to claim less than the cap. For `height = 0`, `GetBlockSubsidy` returns `5000000000` satoshis, yet the genesis coinbase output is excluded from the UTXO set and cannot be spent (genesis exclusion in `C/src/validation.cpp#L2334-L2341`).

## Invariants, Failure Separation, and Exclusions

Pure deterministic function with no host calls, state reads, or side effects. Local dispatch failure (`01`) covers bad version, bad network, wrong byte length, trailing bytes, or `height > 2147483647`. Consensus failure (`02`), missing context (`03`), and future time (`04`) are never emitted because subsidy calculation is total and self-contained on its valid domain.

Exclusions cover transaction fee sums, `bad-cb-amount` checking, excess-satoshi rejection, coinbase maturity, genesis spendability, and custom halving intervals.

## Field Examples

- Valid genesis-height frame uses `version=01`, `network=00`, and `height=00000000` (`0`), returning `00` plus an 8-byte LE `subsidy`.
- Valid shift-64 boundary on `regtest` uses `version=01`, `network=01`, and `height=80250000` (`9600`, `halvings=64`), hitting the zero guard and returning `00` plus 8 zero bytes.
- Negative dispatch frame uses `height=00000080` (`2147483648`), `network=02`, or a 7-byte input with a trailing byte, returning only `01`.

## Proof Obligations

Verify `01` rejection at every framing and domain bound, exact halving steps at `interval - 1` versus `interval` on both networks (`209999/210000` and `149/150`), non-zero to zero transition at `halvings = 32` (`1` satoshi) versus `33` (`0`), defined zero at shifts `63` (`13230000` / `9450`) and `64` (`13440000` / `9600`) without shift overflow or wraparound, `height = 2147483647`, and cross-platform determinism.
