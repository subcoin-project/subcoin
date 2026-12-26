# TASK-DEP-90 BuriedActive (v1)

## Identity and Context

- Task `TASK-DEP-90`, operation `BuriedActive`, owner header validation, group `H1`, evidence `EV-DEP-90`, M1b subset / M2 native.
- Applies to `mainnet` and default `regtest` non-genesis heights `1..=2147483647`, no overrides, no seed dependencies.
- Spec pin `B/bip-0090.mediawiki` (`bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc`), Specification, Deployed.
- Core pin `C` at Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

`TASK-DEP-90` is a pure language-independent rule function for non-genesis header minimum-version enforcement and buried-deployment lookup. BIP 90 buried only BIP 34 (`227931`), BIP 66 (`363725`), and BIP 65 (`388381`) on mainnet, replacing 75% and 95% version-signaling triggers. Core separately buried CSV (`419328`) and SegWit (`481824`) in `BuriedDeployment` (`C/src/consensus/params.h#L139-L155`, `C/src/kernel/chainparams.cpp#L89-L94`). Default regtest sets BIP 34, 66, 65, and CSV to `1` and SegWit to `0` (`C/src/kernel/chainparams.cpp#L568-L573`). Core checks activation in `C/src/deploymentstatus.h#L14-L18` via `pindexPrev->nHeight+1 >= DeploymentHeight(dep)` and header `nVersion` in `C/src/validation.cpp#L4144-L4152`. The mask reports deployment heights only. Separate tasks own the CSV and SegWit rule predicates and historical script exceptions.

## Embedded Format `FMT-DEP-90`

Contract v1 deterministic frame uses little-endian fixed-width numbers, raw hex tags, and an exact 10-byte input with no trailing bytes.

- Byte `0` `u8` `envelope` must be `0x01`.
- Byte `1` `u8` `network` must be `0x00` (mainnet) or `0x01` (default regtest).
- Bytes `2..5` `u32` LE `height` in `1..=2147483647`.
- Bytes `6..9` `i32` LE `version` in `-2147483648..=2147483647`.

Outputs use hex tags separating local dispatch, consensus, and operational outcomes.

- `00 <mask>` (2 bytes) consensus acceptance plus `u8` mask (`bit0=34`, `bit1=66`, `bit2=65`, `bit3=CSV`, `bit4=SegWit`, `bits5..7=0`).
- `01` (1 byte) local dispatch error for invalid envelope, length, trailing bytes, network, or height.
- `02` (1 byte) consensus failure for outdated signed `version` (`bad-version`).
- `03` (1 byte) missing required context, operational and unreachable here.
- `04` (1 byte) future time, operational and unreachable here.

## Normative Clauses

- `R-DEP-90-01` Return `01` before consensus checks if length!=10, `envelope!=1`, `network` not in `{0,1}`, or `height` is `0` or `>=2147483648`.
- `R-DEP-90-02` Use fixed default heights with no overrides, mainnet `(227931,363725,388381,419328,481824)` and regtest `(1,1,1,1,0)` for `(34,66,65,CSV,SegWit)`.
- `R-DEP-90-03` Each buried deployment is active iff `height>=deployment_height`.
- `R-DEP-90-04` Return `02` if `(version<2 && active_34) || (version<3 && active_66) || (version<4 && active_65)`.
- `R-DEP-90-05` Compare `version` as signed `i32`, so negative bit-31-set values fail active version gates.
- `R-DEP-90-06` Impose no header minimum-version gate for CSV or SegWit.
- `R-DEP-90-07` On acceptance return `00` plus `u8` `(active_34<<0)|(active_66<<1)|(active_65<<2)|(active_csv<<3)|(active_segwit<<4)` with bits `5..7` zero.
- `R-DEP-90-08` Execution is pure with no host calls, state mutations, side effects, or `03`/`04` outputs.
- `R-DEP-90-09` Acceptance proves only this projected check and never implies full historical or block validity.

## Precedence, Boundaries, and Invariants

Precedence runs framing/domain (`01`), buried-flag lookup, version gate (`02`), then success (`00 <mask>`). Mainnet floors step at BIP 34 (`>=2`), BIP 66 (`>=3`), and BIP 65 (`>=4`), while CSV and SegWit affect only mask bits. Default regtest activates all five flags at every valid height and requires `version>=4`. Boundaries cover `height` `0`, `1`, each `H-1`, `H`, `2147483647`, `2147483648`, and signed `version` `-2147483648`, `-1`, `0`, `1`, `2`, `3`, `4`, `2147483647`. Invariants ensure deterministic purity and zero unused mask bits.

## Field-Annotation Examples

- Positive `01` (`envelope=1`) `00` (`network=mainnet`) `01000000` (`height=1` LE) `01000000` (`version=1` LE) yields `00 <mask>`.
- Negative consensus `01` (`envelope=1`) `01` (`network=regtest`) `01000000` (`height=1` LE) `03000000` (`version=3` LE) yields `02`.
- Negative dispatch `01` (`envelope=1`) `00` (`network=mainnet`) `00000000` (`height=0` genesis) `04000000` (`version=4` LE) yields `01`.

## Exclusions

Genesis height `0` (including regtest `SegwitHeight=0`) is handled separately. Excluded are custom activation overrides, script verification flags (`SCRIPT_VERIFY_*`), BIP 34 coinbase height and `BIP34Hash` checks, mempool or standardness policy, BIP 9 version-bits signaling and `MinBIP9WarningHeight`, and pre-BIP 90 75%/95% activation.

## Proof Obligations

- Pure determinism with no host calls or state writes.
- Exact 10-byte framing and domain rejection with `01` before consensus checks.
- Exact parity across all `H-1`, `H`, and signed `i32` version boundaries against `C/src/validation.cpp#L4144-L4152`, `C/src/deploymentstatus.h#L14-L18`, `C/src/consensus/params.h#L139-L155`, `C/src/kernel/chainparams.cpp#L89-L94`, and `C/src/kernel/chainparams.cpp#L568-L573`.
- Upper mask bits `5..7` remain zero and no caller infers historical validity from `00`.
