# TASK-SCR-65 CheckLockTime

## Identity and Provenance

- **Task** TASK-SCR-65 (contract v1, SCR-65, consensus, M2 native, S1, FMT-SCR-65)
- Owner — consensus validation.
- **Evidence** EV-SCR-65 (covers disabled epoch)
- **Dependencies** None identified in seed
- **BIP** B/bip-0065.mediawiki Detailed Specification, Deployed (B bitcoin/bips 79c931ea252c154f3afee2e2ca2c174f329e97cc)
- **Core** C Bitcoin Core v31.0 commit 6574cb40869b96b9ffc79c19dc8f4e467d60f321, C/src/script/interpreter.cpp#L522-L559 and C/src/script/interpreter.cpp#L1744-L1779
- **Auxiliary Refs** C/src/script/script.h#L45-L49, C/src/script/script.h#L375-L387, C/src/kernel/chainparams.cpp#L89-L96, C/src/kernel/chainparams.cpp#L568-L574, C/src/validation.cpp#L2270-L2273

## Scope, Activation and Validity Limits

Pure rule-level function for one reached OP_CHECKLOCKTIMEVERIFY opcode. No host calls, clock reads, chain lookups, or mutation occur, and the stack top is read without popping.

Mainnet (network 0) activates BIP-65 at height 388381 (disabled 1..388380). Default regtest (network 1, no overrides) activates at height 1. See `C/src/deploymentstatus.h#L27-L31`, `C/src/primitives/transaction.h#L76-L76`, `C/src/script/script.h#L245-L251` and `C/src/script/interpreter.cpp#L432-L432`. TASK-SCR-FLAGS supplies the consensus flags.

Applies to reached OP_CHECKLOCKTIMEVERIFY on mainnet or default regtest. Excludes untaken branches, MINIMALDATA policy, DISCOURAGE_UPGRADABLE_NOPS, OP_DROP, IsFinalTx, block MTP or height checks, witness framing, and overrides. Pass 00 proves only this projected opcode and never full script, transaction, or historical block validity.

## FMT-SCR-65 Frame and Failure Classes

Deterministic v1 test frame with little-endian fixed-width integers, raw operand bytes, and no trailing bytes.

- Byte 0 version (u8) 1
- Byte 1 network (u8) 0 mainnet or 1 default regtest
- Bytes 2..5 height (u32) H in 1..2147483647
- Bytes 6..9 txLocktime (u32) 0..4294967295
- Bytes 10..13 sequence (u32) 0..4294967295
- Byte 14 size (u8) 255 absent or 0..6 byte length
- Bytes 15..15+size-1 operand raw signed-magnitude bytes when size in 0..6

Output is one hex byte (empty payload) separating failure classes.

- Local dispatch 01 malformed envelope, length, trailing bytes, or domain
- Consensus pass 00 inactive NOP2 or satisfied active check
- Consensus failure 02 empty stack, 05 oversize, 06 negative, 07 unsatisfied
- Operational none in function (v1 tags 03 missing context and 04 future time unused)

## Normative Clauses and Precedence

Evaluate in order and return the first match.

- R-SCR-65-01 Return 01 if len < 15, version != 1, network > 1, height == 0 or > 2147483647, size not in 0..6 and != 255, or len != (15 if size == 255 else 15+size).
- R-SCR-65-02 Let activation height A be 388381 (network 0) or 1 (network 1), and if height < A return 00 as NOP2 even for size 255 or 6.
- R-SCR-65-03 When height >= A and size == 255, return 02 (empty stack).
- R-SCR-65-04 When height >= A and size == 6, return 05 (oversize, no MINIMALDATA check).
- R-SCR-65-05 Decode operand b[0..size-1] to signed 64-bit v where empty gives 0, else assemble little-endian bytes, take bit 7 (0x80) of b[size-1] as sign, clear that bit, and negate if set (sign-extension zeros allowed, negative-zero 0x80 or 0x00 0x80 gives 0).
- R-SCR-65-06 If v < 0, return 06 (negative locktime, negative-zero passes as 0).
- R-SCR-65-07 Let T be 500000000 and F be 4294967295 (0xffffffff), returning 07 if (txLocktime < T) != (v < T), v > txLocktime, or sequence == F.
- R-SCR-65-08 Otherwise return 00 with no state changes.

## Field Annotations

- Positive active uses network 0, height 388381, txLocktime 388381, sequence 4294967294, size 3, operand 388381.
- Positive disabled NOP uses network 0, height 388380, any txLocktime and sequence, size 255 or 6.
- Negative dispatch uses version 0, network 2, height 0, size 7, or trailing byte.
- Negative active uses network 1, height 1 with size 255, size 6, operand 0x81 (-1), sequence 4294967295, 499999999 vs 500000000, or v > txLocktime.

## Proof Obligations

- Purity, determinism, and zero stack or state mutation.
- Exact precedence 01 > inactive 00 > 02 > 05 > 06 > 07 > active 00.
- Exact 5-byte signed-magnitude decode for empty, negative-zero, sign-extension padding, and 2^32..2^39-1.
- Boundaries at mainnet 388380/388381, regtest 1, threshold 499999999/500000000, v == txLocktime vs v > txLocktime, and sequence 4294967294/4294967295.
