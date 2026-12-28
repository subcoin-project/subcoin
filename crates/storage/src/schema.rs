use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::btc::{flags::Network, genesis_hash};
use crate::{Meta, Result, codec, require, sc};

const BUSY_TIMEOUT_MS: u32 = 5_000;
const SCHEMA_VERSION: i64 = 6;
const RULES: &str = "regtest-v31-plain";
const FLOOR: i64 = 0;
const MAINNET: &str = "mainnet-v31";
const REGTEST: &str = "regtest-v31";

const TABLES: [(&str, &str); 8] = [
    (
        "active",
        "CREATE TABLE active (height INTEGER PRIMARY KEY NOT NULL CHECK (height BETWEEN 0 AND 2147483647), mtp INTEGER NOT NULL DEFAULT 0 CHECK (mtp BETWEEN 0 AND 4294967295), hash BLOB NOT NULL UNIQUE CHECK (length(hash) = 32)) STRICT",
    ),
    (
        "blocks",
        "CREATE TABLE blocks (hash BLOB PRIMARY KEY NOT NULL CHECK (length(hash) = 32), admission INTEGER NOT NULL UNIQUE CHECK (admission >= 1), height INTEGER NOT NULL DEFAULT 0 CHECK (height BETWEEN 0 AND 2147483647), parent BLOB NOT NULL CHECK (length(parent) = 32), tip BLOB NOT NULL CHECK (length(tip) = 68), header BLOB NOT NULL DEFAULT X'' CHECK (length(header) IN (0, 80)), lineage_ctx BLOB NOT NULL DEFAULT X'' CHECK (length(lineage_ctx) IN (0, 85)), body BLOB NOT NULL DEFAULT X'', undo BLOB NOT NULL DEFAULT X'', body_seg INTEGER NOT NULL DEFAULT 0 CHECK (body_seg >= 0), body_off INTEGER NOT NULL DEFAULT 0 CHECK (body_off >= 0), body_len INTEGER NOT NULL DEFAULT 0 CHECK (body_len BETWEEN 0 AND 4000000), body_sha BLOB NOT NULL DEFAULT X'' CHECK (length(body_sha) IN (0, 32)), undo_seg INTEGER NOT NULL DEFAULT 0 CHECK (undo_seg >= 0), undo_off INTEGER NOT NULL DEFAULT 0 CHECK (undo_off >= 0), undo_len INTEGER NOT NULL DEFAULT 0 CHECK (undo_len BETWEEN 0 AND 300000000), undo_sha BLOB NOT NULL DEFAULT X'' CHECK (length(undo_sha) IN (0, 32)), overwrite INTEGER NOT NULL DEFAULT 0 CHECK (overwrite IN (0,1)), rebuilt INTEGER NOT NULL DEFAULT 0 CHECK(rebuilt IN (0,1)), pruned INTEGER NOT NULL DEFAULT 0 CHECK ((pruned = 0 AND ((body_seg >= 1 AND body_len BETWEEN 81 AND 4000000 AND length(body_sha) = 32 AND undo_seg >= 1 AND undo_len BETWEEN 4 AND 300000000 AND length(undo_sha) = 32 AND length(body) = 0 AND length(undo) = 0 AND length(header) = 80 AND length(lineage_ctx) = 85) OR (body_seg = 0 AND undo_seg = 0 AND body_len = 0 AND undo_len = 0 AND length(body_sha) = 0 AND length(undo_sha) = 0 AND length(header) = 0 AND length(lineage_ctx) = 0 AND length(body) BETWEEN 81 AND 4000000 AND length(undo) BETWEEN 4 AND 300000000))) OR (pruned = 1 AND body_seg = 0 AND body_off = 0 AND body_len = 0 AND length(body_sha) = 0 AND undo_seg = 0 AND undo_off = 0 AND undo_len = 0 AND length(undo_sha) = 0 AND length(body) = 0 AND length(undo) = 0 AND length(header) = 80 AND length(lineage_ctx) = 85))) STRICT",
    ),
    (
        "coins",
        "CREATE TABLE coins (namespace BLOB NOT NULL CHECK (length(namespace) = 8), k BLOB NOT NULL CHECK (length(k) = 36), v BLOB NOT NULL CHECK (length(v) BETWEEN 14 AND 10015), PRIMARY KEY (namespace, k)) STRICT, WITHOUT ROWID",
    ),
    (
        "meta",
        "CREATE TABLE meta (id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1), version INTEGER NOT NULL CHECK (version = 6), rules TEXT NOT NULL CHECK (rules IN ('regtest-v31-plain','mainnet-v31','regtest-v31')), genesis BLOB NOT NULL CHECK (length(genesis) = 32), boot BLOB NOT NULL CHECK (length(boot) = 8), generation BLOB NOT NULL CHECK (length(generation) = 8), tip BLOB NOT NULL CHECK (length(tip) = 68), seq BLOB NOT NULL CHECK (length(seq) = 8), retired BLOB NOT NULL CHECK (length(retired) = 8), floor INTEGER NOT NULL CHECK (floor BETWEEN 0 AND 2147483647), namespace BLOB NOT NULL CHECK (length(namespace) = 8), coins_synced INTEGER NOT NULL DEFAULT 1 CHECK (coins_synced IN (0, 1)), coins_height INTEGER NOT NULL DEFAULT 0 CHECK (coins_height BETWEEN 0 AND 2147483647), coins_hash BLOB NOT NULL CHECK (length(coins_hash) = 32), next_body_seg INTEGER NOT NULL DEFAULT 1 CHECK (next_body_seg >= 1), next_undo_seg INTEGER NOT NULL DEFAULT 1 CHECK (next_undo_seg >= 1)) STRICT",
    ),
    (
        "outcomes",
        "CREATE TABLE outcomes (seq BLOB PRIMARY KEY NOT NULL CHECK (length(seq) = 8), result BLOB NOT NULL CHECK (length(result) = 194)) STRICT",
    ),
    (
        "pending",
        "CREATE TABLE pending (id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1), request BLOB NOT NULL CHECK (length(request) = 117)) STRICT",
    ),
    (
        "segments",
        "CREATE TABLE segments (kind INTEGER NOT NULL CHECK (kind IN (0, 1)), id INTEGER NOT NULL CHECK (id >= 1), live_refs INTEGER NOT NULL CHECK (live_refs >= 0), committed_end INTEGER NOT NULL CHECK (committed_end >= 0), sealed INTEGER NOT NULL DEFAULT 0 CHECK (sealed IN (0, 1)), PRIMARY KEY (kind, id)) STRICT",
    ),
    (
        "staging",
        "CREATE TABLE staging (job BLOB NOT NULL CHECK (length(job) = 8), cursor INTEGER NOT NULL CHECK (cursor >= 0), base BLOB NOT NULL CHECK (length(base) = 68), generation BLOB NOT NULL CHECK (length(generation) = 8), target BLOB NOT NULL CHECK (length(target) = 32), hash BLOB NOT NULL CHECK (length(hash) = 32), delta BLOB NOT NULL CHECK (length(delta) BETWEEN 52 AND 460), PRIMARY KEY (job, cursor)) STRICT",
    ),
];

