# subcoin-replay

Deterministic offline replay CLI for full mainnet historical verification (`--chain main`) and local regtest fixture replay (`--fixture fork|order`).

## Scope
- **Owns:** strict `OsString`-preserving CLI parsing (`--manifest`, `--chain` / `--fixture` / `--case`, `--datadir`, `--trace`, `--help`, `--version`, `--flag=value`, `--validation-time`) and dispatch to `subcoin_node::archive::replay` (streaming 2-pass archive replay: u32-BE framed stdin stream + synchronized `subcoin/coins/1` checkpoints, no 935,001-row cap) or `subcoin_node::regtest_fixture::replay`.
- **Out of scope:** networking, RPC serving, and background daemons.

## Usage
See [docs/guides/replay.md](../../docs/guides/replay.md):

```bash
subcoin-replay \
  --manifest ancestry.csv \
  --chain main \
  --datadir /path/to/fresh-state \
  --trace /path/to/fresh.trace < framed-blocks.bin
```

Returns exit code `0` only when the full stream, manifest hashes, exact EOF, checkpoints, and trace sync succeed.

## Safety & Verification
- `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** `subcoin-node` (`default-features = false`).
- **Verified:** CLI argument unit tests, full mainnet differential replay against Bitcoin Core `v31.0` (synchronized UTXO cuts + reject controls), and TLC `fork` trace projection (`xtask model --suite all`).
- **Trusted boundary:** external block-fetching scripts and OS I/O (`TR-IO`, `TR-HISTORY`).
