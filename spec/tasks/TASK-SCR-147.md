# TASK-SCR-147 NullDummy

Normative rule-level projection of BIP147 `OP_CHECKMULTISIG` dummy operand validation under Contract v1. Pure deterministic function with no host calls, mutable state, or side effects.

## Ownership and References

- Task `TASK-SCR-147` (`NullDummy`, `S1`, `M2 native`, status `Specification` and `Deployed`), evidence `EV-SCR-147`, flag source TASK-SCR-FLAGS.
- Owner — consensus validation.
- Core `C` pinned at v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (`C/src/script/interpreter.cpp#L1199-L1203`).
- BIP `B` pinned at `bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc` (`B/bip-0147.mediawiki`).

## Format FMT-SCR-147

Little-endian fixed-width integers. Single-byte hex output tags.

- `0` (`u8`) `version` = `0x01`.
- `1` (`u8`) `network` = `0x00` (mainnet) or `0x01` (default regtest, no overrides).
- `2..6` (`u32`) `height` in `1..=2147483647`.
- `6..8` (`u16`) `len` in `0..=520`.
- `8..8+len` (`[u8]`) `dummy_bytes` (`len` raw bytes of the extra stack element consumed by `OP_CHECKMULTISIG` or `OP_CHECKMULTISIGVERIFY`).
- Exact length `8 + len` (no trailing bytes). Output `00` accept, `01` malformed, or `02` predicate failure.

## Clauses and Precedence

Evaluate in strict order `R-SCR-147-01` to `R-SCR-147-05`.

- `R-SCR-147-01` Return `01` if input size is under `8`, `version != 1`, `network` is not `0` or `1`, `height < 1`, `height > 2147483647`, `len > 520`, or input size differs from `8 + len`.
- `R-SCR-147-02` Rule is active iff (`network == 0` and `height >= 481824`) or (`network == 1` and `height >= 1`). Return `00` when inactive.
- `R-SCR-147-03` Return `00` if `len == 0` (empty byte vector, matching `OP_0` stack element).
- `R-SCR-147-04` Return `02` if `len > 0` (`C/src/script/interpreter.cpp#L1201-L1202`), including single zero byte `[0x00]`.
- `R-SCR-147-05` Perform no stack mutation or further script checks.

## Failure Classes and Invariants

- Local dispatch (`01`) covers only `R-SCR-147-01` envelope, domain, and framing checks.
- Consensus (`02`) maps to `SCRIPT_ERR_SIG_NULLDUMMY` (`C/src/script/interpreter.cpp#L1201-L1202`).
- Operational (`03` missing context, `04` future time) are Contract v1 reservations unreachable here.
- Purity invariant guarantees identical output for identical input bytes with zero side effects.

## Applicability, Activation, and Exclusions

Applies only to `SigVersion::BASE` and `SigVersion::WITNESS_V0` execution of `OP_CHECKMULTISIG` and `OP_CHECKMULTISIGVERIFY` after stack underflow checking (`C/src/script/interpreter.cpp#L1199-L1200`, `SCRIPT_ERR_INVALID_STACK_OPERATION`) confirms the extra dummy element exists on the stack. Activation tracks `Consensus::DEPLOYMENT_SEGWIT` at height `481824` on mainnet and `0` on default regtest (`C/src/validation.cpp#L2280-L2283`, `C/src/kernel/chainparams.cpp#L94-L94`, `C/src/kernel/chainparams.cpp#L573-L573`, `C/src/deploymentstatus.h#L27-L31`). Because `FMT-SCR-147` requires `height >= 1`, default regtest is active for every valid frame. See `feature_nulldummy.py` for regtest scenarios. Derive heights from network parameters.

Excludes relay-only or mempool policy enforcement prior to SegWit activation, stack underflow handling (`C/src/script/interpreter.cpp#L1199-L1200`), dummy pop and result push (`C/src/script/interpreter.cpp#L1203-L1205`), `OP_CHECKMULTISIGVERIFY` failure (`C/src/script/interpreter.cpp#L1207-L1213`), Tapscript (`SigVersion::TAPSCRIPT` disables `OP_CHECKMULTISIG` and `OP_CHECKMULTISIGVERIFY`, `C/src/script/interpreter.cpp#L1108-L1108`), ECDSA verification, and script or block validation. Output `00` makes no ECDSA validity claim and does not imply full historical validity.

## Field Annotations

- Positive active empty dummy (`version=1`, `network=0`, `height=481824`, `len=0`, `dummy_bytes=[]`) satisfies `R-SCR-147-03`.
- Positive pre-activation non-empty dummy (`version=1`, `network=0`, `height=481823`, `len=1`, `dummy_bytes=[b0]`) satisfies `R-SCR-147-02`.
- Negative active non-empty dummy (`version=1`, `network=0`, `height=481824`, `len=1`, `dummy_bytes=[0x00]`) fails `R-SCR-147-04`.
- Malformed frame (`network=2`, `height=0`, `len=521`, or truncated bytes) fails `R-SCR-147-01`.

## Proof Obligations

- Reject every invalid envelope, out-of-range `height` or `len`, truncation, and trailing byte with `01` before evaluating activation or `dummy_bytes`.
- Enforce activation cutover between mainnet `481823` and `481824`, and keep default regtest active for all `height >= 1`.
- Prove active frames accept iff `len == 0` and reject every `len` in `1..=520` (including `[0x00]`) with `02`, matching `C/src/script/interpreter.cpp#L1201-L1202`.
