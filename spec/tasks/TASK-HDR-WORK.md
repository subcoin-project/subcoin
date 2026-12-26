# TASK-HDR-WORK

- Identity `TASK-HDR-WORK` contract `v1`, neutral function `BlockWork`, domain `consensus`, track `M1b subset / M2 native`, tier `H1`
- Owner header validation
- Evidence `EV-HDR-WORK`, caller dependency `TASK-HDR-POW`, pure function with no host calls and no state mutations

## Core Location and Status

Pin `C` is Bitcoin Core `v31.0` commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

- `C/src/chain.cpp#L121-L134` defines `GetBitsProof`, active work formula (returns `0` for negative, overflow or zero target and leaves `powLimit` to callers)
- `C/src/pow.cpp#L146-L159` defines `DeriveTarget`, active target range check enforced here so invalid targets return `02` instead of `0`
- `C/src/arith_uint256.cpp#L175-L193` defines `arith_uint256::SetCompact` and `C/src/arith_uint256.cpp#L218-L231` defines little-endian conversion
- `C/src/kernel/chainparams.cpp#L96-L101` (mainnet `powLimit`) and `C/src/kernel/chainparams.cpp#L575-L580` (regtest `powLimit`)
- `C/src/test/pow_tests.cpp#L84-L157` covers invalid targets and equivalent-time arithmetic

## Activation, Applicability, and Exclusions

No complete BIP applies. Active on mainnet (`0x00`) and default regtest (`0x01`, no overrides) for all valid headers from genesis.

Caller preconditions sit outside this task. Caller validates PoW from the canonical 80-byte serialized header double-SHA256 hash (`TASK-HDR-POW`), includes genesis, derives work only from validated `nBits` rather than peer-supplied values, and aggregates cumulative chainwork with overflow-checked 256-bit addition so cumulative work never wraps. See `C/src/primitives/block.cpp#L15-L18` and `C/src/node/blockstorage.cpp#L247-L247`. The checked cumulative overflow stop is local and has no claim of equivalence beyond that domain.

Excludes contextual retargeting, header parsing, hash checking, cumulative chainwork storage, tip selection, custom regtest overrides, testnet, and signet. Do not infer full historical validity from a valid projected result.

## Embedded Format FMT-HDR-WORK

Contract `v1` is a test-only deterministic frame with little-endian fixed-width integers. Input length must be exactly 6 bytes with no trailing bytes.

- Byte 0 (`u8`) `version` (`0x01`), byte 1 (`u8`) `network` (`0x00` mainnet or `0x01` default regtest), bytes 2..5 (`u32` LE) `nBits` compact target

Output begins with a 1-byte hex tag separating local dispatch, consensus, and operational failures.

- `00` (success) plus 32-byte LE `u256` `work` (33 bytes)
- `01` (local dispatch) invalid version, network, length, or trailing bytes
- `02` (consensus) invalid compact target or `target > powLimit`
- `03` (missing context) and `04` (future time) are reserved by `v1` and never emitted, and operational failures cannot occur

## Normative Clauses and Precedence

Precedence is strictly `01`, then `02`, then `00`.

- `R-HDR-WORK-01` Return `01` alone if length `!= 6`, `version != 0x01`, or `network` not in `{0x00, 0x01}`.
- `R-HDR-WORK-02` Select `powLimit` `0x00000000ffffffffffffffffffffffffffffffffffffffffffffffffffffffff` for `0x00` or `0x7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff` for `0x01`.
- `R-HDR-WORK-03` Extract `size = nBits >> 24` and `raw = nBits & 0x007fffff`.
- `R-HDR-WORK-04` If `size <= 3`, set `word = raw >> (8*(3-size))` and `target = word`, else `word = raw` and `target = word × 256^(size-3)` over mathematical integers. Evaluate overflow before any bounded shift. A zero word gives target zero without shifting.
- `R-HDR-WORK-05` Set `fNegative = (word != 0) && ((nBits & 0x00800000) != 0)` and `fOverflow = (word != 0) && (size > 34 || (word > 0xff && size > 33) || (word > 0xffff && size > 32))`.
- `R-HDR-WORK-06` Return `02` alone if `fNegative`, `fOverflow`, `target == 0`, or `target > powLimit`.
- `R-HDR-WORK-07` Compute `work = floor(2^256 / (target + 1))`, equivalently `((2^256 - 1 - target) / (target + 1)) + 1` via unsigned 256-bit division `(~target / (target + 1)) + 1`.
- `R-HDR-WORK-08` Return `00` plus 32-byte LE `work`.
- `R-HDR-WORK-09` Keep execution pure with no mutations, host calls, or partial output.

## State, Invariants, and Failure Effects

No mutable state exists. Because `1 <= target <= powLimit <= 2^255 - 1`, `target + 1` lies in `[2, 2^255]` without overflow and every `00` output satisfies `2 <= work <= 2^255`. Every failure emits one tag byte with zero side effects.

## Field Annotation Examples

- Positive (`00` plus 32-byte LE `work`) valid envelope and `nBits` decoding to `1 <= target <= powLimit`
- Negative dispatch (`01`) wrong length, trailing bytes, `version != 0x01`, or unsupported `network`
- Negative target (`02`) negative compact sign with non-zero shifted `word`, zero `target`, compact overflow (`size >= 33`), or `target > powLimit`
- Caller boundary peer-supplied work cannot enter `FMT-HDR-WORK`, and caller chainwork addition exceeding `2^256 - 1` must fail without wrap

## Proof Obligations EV-HDR-WORK

- Floor formula matches `(~bnTarget / (bnTarget + 1)) + 1` at `C/src/chain.cpp#L133-L133` for all `1 <= target <= powLimit`
- No 256-bit overflow occurs in `target + 1` or `+ 1`, with output bounded by `2 <= work <= 2^255`
- Invalid targets including `target > powLimit` return `02` (matching `C/src/pow.cpp#L146-L159`), with precedence `01` over `02`
- Caller tests cover cumulative chainwork 256-bit overflow rejection and ignore peer-supplied work, plus differential parity against `C` (`C/src/test/pow_tests.cpp#L84-L157`)
