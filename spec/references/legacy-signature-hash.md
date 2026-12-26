# Legacy Signature Hash and ECDSA Verification

## SH-01 Scope, Pin, and Rule Classification

This specification defines legacy signature digest serialization (`SigVersion::BASE`) and ECDSA verification decisions for mainnet and default regtest without overrides. Every consensus citation pins Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

Consensus rules decide block validity. Policy rules (`SCRIPT_VERIFY_LOW_S`, `SCRIPT_VERIFY_STRICTENC`) restrict relay without altering base consensus. Local test conventions (`src/test/sighash_tests.cpp` lines 27-32, 122-162) exercise arbitrary signed 32-bit `nHashType` values and an out-of-range `nIn` fallback absent from consensus.

## SH-02 Hash Type Bits and Mode Combinations

Constants define `SIGHASH_ALL = 0x01`, `SIGHASH_NONE = 0x02`, `SIGHASH_SINGLE = 0x03`, and `SIGHASH_ANYONECANPAY = 0x80` (`src/script/interpreter.h` lines 29-39). Serialization decodes `base = nHashType & 0x1f` and `acp = (nHashType & 0x80) != 0` (`src/script/interpreter.cpp` lines 1265-1269). Any `base` except `0x02` or `0x03` serializes as `ALL` (including `0x00`, `0x04..0x1f`, and undefined upper bits), while the unmodified 32-bit `nHashType` enters the preimage.

| `base` | `acp` | Serialized inputs | Other `nSequence` | Serialized outputs |
| --- | --- | --- | --- | --- |
| `0x01` or other (`ALL`) | false | all `vin` | original | all `vout` |
| `0x02` (`NONE`) | false | all `vin` | `0x00000000` | none (`0`) |
| `0x03` (`SINGLE`) | false | all `vin` | `0x00000000` | `0..nIn` (`0..nIn-1` null) |
| `0x01` or other (`ALL`) | true | `vin[nIn]` only | n/a | all `vout` |
| `0x02` (`NONE`) | true | `vin[nIn]` only | n/a | none (`0`) |
| `0x03` (`SINGLE`) | true | `vin[nIn]` only | n/a | `0..nIn` (`0..nIn-1` null) |

## SH-03 Bounds and the `SIGHASH_SINGLE` Historical Bug

Consensus `SignatureHash` asserts `nIn < txTo.vin.size()` (`src/script/interpreter.cpp` line 1602). Out-of-range `nIn` violates a caller precondition in consensus, whereas local test helper `SignatureHashOld` returns `uint256::ONE` (`src/test/sighash_tests.cpp` lines 29-32).

Under `SigVersion::BASE`, when `(nHashType & 0x1f) == 0x03` and `nIn >= txTo.vout.size()`, computation returns `uint256::ONE` immediately without hashing, with or without `SIGHASH_ANYONECANPAY` (`src/script/interpreter.cpp` lines 1604-1612). Verification proceeds against that constant 32-byte digest (`0x01` followed by thirty-one `0x00` bytes, reversed Core hex `0000000000000000000000000000000000000000000000000000000000000001`).

## SH-04 `scriptCode` Serialization and `OP_CODESEPARATOR`

The caller supplies `scriptCode` after script-level slicing and signature deletion. `SerializeScriptCode` (`src/script/interpreter.cpp` lines 1272-1292) walks `scriptCode` with instruction decoding (`GetOp`), never raw byte scans, preserving `0xab` inside pushdata. Pass one counts opcode-level `OP_CODESEPARATOR` (`0xab`) bytes (`nCodeSeparators`) and writes `CompactSize(len(scriptCode) - nCodeSeparators)`. Pass two emits every byte span before each `OP_CODESEPARATOR` opcode, then trailing bytes up to the final `GetOp` iterator position.

For a malformed suffix the cursor advances over the opcode. Consume a length field only if fully present. If the declared data is unavailable, leave the cursor before those data bytes. For example 51ab4c03ff serializes as 04514c03 and ab4d01 as 024d. Preserve the declared length prefix even when the emitted suffix is shorter. These digest helper examples do not authorize a malformed input script.

## SH-05 Legacy Preimage Wire Layout and Digest

`CTransactionSignatureSerializer` (`src/script/interpreter.cpp` lines 1296-1343) emits non-witness wire bytes (`src/test/sighash_tests.cpp` line 82), omitting SegWit marker, flag, and witness data, then `SignatureHash` appends `nHashType` (`src/script/interpreter.cpp` lines 1661-1676).

