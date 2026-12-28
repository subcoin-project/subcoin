# Peer Session Wire Trace Supplement

Use these bounded one-event examples with TASK-NET-SYNC. Inputs to the wire adapter have already passed the allocation and ownership decisions in PE-09. The single block deadline represents the earliest outstanding request. Ignore inactive reader counters. PE-09 governs multiple deadlines, reconnects and release. Only HE-03 governs lease admission. All dates, addresses, nonces and locators here are injected fixture values.

## PE-00 Grammar, Wire Layout, and Precedence

TSV header: `id<TAB>network<TAB>before<TAB>event<TAB>after<TAB>effects` (ASCII only, 6 fields per line). `network` is `mainnet` (magic `f9beb4d9`) or `regtest` (default regtest, magic `fabfb5da`).

Fixed session parameters: `PROTO=70016`, `MIN_PROTO=31800`, `BIP31_MIN=60001`, `SENDHDR_VER=70012`, `MAX_MSG=4000000`, `MAX_UA=256`, `MAX_HDR=2000`, `MAX_INV=50000`, `MAX_SESSIONS=8`, `MAX_INFLIGHT=16`, `MAX_RX_CAP=536870912`, `CTRL_RESERVE=1048576`, `SCHED_CAP=535822336`, `MAX_QL=32`, `MAX_VH=2`, `LOCAL_NONCE=0x0102030405060708`, `PING_NONCE=0x1122334455667788`, `LOC_HASH=00*32`, `BACKOFF=(0,1,2,4,8,16,32,60)`.

State grammar (`before`, `after`), semicolon-separated in exact order:
`t=<u64>;on=<0|1>;ibd=<0|1>;ses=<0..8>;ph=<IDLE|WAIT_VER|WAIT_ACK|READY|CLOSED>;rdy=<0|1>;hsync=<0|1>;neg=<u32>;svc=0x<hex>;sh=<0|1>;pph=<0|1>;hi=<0|1>;inf=<0..16>;res=<0..536870912>;bo=<0|1|2|4|8|16|32|60>;ql=<0..32>;qw=<u32>;vh=<0..2>;dl=<hsd>,<hdd>,<bld>,<pgd>,<idl>;pn=<0|0xhex>;req=<csv64hex|->;rx=<hex|->`

Field roles: `t` monotonic seconds; `on` online flag (`0` default offline); `ibd` historical IBD (`1`) vs catch-up within 144-block buffer (`0`); `ses` open outbound sessions; `ph` session phase; `rdy` handshake complete (`1` iff `ph=READY`); `hsync` initial headers sync ready (`TASK-NET-130` `ready`); `neg` `min(70016, peer_ver)`; `svc` peer `nServices`; `sh` outbound `sendheaders` sent (`alreadySent`); `pph` peer `prefers_headers`; `hi` headers request in flight; `inf` peer in-flight blocks; `res` aggregate reserved bytes; `bo` peer reconnect backoff seconds; `ql` active shared query leases; `qw` queued query waiters; `vh` active dedicated validation read handles; `dl` deadlines (`-` unarmed) for handshake (`10`s), headers (`30`s), block (`120`s), pong (`60`s), idle ping (`120`s); `pn` pending outbound ping nonce; `req` ordered active 32B wire block hashes (raw SHA256d, lowercase 64-hex); `rx` buffered undecoded wire bytes.

Event grammar (`event`):
- `CONNECT(cfg=<0|1>,lsvc=0x<hex>)`
- `RX_BYTES(<hex>)`
- `HDR_SYNCED`
- `FETCH_BLOCK(<64hex>,wreq=<0|1>)`
- `TICK(<u64>)`

Effects grammar (`effects`): `NONE`, or comma-separated `TX(<cmd>:<frame_hex>)`, `ERR(<code>)`, `IGNORE(<reason>)`, `DISCONNECT(<reason>)`, `RESCHEDULE(<64hex>)`, `BACKPRESSURE_03`, `JOINED_REQ(<64hex>)`, `SUBMIT_HEADERS(<u32>)`, `DELIVER_BLOCK(<64hex>,<u32>)`, `BODY_RELEASED(<64hex>,<u32>)`, `BLK_TIMEOUT(<64hex>)`, `LEASE_GRANTED`, `LEASE_DEFERRED`, `LEASE_RELEASED`, `VAL_HANDLE_GRANTED`, `VAL_HANDLE_BUSY`, `VAL_HANDLE_RELEASED`.

Wire layout: Bitcoin v1 24-byte `CMessageHeader` (`magic` 4B, `command` 12B non-empty `0x20..0x7e` then all `0x00`, `length` u32 LE `<= 4000000`, `checksum` `SHA256d(payload)[:4]`), canonical `CompactSize` only, little-endian integers except big-endian 2B port in `net_addr`, raw 32B double-SHA256 hashes (wire byte order).

