# TASK-LOCAL-SERVE ServeBlock

Normative language-independent rule authorizing local block materialization inside the retained 288-block window under Contract v1. Pure function with no host calls, I/O, or state mutations.

## Metadata

- **Task ID** `TASK-LOCAL-SERVE` (`ServeBlock`, v1), format `FMT-LOCAL-SERVE`, evidence `EV-LOCAL-SERVE`
- **Owner** M3 local serving boundary (`spec/protocol.md`, `ServeBlock`)
- **Applicability and Activation** Mainnet (`0`) and default regtest (`1`), no overrides, proposed local M3 retained-block guarantee with no archive claim
- **Core Reference** `C/src/net_processing.cpp#L2384-L2398` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, deployed in Core with local differences (`p2p_node_network_limited.py` for the Core window)
- **Dependencies** N1 288-block retention, Q1 pinned query lease (`SnapshotReply`)

## Inputs and FMT-LOCAL-SERVE

Little-endian fixed-width integers. Total input is 15 bytes with no trailing bytes.

| Offset | Type | Field | Domain |
| --- | --- | --- | --- |
| 0 | `u8` | `version` | Must equal `1` |
| 1 | `u8` | `network` | `0` mainnet or `1` default regtest |
| 2 | `u32` | `activeHeight` | `0` through `0xFFFFFFFF` |
| 6 | `u32` | `requestedHeight` | Any `u32` |
| 10 | `u8` | `serviceEnabled` | `0` or `1` |
| 11 | `u8` | `activeHashMatches` | `0` or `1` |
| 12 | `u8` | `retained` | `0` or `1` |
| 13 | `u8` | `pinned` | `0` or `1` |
| 14 | `u8` | `expired` | `0` or `1` |

Output is 1 hex byte with no payload (`00`, `01`, `02`, `03`, or `05`). Tag `04` is unused.

## Rules and Precedence

- `R-LOCAL-SERVE-01` Reject length != 15, `version != 1`, `network` outside `{0, 1}`, or any boolean outside `{0, 1}` with `01`.
- `R-LOCAL-SERVE-02` Next reject `serviceEnabled == 0`, `activeHashMatches == 0`, `requestedHeight > activeHeight`, or `(activeHeight - requestedHeight) >= 288` with `02` (`no service`).
- `R-LOCAL-SERVE-03` Next reject `expired == 1` with `05` (`SnapshotExpired`) before `03`.
- `R-LOCAL-SERVE-04` Next reject `pinned == 0` or `retained == 0` with `03` (`unavailable`).
- `R-LOCAL-SERVE-05` Otherwise return `00` authorizing materialization only, with no wire send.
- `R-LOCAL-SERVE-06` Before actual wire send, check full-body hash and witness integrity under the pinned snapshot, verify `SnapshotReply` generation and tip tags without rebinding old data, and enforce response size bounds.
- `R-LOCAL-SERVE-07` Separate local dispatch error `01`, policy refusal `02`, and operational failures `05` and `03` from consensus invalidity.
- `R-LOCAL-SERVE-08` Do not infer full historical validity or archive coverage from `00`.

## Core Differences

Core at `C/src/net_processing.cpp#L2384-L2398` permits `distance <= 290` (`288 + 2` race buffer), exempts `NoBan` peers, sets `fDisconnect`, supports `NODE_NETWORK` archive serving, and checks `BLOCK_HAVE_DATA` directly. Subcoin cuts off at `distance >= 288` (serving `0` through `287`) to prevent prune-depth fingerprinting, removes permission bypasses and archive paths, emits pure tags without disconnecting, and requires a live snapshot lease.

## Ownership, Invariants, and Failure Effects

Chainstate owns active-chain scope and `SnapshotReply` verification. Storage owns retention and the 32-lease five-second query pool isolated from the two validation handles. Invariant permits materialization only for a retained active block within distance `287` under a live lease. On `05`, the host cancels and releases the SQL transaction after worker exit, blocking pruning and new work if release fails.

## Exclusions

Excludes disk reads, witness encoding, P2P `getdata` parsing, peer disconnection, and consensus validation.

## Proof Obligations

- Check strict precedence `01` before `02` before `05` before `03` before `00` with overlapping flags.
- Check boundaries `distance == 0` (`00`), `287` (`00`), `288` (`02`), and `requestedHeight > activeHeight` (`02`) without underflow.
- Check `00` never triggers wire send before full-body and snapshot-tag verification.

## Field Annotation Examples

- Positive annotation uses `version=1`, `network=1`, `activeHeight=500`, `requestedHeight=213` (`distance=287`), `serviceEnabled=1`, `activeHashMatches=1`, `retained=1`, `pinned=1`, `expired=0` for `00`.
- Negative annotation (policy) uses `requestedHeight=212` (`distance=288`) or `requestedHeight=501` for `02` even with `expired=1`.
- Negative annotation (lease) uses in-window active flags with `expired=1`, `pinned=0` for `05`, and `expired=0`, `pinned=0` for `03`.
