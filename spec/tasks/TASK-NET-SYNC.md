# TASK-NET-SYNC

| Field | Value |
| --- | --- |
| Task ID | `TASK-NET-SYNC` |
| Embedded Format | `FMT-NET-SYNC` |
| Owner | P2P transport and request scheduler (`RequestScheduling`, `Schedule`) |
| Stage and Applicability | M3 local outbound block-only P2P on mainnet and default regtest |
| Evidence ID | `EV-NET-SYNC` |
| Proof Obligations | `N1`, `X1` |
| Core Pin | `C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321` |
| Primary Core Anchor | `C/src/net_processing.cpp#L4865-L4900` |
| Status | Normative v1 local qualification draft |

## Ownership, Invariants, and Activation Context

`TASK-NET-SYNC` specifies the native Bitcoin v1 outbound block-only transport and a pure deterministic queue-admission projection. No complete BIP governs block request scheduling. The daemon starts offline by default and connects only to explicit configured peers (private regtest peers during local qualification, starting with at least two independent Core peers). BIP 144 witness blocks and BIP 130 `sendheaders` are used when negotiated.

The transport adapter owns TCP framing, handshake readiness, peer session tracking, per-peer in-flight slots, bounded receive and orphan byte accounting, and stall timeouts. Chainstate owns the logical job table, active request IDs, validation job identities `(instance, sequence, view, input_digest, step)`, branch eligibility, and storage permits. Consensus owns block and header validity. Transport never mutates active chain state, never bumps durable storage generation, never issues permits, and carries zero consensus validity authority. A valid queue admission or delivered block frame never implies full historical validity.

Transport runs under the single driver event order with bounded queues isolated from the two validation workers (one dedicated validation read handle each) and the pool of at most 32 shared query leases. Transport must continue polling completions and deadlines without blocking on storage readers or writers.

## Exclusions and Deferred Protocols

- BIP 152 compact blocks, BIP 155 `addrv2`, and BIP 324 v2 encrypted transport are explicitly deferred. BIP 324 must be qualified separately before advertising.
- Inbound peer listening, transaction and mempool relay, peer gossip discovery, DNS seeds, and archive service claims are excluded from outbound block-only qualification.
- Network magic overrides and custom chain parameters are forbidden. Only mainnet and default regtest are valid.

## Native Bitcoin v1 Transport Specification

### Wire Envelope

Every v1 message starts with a 24-byte header (`CMessageHeader`) followed immediately by `length` payload bytes.

