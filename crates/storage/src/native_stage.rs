use crate::segments::SegmentStore;
use crate::{Meta, Result, append, btc, codec, require, sc, segments, utxo};
use rusqlite::{CachedStatement, Connection, OptionalExtension, params};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;
const MAX_BATCH: usize = 16;
const MAX_CURSOR: u32 = (sc::staging::MAX_STEPS as u32) / (MAX_BATCH as u32);
const MAX_BATCHES: u32 = MAX_CURSOR + 1;
const MAX_UNDO_BYTES: usize = 300_000_000;
const MAX_OVERLAY_ROWS: u64 = 50_000_000;
const MAX_OVERLAY_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const ROW_OVERHEAD: u64 = 108;
const MERGE_CHUNK: usize = 4096;
const MAX_MERGE_CHUNKS: usize = (MAX_OVERLAY_ROWS as usize).div_ceil(MERGE_CHUNK) + 1;
const TOMBSTONE: [u8; 14] = [0xff; 14];
const DELTA_MAGIC: [u8; 4] = *b"NST1";
const DELTA_HEADER_LEN: usize = 4 + 1 + 1 + 1 + 1 + 68 + 68;

struct Delta {
    final_chunk: bool,
    fork: sc::Tip,
    target: sc::Tip,
    disc: Vec<i64>,
    conn: Vec<(i64, u32)>,
}

struct StageRow {
    job: u64,
    cursor: u32,
    base: sc::Tip,
    generation: u64,
    target: btc::Hash,
    plan: btc::Hash,
    delta: Delta,
}

struct BlockMeta {
    admission: i64,
    undo_len: usize,
}

enum Frontier {
    Disconnecting {
        next_hash: btc::Hash,
        next_height: u32,
    },
    AtFork {
        old_child: Option<btc::Hash>,
    },
    Connecting {
        prev: sc::Tip,
    },
}

pub(crate) fn stage(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    req: sc::Request,
    b: &sc::staging::Batch,
) -> Result<()> {
    stage_bounded(db, segs, m, req, b, MAX_OVERLAY_ROWS, MAX_OVERLAY_BYTES)
}

fn stage_bounded(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    req: sc::Request,
    b: &sc::staging::Batch,
    max_rows: u64,
    max_bytes: u64,
) -> Result<()> {
    require(
        !db.is_autocommit()
            && m.network == Some(b.network)
            && m.generation >= 1
            && m.namespace == 1,
    )?;
    if req.kind != sc::Kind::Stage {
        return Err(sc::Fault::Conflict.into());
    }
    if req.generation != m.generation || req.base != m.tip {
        return Err(sc::Fault::Stale.into());
    }
    require(b.job > 1 && b.job != m.namespace)?;
    if b.cursor > MAX_CURSOR {
        return Err(sc::Fault::Unavailable.into());
    }
    let expected_seq = b
        .job
        .checked_add(u64::from(b.cursor))
        .ok_or(sc::Fault::Overflow)?;
    if req.sequence != expected_seq {
        return Err(sc::Fault::Conflict.into());
    }
    let count = b
        .disconnect
        .len()
        .checked_add(b.connect.len())
        .ok_or(sc::Fault::Overflow)?;
    require((1..=MAX_BATCH).contains(&count))?;

    let genesis = btc::genesis_hash(b.network);
    require(
        b.target.height >= 1
            && i32::try_from(b.target.height).is_ok()
            && b.target.hash != genesis
            && b.target.hash != m.tip.hash
            && work_gt(b.target.work, m.tip.work),
    )?;

    crate::fork::check_retained(db, b.fork, b.target)?;
    check_active_top_and_fork(db, m, b.fork, genesis)?;

    let rows = load_stage_rows(db)?;
    let expected_rows = usize::try_from(b.cursor).map_err(|_| sc::Fault::Corrupt)?;
    if rows.is_empty() {
        if expected_rows != 0 {
            return Err(sc::Fault::Conflict.into());
        }
        require(!has_foreign_coins(db, m.namespace, None)?)?;
    } else {
        for r in &rows {
            if r.generation != m.generation || r.base != m.tip {
                return Err(sc::Fault::Stale.into());
            }
        }
        if expected_rows == 0 || rows.len() != expected_rows {
            return Err(sc::Fault::Conflict.into());
        }
        for (idx, r) in rows.iter().enumerate() {
            let want_cur = u32::try_from(idx).map_err(|_| sc::Fault::Corrupt)?;
            if r.job != b.job
                || r.cursor != want_cur
                || r.plan != b.plan
                || r.target != b.target.hash
                || r.delta.fork != b.fork
                || r.delta.target != b.target
                || r.delta.final_chunk
            {
                return Err(sc::Fault::Conflict.into());
            }
        }
        require(!has_foreign_coins(db, m.namespace, Some(b.job))?)?;
    }

    let frontier = match rows.last() {
        None => {
            if b.fork == m.tip {
                Frontier::AtFork { old_child: None }
            } else {
                require(b.fork.height < m.tip.height)?;
                Frontier::Disconnecting {
                    next_hash: m.tip.hash,
                    next_height: m.tip.height,
                }
            }
        }
        Some(prev_row) => {
            if let Some(&(last_adm, _)) = prev_row.delta.conn.last() {
                let (_, _, last_tip) = block_by_admission(db, last_adm)?;
                Frontier::Connecting { prev: last_tip }
            } else {
                let &last_adm = prev_row.delta.disc.last().ok_or(sc::Fault::Corrupt)?;
                let (last_hash, last_parent, last_tip) = block_by_admission(db, last_adm)?;
                let mut act_q = db.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
                require(active_hash(&mut act_q, last_tip.height)? == last_hash)?;
                if last_parent == b.fork.hash {
                    let expected_h = b.fork.height.checked_add(1).ok_or(sc::Fault::Overflow)?;
                    require(last_tip.height == expected_h)?;
                    Frontier::AtFork {
                        old_child: Some(last_hash),
                    }
                } else {
                    let next_height = last_tip.height.checked_sub(1).ok_or(sc::Fault::Corrupt)?;
                    require(
                        next_height > b.fork.height
                            && active_hash(&mut act_q, next_height)? == last_parent,
                    )?;
                    Frontier::Disconnecting {
                        next_hash: last_parent,
                        next_height,
                    }
                }
            }
        }
    };

    let mut disc_meta = Vec::with_capacity(b.disconnect.len());
    let mut conn_meta = Vec::with_capacity(b.connect.len());
    {
        let mut act_q = db.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
        let mut blk_q = db.prepare_cached(
            "SELECT admission, parent, tip, rebuilt, undo_len, pruned \
             FROM blocks WHERE hash = ?1",
        )?;
        let mut blk_tip_q = db.prepare_cached("SELECT tip FROM blocks WHERE hash = ?1")?;
        let mut undo_budget = 0u64;
        let max_batch_undo = u64::try_from(MAX_UNDO_BYTES).map_err(|_| sc::Fault::Corrupt)?;

        let (mut connect_prev, mut old_fork_child, reached_fork) = match frontier {
            Frontier::Disconnecting {
                next_hash,
                next_height,
            } => {
                require(!b.disconnect.is_empty())?;
                let first = b.disconnect[0];
                require(first.hash == next_hash && first.height == next_height)?;
                if rows.is_empty() {
                    require(first == m.tip)?;
                }
                let mut last_parent_hash = None;
                for (i, &tip) in b.disconnect.iter().enumerate() {
                    require(active_hash(&mut act_q, tip.height)? == tip.hash)?;
                    let parent_hash = if let Some(&next) = b.disconnect.get(i + 1) {
                        link_ok(tip, next, genesis)?;
                        next.hash
                    } else {
                        let ph = tip.height.checked_sub(1).ok_or(sc::Fault::Corrupt)?;
                        require(ph >= b.fork.height)?;
                        let p_hash = active_hash(&mut act_q, ph)?;
                        let p_tip = if ph == b.fork.height {
                            require(p_hash == b.fork.hash)?;
                            b.fork
                        } else {
                            let raw_tip: Vec<u8> = blk_tip_q
                                .query_row([p_hash.as_slice()], |r| r.get(0))
                                .optional()?
                                .ok_or(sc::Fault::Corrupt)?;
                            let parsed = codec::parse_tip(&raw_tip)?;
                            require(parsed.hash == p_hash && parsed.height == ph)?;
                            parsed
                        };
                        link_ok(tip, p_tip, genesis)?;
                        last_parent_hash = Some(p_hash);
                        p_hash
                    };
                    disc_meta.push(check_block(
                        &mut blk_q,
                        tip,
                        &parent_hash,
                        true,
                        &mut undo_budget,
                        max_batch_undo,
                    )?);
                }
                let last_disc = *b.disconnect.last().ok_or(sc::Fault::Corrupt)?;
                let last_parent = last_parent_hash.ok_or(sc::Fault::Corrupt)?;
                let at_fork = last_parent == b.fork.hash
                    && last_disc.height
                        == b.fork.height.checked_add(1).ok_or(sc::Fault::Overflow)?;
                if at_fork {
                    (b.fork, Some(last_disc.hash), true)
                } else {
                    require(b.connect.is_empty() && !b.final_chunk)?;
                    (b.fork, None, false)
                }
            }
            Frontier::AtFork { old_child } => {
                require(b.disconnect.is_empty() && !b.connect.is_empty())?;
                (b.fork, old_child, true)
            }
            Frontier::Connecting { prev } => {
                require(b.disconnect.is_empty() && !b.connect.is_empty())?;
                (prev, None, true)
            }
        };

        for &(tip, _) in &b.connect {
            link_ok(tip, connect_prev, genesis)?;
            if let Some(old) = old_fork_child.take() {
                require(tip.hash != old)?;
            }
            conn_meta.push(check_block(
                &mut blk_q,
                tip,
                &connect_prev.hash,
                true,
                &mut undo_budget,
                max_batch_undo,
            )?);
            connect_prev = tip;
        }

        if b.final_chunk {
            require(reached_fork)?;
            link_ok(b.target, connect_prev, genesis)?;
            if let Some(old) = old_fork_child {
                require(b.target.hash != old)?;
            }
        } else if reached_fork {
            let min_target_h = connect_prev
                .height
                .checked_add(2)
                .ok_or(sc::Fault::Overflow)?;
            require(b.target.height >= min_target_h && work_gt(b.target.work, connect_prev.work))?;
        } else {
            require(b.target.height > b.fork.height)?;
        }
    }

    let (mut overlay_rows, mut overlay_val_bytes) = load_overlay_usage(db, b.job)?;
    for (tip, meta) in b.disconnect.iter().zip(&disc_meta) {
        let mut ch = load_changes(db, segs, &tip.hash, meta.undo_len)?;
        ch.reverse();
        for c in &mut ch {
            std::mem::swap(&mut c.before, &mut c.after);
        }
        apply_overlay_changes(
            db,
            b.job,
            m.namespace,
            &ch,
            &mut overlay_rows,
            &mut overlay_val_bytes,
        )?;
        check_overlay_totals(overlay_rows, overlay_val_bytes, max_rows, max_bytes)?;
    }
    for ((tip, _), meta) in b.connect.iter().zip(&conn_meta) {
        let ch = load_changes(db, segs, &tip.hash, meta.undo_len)?;
        apply_overlay_changes(
            db,
            b.job,
            m.namespace,
            &ch,
            &mut overlay_rows,
            &mut overlay_val_bytes,
        )?;
        check_overlay_totals(overlay_rows, overlay_val_bytes, max_rows, max_bytes)?;
    }

    let delta = Delta {
        final_chunk: b.final_chunk,
        fork: b.fork,
        target: b.target,
        disc: disc_meta.iter().map(|entry| entry.admission).collect(),
        conn: b
            .connect
            .iter()
            .zip(&conn_meta)
            .map(|((_, mtp), entry)| (entry.admission, *mtp))
            .collect(),
    };
    let raw_delta = encode_delta(&delta)?;
    let raw_base = codec::tip(&m.tip);
    require(raw_base.len() == 68 && codec::parse_tip(&raw_base)? == m.tip)?;
    let inserted = db
        .prepare_cached(
            "INSERT INTO staging (job, cursor, base, generation, target, hash, delta) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            b.job.to_be_bytes().as_slice(),
            i64::from(b.cursor),
            raw_base.as_slice(),
            m.generation.to_be_bytes().as_slice(),
            b.target.hash.as_slice(),
            b.plan.as_slice(),
            raw_delta.as_slice(),
        ])?;
    require(inserted == 1)
}

