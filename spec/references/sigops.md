# Static Block Sigop Cost Reference

- **Pin** `C` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`
- **Target** Mainnet (0) and default regtest (1), no overrides
- **Constants** `MAX_BLOCK_SIGOPS_COST` 80000, `WITNESS_SCALE_FACTOR` 4, `MAX_PUBKEYS_PER_MULTISIG` 20 (`C/src/consensus/consensus.h#L13-L21, C/src/script/script.h#L34`)

## SO-01 Block bounds, order, and previous outputs

Context-free `CheckBlock` sums `GetLegacySigOpCount(tx)*4` over `vtx[0..n-1]` and rejects with `bad-blk-sigops` above 80000 (`C/src/validation.cpp#L4003-L4009`). Contextual `ConnectBlock` sums `GetTransactionSigOpCost(tx, inputs, flags)` over `vtx[0..n-1]` under the 80000 cap (`C/src/validation.cpp#L2565-L2569`, `C/src/consensus/tx_verify.cpp#L143-L162`).

Evaluate each transaction in order (`C/src/consensus/tx_verify.cpp#L112-L162`). First sum `GetSigOpCount(false)` over `vin` `scriptSig` then `vout` `scriptPubKey`, times 4. Return early for coinbase. Otherwise fetch each `vin[i].prevout` from live unspent coins, including earlier outputs in the same block. Add P2SH sigops over `vin[0..m-1]` times 4 if `SCRIPT_VERIFY_P2SH` is active, then `CountWitnessSigOps` over `vin[0..m-1]` times 1. Created `vout` pays only legacy cost. Spent `prevout.scriptPubKey` pays only P2SH and witness cost.

## SO-02 Byte scanner (`GetOp`) and `IsPushOnly`

`GetOp(bytes, pc, op, data)` decodes one operation. Clear `data` if supplied and fail if `pc >= len(bytes)`. Read `op = bytes[pc]` and increment `pc`. If `op <= 0x4e`, read push length `k` as `op` (`0x00..0x4b`), 1-byte u8 (`0x4c`), 2-byte LE u16 (`0x4d`), or 4-byte LE u32 (`0x4e`), failing if length or `k` payload bytes exceed remaining input, then copy `bytes[pc..pc+k]` into `data` and advance `pc` by `k` after consuming the length bytes. If `op > 0x4e`, read no bytes (`data` stays empty).

`IsPushOnly(bytes)` loops `GetOp` from 0, returning false on `GetOp` failure or `op > 0x60`, else true (`C/src/script/script.cpp#L266-L286`). Empty scripts return true. `OP_RESERVED` (`0x50`) passes because `0x50 <= 0x60` (`C/src/script/script.cpp#L273-L278`).

## SO-03 Legacy and accurate script counting

`GetSigOpCount(fAccurate)` sets `n=0`, `pc=0`, `last=0xff` (`C/src/script/script.cpp#L159-L181`). While `pc < len(bytes)`, call `GetOp` without `data`, breaking and returning `n` on failure. Add 1 for `0xac` (`OP_CHECKSIG`) or `0xad` (`OP_CHECKSIGVERIFY`). For `0xae` (`OP_CHECKMULTISIG`) or `0xaf` (`OP_CHECKMULTISIGVERIFY`), add `last-0x50` (1..16) if `fAccurate` and `last` is in `0x51..0x60` (`OP_1..OP_16`), else add 20. Set `last=op`. Preceding `OP_0` (`0x00`), `OP_1NEGATE` (`0x4f`), `OP_RESERVED` (`0x50`), or data pushes (`0x01..0x4e`) always count 20. Legacy scans pass `fAccurate=false`.

## SO-04 P2SH sigop cost

`GetP2SHSigOpCount` checks non-coinbase `prevout.scriptPubKey` for exact 23-byte `0xa9 0x14 <20B> 0x87` (`C/src/consensus/tx_verify.cpp#L126-L141`, `C/src/script/script.cpp#L224-L231`). Scan `scriptSig` with `GetOp(pc, op, data)`, returning 0 on failure or `op > 0x60` (`C/src/script/script.cpp#L183-L205`). Final `data` holds the last push payload, or empty bytes if `scriptSig` is empty or ends in `0x00` or `0x4f..0x60`. Count `data` with `GetSigOpCount(true)`, times 4 (`C/src/consensus/tx_verify.cpp#L150-L152`).

## SO-05 Witness, Taproot, and unknown versions

`CountWitnessSigOps` returns 0 unless `SCRIPT_VERIFY_WITNESS` (requiring `SCRIPT_VERIFY_P2SH`) is active (`C/src/script/interpreter.cpp#L2139-L2144`). `IsWitnessProgram(s)` matches iff `len(s)` is `4..42`, `s[0]` is `0x00` or `0x51..0x60`, and `s[1]+2 == len(s)`, yielding `ver=0` or `s[0]-0x50` and `prog=s[2..]` (`C/src/script/script.cpp#L250-L264`).

Test `prevout.scriptPubKey` with `IsWitnessProgram` first (ignoring `scriptSig`). Else if `prevout.scriptPubKey` is P2SH and `scriptSig.IsPushOnly()`, scan `scriptSig` via `GetOp` for final `data` and test `IsWitnessProgram(data)` (`C/src/script/interpreter.cpp#L2146-L2165`). Matched programs call `WitnessSigOps` at scale 1 (`C/src/script/interpreter.cpp#L2123-L2137`). v0 len 20 (P2WPKH) costs 1 even with empty witness stack. v0 len 32 (P2WSH) costs `GetSigOpCount(true)` on `witness.stack.back()` if non-empty, else 0. Other v0 lengths and versions `1..16` (Taproot `0x51 0x20 <32B>`, P2A `0x51 0x02 0x4e 0x73`, unknown versions) cost 0 (`C/src/script/script.cpp#L207-L246`).

## SO-06 Malformed paths, boundaries, and exclusions

| Path | Static cost |
| --- | --- |
| Truncated push in script | Keep prior `n`, stop |
| Truncated push or `op > 0x60` in P2SH `scriptSig` | 0 P2SH, 0 witness |
| Empty or trailing `0x00`/`0x4f..0x60` P2SH `scriptSig` | Empty `data`, 0 P2SH/witness |
| P2WSH empty witness stack | 0 witness |
| Taproot v1, P2A, unknown `2..16` | 0 static witness |

`SO-01..SO-05` define consensus rules. Mempool per-tx sigop policy, standardness, and local test conventions (separate differential fixtures) are non-consensus. Exclusions are Tapscript execution validation budget (BIP 342), script execution validity (`OP_RESERVED` failure, native witness `scriptSig` emptiness, commitment hashes), weight limits, signet, and regtest overrides.
