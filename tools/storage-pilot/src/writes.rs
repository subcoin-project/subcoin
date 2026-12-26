//! Storage-only pilot owning `pilot.sqlite` and `coins.csv` inside one new directory.
//! Offline samples only. Rebuild stages private batches before publishing.

use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufWriter, Read, Write};
use std::path::Path;
use std::time::Instant;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

const KEY_HEX_LEN: usize = 72;
const MIN_VAL_HEX_LEN: usize = 13 * 2;
const MAX_VAL_HEX_LEN: usize = 10_013 * 2;
const MAX_LINE_BYTES: usize = 2 + KEY_HEX_LEN + 1 + MAX_VAL_HEX_LEN + 1;

// BIP141 permits at most 1 MB stripped. Each spend uses at least 41 bytes, each output 9.
const MAX_BLOCK_OPS: usize = 1_000_000 / 9;
const WAL_CHECKPOINT_BYTES: u64 = 512 * 1024 * 1024;
const STAGE_BATCH_ROWS: i64 = 65_536;
const DELETE_BATCH_ROWS: i64 = 65_536;

#[derive(PartialEq, Eq)]
struct Meta {
    generation: i64,
    ns: i64,
    tip: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Direct,
    Rebuild,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "D",
            Self::Rebuild => "R",
        }
    }
}

struct Op {
    is_put: bool,
    key: String,
    val: String,
}

struct Block {
    height: i64,
    tip: String,
    mode: Mode,
    ops: Vec<Op>,
}

#[cfg_attr(not(test), allow(dead_code))]
struct RunStats {
    wal_peak: u64,
    max_post_block_wal: u64,
}

pub(super) fn run(dir: &Path, input: impl BufRead, seeded: bool) -> Result<(), Box<dyn Error>> {
    let _ = run_with_wal_limit(dir, input, seeded, WAL_CHECKPOINT_BYTES)?;
    Ok(())
}

