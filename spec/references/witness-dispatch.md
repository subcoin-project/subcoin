# Witness Dispatch Specification

Supplement to `TASK-SCR-16`, `TASK-SCR-FLAGS`, `BLK-141`, and `SCR-341/342`. Pin is Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

## WIT-01 Scope, Purity, and Exclusions

Neutral protocol for `VerifyScript` and witness dispatch on mainnet and default regtest without overrides. Dispatch is a pure deterministic function of `(scriptSig, scriptPubKey, witness, flags, checker)` with no I/O, randomness, clock, mutable globals, or host effects.

Exclusions cover `EvalScript` opcodes (`TASK-SCR-BASE`), activation heights and flag schedules (`TASK-SCR-FLAGS`, `BLK-141`), block witness commitments and serialization (`BLK-141`), ECDSA, Schnorr, sighash, tagged-hash internals, and Tapscript validation-weight deduction (`SCR-341/342`), mempool standardness outside `VerifyScript` (`IsWitnessStandard`), and non-default regtest overrides.

## WIT-02 VerifyScript Entry and Base Evaluation

`src/script/interpreter.cpp` `L2002-L2030`, `src/script/script.cpp` `L266-L286`. Execute in exact order.

1. Substitute an empty witness if `witness` is null. Set `hadWitness = false` and error `SCRIPT_ERR_UNKNOWN_ERROR`.
2. If `SCRIPT_VERIFY_SIGPUSHONLY` is set and `!scriptSig.IsPushOnly()`, fail `SCRIPT_ERR_SIG_PUSHONLY`. `IsPushOnly` scans `GetOp` to end and rejects decode errors or opcodes above `OP_16` (`0x60`). `OP_RESERVED` (`0x50`) passes `IsPushOnly` and fails later in `EvalScript`.
3. Initialize empty `stack` and `stackCopy`. Run `EvalScript(stack, scriptSig, flags, checker, SigVersion::BASE)`, propagating failure.
4. If `SCRIPT_VERIFY_P2SH` is set, copy `stack` to `stackCopy`.
5. Run `EvalScript(stack, scriptPubKey, flags, checker, SigVersion::BASE)` on the same `stack` without concatenation, propagating failure.
6. If `stack` is empty or `!CastToBool(stack.back())`, fail `SCRIPT_ERR_EVAL_FALSE`. Because this runs before witness dispatch, a bare witness program whose payload is false (such as all-zero bytes) fails here.

## WIT-03 Pattern and Program Recognition

`src/script/script.cpp` `L207-L264`, `src/script/script.h` `L540-L553`.

- `IsWitnessProgram(version, program)` matches `s` iff `4 <= len(s) <= 42`, `s[0] == 0x00` (`OP_0`) or `0x51 <= s[0] <= 0x60` (`OP_1..OP_16`), and `s[1] + 2 == len(s)`, yielding `version = DecodeOP_N(s[0])` in `0..16` and `program = s[2..]` (`2..40` bytes).
- `IsPayToScriptHash` matches iff `len(s) == 23`, `s[0] == OP_HASH160`, `s[1] == 0x14`, and `s[22] == OP_EQUAL`.
- `IsPayToAnchor` matches iff `version == 1`, `len(program) == 2`, `program[0] == 0x4e`, and `program[1] == 0x73` (script `0x51 0x02 0x4e 0x73`).

## WIT-04 Bare Witness Dispatch and Minimal Wrapping

`src/script/interpreter.cpp` `L2032-L2049`. If `SCRIPT_VERIFY_WITNESS` is set and `scriptPubKey.IsWitnessProgram(version, program)` matches, execute in order.

1. Set `hadWitness = true`.
2. If `len(scriptSig) != 0`, fail `SCRIPT_ERR_WITNESS_MALLEATED`.
3. Call `VerifyWitnessProgram(witness, version, program, flags, checker, is_p2sh = false)`, propagating failure.
4. Run `stack.resize(1)` to bypass outer `SCRIPT_VERIFY_CLEANSTACK`, since base evaluation left two pushes on `stack`.

