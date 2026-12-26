# Local RPC Wire Conformance Reference (`TASK-LOCAL-RPC` v1)

- **IDs:** `TASK-LOCAL-RPC`, `FMT-LOCAL-RPC`, `EV-LOCAL-RPC` (`Q1`, `X1`)
- **Owner / Status:** `rpc` (`spec/protocol.md`, `EncodeReply`, M3 local), status `proposed` (not accepted; partial claims preserved until verified)
- **Networks:** `0` (mainnet) and `1` (default regtest, no overrides); always active local interface
- **Core Reference:** `gettxout` analogy only (`C/src/rpc/blockchain.cpp#L1182-L1260`, Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`); no Core wire compatibility claimed

## RP-01 Scope, Connection Lifecycle, and Bounds

- **Scope:** Loopback-only, read-only NDJSON UTF-8 RPC exposing only `get_tip`, `get_header`, and `get_coin` (`R-LOCAL-RPC-01`).
- **Exclusions:** Non-loopback binds, mutating commands, mempool reads, request pipelining, direct tip reads, storage access inside `rpc`, and consensus validation. A valid reply never implies full historical validity or unverified physical adapter behavior.
- **Connection model:** Accept one request terminated by one `LF` (`0x0A`) and client write-half close, attempt at most one reply, then close (`R-LOCAL-RPC-01`). Close on read deadline expiry, write deadline expiry, capacity rejection, or transport failure (RP-06).
- **Wire and transport bounds:**
  - Request frame: at most `4096` raw bytes including trailing `LF` (`R-LOCAL-RPC-02`). Abort on excess input (`>= 4097` bytes) before allocation.
  - Read deadline: `5000 ms` (5 s) monotonic from accept.
  - Reply frame: at most `32768` raw bytes including trailing `LF`.
  - Write deadline: `5000 ms` (5 s) monotonic from reply handoff (RP-06).
  - `script_pubkey`: `0..=10000` raw bytes (`0..=20000` lowercase hex characters).
  - Live connections and detached outputs: at most `64` accepted connections and `32` reserved pending reply slots (RP-06).
- **Concurrency and lease bounds (`TASK-LOCAL-READ`, `TASK-LOCAL-HOST`):**
  - Reader pool: `34` readers total = `32` shared query leases + `2` dedicated validation handles with separate queues and reserved completion slots. Query saturation and RPC transport limits must not starve validation.
  - Query lease lifetime: `leaseAgeMillis < 5000` valid (`4999 ms` valid); `leaseAgeMillis >= 5000` expired (`SnapshotExpired`). Never hold a snapshot lease across socket I/O (RP-06).
  - Writer fence: uncertain write fences mutations and new snapshot acquisition (`writerUncertain = 1`).

## RP-02 Request Grammar and Canonical Decoding

Requests must be valid UTF-8 ending in one `LF` (`0x0A`) with no trailing bytes (`R-LOCAL-RPC-02`, `R-LOCAL-RPC-03`). Before `LF`, the decoder rejects:
- Any whitespace (`0x20`, `0x09`, `0x0D`, `0x0A`), `CR`, or `NUL` (`0x00`).
- Invalid UTF-8, missing `LF`, trailing bytes after `}`, or a second pipelined request.
- Extra keys, missing keys, reordered keys, duplicate keys, unknown methods, and non-canonical JSON string escapes (such as `\u005f` for `_`).

Primitive domains (`R-LOCAL-RPC-04`, `R-LOCAL-RPC-05`):
- `u64_pos`: quoted base-10 decimal integer `"1"`..`"18446744073709551615"` (no sign, no leading zeros, `> 0`). Used for `id` and `generation`.
- `u64_nn`: `"0"` or `u64_pos` (`0..=18446744073709551615`). Used in replies for `height`, `value`, `creation_height`.
- `u32_num`: unquoted JSON integer `0..=4294967295` (no sign, no leading zeros except `0`, no fraction or exponent). Used for `vout`.
- `hex64`: exact 64 lowercase ASCII hex digits (`[0-9a-f]{64}`), representing 32 bytes in consensus internal byte order without display reversal. Uppercase `A-F` is malformed. A syntactically valid reversed hash names a different lookup; the decoder never infers reversal.
- `hex160`: exact 160 lowercase ASCII hex digits (80-byte serialized block header).
- `hex_script`: even-length lowercase ASCII hex string of `0..=20000` digits (`0..=10000` bytes).

Exact fixed-order request productions (`R-LOCAL-RPC-06`):
- `get_tip`: `{"id":"<u64_pos>","method":"get_tip"}\n`
- `get_header`: `{"id":"<u64_pos>","method":"get_header","hash":"<hex64>"}\n`
- `get_coin`: `{"id":"<u64_pos>","method":"get_coin","txid":"<hex64>","vout":<u32_num>}\n`

## RP-03 Deterministic Precedence and Phase Separation

Evaluation follows one composed strict total order across transport, `TASK-LOCAL-READ`, `host-effects.md` rule 10, and `TASK-LOCAL-RPC`. Earlier classes preempt later classes. Verifying a storage read (`ReadGeneration` / `QRY_READ`) is distinct from encoding an already-verified empty answer (`EncodeReply` / `FMT-LOCAL-RPC`).

1. **Transport admission and read deadline (RP-06; no `id`, no `generation`):**
   - Connection table full (`conn == 64`) -> reject and close immediately before reading or allocating; emit no reply, pin no snapshot.
   - Monotonic read deadline expired (`readAgeMillis >= 5000`) or transport reset before framing completes -> abort read, release connection slot once, close; emit no reply, pin no snapshot.
2. **Pre-pin framing and decode (no `id`, no `generation`):**
   - Exceeds `4096` raw bytes -> abort before allocating beyond `4096`; if an output slot can be reserved (RP-06), emit best-effort `{"status":"malformed"}\n`, then close.
   - Any violation of RP-02 (bad UTF-8, missing `LF`, pipelined second request, whitespace, `CR`, `NUL`, bad JSON, non-canonical escape, extra/missing/reordered/duplicate key, out-of-range/leading-zero/zero `id`, out-of-range/quoted `vout`, uppercase/wrong-length hex, unknown/mutating method) -> reserve an output slot (or drop and close if `out == 32`), emit `{"status":"malformed"}\n`, close (`R-LOCAL-RPC-08`).
3. **Pre-pin admission and output reservation (parsed `id`, no `generation`):**
   - Reserve `1` output slot (`out < 32`) before materializing any reply or pinning a snapshot (RP-06). If `out == 32`, do not materialize a reply or pin a snapshot; close immediately and release the connection slot once.
   - Writer uncertainty fence active or storage unavailable before snapshot pin -> `{"id":"<id>","status":"unavailable"}\n`.
   - Shared 32-lease query pool saturated (`q == 32`) -> `{"id":"<id>","status":"busy"}\n` (`R-LOCAL-RPC-08`).
   - Otherwise acquire a query snapshot lease (`q += 1`).
4. **Post-pin snapshot read verification (`TASK-LOCAL-READ` + `host-effects.md` rule 10; pinned `generation >= 1`):**
   Storage acquires its publication barrier, opens a SQLite WAL read transaction, and pins `meta` (`generation`, `rules_id`, `tip_hash`, `height`). Concurrent commits advancing `latestGeneration > pinGeneration` do not invalidate or rebind the pinned snapshot (`R-LOCAL-RPC-10`, `TASK-LOCAL-READ` `R-LOCAL-READ-07`). Read verification evaluates strictly in this order:
   1. **Malformed domains and caller/lease ownership (`err:dispatch(01)`):** Reject zero request `id`, zero `pinGeneration`/`observedGeneration`/`latestGeneration`, out-of-domain fields, missing `pid`, non-query pin, repeated completion of an already-consumed read plan, or a non-live named lease. Emit no reply; release reserved output and connection resources and close.
   2. **Lease expiry (`R-LOCAL-READ-04`, tag `05`):** Compute monotonic `leaseAgeMillis` from pin creation. If `leaseAgeMillis >= 5000` (`4999 ms` valid; `5000 ms` expired), mark the pin expired, initiate cancellation (`cancel:pin`), and emit `{"id":"<id>","generation":"<pinGeneration>","status":"expired"}\n`. Lease expiry preempts storage-result identity/generation mismatch, contention, unavailability, and absence: for example, `pinGeneration=10`, `observedGeneration=9`, and `leaseAgeMillis=5000` yields `expired` with pin cancellation rather than discard (`HE07-02`).
   3. **Storage-result identity and generation check (`R-LOCAL-READ-05`, tag `02`):** If `observedGeneration != pinGeneration`, `latestGeneration < pinGeneration`, or `identityAndKeysMatch == 0`, discard the reply (`err:discard_reply(02)`). Never emit `ok` or a mixed-generation reply; release the snapshot lease, output slot, and connection without writing.
   4. **Post-pin retriable contention:** `{"id":"<id>","generation":"<pinGeneration>","status":"busy"}\n`.
   5. **Missing required snapshot context/data (`R-LOCAL-READ-06`, tag `03`):** `{"id":"<id>","generation":"<pinGeneration>","status":"unavailable"}\n`.
   6. **Trusted local miss (`valueKind == 1`):** For `get_tip`, `absent` is invalid (`err:dispatch(01)`; pinned `get_tip` can never be `absent`, `R-LOCAL-RPC-09`). For `get_header` (absent from pinned active chain) and `get_coin` (absent from pinned confirmed UTXO set, excluding mempool), emit `{"id":"<id>","generation":"<pinGeneration>","status":"absent"}\n`.
   7. **Found (`valueKind == 2`, `R-LOCAL-READ-07`, tag `00`):** Materialize the exact `ok` reply bound to that single pinned snapshot (`pinGeneration`, never rebinding to `latestGeneration`, `R-LOCAL-RPC-10`).
5. **Post-pin empty-answer encoding (`EncodeReply` / `FMT-LOCAL-RPC`):**
   - Operates only on an already-verified post-pin empty observation (`outcome in {absent, unavailable, expired, busy}`) produced by step 4. It does not re-evaluate lease age or storage state.
   - Precedence: `01` on framing/domain error or `get_tip` + `absent`; else `02` on caller-to-encoder identity mismatch (`samePinnedIdentity = 0`); else `00` + exact post-pin empty JSON + `0x0A`.
6. **Effect precedence and error isolation (`R-LOCAL-RPC-11`):**
   - Resource effects obey a fixed lifecycle order: enforce connection cap before read -> abort oversize input before allocation -> reserve output capacity before materialization or pin -> materialize bounded reply (`<= 32768` bytes) and release (or cancel) the snapshot lease before socket write handoff -> release output and connection slots exactly once on write completion, write timeout, transport error, or pre-write abandonment (RP-06).
   - Local dispatch errors (`malformed`, framing, caller/lease ownership `01`, storage identity mismatch `02`), operational errors (`busy`, `expired`, `unavailable`), trusted `absent`, and consensus failures remain disjoint.

## RP-04 Exact JSON Response Schemas and Canonical Encoding

All replies emit compact UTF-8 JSON with fixed key order, no spaces, and one trailing `LF` (`0x0A`), capped at `32768` bytes (`R-LOCAL-RPC-07`). Fixed ASCII tokens emit unescaped. General strings escape only `\"`, `\\`, and `0x00..=0x1F` (`\b`, `\f`, `\n`, `\r`, `\t`, or lowercase `\u00xx`).