Mandatory precedence:
1. Entry (`CONNECT`): `on==1` -> `cfg==1` -> `lsvc in {0x0, 0x408}` -> `ph in {IDLE, CLOSED}` -> `ses < 8` -> retry time reached.
2. Framing (`RX_BYTES`): if `ph in {IDLE, CLOSED}` emit `IGNORE(CLOSED)`; else append to `rx` and loop while `len(buf) >= 24`: `magic` -> `command` -> `length <= 4000000` (before payload wait/alloc) -> wait if `len(buf) < 24 + length` -> `checksum` -> phase/command dispatch. Apply PE-09 before every read. Charge each byte once. Here res includes owned reservations. Add all other charged buffers and control scratch to res minus owned to get outside. Then add max(owned, unread + chunk). On excess apply backpressure without reading. A frame cannot claim a reservation until the peer, session and requested hash match.
3. `FETCH_BLOCK`: `rdy==1` and (`wreq==0` or `NODE_WITNESS`) (`TASK-NET-144` `03`) -> joined duplicate (`req` contains hash) -> capacity (`inf < 16` and `res + 4000000 <= 66060288`, else `BACKPRESSURE_03`) -> admit & emit `getdata`.
4. `TICK(new_t)`: `hsd` -> `pgd` -> `hdd` -> `bld` -> `idl` (when `pgd` unarmed).
5. `DISCONNECT(reason)`: emit `DISCONNECT(reason)` and `RESCHEDULE(h)` for each `h` in `req`, release only `inf * 4000000` from `res`, clear `inf,req,hi,rdy,hsync,neg,svc,sh,pph,rx,dl,pn`, set `ph=CLOSED`, `ses=max(0,ses-1)`, advance `bo` along `BACKOFF`.

## PE-01 Entry and Local Profile Gating

Cases: `T01`, `T02`, `T03`, `T04`.
- Daemon starts offline (`on=0`); `CONNECT` fails with `ERR(OFFLINE)` and zero state change (`T01`).
- Only explicit configured peers (`cfg=1`) may connect; discovered addresses fail `ERR(UNCONFIGURED)` per `TASK-NET-155` (`T02`).
- Local `lsvc` must be `0x0` (outbound-only) or `0x408` (only under PE-11 in isolated regtest); `NODE_NETWORK` (`0x1`), `NODE_P2P_V2` (`0x800`), or unknown bits fail `ERR(BAD_LOCAL_SVC)` per `TASK-NET-159`/`TASK-NET-324` (`T03`).
- Authorized `CONNECT` increments `ses`, enters `WAIT_VER`, arms `hsd=t+10`, and emits v1 `version` (`70016`, `lsvc`, `LOCAL_NONCE`, `relay=0`) (`T04`).

## PE-02 Framing, Incremental Splits, and Checksum

Cases: `T05`, `T06`, `T07`, `T08`, `T09`, `T10`.
- Partial frames buffer in `rx` without dispatch until complete (`T05`), then resume on the next chunk (`T06`).
- Wrong network magic closes immediately (`T07`).
- Empty command, non-printable ASCII before NUL, or non-zero byte after first NUL closes immediately (`T08`).
- `length > 4000000` (off-by-one `4000001`) rejects with `ERR(OVERSIZE_02)` and disconnects before payload allocation (`T09`).
- Double-SHA256 checksum mismatch rejects with `ERR(BAD_CHECKSUM)` and disconnects without dispatch (`T10`).

## PE-03 Handshake, Version, Services, Order, and Duplicates

Cases: `T11`, `T12`, `T13`, `T14`, `T15`, `T16`, `T17`.
- `version` payload requires 46B prefix (`ver` i32, `svc` u64, `ts` i64 clamped `>=0`, `addr_recv` 26B) plus optional tail (`addr_from` 26B, `nonce` u64, `user_agent` `<=256`B, `start_height` i32, `relay` u8) with no partial or trailing bytes.
- Peer `ver < 31800` (off-by-one `31799`) disconnects (`T11`); `ver == 31800` with negative `ts` clamped and `NODE_P2P_V2` (`0x809`) ignored stays on v1 per `TASK-NET-324` and emits `verack` (`T12`).
- Peer `nonce == LOCAL_NONCE` disconnects (`T13`).
- Historical IBD (`ibd=1`) requires `NODE_WITNESS|NODE_NETWORK` (`0x9`), rejecting `0x408` (`T14`); catch-up (`ibd=0`) accepts `0x408` within `TASK-NET-159`'s 144-block buffer (`T15`).
- Out-of-order `verack` before `version` disconnects (`T16`).
- Redundant `version` or `verack` after acceptance is ignored without disconnect, including concatenated frames (`T17`).

## PE-04 Headers, Inventory, and BIP 130 Negotiation

