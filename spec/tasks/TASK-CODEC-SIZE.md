# TASK-CODEC-SIZE

## Metadata

- Task `TASK-CODEC-SIZE` v1 (normative rule, status `M1b subset / M2 native`, class `consensus`, tags `H1`, `X1`, `minimum / redundant prefix`).
- Owner wire decoder.
- Evidence `EV-CODEC-SIZE`, `C` pinned at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
- Core locations `C/src/serialize.h#L32-L32`, `C/src/serialize.h#L288-L321`, `C/src/serialize.h#L330-L359`. Core vectors in `C/src/test/serialize_tests.cpp#L158-L186` and `C/src/test/serialize_tests.cpp#L207-L242`.
- Dependencies none (leaf primitive under contract v1).
- Activation no complete BIP used, active from genesis on mainnet and default regtest.

## Predicate, Invariants, and Effects

Pure deterministic function decoding one canonical Bitcoin CompactSize integer bounded by caller `max`. No host calls, mutable state, or side effects. Invariant every accepted `v` satisfies `0 <= v <= max <= 33554432` with minimal prefix width. Failures emit one hex tag byte only.

## FMT-CODEC-SIZE

Contract v1 test-only frame, little-endian fixed-width integers (no hash fields), no trailing bytes.

Input bytes
- Byte 0 `version` (`u8`) equals `01`.
- Byte 1 `network` (`u8`) equals `00` (mainnet) or `01` (default regtest, no overrides).
- Bytes 2..5 `max` (`u32` LE) in `0..33554432` (`0x02000000`, `MAX_SIZE`).
- Byte 6 `prefix` (`u8`) sets payload width `P` (`0` for `0x00..0xfc`, `2` for `0xfd`, `4` for `0xfe`, `8` for `0xff`), followed by `P` little-endian payload bytes (1..9 CompactSize bytes total).

Output hex tags and failure classes
- `00` plus 8-byte LE `u64` value (success).
- `01` local dispatch / framing failure (bad envelope, `max > 33554432`, truncated, trailing bytes).
- `02` consensus failure (non-canonical encoding).
- `03` missing context, `04` future time (reserved contract v1 local dispatch / operational tags, never emitted).
- `05` bound failure (`v > max`), consensus when `max` is `MAX_SIZE` or a consensus cap, operational or policy for local caps.

## Clauses and Precedence

Precedence is `01`, then `02`, then `05`, then `00`.

- `R-CODEC-SIZE-01` Return `01` if length < 7 bytes.
- `R-CODEC-SIZE-02` Return `01` if `version != 01` or `network` not in `{00, 01}`.
- `R-CODEC-SIZE-03` Return `01` if `max > 33554432` (`C/src/serialize.h#L32-L32`).
- `R-CODEC-SIZE-04` Return `01` if length `!= 7 + P(prefix)`.
- `R-CODEC-SIZE-05` Decode unsigned LE `v` from `prefix` (`P = 0`) or `payload` (`C/src/serialize.h#L332-L355`).
- `R-CODEC-SIZE-06` Return `02` if `prefix = 0xfd` and `v < 253` (`C/src/serialize.h#L341-L342`).
- `R-CODEC-SIZE-07` Return `02` if `prefix = 0xfe` and `v < 65536` (`C/src/serialize.h#L347-L348`).
- `R-CODEC-SIZE-08` Return `02` if `prefix = 0xff` and `v < 4294967296` (`C/src/serialize.h#L353-L354`).
- `R-CODEC-SIZE-09` Return `05` if canonical `v > max` (`C/src/serialize.h#L356-L358`), rejecting all canonical `0xff` values since `4294967296 > 33554432`.
- `R-CODEC-SIZE-10` Return `00` plus 8-byte LE `v`.

## Applicability, Streams, and Exclusions

Applies on mainnet and default regtest to consensus lengths (blocks, transactions, scripts, witness counts) and policy or P2P callers with tighter `max` caps. On Core streams, `ReadCompactSize(is, true)` reads `1 + P` bytes without rejecting trailing bytes and caps `v` at `MAX_SIZE`. Truncated frames map stream EOF to `01`.

`ReadCompactSize(is, false)` (`C/src/serialize.h#L327-L330`, `C/src/serialize.h#L356-L358`) keeps canonicality (`R-CODEC-SIZE-06` to `R-CODEC-SIZE-08`) while skipping `MAX_SIZE` for generic 64-bit integers. Values above `33554432` under `range_check = false` are excluded, along with network overrides, multi-field streaming, vector allocation, and full message validation. Do not infer full historical validity from a valid projected operation.

## Field Annotations

Illustrative field shapes only, not fixtures.
- Positive 1B `[ver=01][net=00][max>=v][prefix=0x00..0xfc]` yields `00` plus `v`.
- Positive 3B `[ver=01][net=01][max>=v][prefix=0xfd][2B LE 253..65535]` yields `00` plus `v`.
- Positive 5B `[ver=01][net=00][max>=v][prefix=0xfe][4B LE 65536..33554432]` yields `00` plus `v`.
- Negative non-canonical `[ver=01][net=00][valid max][prefix=0xfd][2B LE v<253]` yields `02` before `max`.
- Negative bound `[ver=01][net=00][max<v][prefix=0xfe|0xff][canonical]` yields `05`.
- Negative frame `[ver=01][net=00][valid max][prefix=0xfd][1B or 3B tail]` yields `01`.

## Proof Obligations

- Enumerate per-field bounds at `0`, `252`, `253`, `65535`, `65536`, `33554432`, `33554433`, `4294967295`, `4294967296`, and `2^64 - 1`.
- Prove `H1`/`X1` equivalence to `ReadCompactSize(is, true)` for `max = 33554432` on exact `1 + P` streams.
- Prove precedence `01` > `02` > `05` > `00` and `WriteCompactSize` (`C/src/serialize.h#L299-L321`) round-trip for `v <= max`.
