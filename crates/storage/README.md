# subcoin-storage

Single-process SQLite v6 WAL persistence backend owning one private chainstate directory per `Store` instance (older databases are rejected on open rather than migrated).

## Scope
- **Owns:** exclusive `owner.lock`, SQLite v6 schema (`SCHEMA_VERSION = 6`: `active`, `blocks`, `coins` `WITHOUT ROWID`, `meta` with fail-closed `coins_synced`, `outcomes`, `pending`, `staging`, `segments`), append-only `blk*.dat`/`rev*.dat` segment files under `segments/` (`0700` datadir & `segments/`, `0600` files, SHA-256 framed records, `segments` table reference-counting, reopen reconciliation without zero-extension), atomic execution of authorized `subcoin_chainstate::Write` permits, bounded `CoinCache` (`--dbcache`, default 1024 MiB) with atomic single-transaction `checkpoint_coins()` flush and bounded redo lag, fast trusted-local reopen (schema + journal + segment reconcile + bounded 11-header tail check + linear `rev*.dat` redo catch-up when `coins_height < tip.height`; no open-time `PRAGMA quick_check(1)` or genesis replay) with explicit `--reindex` for full `PRAGMA integrity_check` + active-history revalidation, crash recovery (`reopen_native`, `resume_stream`), pooled lease-bounded read-only WAL snapshots (`Gate`, `5,000 ms` deadline), and canonical `subcoin/coins/1` checkpoint export (`write_checkpoint`).
- **Out of scope:** consensus validation, branch selection, multi-process shared writes, networking, and RPC framing.

## Durability Pragmas (Canonical Home)
Every connection enforces and reads back:
- `PRAGMA journal_mode = WAL`
- `PRAGMA synchronous = FULL` (`2`)
- `PRAGMA fullfsync = ON` (`1`)
- `PRAGMA checkpoint_fullfsync = ON` (`1`)
- `PRAGMA foreign_keys = ON` (`1`)
- `PRAGMA query_only = ON` on read-only snapshot connections

Non-durability memory/checkpoint tuning: `PRAGMA temp_store = MEMORY`, `PRAGMA mmap_size = 34359738368` (`32 GiB` on 64-bit, `1 GiB` on 32-bit; override via `SUBCOIN_SQLITE_MMAP_BYTES` in `0..=137438953472` bytes), writer `PRAGMA cache_size = -131072` (`128 MiB` lazy; override via `SUBCOIN_SQLITE_CACHE_KIB` in `0..=67108864` KiB), pooled read-only `PRAGMA cache_size = -65536` (`64 MiB` lazy; override via `SUBCOIN_SQLITE_READER_CACHE_KIB` in `0..=16777216` KiB), writer `PRAGMA wal_autocheckpoint` and soft truncate threshold (`512 MiB` default; override via `SUBCOIN_SQLITE_WAL_MIB` in `64..=2048` MiB). Unset, non-numeric, or out-of-range env values fall back to the defaults without affecting any durability pragma. After commits, when the WAL reaches the soft threshold with zero active readers, `Store` runs `PRAGMA wal_checkpoint(TRUNCATE)`; at `4 GiB`, query snapshots and overlapping validation snapshots return `Fault::Busy` immediately (non-blocking) until active readers release and the next snapshot or commit truncates the WAL; at `16 GiB`, `wal_at_ceiling()` reports busy and `persist()` refuses new write reservations with `Fault::Busy` before starting a transaction until readers release and the WAL truncates.

Buffered IBD mode (`Store::create_native_buffered`, `Store::reopen_native_buffered`): keeps live UTXOs in a bounded RAM `CoinCache` tagged by committed `generation`, marks `meta.coins_synced = 0` when dirty writes lag behind `meta.tip`, validates every block's coin changes before SQLite commit, applies them to RAM only after SQLite commit succeeds, and flushes dirty deltas sorted into SQLite `coins` atomically in one transaction via `checkpoint_coins()` before durably flipping `meta.coins_synced = 1`. Branch staging and fork switches synchronize dirty entries before reserving permits; pruning operates up to the existing `meta.coins_height` checkpoint without forcing a flush. Reopening a store with `coins_synced = 0` catches up SQLite `coins` via byte-bounded linear redo over committed `rev*.dat` records before serving. Default `Store` modes (`create`, `open`, `create_native`, `reopen_native`, `resume_stream`) run write-through per-block with `coins_synced = 1`.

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
- **Verified:** `62` storage fault cuts (`xtask faults --suite storage`), crash-cut fault-driver matrix + outcome retirement + negative controls, schema v6 DDL + segment reconciliation at open, and mainnet differential replay.
- **Trusted boundary:** SQLite/OS filesystem implementation (`TR-SQLITE` in [trusted.csv](../../verification/trusted.csv)).
