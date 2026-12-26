# TASK-SCR-341 TaprootSpend

| Field | Value |
| --- | --- |
| IDs / Owner | `TASK-SCR-341`, `FMT-SCR-341`, `EV-SCR-341`, `SCR-341`, `M2 native` (witness validation) |
| Spec / Status | `B/bip-0341.mediawiki` Script validation rules, consensus, Deployed |
| Context | Mainnet and default regtest, no overrides, base flags regardless of D9, `F16 FTR` |
| Core Pin | Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` |
| Core Code | `C/src/script/interpreter.cpp#L1872-L1915`, `C/src/script/interpreter.cpp#L1917-L2000` (lines 1918-1943 omitted) |

## Applicability and Exclusions

Pure rule-level dispatch for spending a 32-byte SegWit v1 program `q` with `SCRIPT_VERIFY_WITNESS` enabled. Excludes non-v1 or non-32-byte programs, non-consensus policy flags (`DISCOURAGE_UPGRADABLE_TAPROOT_VERSION`, `DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM`, annex standardness), Schnorr checks, sighash construction, and BIP342 execution. Wrapped v1 takes the forward-compatible exit after upstream P2SH checks. Valid projected dispatch never implies full historical chain validity.

## Dependencies

Upstream supplies witness extraction, `SCRIPT_VERIFY_WITNESS`, and caller-derived `taprootEnabled` (`SCRIPT_VERIFY_TAPROOT`) from TASK-SCR-FLAGS, independently of BIP9 reporting. Use C/src/script/script.h#L56-L58, C/src/script/interpreter.h#L236-L249 and C/src/pubkey.cpp#L257-L263. Independent script-path commitment verification is represented by `commitmentOk`. Downstream key-path (`action=1`) runs BIP340 Schnorr and BIP341 sighash over spent outputs and annex hash (`HashWriter << annex`), with no key-path signature qualification at dispatch. Downstream Tapscript (`action=2`) runs linked BIP342 with initial stack, `script`, `tapleaf_hash`, annex state, and original witness serialized size plus `VALIDATION_WEIGHT_OFFSET` (50, C/src/script/script.h#L64-L64).

## FMT-SCR-341 Contract

Deterministic v1 test frame, little-endian fixed-width integers, raw hash bytes unless specified, max `8000009` bytes, no trailing bytes.

- `version u8` (`1`), `network u8` (`0` mainnet, `1` default regtest)
- `taprootEnabled u8`, `isP2SH u8`, `commitmentOk u8` (each `0` or `1`, `commitmentOk` models script-path commitment only)
- `itemCount u32` (`<= 1000000`), then `itemCount` items of `len u32` (`<= 4000000`) plus `len` raw bytes

Pure output with zero host calls or state mutation (hex tags). Success returns `00 <action u8> <annexRemoved u8>` (`action` `0` forward-compatible success, `1` verify key-path, `2` execute Tapscript, `3` unknown leaf success). Failure returns `01` framing/domain error, `02` empty witness, `03` missing context (unused), `04` future time (unused), `05` malformed control length, `06` commitment false.

## Normative Clauses and Precedence

- `R-SCR-341-01` Validate envelope, `{0,1}` booleans, bounds, max `8000009` bytes, and exact EOF first, else return `01`.
- `R-SCR-341-02` If `taprootEnabled==0` or `isP2SH==1`, return `00 00 00` before inspecting witness items or `commitmentOk`.
- `R-SCR-341-03` If `itemCount==0`, return `02`.
- `R-SCR-341-04` If `itemCount>=2` and last item is non-empty with first byte `0x50`, pop annex `a` (`annexRemoved=1`), else `annexRemoved=0`.
- `R-SCR-341-05` Let `rem=itemCount-annexRemoved`. If `rem==1`, return `00 01 <annexRemoved>`, ignoring `commitmentOk` and signature length.
- `R-SCR-341-06` If `rem>=2`, pop `control` (last) then `script` `s` (second-to-last), leaving initial script stack. Require `33<=len(control)<=4129` and `(len(control)-33)%32==0` (`m` in `0..128`), else return `05`.
- `R-SCR-341-07` Full BIP341 script-path requires on-curve `P=lift_x(p)` for `p=control[1..33]`, leaf version `v=control[0]&0xfe`, `k_0=hash_TapLeaf(v||compact_size(len(s))||s)`, `m` 32-byte siblings `e_j` merged lexicographically via `hash_TapBranch(k_j||e_j)` when `k_j<e_j` else `hash_TapBranch(e_j||k_j)`, `t=hash_TapTweak(p||k_m)<secp256k1_order`, `x(P+tG)==q`, and `y(P+tG)%2==(control[0]&1)`. If `commitmentOk==0`, return `06`.
- `R-SCR-341-08` On verified script path, return `00 02 <annexRemoved>` if `(control[0]&0xfe)==0xc0` (BIP342), else `00 03 <annexRemoved>`.

## Failure Classes and Invariants

Local dispatch failures (`01`) cover framing/domain errors. Consensus failures (`02`, `05`, `06`) reject invalid spends. Operational failures cannot occur. Invariants enforce `annexRemoved==0` when `action==0`, control-length and commitment checks before leaf dispatch, and commitment enforcement on unknown leaves.

## Field Annotations

- Positive key-path (`taprootEnabled=1`, `isP2SH=0`, `itemCount=2`, last item `0x50...` stripped, 1 item left)
- Positive script-path (`taprootEnabled=1`, `isP2SH=0`, `commitmentOk=1`, `len(control)=33`, `control[0]=0xc0` Tapscript or `0xc2` unknown leaf)
- Negative shapes (`itemCount=0` empty, `len(control)=34` bad control, `commitmentOk=0` mismatch, `network=2` or trailing byte invalid frame)

## Proof Obligations (`EV-SCR-341`)

Cover `S1` valid control versus changed Merkle path and sibling ordering, annex boundary (1-item `0x50` non-annex versus `>=2` items) and spent-outputs sighash handoff, disabled/P2SH bypass precedence, unknown-leaf commitment check, and frame limits (feature_taproot.py).