- **Pre-pin malformed (`R-LOCAL-RPC-08`):**
  `{"status":"malformed"}\n`
- **Pre-pin operational error (`R-LOCAL-RPC-08`):**
  `{"id":"<u64_pos>","status":"<busy|unavailable>"}\n`
- **Post-pin empty observation (`R-LOCAL-RPC-09`; `absent` forbidden for `get_tip`):**
  `{"id":"<u64_pos>","generation":"<u64_pos>","status":"<absent|unavailable|expired|busy>"}\n`
- **Post-pin found `get_tip` (`R-LOCAL-RPC-10`):**
  `{"id":"<u64_pos>","generation":"<u64_pos>","status":"ok","rules_id":"<hex64>","tip_hash":"<hex64>","height":"<u64_nn>","chainwork":"<hex64_be>"}\n`
- **Post-pin found `get_header` (`R-LOCAL-RPC-10`, pinned active chain only):**
  `{"id":"<u64_pos>","generation":"<u64_pos>","status":"ok","rules_id":"<hex64>","tip_hash":"<hex64>","height":"<u64_nn>","hash":"<hex64>","header":"<hex160>"}\n`
- **Post-pin found `get_coin` (`R-LOCAL-RPC-10`, pinned UTXO only, no mempool):**
  `{"id":"<u64_pos>","generation":"<u64_pos>","status":"ok","rules_id":"<hex64>","tip_hash":"<hex64>","height":"<u64_nn>","txid":"<hex64>","vout":<u32_num>,"value":"<u64_nn>","creation_height":"<u64_nn>","coinbase":<true|false>,"script_pubkey":"<hex_script>"}\n`

