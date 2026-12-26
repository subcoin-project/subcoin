# TASK-SCR-16

Normative rule-level function `SCR-16` v1 testing BIP16 P2SH recognition and unlocking-script push-only gating.

## Metadata

- **Task and Format** `TASK-SCR-16`, embedded `FMT-SCR-16`, rule `SCR-16` v1 (P2SH, S1)
- **Evidence and Status** `EV-SCR-16`, consensus M2 native, Specification, Deployed
- **Ownership** Consensus validation.
- **Inputs and Dependencies** Version, network, `p2sh_enabled`, CompactSize locking and unlocking scripts. `TASK-SCR-FLAGS` bit 0 supplies `p2sh_enabled`.
- **Pinned Sources** `C` Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, `B` `B/bip-0016.mediawiki` at `79c931ea252c154f3afee2e2ca2c174f329e97cc`
- **Core Locations** `C/src/validation.cpp#L2247-L2286`, `C/src/script/script.cpp#L224-L231`, `C/src/script/script.cpp#L266-L281`, `C/src/script/script.cpp#L313-L363`, `C/src/script/interpreter.cpp#L2018-L2095`

## Embedded Format FMT-SCR-16

Contract v1 test-only deterministic frame with little-endian fixed-width integers and no trailing bytes.

| Order | Encoding | Field | Domain |
| --- | --- | --- | --- |
| 1 | `u8` | `version` | `0x01` |
| 2 | `u8` | `network` | `0x00` mainnet or `0x01` default regtest |
| 3 | `u8` | `p2sh_enabled` | `0x00` or `0x01` from `TASK-SCR-FLAGS` |
| 4 | CompactSize | `locking_len` | Canonical `0..10000` |
| 5 | Raw bytes | `locking_script` | Exact `locking_len` bytes |
| 6 | CompactSize | `unlocking_len` | Canonical `0..10000` |
| 7 | Raw bytes | `unlocking_script` | Exact `unlocking_len` bytes |

Canonical CompactSize allows `0x00..0xfc` for `0..252` and `0xfd` plus `u16` LE for `253..10000`. Prefixes `0xfe`, `0xff`, non-minimal `0xfd` below 253, lengths over 10000, truncation, or trailing bytes return `01`.

Output tags are hex. Framing failure returns `01`. Consensus failure returns `02`. Success returns `00` plus `u8` `apply` (`0x00` or `0x01`).

## Normative Clauses

- `R-SCR-16-01` Return `01` on invalid `version`, `network`, `p2sh_enabled`, non-canonical or out-of-range CompactSize length, truncation, or trailing bytes.
- `R-SCR-16-02` Recognize `locking_script` as native P2SH iff length is 23, byte 0 is `0xa9` (`OP_HASH160`), byte 1 is `0x14`, and byte 22 is `0x87` (`OP_EQUAL`) per `C/src/script/script.cpp#L224-L231`.
- `R-SCR-16-03` Set `apply = 0x01` iff `p2sh_enabled == 0x01` and `locking_script` matches `R-SCR-16-02`, else `0x00` per `C/src/script/interpreter.cpp#L2052-L2052`.
- `R-SCR-16-04` If `apply == 0x00`, skip `IsPushOnly` and return `00 00`.
- `R-SCR-16-05` Evaluate `IsPushOnly` over `unlocking_script` from 0 to end by reading `op`, decoding immediate length `n` (`op` for `0x00..0x4b`, `u8` for `0x4c`, `u16` LE for `0x4d`, `u32` LE for `0x4e`, 0 otherwise), requiring `remaining >= n` and advancing by `n` when `op <= 0x4e`, and requiring `op <= 0x60` (`OP_16`) per `C/src/script/script.cpp#L266-L281` and `C/src/script/script.cpp#L313-L363`.
- `R-SCR-16-06` Empty `unlocking_script`, `OP_1NEGATE` (`0x4f`), `OP_RESERVED` (`0x50`), non-minimal pushes, and pushes over 520 bytes pass `IsPushOnly` when internally complete, while truncated pushes or any opcode `>= 0x61` fail `IsPushOnly`.
- `R-SCR-16-07` If `apply == 0x01` and `IsPushOnly` is false, return `02` per `C/src/script/interpreter.cpp#L2055-L2056`.
- `R-SCR-16-08` If `apply == 0x01` and `IsPushOnly` is true, return `00 01`.

## State, Invariants, and Failures

Pure function with no host calls or state changes. Local dispatch failure `01` covers envelope and CompactSize framing only. Consensus failure `02` covers only `!IsPushOnly` when `apply == 0x01`, including truncated push payloads inside `unlocking_script`. Operational failures `03` and `04` never occur.

## Activation Context, Secondary Semantics, and Exclusions

Mainnet activates P2SH by default except F16 (`C/src/kernel/chainparams.cpp#L85-L86`), and default regtest has no exception. Outside this test, full validation first evaluates `unlocking_script`, saves `stackCopy`, evaluates `locking_script`, and requires non-empty truthiness (`C/src/script/interpreter.cpp#L2018-L2030`). Secondary P2SH then restores `stackCopy`, pops the redeem script, evaluates it in base mode, requires non-empty truthiness, and for nested witness requires `unlocking_script` to be the exact single canonical push of the redeem script (`C/src/script/interpreter.cpp#L2058-L2094`). Excludes policy (`SIGPUSHONLY`, `CLEANSTACK`). Success does not prove script or historical block validity.

## Field-Annotated Examples

- Positive `[01][00][01][17][a9 14 <20 bytes> 87][len][push-only bytes]` returns `[00 01]`.
- Negative `[01][00][01][17][a9 14 <20 bytes> 87][len][non-push opcode > 0x60]` returns `[02]`.
- Malformed `[01][00][02][00][00]` returns `[01]` (`p2sh_enabled` out of domain).

## Proof Obligations

Trace historical mainnet F16 block and sibling non-exception block with `TASK-SCR-FLAGS`, plus template boundaries, `OP_RESERVED`, and truncated `OP_PUSHDATA` payloads.

A missing push length byte fails IsPushOnly. For opcodes see `C/src/script/script.h#L77-L99`.