const EXPLICIT_INDEXES: [(&str, &str, &str); 1] = [(
    "blocks_height_idx",
    "blocks",
    "CREATE INDEX blocks_height_idx ON blocks(height)",
)];

const AUTOINDEXES: [(&str, &str); 6] = [
    ("sqlite_autoindex_active_1", "active"),
    ("sqlite_autoindex_blocks_1", "blocks"),
    ("sqlite_autoindex_blocks_2", "blocks"),
    ("sqlite_autoindex_outcomes_1", "outcomes"),
    ("sqlite_autoindex_segments_1", "segments"),
    ("sqlite_autoindex_staging_1", "staging"),
];

fn pragma_i64(db: &Connection, sql: &str) -> Result<i64> {
    Ok(db.query_row(sql, [], |row| row.get(0))?)
}

pub(crate) fn connect(path: &Path, fresh: bool, read_only: bool) -> Result<Connection> {
    require(!(fresh && read_only))?;
    require(!path.as_os_str().is_empty() && path.as_os_str() != ":memory:")?;

    let mut flags = OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    if read_only {
        flags |= OpenFlags::SQLITE_OPEN_READ_ONLY;
    } else {
        flags |= OpenFlags::SQLITE_OPEN_READ_WRITE;
        if fresh {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
    }

    let db = Connection::open_with_flags(path, flags)?;
    require(db.is_autocommit())?;

    db.busy_timeout(Duration::from_millis(u64::from(BUSY_TIMEOUT_MS)))?;
    require(pragma_i64(&db, "PRAGMA busy_timeout")? == i64::from(BUSY_TIMEOUT_MS))?;

    let mode_sql = if fresh {
        "PRAGMA journal_mode = WAL"
    } else {
        "PRAGMA journal_mode"
    };
    let mode: String = db.query_row(mode_sql, [], |row| row.get(0))?;
    require(mode.eq_ignore_ascii_case("wal"))?;

    let mmap_bytes = sqlite_mmap_bytes();
    db.execute_batch(&format!(
        "PRAGMA synchronous = FULL;
         PRAGMA fullfsync = ON;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = {mmap_bytes};"
    ))?;
    require(pragma_i64(&db, "PRAGMA synchronous")? == 2)?;
    require(pragma_i64(&db, "PRAGMA fullfsync")? == 1)?;
    require(pragma_i64(&db, "PRAGMA checkpoint_fullfsync")? == 1)?;
    require(pragma_i64(&db, "PRAGMA foreign_keys")? == 1)?;

    if read_only {
        let reader_cache_kib = sqlite_reader_cache_kib();
        db.execute_batch(&format!(
            "PRAGMA query_only = ON;
             PRAGMA cache_size = -{reader_cache_kib};"
        ))?;
    } else {
        let cache_kib = sqlite_cache_kib();
        let wal_pages = sqlite_wal_autocheckpoint_pages();
        db.execute_batch(&format!(
            "PRAGMA cache_size = -{cache_kib};
             PRAGMA wal_autocheckpoint = {wal_pages};"
        ))?;
    }
    require(pragma_i64(&db, "PRAGMA query_only")? == i64::from(read_only))?;
    require(db.is_autocommit())?;

    Ok(db)
}

#[cfg(target_pointer_width = "64")]
const DEFAULT_MMAP_BYTES: u64 = 34_359_738_368;
#[cfg(not(target_pointer_width = "64"))]
const DEFAULT_MMAP_BYTES: u64 = 1_073_741_824;
const DEFAULT_CACHE_KIB: u64 = 131_072;
const DEFAULT_READER_CACHE_KIB: u64 = 65_536;
const DEFAULT_WAL_MIB: u64 = 512;
const MAX_MMAP_BYTES: u64 = 137_438_953_472;
const MAX_CACHE_KIB: u64 = 67_108_864;
const MAX_READER_CACHE_KIB: u64 = 16_777_216;
const MIN_WAL_MIB: u64 = 64;
const MAX_WAL_MIB: u64 = 2_048;

fn parse_bounded_u64(raw: Option<&str>, default: u64, min: u64, max: u64) -> u64 {
    raw.and_then(|v| v.parse::<u64>().ok())
        .filter(|&n| (min..=max).contains(&n))
        .unwrap_or(default)
}

fn sqlite_mmap_bytes() -> u64 {
    let raw = std::env::var("SUBCOIN_SQLITE_MMAP_BYTES").ok();
    parse_bounded_u64(raw.as_deref(), DEFAULT_MMAP_BYTES, 0, MAX_MMAP_BYTES)
}

fn sqlite_cache_kib() -> u64 {
    let raw = std::env::var("SUBCOIN_SQLITE_CACHE_KIB").ok();
    parse_bounded_u64(raw.as_deref(), DEFAULT_CACHE_KIB, 0, MAX_CACHE_KIB)
}

fn sqlite_reader_cache_kib() -> u64 {
    let raw = std::env::var("SUBCOIN_SQLITE_READER_CACHE_KIB").ok();
    parse_bounded_u64(
        raw.as_deref(),
        DEFAULT_READER_CACHE_KIB,
        0,
        MAX_READER_CACHE_KIB,
    )
}

pub(crate) fn sqlite_wal_soft_bytes() -> u64 {
    let raw = std::env::var("SUBCOIN_SQLITE_WAL_MIB").ok();
    let mib = parse_bounded_u64(raw.as_deref(), DEFAULT_WAL_MIB, MIN_WAL_MIB, MAX_WAL_MIB);
    mib * 1024 * 1024
}

fn sqlite_wal_autocheckpoint_pages() -> u64 {
    // 4 KiB default SQLite page size: 256 pages per MiB.
    sqlite_wal_soft_bytes() / 4096
}

pub(crate) fn create(db: &Connection, genesis: sc::Tip) -> Result<()> {
    initialize(db, genesis, None, 0)
}
pub(crate) fn initialize(
    db: &Connection,
    genesis: sc::Tip,
    network: Option<Network>,
    mtp: u32,
) -> Result<()> {
    let rules = match network {
        None => RULES,
        Some(Network::Mainnet) => MAINNET,
        Some(Network::Regtest) => REGTEST,
    };
    let namespace = u64::from(network.is_some()).to_be_bytes();
    require(!db.is_autocommit())?;
    require(genesis.height == 0)?;

    let existing: i64 =
        db.query_row("SELECT count(*) FROM main.sqlite_schema", [], |r| r.get(0))?;
    require(existing == 0)?;

    for (_, ddl) in TABLES {
        db.execute(ddl, [])?;
    }
    for (_, _, ddl) in EXPLICIT_INDEXES {
        db.execute(ddl, [])?;
    }

    let zero = 0u64.to_be_bytes();
    let one = 1u64.to_be_bytes();
    let tip = codec::tip(&genesis);

    db.execute(
        "INSERT INTO meta (id, version, rules, genesis, boot, generation, tip, seq, retired, floor, namespace, coins_synced, coins_height, coins_hash, next_body_seg, next_undo_seg) \
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, 0, ?3, 1, 1)",
        params![
            SCHEMA_VERSION,
            rules,
            genesis.hash.as_slice(),
            zero.as_slice(),
            one.as_slice(),
            tip.as_slice(),
            zero.as_slice(),
            zero.as_slice(),
            FLOOR,
            namespace.as_slice(),
        ],
    )?;
    db.execute(
        "INSERT INTO active (height, hash, mtp) VALUES (0, ?1, ?2)",
        params![genesis.hash.as_slice(), mtp],
    )?;

    Ok(())
}

pub(crate) fn verify(db: &Connection) -> Result<()> {
    let mut db_list = db.prepare("PRAGMA database_list")?;
    let dbs: Vec<String> = db_list
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<std::result::Result<_, _>>()?;
    require(dbs.len() == 1 && dbs[0] == "main")?;

    let mut stmt = db.prepare(
        "SELECT type, name, tbl_name, sql FROM main.sqlite_schema ORDER BY type, name LIMIT 20",
    )?;
    let mut rows = stmt.query([])?;
    let mut seen_tables = Vec::with_capacity(TABLES.len());
    let mut seen_explicit = Vec::with_capacity(EXPLICIT_INDEXES.len());
    let mut seen_indexes = Vec::with_capacity(AUTOINDEXES.len());

    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let name: String = row.get(1)?;
        let tbl_name: String = row.get(2)?;
        let sql: Option<String> = row.get(3)?;
        match kind.as_str() {
            "table" => {
                require(tbl_name == name)?;
                let Some(ddl) = sql else {
                    return Err(sc::Fault::Corrupt.into());
                };
                seen_tables.push((name, ddl));
            }
            "index" => {
                if let Some(ddl) = sql {
                    seen_explicit.push((name, tbl_name, ddl));
                } else {
                    seen_indexes.push((name, tbl_name));
                }
            }
            _ => return Err(sc::Fault::Corrupt.into()),
        }
    }

    require(seen_tables.len() == TABLES.len())?;
    for ((name, ddl), (expected_name, expected_ddl)) in seen_tables.iter().zip(TABLES) {
        require(name == expected_name && ddl == expected_ddl)?;
    }

    require(seen_explicit.len() == EXPLICIT_INDEXES.len())?;
    for ((name, tbl, ddl), (en, et, ed)) in seen_explicit.iter().zip(EXPLICIT_INDEXES) {
        require(name == en && tbl == et && ddl == ed)?;
    }

    require(seen_indexes.len() == AUTOINDEXES.len())?;
    for ((name, tbl_name), (expected_name, expected_tbl)) in seen_indexes.iter().zip(AUTOINDEXES) {
        require(name == expected_name && tbl_name == expected_tbl)?;
    }

    Ok(())
}

