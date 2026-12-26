# TASK-DEP-09 Taproot DeploymentState v1

Pure language-independent rule computing Bitcoin Taproot deployment status from genesis to candidate height `H`.

## Scope and Provenance

- **Task** `TASK-DEP-09` v1, operation `DeploymentState`, owner `DEP-09` (consensus, M2 native), evidence `EV-DEP-09`.
- **Applicability** Mainnet (`00`) and default regtest (`01`), no overrides.
- **Core Pin** `C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, status Deployed (`B/bip-0009.mediawiki` States).
- **Core Locations** `C/src/versionbits.cpp#L26-L114` (state machine), `C/src/versionbits.cpp#L309-L333` (excluded warning checker), `C/src/kernel/chainparams.cpp#L110-L115` and `C/src/kernel/chainparams.cpp#L589-L594`, `C/src/versionbits.h#L20-L25`, `C/src/test/versionbits_tests.cpp#L188-L192`.
- **Dependencies** None identified in seed. Pure function with no host calls, cache writes, or failure side effects.

## Activation Context

- **Mainnet (`00`)** Taproot `bit=2`, `nStartTime=1619222400`, `nTimeout=1628640000`, `min_activation_height=709632`, `threshold=1815`, `period=2016`.
- **Regtest (`01`)** Taproot `bit=2`, `nStartTime=ALWAYS_ACTIVE`, `nTimeout=NO_TIMEOUT`, `min_activation_height=0`, `threshold=108`, `period=144`.

## Embedded Wire Contract FMT-DEP-09

Contract v1 deterministic test-only frame using little-endian fixed-width integers (no hashes in this task) and exact length without trailing bytes.

Input is `u8 version` (`01`), `u8 network` (`00` or `01`), `u32 H` (`1..2147483647`), `u32 count`, then `count` records of `u32 endParentMTP` and `u16 validSignalCount` (`10+count*6` bytes in unbounded arithmetic).

Output tags are hex. Success returns `00` plus `u8 status` (`00` `DEFINED`, `01` `STARTED`, `02` `LOCKED_IN`, `03` `ACTIVE`, `04` `FAILED`). Local dispatch and framing failures return `01`. Operational missing context returns `03`. Consensus predicate failure (`02`) and future time (`04`) are unused because `DeploymentState` is a total status projection without wall-clock input.

## Normative Clauses

- **R-DEP-09-01** Return `01` if `version!=01`, `network` is not `00` or `01`, byte length `!=10+count*6`, or `H` is outside `1..2147483647`.
- **R-DEP-09-02** Set `required=0` on regtest (`ALWAYS_ACTIVE`) and `required=floor(H/2016)` on mainnet.
- **R-DEP-09-03** Return `01` if `count>required` or any record has `validSignalCount>period`, preceding missing-context checks.
- **R-DEP-09-04** Return `03` if `count<required` after `01` checks pass (mainnet only since `ALWAYS_ACTIVE` requires zero records).
- **R-DEP-09-05** On regtest (`01`) with `count==0`, return `00 03` (`ACTIVE`).
- **R-DEP-09-06** On mainnet (`00`), initialize `state=DEFINED` (`00`) and fold forward over `i=0..required-1`, where period `i` covers heights `i*2016..(i+1)*2016-1` and `nextStart=(i+1)*2016`.
- **R-DEP-09-07** In `DEFINED`, transition to `STARTED` (`01`) if `endParentMTP>=1619222400`, else stay `DEFINED`.
- **R-DEP-09-08** In `STARTED`, transition to `LOCKED_IN` (`02`) if `validSignalCount>=1815`, else `FAILED` (`04`) if `endParentMTP>=1628640000`, else stay `STARTED`.
- **R-DEP-09-09** In `LOCKED_IN`, transition to `ACTIVE` (`03`) if `nextStart>=709632`, else stay `LOCKED_IN`.
- **R-DEP-09-10** Keep `ACTIVE` and `FAILED` terminal across remaining periods, then return `00` plus final `state`.
- **R-DEP-09-11** Extraction defines `endParentMTP` as MTP at `(i+1)*period-1` and `validSignalCount` as period blocks matching `(nVersion&0xE0000000)==0x20000000` and `((nVersion>>2)&1)!=0` (`C/src/versionbits_impl.h#L68-L81`).
- **R-DEP-09-12** Never infer full historical chain validity from a valid projected status.

## Core Differences from BIP9

- `C/src/versionbits.cpp#L93-L96` checks `count>=nThreshold` before `endParentMTP>=nTimeTimeout`, so hitting both locks in rather than failing as in `B/bip-0009.mediawiki`.
- `C/src/versionbits.cpp#L100-L105` holds `LOCKED_IN` until `nextStart>=min_activation_height` (`709632`) instead of one period.
- `C/src/versionbits.cpp#L28-L42` uses per-deployment `period` and `threshold` (`1815` of `2016`, 90 percent) plus `ALWAYS_ACTIVE` and `NEVER_ACTIVE`.
- `C/src/versionbits.cpp#L77-L82` has no `DEFINED` to `FAILED` jump. Forward folding avoids the backward cutoff in `C/src/versionbits.cpp#L57-L60` assuming monotonic MTP.

## Field-Annotated Examples

- Positive mainnet `01` (ver) `00` (mainnet) `e0070000` (`H=2016`) `01000000` (`count=1`) `805f8360` (`endParentMTP=1619222400`) `1707` (`signals=1815`) returns `00 01` (`STARTED`).
- Positive regtest `01` (ver) `01` (regtest) `01000000` (`H=1`) `00000000` (`count=0`) returns `00 03` (`ACTIVE`).
- Negative regtest `01 01 90000000 01000000` plus 6 record bytes (`count=1` under `ALWAYS_ACTIVE`) returns `01`.
- Negative mainnet `01 00 e0070000 00000000` (`H=2016`, `count=0<required`) returns `03`.
- Negative mainnet record with `validSignalCount=2017` (`e107>2016`) returns `01`.

## Exclusions and Proof Obligations

Exclusions cover Taproot Script verification flags (separate from deployment state), other deployments, `WarningBitsConditionChecker`, header or MTP decoding, network overrides, and historical chain validity.

Invariants and proof obligations (`H1`) cover `validSignalCount` threshold vs one signal short (`1815` vs `1814`), threshold precedence over timeout tie, `min_activation_height` boundary (`709631` vs `709632`), period alignment `H=1..2015` `DEFINED`, `ALWAYS_ACTIVE` zero-record check, and `01` precedence over `03`.

Require verified candidate ancestry and nondecreasing period MTPs for historical claims. Synthetic summaries are only fold inputs. BIP9 checks timeout even in DEFINED. Here DEFINED tests start only, and activation is delayed until the minimum height.
