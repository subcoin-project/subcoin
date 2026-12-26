# subcoin-storage

Single-process SQLite v5 WAL persistence backend owning one private chainstate directory per `Store` instance (older v4 databases are rejected on open rather than migrated).

## Scope
- **Owns:** exclusive `owner.lock`, SQLite v5 schema (`active`, `blocks`, `coins` `WITHOUT ROWID`, `meta` with fail-closed `coins_synced`, `outcomes`, `pending`, `staging`), atomic execution of authorized `subcoin_chainstate::Write` permits, opt-in buffered archive replay (`create_native_buffered` / `flush_coins`), crash recovery (`reopen_native`, `resume_stream`), pooled lease-bounded read-only WAL snapshots (`Gate`, `5,000 ms` deadline), and canonical `subcoin/coins/1` checkpoint export (`write_checkpoint`).
- **Out of scope:** consensus validation, branch selection, multi-process shared writes, networking, and RPC framing.

## Durability Pragmas (Canonical Home)
Every connection enforces and reads back:
- `PRAGMA journal_mode = WAL`
- `PRAGMA synchronous = FULL` (`2`)
- `PRAGMA fullfsync = ON` (`1`)
- `PRAGMA checkpoint_fullfsync = ON` (`1`)
- `PRAGMA foreign_keys = ON` (`1`)
- `PRAGMA query_only = ON` on read-only snapshot connections

Non-durability memory/checkpoint tuning: `PRAGMA temp_store = MEMORY`, `PRAGMA mmap_size = 34359738368` (`32 GiB`; override via `SUBCOIN_SQLITE_MMAP_BYTES` in `0..=137438953472` bytes), writer `PRAGMA cache_size = -8388608` (`8 GiB` lazy; override via `SUBCOIN_SQLITE_CACHE_KIB` in `0..=67108864` KiB), pooled read-only `PRAGMA cache_size = -262144` (`256 MiB` lazy; override via `SUBCOIN_SQLITE_READER_CACHE_KIB` in `0..=16777216` KiB), writer `PRAGMA wal_autocheckpoint` and soft truncate threshold (`512 MiB` default; override via `SUBCOIN_SQLITE_WAL_MIB` in `64..=2048` MiB). Unset, non-numeric, or out-of-range env values fall back to the defaults without affecting any durability pragma. After commits, when the WAL reaches the soft threshold with zero active readers, `Store` runs `PRAGMA wal_checkpoint(TRUNCATE)`; at `4 GiB`, query snapshots and overlapping validation snapshots return `Fault::Busy` immediately (non-blocking) until active readers release and the next snapshot or commit truncates the WAL; at `16 GiB`, `wal_at_ceiling()` reports busy and `persist()` refuses new write reservations with `Fault::Busy` before starting a transaction until readers release and the WAL truncates.

Buffered archive replay (`Store::create_native_buffered`): opt-in mode for fresh linear archive replay only (`Apply` with `branch == None`, `Prune`, and `Cancel`; forks and branch staging return `Fault::Unsupported`). Keeps live UTXOs in a 256-shard RAM `CoinCache` tagged by committed `generation`, marks `meta.coins_synced = 0` at initialization, validates every block's coin changes before SQLite commit, applies them to RAM only after SQLite commit succeeds, and flushes all surviving UTXOs sorted into SQLite `coins` before durably flipping `meta.coins_synced = 1` in `flush_coins()`. Reopening any store with `coins_synced = 0` fails closed with `Fault::Corrupt`. Default `Store` modes (`create`, `open`, `create_native`, `reopen_native`, `resume_stream`) always run write-through per-block with `coins_synced = 1`.

## Usage
```rust,ignore
use subcoin_storage::Store;

let (store, boot) = Store::create_native(dir, &genesis_lineage)?;
let receipt = store.persist(write_permit)?; // atomic WAL commit; fence on StoreError::Uncertain
let pin = store.pin_native()?;              // query_only=ON WAL snapshot with 5,000 ms deadline
```

Datadirs must be private (`0700`) with no external file truncation while open; callers must fence on `StoreError::Uncertain` until exclusive reopen.

## Safety & Verification
- `#![forbid(unsafe_code)]` · **Dependencies:** `rusqlite = "=0.32.1"`, `subcoin-chainstate`, `subcoin-primitives`.
- **Verified:** `62` storage fault cuts (`xtask faults --suite storage`), crash-cut fault-driver matrix + outcome retirement + negative controls, schema DDL + `PRAGMA quick_check(1)` at open, and mainnet differential replay.
- **Trusted boundary:** SQLite/OS filesystem implementation (`TR-SQLITE` in [trusted.csv](../../verification/trusted.csv)).
