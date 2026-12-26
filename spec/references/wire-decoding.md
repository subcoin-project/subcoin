# Wire Decoding Reference

Supplement to `TASK-CODEC-SIZE`, `TASK-TX-BASE`, `TASK-BLK-BASE`, and `TASK-BLK-141`. Baseline is Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

## DEC-01 Scope, Rule Classes, and Exclusions

This language-neutral specification defines wire decoding for mainnet and default regtest without overrides.

- **Consensus** rules fix byte layouts, canonical limits, and Core parser rejections.
- **Local test convention** rules fix single-object buffer framing such as rejecting trailing bytes.
- **Policy** rules govern relay and never apply during wire decoding.

Exclusions cover semantic consensus checks (proof of work, timestamps, merkle and witness commitments, weight limits, coinbase rules, amounts, scripts, signatures, locktimes, UTXO state), policy checks, P2P or `blk*.dat` framing, `VARINT` disk encoding (`src/serialize.h` L362-L375), network overrides, and SDK or language bindings.

## DEC-02 CompactSize Decoding

Multi-byte integers are little-endian. `ReadCompactSize` (`src/serialize.h` L329-L360) reads 1-byte tag `t`, reads any payload bytes, checks canonicity, then checks `n <= MAX_SIZE` (`0x02000000`, 33,554,432, `src/serialize.h` L32) when `range_check` is true (default for vectors and scripts).

|Tag `t`|Extra|Valid `n`|Non-canonical|
|---|---|---|---|
|`0x00..0xFC`|0|`0..252`|None|
|`0xFD`|2 (`uint16` LE)|`253..65535`|`n < 253`|
|`0xFE`|4 (`uint32` LE)|`65536..2^32-1`|`n < 0x10000`|
|`0xFF`|8 (`uint64` LE)|`2^32..2^64-1`|`n < 0x100000000`|

Under `range_check`, every `0xFF` length fails canonicity or `MAX_SIZE`.

## DEC-03 Vectors and Primitive Fields

A vector encodes range-checked `CompactSize` count `n` then `n` elements in order (`src/serialize.h` L812-L829, L855-L872). Byte vectors (`scriptSig`, `scriptPubKey`, witness items) store `n` raw bytes.

- `COutPoint` (`src/primitives/transaction.h` L31-L39) holds 32-byte `hash` and `uint32` LE `n`.
- `CTxIn` (`src/primitives/transaction.h` L61-L67, L124) holds `prevout`, `scriptSig`, and `uint32` LE `nSequence`.
- `CTxOut` (`src/primitives/transaction.h` L139-L152) holds `int64` LE `nValue` and `scriptPubKey`.
- `CBlockHeader` (`src/primitives/block.h` L26-L42) holds 80 bytes (`int32` LE `nVersion`, 32-byte `hashPrevBlock`, 32-byte `hashMerkleRoot`, `uint32` LE `nTime`, `uint32` LE `nBits`, `uint32` LE `nNonce`).

## DEC-04 Witness-Aware Transactions and Zero-vin Ambiguity

`UnserializeTransaction` (`src/primitives/transaction.h` L176-L238) uses `TX_WITH_WITNESS` or `TX_NO_WITNESS`.

1. Read `uint32` LE `version` (L205) and `vin` (`vector<CTxIn>`, L210).
2. If `TX_NO_WITNESS` or `vin` is non-empty, set `flags = 0` and read `vout` (`vector<CTxOut>`, L211, L218-L221).
3. If `TX_WITH_WITNESS` and `vin` is empty (`0x00`), read 1-byte `flags` (L211-L213). If `flags == 0x00`, keep `vin` and `vout` empty without reading `vout`. If `flags != 0x00`, read `vin` again then `vout` (L214-L217).
4. Run DEC-05 checks, then read `uint32` LE `nLockTime` (L222-L237).

Under `TX_WITH_WITNESS`, `[version][0x00][0x00][nLockTime]` decodes in 10 bytes with empty `vin` and `vout`. `[version][0x00][0x01]...` always enters extended witness decoding instead of a zero-input legacy transaction with one output.

## DEC-05 Witness Stacks, Superfluous Marker, and Unknown Bits

Under `TX_WITH_WITNESS`, if `(flags & 0x01) != 0`, clear bit 0 (`flags ^= 0x01`) and read `vin.len` stacks (`vector<vector<byte>>`, `src/primitives/transaction.h` L222-L227).

- **Empty witness stack** encodes as `0x00` (0 items) and does not set `HasWitness`.
- **Stack with one empty element** encodes as `0x01 0x00` (1 zero-byte item) and sets `HasWitness`.