1. `magic` (4 bytes) must equal `f9beb4d9` on mainnet or `fabfb5da` on default regtest. Any mismatch closes the session immediately.
2. `command` (12 bytes) holds a non-empty ASCII command string padded with trailing `0x00` bytes. Every byte before the first `0x00` must be printable ASCII (`0x20..=0x7e`, C/src/protocol.cpp#L26-L43, nonempty is local) and every byte after the first `0x00` must be `0x00`.
3. `length` (4 bytes unsigned little-endian) gives the payload byte count. Transport must reject `length > 4000000` (`MAX_PROTOCOL_MESSAGE_LENGTH`) before allocating payload memory and disconnect the peer.
4. `checksum` (4 bytes) equals the first 4 bytes of `SHA256(SHA256(payload))`. Empty payloads use `5df6e0e2` (double-SHA256 prefix of empty input).

Check the command before payload admission and the checksum after reading `length` bytes. On failure disconnect, discard buffered frames and do not dispatch. A new session starts with an empty parser.

### Handshake and Service Checks

Upon outbound connection, the local node sends `version` immediately and rejects or ignores operational messages until handshake completion.

`version` payload fields are encoded in little-endian order except network ports.

- `version` (`i32`, 4 bytes) advertises `70016` (`PROTOCOL_VERSION`). Disconnect any peer advertising `< 31800` (`MIN_PEER_PROTO_VERSION`).
- `services` (u64 LE) is zero for the outbound-only profile. Limited service requires TASK-NET-159 and TASK-LOCAL-SERVE before advertising 0x408 (witness and limited). Never claim archive service. Require peer NODE_WITNESS (8) plus NODE_NETWORK (1) for historical IBD. For recent catch-up allow witness with NODE_NETWORK_LIMITED (1024) within the TASK-NET-159 buffer.
- `timestamp` (`i64`, 8 bytes) carries UNIX seconds. Negative incoming values clamp to `0`.
- `addr_recv` (26 bytes) carries 8 ignored service bytes, 16 IPv6-mapped address bytes, and a 2-byte big-endian port.
- If bytes remain after addr_recv, read addr_from and nonce as one required pair. Parse each later field only if bytes remain. The fields are `addr_from` (26 ignored bytes), `nonce` (`u64`, 8 bytes, disconnect on match with any local outbound nonce, additional local guard, Core checks inbound at C/src/net_processing.cpp#L3649-L3649), `user_agent` (CompactSize length plus opaque bytes capped at `MAX_SUBVERSION_LENGTH` 256 bytes, C/src/net.h#L67-L67), `start_height` (`i32`, 4 bytes), and `relay` (`u8`, local node sends `0x00` to disable transaction `inv` relay).

Redundant `version` or redundant `verack` messages are ignored without disconnect. Upon accepting a valid `version`, the node sends `verack` (empty payload). When peer `version >= 70012` (`SENDHEADERS_VERSION`), the node sends `sendheaders` (empty payload, BIP 130) after handshake only when TASK-NET-130 permits, to prefer header announcements. A session reaches `ready = 1` only after both valid `version` and `verack` complete.

### Headers, Inventory, and Block Parsing

- `getheaders` (outbound) encodes `version` (`u32`), CompactSize `hash_count` (`1..101`), `hash_count` raw 32-byte locator hashes from newest to genesis, and a 32-byte `hash_stop` (all zero for a full batch).
- `headers` (inbound) encodes CompactSize `count` followed by `count` entries, each an 80-byte raw block header plus one canonical range-checked CompactSize transaction count (send zero, consume and ignore even nonzero on receipt). If `count > 2000` (`MAX_HEADERS_RESULTS`) or trailing bytes remain, discard the message and disconnect.
- `inv` (inbound) encodes CompactSize `count` (`<= 50000`, `MAX_INV_SZ`, else discard and disconnect) followed by 36-byte vectors (`type` `u32` LE plus 32-byte raw hash). Block announcements (`MSG_BLOCK = 2`, never the witness request flag, C/src/protocol.h#L470-L486) trigger `getheaders` rather than blind block downloads. Non-block inventory entries are ignored.
- `getdata` (outbound) encodes CompactSize `count` (`1 <= count <= 1000`, `MAX_GETDATA_SZ`, also capped by remaining per-peer `inFlight` headroom) followed by 36-byte entries using `MSG_WITNESS_BLOCK` (`0x40000002`, BIP 144) and scheduler-selected header hashes.
- `block` (inbound) carries a BIP 144 witness-serialized block within `4000000` bytes. Reject a body shorter than 81 bytes before indexing. Transport hashes the first 80 bytes locally via double-SHA256 to derive the actual block hash and never trusts advertised hashes.
- `ping` and `pong` (BIP 31 when `version > 60000`) carry an 8-byte `u64` nonce for liveness checks.

### Ordering, Request Matching, and Dispatch Split

Synchronization is strictly header-first. Transport submits parsed headers to chainstate and issues `getdata` only for scheduler-approved header hashes across diverse outbound peers.

Block receipt and dispatch check are distinct steps. Receipt covers framing, magic, command syntax, `payloadSize <= 4000000`, and checksum verification. Dispatch check verifies `ready == 1`, computes `actual_hash = SHA256d(payload[0..80])`, and matches an active `(peer, actual_hash)` request owned by the scheduler. Unrequested, duplicate, pre-ready, or stale post-cancellation blocks are ignored and their reserved bytes released immediately. Joined requests for the same block hash share one reservation and are never counted twice.

### Liveness, Bounds, Orphans, Timeouts, and Retry

- Session cap allows `1..=8` open outbound sessions.
- Per-peer in-flight cap allows `0..=16` concurrent block requests (`MAX_BLOCKS_IN_TRANSIT_PER_PEER`).
- Aggregate receive queue cap allows at most `536870912` bytes (512 MiB) across all peers, including framing buffers, partial and unsolicited payloads, dispatch and retained bodies. Keep no orphan body cache for this profile. Unrequested orphans are never cached.
- Local monotonic deadlines are 10 s for version/verack, 30 s for headers, 120 s per block. After 120 s idle send ping with fresh u64 LE nonce for versions above 60000. Expect matching pong within 60 s. Reply to peer ping with the same nonce. Older versions use empty ping without a pong expectation. On reconnect wait 1, 2, 4, 8, 16, 32 then 60 s capped per peer. Reset after useful delivery.
- Retire only timed-out, disconnected or explicitly cancelled requests. Free their slots and untransferred bytes once, ignore stale replies and reschedule missing work. Backpressure on admission defers that work without releasing live reservations. A read stall consumes no bytes and preserves the reservation. Scheduling timeouts, disconnects, orphan evictions, and backpressure never mark a block consensus-invalid.

## Test Projection FMT-NET-SYNC

`FMT-NET-SYNC` projects pre-allocation block queue admission as a pure deterministic function with no host calls and no external state changes. All multi-byte integers are unsigned fixed-width little-endian. All output tags are hex bytes.

### Input Frame Layout

Total input length must be exactly 14 bytes with no trailing bytes.

| Offset | Field | Type | Valid Domain |
| --- | --- | --- | --- |
| `0` | `contract_version` | `u8` | `1` |
| `1` | `network` | `u8` | `0` (mainnet) or `1` (default regtest) |
| `2` | `openSessions` | `u8` | `1..=8` |
| `3` | `inFlight` | `u8` | `0..=16` (this peer) |
| `4..8` | `reservedBytes` | `u32` LE | `0..=536870912` |
| `8..12` | `payloadSize` | `u32` LE | `0..=4294967295` |
| `12` | `ready` | `u8` | `0` or `1` |
| `13` | `expectedHashRequest` | `u8` | `0` or `1` |

### Exact Predicate, Precedence, and Output

Rules execute strictly in the following order. The first matching failure terminates evaluation.

1. Envelope and domain check. If frame length `!= 14`, `contract_version != 1`, `network` not in `{0, 1}`, `openSessions` not in `1..=8`, `inFlight` not in `0..=16`, `reservedBytes > 536870912`, `ready` not in `{0, 1}`, or `expectedHashRequest` not in `{0, 1}`, return `01`.
2. Protocol size gate. If `payloadSize > 4000000`, return `02` (transport discard before allocation).
3. Readiness and request match gate. If `ready == 0` or `expectedHashRequest == 0`, return `05` (ignore and release).
4. Capacity gate. If `inFlight == 16` or `u64(reservedBytes) + u64(payloadSize) > 536870912`, return `03` (backpressure).
5. Admission success. Compute `updatedInFlight = inFlight + 1` (`u8`) and `updatedReserved = reservedBytes + payloadSize` (`u32` LE), then return `00` followed by `updatedInFlight` and `updatedReserved` (6 bytes total).

Tag `04` (future time) is never emitted by `TASK-NET-SYNC`.

### Field Annotation Examples

Positive and negative illustrations annotate field roles only and omit fixture outputs.

- Positive admission fields set `contract_version = 1`, `network = 0` or `1`, `openSessions` within `1..=8`, `inFlight <= 15`, `payloadSize <= 4000000`, `ready = 1`, `expectedHashRequest = 1`, and `reservedBytes + payloadSize <= 536870912`, yielding `00` with incremented `inFlight` and `reservedBytes`.
- Negative domain fields set wrong length, `network = 2`, `openSessions = 0` or `9`, `inFlight = 17`, `reservedBytes = 536870913`, or boolean byte `>= 2`, yielding `01`.
- Negative size fields set `payloadSize = 4000001` with valid domains, yielding `02` ahead of readiness or capacity checks.
- Negative dispatch fields set `ready = 0` (pre-verack) or `expectedHashRequest = 0` (unrequested, stale, or already-joined duplicate) with `payloadSize <= 4000000`, yielding `05` ahead of capacity checks.
- Negative capacity fields set `inFlight = 16` or `reservedBytes + payloadSize > 536870912` with `ready = 1`, `expectedHashRequest = 1`, and `payloadSize <= 4000000`, yielding `03`.

## Failure Classification

- Consensus failures belong exclusively to consensus and chainstate (invalid proof of work, merkle root, witness commitment, scripts, or inputs) and are never classified by `TASK-NET-SYNC`.
- Operational failures cover `02` transport discard (`payloadSize > 4000000`), `03` backpressure, bad magic, invalid command or checksum, oversized `headers` or `inv`, incompatible peer version or services, timeouts, disconnects, and bounded orphan eviction.
- Local dispatch failures cover `01` malformed projection input and `05` ignore-and-release for pre-ready, unrequested, stale, or duplicate joined responses.

## Normative Clauses

- `R-NET-SYNC-01` Every `FMT-NET-SYNC` input must be exactly 14 bytes with `contract_version = 1` and `network` in `{0, 1}`, else return `01`.
- `R-NET-SYNC-02` Any `openSessions` outside `1..=8`, `inFlight` outside `0..=16`, `reservedBytes > 536870912`, or non-boolean `ready` or `expectedHashRequest` must return `01`.
- `R-NET-SYNC-03` Any `payloadSize > 4000000` must return `02` before allocation and before readiness or queue capacity checks.
- `R-NET-SYNC-04` Any `ready == 0` or `expectedHashRequest == 0` after the size check must return `05` and reserve zero bytes or slots.
- `R-NET-SYNC-05` Either `inFlight == 16` or `u64(reservedBytes) + u64(payloadSize) > 536870912` after dispatch checks must return `03`.
- `R-NET-SYNC-06` Admitted requests must return `00` plus `u8 (inFlight + 1)` and `u32 LE (reservedBytes + payloadSize)` with no side effects.
- `R-NET-SYNC-07` One reservation covers one new request and a joined job for the same block hash must never be counted twice.
- `R-NET-SYNC-08` Transport must validate 24-byte v1 headers (`magic`, `command`, `length <= 4000000`, `checksum`) before dispatching any payload.
- `R-NET-SYNC-09` Outbound sessions must require `version >= 31800`, `NODE_WITNESS`, and `NODE_NETWORK` or `NODE_NETWORK_LIMITED` before readiness.
- `R-NET-SYNC-10` Outbound sessions must advertise only the selected profile service bits and `relay = 0`, reject self-connection nonces, and ignore redundant `version` or `verack`.
- `R-NET-SYNC-11` Transport must enforce `MAX_HEADERS_RESULTS = 2000`, `MAX_INV_SZ = 50000`, and outbound `MAX_GETDATA_SZ = 1000`. Inbound getdata uses MAX_INV_SZ.
- `R-NET-SYNC-12` Transport must match inbound `block` frames using locally computed `SHA256d(header_80B)` and never trust advertised hashes.
- `R-NET-SYNC-13` Receipt validation and dispatch matching must remain distinct so unmatched or stale blocks release bytes without entering consensus.
- `R-NET-SYNC-14` The 512 MiB (`536870912` byte) receive cap must account for all requested bytes including any bounded orphan cache.
- `R-NET-SYNC-15` Timeout or disconnect retires affected requests. Backpressure alone retires none. Preserve exact byte ownership, reschedule missing work and never infer consensus invalidity.
- `R-NET-SYNC-16` The daemon must start offline by default, connect only to explicit configured peers, and defer BIP 152, BIP 155, and BIP 324.
- `R-NET-SYNC-17` Transport must never issue storage permits, alter durable generation, starve validation or query pools, or claim full historical validity.

## Dependencies and Proof Obligations

- Dependencies include double-SHA256 hashing, chainstate header tracking and request scheduling, explicit peer configuration, and monotonic transport timers outside the pure projection.
- Proof obligation `N1` verifies deterministic queue admission, exact precedence, frozen caps and deadlines, and byte accounting across matched, unrequested, and backpressured frames under `EV-NET-SYNC`.
- Proof obligation `X1` verifies matched versus stale responses across cancellation, timeout, restart, and concurrent reads without double-counting joined jobs or leaking reserved bytes, under local ownership rules. Compare unsolicited blocks with `p2p_unrequested_blocks.py` and C/src/net_processing.cpp#L4865-L4900. Core can clear requests for other peers at C/src/net_processing.cpp#L3430-L3437. See C/src/net_processing.cpp#L1200-L1274 for request tracking.


## Linking the queue calculation to wire input

Before requesting a new body reserve 4,000,000 bytes and one slot. Use the projected payloadSize as the reservation amount, never an estimate supplied by a peer. Allow at most 16 requests per peer and 8 peers. Leave at least 1 MiB of the shared cap for control traffic. Only the scheduler can set expectedHashRequest. The maximum in the arithmetic projection may therefore exceed a reachable scheduling decision. Do not invoke the increment again at receipt. Read and hash the header through bounded scratch, match the session and outstanding hash, charge actual bytes to that reservation, and free slack. Keep the remaining charge until the last consumer releases it. If unsolicited, discard within a fixed buffer. Never release a different job's reservation. If retrying the same hash on a new session, ignore data from a closed session. Bitcoin carries no request ID. Within one session identical hash responses are interchangeable after fresh validation.

Use C/src/net.cpp#L728-L763 and C/src/net.cpp#L789-L839 for frame comparisons, C/src/net.h#L65-L67 and C/src/net_processing.h#L51-L51 for bounds, C/src/net_processing.cpp#L124-L131, C/src/net_processing.cpp#L3585-L3650, C/src/net_processing.cpp#L3821-L3837 and C/src/net_processing.cpp#L4816-L4847 for message handling. Network magic comes from C/src/kernel/chainparams.cpp#L125-L128 and C/src/kernel/chainparams.cpp#L599-L602. Protocol version constants use C/src/node/protocol_version.h#L12-L24. Timers, queue reservations and disconnection policy are local.