pub(crate) fn merge(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    block: &sc::append::Append,
) -> Result<()> {
    require(
        !db.is_autocommit()
            && m.network == Some(block.network)
            && m.generation >= 1
            && m.namespace == 1,
    )?;
    if req.kind != sc::Kind::Apply {
        return Err(sc::Fault::Conflict.into());
    }
    if req.generation != m.generation || req.base != m.tip {
        return Err(sc::Fault::Stale.into());
    }
    require(work_gt(block.tip.work, m.tip.work))?;
    require((MIN_RAW_LEN..=MAX_RAW_LEN).contains(&block.raw.len()))?;
    let seal = block.staged.as_ref().ok_or(sc::Fault::Corrupt)?;
    let branch = block.branch.as_ref().ok_or(sc::Fault::Corrupt)?;
    require(seal.job > 1 && seal.job != m.namespace && seal.batches >= 1)?;
    if seal.batches > MAX_BATCHES {
        return Err(sc::Fault::Unavailable.into());
    }
    let expected_seq = seal
        .job
        .checked_add(u64::from(seal.batches))
        .ok_or(sc::Fault::Overflow)?;
    if req.sequence != expected_seq {
        return Err(sc::Fault::Conflict.into());
    }
    let dup: Option<i64> = db
        .prepare_cached("SELECT 1 FROM blocks WHERE hash = ?1")?
        .query_row([block.tip.hash.as_slice()], |r| r.get(0))
        .optional()?;
    require(dup.is_none())?;

    let genesis = btc::genesis_hash(block.network);
    check_active_top_and_fork(db, m, branch.fork, genesis)?;

    let rows = load_stage_rows(db)?;
    for r in &rows {
        if r.generation != m.generation || r.base != m.tip {
            return Err(sc::Fault::Stale.into());
        }
    }
    let want_batches = usize::try_from(seal.batches).map_err(|_| sc::Fault::Corrupt)?;
    if rows.len() != want_batches {
        return Err(sc::Fault::Conflict.into());
    }
    require(!has_foreign_coins(db, m.namespace, Some(seal.job))?)?;

    let mut staged_disc = Vec::new();
    let mut staged_conn = Vec::new();
    for (idx, r) in rows.iter().enumerate() {
        let want_cur = u32::try_from(idx).map_err(|_| sc::Fault::Corrupt)?;
        let is_last = idx + 1 == want_batches;
        if r.job != seal.job
            || r.cursor != want_cur
            || r.plan != seal.plan
            || r.target != block.tip.hash
            || r.delta.fork != branch.fork
            || r.delta.target != block.tip
            || r.delta.final_chunk != is_last
        {
            return Err(sc::Fault::Conflict.into());
        }
        require(staged_conn.is_empty() || r.delta.disc.is_empty())?;
        staged_disc.extend_from_slice(&r.delta.disc);
        staged_conn.extend_from_slice(&r.delta.conn);
    }

    require(
        staged_disc.len() == branch.disconnect.len()
            && staged_conn.len() == branch.connect.len()
            && (!staged_disc.is_empty() || !staged_conn.is_empty()),
    )?;
    let disc_len = u32::try_from(branch.disconnect.len()).map_err(|_| sc::Fault::Corrupt)?;
    require(branch.fork.height.checked_add(disc_len) == Some(m.tip.height))?;

    {
        let mut act_q = db.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
        let mut blk_q = db.prepare_cached(
            "SELECT admission, parent, tip, rebuilt, undo_len, pruned \
             FROM blocks WHERE hash = ?1",
        )?;
        let mut budget = 0u64;

        for (i, (&tip, &adm)) in branch.disconnect.iter().zip(&staged_disc).enumerate() {
            let parent = branch.disconnect.get(i + 1).copied().unwrap_or(branch.fork);
            require(i > 0 || tip == m.tip)?;
            link_ok(tip, parent, genesis)?;
            require(active_hash(&mut act_q, tip.height)? == tip.hash)?;
            let meta = check_block(&mut blk_q, tip, &parent.hash, true, &mut budget, u64::MAX)?;
            require(meta.admission == adm)?;
        }

        let mut prev = branch.fork;
        for (&(tip, mtp), &(adm, staged_mtp)) in branch.connect.iter().zip(&staged_conn) {
            require(mtp == staged_mtp)?;
            link_ok(tip, prev, genesis)?;
            let meta = check_block(&mut blk_q, tip, &prev.hash, true, &mut budget, u64::MAX)?;
            require(meta.admission == adm)?;
            prev = tip;
        }

        link_ok(block.tip, prev, genesis)?;
        require(
            block.tip.hash != m.tip.hash && block.raw.get(4..36) == Some(prev.hash.as_slice()),
        )?;
        if let Some(old_child) = branch.disconnect.last() {
            let first_new = branch
                .connect
                .first()
                .map_or(block.tip.hash, |(t, _)| t.hash);
            require(first_new != old_child.hash)?;
        }
    }

    let mut del_a = db.prepare_cached("DELETE FROM active WHERE height = ?1 AND hash = ?2")?;
    for tip in &branch.disconnect {
        require(del_a.execute(params![i64::from(tip.height), tip.hash.as_slice()])? == 1)?;
    }
    let mut ins_a =
        db.prepare_cached("INSERT INTO active (height, hash, mtp) VALUES (?1, ?2, ?3)")?;
    for &(tip, mtp) in &branch.connect {
        require(
            ins_a.execute(params![
                i64::from(tip.height),
                tip.hash.as_slice(),
                i64::from(mtp)
            ])? == 1,
        )?;
    }

    merge_overlay_coins(db, seal.job, m.namespace)?;

    let cleared = db
        .prepare_cached("DELETE FROM staging WHERE job = ?1")?
        .execute([seal.job.to_be_bytes().as_slice()])?;
    require(cleared == want_batches)?;
    require(!has_foreign_coins(db, m.namespace, None)?)?;

    append::write_changes(db, m.namespace, &block.changes)?;
    require(
        ins_a.execute(params![
            i64::from(block.tip.height),
            block.tip.hash.as_slice(),
            i64::from(block.mtp)
        ])? == 1,
    )
}