**`FMT-LOCAL-RPC` 21-byte Contract v1 projection (post-pin empty encoder `EncodeReply` only):**
- Frame (little-endian, exact 21 bytes): `0:version(1)`, `1:network(0|1)`, `2:method(0=tip,1=header,2=coin)`, `3..11:requestID(u64>0)`, `11..19:generation(u64>0)`, `19:outcome(0=absent,1=unavailable,2=expired,3=busy)`, `20:samePinnedIdentity(0|1)`.
- Precedence: `01` if length `!= 21`, any field out of domain, or `method=0` with `outcome=0`; else `02` if `samePinnedIdentity=0`; else `00` + exact post-pin empty JSON + `0x0A`. Tags `03` and `04` are unused. This projection validates encoder inputs after read verification and does not supersede `TASK-LOCAL-READ` expiry precedence.

For these projections use a separate live plan per request. Accept at most one matching completion. Record it as consumed before any terminal output. Further completions cannot create output or reapply cleanup. The one-event host rows omit this consumption flag.

## RP-05 Conformance Fixture Format and Evidence Scope

- **Dispatch vector TSV (`conformance/dispatch/rpc.tsv`):** Header `id<TAB>before<TAB>request_hex<TAB>reply_hex<TAB>effects`, one vector per line, LF-terminated:
  - `id`: stable case ID (`RP-V01`..`RP-V35`).
  - `before`: deterministic synthetic environmental state summary (`net`, `gen`, `latest`, `obs_gen`, `same_id`, `pool`, `fence`, `lease_ms`, snapshot/scope condition).
  - `request_hex`: exact lowercase hex of raw client request bytes.
  - `reply_hex`: exact lowercase hex of expected raw server reply bytes (empty when discarded with no reply).
  - `effects`: semicolon-delimited transport/pinning/allocation outcomes (e.g., `close;no_mutation;pin=gen:5;rebind=no`, `abort_before_alloc;close;no_mutation;pin=none`).