fn run_with_wal_limit(
    dir: &Path,
    mut input: impl BufRead,
    seeded: bool,
    wal_limit: u64,
) -> Result<RunStats, Box<dyn Error>> {
    fs::create_dir(dir)?;
    let started = Instant::now();
    let db_path = dir.join("pilot.sqlite");
    let wal_path = dir.join("pilot.sqlite-wal");

    let (mut writer, settings) = super::open_writer(&db_path)?;
    init_schema(&mut writer)?;
    let mut reader = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut wal_peak = 0u64;
    let mut cur = if seeded {
        let meta = seed(&mut writer, &mut input, &wal_path, &mut wal_peak)?;
        // Truncate seed WAL before blocks start while keeping the true seed peak in wal_peak.
        wal_peak = wal_peak.max(fs::metadata(&wal_path)?.len());
        checkpoint_wal(&writer, &wal_path, 1)?;
        meta
    } else {
        read_meta(&writer)?
    };
    let start = cur.generation;
    let max_ops = if seeded { MAX_BLOCK_OPS } else { 4096 };
    let mut line_buf = Vec::new();
    let mut max_post_block_wal = 0u64;

    loop {
        let next_height = cur
            .generation
            .checked_add(1)
            .ok_or("block height overflow")?;
        let Some(block) = read_block(&mut input, &mut line_buf, next_height, max_ops)? else {
            break;
        };
        let block_started = Instant::now();
        let target_ns = if block.mode == Mode::Rebuild {
            cur.ns.checked_add(1).ok_or("namespace overflow")?
        } else {
            cur.ns
        };

        let read_tx = reader.transaction()?;
        if read_meta(&read_tx)? != cur {
            return Err("pinned read meta mismatch before reserve".into());
        }

        let stages = if block.mode == Mode::Rebuild {
            stage_copy(&mut writer, &cur, &block, target_ns)?
        } else {
            0
        };
        publish_block(&mut writer, &cur, &block, target_ns)?;
        if read_meta(&read_tx)? != cur {
            return Err("pinned read meta changed after publish".into());
        }
        wal_peak = wal_peak.max(fs::metadata(&wal_path)?.len());
        read_tx.finish()?;
        if target_ns != cur.ns {
            // Truncate rebuild WAL before deleting the retired namespace so both peaks do not stack.
            checkpoint_wal(&writer, &wal_path, 1)?;
            delete_namespace(&mut writer, &wal_path, cur.ns, wal_limit, &mut wal_peak)?;
        } else {
            checkpoint_wal(&writer, &wal_path, wal_limit)?;
        }

        let db_bytes = fs::metadata(&db_path)?.len();
        let wal_bytes = fs::metadata(&wal_path)?.len();
        wal_peak = wal_peak.max(wal_bytes);
        max_post_block_wal = max_post_block_wal.max(wal_bytes);
        println!(
            "block height={} mode={} ops={} stages={stages} elapsed_us={} db_bytes={db_bytes} wal_bytes={wal_bytes}",
            block.height,
            block.mode.as_str(),
            block.ops.len(),
            block_started.elapsed().as_micros(),
        );
        cur = Meta {
            generation: block.height,
            ns: target_ns,
            tip: block.tip,
        };
    }

    if cur.generation == start {
        return Err("input contains no blocks".into());
    }
    if wal_peak == 0 {
        return Err("expected nonzero WAL peak before close".into());
    }
    reader.close().map_err(|(_, err)| err)?;
    writer.close().map_err(|(_, err)| err)?;

    let (mut reopened, _) = super::open_writer(&db_path)?;
    let snap = reopened.transaction()?;
    if read_meta(&snap)? != cur {
        return Err("reopen meta mismatch".into());
    }
    let pending: i64 = snap.query_row("SELECT COUNT(*) FROM pending", params![], |r| r.get(0))?;
    if pending != 0 {
        return Err("reopen found non-empty pending table".into());
    }
    let exported = export_csv(&snap, cur.ns, &dir.join("coins.csv"))?;
    snap.finish()?;
    reopened.close().map_err(|(_, err)| err)?;

    println!(
        "summary settings={settings} blocks={} gen={} ns={} tip={} pending=0 exported={exported} \
         elapsed_ms={} wal_peak_bytes={wal_peak} \
         scope=storage-only pilot without production qualification or complete recovery",
        cur.generation - start,
        cur.generation,
        cur.ns,
        cur.tip,
        started.elapsed().as_millis(),
    );
    Ok(RunStats {
        wal_peak,
        max_post_block_wal,
    })
}

fn init_schema(writer: &mut Connection) -> Result<(), Box<dyn Error>> {
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE meta (id INTEGER PRIMARY KEY CHECK (id = 1), \
             gen INTEGER NOT NULL CHECK (gen >= 0), \
             ns INTEGER NOT NULL CHECK (ns >= 0), tip TEXT NOT NULL) STRICT;
         CREATE TABLE pending (id INTEGER PRIMARY KEY CHECK (id = 1), \
             seq INTEGER NOT NULL CHECK (seq > 0), \
             action TEXT NOT NULL CHECK (action IN ('stage','apply')), cursor BLOB NOT NULL, \
             meta_id INTEGER NOT NULL REFERENCES meta(id), \
             target_gen INTEGER NOT NULL CHECK (target_gen >= 1), \
             target_ns INTEGER NOT NULL CHECK (target_ns >= 0), \
             target_tip TEXT NOT NULL CHECK (length(target_tip) = 64), \
             mode TEXT NOT NULL CHECK (mode IN ('D', 'R'))) STRICT;
         CREATE TABLE outcomes (seq INTEGER PRIMARY KEY, action TEXT NOT NULL, \
             gen INTEGER NOT NULL, ns INTEGER NOT NULL, cursor BLOB NOT NULL) STRICT;
         CREATE TABLE coins (ns INTEGER NOT NULL CHECK (ns >= 0), \
             k BLOB NOT NULL CHECK (length(k) = 36), \
             v BLOB NOT NULL CHECK (length(v) BETWEEN 13 AND 10013), \
             PRIMARY KEY (ns, k)) STRICT, WITHOUT ROWID;
         CREATE TABLE undo (gen INTEGER NOT NULL CHECK (gen >= 1), \
             seq INTEGER NOT NULL CHECK (seq >= 0), \
             k BLOB NOT NULL CHECK (length(k) = 36), \
             old BLOB CHECK (old IS NULL OR length(old) BETWEEN 13 AND 10013), \
             PRIMARY KEY (gen, seq)) STRICT;
         INSERT INTO meta (id, gen, ns, tip) VALUES (1, 0, 0, '');",
    )?;
    tx.commit()?;
    Ok(())
}