pub(crate) fn discard(db: &Connection, m: Meta) -> Result<()> {
    require(!db.is_autocommit() && m.network.is_some() && m.generation >= 1 && m.namespace == 1)?;
    let rows = load_stage_rows(db)?;
    if rows.is_empty() {
        require(!has_foreign_coins(db, m.namespace, None)?)?;
        return Ok(());
    }
    let first = &rows[0];
    require(
        first.job > 1
            && first.job != m.namespace
            && first.generation >= 1
            && first.generation <= m.generation,
    )?;
    for (idx, r) in rows.iter().enumerate() {
        let want_cur = u32::try_from(idx).map_err(|_| sc::Fault::Corrupt)?;
        let is_last = idx + 1 == rows.len();
        require(
            r.job == first.job
                && r.cursor == want_cur
                && r.base == first.base
                && r.generation == first.generation
                && r.target == first.target
                && r.plan == first.plan
                && r.delta.fork == first.delta.fork
                && r.delta.target == first.delta.target
                && (!r.delta.final_chunk || is_last),
        )?;
    }
    require(!has_foreign_coins(db, m.namespace, Some(first.job))?)?;
    let ns = first.job.to_be_bytes();
    db.prepare_cached("DELETE FROM coins WHERE namespace = ?1")?
        .execute([ns.as_slice()])?;
    let cleared = db
        .prepare_cached("DELETE FROM staging WHERE job = ?1")?
        .execute([ns.as_slice()])?;
    require(cleared == rows.len())?;
    require(!has_foreign_coins(db, m.namespace, None)?)
}

fn check_active_top_and_fork(
    db: &Connection,
    m: Meta,
    fork: sc::Tip,
    genesis: btc::Hash,
) -> Result<()> {
    let (top_h, top_hash): (i64, Vec<u8>) = db
        .prepare_cached("SELECT height, hash FROM active ORDER BY height DESC LIMIT 1")?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    require(top_h == i64::from(m.tip.height) && top_hash.as_slice() == m.tip.hash.as_slice())?;

    let mut act_q = db.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
    require(active_hash(&mut act_q, fork.height)? == fork.hash)?;
    if fork.height == 0 {
        require(fork.hash == genesis && fork.work != [0; 4])?;
        if m.tip.height == 0 {
            require(fork == m.tip)?;
        }
    } else {
        let prev = active_hash(&mut act_q, fork.height - 1)?;
        let mut blk_q = db.prepare_cached(
            "SELECT admission, parent, tip, rebuilt, undo_len, pruned \
             FROM blocks WHERE hash = ?1",
        )?;
        let mut budget = 0u64;
        check_block(&mut blk_q, fork, &prev, false, &mut budget, u64::MAX)?;
    }
    Ok(())
}

fn apply_overlay_changes(
    db: &Connection,
    stage_ns: u64,
    active_ns: u64,
    changes: &[btc::Change],
    overlay_rows: &mut u64,
    overlay_val_bytes: &mut u64,
) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let sns = stage_ns.to_be_bytes();
    let ans = active_ns.to_be_bytes();
    let mut get_coin = db.prepare_cached("SELECT v FROM coins WHERE namespace = ?1 AND k = ?2")?;
    let mut put_stage =
        db.prepare_cached("INSERT OR REPLACE INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)")?;
    let mut del_stage = db.prepare_cached("DELETE FROM coins WHERE namespace = ?1 AND k = ?2")?;

    for ch in changes {
        let k = codec::key(&ch.key);
        require(k.len() == 36 && codec::parse_key(&k)? == ch.key)?;
        let staged: Option<Vec<u8>> = get_coin
            .query_row(params![sns.as_slice(), k.as_slice()], |r| r.get(0))
            .optional()?;
        let active: Option<Vec<u8>> = get_coin
            .query_row(params![ans.as_slice(), k.as_slice()], |r| r.get(0))
            .optional()?;
        if active.as_deref() == Some(TOMBSTONE.as_slice()) {
            return Err(sc::Fault::Corrupt.into());
        }
        let effective = match staged.as_deref() {
            Some(v) if v == TOMBSTONE.as_slice() => None,
            Some(v) => Some(v),
            None => active.as_deref(),
        };

        let mut replace_staged = |new_len: Option<usize>| -> Result<()> {
            if let Some(old) = staged.as_ref() {
                *overlay_rows = overlay_rows.checked_sub(1).ok_or(sc::Fault::Corrupt)?;
                *overlay_val_bytes = overlay_val_bytes
                    .checked_sub(u64::try_from(old.len()).map_err(|_| sc::Fault::Corrupt)?)
                    .ok_or(sc::Fault::Corrupt)?;
            }
            if let Some(n) = new_len {
                *overlay_rows = overlay_rows.checked_add(1).ok_or(sc::Fault::Unavailable)?;
                *overlay_val_bytes = overlay_val_bytes
                    .checked_add(u64::try_from(n).map_err(|_| sc::Fault::Unavailable)?)
                    .ok_or(sc::Fault::Unavailable)?;
            }
            Ok(())
        };

        match (&ch.before, &ch.after) {
            (Some(before), None) => {
                let want = encode_coin(before)?;
                require(effective == Some(want.as_slice()))?;
                if active.is_some() {
                    require(
                        put_stage.execute(params![
                            sns.as_slice(),
                            k.as_slice(),
                            TOMBSTONE.as_slice()
                        ])? == 1,
                    )?;
                    replace_staged(Some(TOMBSTONE.len()))?;
                } else {
                    require(del_stage.execute(params![sns.as_slice(), k.as_slice()])? == 1)?;
                    replace_staged(None)?;
                }
            }
            (None, Some(after)) => {
                require(effective.is_none())?;
                let raw = encode_coin(after)?;
                if active.as_deref() == Some(raw.as_slice()) {
                    require(del_stage.execute(params![sns.as_slice(), k.as_slice()])? == 1)?;
                    replace_staged(None)?;
                } else {
                    require(
                        put_stage.execute(params![sns.as_slice(), k.as_slice(), raw.as_slice()])?
                            == 1,
                    )?;
                    replace_staged(Some(raw.len()))?;
                }
            }
            _ => return Err(sc::Fault::Corrupt.into()),
        }
    }
    Ok(())
}

