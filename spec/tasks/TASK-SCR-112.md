# TASK-SCR-112 CheckSequence (BIP112)

## Identity and Ownership

- Task `TASK-SCR-112`, rule `SCR-112` (`CheckSequence`, `S1`), format `FMT-SCR-112`, evidence `EV-SCR-112`.
- Consensus rule, `Specification` and `Deployed`, `M2 native`, flag source TASK-SCR-FLAGS.
- Spec `B/bip-0112.mediawiki` at `bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc`.
- Core `C` at Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
- Locations `C/src/script/interpreter.cpp#L561-L593`, `C/src/script/interpreter.cpp#L1781-L1826`, `C/src/primitives/transaction.h#L93-L104`, `C/src/primitives/transaction.h#L293-L293`, `C/src/kernel/chainparams.cpp#L93-L93`, `C/src/kernel/chainparams.cpp#L572-L572`, `C/src/validation.cpp#L2275-L2277`.
- Owner — consensus validation.

## Activation and Script Flags

`SCRIPT_VERIFY_CHECKSEQUENCEVERIFY` activates at `419328` on mainnet (`network=0`) and `1` on default regtest (`network=1`), no overrides. Legacy consensus flags set it at `H >= activation` without `SCRIPT_VERIFY_MINIMALDATA` or `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_NOPS`. Taproot Tapscript runs this same check under active `SCRIPT_VERIFY_CHECKSEQUENCEVERIFY` without MINIMALDATA. Tapscript MINIMALIF applies to IF and NOTIF (`C/src/script/interpreter.cpp#L432-L432`, `C/src/script/interpreter.cpp#L614-L624`).

## Format FMT-SCR-112

Deterministic v1 test frame, little-endian fixed-width integers, raw hash bytes (none in this frame), no trailing bytes. Length is `15` (`size == 255`) or `15 + size` (`size` in `0..6`).

1. `u8 contract_version` (`1`).
2. `u8 network` (`0` mainnet or `1` default regtest).
3. `u32 H` block height (`1..2147483647`).
4. `u32 version` unsigned transaction version.
5. `u32 sequence` current input `nSequence`.
6. `u8 size` (`255` absent stack item, `0..6` byte length).
7. `bytes` (`size` raw signed-magnitude bytes when `size` in `0..6`, omitted when `255`).

Output is one hex tag byte with empty payload.

- `00` pass (pre-activation NOP, operand disable-bit NOP, or satisfied check), stack unchanged.
- `01` local dispatch or domain failure (envelope, `H`, `size` in `7..254`, length).
- `02` consensus failure (empty stack when active).
- `03` operational missing context (reserved, unused).
- `04` operational future time (reserved, unused).
- `05` consensus failure (oversize `size == 6`, exceeds 5-byte `CScriptNum` limit).
- `06` consensus failure (negative operand).
- `07` consensus failure (unsatisfied `CheckSequence`).

## Normative Clauses and Precedence

- R-SCR-112-01 Return `01` if length `< 15`, `contract_version != 1`, `network` not in `{0, 1}`, `H` outside `1..2147483647`, `size` in `7..254`, or length mismatches `15` (`size == 255`) or `15 + size`.
- R-SCR-112-02 Run R-SCR-112-01 before activation and opcode checks.
- R-SCR-112-03 Set `activation = 419328` (`network=0`) or `1` (`network=1`). If `H < activation`, act as `OP_NOP3` and return `00`, stack unchanged.
- R-SCR-112-04 If `size == 255`, return `02`.
- R-SCR-112-05 If `size > 5`, return `05`.
- R-SCR-112-06 Decode `0..5` bytes as little-endian signed-magnitude `i64` `opSeq` with `MINIMALDATA` off (empty is `0`, last-byte bit 7 is sign, negative zero is `0`, `C/src/script/script.h#L375-L387`). Return `06` if `opSeq < 0`.
- R-SCR-112-07 If `(opSeq & 0x80000000) != 0`, return `00` with stack unchanged, skipping `version` and `sequence` checks.
- R-SCR-112-08 Return `07` if unsigned `version < 2` or `(sequence & 0x80000000) != 0` (separate input disable bit).
- R-SCR-112-09 Set `txMasked = i64(sequence) & 0x0040ffff` and `opMasked = opSeq & 0x0040ffff`. Return `07` if `(txMasked & 0x00400000) != (opMasked & 0x00400000)` or `opMasked > txMasked`.
- R-SCR-112-10 Otherwise return `00`, stack unchanged.

## State, Invariants, and Failure Effects

Pure rule with no host calls, state writes, or stack mutation (`OP_CHECKSEQUENCEVERIFY` never pops). Consensus (`02`, `05`, `06`, `07`), operational (`03`, `04`), and local dispatch (`01`) failures stay separate. Returning `00` proves only standalone CSV passage and never full script, BIP68, transaction, or historical block validity.

## Applicability and Exclusions

Applies to standalone `OP_CHECKSEQUENCEVERIFY` on mainnet and default regtest under legacy and SegWit v0 consensus flags, and to executed CSV in Tapscript. Excludes `MINIMALDATA` policy, `DISCOURAGE_UPGRADABLE_NOPS`, regtest overrides, `H == 0`, `H > 2147483647`, full script execution, and BIP68.

## Field Annotation Examples

- Positive (met) — `contract_version=1`, `network=0`, `H=419328`, `version=2`, `sequence=0x0000000a`, `size=1`, `bytes=0x0a` (`00`).
- Negative (type mismatch) — same fields with `sequence=0x0040000a` (`07`).

## Proof Obligations

- Precedence enforces `01` domain, pre-activation `00`, empty `02`, oversize `05`, negative `06`, operand disable `00`, then `CheckSequence` `07`.
- Operand bit 31 returns `00` even with `version < 2` or input bit 31 set, while input bit 31 alone returns `07`.
- Non-minimal bytes and negative zero decode without `MINIMALDATA` error, and bits above 31 mask under `0x0040ffff`.
