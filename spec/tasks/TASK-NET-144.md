# TASK-NET-144 WitnessRequest v1

Normative language-independent rule projection for BIP 144 witness `getdata` requests and witness wire rules. Pure function with no host calls, no state mutation, and no effect on consensus validation.

## Metadata

- Task `TASK-NET-144` `v1`, Frame `FMT-NET-144`, Evidence `EV-NET-144`, Rule `WitnessRequest`
- Owner Subcoin v2 local P2P peer-request layer (`M3 local`, `N1 B1`)
- Spec `B/bip-0144.mediawiki`, Status Deployed, Applicability `mainnet` (`0`) or `default regtest` (`1`), no overrides
- Activation `NODE_WITNESS` (`1 << 3`) in `version` `nServices` after v1 `version`/`verack`
- Dependencies None in seed (caller needs v1 handshake and separate SegWit validation)
- Core Pin `C` Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`
- Core Locations `C/src/net_processing.cpp#L1166-L1170`, `C/src/net_processing.cpp#L2591-L2598`, `C/src/protocol.h#L318-L320`, `C/src/protocol.h#L470-L486`, `C/src/primitives/transaction.h#L183-L258`
- Upstream Test `p2p_segwit.py`

## Embedded Frame FMT-NET-144

Contract v1 deterministic test frame, little-endian fixed-width numbers, raw 32-byte hash, hex tags. Exact length is 44 bytes with no trailing bytes.

- 0 (1B) `version` `u8` = `1`
- 1 (1B) `network` `u8` in `{0, 1}` (`0` mainnet, `1` default regtest)
- 2 (8B) `peerServices` `u64` LE (`supportsWitness = (peerServices & 8) != 0`)
- 10 (1B) `ready` `u8` in `{0, 1}`
- 11 (1B) `witnessRequired` `u8` in `{0, 1}`
- 12 (32B) `blockHash` raw 32-byte wire hash

Output is `01` (1B) on dispatch error, `03` (1B) on reschedule, or `00` plus 37-byte one-entry `getdata` payload (38B total, `CompactSize` `01`, LE `u32` `0x40000002` if `supportsWitness` else `0x00000002`, raw `blockHash`). Tags `02` and `04` are unused.

## Predicate, Boundaries, and Precedence

1. Dispatch runs first. Length `!= 44`, `version != 1`, `network` not in `{0, 1}`, or non-boolean `ready`/`witnessRequired` returns `01`.
2. Context runs second. `!ready` or `(witnessRequired && !supportsWitness)` returns `03`.
3. Projection runs third. Return `00`, `01`, LE `u32` (`0x40000002` if `supportsWitness` else `0x00000002`), raw `blockHash`.
4. Boundaries are `peerServices` `0` vs `8`, `0xfffffffffffffff7`, `ready=0` overriding `supportsWitness` to `03`, and `witnessRequired=0` with `supportsWitness` selecting `0x40000002`.

## Witness Wire Rules and Normative Clauses

- `R-NET-144-01` Evaluate `FMT-NET-144` purely without host calls, mutation, or side effects.
- `R-NET-144-02` Return `01` on invalid envelope, length, trailing bytes, or non-boolean flag, then `03` if `!ready` or `witnessRequired && !supportsWitness`.
- `R-NET-144-03` On success emit `00` plus exact one-entry `getdata` payload (`01`, `0x40000002` if `supportsWitness` else `0x00000002`, raw `blockHash`).
- `R-NET-144-04` Caller full-block requests must prefer `NODE_WITNESS` peers and reschedule on `03` or timeout (8 sessions max, 16 in-flight per peer, 64 MiB receive queue).
- `R-NET-144-05` Use legacy tx format (`version`, `vin`, `vout`, `lock_time`) when witnesses are empty and extended format (`version`, `marker=0x00`, `flag=0x01`, `vin`, `vout`, `script_witnesses[]`, `lock_time`) when non-empty.
- `R-NET-144-06` Decode `script_witnesses[]` as `txin_count` ordered stacks (`CompactSize` count, items of `CompactSize` length plus bytes, empty stack `0x00`), reject extended empty-witness or `flag & ~0x01 != 0`, and use legacy only when `allow_witness` is false.
- `R-NET-144-07` Distinguish serialized wire data from witness commitment (`txid` hashes legacy bytes, `wtxid` hashes witness bytes per C/src/primitives/transaction.cpp#L81-L92, identical to txid when no witness) and never infer full historical validity from valid decoding or projection.
- `R-NET-144-08` Enforce allocation limits for every response. Drain and discard unmatched bodies. Decode matched responses under BIP 144, including stripped bodies, without bypassing commitment checks or equating operational mismatch to consensus invalidity.

## State, Effects, Invariants, and Failure Separation

Pure task state and effects are none. Caller sends `getdata` or reschedules. Invariants enforce purity, `01`-`03`-`00` precedence, exact 37-byte `getdata` output, and zero consensus effect. Local dispatch (`01`) covers bad input, operational failure (`03`, timeout, stripped or unsolicited response) triggers rescheduling, and consensus failure belongs solely to validation.

## Field-Annotated Examples

- Positive witness (`version=1`, `network=0`, `peerServices=8`, `ready=1`, `witnessRequired=1`, `blockHash=<32B>`) -> `00`, `01`, `0x40000002` LE, `<32B>`.
- Positive legacy (`version=1`, `network=1`, `peerServices=1`, `ready=1`, `witnessRequired=0`, `blockHash=<32B>`) -> `00`, `01`, `0x00000002` LE, `<32B>`.
- Negative reschedule (`version=1`, `network=0`, `peerServices=1`, `ready=1`, `witnessRequired=1`, `blockHash=<32B>`) or `ready=0` -> `03`.
- Negative dispatch (`version=1`, `network=0`, `peerServices=8`, `ready=2`, `witnessRequired=1`, `blockHash=<32B>`) or wrong length -> `01`.

## Proof Obligations and Exclusions

Proof obligations (`EV-NET-144`) verify `NODE_WITNESS` masking, `01`/`03`/`00` precedence, exact `getdata` wire bytes, capable-peer preference, empty-witness and unknown-flag rejection, stripped vs full witness distinction, and unsolicited responses. Exclusions cover P2P framing, BIP 324 v2 transport, SegWit consensus validation, neutral vectors, and production Rust code.