- **Input-side snapshot state TSV (`conformance/dispatch/rpc-state.tsv`):** Header `id<TAB>network<TAB>generation<TAB>tip<TAB>height<TAB>rules_id<TAB>header<TAB>chainwork<TAB>coin_txid<TAB>vout<TAB>value_sat<TAB>birth<TAB>coinbase<TAB>script`, LF-terminated, keyed by matching `rpc.tsv` `id` for every found (`ok`) case. Contains only input snapshot state with no expected reply or effect columns:
  - `id`: matching `rpc.tsv` case ID.
  - `network`: decimal `0` (mainnet) or `1` (default regtest).
  - `generation`: base-10 positive decimal (`>= 1`).
  - `tip`: raw 32-byte lowercase hex (`hex64`, consensus internal byte order, matching `tip_hash` in RP-04).
  - `height`: base-10 non-negative decimal (`u64_nn`).
  - `rules_id`: raw 32-byte lowercase hex (`hex64`, same byte order as `rules_id` in RP-04).
  - `header`: exact 80-byte lowercase hex (`hex160`) when applicable (`get_header` lookups, and height-0 `get_tip` snapshots from whose compact `nBits` target `chainwork` is computed as `floor(2^256 / (target + 1))` in `hex64_be`), or `-` when inapplicable.
  - `chainwork`: 32-byte unsigned big-endian hex. Check the given value against the header at height zero.
  - `coin_txid`: raw 32-byte lowercase hex (`hex64`, consensus internal byte order, matching `txid` in RP-04), or `-` when inapplicable.
  - `vout`: base-10 decimal `u32` (`0..=4294967295`), or `-` when inapplicable.
  - `value_sat`: base-10 decimal `u64` (`0..=18446744073709551615`), or `-` when inapplicable.
  - `birth`: base-10 decimal `u64` (`0..=18446744073709551615`, emitted as `creation_height`), or `-` when inapplicable.
  - `coinbase`: `0` (`false`) or `1` (`true`), or `-` when inapplicable.
  - `script`: even-length lowercase hex (`0..=20000` digits, `0..=10000` bytes; use the token `empty` for a 0-byte script), or `-` when inapplicable.
