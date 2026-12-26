# TASK-NET-159 AdvertiseWindow

Normative language-independent rule for local BIP 159 `NODE_NETWORK_LIMITED` advertisement under Contract v1. Pure function with no host calls, I/O, or state mutations.

## Metadata

- **Task ID** `TASK-NET-159` (`AdvertiseWindow`, v1), format `FMT-NET-159`, evidence `EV-NET-159`
- **Owner** M3 local P2P service advertisement policy
- **Applicability and Activation** Mainnet (`0`) and default regtest (`1`) with no overrides, deployed per `B/bip-0159.mediawiki` Specification
- **Core Reference** `C/src/net_processing.cpp#L153-L156` and `C/src/net_processing.cpp#L1533-L1536` at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, status deployed (C/src/validation.h#L75-L76 and `p2p_node_network_limited.py` for the Core window)
- **Dependencies** N1 durable 288-block complete body and undo retention, restart recovery verification

## Inputs and FMT-NET-159

Little-endian fixed-width integers. Total input is 13 bytes with no trailing bytes.

| Offset | Type | Field | Domain |
| --- | --- | --- | --- |
| 0 | `u8` | `version` | Must equal `1` |
| 1 | `u8` | `network` | `0` mainnet or `1` default regtest |
| 2 | `u32` | `activeHeight` | `0` through `0xFFFFFFFF` |
| 6 | `u32` | `consecutiveCompleteCount` | Tip-inclusive complete count, `<= u64(activeHeight) + 1` |
| 10 | `u8` | `serviceConfigured` | `0` or `1` |
| 11 | `u8` | `safeToServe` | `0` or `1` |
| 12 | `u8` | `recoveryVerified` | `0` or `1` |

Output tags are hex. Invalid input returns 1 byte `01`. Valid input returns 9 bytes `00` plus `u64` little-endian `additionalServiceBits` (`0x400` or `0x0`). Tags `02`, `03`, and `04` are unused.

## Rules and Precedence

- `R-NET-159-01` Reject length != 13, `version != 1`, `network` outside `{0, 1}`, non-boolean flags, or `u64(consecutiveCompleteCount) > u64(activeHeight) + 1` with `01`.
- `R-NET-159-02` When all three booleans equal `1` and `consecutiveCompleteCount >= 288`, return `00` plus `u64` `0x400` (`NODE_NETWORK_LIMITED`, bit 10).
- `R-NET-159-03` Otherwise return `00` plus `u64` `0x0` so any retention gap below 288, unverified recovery, or unsafe operational state disables advertisement.
- `R-NET-159-04` Never set `NODE_NETWORK` (`0x1`) or any automatic archive claim even when `consecutiveCompleteCount == u64(activeHeight) + 1`.
- `R-NET-159-05` For outbound peer selection past initial block download, use the local depth limit in PE-09. Core independently uses a time-based connection threshold at C/src/net_processing.cpp lines 1342–1345 and 1759–1768 and a two-block request margin (`C/src/net_processing.cpp#L1533-L1536`).
- `R-NET-159-06` Separate local dispatch error `01` from operational suppression (`00` plus `0x0`) and never classify either as a consensus failure.
- `R-NET-159-07` Do not infer full historical validity or archive completeness from a valid `0x400` output.

## Ownership, Invariants, and Failure Effects

Chainstate and storage own `activeHeight` and durable `consecutiveCompleteCount` covering complete blocks and undo data. Node lifecycle owns `serviceConfigured`, `safeToServe`, and `recoveryVerified`. Invariant requires `0x400` only while a contiguous durable 288-block window exists and recovery is verified. On restart before verification, failed snapshot release, writer fence, or resource exhaustion, the caller clears `safeToServe` or `recoveryVerified` to `0`, disabling advertisement with no other effects.

## Exclusions

Excludes P2P wire framing, socket selection, `addr` relay, archive serving, consensus validation, and host clock or disk access.

## Proof Obligations

- Check exact threshold `consecutiveCompleteCount = 287` (`0x0`) against `288` (`0x400`), including `activeHeight = 287`.
- Check `u64` widening at `activeHeight = 0xFFFFFFFF` and `01` rejection when `consecutiveCompleteCount > activeHeight + 1`.
- Check each boolean flag independently gates `0x400` and output never sets `NODE_NETWORK` or unknown bits.
- Confirm the 144-block outbound buffer rationale against the 288-block serving guarantee.

## Field Annotation Examples

- Positive annotation sets `version=1`, `network=0`, `activeHeight=287`, `consecutiveCompleteCount=288`, `serviceConfigured=1`, `safeToServe=1`, `recoveryVerified=1` to illustrate the minimum durable window returning `00` plus `0x400`.
- Negative annotation (suppressed) sets `consecutiveCompleteCount=287` or `recoveryVerified=0` to illustrate valid suppression returning `00` plus `0x0`.
- Negative annotation (invalid) sets `activeHeight=286` with `consecutiveCompleteCount=288`, or `safeToServe=2`, to illustrate domain rejection `01`.