Cases: `T18`, `T19`, `T20`, `T21`, `T22`.
- Outbound `sendheaders` emits at most once when `rdy==1`, `hsync==1`, `sh==0`, and `70012 <= neg <= 2147483647` (`T18`); `neg=70011` suppresses it for `inv` fallback (`T19`). Inbound empty `sendheaders` sets `pph=1`.
- Inbound `inv` enforces `count <= 50000` and exact `count * 36` length, ignores non-`MSG_BLOCK` entries (`MSG_TX=1`), and when no header request is live triggers `getheaders` with `hdd=t+30` on `MSG_BLOCK (2)` (`T20`).
- Inbound `headers` enforces `count <= 2000` and exact 80B + `CompactSize` framing, clears `hi`/`hdd`, and forwards untrusted headers (`SUBMIT_HEADERS`) (`T21`). Off-by-one `count=2001` disconnects before entry parsing (`T22`).

## PE-05 Block Scheduling, Fetch, Receipt, and Unmatched Blocks

Cases: `T23`, `T24`, `T25`, `T26`, `T27`, `T28`.
- `FETCH_BLOCK` uses `TASK-NET-144` (`0x40000002` for `NODE_WITNESS`), reserves `4000000` bytes and 1 slot, arms `bld=t+120`, and emits 37B `getdata` (`T23`).
- Duplicate `FETCH_BLOCK` for an active hash joins without extra slot, bytes, or `getdata` (`T24`).
- `inf==16` or `res + 4000000 > 66060288` (off-by-one `62060289`) returns `BACKPRESSURE_03` and `RESCHEDULE` with state unchanged (`T25`).
- Matched `block` (`len >= 81`, local `SHA256d(payload[:80])` in `req`) frees `4000000 - len` slack, retains `len` until `RELEASE_BODY`, resets `bo=0`, and emits `DELIVER_BLOCK` (`T26`).
- Unsolicited, pre-ready, or post-timeout `block` emits `IGNORE(UNREQ_BLOCK_05)` with zero orphan caching and unchanged reservations (`T27`).
- Off-by-one `len=80` (`< 81`) disconnects (`SHORT_BLOCK`) before indexing and reschedules active work (`T28`).

## PE-06 Liveness, Stalls, and Backoff

Cases: `T29`, `T30`, `T31`.
- When `neg >= 60001`, inbound 8B `ping` replies with `pong` carrying the identical nonce (`T29`); idle `idl` sends 8B `ping` (`PING_NONCE`) and arms `pgd=t+60`. When `neg <= 60000`, idle sends empty `ping` with no `pgd`.
- `BLK_TIMEOUT` retires the stalled request, releases 1 slot and `4000000` bytes, and emits `RESCHEDULE` as an operational event only (`T30`).
- `HS_TIMEOUT`, `HDR_TIMEOUT`, and `PONG_TIMEOUT` disconnect, release the session, and advance `bo` along `1,2,4,8,16,32,60` (`T31`).


## PE-07 Deferred protocols

Ignore sendcmpct, compact blocks, block transaction requests and replies, sendaddrv2, addrv2 and addr without enabling these features (T32). An encrypted transport offer never changes the v1 decoder.

## PE-08 Safety

Framing and scheduling neither validate a block nor authorize a storage write. Compare T23 to T27. The synthetic delivered body at T26 enters validation and cannot become an accepted block merely through the transport step. All malformed frame disconnects also release and reschedule outstanding requests in issue order.

## PE-09 Resource and retry decisions

Use the following decisions for all production sessions. Only the small, single-deadline examples in PE-00 use one time slot. The driver owns monotonic seconds, version wall time, session epoch, fresh nonces, the validated locator, transfer identities and byte charges. Peer data cannot supply them. The example timestamp zero, fixed nonces, zero locator and synthetic block hashes stand in for injected values. An advertised service bit or height conveys no authority.

Each row of peer-limits.tsv starts with the fields given, independent of earlier rows. Unnamed fields remain unchanged. Use unsigned decimal values, half-open time intervals and exact equality of opaque identifiers. `-` means empty. Apply these rules before issuing any host effect.

