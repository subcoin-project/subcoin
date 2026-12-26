# TASK-LOCAL-PRUNE

Normative language-independent rule-level function v1 for Subcoin local block pruning eligibility. Pure predicate with no host calls and no state changes.

## Ownership and Context

- Task and Format `TASK-LOCAL-PRUNE` v1, `FMT-LOCAL-PRUNE`, `spec/protocol.md` (`KeepWindow`), status `proposed`.
- Evidence `EV-LOCAL-PRUNE` (`N1`, `Q1`, recent and pinned retention).
- Owner Chainstate owns reservation sequences, permits, and service flags. Storage owns `storage/prune.rs`, barrier locking, and deletion.
- Applicability Subcoin local guarantee on mainnet (`0`) and default regtest (`1`) with no overrides, milestone `M3 local`.
- Activation Local guarantee only, not a consensus deployment. BIP 159 limited service checks the full 288-block window separately.
- Core Pin `C` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
- Core comparison `C/src/net_processing.cpp#L153-L156`, `C/src/validation.h#L75-L76` and `C/src/validation.cpp#L6380-L6387`. Local protections can retain more.

## FMT-LOCAL-PRUNE

Contract v1 deterministic little-endian frame, fixed-width integers, no trailing bytes, hex output tags.

Inputs (12 bytes exact)
- `0` `version` `u8` equals `1`.
- `1` `network` `u8` equals `0` mainnet or `1` default regtest.
- `2` `activeHeight` `u32` LE active chain tip height.
- `6` `activeBlockHeight` `u32` LE candidate block height, must satisfy `activeBlockHeight <= activeHeight`.
- `10` `protectedMask` `u8` bits `0` reader, `1` pending, `2` rollback, `3` unresolved lease release. Bits `4..7` malformed.
- `11` `permitted` `u8` bool (`0` false, `1` true).

Outputs
- `00` plus `u8` `canDelete` (`0` retain, `1` delete), 2 bytes.
- `01` invalid envelope, length, heights, mask, or bool.
- `02` predicate failure, no permit.
- `03` reserved missing context, unused.
- `04` reserved future time, unused.

## Clauses

- R-LOCAL-PRUNE-01 Return `01` if byte length is not 12, `version` is not 1, or `network` is outside `0..1`.
- R-LOCAL-PRUNE-02 Return `01` if `activeBlockHeight > activeHeight`.
- R-LOCAL-PRUNE-03 Return `01` if `(protectedMask & 0xF0) != 0` or `permitted` is outside `0..1`.
- R-LOCAL-PRUNE-04 Precedence 1 after format checks, return `02` if `permitted == 0`.
- R-LOCAL-PRUNE-05 Precedence 2, compute `distance = activeHeight - activeBlockHeight` and return `00 01` iff `distance >= 288` and `protectedMask == 0`.
- R-LOCAL-PRUNE-06 Precedence 3, otherwise return `00 00` so distance `287` is retained and any protection bit blocks deletion.

## State, Protocol, and Failure Effects

- Two authorities guard writes. Chainstate reserves then authorizes pruning with a distinct permit. Storage re-verifies ID, digest, `RulesId`, and base generation inside one writer transaction under the publication barrier.
- Pruned blocks keep headers and availability flags while `meta` updates prune floor atomically. Old namespaces retire after readers finish, and `outcomes` retains 4,096 terminal operations plus retirement watermark.
- One unresolved writer fences mutations, and uncertain completion fences mutations and snapshots. Bit 3 (unresolved lease release) blocks pruning and new work pending recovery.
- Service guards require 288 complete blocks and undo before BIP 159 limited service, disable it if broken across restart, and never advertise archive in pruned mode.
- No consensus failures occur here. Dispatch failures return `01` or `02`. Operational guards return `00 00`, and exhaustion or fences leave the prior durable view intact.

## Field Annotations

- Positive delete `activeHeight=288`, `activeBlockHeight=0`, `protectedMask=0x00`, `permitted=1` has distance `288` and yields `00 01`.
- Positive retain boundary `activeHeight=287`, `activeBlockHeight=0`, `protectedMask=0x00`, `permitted=1` has distance `287` and yields `00 00`.
- Positive retain protected `activeHeight=500`, `activeBlockHeight=100`, `protectedMask=0x08`, `permitted=1` yields `00 00`.
- Negative unpermitted `permitted=0` overrides clear distance and mask and yields `02`.
- Negative malformed `activeBlockHeight > activeHeight` or `protectedMask=0x10` yields `01`.

## Dependencies, Exclusions, and Proof Obligations

- Dependencies single-process SQLite WAL with `synchronous=FULL` and macOS `fullfsync`, reservation tracking, and reader lease accounting (must be verified in the host profile).
- Exclusions deep recovery beyond 288 blocks rebuilds in isolated staging from validated ancestors and historical blocks by hash, disclosing lag if unavailable. Prune eligibility never implies full historical validity.
- Proof obligations for storage and scenario checks verify 287/288 boundary, whole-window limited service, no archive claim, below-window recovery, reader expiry, 4,096 operation retirement, and a 289-block reorg with historical source disconnected then restored.