pub(crate) fn meta(db: &Connection) -> Result<Meta> {
    let mut stmt = db.prepare_cached(
        "SELECT id, version, rules, genesis, boot, generation, tip, seq, retired, floor, namespace, coins_synced, coins_height, coins_hash \
         FROM meta",
    )?;
    let mut rows = stmt.query([])?;
    let Some(row) = rows.next()? else {
        return Err(sc::Fault::Corrupt.into());
    };

    let id: i64 = row.get(0)?;
    let version: i64 = row.get(1)?;
    let rules: String = row.get(2)?;
    let genesis: Vec<u8> = row.get(3)?;
    let boot: Vec<u8> = row.get(4)?;
    let generation: Vec<u8> = row.get(5)?;
    let tip: Vec<u8> = row.get(6)?;
    let seq: Vec<u8> = row.get(7)?;
    let retired: Vec<u8> = row.get(8)?;
    let floor: i64 = row.get(9)?;
    let namespace: Vec<u8> = row.get(10)?;
    let coins_synced: i64 = row.get(11)?;
    let coins_height_raw: i64 = row.get(12)?;
    let coins_hash_raw: Vec<u8> = row.get(13)?;

    require(rows.next()?.is_none())?;
    drop(rows);
    drop(stmt);

    require(id == 1)?;
    if version != SCHEMA_VERSION {
        return Err(sc::Fault::Unsupported.into());
    }
    require(coins_synced == 0 || coins_synced == 1)?;
    let coins_synced = coins_synced == 1;
    let network = match rules.as_str() {
        RULES => None,
        MAINNET => Some(Network::Mainnet),
        REGTEST => Some(Network::Regtest),
        _ => return Err(sc::Fault::Corrupt.into()),
    };
    require(
        genesis
            == network
                .map(genesis_hash)
                .unwrap_or_else(|| crate::btc::REGTEST_GENESIS_HASH),
    )?;
    require(floor == FLOOR || network.is_some())?;

    let boot = codec::num(&boot)?;
    let generation = codec::num(&generation)?;
    let tip = codec::parse_tip(&tip)?;
    // Floor must stay strictly below active tip once pruned (allows shorter-heavier reorgs where floor > tip - RETAIN).
    require(floor == 0 || (1..=i64::from(tip.height.saturating_sub(1))).contains(&floor))?;
    let seq = codec::num(&seq)?;
    let retired = codec::num(&retired)?;
    let namespace = codec::num(&namespace)?;
    let coins_height = u32::try_from(coins_height_raw).map_err(|_| sc::Fault::Corrupt)?;
    let coins_hash: crate::btc::Hash = coins_hash_raw.try_into().map_err(|_| sc::Fault::Corrupt)?;
    if network.is_some() {
        require(coins_height <= tip.height)?;
        if coins_synced {
            require(coins_height == tip.height && coins_hash == tip.hash)?;
        }
    }

    require(generation >= 1)?;
    if network.is_some() {
        require(namespace == 1)?;
    } else {
        require(namespace <= seq && tip.height <= 149)?;
    }
    require(retired <= seq)?;

    if tip.height == 0 {
        require(tip.hash.as_slice() == genesis.as_slice())?;
    } else {
        require(tip.hash.as_slice() != genesis.as_slice())?;
    }

    let active_genesis: Option<Vec<u8>> = db
        .prepare_cached("SELECT hash FROM active WHERE height = 0")?
        .query_row([], |r| r.get(0))
        .optional()?;
    require(active_genesis.as_deref() == Some(genesis.as_slice()))?;

    if boot == 0 {
        require(
            generation == 1
                && tip.height == 0
                && seq == 0
                && retired == 0
                && namespace == u64::from(network.is_some()),
        )?;
        let fresh: i64 = db.query_row(
            "SELECT \
                 (SELECT count(*) FROM active) = 1 \
                 AND NOT EXISTS (SELECT 1 FROM blocks) \
                 AND NOT EXISTS (SELECT 1 FROM coins) \
                 AND NOT EXISTS (SELECT 1 FROM pending) \
                 AND NOT EXISTS (SELECT 1 FROM outcomes) \
                 AND NOT EXISTS (SELECT 1 FROM staging)",
            [],
            |r| r.get(0),
        )?;
        require(fresh == 1)?;
    }

    Ok(Meta {
        network,
        boot,
        generation,
        tip,
        seq,
        retired,
        namespace,
        coins_synced,
        coins_height,
        coins_hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_sqlite_tuning_bounds_and_fallback() {
        assert_eq!(
            parse_bounded_u64(None, DEFAULT_CACHE_KIB, 0, MAX_CACHE_KIB),
            DEFAULT_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(Some(""), DEFAULT_CACHE_KIB, 0, MAX_CACHE_KIB),
            DEFAULT_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(Some("abc"), DEFAULT_CACHE_KIB, 0, MAX_CACHE_KIB),
            DEFAULT_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(Some("-1"), DEFAULT_CACHE_KIB, 0, MAX_CACHE_KIB),
            DEFAULT_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(
                Some("99999999999999999999999"),
                DEFAULT_CACHE_KIB,
                0,
                MAX_CACHE_KIB
            ),
            DEFAULT_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(Some("0"), DEFAULT_MMAP_BYTES, 0, MAX_MMAP_BYTES),
            0
        );
        assert_eq!(
            parse_bounded_u64(Some("262144"), DEFAULT_CACHE_KIB, 0, MAX_CACHE_KIB),
            262_144
        );
        assert_eq!(
            parse_bounded_u64(
                Some(&MAX_CACHE_KIB.to_string()),
                DEFAULT_CACHE_KIB,
                0,
                MAX_CACHE_KIB
            ),
            MAX_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(
                Some(&(MAX_CACHE_KIB + 1).to_string()),
                DEFAULT_CACHE_KIB,
                0,
                MAX_CACHE_KIB
            ),
            DEFAULT_CACHE_KIB
        );
        assert_eq!(
            parse_bounded_u64(
                Some(&(MAX_MMAP_BYTES + 1).to_string()),
                DEFAULT_MMAP_BYTES,
                0,
                MAX_MMAP_BYTES
            ),
            DEFAULT_MMAP_BYTES
        );
        assert_eq!(
            parse_bounded_u64(Some("63"), DEFAULT_WAL_MIB, MIN_WAL_MIB, MAX_WAL_MIB),
            DEFAULT_WAL_MIB
        );
        assert_eq!(
            parse_bounded_u64(Some("64"), DEFAULT_WAL_MIB, MIN_WAL_MIB, MAX_WAL_MIB),
            64
        );
        assert_eq!(
            parse_bounded_u64(Some("2048"), DEFAULT_WAL_MIB, MIN_WAL_MIB, MAX_WAL_MIB),
            2048
        );
        assert_eq!(
            parse_bounded_u64(Some("2049"), DEFAULT_WAL_MIB, MIN_WAL_MIB, MAX_WAL_MIB),
            DEFAULT_WAL_MIB
        );
    }

    #[test]
    fn connect_enforces_durability_and_cache_pragmas() {
        let dir = std::env::temp_dir().join(format!("subcoin-schema-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let db = connect(&dir.join("state.sqlite"), true, false).unwrap();
        assert_eq!(pragma_i64(&db, "PRAGMA synchronous").unwrap(), 2);
        assert_eq!(pragma_i64(&db, "PRAGMA fullfsync").unwrap(), 1);
        assert_eq!(pragma_i64(&db, "PRAGMA checkpoint_fullfsync").unwrap(), 1);
        assert_eq!(pragma_i64(&db, "PRAGMA foreign_keys").unwrap(), 1);
        assert_eq!(
            pragma_i64(&db, "PRAGMA cache_size").unwrap(),
            -(sqlite_cache_kib() as i64)
        );
        db.execute_batch("CREATE TABLE t (x INTEGER);").unwrap();
        let ro = connect(&dir.join("state.sqlite"), false, true).unwrap();
        assert_eq!(pragma_i64(&ro, "PRAGMA query_only").unwrap(), 1);
        assert_eq!(
            pragma_i64(&ro, "PRAGMA cache_size").unwrap(),
            -(sqlite_reader_cache_kib() as i64)
        );
        drop(ro);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
