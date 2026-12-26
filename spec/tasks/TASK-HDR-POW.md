# TASK-HDR-POW

- Identity `TASK-HDR-POW` contract `v1`, neutral function `CheckTarget`, domain `consensus`, track `M1b subset / M2 native`, tier `H1`
- Owner header validation
- Evidence `EV-HDR-POW`, dependencies none, pure function with no host calls and no state mutations

## Core Location and Status

Pin `C` is Bitcoin Core `v31.0` commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

- `C/src/pow.cpp#L140-L171` defines `CheckProofOfWork`, `DeriveTarget`, and `CheckProofOfWorkImpl`, active consensus rule with fuzz hook `C/src/pow.cpp#L142-L142` excluded
- `C/src/arith_uint256.cpp#L175-L193` defines `arith_uint256::SetCompact` and `C/src/arith_uint256.cpp#L218-L231` defines little-endian conversion
- `C/src/kernel/chainparams.cpp#L96-L101` (mainnet `powLimit`) and `C/src/kernel/chainparams.cpp#L575-L580` (regtest `powLimit`)
- `C/src/test/pow_tests.cpp#L84-L157` covers invalid targets and equivalent-time arithmetic

## Activation, Applicability, and Exclusions

No complete BIP applies. Active on mainnet (`0x00`) and default regtest (`0x01`, no overrides) from genesis.

Caller preconditions sit outside this task. Caller computes `hash` as canonical double-SHA256 of the 80-byte serialized header in internal LE `uint256` byte order, and owns genesis handling and cumulative chainwork aggregation without 256-bit wrap. See `C/src/primitives/block.cpp#L15-L18` and `C/src/node/blockstorage.cpp#L247-L247`. The checked cumulative overflow stop is local and has no claim of equivalence beyond that domain.

Excludes contextual retargeting, header parsing, parent linkage, timestamps, custom regtest overrides, testnet, signet, and fuzz mode. Do not infer full historical validity from a valid projected result.

## Embedded Format FMT-HDR-POW

Contract `v1` is a test-only deterministic frame with little-endian fixed-width integers and raw hash bytes. Input length must be exactly 38 bytes with no trailing bytes.

- Byte 0 (`u8`) `version` (`0x01`), byte 1 (`u8`) `network` (`0x00` mainnet or `0x01` default regtest), bytes 2..5 (`u32` LE) `nBits`, bytes 6..37 (32 raw bytes) `hash` in internal LE `uint256` order

Output begins with a 1-byte hex tag separating local dispatch, consensus, and operational failures.

- `00` (success) plus 32-byte LE `u256` `target` (33 bytes)
- `01` (local dispatch) invalid version, network, length, or trailing bytes
- `02` (consensus) invalid compact target or `target > powLimit`
- `05` (consensus) valid target with `hash_u256 > target`
- `03` (missing context) and `04` (future time) are reserved by `v1` and never emitted, and operational failures cannot occur

## Normative Clauses and Precedence

Precedence is strictly `01`, then `02`, then `05`, then `00`.

- `R-HDR-POW-01` Return `01` alone if length `!= 38`, `version != 0x01`, or `network` not in `{0x00, 0x01}`.
- `R-HDR-POW-02` Select `powLimit` `0x00000000ffffffffffffffffffffffffffffffffffffffffffffffffffffffff` for `0x00` or `0x7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff` for `0x01`.
- `R-HDR-POW-03` Extract `size = nBits >> 24` and `raw = nBits & 0x007fffff`.
- `R-HDR-POW-04` If `size <= 3`, set `word = raw >> (8*(3-size))` and `target = word`, else `word = raw` and `target = word × 256^(size-3)` over mathematical integers. Evaluate overflow before any bounded shift. A zero word gives target zero without shifting.
- `R-HDR-POW-05` Set `fNegative = (word != 0) && ((nBits & 0x00800000) != 0)` and `fOverflow = (word != 0) && (size > 34 || (word > 0xff && size > 33) || (word > 0xffff && size > 32))`.
- `R-HDR-POW-06` Return `02` alone if `fNegative`, `fOverflow`, `target == 0`, or `target > powLimit`.
- `R-HDR-POW-07` Interpret `hash` as unsigned 256-bit LE integer `hash_u256` and return `05` alone if `hash_u256 > target`.
- `R-HDR-POW-08` Return `00` plus 32-byte LE `target` when `hash_u256 <= target`.
- `R-HDR-POW-09` Keep execution pure with no mutations, host calls, or partial output.

## State, Invariants, and Failure Effects

No mutable state exists. Every `00` output satisfies `1 <= target <= powLimit` and `hash_u256 <= target`. Every failure emits one tag byte with zero side effects.

## Field Annotation Examples

- Positive (`00` plus 32-byte LE `target`) valid envelope, non-negative non-overflowing `nBits` decoding to `1 <= target <= powLimit`, and `hash_u256 <= target`
- Negative dispatch (`01`) wrong length, trailing bytes, `version != 0x01`, or unsupported `network`
- Negative target (`02`) negative compact sign with non-zero shifted `word`, zero `target`, compact overflow (`size >= 33`), or `target > powLimit`
- Negative PoW (`05`) valid `target <= powLimit` with `hash_u256 > target`

## Proof Obligations EV-HDR-POW

- Compact decode and range checks match `C/src/pow.cpp#L146-L159` and `C/src/arith_uint256.cpp#L175-L193`
- Overflow mapping across `size` 32..35 returns `02` without 256-bit shift wrap
- Unsigned LE comparison handles `hash_u256 == target` (pass) and `hash_u256 == target + 1` (`05`), with precedence `01` over `02` over `05`
- Differential parity against `C` (`C/src/test/pow_tests.cpp#L84-L157`)