fn load_overlay_usage(db: &Connection, stage_ns: u64) -> Result<(u64, u64)> {
    let ns = stage_ns.to_be_bytes();
    let (rows, val_bytes): (i64, i64) = db
        .prepare_cached(
            "SELECT count(*), coalesce(sum(length(v)), 0) FROM coins WHERE namespace = ?1",
        )?
        .query_row([ns.as_slice()], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let rows = u64::try_from(rows).map_err(|_| sc::Fault::Corrupt)?;
    let val_bytes = u64::try_from(val_bytes).map_err(|_| sc::Fault::Corrupt)?;
    Ok((rows, val_bytes))
}

fn check_overlay_totals(rows: u64, val_bytes: u64, max_rows: u64, max_bytes: u64) -> Result<()> {
    let overhead = rows
        .checked_mul(ROW_OVERHEAD)
        .ok_or(sc::Fault::Unavailable)?;
    let total = overhead
        .checked_add(val_bytes)
        .ok_or(sc::Fault::Unavailable)?;
    if rows > max_rows || total > max_bytes {
        return Err(sc::Fault::Unavailable.into());
    }
    Ok(())
}

fn merge_overlay_coins(db: &Connection, stage_ns: u64, active_ns: u64) -> Result<()> {
    let sns = stage_ns.to_be_bytes();
    let ans = active_ns.to_be_bytes();
    let chunk_limit = i64::try_from(MERGE_CHUNK).map_err(|_| sc::Fault::Corrupt)?;
    let mut merged = 0u64;

    for _ in 0..MAX_MERGE_CHUNKS {
        let mut batch: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        {
            let mut sel = db.prepare_cached(
                "SELECT k, v FROM coins WHERE namespace = ?1 ORDER BY k LIMIT ?2",
            )?;
            let mut rows = sel.query(params![sns.as_slice(), chunk_limit])?;
            while let Some(row) = rows.next()? {
                batch.push((row.get(0)?, row.get(1)?));
            }
        }
        if batch.is_empty() {
            return Ok(());
        }
        let mut del_active =
            db.prepare_cached("DELETE FROM coins WHERE namespace = ?1 AND k = ?2")?;
        let mut put_active = db
            .prepare_cached("INSERT OR REPLACE INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)")?;
        let mut del_stage =
            db.prepare_cached("DELETE FROM coins WHERE namespace = ?1 AND k = ?2")?;

        for (k, v) in batch {
            merged = merged
                .checked_add(1)
                .filter(|&n| n <= MAX_OVERLAY_ROWS)
                .ok_or(sc::Fault::Corrupt)?;
            require(k.len() == 36)?;
            let _ = codec::parse_key(&k)?;
            if v.as_slice() == TOMBSTONE.as_slice() {
                require(del_active.execute(params![ans.as_slice(), k.as_slice()])? == 1)?;
            } else {
                let _ = utxo::parse_coin(&v)?;
                require(
                    put_active.execute(params![ans.as_slice(), k.as_slice(), v.as_slice()])? == 1,
                )?;
            }
            require(del_stage.execute(params![sns.as_slice(), k.as_slice()])? == 1)?;
        }
    }

    Err(sc::Fault::Corrupt.into())
}

fn load_stage_rows(db: &Connection) -> Result<Vec<StageRow>> {
    let limit = usize::try_from(MAX_BATCHES).map_err(|_| sc::Fault::Corrupt)?;
    let mut stmt = db.prepare_cached(
        "SELECT job, cursor, base, generation, target, hash, delta \
         FROM staging ORDER BY job, cursor",
    )?;
    let mut q = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = q.next()? {
        require(out.len() < limit)?;
        let job_b: Vec<u8> = row.get(0)?;
        let cur_i: i64 = row.get(1)?;
        let base_b: Vec<u8> = row.get(2)?;
        let gen_b: Vec<u8> = row.get(3)?;
        let target_b: Vec<u8> = row.get(4)?;
        let hash_b: Vec<u8> = row.get(5)?;
        let delta_b: Vec<u8> = row.get(6)?;

        let job = codec::num(&job_b)?;
        let cursor = u32::try_from(cur_i).map_err(|_| sc::Fault::Corrupt)?;
        require(cursor <= MAX_CURSOR)?;
        let base = codec::parse_tip(&base_b)?;
        let generation = codec::num(&gen_b)?;
        let target: btc::Hash = target_b.try_into().map_err(|_| sc::Fault::Corrupt)?;
        let plan: btc::Hash = hash_b.try_into().map_err(|_| sc::Fault::Corrupt)?;
        let delta = decode_delta(&delta_b)?;
        require(delta.target.hash == target)?;
        out.push(StageRow {
            job,
            cursor,
            base,
            generation,
            target,
            plan,
            delta,
        });
    }
    Ok(out)
}

fn has_foreign_coins(db: &Connection, active_ns: u64, stage_ns: Option<u64>) -> Result<bool> {
    // Indexed range probes avoid scanning the active UTXO namespace.
    let found: i64 = match stage_ns {
        None => {
            let ans = active_ns.to_be_bytes();
            db.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM coins WHERE namespace < ?1) \
                 OR EXISTS(SELECT 1 FROM coins WHERE namespace > ?1)",
            )?
            .query_row([ans.as_slice()], |r| r.get(0))?
        }
        Some(sns) => {
            let (lo, hi) = if active_ns <= sns {
                (active_ns.to_be_bytes(), sns.to_be_bytes())
            } else {
                (sns.to_be_bytes(), active_ns.to_be_bytes())
            };
            db.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM coins WHERE namespace < ?1) \
                 OR EXISTS(SELECT 1 FROM coins WHERE namespace > ?1 AND namespace < ?2) \
                 OR EXISTS(SELECT 1 FROM coins WHERE namespace > ?2)",
            )?
            .query_row(params![lo.as_slice(), hi.as_slice()], |r| r.get(0))?
        }
    };
    Ok(found != 0)
}

fn encode_delta(d: &Delta) -> Result<Vec<u8>> {
    let count = d
        .disc
        .len()
        .checked_add(d.conn.len())
        .ok_or(sc::Fault::Overflow)?;
    require((1..=MAX_BATCH).contains(&count))?;
    let disc_len = u8::try_from(d.disc.len()).map_err(|_| sc::Fault::Corrupt)?;
    let conn_len = u8::try_from(d.conn.len()).map_err(|_| sc::Fault::Corrupt)?;
    let fork_b = codec::tip(&d.fork);
    let target_b = codec::tip(&d.target);
    require(
        fork_b.len() == 68
            && codec::parse_tip(&fork_b)? == d.fork
            && target_b.len() == 68
            && codec::parse_tip(&target_b)? == d.target,
    )?;
    let total_len = DELTA_HEADER_LEN
        .checked_add(d.disc.len().checked_mul(8).ok_or(sc::Fault::Overflow)?)
        .and_then(|n| n.checked_add(d.conn.len().checked_mul(12)?))
        .ok_or(sc::Fault::Overflow)?;
    require((52..=460).contains(&total_len))?;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&DELTA_MAGIC);
    out.push(u8::from(d.final_chunk));
    out.push(disc_len);
    out.push(conn_len);
    out.push(0);
    out.extend_from_slice(&fork_b);
    out.extend_from_slice(&target_b);
    for &adm in &d.disc {
        require(adm >= 1)?;
        let raw = u64::try_from(adm).map_err(|_| sc::Fault::Corrupt)?;
        out.extend_from_slice(&raw.to_be_bytes());
    }
    for &(adm, mtp) in &d.conn {
        require(adm >= 1)?;
        let raw = u64::try_from(adm).map_err(|_| sc::Fault::Corrupt)?;
        out.extend_from_slice(&raw.to_be_bytes());
        out.extend_from_slice(&mtp.to_be_bytes());
    }
    require(out.len() == total_len)?;
    Ok(out)
}

fn decode_delta(bytes: &[u8]) -> Result<Delta> {
    require((DELTA_HEADER_LEN..=460).contains(&bytes.len()))?;
    let mut cur = bytes;
    let magic = take::<4>(&mut cur)?;
    require(magic == DELTA_MAGIC)?;
    let flags = take::<1>(&mut cur)?[0];
    require(flags <= 1)?;
    let final_chunk = flags == 1;
    let disc_len = usize::from(take::<1>(&mut cur)?[0]);
    let conn_len = usize::from(take::<1>(&mut cur)?[0]);
    let reserved = take::<1>(&mut cur)?[0];
    require(reserved == 0)?;
    let count = disc_len.checked_add(conn_len).ok_or(sc::Fault::Corrupt)?;
    require((1..=MAX_BATCH).contains(&count))?;

    let fork_b = take::<68>(&mut cur)?;
    let target_b = take::<68>(&mut cur)?;
    let fork = codec::parse_tip(&fork_b)?;
    let target = codec::parse_tip(&target_b)?;

    let body_len = disc_len
        .checked_mul(8)
        .and_then(|n| n.checked_add(conn_len.checked_mul(12)?))
        .ok_or(sc::Fault::Corrupt)?;
    require(cur.len() == body_len)?;

    let mut disc = Vec::with_capacity(disc_len);
    for _ in 0..disc_len {
        let adm = i64::try_from(u64::from_be_bytes(take::<8>(&mut cur)?))
            .map_err(|_| sc::Fault::Corrupt)?;
        require(adm >= 1)?;
        disc.push(adm);
    }
    let mut conn = Vec::with_capacity(conn_len);
    for _ in 0..conn_len {
        let adm = i64::try_from(u64::from_be_bytes(take::<8>(&mut cur)?))
            .map_err(|_| sc::Fault::Corrupt)?;
        require(adm >= 1)?;
        let mtp = u32::from_be_bytes(take::<4>(&mut cur)?);
        conn.push((adm, mtp));
    }
    require(cur.is_empty())?;
    Ok(Delta {
        final_chunk,
        fork,
        target,
        disc,
        conn,
    })
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = bytes.split_first_chunk::<N>().ok_or(sc::Fault::Corrupt)?;
    *bytes = rest;
    Ok(*head)
}

