# TASK-SCR-66 StrictDER

Normative rule-level projection of BIP66 strict DER signature encoding under Contract v1. Pure deterministic function with no host calls, mutable state, or side effects.

## Ownership and References

- Task `TASK-SCR-66` (`StrictDER`, `S1`, `M2 native`, status `Specification` and `Deployed`), evidence `EV-SCR-66`, flag source TASK-SCR-FLAGS.
- Owner — consensus validation.
- Core `C` pinned at v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (`C/src/script/interpreter.cpp#L108-L168`, `C/src/script/interpreter.cpp#L201-L216`).
- BIP `B` pinned at `bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc` (`B/bip-0066.mediawiki`).

## Format FMT-SCR-66

Little-endian fixed-width integers. Single-byte hex output tags.

- `0` (`u8`) `version` = `0x01`.
- `1` (`u8`) `network` = `0x00` (mainnet) or `0x01` (default regtest, no overrides).
- `2..6` (`u32`) `height` in `1..=2147483647`.
- `6..8` (`u16`) `len` in `0..=520`.
- `8..8+len` (`[u8]`) `sig_bytes` (`len` raw bytes, trailing sighash byte included when `len > 0`).
- Exact length `8 + len` (no trailing bytes). Output `00` accept, `01` malformed, or `02` predicate failure.

## Clauses and Precedence

Evaluate in strict order `R-SCR-66-01` to `R-SCR-66-12`.

- `R-SCR-66-01` Return `01` if input size is under `8`, `version != 1`, `network` is not `0` or `1`, `height < 1`, `height > 2147483647`, `len > 520`, or input size differs from `8 + len`.
- `R-SCR-66-02` Rule is active iff (`network == 0` and `height >= 363725`) or (`network == 1` and `height >= 1`). Return `00` when inactive.
- `R-SCR-66-03` Return `00` if `len == 0` (BIP66 empty-vector rule at `C/src/script/interpreter.cpp#L204-L206`).
- `R-SCR-66-04` Return `02` if `len < 9` or `len > 73` (`C/src/script/interpreter.cpp#L122-L123`).
- `R-SCR-66-05` Let `s = sig_bytes` (0-indexed). Return `02` if `s[0] != 0x30` or `s[1] != len - 3` (`C/src/script/interpreter.cpp#L126-L129`).
- `R-SCR-66-06` Let `lenR = s[3]`. Return `02` if `5 + lenR >= len` (`C/src/script/interpreter.cpp#L132-L135`).
- `R-SCR-66-07` Let `lenS = s[5 + lenR]`. Return `02` if `lenR + lenS + 7 != len` (`C/src/script/interpreter.cpp#L138-L142`).
- `R-SCR-66-08` Return `02` if `s[2] != 0x02` or `lenR == 0` or `(s[4] & 0x80) != 0` (`C/src/script/interpreter.cpp#L145-L151`).
- `R-SCR-66-09` Return `02` if `lenR > 1` and `s[4] == 0x00` and `(s[5] & 0x80) == 0` (`C/src/script/interpreter.cpp#L153-L155`).
- `R-SCR-66-10` Return `02` if `s[lenR + 4] != 0x02` or `lenS == 0` or `(s[lenR + 6] & 0x80) != 0` (`C/src/script/interpreter.cpp#L158-L164`).
- `R-SCR-66-11` Return `02` if `lenS > 1` and `s[lenR + 6] == 0x00` and `(s[lenR + 7] & 0x80) == 0` (`C/src/script/interpreter.cpp#L166-L168`).
- `R-SCR-66-12` Otherwise return `00`. Byte `s[len - 1]` (sighash) is unconstrained here.

## Failure Classes and Invariants

- Local dispatch (`01`) covers only `R-SCR-66-01` envelope, domain, and framing checks.
- Consensus (`02`) maps to `SCRIPT_ERR_SIG_DER` (`C/src/script/interpreter.cpp#L207-L208`).
- Operational (`03` missing context, `04` future time) are Contract v1 reservations unreachable here.
- Purity invariant guarantees identical output for identical input bytes with zero side effects.

## Applicability, Activation, and Exclusions

Applies only to `SigVersion::BASE` and `SigVersion::WITNESS_V0` when execution reaches signature encoding validation (`OP_CHECKMULTISIG` call at `C/src/script/interpreter.cpp#L1161-L1164`, ECDSA encoding check at `C/src/script/interpreter.cpp#L335-L337`). Buried activation heights are `363725` on mainnet and `1` on default regtest (`C/src/validation.cpp#L2265-L2268`, `C/src/kernel/chainparams.cpp#L92-L92`, `C/src/kernel/chainparams.cpp#L571-L571`, `C/src/deploymentstatus.h#L27-L31`). See `feature_dersig.py` for regtest scenarios. Derive heights from network parameters.

Excludes policy low-S (`SCRIPT_VERIFY_LOW_S` at `C/src/script/interpreter.cpp#L209-L211`), strict sighash policy (`SCRIPT_VERIFY_STRICTENC` at `C/src/script/interpreter.cpp#L212-L214`), pubkey checks (`C/src/script/interpreter.cpp#L218-L223`), Tapscript (`SigVersion::TAPSCRIPT`), ECDSA verification, and script or block validation. Output `00` makes no ECDSA validity claim and does not imply full historical validity.

## Field Annotations

- Positive empty vector (`version=1`, `network=0`, `height=363725`, `len=0`, `sig_bytes=[]`) satisfies `R-SCR-66-03`.
- Positive DER (`version=1`, `network=0`, `height=363725`, `len=9`, `sig_bytes=[0x30, 0x06, 0x02, 0x01, R0, 0x02, 0x01, S0, sighash]`, high bits of `R0` and `S0` clear) satisfies `R-SCR-66-04` to `R-SCR-66-12`.
- Negative non-minimal sign padding (`lenR > 1`, `s[4] == 0x00`, `(s[5] & 0x80) == 0` at active height) fails `R-SCR-66-09`.
- Malformed input (`height=0`, `len=521`, or trailing byte) fails `R-SCR-66-01`.

## Proof Obligations

- Reject every invalid envelope, out-of-range `height` or `len`, truncation, and trailing byte with `01` before inspecting `sig_bytes`.
- Enforce activation cutover between mainnet `363724` and `363725`, and keep default regtest active from `1`.
- Prove `R-SCR-66-03` to `R-SCR-66-12` match `C/src/script/interpreter.cpp#L108-L168` and `C/src/script/interpreter.cpp#L204-L208` with safe indexing, accepting `lenR == 1` with `s[4] == 0x00` and arbitrary `s[len - 1]`.