* On disconnect discard the handshake, header-sync state and incomplete frame. Release this session’s open requests, retaining charges for bodies already handed off. Set delay to 1 for the first failure or twice the prior delay capped at 60. Set retry_at to monotonic now plus delay. CONNECT at now below retry_at does nothing. At equality or later, allow a new session epoch and clear retry_at. Only useful delivery clears delay. Checked overflow stops the affected session. The example fields are delay/retry_at/epoch.
* Each requested body gets a distinct deadline at issue plus 120 seconds. Store request IDs and expiry in issue order. Expire every due request in order, release its reservation and requeue the missing hash if still needed. Receipt and timeout never extend surviving deadlines. For TIME, fields are id@expiry separated by commas. For RELEASE they are token@bytes in handoff order. A token binds epoch, hash, job and consumer. Consume it once, only after the last reader returns. Test against the live transfer ledger, including the token's originating epoch even after reconnect. An absent token, duplicate, mismatched origin or wrong byte count releases nothing.
* RX fields are already charged bytes outside this incoming buffer, reserved bytes owned by this frame, and unread bytes in this frame. Before reading another chunk, charge the new total as outside + max(owned, unread + chunk). Check both additions. If over 536870912, read nothing and apply backpressure. A partial matched payload draws on its reservation once. Bound header parsing and scratch space inside the control reserve. Never concatenate unbounded reads. Stream unmatched data through bounded scratch, validate framing, discard it and never debit a live request. Space from the 1 MiB control reserve may only serve control and scratch traffic. Drop a control frame that cannot fit.
* LIMITED fields are local validated header height and requested height. Require completion of initial block download, recent headers, witness support and `0 <= tip - height < 144`. At greater depth or on uncertainty route to a full-history peer. These are local safety limits. Core uses a time test for choosing peers and a separate depth margin when fetching. See C/src/net_processing.cpp lines 1342–1345, 1533–1536, 1759–1768 and 2385–2397.
* Derive the locator from the candidate header index. Include its tip, then walk toward genesis in steps of one, doubling after more than ten entries. Always end at genesis and keep at most 101 entries. Process at most 2000 headers in order. Check continuity and each header against the candidate ancestry. On an unknown parent request a fresh locator. An invalid suffix confers no eligibility. Continue from the last admitted header on a full batch. A shorter connected reply can complete initial header sync for this session. Negotiate sendheaders once after that point. Core also checks minimum work at C/src/net_processing.cpp lines 5609–5625. Preserve inv fallback. Recompute eligible work locally, request missing ancestors first and alternate ready peers after each grant. Prioritize greater candidate chainwork, then raw hash. A stalled peer loses its slots. Do not starve the other peer, validation completions or query deadlines.
* Read addr_from and nonce together or neither. A 72-byte version is truncated (T36). Before verack, accept and ignore wtxidrelay and sendaddrv2 offers in the block-only profile (T37). A count of 50001 inventory entries disconnects before any vector allocation (T38). Inbound empty sendheaders after readiness sets pph without claiming a block (T39).

## PE-10 Effect encoding

For peers.tsv use NONE only for an empty list. Otherwise join effects in order with a comma and no spaces. Emit ERR(code),DISCONNECT(code) on a fatal frame or handshake error, followed by RESCHEDULE(hash) per outstanding request in issue order. Both codes are the same. Choose the first applicable error in PE-00 order.

| Condition | Code |
|---|---|
| Wrong magic, bad command, excess length or bad checksum | BAD_MAGIC, BAD_CMD, OVERSIZE_02 or BAD_CHECKSUM respectively |
| Truncated, noncanonical, overlong or malformed version | BAD_VERSION_FRAME |
| Unsupported version, self nonce or missing service | PROTO_TOO_OLD, SELF_NONCE or BAD_SERVICES respectively |
| verack before version or nonempty initial verack | OOO_VERACK or BAD_VERACK |
| Excess inventory or header count | INV_OVERFLOW or HEADERS_OVERFLOW respectively |
| Other malformed inventory, headers or short block | BAD_INV, BAD_HEADERS or SHORT_BLOCK respectively |
| Invalid ping or nonempty sendheaders | BAD_PING or BAD_SENDHEADERS respectively |
| Expired handshake, header or pong | HS_TIMEOUT, HDR_TIMEOUT or PONG_TIMEOUT respectively |

Emit IGNORE(DEFERRED_BIP155) for the address family and IGNORE(DEFERRED_BIP152) for the compact-block family even before readiness. Emit IGNORE(UNREQ_BLOCK_05) for an unwanted body. For other unnegotiated pre-ready commands including wtxidrelay emit IGNORE(PRE_READY). Successful verack changes phase to READY, sets rdy, disarms the handshake timeout, sets idle deadline to t+120 and emits nothing unless sendheaders is due. In READY, ignore repeated version and verack as IGNORE(DUP_VERSION) and IGNORE(DUP_VERACK). For getdata use PE-11. Match pong and schedule the initial request under PE-12. Unknown commands emit IGNORE(UNKNOWN_CMD). A partial frame emits nothing.

For peer-limits.tsv use a separate accounting alphabet. A row is one pure operation. Fields stay unchanged unless specified.

| Operation | Exact after and effect |
|---|---|
| TIME | Remove due IDs and emit requeue(ids) with comma-separated IDs in issue order, or none if empty |
| RELEASE | On match remove the token and emit free(n) with decimal byte count. Otherwise emit stale |
| RX | Increase unread by the chunk size and emit read, or emit backpressure without reading |
| CONNECT | Before retry_at emit wait. Otherwise set retry_at to zero, increment epoch by one and emit open |
| DISCONNECT | Update delay and retry_at per PE-09 and emit close |
| LIMITED | Emit request for eligible depth and full-peer otherwise |

