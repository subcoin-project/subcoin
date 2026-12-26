# TASK-BLK-34 Coinbase Height Prefix

- **Task ID** `TASK-BLK-34` (`v1`, embedded format `FMT-BLK-34`)
- **Owner** block validation (`consensus`, `M1b subset / M2 native`, `CoinbaseHeight`)
- **Evidence ID** `EV-BLK-34`
- **Dependencies** None at runtime (pure rule-level function)
- **Status** `Deployed`
- **Core Pin** `C` at Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (authoritative)
- **BIP Pin** `B` at `79c931ea252c154f3afee2e2ca2c174f329e97cc` (`B/bip-0034.mediawiki`, Specification)
- **Core Locations** `C/src/validation.cpp#L4183-L4191`, `C/src/kernel/chainparams.cpp#L84-L93`, `C/src/kernel/chainparams.cpp#L567-L573`, `C/src/script/script.h#L346-L372`, `C/src/script/script.h#L433-L448`, `C/src/script/script.h#L467-L467`, `C/src/consensus/tx_check.cpp#L47-L51`

## Applicability and Deployment Context

This normative language-independent function checks only the BIP-34 coinbase `scriptSig` height prefix rule on `mainnet` (`network = 0`) and default `regtest` (`network = 1`) with no parameter overrides. `C` is authoritative for applied behavior. A `00` result certifies only this projected rule on the input frame and never implies full block, header, transaction, or historical validity.

On `mainnet`, `BIP34Height` is `227931` with `BIP34Hash` `000000000000024b89b42a942fe0d9fea3bb44ab7bd1b19115dd6a759c0808b8`. On default `regtest`, `BIP34Height` is `1` with an all-zero `BIP34Hash`. Core enforces the prefix when `DeploymentActiveAfter` for `DEPLOYMENT_HEIGHTINCB` is true (`C/src/deploymentstatus.h#L14-L18`), meaning `height >= BIP34Height`.

## Format FMT-BLK-34

Test-only deterministic v1 frame using little-endian fixed-width integers and raw bytes with no trailing bytes.

| Offset | Size | Field | Domain |
| --- | --- | --- | --- |
| `0` | `1` | `version` (`u8`) | Must equal `01` |
| `1` | `1` | `network` (`u8`) | `00` (`mainnet`) or `01` (default `regtest`) |
| `2` | `4` | `height` (`u32` LE) | `1..2147483647` (`0x00000001..0x7fffffff`) |
| `6` | `1` | `script_len` (`u8`) | `2..100` (`0x02..0x64`) |
| `7` | `script_len` | `script_sig` (raw) | Exact length `script_len`, total frame `7 + script_len` |

Output is a single hex tag byte (`00` pass, `01` invalid frame, or `02` `bad-cb-height`).

## Rules and Precedence

- **R-BLK-34-01** Check length `>= 7`, `version == 1`, `network in {0, 1}`, `1 <= height <= 2147483647`, `2 <= script_len <= 100`, and total length `== 7 + script_len` first, returning only `01` on any failure.
- **R-BLK-34-02** If `network == 0` and `height < 227931`, return `00` without inspecting `script_sig`.
- **R-BLK-34-03** When `height >= BIP34Height` (`227931` on `mainnet`, `1` on default `regtest`), derive `expect` as `CScript() << height`.
- **R-BLK-34-04** For `height` in `1..16`, `expect` is the single byte `0x50 + height` (`0x51..0x60`, `OP_1..OP_16`) with no length prefix, leaving at least one trailing byte because `script_len >= 2`.
- **R-BLK-34-05** For `height` in `17..2147483647`, serialize `height` as minimal little-endian unsigned bytes, append `0x00` if the last byte has bit `0x80` set, and prepend the 1-byte length (`0x01..0x04`).
- **R-BLK-34-06** Return `00` if `script_len >= len(expect)` and the first `len(expect)` bytes of `script_sig` equal `expect`, ignoring remaining bytes.
- **R-BLK-34-07** Otherwise return `02` (`bad-cb-height`), covering short `script_sig` (`2 <= script_len < len(expect)`), wrong heights, and non-minimal encodings such as `01 01` for height `1` or `OP_PUSHDATA1`.

## Invariants, Failure Separation, and Exclusions

Pure deterministic function with no host calls, state reads, or side effects. Local dispatch failure (`01`) covers envelope, length, trailing-byte, and domain errors including genesis height `0` and `script_len` outside `2..100` (separate `bad-cb-length` check in Core). Consensus failure (`02`) covers only `bad-cb-height`. Missing-context (`03`) and future-time (`04`) tags are never emitted.

Exclusions cover block header `nVersion >= 2` deployment (separate header rule, Core in `C/src/validation.cpp#L4145-L4150`), `BIP34Hash` matching, genesis validation, coinbase structure, and witness commitments.

## Field Examples

- Valid low-height frame on `regtest` uses `version=01`, `network=01`, `height=01000000` (`1`), `script_len=02`, and `script_sig` starting with `51` plus one byte, yielding `00`.
- Valid sign-bit boundary uses `height=80000000` (`128`), requiring prefix `02 80 00` (`len=02`, byte `80`, sign-bit pad `00`).
- Negative consensus frame uses `network=01`, `height=01000000` (`1`), `script_len=02`, and non-minimal `script_sig` `01 01`, yielding `02`.
- Negative dispatch frame uses `height=00000000` (`0`), `script_len=01`, or a trailing byte, yielding `01`.

## Proof Obligations

Verify `01` rejection at every framing and domain bound, mainnet activation at `227930` versus `227931`, regtest activation at `1`, `OP_1..OP_16` encoding at `1..16` with `script_len >= 2`, sign-bit boundaries at `127/128`, `32767/32768`, `8388607/8388608`, and `2147483647`, short valid-length `script_sig` returning `02`, non-minimal rejection, and trailing-byte acceptance.
