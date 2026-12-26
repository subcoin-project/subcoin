# Regtest — `subcoind`

## Peer source
Bitcoin Core `v31.0`, commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`. All peer addresses are loopback.

## Start with flags
```
subcoind \
  --chain regtest \
  --datadir /var/subcoin/run-a \
  --connect 127.0.0.1:19444 \
  --history-peer 127.0.0.1:19445 \
  --rpc-bind 127.0.0.1:19446 \
  --prune-retain 288
```
`--datadir` is required. The path must be absolute, must hold at least one normal path component, and must not contain `..`, NUL, CR or LF. `/` and `/tmp/../a` are refused. Both `--flag value` and `--flag=value` forms are accepted; legacy `--regtest-*` aliases remain accepted. Run `subcoind --help` or `subcoind --version` for usage and version.

## Addresses
- Peer, history and serve addresses must be loopback: `127.0.0.1` or `[::1]`. `localhost` is refused.
- Port `0` is allowed only for `--rpc-bind`. It means an ephemeral port.
- Ports `8332`, `8333`, `18443` and `18444` are refused on all three address flags.
- `--connect` (alias `--peer`, `--regtest-peer`) is repeatable. Use at most eight distinct addresses. Order is kept as given. A repeat is refused.
- `--history-peer`, `--serve-peer`, `--rpc-bind` and `--prune-retain` are single use. A repeat is refused.
- Peer, history and serve sessions together must not exceed eight.
- `--serve-peer` also needs `--rpc-bind`. Its address must differ from the RPC bind, from the history peer, and from every peer. Its port may not be `0`.
- The RPC bind address must differ from every peer address, and must differ from the history address.

## Pruning
`--prune-retain 288` is the only accepted value. It turns pruning on. Any other value is refused.

Pruning needs `--history-peer`. Startup fails without it: `pruning requires --history-peer for restart recovery`.

Why: pruning drops old blocks from the local datadir. On restart the node must rebuild state below the retain depth. The history peer is the only source for that data. Local disk alone is not enough.

## Start with a local profile
`--config <path>` must be the only argument. The file must be a regular file of at most 4096 bytes, and its size must not change during the read.

Keys may appear in any order, and blank lines or `#` comments are ignored. Required fixed fields:
```
version=1
network=regtest
rules=regtest-v31
clock=system
transport=v1
rpc_workers=2
jobs=3
```
Required node fields:
```
datadir=/var/subcoin/run-a
peer=127.0.0.1:19444
history_peer=127.0.0.1:19445
rpc_bind=127.0.0.1:19446
prune_retain=288
```
- `peer`, `history_peer` and `rpc_bind` accept `off`.
- `prune_retain` accepts `off` to leave pruning off.
- Missing key, duplicate key, unknown key, CRLF endings, or a changed value such as `jobs=4`, `mainnet` or `287` is refused.
- The profile sets no serve peer. Serve is CLI only.

## LOCAL-RPC
`--rpc-bind <addr>` opens read-only NDJSON RPC. One JSON object per line.

- `tip` — the current tip.
- `header` — one header.
- `coin` — one coin. Each post-pin reply carries a `generation` value tagging the exact snapshot generation served.

RPC writes nothing to storage. Leave out `--rpc-bind` and no RPC listener starts.

## Peer refusal and host fence
Peer refusal (bad header or body from a peer) leaves committed state queryable over RPC (both on startup when `--rpc-bind` is set and during live refresh). A host or storage fault fences publication and stops the daemon.

Invalid CLI/config arguments (bad address, forbidden port, duplicate peer, ninth session, or prune without `--regtest-history-peer`) fail before opening storage or binding sockets. There is no public P2P until post-M4 P01–P03.

## Limits
- Eight private peer sessions in total.
- Loopback only. No DNS names, no non-loopback v4 or v6 addresses.
- One network: `regtest`, rules `regtest-v31`.
- Prune depth is fixed at `288`.
- One local profile per start, and it cannot be mixed with flags.
