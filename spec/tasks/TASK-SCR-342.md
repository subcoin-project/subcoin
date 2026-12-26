# TASK-SCR-342 Tapscript Pre-Scan and BIP342 Execution

## Metadata

- Task `TASK-SCR-342` Contract v1 (M2 native consensus rule function)
- Owner witness validation
- Evidence `EV-SCR-342` (S1 valid and exhausted budget, separate `OP_SUCCESSx` cases)
- Status `Deployed` per `B/bip-0342.mediawiki` (Taproot F16 FTR)
- Context `mainnet` (`0x00`) and default `regtest` (`0x01`), no parameter overrides
- Dependencies Taproot commitment verification, BIP340, BIP341, BIP141 P2WSH, BIP65, BIP112
- Applicability Taproot witness v1 script-path spends with leaf version `0xc0`
- Exclusions Non-consensus policy flags (`SCRIPT_VERIFY_DISCOURAGE_OP_SUCCESS`, `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_PUBKEYTYPE`, `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_TAPROOT_VERSION`), key-path spends, unknown leaf versions, full Bitcoin messages, host I/O
- Core pin `C` Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`
- Core locations `C/src/script/interpreter.cpp#L353-L385`, `C/src/script/interpreter.cpp#L610-L628`, `C/src/script/interpreter.cpp#L1832-L1870`, `C/src/script/interpreter.cpp#L1974-L1989`, `C/src/script/script.cpp#L313-L371`, `C/src/script/interpreter.cpp#L418-L418`, feature_taproot.py

## FMT-SCR-342 Frame Contract

Pure test-only deterministic little-endian frame with raw script bytes and no trailing bytes.

Input fields
- `version` `u8` fixed `0x01`
- `network` `u8` in `{0x00 mainnet, 0x01 default regtest}`
- `initialStackCount` `u32` in `0..=1000000`
- `largestItemLen` `u32` in `0..=4000000` (`0` required when `initialStackCount == 0`)
- `scriptLen` `u32` in `0..=4000000`
- `script` raw bytes of exact length `scriptLen`

Output tags in hex
- `00 00` consensus pre-scan passed, execute Tapscript
- `00 01` consensus unconditional pass on first reached `OP_SUCCESSx`
- `01` local dispatch failure (invalid envelope, length, domain, or trailing bytes)
- `02` consensus failure (truncated push before any `OP_SUCCESSx`)
- `03` reserved missing required context (unemitted by this projection)
- `04` reserved future time (unemitted by this projection)
- `05` consensus failure (`initialStackCount > 1000` with no `OP_SUCCESSx`)
- `06` consensus failure (`largestItemLen > 520` with no `OP_SUCCESSx`)

## Normative Clauses