Write an empty ID list as one dash. Never include whitespace in the effect or in accounting states.

## PE-11 Limited block serving and retained bodies

Normative supplement to `PE-00`–`PE-10`, bridging `TASK-LOCAL-SERVE`, `TASK-NET-159`, and `HE-07` step 10 (`QRY_READ` with `qkind==blk`) without changing the Bitcoin P2P v1 protocol.

### Scope, Profiles, and No-Listener Boundary

- **Mainnet catch-up and ordinary sync (`lsvc=0x0`):** Always advertise `nServices = 0x0` in `version` and refuse all block serving. Never open serving on `mainnet`, never allocate a query lease or touch storage on inbound `getdata`, and never advertise `NODE_NETWORK` (`0x1`) or `NODE_P2P_V2` (`0x800`).
- **M3–M4 isolated local qualification (`lsvc=0x408`):** Permitted only when all of the following local conditions hold simultaneously:
  1. Network is default `regtest` (`net=r`).
  2. Peer is explicitly configured (`cfg=1`) and online (`on=1`).
  3. Explicit local-serve qualification fixture is enabled (`sfix=1`).
  4. Host is healthy (`mode=ok`) and the durable 288-block retained window (complete blocks plus undo data) is verified (`svc=1`).
- **No inbound listener:** Serving runs exclusively over outbound-established local `regtest` sessions. No listening socket is opened or required for a connected peer to send `getdata`.
- **Restart invariant:** Across restart, preserve `svc=1` only after verifying the durable 288-block window and undo data; otherwise start with `svc=0` and advertise `lsvc=0x0`.
- **No peer authority:** Peer-supplied `nServices`, `start_height`, timestamps, and `getdata` vectors convey zero authority. The local driver owns network profile, `sfix`, `mode`, `svc`, monotonic time, session `epoch`, active chain state, prune floor, reader pools, TX/RX byte charges, and the transfer-token ledger.
- **RPC isolation:** `GetBlock` is peer-only. RPC exposes only the restricted read enum `{tip, hdr, coin}` and must reject an internal `GetBlock` dispatch locally (`ERR(RPC_FORBIDDEN_GETBLOCK)`). An unknown method on the RPC wire follows RP-02 instead.

### Fixed Serving Parameters and Bridge Grammar

Fixed parameters (in addition to `PE-00`):
- Admissible block inventory types: `MSG_BLOCK = 0x00000002` (legacy non-witness serialization, `LEG`), `MSG_WITNESS_BLOCK = 0x40000002` (BIP 144 witness serialization, `WIT`).
- `MAX_INV = 50000` (hard framing cap on `getdata` `CompactSize` count before allocation).
- `MAX_GETDATA_PROCESS = 16` (maximum inventory vectors processed per `getdata` message; local limit that bounds `notfound` to `<= 577` bytes).
- `MAX_PEER_SERVE = 2`, `MAX_GLOBAL_SERVE = 8` (strictly below `MAX_QL = 32`, reserving shared query leases for local reads and never touching `MAX_VH = 2` dedicated validation handles).
- `MAX_SERVE_TX_PEER = 8000000` (`2 * MAX_MSG`), `MAX_SERVE_TX_GLOBAL = 32000000` (`8 * MAX_MSG`).
- `SERVE_LEASE_MS = 5000` (half-open live lease `[pin_ms, pin_ms + 5000)`; expired at `age >= 5000`).
- `SERVE_TX_TIMEOUT = 30` seconds (half-open send window `[tx_start, tx_start + 30)`; stalled at `t >= dl`).
- `LIMITED_WINDOW = 288` (admissible active-chain depths `0 <= activeHeight - requestedHeight <= 287`; refused at `>= 288`).

`bridge.tsv` header: `id<TAB>before<TAB>event<TAB>after<TAB>effects` (ASCII, 5 fields, no whitespace inside fields).

State grammar (`before`, `after`), semicolon-separated in exact order:
`t=<u64>;net=<m|r>;sfix=<0|1>;mode=<ok|fenced>;svc=<0|1>;ph=<IDLE|WAIT_VER|READY|CLOSED>;ep=<u32>;lsvc=<0x0|0x408>;bo=<0|1|2|4|8|16|32|60>;psrv=<0..2>;gsrv=<0..8>;stx=<u32>;gstx=<u32>;ql=<0..32>;vh=<0..2>;inf=<0..16>;res=<u32>;tok=<csv_tid@ep@h@j@c@b|->;sjob=<csv_sid@ep@enc@pid@st|->`

Field notes: `gsrv`, `gstx`, `ql`, and `vh` are global counters across all sessions; `sjob` lists serve jobs owned by or orphaned from the focused session, where `pid` is `P<n>` during storage read or `-` once released for socket I/O, and `st` is `-` during read, `C` when cancelled pending worker exit, `F` on `relfail`, or `<u64>` outbound TX deadline after pin release. A serve job never holds both a live `pid` and an active socket TX deadline.

