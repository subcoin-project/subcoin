# TASK-SCR-143 WitnessV0Hash

## Identity and Context

- **IDs** TASK-SCR-143, Spec SCR-143, Evidence EV-SCR-143, function `WitnessV0Hash`, owner M2 native consensus (F16, S1)
- **Source** `B/bip-0143.mediawiki` (Specification, Deployed), `C/src/script/interpreter.cpp#L1600-L1677` and `C/src/script/interpreter.cpp#L1623-L1676` (C pinned at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- **Activation** SegWit v0 softfork, Deployed on mainnet and default regtest under v0 flag table (TASK-SCR-FLAGS sets WITNESS except F16. Separate TASK-BLK-141 commitment heights are 481824 and 0.)
- **Dependencies** SHA256d, canonical CompactSize, legacy nonwitness tx parser

## FMT-SCR-143 Frame

Contract v1 test-only frame uses little-endian fixed-width integers, raw 32B internal hashes, and no trailing bytes.

- `version` (`u8`) `1`, `network` (`u8`) `0` mainnet or `1` default regtest (no overrides)
- `txLen` (`u32`) `1..1000000`, `txBytes` (`u8[txLen]`) canonical nonwitness tx consuming exact `txLen` bytes
- `inputIndex` (`u32`) `0..vinCount-1`, `prevAmount` (`u64`) `0..2100000000000000`
- `hashType` (`u8`) `0x00..0xff` (all 256), `codeLen` (`u16`) `0..10000`, `scriptCode` (`u8[codeLen]`) raw bytes

Canonical `txBytes` holds `nVersion` (4B), `vinCount` (`>=1`), `vin` (`prevoutHash` 32B, `prevoutIndex` 4B, CompactSize, `scriptSig`, `nSequence` 4B), `voutCount` (`>=1`), `vout` (raw 8B `value`, CompactSize, `scriptPubKey`), and `nLockTime` (4B). CompactSize counts/lengths must be minimal (`<253` 1B, `253..65535` `0xfd`, `65536..4294967295` `0xfe`, larger `0xff`). A `0x00` witness marker fails as empty `vin`.

Hex outputs return `01` alone on any envelope, framing, decode, or domain error, else `00` plus 32B raw SHA256d. Tags `02` (predicate), `03` (missing context), and `04` (future time) never occur.

## Normative Clauses

- `R-SCR-143-01` Enforce all `FMT-SCR-143` bounds and canonical nonwitness decoding first, returning `01` on any violation.
- `R-SCR-143-02` Produce identical digests for `network=0` and `network=1`.
- `R-SCR-143-03` Set `baseType=hashType&0x1f` and `anyoneCanPay=(hashType&0x80)!=0` across all 256 values (`NONE=0x02`, `SINGLE=0x03`, `ANYONECANPAY=0x80`, `C/src/script/interpreter.h#L31-L35`).
- `R-SCR-143-04` Set `hashPrevouts` to SHA256d of all 36B `vin[i].prevout` slices if `!anyoneCanPay`, else 32 zero bytes (`C/src/script/interpreter.cpp#L1348-L1380`).
- `R-SCR-143-05` Set `hashSequence` to SHA256d of all 4B `vin[i].nSequence` slices if `!anyoneCanPay` and `baseType` not in `{0x02,0x03}`, else 32 zero bytes.
- `R-SCR-143-06` Set `hashOutputs` to SHA256d of all canonical `vout[j]` slices if `baseType` not in `{0x02,0x03}`.
- `R-SCR-143-07` Set `hashOutputs` to SHA256d of `vout[inputIndex]` if `baseType==0x03` and `inputIndex<voutCount`, else 32 zero bytes for `0x02` or `0x03` (never legacy `0x01..00`).
- `R-SCR-143-08` Treat unusual `baseType` (`0x00`, `0x04..0x1f`) as `ALL` for intermediate hashes and ignore bits `0x20`/`0x40` in branching while committing all 8 bits in item 10.
- `R-SCR-143-09` Return `00` plus SHA256d of `nVersion`, `hashPrevouts`, `hashSequence`, `vin[inputIndex].prevout`, `CompactSize(codeLen)||scriptCode`, `prevAmount`, `vin[inputIndex].nSequence`, `hashOutputs`, `nLockTime`, and zero-extended 4B LE `u32(hashType)`.
- `R-SCR-143-10` Omit `scriptSig` from preimage and apply neither `FindAndDelete` nor `OP_CODESEPARATOR` stripping.

## Caller Extraction

Caller strips witness fields into canonical nonwitness `txBytes`, supplies spent UTXO `prevAmount`, and derives `scriptCode`. P2WPKH uses 25B `76a914<20B-hash>88ac`. P2WSH uses `witnessScript` unchanged if no `OP_CODESEPARATOR` ran, else the slice strictly after the last executed `OP_CODESEPARATOR`, keeping later opcodes intact.

## Predicate, Effects, and Failure Classes

Pure total function on valid frames with zero host calls or state mutations. Precedence is framing/domain validation (`01`) then digest (`00`). Local dispatch failures return `01`. Consensus validation (tx validity, `STRICTENC`, ECDSA) belongs to callers. Operational failures (I/O, OOM) lie outside this contract.

## Field Examples

- Positive `ALL` (`version=1, network=0, vinCount=2, voutCount=2, inputIndex=1, prevAmount=600000000, hashType=0x01, codeLen=25`) returns `00` plus 32B digest.
- Positive `SINGLE` overflow (`inputIndex=2, voutCount=1, hashType=0x03`) zeroes `hashOutputs` and returns `00` plus 32B digest.
- Positive unusual (`hashType=0xe5`, `baseType=0x05`, `anyoneCanPay=true`, bits `0x60` set) zeroes `hashPrevouts`/`hashSequence`, hashes all outputs, commits `e5000000`, returns `00` plus 32B digest.
- Negative (`0x00` witness marker, `prevAmount=2100000000000001`, `inputIndex=vinCount`, `codeLen=10001`, non-canonical CompactSize, or trailing byte) returns `01`.

## Proof Obligations

- Digest changes on any mutation of `prevAmount`, `hashType`, `scriptCode`, `nVersion`, `nLockTime`, or committed inputs/outputs (EV-SCR-143 signed/changed amount and BIP143 examples).
- All 256 `hashType` modes match `C/src/script/interpreter.cpp#L1623-L1676`.
- Direct intermediate hashes equal reused per-tx `hashPrevouts`, `hashSequence`, and `hashOutputs` caches.

## Applicability and Exclusions

Applies to SegWit v0 (`P2WPKH`, `P2WSH`) sighash on mainnet and default regtest. Excludes tx validity, UTXO lookup, `vout.value` range checks, witness parsing, script execution, `STRICTENC`, legacy/Taproot sighash, and ECDSA verification. A `00` digest never implies historical or consensus transaction validity.
