# TASK-HDR-DIFF

Normative rule-level function for Bitcoin header difficulty equality (`ExpectedBits`) under Contract v1.

## Metadata

- **IDs** `TASK-HDR-DIFF` v1, `FMT-HDR-DIFF`, `EV-HDR-DIFF`, seed `HDR-DIFF` (H1), consensus, M1b subset / M2 native.
- **Owner** Header validation.
- **Core** `C` fixed at Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`. Verified `C/src/pow.cpp#L14-L48`, `C/src/pow.cpp#L50-L85`. Other references `C/src/arith_uint256.cpp#L175-L216`, `C/src/kernel/chainparams.cpp#L96-L101`, `C/src/kernel/chainparams.cpp#L575-L580`, `C/src/consensus/params.h#L126-L126`, `C/src/pow.cpp#L146-L159`, `C/src/kernel/chainparams.h#L154-L154`, `C/src/validation.cpp#L4120-L4121`, `C/src/test/pow_tests.cpp#L18-L82`.
- **Dependencies** Pure, deterministic, no host calls or state changes. Caller supplies validated parent ancestry.
- **Activation** Genesis consensus rule, no complete BIP. Mainnet retargets every 2016 blocks. Default regtest uses 144-block intervals with min-difficulty and no-retarget.

## FMT-HDR-DIFF

Little-endian fixed-width integers. Input is 27 bytes exact with no trailing bytes.

- `0..1` `version` `u8` (`1`), `1..2` `network` `u8` (`0` mainnet, `1` default regtest, no overrides).
- `2..6` `candidateHeight` `u32` (`1..=2147483647`), `6..10` `candidateTime` `u32`, `10..14` `parentTime` `u32`.
- `14..18` `parentBits` `u32` (valid mainnet target, or `0x207fffff` on regtest).
- `18..22` `firstTime` `u32` (period-start timestamp if `present=1`, else `0`), `22..23` `present` `u8` (`0` or `1`).
- `23..27` `candidateBits` `u32`.

Outputs use hex tags separating local dispatch, operational, and consensus failures.

- `00` + `expectedBits` (`u32` LE, 5 bytes) match (`candidateBits==expectedBits`).
- `01` (1 byte) local dispatch error (length, envelope, domain, parent-bits precondition).
- `02` (1 byte) consensus mismatch (`candidateBits!=expectedBits`).
- `03` (1 byte) operational error (missing period boundary `firstTime`).
- `04` unused (future-time checks outside scope).

## Rules and Precedence

