# TASK-SCR-BASE

| Field | Value |
| --- | --- |
| Task ID | `TASK-SCR-BASE` |
| Format ID | `FMT-SCR-BASE` |
| Evidence ID | `EV-SCR-BASE` |
| Owner | Script validation |
| Stage | `M1b` static sigop projection and `M2` native script obligations (severity `S1`) |
| Core Pin | `C` is Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` |
| Core Locations | `C/src/script/interpreter.cpp#L418-L655`, `C/src/script/interpreter.cpp#L1070-L1128`, `C/src/script/interpreter.cpp#L1218-L1245`, `C/src/script/interpreter.cpp#L2002-L2114`, `C/src/script/script.cpp#L159-L205`, `C/src/script/script.cpp#L313-L363`, `C/src/script/script.h#L27-L57`, `C/src/consensus/tx_verify.cpp#L112-L158`. Reference corpus `C/src/test/data/script_tests.json`. |
| Status | Normative v1 rule specification and static sigop test projection. No claim of full script coverage. |
| Applicability | `mainnet` (`0x00`) and default `regtest` (`0x01`) with no parameter overrides |
| Activation Context | Apply TASK-SCR-FLAGS for each non-genesis candidate by height and block hash. MINIMALDATA, MINIMALIF for witness v0, CLEANSTACK as a flag, CONST_SCRIPTCODE, SIGPUSHONLY, NULLFAIL, LOW_S, STRICTENC and WITNESS_PUBKEYTYPE are outside these block flags. Witness programs independently require one true result. |
| Inputs | For `FMT-SCR-BASE`, v1 envelope plus `u32` `scriptLen` and raw `scriptBytes`. For full `M2` validation, `scriptSig`, `scriptPubKey`, optional `witness`, `script_verify_flags`, and `BaseSignatureChecker`. |
| Dependencies | `BaseSignatureChecker`, legacy and BIP143 sighash, secp256k1 ECDSA verification, `SCRIPT_VERIFY_*` flag schedule, BIP141 `VerifyWitnessProgram`, and BIP65/BIP112 locktime checks |
| Purity and Effects | Pure deterministic function with no host calls, no external I/O, and no state mutation |

## Normative Clauses

