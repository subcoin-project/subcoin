# TASK-LOCAL-RPC v1

- **IDs** `TASK-LOCAL-RPC`, `FMT-LOCAL-RPC`, `EV-LOCAL-RPC` (`Q1 X1`)
- **Owner** `rpc` (`spec/protocol.md`, `EncodeReply`, M3 local), status `proposed` (Subcoin guarantee)
- **Inputs** NDJSON request bytes or typed `Answer` (transport), 21-byte Contract v1 frame (projection)
- **Dependencies** `RulesId`, `BlockHash`, `Outpoint`, `Coin`, `Answer`, `SnapshotReply`, bounded UTF-8 JSON codec
- **Activation** Networks `0` mainnet and `1` default regtest (no overrides), always active local interface (no softfork in seed)
- **Core** The gettxout analogy uses C/src/rpc/blockchain.cpp#L1182-L1260 at Bitcoin Core v31.0 6574cb40869b96b9ffc79c19dc8f4e467d60f321. No wire compatibility with Core RPC is claimed.

## Scope, Ownership, and Effects

Applies to loopback-only read-only RPC (`get_tip`, `get_header`, `get_coin`) over NDJSON UTF-8 and canonical reply encoding. Excludes non-loopback binds, mutating commands, mempool reads, pipelining, storage access, direct tip reads, and consensus validation. Valid projected replies never imply full historical validity.

Pure function with no host calls or state mutations. `rpc` owns decode and encode. `chainstate` owns query plans and `SnapshotReply` verification. `storage` pins snapshots under its publication barrier. `subcoind` binds loopback.

## Normative Clauses

- `R-LOCAL-RPC-01` Loopback connections only, one request per connection then close.
- `R-LOCAL-RPC-02` Requests are UTF-8 JSON ending in one `LF` (`0x0A`), at most `4096` raw bytes including `LF`.
- `R-LOCAL-RPC-03` Before the LF delimiter, requests reject whitespace, CR, NUL, trailing bytes, extra keys, reordered keys, duplicate keys, and non-canonical escapes.
- `R-LOCAL-RPC-04` `u64` fields (`id`, `generation`, `height`, `value`, `creation_height`) use base-10 decimal strings without leading zeros except `"0"` when allowed. `id` and `generation` exceed `0`. `vout` is JSON `u32` (`0..=4294967295`).
- `R-LOCAL-RPC-05` 32-byte hashes (`hash`, `txid`, `tip_hash`) use lowercase 64-hex in consensus byte order without display reversal. Byte payloads (`header`, `script_pubkey`) use lowercase hex.
- `R-LOCAL-RPC-06` Fixed-order requests are `{"id":"<u64>","method":"get_tip"}`, `{"id":"<u64>","method":"get_header","hash":"<64-lc-hex>"}`, and `{"id":"<u64>","method":"get_coin","txid":"<64-lc-hex>","vout":<u32>}` plus `LF`. Sample `{"id":"1","method":"get_tip"}` plus `LF`.
- `R-LOCAL-RPC-07` Replies emit compact UTF-8 JSON in fixed key order plus `LF`. Fixed ASCII emits unescaped. General strings escape only `\"`, `\\`, and `0x00..=0x1F` (`\b`, `\f`, `\n`, `\r`, `\t`, or lowercase `\u00xx`).
- `R-LOCAL-RPC-08` Pre-pin errors omit `generation`. Malformed input emits `{"status":"malformed"}` plus `LF`. Pre-pin retriable busy (32-lease query pool full) or uncertainty fence emits `{"id":"<u64>","status":"<busy|unavailable>"}` plus `LF`.
- `R-LOCAL-RPC-09` Post-pin empty observations (including lease errors `expired` for snapshot expired, `busy` for retriable busy) emit `{"id":"<u64>","generation":"<u64>","status":"<absent|unavailable|expired|busy>"}` plus `LF`. Pinned `get_tip` cannot be `absent`.
- `R-LOCAL-RPC-10` Post-pin found replies bind `id`, `generation`, `status` `"ok"`, `rules_id`, `tip_hash`, `height`, and method payload to one pinned snapshot, never mixing generations.
- `R-LOCAL-RPC-11` Local dispatch errors (`malformed`, framing, identity mismatch), operational errors (`busy`, `expired`, `unavailable`), trusted `absent`, and consensus failures stay separate.

## FMT-LOCAL-RPC Projection

Tests only the post-pin typed empty observation encoder. Multi-byte fields are little endian. Exact length is `21` bytes, no trailing bytes.

- `0` (`u8`) `version` `1`
- `1` (`u8`) `network` `0` mainnet, `1` default regtest
- `2` (`u8`) `method` `0` tip, `1` header, `2` coin
- `3..11` (`u64` LE) `requestID` `> 0`
- `11..19` (`u64` LE) `generation` `> 0`
- `19` (`u8`) `outcome` `0` absent, `1` unavailable, `2` expired, `3` busy
- `20` (`u8`) `samePinnedIdentity` `0` false, `1` true

Precedence (hex output tags, no other effects).

1. Return `01` if length is not `21`, any field leaves its domain, or `method=0` with `outcome=0` (absent tip).
2. Return `02` if `samePinnedIdentity=0`.
3. Return `00` plus exact ASCII `{"id":"<requestID>","generation":"<generation>","status":"<absent|unavailable|expired|busy>"}` plus `0x0A`.

Tags `03` (missing context) and `04` (future time) are unused here.

## Field Examples

- Positive `version=1, network=0, method=2, requestID=7, generation=42, outcome=0, samePinnedIdentity=1` yields `00` plus `{"id":"7","generation":"42","status":"absent"}` and `LF`.
- Negative domain `version=1, network=1, method=0, requestID=1, generation=5, outcome=0, samePinnedIdentity=0` yields `01` (absent tip beats identity check).
- Negative identity `version=1, network=0, method=1, requestID=9, generation=3, outcome=2, samePinnedIdentity=0` yields `02`.

## Proof Obligations

- Prove projection totality, no trailing bytes, and precedence `01` before `02` before `00`.
- Verify decoding rejects whitespace, duplicate, extra, or reordered keys, bad UTF-8, `>4096` bytes, uppercase hashes, and second requests.
- Verify canonical escaping and exact pre-pin and post-pin emission.
- Verify via `Node.tla` and scenarios that pinned readers keep `generation`, `32` query leases never starve validation handles, and no mutating command exists.

## Found replies

Use exactly the keys in R-LOCAL-RPC-10 in that order, without spaces. Encode rules_id as the pinned profile's lowercase 64-hex identifier. Height is the active tip height. Immediately before the closing brace append these additional fields in order.

- get_tip adds chainwork (64 lowercase hex digits, big-endian integer).
- get_header adds hash (requested hash) and header (160 lowercase hex digits, exact serialized header). Limit lookups to the pinned active chain.
- get_coin adds txid, vout, value (satoshis), creation_height, coinbase (JSON boolean), script_pubkey (0..10000 bytes encoded as hex). The view excludes mempool changes.

Cap each reply at 32768 bytes including LF. Accept one full request terminated by LF and client write-half close, with a five-second read deadline. Abort on excess input before allocation. Attempt at most one reply and close on timeout or transport failure. A syntactically correct reversed hash names a different lookup unless reversal preserves it. The decoder cannot infer sender intent. Test round trips with distinct first and last bytes.