Only when bit 0 was set, if all stacks have 0 items (`!HasWitness`, including empty `vin` after non-zero `flags`), fail with `SuperfluousWitness` (L228-L231). Next, if `flags != 0x00` (bits in `0xFE`), fail with `UnknownTxFlags` (L233-L236). Both checks precede `nLockTime`.

## DEC-06 Stripped Serialization and Identifiers

`SerializeTransaction` (`src/primitives/transaction.h` L240-L265) defines two canonical forms. Stripped serialization (`TX_NO_WITNESS`) emits `version`, `vin`, `vout`, and `nLockTime`. Witness serialization (`TX_WITH_WITNESS`) emits `version | 00 01 | vin | vout | one witness stack per input | nLockTime` if `HasWitness` is true, and otherwise matches stripped serialization.

Consensus IDs use double-SHA256 over exact wire bytes. `txid` hashes stripped bytes. `wtxid` hashes witness bytes and equals `txid` when `!HasWitness` (the zero coinbase leaf applies only inside the witness tree in `TASK-BLK-141`). Block header hash (`GetHash`, `src/primitives/block.h` L59) hashes the 80-byte `CBlockHeader`.

## DEC-07 Block Decoding and Transaction Boundaries

`CBlock` decodes the 80-byte `CBlockHeader`, then `vtx` (`vector<Transaction>`) under `TX_WITH_WITNESS` (`src/primitives/block.h` L73-L98). Transactions carry no length prefix. Transaction `i` ends after `nLockTime`, and `i + 1` starts at the next byte. Tracking each transaction byte span and witness flag lets later stages compute IDs and sizes without reparsing.

## DEC-08 Errors and Observable Failure Order

Stop at the first failing operation in sequential read order. The row numbers below do not rank failures across fields. Discard all partial results.

|Row|Error|Trigger|Core reference|
|---|---|---|---|
|1|`TruncatedInput`|EOF before required bytes|`src/serialize.h` L271-L277, L332-L352|
|2|`NonCanonicalCompactSize`|Non-minimal `0xFD`/`0xFE`/`0xFF`|`src/serialize.h` L338-L355|
|3|`SizeTooLarge`|`CompactSize > 0x02000000`|`src/serialize.h` L32, L356-L358|
|4|`SuperfluousWitness`|`flags & 0x01` with all stacks empty|`src/primitives/transaction.h` L228-L231|
|5|`UnknownTxFlags`|`flags & 0xFE != 0`|`src/primitives/transaction.h` L233-L236|
|6|`TrailingBytes`|Bytes remain after object|Local framing convention|

If `flags` sets bit 0 and another bit (for example `0x03`), witness stacks decode and `SuperfluousWitness` precedes `UnknownTxFlags`. If bit 0 is clear and another bit is set (for example `0x02`), `vin` and `vout` decode before `UnknownTxFlags`.

## DEC-09 Trailing Bytes and No Parse-Time Semantics

Core stream decoders stop after `nLockTime` or the last transaction without reading further. Rejecting `TrailingBytes` is a **local test convention** for single-object buffers, not stream consensus, since block streams concatenate records.

Wire decoding runs no semantic checks. It accepts empty `vtx`, empty `vin` or `vout`, negative or huge `nValue`, duplicate inputs, arbitrary `version` or `nLockTime`, oversized scripts, invalid opcodes, oversized weight, and invalid headers. Consensus and policy stages validate those later.

## DEC-10 Bounding Storage by Remaining Bytes

Core caps byte-vector allocation steps at `MAX_VECTOR_ALLOCATE` (5,000,000 bytes, `src/serialize.h` L35, L818-L825, L861-L868) to limit speculative allocation before EOF. This alone does not bound total memory.

With `rem` bytes left in a bounded buffer, cap pre-allocation to `min(n, rem / min_bytes)` and grow as elements decode. Memory stays linear in the original input length without rejecting valid blocks.

|Element|Min bytes|Basis|
|---|---|---|
|Raw byte|1|1 byte|
|Witness item|1|Length `CompactSize`|
|`CTxOut`|9|8 value + 1 script len|
|`Transaction`|10|4 ver + `0x00` + `0x00` + 4 locktime|
|`CTxIn`|41|36 outpoint + 1 script len + 4 seq|

For raw byte vectors, rejecting `n > rem` with `TruncatedInput` after `CompactSize` checks matches EOF. For structured vectors, cap only pre-allocation and decode sequentially so inner `NonCanonicalCompactSize` or `UnknownTxFlags` still fires before EOF.