fn active_hash(q: &mut CachedStatement<'_>, height: u32) -> Result<btc::Hash> {
    let raw: Vec<u8> = q
        .query_row([i64::from(height)], |r| r.get(0))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    raw.try_into().map_err(|_| sc::Fault::Corrupt.into())
}

fn block_by_admission(db: &Connection, adm: i64) -> Result<(btc::Hash, btc::Hash, sc::Tip)> {
    require(adm >= 1)?;
    let (h, p, t): (Vec<u8>, Vec<u8>, Vec<u8>) = db
        .prepare_cached("SELECT hash, parent, tip FROM blocks WHERE admission = ?1")?
        .query_row([adm], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    let hash: btc::Hash = h.try_into().map_err(|_| sc::Fault::Corrupt)?;
    let parent: btc::Hash = p.try_into().map_err(|_| sc::Fault::Corrupt)?;
    let tip = codec::parse_tip(&t)?;
    require(tip.hash == hash)?;
    Ok((hash, parent, tip))
}

fn check_block(
    q: &mut CachedStatement<'_>,
    tip: sc::Tip,
    parent: &[u8],
    need_undo: bool,
    undo_budget: &mut u64,
    max_undo_budget: u64,
) -> Result<BlockMeta> {
    let (adm, p, t, rb, n, pruned): (i64, Vec<u8>, Vec<u8>, i64, i64, bool) = q
        .query_row([tip.hash.as_slice()], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    let undo_len = usize::try_from(n).map_err(|_| sc::Fault::Corrupt)?;
    require(adm >= 1 && p.as_slice() == parent && codec::parse_tip(&t)? == tip)?;
    if need_undo {
        if pruned || rb != 0 || !(4..=MAX_UNDO_BYTES).contains(&undo_len) {
            return Err(sc::Fault::Unavailable.into());
        }
        let add = u64::try_from(undo_len).map_err(|_| sc::Fault::Unavailable)?;
        *undo_budget = undo_budget
            .checked_add(add)
            .filter(|&sum| sum <= max_undo_budget)
            .ok_or(sc::Fault::Unavailable)?;
    }
    Ok(BlockMeta {
        admission: adm,
        undo_len,
    })
}

fn load_changes(
    db: &Connection,
    segs: &SegmentStore,
    hash: &btc::Hash,
    expected: usize,
) -> Result<Vec<btc::Change>> {
    let raw = segments::read_block_undo(db, segs, hash)?;
    require(raw.len() == expected)?;
    utxo::parse_changes(&raw)
}

fn encode_coin(c: &btc::Coin) -> Result<Vec<u8>> {
    let raw = utxo::coin(c);
    require(!raw.is_empty() && utxo::parse_coin(&raw)? == *c)?;
    Ok(raw)
}

fn link_ok(child: sc::Tip, parent: sc::Tip, genesis: btc::Hash) -> Result<()> {
    let h = parent.height.checked_add(1).ok_or(sc::Fault::Overflow)?;
    require(
        i32::try_from(h).is_ok()
            && child.height == h
            && child.hash != parent.hash
            && child.hash != genesis
            && work_gt(child.work, parent.work),
    )
}

fn work_gt(a: sc::Work, b: sc::Work) -> bool {
    a.into_iter().rev().gt(b.into_iter().rev())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;

    const NET: btc::flags::Network = btc::flags::Network::Regtest;

    fn genesis_tip() -> sc::Tip {
        sc::Tip {
            hash: btc::genesis_hash(NET),
            height: 0,
            work: [2, 0, 0, 0],
        }
    }

    fn tip(id: u8, height: u32, work: u64) -> sc::Tip {
        sc::Tip {
            hash: [id; 32],
            height,
            work: [work, 0, 0, 0],
        }
    }

    fn key(id: u8) -> btc::OutPoint {
        btc::OutPoint {
            txid: [id; 32],
            vout: 0,
        }
    }

    fn coin(height: u32, script_byte: u8) -> btc::Coin {
        btc::Coin {
            sats: 50,
            height,
            coinbase: true,
            script: vec![script_byte],
        }
    }

    fn put(k: btc::OutPoint, c: btc::Coin) -> btc::Change {
        btc::Change {
            key: k,
            before: None,
            after: Some(c),
        }
    }

    fn spend(k: btc::OutPoint, c: btc::Coin) -> btc::Change {
        btc::Change {
            key: k,
            before: Some(c),
            after: None,
        }
    }

    fn raw_with_parent(parent: btc::Hash) -> Vec<u8> {
        let mut raw = vec![0; MIN_RAW_LEN];
        raw[4..36].copy_from_slice(&parent);
        raw
    }

    fn req(m: Meta, seq: u64, kind: sc::Kind) -> sc::Request {
        sc::Request {
            generation: m.generation,
            base: m.tip,
            sequence: seq,
            digest: [0x55; 32],
            kind,
        }
    }

    fn open_db() -> (Connection, SegmentStore, Meta) {
        let segs = SegmentStore::temp();
        let mut db = Connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        crate::schema::initialize(&tx, genesis_tip(), Some(NET), 1).unwrap();
        let m = crate::schema::meta(&tx).unwrap();
        tx.commit().unwrap();
        (db, segs, m)
    }

    fn add_active(
        db: &mut Connection,
        segs: &SegmentStore,
        m: &mut Meta,
        tip: sc::Tip,
        mtp: u32,
        ch: Vec<btc::Change>,
    ) {
        let tx = db.transaction().unwrap();
        let blk = sc::append::Append {
            network: NET,
            tip,
            raw: raw_with_parent(m.tip.hash),
            changes: ch,
            overwrite: false,
            mtp,
            branch: None,
            staged: None,
            lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
        };
        (m.generation, m.tip) = append::publish(&tx, segs, *m, &blk).unwrap();
        m.coins_height = m.tip.height;
        m.coins_hash = m.tip.hash;
        tx.commit().unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_catalog_block(
        db: &mut Connection,
        segs: &SegmentStore,
        admission: i64,
        parent: btc::Hash,
        tip: sc::Tip,
        changes: &[btc::Change],
        overwrite: bool,
        rebuilt: bool,
    ) {
        let raw = raw_with_parent(parent);
        let header: [u8; 80] = raw[..80].try_into().unwrap();
        let undo = utxo::changes(changes);
        let tx = db.transaction().unwrap();
        segments::insert_native_block(
            &tx,
            segs,
            &segments::NativeBlockInsert {
                hash: &tip.hash,
                admission,
                height: tip.height,
                parent: &parent,
                tip_blob: &codec::tip(&tip),
                header: &header,
                lineage_ctx: &[1; sc::lineage::CONTEXT_BYTES],
                body: &raw,
                undo: &undo,
                overwrite,
            },
        )
        .unwrap();
        if rebuilt {
            tx.execute(
                "UPDATE blocks SET rebuilt = 1 WHERE hash = ?1",
                [tip.hash.as_slice()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    fn active_rows(db: &Connection) -> Vec<(u32, btc::Hash, u32)> {
        let mut stmt = db
            .prepare("SELECT height, hash, mtp FROM active ORDER BY height ASC")
            .unwrap();
        stmt.query_map([], |r| {
            let h: u32 = r.get(0)?;
            let b: Vec<u8> = r.get(1)?;
            let mtp: u32 = r.get(2)?;
            Ok((h, b.try_into().unwrap(), mtp))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    }

    fn is_fault<T>(r: Result<T>, f: sc::Fault) -> bool {
        matches!(r, Err(StoreError::Fault(actual)) if actual == f)
    }

    #[test]
    fn pruned_ancestor_allows_shorter_heavier_above_floor_and_rejects_below_floor() {
        let (mut db, segs, mut m) = open_db();
        let active = |h: u32| {
            let mut t = tip(1, h, u64::from(h) * 2 + 2);
            t.hash[..4].copy_from_slice(&h.to_le_bytes());
            t
        };
        for h in 1..=289 {
            add_active(&mut db, &segs, &mut m, active(h), h, vec![]);
        }
        let tx = db.transaction().unwrap();
        m.boot = 1;
        m.seq = m.generation;
        tx.execute(
            "UPDATE meta SET tip=?1,generation=?2,seq=?2,boot=?3,coins_height=?4,coins_hash=?5",
            params![
                codec::tip(&m.tip),
                m.generation.to_be_bytes(),
                m.boot.to_be_bytes(),
                m.tip.height,
                m.tip.hash.as_slice()
            ],
        )
        .unwrap();
        tx.execute_batch(
            "SAVEPOINT trim;
             UPDATE blocks SET pruned=1,body=X'',undo=X'',body_seg=0,body_off=0,body_len=0,body_sha=X'',undo_seg=0,undo_off=0,undo_len=0,undo_sha=X'' WHERE admission=1;
             UPDATE meta SET floor=1;",
        )
        .unwrap();
        crate::prune::check(&tx, m).unwrap();
        // Shorter heavier candidate at height 288 with fork=287 >= floor=1 must succeed.
        let target = tip(5, 288, 582);
        let batch = sc::staging::Batch {
            network: NET,
            job: m.seq + 1,
            cursor: 0,
            target,
            fork: active(287),
            plan: [9; 32],
            disconnect: vec![m.tip],
            connect: vec![],
            final_chunk: false,
        };
        let block = sc::append::Append {
            network: NET,
            tip: target,
            raw: raw_with_parent(batch.fork.hash),
            changes: vec![],
            overwrite: false,
            mtp: 288,
            staged: None,
            branch: Some(sc::append::Branch {
                fork: batch.fork,
                disconnect: vec![m.tip, active(288)],
                connect: vec![],
            }),
            lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
        };
        let stage_req = req(m, batch.job, sc::Kind::Stage);
        // Fork below floor (fork=0 < floor=1) must fail Unavailable.
        let below_floor = sc::staging::Batch {
            network: NET,
            job: batch.job,
            cursor: 0,
            target: tip(6, 289, 582),
            fork: genesis_tip(),
            plan: batch.plan,
            disconnect: vec![m.tip],
            connect: vec![],
            final_chunk: false,
        };
        assert!(is_fault(
            stage(&tx, &segs, m, stage_req, &below_floor),
            sc::Fault::Unavailable
        ));
        // Fork at or above floor succeeds even when candidate height < floor + RETAIN.
        stage(&tx, &segs, m, stage_req, &batch).unwrap();
        tx.execute_batch("ROLLBACK TO trim").unwrap();
        assert_eq!(
            crate::native_publish::publish(&tx, &segs, m, &block, sc::Kind::Apply)
                .unwrap()
                .1,
            target
        );
        tx.rollback().unwrap();
        assert_eq!(active_rows(&db).last().unwrap().1, m.tip.hash);
    }

    #[test]
    fn multi_batch_stage_overlay_tombstone_and_merge() {
        let (mut db, segs, mut m) = open_db();
        let (a1, a2, a3) = (tip(1, 1, 4), tip(2, 2, 6), tip(3, 3, 8));
        let (b2, b3, b4) = (tip(12, 2, 6), tip(13, 3, 8), tip(14, 4, 10));
        let (c1, c2, c3, ct) = (coin(1, 1), coin(2, 2), coin(3, 3), coin(2, 9));
        let (cs_a2, cs_b2) = (coin(2, 0x20), coin(2, 0x21));
        let (c4, ci, c5, c6) = (coin(2, 4), coin(2, 0x11), coin(3, 5), coin(4, 6));

        add_active(
            &mut db,
            &segs,
            &mut m,
            a1,
            10,
            vec![put(key(1), c1.clone())],
        );
        add_active(
            &mut db,
            &segs,
            &mut m,
            a2,
            20,
            vec![
                spend(key(1), c1.clone()),
                put(key(9), ct.clone()),
                spend(key(9), ct),
                put(key(2), c2.clone()),
                put(key(8), cs_a2.clone()),
            ],
        );
        add_active(
            &mut db,
            &segs,
            &mut m,
            a3,
            30,
            vec![put(key(3), c3.clone())],
        );

        insert_catalog_block(
            &mut db,
            &segs,
            4,
            a1.hash,
            b2,
            &[
                spend(key(1), c1),
                put(key(4), c4.clone()),
                put(key(8), cs_b2.clone()),
                put(key(7), ci.clone()),
            ],
            false,
            false,
        );
        insert_catalog_block(
            &mut db,
            &segs,
            5,
            b2.hash,
            b3,
            &[spend(key(7), ci), put(key(5), c5.clone())],
            false,
            false,
        );

        let before_active = active_rows(&db);
        let plan = [0x42; 32];
        let job = 10u64;

        let batches = [
            sc::staging::Batch {
                network: NET,
                job,
                cursor: 0,
                target: b4,
                fork: a1,
                plan,
                disconnect: vec![a3],
                connect: vec![],
                final_chunk: false,
            },
            sc::staging::Batch {
                network: NET,
                job,
                cursor: 1,
                target: b4,
                fork: a1,
                plan,
                disconnect: vec![a2],
                connect: vec![(b2, 22)],
                final_chunk: false,
            },
            sc::staging::Batch {
                network: NET,
                job,
                cursor: 2,
                target: b4,
                fork: a1,
                plan,
                disconnect: vec![],
                connect: vec![(b3, 33)],
                final_chunk: true,
            },
        ];

        for b in &batches {
            let tx = db.transaction().unwrap();
            let r = req(m, job + u64::from(b.cursor), sc::Kind::Stage);
            stage(&tx, &segs, m, r, b).unwrap();
            tx.commit().unwrap();
            assert_eq!(active_rows(&db), before_active);
            assert_eq!(
                crate::read::raw_coin(&db, m.namespace, &key(3)).unwrap(),
                Some(utxo::coin(&c3))
            );
            assert_eq!(
                crate::read::raw_coin(&db, m.namespace, &key(8)).unwrap(),
                Some(utxo::coin(&cs_a2))
            );
        }

        assert_eq!(
            crate::read::raw_coin(&db, job, &key(2)).unwrap(),
            Some(TOMBSTONE.to_vec())
        );
        assert_eq!(
            crate::read::raw_coin(&db, job, &key(3)).unwrap(),
            Some(TOMBSTONE.to_vec())
        );
        assert_eq!(
            crate::read::raw_coin(&db, job, &key(8)).unwrap(),
            Some(utxo::coin(&cs_b2))
        );
        assert_eq!(crate::read::raw_coin(&db, job, &key(7)).unwrap(), None);

        let final_block = sc::append::Append {
            network: NET,
            tip: b4,
            raw: raw_with_parent(b3.hash),
            changes: vec![spend(key(4), c4), put(key(6), c6.clone())],
            overwrite: false,
            mtp: 44,
            branch: Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a3, a2],
                connect: vec![(b2, 22), (b3, 33)],
            }),
            staged: Some(sc::staging::Seal {
                job,
                batches: 3,
                plan,
            }),
            lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
        };

        let tx = db.transaction().unwrap();
        merge(&tx, m, req(m, job + 3, sc::Kind::Apply), &final_block).unwrap();
        tx.commit().unwrap();

        assert_eq!(
            active_rows(&db),
            vec![
                (0, genesis_tip().hash, 1),
                (1, a1.hash, 10),
                (2, b2.hash, 22),
                (3, b3.hash, 33),
                (4, b4.hash, 44),
            ]
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(2)).unwrap(),
            None
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(3)).unwrap(),
            None
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(4)).unwrap(),
            None
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(7)).unwrap(),
            None
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(8)).unwrap(),
            Some(utxo::coin(&cs_b2))
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(5)).unwrap(),
            Some(utxo::coin(&c5))
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(6)).unwrap(),
            Some(utxo::coin(&c6))
        );
        assert!(load_stage_rows(&db).unwrap().is_empty());
        assert!(!has_foreign_coins(&db, m.namespace, None).unwrap());
    }

    #[test]
    fn enforces_cursor_identity_plan_linking_and_recheck_on_merge() {
        let (mut db, segs, mut m) = open_db();
        let (a1, a2, b2, b3) = (tip(1, 1, 4), tip(2, 2, 6), tip(12, 2, 6), tip(13, 3, 8));
        add_active(&mut db, &segs, &mut m, a1, 10, vec![]);
        add_active(&mut db, &segs, &mut m, a2, 20, vec![]);
        insert_catalog_block(&mut db, &segs, 3, a1.hash, b2, &[], false, false);

        let plan = [0x11; 32];
        let job = 5u64;
        let base_batch = sc::staging::Batch {
            network: NET,
            job,
            cursor: 0,
            target: b3,
            fork: a1,
            plan,
            disconnect: vec![a2],
            connect: vec![],
            final_chunk: false,
        };

        {
            let tx = db.transaction().unwrap();
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, job, sc::Kind::Apply), &base_batch),
                sc::Fault::Conflict
            ));
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, job + 1, sc::Kind::Stage), &base_batch),
                sc::Fault::Conflict
            ));
            let stale_req = sc::Request {
                generation: m.generation + 1,
                ..req(m, job, sc::Kind::Stage)
            };
            assert!(is_fault(
                stage(&tx, &segs, m, stale_req, &base_batch),
                sc::Fault::Stale
            ));
            let mut bad_job = sc::staging::Batch {
                job: 1,
                disconnect: vec![a2],
                connect: vec![],
                ..base_batch
            };
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, 1, sc::Kind::Stage), &bad_job),
                sc::Fault::Corrupt
            ));
            bad_job.job = job;
            bad_job.cursor = MAX_CURSOR + 1;
            assert!(is_fault(
                stage(
                    &tx,
                    &segs,
                    m,
                    req(m, job + u64::from(bad_job.cursor), sc::Kind::Stage),
                    &bad_job
                ),
                sc::Fault::Unavailable
            ));
            let empty_b = sc::staging::Batch {
                disconnect: vec![],
                connect: vec![],
                ..base_batch
            };
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, job, sc::Kind::Stage), &empty_b),
                sc::Fault::Corrupt
            ));
            let big_b = sc::staging::Batch {
                disconnect: vec![a2; MAX_BATCH + 1],
                connect: vec![],
                ..base_batch
            };
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, job, sc::Kind::Stage), &big_b),
                sc::Fault::Corrupt
            ));
            tx.rollback().unwrap();
        }

        {
            let tx = db.transaction().unwrap();
            stage(&tx, &segs, m, req(m, job, sc::Kind::Stage), &base_batch).unwrap();
            tx.commit().unwrap();
        }

        let mk_append = |batches, plan_h, mtp, staged: bool| sc::append::Append {
            network: NET,
            tip: b3,
            raw: raw_with_parent(b2.hash),
            changes: vec![],
            overwrite: false,
            mtp: 33,
            branch: Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a2],
                connect: vec![(b2, mtp)],
            }),
            staged: staged.then_some(sc::staging::Seal {
                job,
                batches,
                plan: plan_h,
            }),
            lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
        };
        {
            let tx = db.transaction().unwrap();
            assert!(is_fault(
                merge(
                    &tx,
                    m,
                    req(m, job + 1, sc::Kind::Apply),
                    &mk_append(1, plan, 22, true)
                ),
                sc::Fault::Conflict
            ));
            let bad_plan = sc::staging::Batch {
                cursor: 1,
                plan: [0x99; 32],
                disconnect: vec![],
                connect: vec![(b2, 22)],
                final_chunk: true,
                ..base_batch
            };
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, job + 1, sc::Kind::Stage), &bad_plan),
                sc::Fault::Conflict
            ));
            let reconnect_same = sc::staging::Batch {
                cursor: 1,
                disconnect: vec![],
                connect: vec![(a2, 20)],
                final_chunk: true,
                ..base_batch
            };
            assert!(is_fault(
                stage(
                    &tx,
                    &segs,
                    m,
                    req(m, job + 1, sc::Kind::Stage),
                    &reconnect_same
                ),
                sc::Fault::Corrupt
            ));
            let disc_past_fork = sc::staging::Batch {
                cursor: 1,
                disconnect: vec![a1],
                connect: vec![],
                final_chunk: false,
                ..base_batch
            };
            assert!(is_fault(
                stage(
                    &tx,
                    &segs,
                    m,
                    req(m, job + 1, sc::Kind::Stage),
                    &disc_past_fork
                ),
                sc::Fault::Corrupt
            ));
            tx.rollback().unwrap();
        }

        {
            let tx = db.transaction().unwrap();
            let b1 = sc::staging::Batch {
                cursor: 1,
                disconnect: vec![],
                connect: vec![(b2, 22)],
                final_chunk: true,
                ..base_batch
            };
            stage(&tx, &segs, m, req(m, job + 1, sc::Kind::Stage), &b1).unwrap();
            tx.commit().unwrap();
        }

        {
            let tx = db.transaction().unwrap();
            let extra = sc::staging::Batch {
                cursor: 2,
                disconnect: vec![],
                connect: vec![(b2, 22)],
                final_chunk: true,
                ..base_batch
            };
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, job + 2, sc::Kind::Stage), &extra),
                sc::Fault::Conflict
            ));
            assert!(is_fault(
                merge(
                    &tx,
                    m,
                    req(m, job + 2, sc::Kind::Catalog),
                    &mk_append(2, plan, 22, true)
                ),
                sc::Fault::Conflict
            ));
            assert!(is_fault(
                merge(
                    &tx,
                    m,
                    req(m, job + 1, sc::Kind::Apply),
                    &mk_append(2, plan, 22, true)
                ),
                sc::Fault::Conflict
            ));
            assert!(is_fault(
                merge(
                    &tx,
                    m,
                    req(m, job + 2, sc::Kind::Apply),
                    &mk_append(2, [0x77; 32], 22, true)
                ),
                sc::Fault::Conflict
            ));
            assert!(is_fault(
                merge(
                    &tx,
                    m,
                    req(m, job + 2, sc::Kind::Apply),
                    &mk_append(2, plan, 99, true)
                ),
                sc::Fault::Corrupt
            ));
            assert!(is_fault(
                merge(
                    &tx,
                    m,
                    req(m, job + 2, sc::Kind::Apply),
                    &mk_append(2, plan, 22, false)
                ),
                sc::Fault::Corrupt
            ));
            tx.rollback().unwrap();
        }
    }

    #[test]
    fn allows_overwrites_rejects_rebuilt_and_overlay_exhaustion() {
        let (mut db, segs, mut m) = open_db();
        let (a1, a2, b2, b3) = (tip(1, 1, 4), tip(2, 2, 6), tip(12, 2, 6), tip(13, 3, 8));
        let (c1, c2, c3) = (coin(1, 1), coin(2, 2), coin(2, 3));
        add_active(
            &mut db,
            &segs,
            &mut m,
            a1,
            10,
            vec![put(key(1), c1.clone())],
        );
        add_active(
            &mut db,
            &segs,
            &mut m,
            a2,
            20,
            vec![put(key(2), c2.clone())],
        );
        insert_catalog_block(
            &mut db,
            &segs,
            3,
            a1.hash,
            b2,
            &[put(key(3), c3.clone())],
            false,
            false,
        );

        let batch = sc::staging::Batch {
            network: NET,
            job: 4,
            cursor: 0,
            target: b3,
            fork: a1,
            plan: [0x22; 32],
            disconnect: vec![a2],
            connect: vec![(b2, 22)],
            final_chunk: true,
        };

        {
            let tx = db.transaction().unwrap();
            assert!(is_fault(
                stage_bounded(
                    &tx,
                    &segs,
                    m,
                    req(m, 4, sc::Kind::Stage),
                    &batch,
                    1,
                    MAX_OVERLAY_BYTES
                ),
                sc::Fault::Unavailable
            ));
            tx.rollback().unwrap();
            let tx = db.transaction().unwrap();
            assert!(is_fault(
                stage_bounded(
                    &tx,
                    &segs,
                    m,
                    req(m, 4, sc::Kind::Stage),
                    &batch,
                    MAX_OVERLAY_ROWS,
                    100
                ),
                sc::Fault::Unavailable
            ));
            tx.rollback().unwrap();
        }

        // Rebuilt blocks fail Unavailable; overwrite-bearing branches succeed.
        db.execute(
            "UPDATE blocks SET rebuilt = 1 WHERE hash = ?1",
            [b2.hash.as_slice()],
        )
        .unwrap();
        {
            let tx = db.transaction().unwrap();
            assert!(is_fault(
                stage(&tx, &segs, m, req(m, 4, sc::Kind::Stage), &batch),
                sc::Fault::Unavailable
            ));
            tx.rollback().unwrap();
        }
        db.execute(
            "UPDATE blocks SET overwrite = 1, rebuilt = 0 WHERE hash = ?1",
            [b2.hash.as_slice()],
        )
        .unwrap();
        {
            let tx = db.transaction().unwrap();
            stage(&tx, &segs, m, req(m, 4, sc::Kind::Stage), &batch).unwrap();
            let ow_block = sc::append::Append {
                network: NET,
                tip: b3,
                raw: raw_with_parent(b2.hash),
                changes: vec![],
                overwrite: true,
                mtp: 33,
                branch: Some(sc::append::Branch {
                    fork: a1,
                    disconnect: vec![a2],
                    connect: vec![(b2, 22)],
                }),
                staged: Some(sc::staging::Seal {
                    job: 4,
                    batches: 1,
                    plan: [0x22; 32],
                }),
                lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
            };
            merge(&tx, m, req(m, 5, sc::Kind::Apply), &ow_block).unwrap();
            tx.rollback().unwrap();
        }
    }

    #[test]
    fn discard_cleans_matched_job_preserves_active_and_rejects_unknown_rows() {
        let (mut db, segs, mut m) = open_db();
        let (a1, a2, b2, b3) = (tip(1, 1, 4), tip(2, 2, 6), tip(12, 2, 6), tip(13, 3, 8));
        let (c1, c2) = (coin(1, 1), coin(2, 2));
        add_active(
            &mut db,
            &segs,
            &mut m,
            a1,
            10,
            vec![put(key(1), c1.clone())],
        );
        add_active(
            &mut db,
            &segs,
            &mut m,
            a2,
            20,
            vec![put(key(2), c2.clone())],
        );
        insert_catalog_block(&mut db, &segs, 3, a1.hash, b2, &[], false, false);

        {
            let tx = db.transaction().unwrap();
            discard(&tx, m).unwrap();
            tx.commit().unwrap();
        }

        {
            let tx = db.transaction().unwrap();
            tx.execute(
                "INSERT INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)",
                params![
                    99u64.to_be_bytes().as_slice(),
                    codec::key(&key(9)).as_slice(),
                    utxo::coin(&c1).as_slice()
                ],
            )
            .unwrap();
            assert!(is_fault(discard(&tx, m), sc::Fault::Corrupt));
            tx.rollback().unwrap();
        }

        let batch = sc::staging::Batch {
            network: NET,
            job: 7,
            cursor: 0,
            target: b3,
            fork: a1,
            plan: [0x33; 32],
            disconnect: vec![a2],
            connect: vec![(b2, 22)],
            final_chunk: true,
        };
        {
            let tx = db.transaction().unwrap();
            stage(&tx, &segs, m, req(m, 7, sc::Kind::Stage), &batch).unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(
            crate::read::raw_coin(&db, 7, &key(2)).unwrap(),
            Some(TOMBSTONE.to_vec())
        );

        {
            let tx = db.transaction().unwrap();
            tx.execute(
                "INSERT INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)",
                params![
                    88u64.to_be_bytes().as_slice(),
                    codec::key(&key(9)).as_slice(),
                    utxo::coin(&c1).as_slice()
                ],
            )
            .unwrap();
            assert!(is_fault(discard(&tx, m), sc::Fault::Corrupt));
            tx.rollback().unwrap();
        }

        {
            let tx = db.transaction().unwrap();
            discard(&tx, m).unwrap();
            tx.commit().unwrap();
        }
        assert!(load_stage_rows(&db).unwrap().is_empty());
        assert!(!has_foreign_coins(&db, m.namespace, None).unwrap());
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(1)).unwrap(),
            Some(utxo::coin(&c1))
        );
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(2)).unwrap(),
            Some(utxo::coin(&c2))
        );

        for (bad_job, bad_delta) in [(1u64, vec![0u8; 152]), (9u64, vec![0xaa; 152])] {
            let tx = db.transaction().unwrap();
            tx.execute(
                "INSERT INTO staging (job, cursor, base, generation, target, hash, delta) \
                 VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6)",
                params![
                    bad_job.to_be_bytes().as_slice(),
                    codec::tip(&m.tip).as_slice(),
                    m.generation.to_be_bytes().as_slice(),
                    b3.hash.as_slice(),
                    [0x33u8; 32].as_slice(),
                    bad_delta.as_slice(),
                ],
            )
            .unwrap();
            assert!(is_fault(discard(&tx, m), sc::Fault::Corrupt));
            tx.rollback().unwrap();
        }
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(2)).unwrap(),
            Some(utxo::coin(&c2))
        );
    }

    #[test]
    fn pure_extension_and_disconnect_only_staging() {
        let (mut db, segs, mut m) = open_db();
        let (a1, a2, a3, a4) = (tip(1, 1, 4), tip(2, 2, 6), tip(3, 3, 8), tip(4, 4, 10));
        let (c2, c3, c4) = (coin(2, 2), coin(3, 3), coin(4, 4));
        add_active(&mut db, &segs, &mut m, a1, 10, vec![]);
        insert_catalog_block(
            &mut db,
            &segs,
            2,
            a1.hash,
            a2,
            &[put(key(2), c2.clone())],
            false,
            false,
        );
        insert_catalog_block(
            &mut db,
            &segs,
            3,
            a2.hash,
            a3,
            &[put(key(3), c3.clone())],
            false,
            false,
        );

        let plan = [0x66; 32];
        let tx = db.transaction().unwrap();
        stage(
            &tx,
            &segs,
            m,
            req(m, 6, sc::Kind::Stage),
            &sc::staging::Batch {
                network: NET,
                job: 6,
                cursor: 0,
                target: a4,
                fork: a1,
                plan,
                disconnect: vec![],
                connect: vec![(a2, 20)],
                final_chunk: false,
            },
        )
        .unwrap();
        stage(
            &tx,
            &segs,
            m,
            req(m, 7, sc::Kind::Stage),
            &sc::staging::Batch {
                network: NET,
                job: 6,
                cursor: 1,
                target: a4,
                fork: a1,
                plan,
                disconnect: vec![],
                connect: vec![(a3, 30)],
                final_chunk: true,
            },
        )
        .unwrap();
        merge(
            &tx,
            m,
            req(m, 8, sc::Kind::Apply),
            &sc::append::Append {
                network: NET,
                tip: a4,
                raw: raw_with_parent(a3.hash),
                changes: vec![put(key(4), c4.clone())],
                overwrite: false,
                mtp: 40,
                branch: Some(sc::append::Branch {
                    fork: a1,
                    disconnect: vec![],
                    connect: vec![(a2, 20), (a3, 30)],
                }),
                staged: Some(sc::staging::Seal {
                    job: 6,
                    batches: 2,
                    plan,
                }),
                lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
            },
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(active_rows(&db).len(), 5);
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key(4)).unwrap(),
            Some(utxo::coin(&c4))
        );

        let (mut db2, segs2, mut m2) = open_db();
        let (x1, x2, x3, y2) = (tip(1, 1, 4), tip(2, 2, 6), tip(3, 3, 8), tip(20, 2, 12));
        let cy = coin(2, 0x77);
        add_active(&mut db2, &segs2, &mut m2, x1, 10, vec![]);
        add_active(&mut db2, &segs2, &mut m2, x2, 20, vec![put(key(2), c2)]);
        add_active(&mut db2, &segs2, &mut m2, x3, 30, vec![put(key(3), c3)]);

        let plan2 = [0x77; 32];
        let tx = db2.transaction().unwrap();
        stage(
            &tx,
            &segs2,
            m2,
            req(m2, 9, sc::Kind::Stage),
            &sc::staging::Batch {
                network: NET,
                job: 9,
                cursor: 0,
                target: y2,
                fork: x1,
                plan: plan2,
                disconnect: vec![x3],
                connect: vec![],
                final_chunk: false,
            },
        )
        .unwrap();
        stage(
            &tx,
            &segs2,
            m2,
            req(m2, 10, sc::Kind::Stage),
            &sc::staging::Batch {
                network: NET,
                job: 9,
                cursor: 1,
                target: y2,
                fork: x1,
                plan: plan2,
                disconnect: vec![x2],
                connect: vec![],
                final_chunk: true,
            },
        )
        .unwrap();
        merge(
            &tx,
            m2,
            req(m2, 11, sc::Kind::Apply),
            &sc::append::Append {
                network: NET,
                tip: y2,
                raw: raw_with_parent(x1.hash),
                changes: vec![put(key(5), cy.clone())],
                overwrite: false,
                mtp: 25,
                branch: Some(sc::append::Branch {
                    fork: x1,
                    disconnect: vec![x3, x2],
                    connect: vec![],
                }),
                staged: Some(sc::staging::Seal {
                    job: 9,
                    batches: 2,
                    plan: plan2,
                }),
                lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
            },
        )
        .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            active_rows(&db2),
            vec![
                (0, genesis_tip().hash, 1),
                (1, x1.hash, 10),
                (2, y2.hash, 25)
            ]
        );
        assert_eq!(
            crate::read::raw_coin(&db2, m2.namespace, &key(2)).unwrap(),
            None
        );
        assert_eq!(
            crate::read::raw_coin(&db2, m2.namespace, &key(3)).unwrap(),
            None
        );
        assert_eq!(
            crate::read::raw_coin(&db2, m2.namespace, &key(5)).unwrap(),
            Some(utxo::coin(&cy))
        );
    }

    #[test]
    fn has_foreign_coins_uses_indexed_range_seek_not_full_scan() {
        let (db, _segs, m) = open_db();
        let ans = m.namespace.to_be_bytes();
        let mut stmt = db
            .prepare(
                "EXPLAIN QUERY PLAN SELECT EXISTS(SELECT 1 FROM coins WHERE namespace < ?1) \
                 OR EXISTS(SELECT 1 FROM coins WHERE namespace > ?1)",
            )
            .unwrap();
        let plans: Vec<String> = stmt
            .query_map([ans.as_slice()], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(!plans.is_empty());
        assert!(
            plans.iter().all(|p| !p.contains("SCAN coins")),
            "expected indexed seek, got: {plans:?}"
        );
    }
}