Bare witness and P2SH have disjoint leading opcodes and cannot both match `scriptPubKey`.

## WIT-05 P2SH Stack Restore and Wrapped Witness

`src/script/interpreter.cpp` `L2051-L2095`. If `SCRIPT_VERIFY_P2SH` is set and `scriptPubKey.IsPayToScriptHash()`, execute in order.

1. If `!scriptSig.IsPushOnly()`, fail `SCRIPT_ERR_SIG_PUSHONLY` (consensus rule regardless of `SCRIPT_VERIFY_SIGPUSHONLY`).
2. Swap `stack` and `stackCopy` to restore the post-`scriptSig` stack (guaranteed non-empty).
3. Pop top item as `pubKey2` (`redeemScript`).
4. Run `EvalScript(stack, pubKey2, flags, checker, SigVersion::BASE)`, propagating failure.
5. If `stack` is empty or `!CastToBool(stack.back())`, fail `SCRIPT_ERR_EVAL_FALSE` (including false-evaluating wrapped witness payloads).
6. If `SCRIPT_VERIFY_WITNESS` is set and `pubKey2.IsWitnessProgram(version, program)` matches, set `hadWitness = true`. Require `scriptSig == (CScript() << pubKey2)` (minimal single push, which for `4..42` bytes is length byte `0x04..0x2a` plus `pubKey2`), else fail `SCRIPT_ERR_WITNESS_MALLEATED_P2SH`.
7. Only on the match in step 6, call `VerifyWitnessProgram(witness, version, program, flags, checker, is_p2sh = true)`, propagating failure.
8. Only after step 7 succeeds, run `stack.resize(1)`.

## WIT-06 Post-Dispatch Cleanstack and Unexpected Witness

`src/script/interpreter.cpp` `L2100-L2121`. After bare and P2SH branches, execute in order.

1. If `SCRIPT_VERIFY_CLEANSTACK` is set, both `SCRIPT_VERIFY_P2SH` and `SCRIPT_VERIFY_WITNESS` must be set (Core assert). If `len(stack) != 1`, fail `SCRIPT_ERR_CLEANSTACK`.
2. If `SCRIPT_VERIFY_WITNESS` is set, `SCRIPT_VERIFY_P2SH` must be set (Core assert). If `!hadWitness` and `witness.stack` is non-empty, fail `SCRIPT_ERR_WITNESS_UNEXPECTED`.
3. Return `SCRIPT_ERR_OK`.

## WIT-07 Witness v0 Branches

`src/script/interpreter.cpp` `L1917-L1946`. `VerifyWitnessProgram` creates fresh `execdata` and a read-only `stack` view over `witness.stack`. When `witversion == 0` (bare or P2SH), dispatch on `len(program)`.

- P2WSH (`len == 32`, `WITNESS_V0_SCRIPTHASH_SIZE`). If `len(stack) == 0`, fail `SCRIPT_ERR_WITNESS_PROGRAM_WITNESS_EMPTY`. Pop last item as `exec_script`, compute single SHA-256 (delegated to `BLK-141`), and match all 32 bytes against `program`, else fail `SCRIPT_ERR_WITNESS_PROGRAM_MISMATCH`. Call `ExecuteWitnessScript` with remaining `stack`, `exec_script`, and `SigVersion::WITNESS_V0`.
- P2WPKH (`len == 20`, `WITNESS_V0_KEYHASH_SIZE`). If `len(stack) != 2`, fail `SCRIPT_ERR_WITNESS_PROGRAM_MISMATCH`. Build `OP_DUP OP_HASH160 <program> OP_EQUALVERIFY OP_CHECKSIG` and call `ExecuteWitnessScript` with `SigVersion::WITNESS_V0`.
- Any other length fails `SCRIPT_ERR_WITNESS_PROGRAM_WRONG_LENGTH`.

