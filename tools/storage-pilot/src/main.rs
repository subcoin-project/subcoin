//! Disposable pilot owning one `SQLite` database inside a new directory.
//! Every writer enforces `WAL`, `FULL`, `foreign_keys`, `fullfsync`, and `checkpoint_fullfsync`.
//! Pinned reads keep old `generation` and `tip` across reserve and atomic publication.
//! Existing paths, pragma mismatches, or state mismatches fail closed with no cleanup.
//! This narrow check does not qualify capacity, crash safety, or durability.

mod writes;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::{env, fs};

use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

const OLD_TIP: &str = "tip-0";
const NEW_TIP: &str = "tip-1";
const PENDING_ID: i64 = 1;
const OUTPOINT: &str = "synthetic-tx-1:0";
const COIN_SAT: i64 = 50_000;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os();
    let flag = env::args_os().nth(1);
    if let Some(mode @ ("--prefix" | "--seeded")) =
        flag.as_deref().and_then(std::ffi::OsStr::to_str)
    {
        let (Some(dir), None) = (args.nth(2), args.next()) else {
            return Err("usage storage-pilot --prefix|--seeded <new-directory>".into());
        };
        return writes::run(Path::new(&dir), std::io::stdin().lock(), mode == "--seeded");
    }
    let (Some(_), Some(dir_arg), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage storage-pilot <new-directory>".into());
    };
    let dir = PathBuf::from(dir_arg);
    fs::create_dir(&dir)?;
    let started = Instant::now();
    let db_path = dir.join("pilot.sqlite");
    let wal_path = dir.join("pilot.sqlite-wal");
    let wal_len = || fs::metadata(&wal_path).map(|m| m.len());

    let (mut writer, settings) = open_writer(&db_path)?;
    let version: String = writer.query_row("SELECT sqlite_version()", params![], |r| r.get(0))?;
    let init_tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    init_tx.execute_batch(
        "CREATE TABLE meta (id INTEGER PRIMARY KEY CHECK (id = 1), generation INTEGER NOT NULL, tip TEXT NOT NULL);
         CREATE TABLE pending_ops (op_id INTEGER PRIMARY KEY, meta_id INTEGER NOT NULL REFERENCES meta(id), target_tip TEXT NOT NULL);
         CREATE TABLE utxos (outpoint TEXT PRIMARY KEY, meta_id INTEGER NOT NULL REFERENCES meta(id), value_sat INTEGER NOT NULL);",
    )?;
    init_tx.execute(
        "INSERT INTO meta (id, generation, tip) VALUES (1, 1, ?1)",
        params![OLD_TIP],
    )?;
    init_tx.commit()?;
    let mut wal_peak = wal_len()?;

    let mut reader = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let read_tx = reader.transaction()?;
    check_state(&read_tx, 1, OLD_TIP, 0, 0)?;

    let reserve_tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    reserve_tx.execute(
        "INSERT INTO pending_ops (op_id, meta_id, target_tip) VALUES (?1, 1, ?2)",
        params![PENDING_ID, NEW_TIP],
    )?;
    reserve_tx.commit()?;
    wal_peak = wal_peak.max(wal_len()?);
    check_state(&read_tx, 1, OLD_TIP, 0, 0)?;

    let publish_tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let retired = publish_tx.execute(
        "DELETE FROM pending_ops WHERE op_id = ?1",
        params![PENDING_ID],
    )?;
    publish_tx.execute(
        "INSERT INTO utxos (outpoint, meta_id, value_sat) VALUES (?1, 1, ?2)",
        params![OUTPOINT, COIN_SAT],
    )?;
    let moved = publish_tx.execute(
        "UPDATE meta SET generation = generation + 1, tip = ?1 WHERE id = 1 AND generation = 1",
        params![NEW_TIP],
    )?;
    if retired != 1 || moved != 1 {
        return Err("atomic publication row count mismatch".into());
    }
    publish_tx.commit()?;
    wal_peak = wal_peak.max(wal_len()?);

    check_state(&read_tx, 1, OLD_TIP, 0, 0)?;
    if wal_peak == 0 {
        return Err("expected nonzero WAL peak before writer close".into());
    }
    read_tx.finish()?;
    reader.close().map_err(|(_, err)| err)?;
    writer.close().map_err(|(_, err)| err)?;

    let (mut reopened, _) = open_writer(&db_path)?;
    let snap = reopened.transaction()?;
    check_state(&snap, 2, NEW_TIP, 1, 0)?;
    snap.finish()?;
    reopened.close().map_err(|(_, err)| err)?;

    println!(
        "sqlite_version={version}\nsettings {settings}\nelapsed_ms={}\nwal_peak_bytes={wal_peak}\n\
         restart=ok generation=2 tip={NEW_TIP} coins=1 pending=0\n\
         scope=preliminary startup and recovery check only, does not qualify capacity crash or durability",
        started.elapsed().as_millis(),
    );
    Ok(())
}

fn open_writer(path: &Path) -> Result<(Connection, String), Box<dyn Error>> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; \
         PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON; \
         PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 34359738368; \
         PRAGMA cache_size = -8388608; PRAGMA wal_autocheckpoint = 131072;",
    )?;
    let jm: String = conn.query_row("PRAGMA journal_mode", params![], |r| r.get(0))?;
    let q = |sql: &str| conn.query_row(sql, params![], |r| r.get::<_, i64>(0));
    let (sync, fkeys) = (q("PRAGMA synchronous")?, q("PRAGMA foreign_keys")?);
    let (fsync, ckpt) = (q("PRAGMA fullfsync")?, q("PRAGMA checkpoint_fullfsync")?);
    let eff = format!(
        "journal_mode={jm} synchronous={sync} foreign_keys={fkeys} fullfsync={fsync} checkpoint_fullfsync={ckpt}"
    );
    if !jm.eq_ignore_ascii_case("wal") || sync != 2 || fkeys != 1 || fsync != 1 || ckpt != 1 {
        return Err(format!("writer pragma mismatch {eff}").into());
    }
    Ok((conn, eff))
}

fn check_state(
    conn: &Connection,
    exp_gen: i64,
    exp_tip: &str,
    exp_coins: i64,
    exp_pending: i64,
) -> Result<(), Box<dyn Error>> {
    let row: (i64, String, i64, i64, i64) = conn.query_row(
        "SELECT m.generation, m.tip, (SELECT COUNT(*) FROM utxos), \
         (SELECT COUNT(*) FROM utxos WHERE outpoint = ?1 AND value_sat = ?2), \
         (SELECT COUNT(*) FROM pending_ops) FROM meta m WHERE m.id = 1",
        params![OUTPOINT, COIN_SAT],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    if row.0 != exp_gen
        || row.1 != exp_tip
        || row.2 != exp_coins
        || row.3 != exp_coins
        || row.4 != exp_pending
    {
        return Err("snapshot state mismatch".into());
    }
    Ok(())
}