For bridge.tsv use independent events. The node is online and the local service eligibility field svc is distinct from the remote PE-00 services. Sn names the request for Hn and Pn is its lease in these fixtures. Where inf=1 the open download is H1. Use the given opaque labels only within one fixture. A real job owns its full block hash, session, boot and epoch, request and pin identifiers. Treat tip and hreq as local index results. An unknown or inactive hash has the same refusal as an out-of-window request. The rpc event tests internal type rejection. Ignore obsolete completion events without touching any live owner's counters. An orphaned cancelled job releases its own resources once on confirmed exit.

For bridge.tsv, render each unavailable inventory item as TYPE:Hn, preserving its symbolic type and hash from the input. Use TX(notfound:TYPE:Hn) for one item, or put the ordered items inside the same parentheses separated by commas without spaces. The name and colon appear only once before the list. No raw hex is required in this projection. For actual wire replies encode notfound as canonical CompactSize count followed by original ordered 36-byte entries (type u32 LE then raw hash). The sixteen-item abbreviation in B15 means the sixteen original unsupported entries. Bound each peer to one additional 601-byte framed control response. On saturation close the session and cancel outstanding work. Bound every send by the transmit deadline. Body reservations count payload only. Reserve a further 24 bytes per active frame for the v1 transport header. On a short write retain the whole charge until completion or close. Before calling the host gate, refuse inactive and out-of-window hashes using the current view. After pinning, repeat the checks on the pinned view. The preliminary check cannot grant authority. Only a matching verified completion may consume a read plan. Treat a session-wide service loss before any per-job refusal.

### Advertised Availability, No Retroactive Bit Change, and Proactive Disconnect

- Bitcoin P2P has no message to retract `nServices` after `version` is sent. Flipping local `svc` from `1` to `0` cannot retroactively alter bits already observed by a peer.
- **`CONNECT` gating:** Reject `lsvc` outside `{0x0, 0x408}` with `ERR(BAD_LOCAL_SVC)` (including `NODE_NETWORK` `0x1` and `NODE_P2P_V2` `0x800`). Reject `lsvc=0x408` when `net!=r` or `sfix==0` with `ERR(BAD_LOCAL_SVC)`. Reject `lsvc=0x408` when `svc==0` or `mode!=ok` with `ERR(SVC_UNAVAILABLE)`.
- **Disconnect before lost availability (planned):** Before pruning below 288 blocks, disabling `sfix`, or entering `mode=fenced`, set `svc=0`, emit `SUSPEND_SVC`, and disconnect every open session that advertised `lsvc=0x408` (`DISCONNECT(SVC_LOST)`, plus `RESCHEDULE` for any open inbound `inf` block fetches, advancing `bo` and clearing `lsvc` to `0x0`). Sessions that advertised `lsvc=0x0` remain open.
- **Disconnect on detected in-window loss (unexpected):** If a storage read or verification detects missing/corrupt data, generation mismatch, or floor violation inside the advertised `<288` window (`03` window loss), emit no `block`, set `svc=0`, release the query pin after worker exit, emit `ERR(SERVE_UNAVAILABLE_03),SUSPEND_SVC,TRIGGER_RECOVERY`, and immediately emit `DISCONNECT(SVC_LOST)` on the affected session and every other open `lsvc=0x408` session.
- **Reconnect while `svc=0`:** New sessions cannot advertise `0x408` until recovery restores and verifies the 288-block window; outbound-only `lsvc=0x0` sessions remain permitted if enabled.

### Inbound `getdata` Precedence, Inventory Types, and Encodings

Apply checks in exact order on every inbound `getdata` frame (after `PE-00` framing: magic, command, `length <= 4000000`, full payload, checksum, and `RX_CAP_OVERFLOW`):

1. **Session phase:** If `ph in {IDLE, CLOSED}` emit `IGNORE(CLOSED)`. If `ph != READY` (`rdy == 0`) emit `IGNORE(PRE_READY)`.
2. **Wire syntax (before allocation):** Parse canonical `CompactSize` `count`. If `count > 50000` emit `ERR(GETDATA_OVERFLOW),DISCONNECT(GETDATA_OVERFLOW)`. If encoding is non-canonical, truncated, or `payload_len != varint_len(count) + count * 36` emit `ERR(BAD_GETDATA),DISCONNECT(BAD_GETDATA)`. If `count == 0` emit `NONE`.
3. **Session serving gate:** If `lsvc == 0x0` emit `IGNORE(SERVE_DISABLED)` with no storage read, no query lease, no `notfound` reflection, and no disconnect.
4. **Availability gate:** If `lsvc == 0x408` and (`svc == 0` or `mode != ok`) emit `DISCONNECT(SVC_LOST)` without serving.
5. **Per-message item cap:** Process items `0 .. min(count, 16) - 1` strictly in wire order. If `count > 16`, drop remaining entries. Emit `IGNORE(GETDATA_CAP)` last, after any coalesced notfound.
6. **Per-item inventory type:**
   - `MSG_BLOCK` (`0x00000002`): admissible; target encoding is `LEG` (non-witness stripped serialization).
   - `MSG_WITNESS_BLOCK` (`0x40000002`): admissible; target encoding is `WIT` (BIP 144 witness serialization).
   - Any other type (`MSG_TX`, `MSG_WITNESS_TX`, `MSG_FILTERED_BLOCK`, `MSG_CMPCT_BLOCK`, `MSG_WTX`, `0`, or unknown): append the exact `CInv` to the coalesced `notfound` list without touching chainstate, storage, or `ql`.