- `R-SCR-342-01` Return `01` if byte length != `14 + scriptLen`, `version != 1`, `network` not in `{0, 1}`, `initialStackCount > 1000000`, `largestItemLen > 4000000`, `scriptLen > 4000000`, or `initialStackCount == 0` with `largestItemLen != 0`.
- `R-SCR-342-02` Pre-scan `script` linearly from offset `0` to `scriptLen` before checking stack limits.
- `R-SCR-342-03` Decode pushes without scanning payload bytes (`0x00..=0x4b` skips `op` bytes, `0x4c` reads `u8`, `0x4d` reads LE `u16`, `0x4e` reads LE `u32`), skip complete pushes over `520` bytes during pre-scan, and return `02` if length or payload bytes exceed remaining `script`.
- `R-SCR-342-04` Match `OP_SUCCESSx` on decimal `80` (`0x50`), `98` (`0x62`), `126..=129` (`0x7e..=0x81`), `131..=134` (`0x83..=0x86`), `137..=138` (`0x89..=0x8a`), `141..=142` (`0x8d..=0x8e`), `149..=153` (`0x95..=0x99`), and `187..=254` (`0xbb..=0xfe`), excluding `186` (`0xba`) and `255` (`0xff`).
- `R-SCR-342-05` Stop immediately on the first reached `OP_SUCCESSx` and return `00 01` despite invalid stack limits or trailing malformed pushes.
- `R-SCR-342-06` Without `OP_SUCCESSx`, return `05` if `initialStackCount > 1000`, else return `06` if `largestItemLen > 520`, else return `00 00`.
- `R-SCR-342-07` Never infer whole-script or full historical validity from a `00 00` pre-scan result.
- `R-SCR-342-08` Caller dispatches `SigVersion::TAPSCRIPT` only after Taproot commitment verification succeeds and `(control[0] & 0xfe) == 0xc0`, initializing `validation_weight_left = serialized_witness_stack_bytes + 50` (including `CompactSize` count), while other leaf versions succeed unconditionally.
- `R-SCR-342-09` Full execution follows BIP141 P2WSH with BIP65 and BIP112, requiring `EvalScript` success, final stack size `1` (cleanstack), and truthy top item unless an earlier OP_SUCCESSx exits successfully.
- `R-SCR-342-10` `OP_CHECKMULTISIG` and `OP_CHECKMULTISIGVERIFY` fail immediately when executed and are ignored in unexecuted branches.
- `R-SCR-342-11` `OP_IF` and `OP_NOTIF` enforce consensus `MINIMALIF` (stack size >= `1`, top item empty or single byte `0x01`).
- `R-SCR-342-12` `OP_CHECKSIG` and `OP_CHECKSIGVERIFY` pop `pubkey` and `sig` (requiring 2 items), while `OP_CHECKSIGADD` (`0xba`) pops `pubkey`, `CScriptNum` `n` (at most 4 bytes), and `sig` (requiring 3 items).
- `R-SCR-342-13` Empty `pubkey` fails immediately, 32-byte `pubkey` with non-empty `sig` requires valid BIP340 Schnorr verification, and other non-empty `pubkey` sizes pass without verification.
- `R-SCR-342-14` Non-empty `sig` subtracts `50` from `validation_weight_left` (failing immediately if `< 0`, checked before empty `pubkey` in Core with identical consensus rejection), consuming both arguments without pushing a result on successful `OP_CHECKSIGVERIFY`, pushing `0x01` for `OP_CHECKSIG`, and pushing `n + 1` for `OP_CHECKSIGADD`, whereas empty `sig` fails `OP_CHECKSIGVERIFY`, pushes empty vector for `OP_CHECKSIG`, and pushes `n` for `OP_CHECKSIGADD`.
- `R-SCR-342-15` Tapscript has no 10000-byte script or 201-opcode limit and charges its signature operations to its own budget. The block limit still applies to other sigops. Keep the 1000 combined stack-plus-altstack cap after every executed opcode and 520-byte item cap on initial stack and pushes.
- `R-SCR-342-16` Signature extension uses BIP341 `ext_flag = 1` and `ext = tapleaf_hash(32) || key_version(0x00, 1) || codesep_pos(4 LE)` where `codesep_pos` is `0xffffffff` or the 0-based opcode index of the last executed `OP_CODESEPARATOR` (multi-byte pushes count as 1, parsed unexecuted opcodes count).
- `R-SCR-342-17` For a 32-byte key with non-empty signature, a 64-byte `sig` verifies under `hash_type = 0x00`, 65-byte `sig` requires `sig[64]` in {01,02,03,81,82,83} per TD-04 and verifies `sig[0..64]` under `hash_type = sig[64]`, and all other non-empty `sig` lengths fail.

## Predicate, State, and Effects

Pure deterministic predicate evaluating framing (`01`), then linear pre-scan (`02` on truncation, `00 01` on first `OP_SUCCESSx`), then `initialStackCount > 1000` (`05`), then `largestItemLen > 520` (`06`), else `00 00`. Invariants enforce exact frame length `14 + scriptLen`, zero `largestItemLen` on zero stack count, overflow-safe remaining-byte push bounds, and non-inspection of push payloads. No state mutation, no host calls, no operational failures.

## Field Annotation Examples

- Positive `OP_SUCCESSx` fields `version=1, network=0, initialStackCount=1001, largestItemLen=521, script=[0x50, 0x4c]` illustrate `OP_SUCCESSx` taking precedence over stack limits and trailing truncated push.
- Positive execute fields `version=1, network=1, initialStackCount=2, largestItemLen=65, script=[0x01, 0x50]` illustrate `0x50` inside a 1-byte push payload skipped without triggering `OP_SUCCESSx`.
- Negative envelope fields `version=1, network=0, initialStackCount=0, largestItemLen=1, script=[]` illustrate invalid `largestItemLen` for empty initial stack.
- Negative pre-scan fields `version=1, network=0, initialStackCount=0, largestItemLen=0, script=[0x4c, 0x02, 0xaa]` illustrate a truncated push before any `OP_SUCCESSx`.

## Proof Obligations

- `EV-SCR-342` Verify all `OP_SUCCESSx` boundaries and non-success neighbors (`0xba`, `0xff`), push skipping, truncation precedence, stack count before item size ordering, and full BIP342 execution obligations including valid and exhausted sigop budget, `MINIMALIF`, disabled multisig, and `codesep_pos` tracking.