- `R-HDR-DIFF-01` Return `01` on length != 27, `version != 1`, or `network` outside `{0, 1}`.
- `R-HDR-DIFF-02` Return `01` if `candidateHeight` outside `1..=2147483647`, `present` outside `{0, 1}`, or `present=0` with `firstTime!=0`.
- `R-HDR-DIFF-03` On regtest (`network=1`), return `01` if `parentBits!=0x207fffff` (all valid historical regtest blocks use `0x207fffff`).
- `R-HDR-DIFF-04` On mainnet (`network=0`), decode `parentBits` by rules R-HDR-POW-03 through R-HDR-POW-06 in TASK-HDR-POW, mapping target failure to 01 (`C/src/arith_uint256.cpp#L175-L193`) and return `01` if negative, overflow, zero, or above `powLimit` `0x00000000ffffffffffffffffffffffffffffffffffffffffffffffffffffffff`.
- `R-HDR-DIFF-05` Enforce precedence `01`, then `03`, then `02` or `00`.
- `R-HDR-DIFF-06` At a period boundary (height divisible by 2016 on mainnet or 144 on default regtest), return `03` if `present=0`. The local contract requires an authenticated period-start record on both networks.
- `R-HDR-DIFF-07` On mainnet at `candidateHeight % 2016 != 0`, set `expectedBits=parentBits` verbatim and ignore `firstTime` (`C/src/pow.cpp#L20-L39`).
- `R-HDR-DIFF-08` On mainnet at `candidateHeight % 2016 == 0` with `present=1`, compute signed 64-bit `timespan = i64(parentTime) - i64(firstTime)` clamped to `[302400, 4838400]` (`C/src/pow.cpp#L56-L60`) from ancestor `candidateHeight-2016`.
- `R-HDR-DIFF-09` Compute unsigned 256-bit `newTarget = floor((parentTarget * timespan) / 1209600)`, cap at mainnet `powLimit`, and encode `expectedBits` via `GetCompact` truncating low bytes toward zero (`C/src/pow.cpp#L75-L84`, `C/src/arith_uint256.cpp#L195-L216`).
- `R-HDR-DIFF-10` On regtest at `candidateHeight % 144 != 0`, min-difficulty (`i64(candidateTime) > i64(parentTime) + 1200`) and validated-ancestry walk both yield `expectedBits=0x207fffff` (`C/src/pow.cpp#L22-L37`).
- `R-HDR-DIFF-11` On regtest at `candidateHeight % 144 == 0`, Core locates ancestor `candidateHeight-144` (`C/src/pow.cpp#L42-L47`) before `fPowNoRetargeting` returns `parentBits` (`C/src/pow.cpp#L52-L53`), so after confirming presence the value of `firstTime` does not affect the result. Set `expectedBits=0x207fffff`.
- `R-HDR-DIFF-12` Return `00` + `expectedBits` LE if `candidateBits==expectedBits`, else `02`, never calling zero rounded target (`0x00000000`) valid PoW.

For compact encoding let n be the minimal number of unsigned bytes in the target, zero for zero. Shift left by 8(3−n) bits when n ≤ 3, else right by 8(n−3), obtaining w. If bit 23 is set, shift w right by eight and increment n. Return (n × 2^24) + w. The product before division fits in 256 bits because the target is below 2^224 and the clamped span below 2^23.

## Invariants, Proof Obligations, and Scope

Failure emits only its single tag byte with no side effects. Success proves `ExpectedBits` equality for supplied context and never implies historical validity or valid PoW.

Proof obligations verify `01 > 03 > 02` precedence, mainnet invalid-target rejection, negative and clamped timespans, floor division and `GetCompact` truncation (`0x1d00ffff` cap and `0x00000000` underflow), mainnet `2016` boundary versus verbatim non-boundary, and regtest min-difficulty, no-retarget, `0x207fffff` invariant, and required ancestry despite unused timestamp at 144-block boundaries.

Applies to mainnet (`0`) and default regtest (`1`, no overrides) for `candidateHeight` `1..=2147483647` on validated ancestry. Excludes genesis `0`, testnet3, testnet4/BIP94, signet, custom regtest, `CheckProofOfWork`, MTP/future-time (`04`), and full chain validity.

## Field Annotations

- **Mainnet non-boundary** `version=1`, `network=0`, `candidateHeight=2015`, valid `parentBits`, `present=0`, `firstTime=0`, `candidateBits=parentBits` -> `00` + `parentBits` LE.
- **Mainnet retarget** `version=1`, `network=0`, `candidateHeight=2016`, valid `parentBits`, `present=1`, ancestor-0 `firstTime`, `candidateBits=expectedBits` -> `00` + `expectedBits` LE.
- **Regtest boundary** `version=1`, `network=1`, `candidateHeight=144`, `parentBits=0x207fffff`, `present=1`, `firstTime=1296688602`, `candidateBits=0x207fffff` -> `00` + `0x207fffff` LE.
- **Invalid** Wrong length, `version!=1`, `present=0` with `firstTime!=0`, bad mainnet `parentBits`, or regtest `parentBits!=0x207fffff` -> `01`.
- **Missing** `version=1`, `network=0`, `candidateHeight=2016`, valid `parentBits`, `present=0`, `firstTime=0` -> `03`.
- **Mismatch** Valid frame with `candidateBits!=expectedBits` -> `02`.