7. **Per-peer duplicate suppression:** If an active serve job on this session already matches `(enc, hash)`, emit `IGNORE(DUP_SERVE_REQ)` without consuming an extra slot, lease, or TX reserve.
8. **Resource and lease admission:** If `psrv >= 2`, `gsrv >= 8`, `stx + 4000000 > 8000000`, `gstx + 4000000 > 32000000`, or `ql >= 32`, emit `ERR(SERVE_BUSY)` and append the `CInv` to `notfound` (never draw from `vh`, never disconnect).
9. **Chainstate `QueryPlan` and `TASK-LOCAL-SERVE` authorization:** Evaluate `TASK-LOCAL-SERVE` in strict tag order (`01` before `02` before `05` before `03` before `00`). On admission, increment `psrv`, `gsrv`, `ql`, reserve `4000000` in `stx` and `gstx`, record `sid@ep@enc@pid@-` in `sjob`, and emit `ADMIT_GETBLOCK(sid,hash,enc,pid)`.
10. **Coalesced `notfound`:** If the session remains `READY` and the `notfound` list is non-empty, emit one `TX(notfound:...)` preserving request order (at most 16 entries).

### Verification, Cancellation, Timeouts, and `notfound` vs Local Errors

- **Pre-IO verification:** Before releasing the query pin or touching the socket, verify the exact retained body and witness commitment under the pinned generation before any stripping. Check active membership, request, epoch, plan, tip and encoding. Also require `SnapshotReply` `ogen == pin.gen` and `g >= pin.gen`, `hreq >= prune_floor` and `0 <= activeHeight - hreq <= 287`, `SHA256d(header_80B) == requested_hash`, valid `LEG` or `WIT` serialization matching the requested encoding, and payload length in `81..4000000`.
- **Release reader before socket I/O:** Materialize verified immutable bytes into the bounded serve buffer, release the storage query lease (`ql -= 1`, `RELEASE_PIN(pid)`), and only then re-verify `(ph == READY, ep == req.ep, lsvc == 0x408, svc == 1)`. Never hold a storage reader across socket I/O.
- **TX accounting and stall timeout:** On passing the epoch re-check, shrink `stx` and `gstx` from `4000000` to actual serialized `len`, replace `pid` with `-`, arm TX deadline `dl = t + 30`, and emit `TX(block:<enc>:<hash>:<len>)`. Free `psrv`, `gsrv`, `stx`, and `gstx` on `SERVE_TX_DONE`. If `t >= dl` before transmit completes, emit `DISCONNECT(SERVE_TX_TIMEOUT)`, free `psrv`/`gsrv`/`stx`/`gstx`, and advance `bo`.
- **Lease expiry (`age >= 5000` ms) and disconnect cancellation:** Signal `CANCEL_PIN(pid)` and wait for the responsible storage worker to exit before releasing the SQLite transaction.
  - On `joined == 1`: release pin (`ql -= 1`), free serve slots and TX reserve. On lease expiry while session is still `READY` at the same epoch, emit `ERR(SNAPSHOT_EXPIRED_05)` and `TX(notfound:...)`.
  - On `joined == 0` (`relfail`): never close a live FD; mark job `F`, keep `ql`, `gsrv`, and `gstx` occupied, set `mode=fenced` and `svc=0`, emit `ERR(REL_FAILED),FENCE(PRUNE_AND_WORK),SUSPEND_SVC`, and disconnect all `lsvc=0x408` sessions (`DISCONNECT(SVC_LOST)`).
  - On `SESSION_CLOSE` while a storage worker is still running: mark the job `C`, clear `psrv` and `stx`, keep `ql`, `gsrv`, and `gstx` held until the worker exits. When a cancelled or prior-epoch worker completes later (even after reconnect at a higher epoch), release its pin and `gsrv`/`gstx`, discard the materialized bytes, and emit `RELEASE_PIN(pid),IGNORE(STALE_SERVE_EPOCH)`.