## WIT-08 Witness v1 Taproot Entry and Annex

`src/script/interpreter.cpp` `L1947-L1960`. Taproot matches iff `witversion == 1`, `len(program) == 32` (`WITNESS_V1_TAPROOT_SIZE`), and `!is_p2sh`.

1. If `SCRIPT_VERIFY_TAPROOT` is unset, return `SCRIPT_ERR_OK` immediately without checking witness emptiness, annex, or upgradable-program flags.
2. If `len(stack) == 0`, fail `SCRIPT_ERR_WITNESS_PROGRAM_WITNESS_EMPTY`.
3. If `len(stack) >= 2`, `stack.back()` is non-empty, and `stack.back()[0] == 0x50` (`SCR-341/342`), pop `annex`, set `m_annex_hash = SHA256(CompactSize(len(annex)) || annex)`, and set `m_annex_present = true`. Otherwise set `m_annex_present = false`.
4. Set `m_annex_init = true`.

## WIT-09 Witness v1 Key Path and Script Path

`src/script/interpreter.cpp` `L1872-L1915`, `L1960-L1989`. Dispatch on `len(stack)` after annex handling.

- Key path (`len(stack) == 1`). Delegate `CheckSchnorrSignature(stack[0], program, SigVersion::TAPROOT, execdata)` to `SCR-341/342`, returning its error or `SCRIPT_ERR_OK`.
- Script path (`len(stack) > 1`). Pop `control`, then pop `script`.
  1. Require `33 <= len(control) <= 4129` and `(len(control) - 33) % 32 == 0` (`SCR-341/342`), else fail `SCRIPT_ERR_TAPROOT_WRONG_CONTROL_SIZE`.
  2. Set `leaf_version = control[0] & 0xfe` and `m_tapleaf_hash = SHA256_TapLeaf(leaf_version || CompactSize(len(script)) || script)`.
  3. Copy `m_tapleaf_hash` to `merkle_root`. Preserve the original leaf for signing. Fold consecutive 32-byte nodes from `control[33..]` into `merkle_root` via `ComputeTapbranchHash`, sorting each pair lexicographically by unsigned bytes under `HASHER_TAPBRANCH`.
  4. Delegate `CheckTapTweak` over x-only `program`, internal key `control[1..33]`, `merkle_root`, and parity `control[0] & 1` to `SCR-341/342`, else fail `SCRIPT_ERR_WITNESS_PROGRAM_MISMATCH`.
  5. Set `m_tapleaf_hash_init = true`.
  6. If `leaf_version == 0xc0` (`TAPROOT_LEAF_TAPSCRIPT`), set `m_validation_weight_left = GetSerializeSize(witness.stack) + 50` over the full original `witness.stack`, set `m_validation_weight_left_init = true`, and call `ExecuteWitnessScript` with remaining `stack`, `script`, and `SigVersion::TAPSCRIPT`.

## WIT-10 ExecuteWitnessScript Order and Stack Bounds

The 1,000,000-item limits in FMT-SCR-341 and FMT-SCR-342 constrain only test frames. Never serialize production data through these frames. Follow WIT-08 through WIT-11 directly at every count. Bound decoded counts by canonical CompactSize, actual remaining bytes (at least one length octet per item), the block byte and weight checks and the available memory budget. Read slices by offset, including the final items and optional annex. No argument allocation is needed to pre-scan the committed script. Resource exhaustion cancels this attempt without judging validity. A verified unknown leaf can succeed without evaluating its arguments. At leaf 0xc0 a successful early exit still precedes the stack limit.


`src/script/interpreter.cpp` `L1832-L1870`. Copy `stack_span` to mutable `stack` and execute in order.