fn reserve(
    writer: &mut Connection,
    cur: &Meta,
    block: &Block,
    target_ns: i64,
    cursor: &[u8],
    action: &str,
) -> Result<i64, Box<dyn Error>> {
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if read_meta(&tx)? != *cur {
        return Err("reservation base changed".into());
    }
    let last: i64 = tx.query_row("SELECT coalesce(max(seq), 0) FROM outcomes", [], |r| {
        r.get(0)
    })?;
    let id = last.checked_add(1).ok_or("sequence exhausted")?;
    tx.execute(
        "INSERT INTO pending (id, seq, action, cursor, meta_id, target_gen, target_ns, target_tip, mode) \
         VALUES (1, ?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
        params![id,action,cursor,block.height,target_ns,&block.tip,block.mode.as_str()],
    )?;
    tx.commit()?;
    Ok(id)
}

fn finish(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    block: &Block,
    target_ns: i64,
    cursor: &[u8],
    action: &str,
) -> Result<(), Box<dyn Error>> {
    let retired = tx.execute(
        "DELETE FROM pending WHERE id = 1 AND seq = ?1 AND action = ?2 AND cursor = ?3 \
         AND target_gen = ?4 AND target_ns = ?5 AND target_tip = ?6 AND mode = ?7",
        params![
            id,
            action,
            cursor,
            block.height,
            target_ns,
            &block.tip,
            block.mode.as_str()
        ],
    )?;
    if retired != 1 {
        return Err("reservation mismatch".into());
    }
    tx.execute(
        "INSERT INTO outcomes (seq, action, gen, ns, cursor) VALUES (?1,?2,?3,?4,?5)",
        params![id, action, block.height, target_ns, cursor],
    )?;
    Ok(())
}