| Outcome | Class | Wire response | Pin / session action |
| --- | --- | --- | --- |
| `00` verified | Authorized | `TX(block:...)` | Release pin before I/O; re-check epoch; shrink reserve to `len` |
| `02` policy refusal (inactive hash, `hreq>tip`, depth `>=288`) or unsupported inv type | Policy | `TX(notfound:...)` | No lease taken (or release if taken); session stays `READY` (no disconnect) |
| `SERVE_BUSY` (`ql==32`, `psrv==2`, `gsrv==8`, or TX cap) | Local backpressure | `TX(notfound:...)` | No lease taken; never touch `vh`; session stays `READY` |
| `01` dispatch error / RPC `GetBlock` | Local error | None | Abort locally; release pin if held; session stays `READY` |
| `05` `SnapshotExpired` (`age >= 5000`, `joined==1`) | Local operational | `TX(notfound:...)` | `CANCEL_PIN`, join worker, `RELEASE_PIN`; session stays `READY` |
| `relfail` (`joined==0`) | Host fault | `DISCONNECT(SVC_LOST)` | Keep `ql`/`gsrv`/`gstx` occupied; `mode=fenced`, `svc=0`, fence prune and new work |
| `03` in-window data/hash/encoding/floor/gen failure | Advertised window loss | `DISCONNECT(SVC_LOST)` | Release pin after join; `svc=0`, `SUSPEND_SVC`, `TRIGGER_RECOVERY`, close all `0x408` sessions |
| `SERVE_TX_TIMEOUT` (`t >= dl`) | Transport stall | `DISCONNECT(SERVE_TX_TIMEOUT)` | Pin already released; free `psrv`/`gsrv`/`stx`/`gstx`; advance `bo` |

No serving refusal, timeout, backpressure, `01`/`02`/`03`/`05` outcome, or disconnect marks any block consensus-invalid.

### Retained Body Transfer-Token Ledger vs Outbound Serve Epoch Binding

Inbound retained-body tokens (`PE-09`) and outbound serve jobs (`PE-11`) have opposite session-epoch lifetimes:

- **Inbound retained-body transfer tokens (outlive session epoch):** When `DELIVER_BLOCK` hands a validated-fetch body to local consumers, the driver inserts `tok = (tid, origin_epoch, hash, job, consumer, bytes)` into the live transfer-token ledger and retains `bytes` in `res`. Disconnecting the session frees only open unfulfilled inbound requests (`inf * 4000000`) and leaves live tokens untouched; reconnecting increments `ep` without invalidating live tokens from earlier epochs. `RELEASE_TOKEN` validates against the live ledger, never against the currently connected `ep`. A valid match removes `tok` immediately (releasing `bytes` **exactly once** even after disconnect or disconnect-reconnect). Any release that is absent, already consumed (duplicate), carries mismatched ownership (`origin_epoch`, `hash`, `job`, or `consumer`), or specifies the wrong byte count emits `IGNORE(STALE_TOKEN)` (`stale` in `peer-limits.tsv`) and releases nothing.
- **Outbound serve jobs (bound to active session epoch):** Every serve job is strictly bound to its requesting `(session, ep)`. Disconnect cancels it immediately, and any late worker completion after disconnect or reconnect at a higher epoch is discarded (`IGNORE(STALE_SERVE_EPOCH)`) so bytes are never transmitted onto a different session epoch.

## PE-12 Initial synchronization and ping completion

After the first successful verack, queue one local START for this session epoch. PE-10 describes only the immediate frame effects. Drain START before waiting for another read, even with a silent peer. If the epoch is current, READY, unsynced and no header request is live, emit getheaders with the PE-09 locator (genesis alone at bootstrap), protocol version 70016 encoded as i32 LE, CompactSize locator count, raw hashes and a 32-byte zero stop hash. Record hi=1 and hdd=t+30 at issue. Coalesce concurrent inv triggers without extending that deadline. Consume START once. Ignore stale, repeated or already satisfied starts. A disconnect drops this ownership. A new handshake creates new work, even if the prior peer made no progress.

Apply TICK through the time of receipt before parsing input, including deadlines at equality. For negotiated versions at least 60001 allow one outstanding nonzero nonce per epoch. On a READY pong with exactly eight payload bytes equal to the outstanding nonce in u64 LE, clear pn and pgd, then set idl=t+120. Ignore stale session callbacks, unsupported, wrong-length, unmatched or duplicate pongs without extending a deadline. At pgd disconnect before processing a simultaneous pong. Reconnect with a fresh epoch and fresh nonces. Only a peer's valid pong can complete its ping.

In startup.tsv the before and after tuples are epoch/phase/started/hi/hdd/pn/pgd/idl. R is READY with hsync=0 and negotiated version 70016. C is CLOSED. Dash denotes an unarmed deadline. pn is decimal here. The session has no blocks in flight or other live work. Events give (epoch,t) and for PONG the received payload hex. Effects show only this projection. Use PE-09 for the simultaneous session release and backoff. START consumes the epoch's initial action, including when inv already caused the request.
