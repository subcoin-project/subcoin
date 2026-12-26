# TASK-LOCAL-READ

Normative language-independent rule-level function v1 for Subcoin local snapshot read verification. Pure predicate with no host calls and no state changes.

## Ownership and Context

- Task and Format `TASK-LOCAL-READ` v1, `FMT-LOCAL-READ`, `spec/protocol.md` (`ReadGeneration`), status `proposed`.
- Evidence `EV-LOCAL-READ` (`Q1`, `X1`, pinned and mixed generation).
- Owner Chainstate owns query plans, job tables, and reply verification. Storage adapter owns the publication barrier, WAL snapshots, and leases.
- Applicability Subcoin local guarantee on mainnet (`0`) and default regtest (`1`) with no overrides, milestones `M1b–M3`.
- Activation Local node guarantee only, not a Bitcoin consensus deployment.
- Core Pin `C` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.
- Core comparison `C/src/rpc/blockchain.cpp#L1182-L1260` uses gettxout under cs_main. Local lease behavior is additional.

## FMT-LOCAL-READ

Contract v1 deterministic little-endian frame, fixed-width integers, no trailing bytes, hex output tags.

Inputs (32 bytes exact)
- `0` `version` `u8` equals `1`.
- `1` `network` `u8` equals `0` mainnet or `1` default regtest.
- `2` `pinGeneration` `u64` LE positive (`>= 1`).
- `10` `observedGeneration` `u64` LE positive (`>= 1`).
- `18` `latestGeneration` `u64` LE positive (`>= 1`).
- `26` `leaseAgeMillis` `u32` LE elapsed milliseconds.
- `30` `identityAndKeysMatch` `u8` bool (`0` false, `1` true).
- `31` `valueKind` `u8` (`0` unavailable, `1` absent, `2` present).

Outputs
- `00` plus `u64` LE `pinGeneration` plus `u8` `valueKind` (10 bytes) accepted read.
- `01` invalid envelope, length, or domain.
- `02` predicate failure, discard reply.
- `03` missing required context, value unavailable.
- `04` reserved future time tag, unused.
- `05` lease expired (`SnapshotExpired`).

## Clauses

- R-LOCAL-READ-01 Return `01` if byte length is not 32, `version` is not 1, or `network` is outside `0..1`.
- R-LOCAL-READ-02 Return `01` if `pinGeneration`, `observedGeneration`, or `latestGeneration` is 0.
- R-LOCAL-READ-03 Return `01` if `identityAndKeysMatch` is outside `0..1` or `valueKind` is outside `0..2`.
- R-LOCAL-READ-04 Precedence 1 after format checks, return `05` if `leaseAgeMillis >= 5000` (4999 valid, 5000 expired).
- R-LOCAL-READ-05 Precedence 2, return `02` if `pinGeneration != observedGeneration`, `latestGeneration < pinGeneration`, or `identityAndKeysMatch == 0`.
- R-LOCAL-READ-06 Precedence 3, return `03` if `valueKind == 0`.
- R-LOCAL-READ-07 Precedence 4, return `00` with `pinGeneration` and `valueKind`, never rebinding to `latestGeneration`.

## State, Protocol, and Failure Effects

- Two authorities enforce immutability. Chainstate checks scope and planned keys while storage acquires the publication barrier, opens a SQLite WAL read transaction, and pins `SELECT meta` before release. Types alone do not authenticate workers or persistence.
- Exclusive publication spans writer commit and generation bump so overlapping reads (`latestGeneration > pinGeneration`) stay valid on their immutable snapshot.
- Pool budget is 34 readers, 32 shared query leases (5000 ms, bounded bytes) plus 2 dedicated validation handles with separate queues and reserved completion slots.
- Uncertain writes fence mutations and new snapshots. Expired leases cancel with `SnapshotExpired` and release only after worker stop (5 s join or process exit, never closing live descriptors), blocking pruning and new work on failed release.
- No consensus failures occur here. Dispatch failures return `01` or `02`. Operational failures return `05` or `03` with no state change.

## Field Annotations

- Positive `pinGeneration=5`, `observedGeneration=5`, `latestGeneration=7`, `leaseAgeMillis=4999`, `identityAndKeysMatch=1`, `valueKind=2` yields `00`, generation `5`, kind `2`.
- Negative expiry `leaseAgeMillis=5000` precedes mismatch and unavailability and yields `05`.
- Negative mismatch `pinGeneration=6` with `observedGeneration=5`, `latestGeneration=5`, or `identityAndKeysMatch=0` yields `02`.
- Negative malformed `pinGeneration=0`, `valueKind=3`, or trailing byte yields `01`.

## Dependencies, Exclusions, and Proof Obligations

- Dependencies single-process SQLite WAL with foreign keys, `synchronous=FULL`, and macOS `fullfsync` plus `checkpoint_fullfsync` checked at open (must be verified in the host profile).
- Exclusions local atomicity only, no mempool, RPC wire framing, or consensus rules. A valid projected read never implies full historical validity.
- Proof obligations `Node.tla` checks barrier, writer fence, overlapping read across commit, and 1+1 pool isolation. `retry.rs` and `peer.rs` verify commit overlap, 32-lease saturation isolating validation handles, release progress, cancellation, shutdown, and shared-pool mutant failure.