// Each batch consumes one reservation. Only final apply can expose the copy.
fn stage_copy(
    writer: &mut Connection,
    cur: &Meta,
    block: &Block,
    target_ns: i64,
) -> Result<u64, Box<dyn Error>> {
    if block.mode != Mode::Rebuild {
        return Err("stage copy requires rebuild block".into());
    }
    if cur.ns < 0 || target_ns < 0 || target_ns == cur.ns {
        return Err("invalid stage namespaces".into());
    }
    if read_meta(writer)? != *cur {
        return Err("stage meta mismatch".into());
    }
    let dst_used: i64 = writer.query_row(
        "SELECT EXISTS(SELECT 1 FROM coins WHERE ns = ?1)",
        params![target_ns],
        |r| r.get(0),
    )?;
    if dst_used != 0 {
        return Err("stage destination namespace is not empty".into());
    }

    let mut last_key = Vec::<u8>::new();
    let mut copied = 0i64;
    let mut batches = 0u64;
    loop {
        let has_more: i64 = writer.query_row(
            "SELECT EXISTS(SELECT 1 FROM coins WHERE ns = ?1 AND k > ?2)",
            params![cur.ns, &last_key],
            |r| r.get(0),
        )?;
        if has_more == 0 {
            break;
        }

        let id: i64 = reserve(writer, cur, block, target_ns, &last_key, "stage")?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_meta(&tx)? != *cur {
            return Err("stage meta mismatch".into());
        }
        let dst_cursor: Vec<u8> = tx.query_row(
            "SELECT COALESCE(MAX(k), X'') FROM coins WHERE ns = ?1",
            params![target_ns],
            |r| r.get(0),
        )?;
        if dst_cursor != last_key {
            return Err("stage destination cursor mismatch".into());
        }

        let inserted = i64::try_from(tx.execute(
            "INSERT INTO coins (ns, k, v) \
             SELECT ?1, k, v FROM coins WHERE ns = ?2 AND k > ?3 ORDER BY k LIMIT ?4",
            params![target_ns, cur.ns, &last_key, STAGE_BATCH_ROWS],
        )?)?;
        if !(1..=STAGE_BATCH_ROWS).contains(&inserted) {
            return Err("stage batch moved unexpected row count".into());
        }

        let (moved, next_key): (i64, Vec<u8>) = tx.query_row(
            "SELECT COUNT(*), COALESCE(MAX(k), X'') FROM coins WHERE ns = ?1 AND k > ?2",
            params![target_ns, &last_key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if moved != inserted || next_key.len() != KEY_HEX_LEN / 2 || next_key <= last_key {
            return Err("stage batch cursor movement mismatch".into());
        }

        finish(&tx, id, block, target_ns, &last_key, "stage")?;
        tx.commit()?;

        last_key = next_key;
        copied = copied
            .checked_add(inserted)
            .ok_or("stage row count overflow")?;
        batches = batches.checked_add(1).ok_or("stage batch count overflow")?;
    }

    let val_tx = writer.transaction()?;
    if read_meta(&val_tx)? != *cur {
        return Err("stage validation meta mismatch".into());
    }
    verify_namespace_copy(&val_tx, cur.ns, target_ns, copied)?;
    val_tx.finish()?;

    Ok(batches)
}

fn verify_namespace_copy(
    conn: &Connection,
    src_ns: i64,
    dst_ns: i64,
    expected_rows: i64,
) -> Result<(), Box<dyn Error>> {
    let mut src_stmt = conn.prepare("SELECT k, v FROM coins WHERE ns = ?1 ORDER BY k")?;
    let mut dst_stmt = conn.prepare("SELECT k, v FROM coins WHERE ns = ?1 ORDER BY k")?;
    let mut src_rows = src_stmt.query(params![src_ns])?;
    let mut dst_rows = dst_stmt.query(params![dst_ns])?;
    let mut verified = 0i64;
    loop {
        match (src_rows.next()?, dst_rows.next()?) {
            (Some(src), Some(dst)) => {
                if src.get_ref(0)?.as_bytes()? != dst.get_ref(0)?.as_bytes()?
                    || src.get_ref(1)?.as_bytes()? != dst.get_ref(1)?.as_bytes()?
                {
                    return Err("stage destination record mismatch".into());
                }
                verified = verified.checked_add(1).ok_or("stage row count overflow")?;
            }
            (None, None) => break,
            _ => return Err("stage copy row count mismatch".into()),
        }
    }
    if verified != expected_rows {
        return Err("stage copy row count mismatch".into());
    }
    Ok(())
}

fn checkpoint_wal(
    writer: &Connection,
    wal_path: &Path,
    min_bytes: u64,
) -> Result<(), Box<dyn Error>> {
    let wal_bytes = fs::metadata(wal_path)?.len();
    if wal_bytes < min_bytes {
        return Ok(());
    }
    let (busy, log, ckpt): (i64, i64, i64) =
        writer.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if busy != 0 || log < 0 || ckpt != log {
        return Err(format!(
            "incomplete WAL truncate checkpoint busy={busy} log={log} ckpt={ckpt}"
        )
        .into());
    }
    Ok(())
}

fn delete_namespace(
    writer: &mut Connection,
    wal_path: &Path,
    ns: i64,
    wal_limit: u64,
    wal_peak: &mut u64,
) -> Result<(), Box<dyn Error>> {
    loop {
        let cutoff: Option<Vec<u8>> = writer
            .query_row(
                "SELECT k FROM coins WHERE ns = ?1 ORDER BY k LIMIT 1 OFFSET ?2",
                params![ns, DELETE_BATCH_ROWS - 1],
                |r| r.get(0),
            )
            .optional()?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted = match cutoff.as_deref() {
            Some(hi) => tx.execute(
                "DELETE FROM coins WHERE ns = ?1 AND k <= ?2",
                params![ns, hi],
            )?,
            None => tx.execute("DELETE FROM coins WHERE ns = ?1", params![ns])?,
        };
        tx.commit()?;
        *wal_peak = (*wal_peak).max(fs::metadata(wal_path)?.len());
        if deleted == 0 || cutoff.is_none() {
            break;
        }
        checkpoint_wal(writer, wal_path, wal_limit)?;
    }
    checkpoint_wal(writer, wal_path, 1)?;
    Ok(())
}

fn publish_block(
    writer: &mut Connection,
    cur: &Meta,
    block: &Block,
    target_ns: i64,
) -> Result<(), Box<dyn Error>> {
    let id = reserve(writer, cur, block, target_ns, &[], "apply")?;
    let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        let mut put_coin =
            tx.prepare("INSERT INTO coins (ns, k, v) VALUES (?1, unhex(?2), unhex(?3))")?;
        let mut del_coin =
            tx.prepare("DELETE FROM coins WHERE ns = ?1 AND k = unhex(?2) AND v = unhex(?3)")?;
        let mut put_undo =
            tx.prepare("INSERT INTO undo (gen, seq, k, old) VALUES (?1, ?2, unhex(?3), NULL)")?;
        let mut del_undo = tx
            .prepare("INSERT INTO undo (gen, seq, k, old) VALUES (?1, ?2, unhex(?3), unhex(?4))")?;
        for (idx, op) in block.ops.iter().enumerate() {
            let seq = i64::try_from(idx)?;
            if op.is_put {
                put_coin.execute(params![target_ns, &op.key, &op.val])?;
                put_undo.execute(params![block.height, seq, &op.key])?;
            } else {
                if del_coin.execute(params![target_ns, &op.key, &op.val])? != 1 {
                    return Err(
                        format!("spend mismatch at height {} seq {seq}", block.height).into(),
                    );
                }
                del_undo.execute(params![block.height, seq, &op.key, &op.val])?;
            }
        }
    }
    finish(&tx, id, block, target_ns, &[], "apply")?;
    let moved = tx.execute(
        "UPDATE meta SET gen = ?1, ns = ?2, tip = ?3 WHERE id = 1 AND gen = ?4 AND ns = ?5 AND tip = ?6",
        params![block.height, target_ns, &block.tip, cur.generation, cur.ns, &cur.tip],
    )?;
    if moved != 1 {
        return Err("atomic publication row count mismatch".into());
    }
    tx.commit()?;
    Ok(())
}

fn seed(
    writer: &mut Connection,
    input: &mut impl BufRead,
    wal_path: &Path,
    wal_peak: &mut u64,
) -> Result<Meta, Box<dyn Error>> {
    const SEED_NS: i64 = 1;
    const SEED_BATCH_ROWS: u64 = 65_536;
    const MAX_SEED_HEIGHT: u64 = 932_984;
    const MAX_SEED_COUNT: u64 = 500_000_000;

    let bootstrap = Meta {
        generation: 0,
        ns: 0,
        tip: String::new(),
    };
    if read_meta(writer)? != bootstrap {
        return Err("seed requires bootstrap meta".into());
    }

    let mut line_buf = Vec::new();
    let Some(header) = read_line_bounded(input, &mut line_buf)? else {
        return Err("missing seed header".into());
    };
    let mut parts = header.split(' ');
    let (Some("A"), Some(h_str), Some(tip), Some(count_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err("invalid seed header line".into());
    };
    let height = i64::try_from(parse_canonical_u64(h_str, 1, MAX_SEED_HEIGHT)?)?;
    if tip.len() != 64 || !is_lower_hex(tip) {
        return Err("invalid seed tip hash".into());
    }
    let count = parse_canonical_u64(count_str, 1, MAX_SEED_COUNT)?;
    let tip = tip.to_owned();

    let mut prev_key = String::with_capacity(KEY_HEX_LEN);
    let mut remaining = count;
    while remaining > 0 {
        let batch_len = remaining.min(SEED_BATCH_ROWS);
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut insert =
                tx.prepare("INSERT INTO coins (ns, k, v) VALUES (?1, unhex(?2), unhex(?3))")?;
            for _ in 0..batch_len {
                let Some(line) = read_line_bounded(input, &mut line_buf)? else {
                    return Err("unexpected EOF in seed records".into());
                };
                let Some((key, val)) = line.split_once(',') else {
                    return Err("invalid seed record line".into());
                };
                if key.len() != KEY_HEX_LEN || !is_lower_hex(key) {
                    return Err("invalid seed outpoint key".into());
                }
                if !(MIN_VAL_HEX_LEN..=MAX_VAL_HEX_LEN).contains(&val.len())
                    || (val.len() & 1) != 0
                    || !is_lower_hex(val)
                {
                    return Err("invalid seed coin value".into());
                }
                if !prev_key.is_empty() && key <= prev_key.as_str() {
                    return Err("seed keys must be strictly ascending".into());
                }
                insert.execute(params![SEED_NS, key, val])?;
                prev_key.clear();
                prev_key.push_str(key);
            }
        }
        tx.commit()?;
        *wal_peak = (*wal_peak).max(fs::metadata(wal_path)?.len());
        remaining -= batch_len;
    }

    let Some(footer) = read_line_bounded(input, &mut line_buf)? else {
        return Err("unterminated seed section missing E".into());
    };
    if footer != "E" {
        return Err("invalid seed footer line".into());
    }

    let swap_tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let moved = swap_tx.execute(
        "UPDATE meta SET gen = ?1, ns = ?2, tip = ?3 \
         WHERE id = 1 AND gen = 0 AND ns = 0 AND tip = ''",
        params![height, SEED_NS, &tip],
    )?;
    if moved != 1 {
        return Err("seed metadata swap row count mismatch".into());
    }
    swap_tx.commit()?;

    Ok(Meta {
        generation: height,
        ns: SEED_NS,
        tip,
    })
}

fn parse_canonical_u64(s: &str, min: u64, max: u64) -> Result<u64, Box<dyn Error>> {
    let val: u64 = s.parse()?;
    if !(min..=max).contains(&val) || val.to_string() != s {
        return Err("non-canonical or out-of-range integer".into());
    }
    Ok(val)
}

fn read_block(
    input: &mut impl BufRead,
    buf: &mut Vec<u8>,
    expected_height: i64,
    max_ops: usize,
) -> Result<Option<Block>, Box<dyn Error>> {
    let Some(header) = read_line_bounded(input, buf)? else {
        return Ok(None);
    };
    let mut parts = header.split(' ');
    let (Some("B"), Some(h_str), Some(tip), Some(mode_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err("invalid block header line".into());
    };
    if h_str.parse::<i64>().ok() != Some(expected_height) || h_str != expected_height.to_string() {
        return Err("non-contiguous block height".into());
    }
    if tip.len() != 64 || !is_lower_hex(tip) {
        return Err("invalid block hash".into());
    }
    let mode = match mode_str {
        "D" => Mode::Direct,
        "R" => Mode::Rebuild,
        _ => return Err("invalid block mode".into()),
    };
    let tip = tip.to_owned();
    let mut ops = Vec::new();
    loop {
        let Some(line) = read_line_bounded(input, buf)? else {
            return Err("unterminated block missing E".into());
        };
        if line == "E" {
            return Ok(Some(Block {
                height: expected_height,
                tip,
                mode,
                ops,
            }));
        }
        let mut p = line.split(' ');
        let (Some(tag @ ("P" | "S")), Some(key), Some(val), None) =
            (p.next(), p.next(), p.next(), p.next())
        else {
            return Err("invalid operation line".into());
        };
        if key.len() != KEY_HEX_LEN || !is_lower_hex(key) {
            return Err("invalid outpoint key".into());
        }
        if !(MIN_VAL_HEX_LEN..=MAX_VAL_HEX_LEN).contains(&val.len())
            || (val.len() & 1) != 0
            || !is_lower_hex(val)
        {
            return Err("invalid coin value".into());
        }
        if ops.len() >= max_ops {
            return Err(format!("pilot exceeds {max_ops} operations per block").into());
        }
        ops.push(Op {
            is_put: tag == "P",
            key: key.to_owned(),
            val: val.to_owned(),
        });
    }
}

fn read_line_bounded<'a>(
    input: &mut impl BufRead,
    buf: &'a mut Vec<u8>,
) -> Result<Option<&'a str>, Box<dyn Error>> {
    buf.clear();
    let read = input
        .by_ref()
        .take((MAX_LINE_BYTES + 1) as u64)
        .read_until(b'\n', buf)?;
    if read == 0 {
        return Ok(None);
    }
    if buf.len() > MAX_LINE_BYTES {
        return Err("input line exceeds maximum byte limit".into());
    }
    if buf.pop() != Some(b'\n') {
        return Err("unterminated pilot line".into());
    }
    Ok(Some(std::str::from_utf8(buf)?))
}