1. Under `SigVersion::TAPSCRIPT` only, scan `exec_script` with `GetOp` before any size bound. Decode failure returns `SCRIPT_ERR_BAD_OPCODE`. First `IsOpSuccess(opcode)` (`SCR-341/342`) returns `SCRIPT_ERR_DISCOURAGE_OP_SUCCESS` if `SCRIPT_VERIFY_DISCOURAGE_OP_SUCCESS` is set, else `SCRIPT_ERR_OK` immediately, overriding stack-count, element-size, and script execution.
2. Under `SigVersion::TAPSCRIPT` only, if `len(stack) > 1000` (altstack starts empty), fail `SCRIPT_ERR_STACK_SIZE`.
3. Under `WITNESS_V0` and `TAPSCRIPT`, reject any remaining `stack` item with `len(elem) > 520` via `SCRIPT_ERR_PUSH_SIZE`. Popped P2WSH `exec_script`, Taproot `script`, `control`, and `annex` skip this loop.
4. Run `EvalScript(stack, exec_script, flags, checker, sigversion, execdata)`, propagating failure.
5. If `len(stack) != 1`, fail `SCRIPT_ERR_CLEANSTACK` (implicit witness cleanstack).
6. If `!CastToBool(stack.back())`, fail `SCRIPT_ERR_EVAL_FALSE`. Otherwise return true.

## WIT-11 Unknown Versions, Leaves, and Pay-to-Anchor

`src/script/interpreter.cpp` `L1985-L1998`.

- Unknown Taproot leaf (`leaf_version != 0xc0`) runs only after control-size and commitment checks pass (`WIT-09`). Return `SCRIPT_ERR_DISCOURAGE_UPGRADABLE_TAPROOT_VERSION` if `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_TAPROOT_VERSION` is set, else `SCRIPT_ERR_OK`.
- Bare Pay-to-Anchor (`!is_p2sh && IsPayToAnchor(witversion, program)`) returns true unconditionally, bypassing `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM`.
- All other `(witversion, len(program), is_p2sh)` combinations (versions `2..16`, non-32-byte non-P2A v1, and all P2SH-wrapped v1..v16 including P2SH-wrapped 32-byte v1 and P2SH-wrapped P2A) fail `SCRIPT_ERR_DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM` if that flag is set, else return true.

## WIT-12 Flags, Policy, Consensus, and Conventions

Use `TASK-SCR-FLAGS`. Core starts with P2SH, WITNESS and TAPROOT enabled even at early heights, substitutes exact mainnet block hashes, then adds height-dependent bits (`src/validation.cpp` L2250-L2285, `src/kernel/chainparams.cpp` L85-L94, L570-L573). Keep the BIP141 block witness gate separate. The conditions below concern the supplied flags.

- (`SCRIPT_VERIFY_P2SH` unset) skips `stackCopy` and P2SH evaluation. `WITNESS` and `CLEANSTACK` cannot be set.
- (`SCRIPT_VERIFY_WITNESS` unset) runs bare and P2SH witness programs as base scripts only, ignoring witness data and skipping malleability and unexpected-witness errors.
- (`WITNESS` set, `TAPROOT` unset) accepts bare 32-byte v1 programs at `L1949`, bypassing Taproot checks and `DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM`.

| Mechanism | Class | Effect in Dispatch |
|---|---|---|
| `P2SH`, `WITNESS`, `TAPROOT` | Consensus | Enable P2SH, witness, and Taproot branches |
| P2SH `IsPushOnly`, witness cleanstack, minimal wrapping | Consensus | Always enforced inside P2SH and witness branches |
| `SIGPUSHONLY` (non-P2SH), outer `CLEANSTACK` | Policy | Optional pre-check and non-witness post-check |
| `DISCOURAGE_UPGRADABLE_*`, `DISCOURAGE_OP_SUCCESS` | Policy | Reject softfork hooks accepted by consensus |
| Annex rejection | Policy (external) | Accepted here and filtered by mempool policy |
| `ScriptError` codes and flag-dependency asserts | Local test convention | Diagnostic error identity and caller flag guards |