- **Default fields for other `rpc.tsv` cases:**
  - Omitted `before` keys default to: `net=0`, `latest=gen`, `obs_gen=gen`, `same_id=1`, `pool=0/32`, `fence=0`, `lease_ms=0`, `snap=avail`, `post_busy=0`, and transport state within RP-06 bounds (`conn<64`, `out<32`, `read_ms<5000`, `write_ms<5000`).
  - Cases without a row in `rpc-state.tsv` have no found lookup record:
    - Pre-pin failures (`malformed`, `fence=1`, `pool=32/32`): no snapshot is pinned; all snapshot columns are inapplicable (`-`).
    - Post-pin empty or discard cases (`snap=unavail`, `lease_ms>=5000`, `obs_gen!=gen`, `same_id=0`, `post_busy=1`, reversed hash/txid, side-chain header, mempool-only coin): `network` and `generation` come from `before`; `header`, `coin_txid`, `vout`, `value_sat`, `birth`, `coinbase`, and `script` default to `-` (absent from pinned active chain and confirmed UTXO set), and `tip`, `height`, `rules_id` default to `-` (unemitted).
    - Every found (`ok`) case requires a matching row in `conformance/dispatch/rpc-state.tsv`; a missing row for a found case is an invalid fixture.
- **Evidence limits:** Vectors use synthetic snapshots seeded with real Bitcoin mainnet and default regtest genesis headers and cover `EV-LOCAL-RPC` wire framing, decoding, bounds (`4096`/`4097`, `u64::MAX`, `u32::MAX`), networks (`0`/`1`), byte order, active-chain/mempool/read-only scope, pre/post-pin outcomes, overlapping expiry/mismatch precedence, and overlapping-commit pinning. They do not verify physical loopback binding, SQLite WAL persistence, `Node.tla` state-machine proofs, or M3 exit acceptance.

The transaction examples with a coin at height zero are deliberately synthetic encoder inputs. A valid genesis state contains no spendable coin. Never insert these examples into a live view. The effects column lists assertions on a completed connection, in no temporal order. A malformed response on oversize input is a best-effort write after aborting the read. Keep at most 4096 request bytes, then read at most one additional byte to reject oversize input.

Orderly read EOF is the required client half-close. Process the entire buffer at EOF, including empty or unterminated buffers. Missing LF gives malformed. A transport reset, deadline or write error has no guaranteed wire reply. All cases assume orderly EOF unless an event says otherwise. The connection and output pools are separate from query leases. A late or forged read completion cannot close another request or release its resources. Abandon only the matching live caller's owned slots. As in HE-07, release actual pin capacity only on worker stop.