fn read_meta(conn: &Connection) -> Result<Meta, Box<dyn Error>> {
    Ok(conn.query_row(
        "SELECT gen, ns, tip FROM meta WHERE id = 1",
        params![],
        |r| {
            Ok(Meta {
                generation: r.get(0)?,
                ns: r.get(1)?,
                tip: r.get(2)?,
            })
        },
    )?)
}

fn export_csv(conn: &Connection, ns: i64, path: &Path) -> Result<u64, Box<dyn Error>> {
    let mut out = BufWriter::new(File::create_new(path)?);
    let mut stmt =
        conn.prepare("SELECT lower(hex(k)), lower(hex(v)) FROM coins WHERE ns = ?1 ORDER BY k")?;
    let mut rows = stmt.query(params![ns])?;
    let mut count = 0u64;
    while let Some(row) = rows.next()? {
        let (k, v): (String, String) = (row.get(0)?, row.get(1)?);
        writeln!(out, "{k},{v}")?;
        count += 1;
    }
    out.into_inner()
        .map_err(|err| err.into_error())?
        .sync_all()?;
    Ok(count)
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod limits {
    use super::{
        MAX_BLOCK_OPS, checkpoint_wal, init_schema, read_block, run_with_wal_limit,
        verify_namespace_copy,
    };
    use rusqlite::{Connection, OpenFlags, params};
    use std::fs;
    #[test]
    fn reject_truncated_footer() {
        let data = format!("B 1 {:064x} D\nE", 1);
        let result = read_block(&mut data.as_bytes(), &mut Vec::new(), 1, 4096);
        assert_eq!(
            result.err().map(|e| e.to_string()).as_deref(),
            Some("unterminated pilot line")
        );
    }

    #[test]
    fn seeded_block_width() -> Result<(), Box<dyn std::error::Error>> {
        let row = format!("P {:072x} {:026x}\n", 1, 0);
        for count in [4097, 111_111, 111_112] {
            let data = format!("B 1 {:064x} D\n{}E\n", 1, row.repeat(count));
            let mut input = data.as_bytes();
            let result = read_block(&mut input, &mut Vec::new(), 1, MAX_BLOCK_OPS);
            if count > 111_111 {
                let err = result.err().ok_or("accepted oversized block")?;
                assert_eq!(err.to_string(), "pilot exceeds 111111 operations per block");
                assert_eq!(input, b"E\n");
            } else {
                assert_eq!(result?.ok_or("missing block")?.ops.len(), count);
                assert!(input.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn verify_namespace_copy_catches_mismatch_and_count_drift()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut conn = Connection::open_in_memory()?;
        init_schema(&mut conn)?;
        let k1 = vec![1u8; 36];
        let k2 = vec![2u8; 36];
        let v1 = vec![0xaa_u8; 13];
        let v2 = vec![0xbb_u8; 13];
        conn.execute(
            "INSERT INTO coins (ns, k, v) VALUES (1, ?1, ?2), (1, ?3, ?4), (2, ?1, ?2), (2, ?3, ?4)",
            params![&k1, &v1, &k2, &v2],
        )?;
        verify_namespace_copy(&conn, 1, 2, 2)?;
        assert!(verify_namespace_copy(&conn, 1, 2, 1).is_err());

        conn.execute(
            "UPDATE coins SET v = ?1 WHERE ns = 2 AND k = ?2",
            params![&v1, &k2],
        )?;
        assert_eq!(
            verify_namespace_copy(&conn, 1, 2, 2)
                .unwrap_err()
                .to_string(),
            "stage destination record mismatch"
        );

        conn.execute("DELETE FROM coins WHERE ns = 2 AND k = ?1", params![&k2])?;
        assert_eq!(
            verify_namespace_copy(&conn, 1, 2, 2)
                .unwrap_err()
                .to_string(),
            "stage copy row count mismatch"
        );
        Ok(())
    }

    #[test]
    fn delta_and_rebuild_checkpoint_wal_between_blocks() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("subcoin-pilot-wal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let k1 = format!("{:072x}", 1);
        let k2 = format!("{:072x}", 2);
        let k3 = format!("{:072x}", 3);
        let v = format!("{:026x}", 0x11);
        let input = format!(
            "B 1 {:064x} D\nP {k1} {v}\nE\n\
             B 2 {:064x} R\nP {k2} {v}\nE\n\
             B 3 {:064x} D\nP {k3} {v}\nE\n",
            1, 2, 3
        );
        // With a 1-byte limit, every zero-reader window must truncate the WAL to 0 while open.
        let stats = run_with_wal_limit(&dir, input.as_bytes(), false, 1)?;
        assert!(stats.wal_peak > 0);
        assert_eq!(stats.max_post_block_wal, 0);
        let conn = Connection::open(dir.join("pilot.sqlite"))?;
        let plan: String = conn.query_row(
            "EXPLAIN QUERY PLAN SELECT k, v FROM coins WHERE ns = 1 ORDER BY k",
            [],
            |r| r.get(3),
        )?;
        assert!(
            plan.contains("USING PRIMARY KEY"),
            "unexpected plan: {plan}"
        );
        let ns_counts: (i64, i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM coins WHERE ns = 0), \
                    (SELECT COUNT(*) FROM coins WHERE ns = 1)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(ns_counts, (0, 3));
        assert_eq!(
            fs::read_to_string(dir.join("coins.csv"))?.lines().count(),
            3
        );
        drop(conn);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn seeded_run_retains_seed_wal_peak_before_truncation() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir =
            std::env::temp_dir().join(format!("subcoin-pilot-seed-peak-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut input = format!("A 1 {:064x} 64\n", 1);
        let big_val = "ab".repeat(4096);
        for i in 1u64..=64 {
            input.push_str(&format!("{i:072x},{big_val}\n"));
        }
        let tiny_val = format!("{:026x}", 1);
        input.push_str(&format!(
            "E\nB 2 {:064x} D\nP {:072x} {tiny_val}\nE\n",
            2, 999
        ));
        let stats = run_with_wal_limit(&dir, input.as_bytes(), true, 1)?;
        assert_eq!(stats.max_post_block_wal, 0);
        // 64 rows * 4 KiB > 256 KiB seed WAL, much larger than a single tiny direct block.
        assert!(
            stats.wal_peak >= 200_000,
            "seed WAL peak lost before truncation: {}",
            stats.wal_peak
        );
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn checkpoint_wal_fails_closed_while_reader_is_pinned() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir =
            std::env::temp_dir().join(format!("subcoin-pilot-busy-wal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir)?;
        let db_path = dir.join("pilot.sqlite");
        let wal_path = dir.join("pilot.sqlite-wal");
        let (mut writer, _) = crate::open_writer(&db_path)?;
        init_schema(&mut writer)?;
        let mut reader = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let read_tx = reader.transaction()?;
        let _: i64 = read_tx.query_row("SELECT gen FROM meta WHERE id = 1", [], |r| r.get(0))?;
        writer.execute("UPDATE meta SET gen = 1 WHERE id = 1", [])?;
        assert!(
            checkpoint_wal(&writer, &wal_path, 1)
                .unwrap_err()
                .to_string()
                .contains("incomplete WAL truncate checkpoint")
        );
        read_tx.finish()?;
        checkpoint_wal(&writer, &wal_path, 1)?;
        assert_eq!(fs::metadata(&wal_path)?.len(), 0);
        drop(reader);
        drop(writer);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
