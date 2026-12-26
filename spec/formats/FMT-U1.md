# Binary Wire Format FMT-U1

## Format identity and ownership

| Field | Value |
|---|---|
| Format ID | `FMT-U1` |
| Version | `1` |
| Owner | `coin-validator` |
| Task | `UTXO-001` |
| Rule | `U1-FRAME` |
| Scope | `M1a` |
| Trace | `spec/protocol.md`, `spec/tasks/UTXO-001.md`, `spec/errors.csv` |
| Expected evidence | `EV-U1-FRAME` |

## Primitive encoding rules

All multi-byte integers are unsigned little-endian with fixed width, zero alignment padding, and zero optional fields.

1. `u8` occupies 1 byte in `[0, 255]`.
2. `u32` occupies 4 little-endian bytes in `[0, 4294967295]`.
3. `u64` occupies 8 little-endian bytes in `[0, 18446744073709551615]`.
4. Key byte `0` (`0x00`) projects to outpoint `(txid = 0x11 repeated 32 times in consensus byte order, vout = 0)`.
5. Key byte `1` (`0x01`) projects to outpoint `(txid = 0x22 repeated 32 times in consensus byte order, vout = 0)`.
6. Every live coin has implicit `scriptPubKey = 0x51` (`OP_TRUE`), which is not carried on the wire.

## Slot encoding

Each slot occupies exactly `14` contiguous bytes.

| Relative offset | Length | Field | Type | Validity rule |
|---|---|---|---|---|
| `0` | `1` | `presence` | `u8` | Must be `0` or `1` |
| `1` | `8` | `amount` | `u64` LE | Must be `0` if absent, else in `[0, 2100000000000000]` |
| `9` | `4` | `creation_height` | `u32` LE | Must be `0` if absent, else `<= spend_height` |
| `13` | `1` | `coinbase` | `u8` | Must be `0` if absent, else `0` or `1` |

End of slot is relative offset `14` exclusive. An absent slot (`presence = 0`) must consist of `14` zero bytes (`0x00`). Any non-zero byte in an absent slot, any flag outside `{0, 1}`, any present `amount > 2100000000000000`, or any present `creation_height > spend_height` renders the input frame malformed (`status 1`). Both starting slots are validated regardless of whether they are named in `keys`.

## Input frame schema

A valid input frame has exact byte length `44`. Under `BND-U1`, the total function `decide` accepts any prefix length in `[0, 45]`. Any length `< 44` or `>= 45` (trailing bytes) is rejected as malformed (`status 1`) after inspecting at most `45` bytes.

| Byte offset | Length | Field | Type | Frame decoder rule (step 1) |
|---|---|---|---|---|
| `0` | `1` | `version` | `u8` | Must equal `1` |
| `1` | `4` | `spend_height` | `u32` LE | Any `u32` in `[0, 4294967295]` |
| `5` | `14` | `slot_0` | `Slot` | Must satisfy slot validity relative to `spend_height` |
| `19` | `14` | `slot_1` | `Slot` | Must satisfy slot validity relative to `spend_height` |
| `33` | `1` | `input_count` | `u8` | Must equal `1` or `2` |
| `34` | `1` | `key_0` | `u8` | Must equal `0` or `1` |
| `35` | `1` | `key_1` | `u8` | Must equal `0xff` when `input_count = 1`, else `0` or `1` |
| `36` | `8` | `total_output_amount` | `u64` LE | Any `u64` accepted at step 1, checked against `2100000000000000` at step 3 |

End of input frame is byte `44` exclusive.

Notes on boundary between frame malformation (`status 1`) and semantic rejection (`status 2` through `7`).

1. Repeated keys (`input_count = 2` with `key_0 = key_1` in `{0, 1}`) are structurally well-formed at step `1` and rejected at step `2` (`ERR-U1-02`).
2. `total_output_amount > 2100000000000000` is structurally well-formed at step `1` and rejected at step `3` (`ERR-U1-03`) if step `2` passes.
3. Absent requested slots (`presence = 0` with all 14 bytes zero) are structurally well-formed at step `1` and rejected at step `4` (`ERR-U1-04`) if steps `2` and `3` pass.

## Output frame schema

Every invocation of `decide` emits exactly `65` bytes.

| Byte offset | Length | Field | Type | Meaning |
|---|---|---|---|---|
| `0` | `1` | `status` | `u8` | Outcome code in `[0, 7]` per `spec/errors.csv` |
| `1` | `14` | `result_slot_0` | `Slot` | Resulting view slot `0` |
| `15` | `14` | `result_slot_1` | `Slot` | Resulting view slot `1` |
| `29` | `14` | `undo_slot_0` | `Slot` | Undo view slot `0` |
| `43` | `14` | `undo_slot_1` | `Slot` | Undo view slot `1` |
| `57` | `8` | `fee` | `u64` LE | Transaction fee in satoshis |

End of output frame is byte `65` exclusive. Undo slots always use the same fixed slot positions (`0` at `29..43` exclusive, `1` at `43..57` exclusive) regardless of input key spend order.

## Canonical output by status

| Status | `result_slot_0` and `result_slot_1` (`1..29`) | `undo_slot_0` and `undo_slot_1` (`29..57`) | `fee` (`57..65`) |
|---|---|---|---|
| `0` (`OK`) | Requested slots cleared to `14` zero bytes each, unrequested slots copied unchanged from parent | Requested slots copied from parent into matching slot positions, unrequested slots set to `14` zero bytes | `input_sum - total_output_amount` as `u64` LE |
| `1` (`ERR-U1-01`) | `28` zero bytes | `28` zero bytes | `8` zero bytes |
| `2` through `7` | Exact canonical `28` bytes of original parent `slot_0` then `slot_1` | `28` zero bytes | `8` zero bytes |

## Resource bounds and encoding equivalence

Decoding and encoding operate in strictly bounded space (`45` input bytes, `65` output bytes) and bounded work. This contract makes no claim about timing side channels. For every valid decoded `(View, View, u64)` tuple, encoding then decoding produces the identical tuple, and for every valid `FMT-U1` 44-byte input, re-encoding the decoded parent view produces the exact original parent view bytes at offsets `5..33` exclusive.
