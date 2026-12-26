# TASK-HDR-TIME

Pure language-independent rule function for Bitcoin non-genesis block header timestamp validation (`HeaderTime`, v1). Defines a deterministic test-only frame contract, not production code or a full Bitcoin message.

## Metadata

- Task `TASK-HDR-TIME` v1, format `FMT-HDR-TIME`, evidence `EV-HDR-TIME`
- Owner header validation
- Scope consensus `HeaderTime`, `M1b subset / M2 native`, `H1`
- Applicability heights `1..=2147483647` on `mainnet` (`0`) and default `regtest` (`1`), no overrides
- Activation active from height 1 on both networks, no complete BIP used
- Dependencies none in seed, parent ancestry linkage is a separate precondition
- Core pin `C` = Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`

## Core locations and limits

- `C/src/validation.cpp#L4112-L4150` checks MTP (`C/src/validation.cpp#L4124-L4125`), BIP94 (`C/src/validation.cpp#L4129-L4137`), and future limit (`C/src/validation.cpp#L4140-L4142`).
- `C/src/chain.h#L25-L30` defines `MAX_FUTURE_BLOCK_TIME = 7200` and `C/src/chain.h#L231-L245` defines `nMedianTimeSpan = 11` and `GetMedianTimePast()`.
- `C/src/kernel/chainparams.cpp#L100-L100` sets mainnet `enforce_BIP94 = false` and `C/src/kernel/chainparams.cpp#L579-L579` sets regtest `enforce_BIP94 = opts.enforce_bip94` with default false per `C/src/kernel/chainparams.h#L154-L154`.
- See `C/src/primitives/block.h#L33-L33` and `C/src/primitives/block.h#L61-L69` for timestamp conversion. The host supplies one time sample in seconds. A deferred header may be evaluated again on a newer sample. No functional-test or scheduler claim follows.

## FMT-HDR-TIME

Little-endian fixed-width integers, no trailing bytes, exact length `19+4*count` bytes. Output tags are hex.

Input fields

- `version` `u8` must equal `1`
- `network` `u8` `0` mainnet or `1` default regtest, no overrides
- `height` `u32` candidate height in `1..=2147483647`
- `block_time` `u32` header timestamp in `0..=4294967295`
- `host_now` `u64` caller time in `0..=9223372036854768607` (`(2^63-1)-7200`)
- `count` `u8` ancestor count in `0..=11`
- `ancestors` `count * u32` parent-first timestamps (`ancestors[i]` at `height-1-i`)

Output frames and failure classes

- `00` + `mtp` (`u32` LE, 5 bytes) success
- `01` (1 byte) local dispatch failure for bad envelope, length, domain, or excess `count`
- `02` (1 byte) consensus failure for `block_time <= mtp` (`BLOCK_INVALID_HEADER`, permanent)
- `03` (1 byte) missing context for `count < min(11, height)`
- `04` (1 byte) operational failure for `u64(block_time) > host_now + 7200` (`BLOCK_TIME_FUTURE`, temporary)

## Normative Clauses

- `R-HDR-TIME-01` Pure deterministic function with no host calls or state effects, and `00` never implies full historical validity.
- `R-HDR-TIME-02` Return `01` if length `< 19`, `version != 1`, or `network` is outside `{0, 1}`.
- `R-HDR-TIME-03` Return `01` if `height` is outside `1..=2147483647`, `host_now > 9223372036854768607`, `count > 11`, or length `!= 19+4*count`.
- `R-HDR-TIME-04` Set `required = min(11, height)` and return `01` if `count > required`.
- `R-HDR-TIME-05` After `R-HDR-TIME-02`..`R-HDR-TIME-04` pass, return `03` if `count < required`.
- `R-HDR-TIME-06` Sort `ancestors` ascending as `u32` and set `mtp = sorted[floor(count/2)]`.
- `R-HDR-TIME-07` Return `02` if `block_time <= mtp`.
- `R-HDR-TIME-08` After `R-HDR-TIME-07` passes, return `04` if `u64(block_time) > host_now + 7200`.
- `R-HDR-TIME-09` Precedence is `01 > 03 > 02 > 04 > 00`, so `block_time <= mtp` and `> host_now + 7200` yields `02`.
- `R-HDR-TIME-10` On pass, return `00` plus `mtp` (`u32` LE) with no failure or side effects.
- `R-HDR-TIME-11` Networks `0` and `1` apply identical rules and constants (`11`, `7200`).
- `R-HDR-TIME-12` Caller owns parent ancestry verification and external clock sampling.

## Exclusions and Proof Obligations

- Excludes genesis (`height=0`), BIP94 timewarp, regtest overrides, testnet4, PoW `nBits`, `nVersion` gates, ancestry linkage, clock sampling, peer scoring, and retry or caching after `04`.
- Prove `host_now+7200 <= 2^63-1` never overflows `u64` or `i64`, `sorted[floor(count/2)]` matches Core upper-middle selection for even `count`, and boundaries `mtp` (`02`), `mtp+1`, `host_now+7200`, and `host_now+7201` (`04`) obey `R-HDR-TIME-09`.

## Field Annotation Examples

- Positive (`00`) `version=1`, `network=0`, `height=1`, `count=1`, `ancestors=[t0]` (`t0<4294967295`), `block_time=t0+1`, `host_now>=block_time-7200`
- Local dispatch (`01`) `height=0`, or `height=3` with `count=4`, or trailing byte
- Missing context (`03`) `height=5`, `count=4`, four timestamps
- Consensus (`02`) `count=min(11,height)`, `block_time=mtp` even if `u64(block_time) > host_now+7200`
- Operational (`04`) `count=min(11,height)`, `block_time > mtp`, `u64(block_time) = host_now+7201`
