# Signature Opcode Dispatch Reference

This neutral protocol specification defines executed signature opcode dispatch for Bitcoin mainnet and default regtest without consensus overrides. It supplements `R-SCR-BASE-09`, `SCR-66`, `SCR-147`, `SCR-143`, `SCR-341`, and `SCR-342` using stable clause identifiers `SIG-01` through `SIG-12`. Evidence is pinned to Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` (`src/script/interpreter.cpp` and `src/script/script.h`).

## Exclusions

This document excludes unexecuted branch scanning, Taproot key-path spending, sighash digest construction, ECDSA and BIP340 Schnorr cryptographic verification, DER envelope and R-element checks above `src/script/interpreter.cpp` L156, `CScriptNum` byte decoding rules, pre-switch `OP_CODESEPARATOR` rejection under `SCRIPT_VERIFY_CONST_SCRIPTCODE`, initial Tapscript validation weight computation, and transaction-level or block-level sigop accounting.

## SIG-01 Scope, Script Versions, and External Predicates

Clauses `SIG-01` through `SIG-12` govern opcodes reached in an executed branch inside `EvalScript` (`src/script/interpreter.cpp` L407, L1048-L1224). Three executable script versions exist, namely `BASE` (legacy and P2SH redeem script), `WITNESS_V0`, and `TAPSCRIPT`. Key-path `TAPROOT` never invokes `EvalScript` (`L392-L405`).

| Opcode | `BASE` | `WITNESS_V0` | `TAPSCRIPT` |
| --- | --- | --- | --- |
| `OP_CHECKSIG`, `OP_CHECKSIGVERIFY` | Enabled (`SIG-05`, `SIG-07`) | Enabled (`SIG-05`, `SIG-07`) | Enabled (`SIG-06`, `SIG-07`) |
| `OP_CHECKSIGADD` | `SCRIPT_ERR_BAD_OPCODE` (L1087) | `SCRIPT_ERR_BAD_OPCODE` (L1087) | Enabled (`SIG-06`, `SIG-08`) |
| `OP_CHECKMULTISIG`, `OP_CHECKMULTISIGVERIFY` | Enabled (`SIG-09`..`SIG-11`) | Enabled (`SIG-09`..`SIG-11`) | `SCRIPT_ERR_TAPSCRIPT_CHECKMULTISIG` (L1108) |

External trusted predicates are specified separately and invoked as opaque contracts.

- **Digest and ECDSA predicate** — `CheckECDSASignature(sig, pubkey, scriptCode, sigversion)` returns a boolean (`L339`, `L1167`).
- **Digest and Schnorr predicate** — `CheckSchnorrSignature(sig, pubkey, sigversion, execdata, serror)` returns a boolean and populates `serror` on failure (`L370`).
- **Encoding and integer helpers** — `IsValidSignatureEncoding`, `CheckLowS`, `IsCompressedOrUncompressedPubKey`, `IsCompressedPubKey`, and `CScriptNum(bytes, fRequireMinimal)` (`L156-L227`, `L1093`, `L1116`, `L1130`).

## SIG-02 Consensus, Policy, and Local Test Convention Boundaries

Implementers must separate three requirement classes without expanding policy into consensus.

- **Consensus** — Unconditional dispatch rules, `MAX_PUBKEYS_PER_MULTISIG = 20`, `MAX_OPS_PER_SCRIPT = 201`, `MAX_STACK_SIZE = 1000`, Tapscript empty-key and validation-weight rules, and flags selected by `TASK-SCR-FLAGS`, including DERSIG and NULLDUMMY when active.
- **Policy** — Checks in `src/policy/policy.h` (`SCRIPT_VERIFY_NULLFAIL`, `SCRIPT_VERIFY_WITNESS_PUBKEYTYPE`, `SCRIPT_VERIFY_LOW_S`, `SCRIPT_VERIFY_STRICTENC`, `SCRIPT_VERIFY_CONST_SCRIPTCODE`, and `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_PUBKEYTYPE`) apply only when the caller explicitly enables those bits in `flags`.
- **Local test convention** — Exact `SCRIPT_ERR_*` codes are local differential observables. Consensus observes only script acceptance or rejection.

## SIG-03 `scriptCode` Selection, `OP_CODESEPARATOR`, and `FindAndDelete`

Executing `OP_CODESEPARATOR` sets `pbegincodehash` to `pc` (the byte immediately following the opcode) and sets `execdata.m_codeseparator_pos` to `opcode_pos` (`L1048-L1057`). Prior to any executed `OP_CODESEPARATOR`, `pbegincodehash` points to the start of the executing script and `pend` points to its end.

In `BASE` and `WITNESS_V0`, `scriptCode` is initialized as the byte slice `[pbegincodehash, pend)` (`L326`, `L1139`). In `BASE` only, each candidate signature `vchSig` is serialized as a push `CScript() << vchSig` and removed from `scriptCode` via `FindAndDelete` (`L329-L333`, `L1145-L1149`). `FindAndDelete` returns `0` immediately when its search pattern is empty (`L229-L233`) and otherwise tests at opcode boundaries starting at offset zero. Remove adjacent exact matches, then advance over a single instruction with GetOp. Never scan within its payload. On decode failure preserve the undecodable suffix (`L234-L254`). The push of an empty signature is the one byte `00`. For lengths 1..75 use the one-byte length, 76..255 use `4c` and u8, 256..520 use `4d` and u16 LE, then the original bytes. If `found > 0` and policy flag `SCRIPT_VERIFY_CONST_SCRIPTCODE` is set, execution fails with `SCRIPT_ERR_SIG_FINDANDDELETE` (`L331-L332`, `L1147-L1148`). In `WITNESS_V0`, `FindAndDelete` never runs. In `TAPSCRIPT`, no `scriptCode` is constructed and `execdata.m_codeseparator_pos` is passed to the Schnorr predicate.

## SIG-04 Pre-Tapscript Encoding Flag Precedence

In `BASE` and `WITNESS_V0`, `CheckSignatureEncoding` always runs before `CheckPubKeyEncoding` (`L335`, `L1161`).

`CheckSignatureEncoding(vchSig, flags, serror)` evaluates in strict order (`L201-L216`).

1. If `vchSig` has length `0`, return true immediately regardless of flags (`L204-L206`).
2. If any of `SCRIPT_VERIFY_DERSIG`, `SCRIPT_VERIFY_LOW_S`, or `SCRIPT_VERIFY_STRICTENC` is set and `IsValidSignatureEncoding(vchSig)` is false, fail with `SCRIPT_ERR_SIG_DER` (`L207-L208`). Within `IsValidSignatureEncoding`, the S-element checks (`L157-L170`) require integer tag `0x02` at `sig[lenR + 4]`, `lenS != 0`, `(sig[lenR + 6] & 0x80) == 0`, and no leading `0x00` when `lenS > 1` unless `(sig[lenR + 7] & 0x80) != 0`.
3. After strict DER succeeds, if `SCRIPT_VERIFY_LOW_S` is set, `IsLowDERSignature` verifies `IsValidSignatureEncoding` (`SCRIPT_ERR_SIG_DER`), strips the final 1-byte hashtype (`vchSig.size() - 1`), and calls `CheckLowS`, failing with `SCRIPT_ERR_SIG_HIGH_S` if high-S (`L173-L188`, `L209-L211`).
4. After any low-S check succeeds, if `SCRIPT_VERIFY_STRICTENC` is set, `IsDefinedHashtypeSignature` requires `vchSig` non-empty and `vchSig[vchSig.size() - 1] & (~SIGHASH_ANYONECANPAY)` within `SIGHASH_ALL` through `SIGHASH_SINGLE` inclusive, else fails with `SCRIPT_ERR_SIG_HASHTYPE` (`L190-L199`, `L212-L214`).

`CheckPubKeyEncoding(vchPubKey, flags, sigversion, serror)` evaluates in strict order (`L218-L227`).

1. If `SCRIPT_VERIFY_STRICTENC` is set and `IsCompressedOrUncompressedPubKey(vchPubKey)` is false, fail with `SCRIPT_ERR_PUBKEYTYPE` (`L219-L221`).
2. If `SCRIPT_VERIFY_WITNESS_PUBKEYTYPE` is set, `sigversion` is `WITNESS_V0`, and `IsCompressedPubKey(vchPubKey)` is false, fail with `SCRIPT_ERR_WITNESS_PUBKEYTYPE` (`L223-L225`).

## SIG-05 Pre-Tapscript Single-Signature Helper

`EvalChecksigPreTapscript` serves `OP_CHECKSIG` and `OP_CHECKSIGVERIFY` in `BASE` and `WITNESS_V0` (`L321-L345`, `L395-L397`).

1. Construct `scriptCode` from `[pbegincodehash, pend)` (`L326`).
2. In `BASE` only, run `FindAndDelete(scriptCode, CScript() << vchSig)` and enforce `SCRIPT_VERIFY_CONST_SCRIPTCODE` (`SIG-03`, `L329-L333`).
3. Run `CheckSignatureEncoding` then `CheckPubKeyEncoding` (`SIG-04`, `L335-L338`).
4. Set `fSuccess = CheckECDSASignature(vchSig, vchPubKey, scriptCode, sigversion)` (`L339`).
5. If `fSuccess` is false, `SCRIPT_VERIFY_NULLFAIL` is set, and `vchSig` is non-empty, fail with `SCRIPT_ERR_SIG_NULLFAIL` (`L341-L342`).
6. Return normal completion with `fSuccess` (`L344`).

## SIG-06 Tapscript Helper, Validation Budget, and Unknown Keys

`EvalChecksigTapscript` serves `OP_CHECKSIG`, `OP_CHECKSIGVERIFY`, and `OP_CHECKSIGADD` in `TAPSCRIPT` (`L347-L385`, `L398-L399`). The sequence below is consensus critical.

1. Set `success = !sig.empty()` (`L357`).
2. If `success` is true, require initialized `execdata.m_validation_weight_left` (`L361`), subtract 50 from `execdata.m_validation_weight_left` (`L362`), and fail with `SCRIPT_ERR_TAPSCRIPT_VALIDATION_WEIGHT` if the updated value is `< 0` (`L363-L365`). Budget is charged before key inspection, including for empty or unknown-version keys. Empty signatures consume zero budget.
3. If `pubkey.size() == 0`, fail with `SCRIPT_ERR_TAPSCRIPT_EMPTY_PUBKEY` (`L367-L368`). This applies even when `sig` is empty.
4. Else if `pubkey.size() == 32`, if `success` is true, call `CheckSchnorrSignature(sig, pubkey, TAPSCRIPT, execdata, serror)` and abort immediately with its `serror` if it returns false (`L369-L372`). If `sig` is empty, skip Schnorr verification and return normal completion with `success = false`.
5. Else (unknown upgradable public key length, `pubkey.size() != 0` and `pubkey.size() != 32`), if policy flag `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_PUBKEYTYPE` is set, fail with `SCRIPT_ERR_DISCOURAGE_UPGRADABLE_PUBKEYTYPE` (`L373-L382`). Otherwise return normal completion without invoking `CheckSchnorrSignature`, preserving `success = !sig.empty()` (`L384`).

## SIG-07 `OP_CHECKSIG` and `OP_CHECKSIGVERIFY`

Stack input from bottom to top is `(sig, pubkey)` (`L1059-L1082`).

1. Require `stack.size() >= 2`, else fail with `SCRIPT_ERR_INVALID_STACK_OPERATION` (`L1063-L1064`).
2. Reference `vchSig = stacktop(-2)` and `vchPubKey = stacktop(-1)` (`L1066-L1067`).
3. Call `EvalChecksig` (`SIG-05` or `SIG-06`). If it returns false, abort immediately (`L1070`).
4. Pop `vchPubKey`, pop `vchSig`, and push canonical script boolean `vchTrue` if `fSuccess` or `vchFalse` otherwise (`L1071-L1073`, `R-SCR-BASE-09`).
5. For `OP_CHECKSIGVERIFY`, if `fSuccess` is true, pop `vchTrue` (`L1076-L1077`). Otherwise fail with `SCRIPT_ERR_CHECKSIGVERIFY` (`L1078-L1079`).

## SIG-08 `OP_CHECKSIGADD`

Stack input from bottom to top is `(sig, num, pubkey)` (`L1084-L1103`).

1. If `sigversion` is `BASE` or `WITNESS_V0`, fail with `SCRIPT_ERR_BAD_OPCODE` (`L1087`).
2. Require `stack.size() >= 3`, else fail with `SCRIPT_ERR_INVALID_STACK_OPERATION` (`L1090`).
3. Reference `sig = stacktop(-3)`, decode `num = CScriptNum(stacktop(-2), fRequireMinimal)`, and reference `pubkey = stacktop(-1)` (`L1092-L1094`). Integer decode failure aborts before `EvalChecksig`.
4. Call `EvalChecksig` (`SIG-06`). If it returns false, abort immediately (`L1097`).
5. Pop `pubkey`, pop `num`, pop `sig`, and push `(num + (success ? 1 : 0)).getvch()` (`L1098-L1101`).

`MAX_PUBKEYS_PER_MULTI_A = 999` (`src/script/script.h` L37) reflects the `MAX_STACK_SIZE = 1000` ceiling (`L43`) and is not enforced as a separate counter inside `OP_CHECKSIGADD`.

## SIG-09 `OP_CHECKMULTISIG` Decoding, Bounds, and Op-Count Cost

Stack input from bottom to top is `(dummy, sig_m, ..., sig_1, num_sigs, pk_n, ..., pk_1, num_keys)` (`L1105-L1136`).

1. If `sigversion` is `TAPSCRIPT`, fail with `SCRIPT_ERR_TAPSCRIPT_CHECKMULTISIG` before inspecting the stack (`L1108`).
2. Require `stack.size() >= 1`, else `SCRIPT_ERR_INVALID_STACK_OPERATION` (`L1113-L1114`).
3. Decode `nKeysCount = CScriptNum(stacktop(-1), fRequireMinimal).getint()` (`L1116`).
4. Require `0 <= nKeysCount <= MAX_PUBKEYS_PER_MULTISIG` (`20`, `src/script/script.h` L34), else `SCRIPT_ERR_PUBKEY_COUNT` (`L1117-L1118`).
5. Add `nKeysCount` to `nOpCount` (`L1119`). Require `nOpCount <= MAX_OPS_PER_SCRIPT` (`201`, `src/script/script.h` L31), else `SCRIPT_ERR_OP_COUNT` (`L1120-L1121`). This runs before checking whether `nKeysCount` keys exist on the stack.
6. Set `ikey = 2` (`pk_1`) and `ikey2 = nKeysCount + 2`. Require `stack.size() >= nKeysCount + 2`, else `SCRIPT_ERR_INVALID_STACK_OPERATION` (`L1122-L1128`).
7. Decode `nSigsCount = CScriptNum(stacktop(-(nKeysCount + 2)), fRequireMinimal).getint()` (`L1130`).
8. Require `0 <= nSigsCount <= nKeysCount`, else `SCRIPT_ERR_SIG_COUNT` (`L1131-L1132`).
9. Set `isig = nKeysCount + 3` (`sig_1`). Require `stack.size() >= nKeysCount + nSigsCount + 3`, else `SCRIPT_ERR_INVALID_STACK_OPERATION` (`L1133-L1136`). This bound already requires the `dummy` element beneath `sig_m`.

## SIG-10 `OP_CHECKMULTISIG` `FindAndDelete` and Key-Signature Matching Order

Construct `scriptCode` from `[pbegincodehash, pend)` (`L1139`). In `BASE` only, for `k` from `0` to `nSigsCount - 1`, take `vchSig = stacktop(-(isig + k))` (top-most `sig_1` down to deepest `sig_m`), apply `FindAndDelete(scriptCode, CScript() << vchSig)` in place, and fail with `SCRIPT_ERR_SIG_FINDANDDELETE` if `found > 0` and `SCRIPT_VERIFY_CONST_SCRIPTCODE` is set (`L1142-L1150`).

Initialize `fSuccess = true`. While `fSuccess` is true and remaining `nSigsCount > 0` (`L1152-L1181`), repeat these steps.

1. Read `vchSig = stacktop(-isig)` and `vchPubKey = stacktop(-ikey)` (`L1155-L1156`). Matching scans from top of stack downward (`sig_1` toward `sig_m` and `pk_1` toward `pk_n`), so valid signatures must keep the relative order of their keys.
2. Run `CheckSignatureEncoding` then `CheckPubKeyEncoding` (`SIG-04`, `L1161-L1164`), aborting immediately on failure.
3. Evaluate `fOk = CheckECDSASignature(vchSig, vchPubKey, scriptCode, sigversion)` (`L1167`).
4. If `fOk` is true, increment `isig` and decrement `nSigsCount` (`L1169-L1172`).
5. Always increment `ikey` and decrement `nKeysCount` so each key is tested at most once (`L1173-L1174`).
6. If remaining `nSigsCount > nKeysCount`, set `fSuccess = false` and exit early without checking remaining signatures or keys (`L1179-L1180`).

When initial `nSigsCount == 0`, both loops execute zero times, `fSuccess` remains true, and no keys undergo encoding validation.

## SIG-11 `OP_CHECKMULTISIG` Cleanup, `NULLFAIL`, Dummy, and `VERIFY`

Let `K` and `M` be the initial key and signature counts. Pop `K + M + 2` items from top of stack (`while (i-- > 1)`, `L1184-L1191`).

1. The first `K + 2` pops remove `num_keys`, `pk_1` through `pk_n`, and `num_sigs` while `ikey2` decrements to `0` (`L1188-L1190`).
2. On the remaining `M` pops (`sig_1` down to `sig_m`), `ikey2` is `0`. If `fSuccess` is false, `SCRIPT_VERIFY_NULLFAIL` is set, and `stacktop(-1)` is non-empty, fail immediately with `SCRIPT_ERR_SIG_NULLFAIL` before popping that item (`L1186-L1187`). Otherwise pop it (`L1190`).

Next process the extra `dummy` element (`L1199-L1203`).

1. Guard `stack.size() >= 1` (`SCRIPT_ERR_INVALID_STACK_OPERATION`, already guaranteed by `SIG-09` step 9).
2. If `SCRIPT_VERIFY_NULLDUMMY` is set and `stacktop(-1)` is non-empty, fail with `SCRIPT_ERR_SIG_NULLDUMMY` before popping (`L1201-L1202`). Otherwise any byte vector is accepted.
3. Pop `dummy` (`L1203`).

Push `vchTrue` if `fSuccess` or `vchFalse` otherwise (`L1205`). For `OP_CHECKMULTISIGVERIFY`, pop `vchTrue` when `fSuccess` is true, else fail with `SCRIPT_ERR_CHECKMULTISIGVERIFY` (`L1207-L1213`). After every executed opcode, `EvalScript` enforces `stack.size() + altstack.size() <= MAX_STACK_SIZE` (`1000`, `src/script/script.h` L43), failing with `SCRIPT_ERR_STACK_SIZE` (`L1222-L1223`).

## SIG-12 Failure effects

On failure stop this script, report its first error and discard the entire evaluation, including stacks, counters and intermediate digest data. No UTXO or host effect is permitted. A false signature result is a normal stack value unless a rule above turns it into an error. A failed input prevents publication of the candidate block.