## RP-06 Bounded Transport, Output Ownership, and Terminal Cleanup

Query snapshot leases (`32`) do not bound accepted sockets or detached replies once a snapshot is released. The host enforces minimal transport bounds across the entire connection lifecycle:

- **Lifecycle capacities and deadlines:**
  - `MAX_RPC_CONNS = 64`: maximum simultaneous accepted loopback RPC connections across `read`, `pin`, and `write` phases.
  - `MAX_PENDING_REPLIES = 32`: maximum simultaneous reserved output slots for materialized replies (at most `32768` bytes each, bounding total detached reply storage to `1048576` bytes).
  - `READ_DEADLINE_MS = 5000`: monotonic deadline from `ACCEPT` to complete `LF`-terminated request frame and client write-half close (`4999 ms` valid; `5000 ms` expired).
  - `WRITE_DEADLINE_MS = 5000`: monotonic deadline from reply handoff to terminal write completion (`4999 ms` valid; `5000 ms` expired).
  - Validation isolation: the `2` dedicated validation handles never share RPC connection slots, query leases, or RPC output slots.
- **Ownership, reservation, and queue-full policy:**
  - Each accepted connection owns `1` connection slot (`conn`) and at most `1` output slot (`slot in {0, 1}`).
  - Reserve `1` output slot (`out < 32 -> out' = out + 1`) before materializing any reply bytes and before pinning a query snapshot.
  - Connection table full (`conn == 64`): reject and close immediately without reading, allocating, pinning, or replying (`reject_conn_full;no_alloc;no_reply;pin=none;close`).
  - Output pool full (`out == 32`): do not pin a snapshot or materialize a reply; abort and close immediately, releasing the connection slot once (`reject_out_full;no_alloc;no_reply;pin=none;release_conn_once;close`).
  - Query pool full (`q == 32`) with `fence == 0` and `out < 32`: reserve `1` output slot, materialize pre-pin `busy`, write within `WRITE_DEADLINE_MS`, then release both slots and close.
- **Snapshot detachment before socket I/O:**
  - Never hold a SQLite snapshot lease across socket write I/O.
  - For normal post-pin replies (`ok`, `absent`, `unavailable`, `busy`), materialize the bounded reply (`<= 32768` bytes) into the reserved output slot, release the snapshot lease (`q' = q - 1`), and transition to `write` under `WRITE_DEADLINE_MS = 5000`.
  - For expired leases (`leaseAgeMillis >= 5000`), cancel the lease (`cancel:pin`), materialize the `expired` reply into the reserved output slot, and detach from the pin before writing; the cancelled reader lease itself releases only after worker stop per `TASK-LOCAL-READ` (never held by socket I/O and never closing a live descriptor).
- **Terminal cancellation and exactly-once release:**
  - Every live connection transitions irreversibly to `closed` on exactly one terminal event:
    - Pre-reservation failure (`READ_TIMEOUT`, read error, or `out == 32` rejection): release `conn` once (`conn' = conn - 1`) and close.
    - Pre-handoff abandonment (dispatch discard `01`/`02` or peer disconnect while pinned): release/cancel pin, release reserved `out` once (`out' = out - 1`), release `conn` once (`conn' = conn - 1`), and close without writing.
    - Write termination (`WRITE_DONE`, `WRITE_TIMEOUT`, or `WRITE_ERR`): cancel/abort any pending write, close socket, release `out` once (`out' = out - 1`), and release `conn` once (`conn' = conn - 1`).
  - Any late or duplicate event for a `closed` connection is a no-op (`noop_already_closed;no_double_release`) and never decrements `out` or `conn` twice.
- **Transport lifecycle fixture (`rpc-life.tsv`):** Tab-separated, LF-terminated table with header `id<TAB>before<TAB>event<TAB>after<TAB>effects` specifying the deterministic state transitions for connection admission, queue-full rejection, read/write deadlines, output reservation, pin release before I/O, abandonment, and idempotent cleanup. Production transport stress testing remains deferred and is not implied by this table.
