# TASK-SCR-FLAGS

Normative rule-level function `SCR-FLAGS` v1 projecting consensus block script flags for mainnet and default regtest.

## Metadata

- **Task and Format** `TASK-SCR-FLAGS`, embedded `FMT-SCR-FLAGS`, rule `SCR-FLAGS` v1
- **Evidence and Status** `EV-SCR-FLAGS` (companion to `EV-SCR-16`), consensus M2 native, Deployed
- **Ownership** Consensus validation.
- **Inputs and Dependencies** Version, network, height, raw 32-byte block hash. No dependencies. Bit 0 (`P2SH`) feeds `TASK-SCR-16`.
- **Pinned Sources** `C` Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, `B` `bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc`
- **Core Locations** `C/src/validation.cpp#L2247-L2286`, `C/src/kernel/chainparams.cpp#L84-L95`, `C/src/kernel/chainparams.cpp#L567-L575`

## Embedded Format FMT-SCR-FLAGS

Contract v1 test-only deterministic frame with little-endian fixed-width integers and raw hash bytes. Exact input length is 38 bytes with no trailing bytes.

| Offset | Width | Field | Domain |
| --- | --- | --- | --- |
| 0 | 1 | `version` | `0x01` |
| 1 | 1 | `network` | `0x00` mainnet or `0x01` default regtest |
| 2 | 4 | `height` | `u32` LE in `1..2147483647` |
| 6 | 32 | `block_hash` | Raw SHA256d wire bytes |

Output tags are hex. Malformed input returns `01`. Success returns `00` plus one `u8` custom mask byte.

| Bit | Value | Flag |
| --- | --- | --- |
| 0 (LSB) | `0x01` | `P2SH` |
| 1 | `0x02` | `WITNESS` |
| 2 | `0x04` | `TAPROOT` |
| 3 | `0x08` | `DERSIG` |
| 4 | `0x10` | `CLTV` |
| 5 | `0x20` | `CSV` |
| 6 | `0x40` | `NULLDUMMY` |
| 7 (MSB) | `0x80` | Always zero |

## Normative Clauses

- `R-SCR-FLAGS-01` Return `01` if length is not 38, `version` is not `0x01`, `network` is not `0x00` or `0x01`, or `height` is outside `1..2147483647`.
- `R-SCR-FLAGS-02` Start with `mask = 0x07` (`P2SH`, `WITNESS`, `TAPROOT`) per `C/src/validation.cpp#L2259-L2259`.
- `R-SCR-FLAGS-03` On mainnet, check `block_hash` strictly by raw 32-byte value and never by `height`, replacing `mask` before deployments per `C/src/validation.cpp#L2260-L2263`.
- `R-SCR-FLAGS-04` On mainnet, raw `block_hash` `229c4fac88bab194eb08f1a528cc308ded2397f4f4eb6e75dc02000000000000` (display `00000000000002dc756eebf4f49723ed8d30cc28a5f108eb94b1ba88ac4f9c22`, F16) sets `mask = 0x00` per `C/src/kernel/chainparams.cpp#L85-L86`.
- `R-SCR-FLAGS-05` On mainnet, raw `block_hash` `ad95e3a15ee5ffd585c5e81d44b56a981e842d5bc3140f000000000000000000` (display `0000000000000000000f14c35b2d841e986ab5441de8c585d5ffe55ea1e395ad`, Taproot exception) sets `mask = 0x03` per `C/src/kernel/chainparams.cpp#L87-L88`.
- `R-SCR-FLAGS-06` On default regtest, perform no hash substitution.
- `R-SCR-FLAGS-07` After any substitution, on mainnet OR `0x08` at `height >= 363725`, `0x10` at `388381`, `0x20` at `419328`, and `0x40` at `481824` per `C/src/validation.cpp#L2266-L2283` and `C/src/kernel/chainparams.cpp#L91-L94`.
- `R-SCR-FLAGS-08` After any substitution, on default regtest OR `0x08`, `0x10`, `0x20` at `height >= 1` and `0x40` at `height >= 0` per `C/src/kernel/chainparams.cpp#L570-L573`.
- `R-SCR-FLAGS-09` Maintain `mask & 0x80 == 0` and return `00` followed by `mask`.

## State, Invariants, and Failures

Pure function with no host calls or state changes. Local dispatch failure `01` covers envelope, length, and domain errors. Consensus failure `02` and operational failures `03` (missing context) and `04` (future time) never occur.

## Applicability, Context, and Exclusions

Applies only to mainnet and default regtest with no overrides. This custom `u8` mask is distinct from Core numeric script-flag enum values, BIP9 versionbits status, and relay policy flags. A valid mask does not prove historical block existence, height-to-hash binding, or block validity. Excludes genesis height 0, testnet, signet, and overridden regtest.

## Field-Annotated Examples

- Positive `[01][00][height u32 LE][32-byte raw hash]` yields `[00][mask]` after default, optional hash substitution, then height deployments.
- Negative `[01][00][00000000][32-byte raw hash]` yields `[01]` because height 0 is outside `1..2147483647`.

## Proof Obligations

Verify both mainnet exception hashes against sibling non-exception hashes, substitution-before-deployment precedence, raw-versus-display byte order, boundary heights minus one and exact, and default regtest output.

The mask uses local wire bits. Derive deployment thresholds via `C/src/deploymentstatus.h#L27-L31`. These flags do not depend on the BIP9 reporting state. Bind height and hash to the same verified candidate.
