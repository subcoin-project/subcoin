# subcoind

Subcoin v2 full-node daemon executable wiring outbound-only Bitcoin v1 peer connections, local NDJSON `LOCAL-RPC`, watchdogs, and `subcoin_node::direct::Replay`.

## Scope
- **Owns:** strict CLI parsing (`config.rs`), exclusive datadir startup/recovery (`Replay::regtest` / `history::open`), outbound Bitcoin v1 peer sync with `regtest` (loopback-only explicit peers) and `mainnet` (explicit `--connect` or default outbound discovery via Bitcoin Core `v31.0` DNS seeds, BIP 155 `addrv2`/`addr` peer learning, `/16`/`/32` netgroup diversity, exponential transport backoff, persistent live tip-watch with `sendheaders` + periodic rotation/secondary check, and 24h protocol-misbehavior IP banning) (`peer.rs`, `service.rs`), startup-only `--ibd-cache`, local NDJSON `LOCAL-RPC` serving (`local.rs`), monotonic watchdogs (`watch.rs`), and post-sync pruning.
- **Out of scope:** inbound mainnet P2P listeners (`--serve-peer` is regtest-only), BIP 152 compact blocks (deferred to M6 with mempool), mempool / tx relay / fee estimation / block templates, wallet / key management, and Bitcoin Core HTTP JSON-RPC.

## Usage
Run against a dedicated private datadir (`0700`) and explicit peer addresses (see [docs/guides/regtest.md](../../docs/guides/regtest.md) and [docs/guides/recovery.md](../../docs/guides/recovery.md)):

```bash
subcoind --chain regtest --datadir /path/to/datadir --connect 127.0.0.1:19444 --rpc-bind 127.0.0.1:19332
```

Without `--rpc-bind`, `subcoind` runs one-shot sync and exits; pass `--rpc-bind 127.0.0.1:<PORT>` (port `0` allowed) for continuous live operation plus local NDJSON `LOCAL-RPC`.

Run `subcoind --help` for all flags (supports `--flag=value`, flexible key=value `--config`, and legacy `--regtest-*` aliases). Refuses malformed peer data or invalid blocks without fencing; exits nonzero cleanly on config refusal, watchdog timeout, or fatal storage fence.

## Safety & Verification
- `#![forbid(unsafe_code)]` · **Dependencies:** `subcoin-crypto`, `subcoin-node`, `subcoin-p2p`, `subcoin-rpc`.
- **Verified:** live integration suite against two isolated Bitcoin Core `v31.0` peers (fork/tie/restart, prune + deep-fork refusal, startup peer refusal + live RPC), plus watchdog and malformed-frame controls (`TR-NET`).
- **Trusted boundary:** OS networking stack (`TR-NET`) and public-internet DoS hardening.