1. `txTo.version` (4 bytes LE).
2. Input count as `CompactSize` (`1` if `acp`, else `len(vin)`).
3. For each serialized input (`nInput = nIn` if `acp`, else `0..len(vin)-1`), write `prevout` (32-byte txid, 4-byte LE `vout`), `SerializeScriptCode` if `nInput == nIn` else `0x00`, and `0x00000000` if `nInput != nIn` and (`NONE` or `SINGLE`) else `nSequence` (4 bytes LE).
4. Output count as `CompactSize` (`0` if `NONE`, `nIn + 1` if `SINGLE`, else `len(vout)`).
5. For each output `0..nOutputs-1`, write null output (`0xffffffffffffffff`, `0x00`) if `SINGLE` and `nOutput != nIn`, else `nValue` (8 bytes LE), `CompactSize(len(scriptPubKey))`, and `scriptPubKey`.
6. `txTo.nLockTime` (4 bytes LE).
7. `nHashType` (4 bytes LE signed two's-complement `int32`, zero-extended from the trailing unsigned signature byte in script execution).

The final digest is raw 32-byte `SHA256(SHA256(preimage))`. `SigHashCache` (`src/script/interpreter.cpp` lines 1572-1597, 1617-1621, 1670-1672) is a midstate optimization with no observable difference.

## SH-06 Strict DER and Lax ECDSA Parsing

Consensus splits DER enforcement at BIP 66 (`src/pubkey.cpp` lines 35-44). Under active `SCRIPT_VERIFY_DERSIG`, the script caller rejects non-strict DER beforehand. Without `SCRIPT_VERIFY_DERSIG`, lax parsing governs.

`ecdsa_signature_parse_der_lax` (`src/pubkey.cpp` lines 45-185) parses `vchSig` after removing the trailing sighash byte. It requires tag `0x30` and a sequence length field (ignoring the length value while bounds-checking and skipping any long-form length bytes), tag `0x02` plus R length and bytes, then tag `0x02` plus S length and bytes, ignoring trailing bytes. Long-form R or S lengths strip leading `0x00` length bytes and return `0` if 4 or more length bytes remain or bounds exceed `inputlen`. Leading `0x00` value bytes in R and S are stripped, high sign bits are unsigned magnitude bytes, and values over 32 bytes or rejected by `secp256k1_ecdsa_signature_parse_compact` overwrite the signature with 64 zero bytes so verification fails. Structural failures return `0` and fail immediately.

## SH-07 High-S Normalization, Pubkey Parsing, and Verify Decision

`VerifyECDSASignature` calls `pubkey.Verify(sighash, vchSig)` (`src/script/interpreter.cpp` lines 1680-1683). Require a valid encoded key length and prefix, then follow `src/pubkey.cpp` lines 283-298 using the trusted libsecp256k1 API.

1. Call `secp256k1_ec_pubkey_parse` on `pubkey`, accepting valid 33-byte compressed (`0x02`, `0x03`), 65-byte uncompressed (`0x04`), and 65-byte hybrid (`0x06`, `0x07` matching y-parity) points. Failure returns `false`. STRICTENC policy rejects hybrid encodings. WITNESS_PUBKEYTYPE policy requires compressed keys for witness v0. Neither is selected by TASK-SCR-FLAGS.
2. Parse `vchSig` with `ecdsa_signature_parse_der_lax` (SH-06), returning `false` on `0`.
3. Call `secp256k1_ecdsa_signature_normalize` in place. Because `secp256k1_ecdsa_verify` rejects `s > n/2` while consensus accepts high-S, skipping normalization breaks consensus. Low-S enforcement is policy (`SCRIPT_VERIFY_LOW_S`).
4. Call `secp256k1_ecdsa_verify` with the normalized signature, raw 32-byte `sighash`, and parsed pubkey, returning `true` only on `1`.

## SH-08 Separation from Modern Digests and Exclusions

BIP 143 (`SigVersion::WITNESS_V0`, `src/script/interpreter.cpp` lines 1604, 1623-1660) is separate, hashing `hashPrevouts`, `hashSequence`, `amount`, and `hashOutputs`, with a zero `hashOutputs` field and an ordinary digest on out-of-range `SIGHASH_SINGLE`. Tapscript (`SigVersion::TAPSCRIPT`, `src/script/interpreter.cpp` lines 1559-1570, 1686-1689, `src/script/interpreter.h` line 36) is separate, using tagged SHA-256, `SIGHASH_DEFAULT = 0`, tapleaf hash, `key_version`, `codeseparator_pos`, and Schnorr verification.

Exclusions cover BIP 143, BIP 341, BIP 342, Schnorr verification, private keys, signing, cryptographic analysis, script control flow, activation heights, and differential test fixtures.