- `R-SCR-BASE-01` Instruction parsing (`C/src/script/script.cpp#L313-L363`) reads one opcode byte, treats `0x00` through `0x4b` as direct push lengths, reads little-endian lengths of 1, 2, or 4 bytes for `OP_PUSHDATA1` (`0x4c`), `OP_PUSHDATA2` (`0x4d`), and `OP_PUSHDATA4` (`0x4e`), requires enough remaining bytes for length and payload, and returns false on any truncation.
- `R-SCR-BASE-02` Resource limits in `BASE` and `WITNESS_V0` (`C/src/script/interpreter.cpp#L428-L455`, `C/src/script/interpreter.cpp#L1221-L1223`, `C/src/script/script.h#L28-L43`) reject scripts exceeding 10000 bytes (`SCRIPT_ERR_SCRIPT_SIZE`), push payloads exceeding 520 bytes (`SCRIPT_ERR_PUSH_SIZE`), non-push opcode counts above 201 where every `opcode > OP_16` increments `nOpCount` (`SCRIPT_ERR_OP_COUNT`), and combined `stack.size() + altstack.size()` exceeding 1000 after each instruction (`SCRIPT_ERR_STACK_SIZE`).
- `R-SCR-BASE-03` Unconditional parse-time rejections (`C/src/script/interpreter.cpp#L457-L476`) fail immediately even inside inactive branches for the 15 disabled opcodes (`OP_CAT`, `OP_SUBSTR`, `OP_LEFT`, `OP_RIGHT`, `OP_INVERT`, `OP_AND`, `OP_OR`, `OP_XOR`, `OP_2MUL`, `OP_2DIV`, `OP_MUL`, `OP_DIV`, `OP_MOD`, `OP_LSHIFT`, `OP_RSHIFT`) with `SCRIPT_ERR_DISABLED_OPCODE` and for `OP_CODESEPARATOR` in `BASE` when `SCRIPT_VERIFY_CONST_SCRIPTCODE` is set with `SCRIPT_ERR_OP_CODESEPARATOR`.
- `R-SCR-BASE-04` Skipped opcodes in inactive branches (`C/src/script/interpreter.cpp#L440-L483`) where `fExec` (`vfExec.all_true()`) is false still undergo `GetOp` decoding, 520-byte push checks, `nOpCount` accounting for `opcode > OP_16`, disabled-opcode checks, `CONST_SCRIPTCODE` checks, and post-step stack-size checks, and must reject OP_VERIF or OP_VERNOTIF even while inactive (C/src/script/script.h#L106-L107, C/src/script/interpreter.cpp#L482-L485 and C/src/script/interpreter.cpp#L1217-L1219). Only `OP_IF`, `OP_NOTIF`, `OP_ELSE`, and `OP_ENDIF` execute control logic.
- `R-SCR-BASE-05` Conditionals (`C/src/script/interpreter.cpp#L603-L651`, `C/src/script/interpreter.cpp#L1235-L1236`) push `false` onto `vfExec` for skipped `OP_IF` or `OP_NOTIF`, pop and test the top stack item via `CastToBool` when active, under optional policy enforce `SCRIPT_VERIFY_MINIMALIF` in `WITNESS_V0` (empty vector or single byte `0x01`), toggle `vfExec` top on `OP_ELSE`, pop `vfExec` on `OP_ENDIF`, and reject empty-stack `OP_ELSE`/`OP_ENDIF` or non-empty `vfExec` at script end with `SCRIPT_ERR_UNBALANCED_CONDITIONAL`.
- `R-SCR-BASE-06` Active pushes (`C/src/script/interpreter.cpp#L478-L513`) enforce `CheckMinimalPush` under `SCRIPT_VERIFY_MINIMALDATA` for `0x00` through `OP_PUSHDATA4` (`SCRIPT_ERR_MINIMALDATA`, C/src/script/script.cpp#L373-L394), while `OP_1NEGATE` and `OP_1` through `OP_16` push minimal `CScriptNum` bytes directly without calling `CheckMinimalPush`.
- `R-SCR-BASE-07` Numeric operands (`C/src/script/interpreter.cpp#L1093`, `C/src/script/interpreter.cpp#L1116`, `C/src/script/interpreter.cpp#L1226-L1229`) decode through `CScriptNum` with `fRequireMinimal` and map `scriptnum_error` to `SCRIPT_ERR_SCRIPTNUM` (default 4-byte limit, 5-byte `CLTV`/`CSV` limit, and little-endian sign-magnitude encoding per C/src/script/script.h#L243-L268 and C/src/script/script.h#L375-L387).
- `R-SCR-BASE-08` Stacks and opcode dispatch (`C/src/script/interpreter.cpp#L425-L426`, `C/src/script/interpreter.cpp#L1084-L1087`, `C/src/script/interpreter.cpp#L1218-L1219`) maintain `stack`, `altstack`, and `vfExec`, reject `OP_CHECKSIGADD` in `BASE` and `WITNESS_V0` with `SCRIPT_ERR_BAD_OPCODE`, and reject unhandled active opcodes with `SCRIPT_ERR_BAD_OPCODE` (stack, arithmetic, crypto, `OP_VERIFY`, and locktime bodies at `C/src/script/interpreter.cpp#L528-L599` and `C/src/script/interpreter.cpp#L656-L1069` — full opcode mapping pending).
- `R-SCR-BASE-09` Signature and multisig execution (`C/src/script/interpreter.cpp#L1070-L1128`) delegates `OP_CHECKSIG` and `OP_CHECKSIGVERIFY` to `EvalChecksig`, caps `OP_CHECKMULTISIG` and `OP_CHECKMULTISIGVERIFY` key counts to `0..20` (`SCRIPT_ERR_PUBKEY_COUNT`), adds `nKeysCount` to `nOpCount` against 201 (`SCRIPT_ERR_OP_COUNT`), and delegates signature verification to `checker` (`EvalChecksig`, multisig dummy pop, `NULLDUMMY`, `NULLFAIL`, `DERSIG`, `LOW_S`, `STRICTENC`, `WITNESS_PUBKEYTYPE`, and sighash rules at `C/src/script/interpreter.cpp#L1129-L1217` — full opcode mapping pending).
- `R-SCR-BASE-10` Sequential evaluation and final truth (`C/src/script/interpreter.cpp#L2002-L2031`) check push-only on `scriptSig` first only under the optional SIGPUSHONLY flag, evaluate `scriptSig` then `scriptPubKey` in `BASE` on the same stack without concatenation, copy the post-`scriptSig` stack when `SCRIPT_VERIFY_P2SH` is set, and require a non-empty stack whose top item satisfies `CastToBool` (`SCRIPT_ERR_EVAL_FALSE`, C/src/script/interpreter.cpp#L36-L49, false for all zero or all zero except final 0x80).
- `R-SCR-BASE-11` P2SH, witness-v0, and cleanstack flow (`C/src/script/interpreter.cpp#L2035-L2114`) requires empty `scriptSig` for bare witness programs (`SCRIPT_ERR_WITNESS_MALLEATED`), requires push-only `scriptSig` for P2SH before restoring `stackCopy`, popping and running redeemScript in `BASE`, and checking final truth, requires `scriptSig` equal to a single push of redeemScript for P2SH witness programs (`SCRIPT_ERR_WITNESS_MALLEATED_P2SH`), enforces `stack.size() == 1` under `SCRIPT_VERIFY_CLEANSTACK` (which asserts `P2SH` and `WITNESS` flags), and rejects unexpected witness data (C/src/script/interpreter.cpp#L1917-L1946 and C/src/script/interpreter.cpp#L2110-L2119 when WITNESS is enabled).
- `R-SCR-BASE-12` Static sigop scanning (`C/src/script/script.cpp#L159-L181`) iterates `GetScriptOp` sequentially over raw script bytes, counts sigops even in inactive conditional branches, terminates cleanly before any malformed push with no script rejection, adds 1 for `OP_CHECKSIG` (`0xac`) or `OP_CHECKSIGVERIFY` (`0xad`), and adds `lastOpcode - 0x50` for `OP_CHECKMULTISIG` (`0xae`) or `OP_CHECKMULTISIGVERIFY` (`0xaf`) when `fAccurate` is true and `lastOpcode` lies in `OP_1..OP_16` (`0x51..0x60`), else adds 20.
- `R-SCR-BASE-13` Consensus sigop usage (`C/src/script/script.cpp#L183-L205`, `C/src/consensus/tx_verify.cpp#L112-L158`) applies `legacyCount` (`fAccurate = false`) across every input `scriptSig` and output `scriptPubKey` scaled by `WITNESS_SCALE_FACTOR`, applies `accurateCount` (`fAccurate = true`) to the final pushed redeemScript of P2SH inputs (returning 0 if `scriptSig` fails `GetOp` or contains `opcode > OP_16`) scaled by `WITNESS_SCALE_FACTOR`, and applies `accurateCount` unscaled to witness-v0 P2WSH scripts (C/src/consensus/consensus.h#L17-L21, C/src/script/interpreter.cpp#L2124-L2156). With WITNESS enabled count P2WPKH as one. Count only legacy for coinbase. Gate P2SH counting on its flag. Limit total block cost to 80000.
- `R-SCR-BASE-14` Boundaries and precedence in `FMT-SCR-BASE` validate the v1 envelope (`version == 1`, `network in {0, 1}`, `scriptLen <= 1000000`, exact total byte length `6 + scriptLen`) strictly before scanning, return only `01` on any framing error, and otherwise return `00` with `legacyCount` and `accurateCount`.
- `R-SCR-BASE-15` Non-inference boundary dictates that a `00` result from `FMT-SCR-BASE` establishes static sigop counts only and never implies script validity, P2SH push-only validity, witness-v0 satisfaction, transaction validity, or historical block validity.

## FMT-SCR-BASE Test Projection

`FMT-SCR-BASE` is a v1 deterministic test-only projection for static sigop accounting. It does not execute scripts, enforce `MAX_SCRIPT_SIZE`, enforce push limits, or verify signatures. All multi-byte integers are fixed-width little-endian. All output status tags are hex.

| Direction | Field | Type | Domain and Rules |
| --- | --- | --- | --- |
| Input | `version` | `u8` | Must equal `0x01` |
| Input | `network` | `u8` | Must equal `0x00` (mainnet) or `0x01` (default regtest), no overrides |
| Input | `scriptLen` | `u32` LE | Must satisfy `0 <= scriptLen <= 1000000` |
| Input | `scriptBytes` | `byte[scriptLen]` | Exact `scriptLen` bytes with no trailing bytes beyond `6 + scriptLen` |
| Output | `tag = 00` | `u8` + `u32` LE + `u32` LE | `00` followed by `legacyCount` (`GetSigOpCount(false)`) then `accurateCount` (`GetSigOpCount(true)`), 9 bytes total |
| Output | `tag = 01` | `u8` | Local dispatch failure for bad version, bad network, `scriptLen > 1000000`, truncated input, or trailing bytes |
| Output | `tag = 02` | unused | Reserved for consensus predicate failure, never emitted by static sigop scan |
| Output | `tag = 03` | unused | Reserved for missing required context, never emitted by static sigop scan |
| Output | `tag = 04` | unused | Reserved for future time, never emitted by static sigop scan |

### Predicate, Invariants, and Failure Separation

- Predicate accepts any well-formed frame and computes `(GetSigOpCount(false), GetSigOpCount(true))` over `scriptBytes`.
- Invariants guarantee `accurateCount <= legacyCount <= scriptLen * 20 <= 20000000` (no `u32` overflow), identical counts for `network` `0x00` and `0x01`, and zero mutation of external state.
- Failure separation isolates local dispatch errors (`01`) from consensus script execution errors (`02`, absent here because malformed pushes stop scanning cleanly), missing-context errors (`03`), future-time errors (`04`), and external operational failures (harness I/O or out-of-memory, outside the wire contract).

## Illustrative Field Annotations

| Case | Input Field Annotation | Output Field Annotation |
| --- | --- | --- |
| Positive standard scan | `version = 0x01`, `network = 0x00`, `scriptLen = 0x00000002`, `scriptBytes = 0x51 0xae` (`OP_1`, `OP_CHECKMULTISIG`) | `tag = 0x00`, `legacyCount` (`u32` LE), `accurateCount` (`u32` LE) |
| Positive truncated internal push | `version = 0x01`, `network = 0x01`, `scriptLen = 0x00000003`, `scriptBytes = 0x4c 0x05 0xac` (`OP_PUSHDATA1` declaring 5 bytes with 1 remaining) | Scan stops before `0x4c`, returns `tag = 0x00`, `legacyCount` (`u32` LE), `accurateCount` (`u32` LE) |
| Negative bad version | `version = 0x02`, `network = 0x00`, `scriptLen = 0x00000000` | `tag = 0x01` only |
| Negative bad network | `version = 0x01`, `network = 0x02`, `scriptLen = 0x00000000` | `tag = 0x01` only |
| Negative length bound | `version = 0x01`, `network = 0x00`, `scriptLen = 0x000f4241` (1000001) | `tag = 0x01` only |
| Negative trailing byte | `version = 0x01`, `network = 0x00`, `scriptLen = 0x00000001`, `scriptBytes = 0xac 0xac` | `tag = 0x01` only |

## Proof Obligations, Exclusions, and Test Requirements

### Proof Obligations

- Prove `GetScriptOp` terminates in linear time for every input up to 1000000 bytes with zero out-of-bounds reads or integer wraparound.
- Prove `accurateCount <= legacyCount <= 20 * scriptLen` holds for all byte sequences.
- Prove scan parity against `C/src/script/script.cpp#L159-L181` and `C/src/script/script.cpp#L313-L363`.
- For `M2` full execution, prove `EvalScript` and `VerifyScript` parity against `C/src/script/interpreter.cpp` across all opcodes, error codes, and `script_verify_flags`.

### Exclusions

- `FMT-SCR-BASE` excludes script execution, stack and arithmetic opcodes, `CScriptNum` checks, hash opcodes, `CLTV`/`CSV`, `OP_CODESEPARATOR` slicing, ECDSA verification, legacy and BIP143 sighash, `VerifyWitnessProgram`, P2SH `scriptSig` redeemScript extraction (`GetSigOpCount(scriptSig)`), Tapscript (`BIP342`, `OP_CHECKSIGADD`, validation weight), and block-level sigop cost limits.
- Open before D01 exit. Specify and test each stack, numeric, hash, signature and witness dispatch path against the pinned reference. The static scanner cannot close these obligations.

### Test Requirements

- Verify `01` rejection for bad `version`, bad `network`, `scriptLen > 1000000`, short payloads, and trailing bytes.
- Verify empty script, `OP_CHECKSIG`, `OP_CHECKSIGVERIFY`, and `OP_CHECKMULTISIG`/`OP_CHECKMULTISIGVERIFY` preceded by `OP_0`, `OP_1`, `OP_16`, `OP_1NEGATE`, and pushdata `0x01 0x01`.
- Verify sigops inside unexecuted `OP_0 OP_IF ... OP_ENDIF` branches are counted while sigop bytes inside `0x01`..`OP_PUSHDATA4` payloads are skipped.
- Verify truncated direct pushes and truncated `OP_PUSHDATA1`/`2`/`4` headers or payloads halt scanning before the faulty opcode without discarding earlier counts.
- Verify scripts larger than `MAX_SCRIPT_SIZE` (10000) up to 1000000 bytes scan cleanly, and require full `M2` interpreter differential tests against `C/src/test/data/script_tests.json`.
