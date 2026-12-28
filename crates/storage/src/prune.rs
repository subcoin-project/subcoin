//! Apply pruning under the caller's exclusive writer gate and native opt-in permit.
use crate::segments::SegmentKind;
use crate::{Meta, Result, codec, read, require, sc, schema, segments};
use rusqlite::{Connection, params};
use sc::prune::Window;

pub(crate) fn floor(db: &Connection) -> Result<u32> {
    Ok(db.query_row("SELECT floor FROM meta WHERE id=1", [], |r| r.get(0))?)
}

fn checked_floor(db: &Connection, m: Meta) -> Result<u32> {
    let view = schema::meta(db)?;
    if view.boot != m.boot
        || view.network != m.network
        || view.generation != m.generation
        || view.tip != m.tip
        || view.seq != m.seq
        || view.retired != m.retired
        || view.namespace != m.namespace
    {
        return Err(sc::Fault::Stale.into());
    }
    require(read::header(db, m, m.tip.height)? == Some(m.tip.hash))?;
    floor(db)
}

// The active index supplies the validated hash. Only read persisted 80-byte headers.
fn links(db: &Connection, first: u32, last: u32, cur: u32) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT a.height,a.hash,b.tip,b.parent,b.header
         FROM active a JOIN blocks b ON b.hash=a.hash
         JOIN active p ON p.height=a.height-1 AND p.hash=b.parent
         WHERE a.height BETWEEN ?1 AND ?2 AND b.pruned=(a.height<=?3)
         ORDER BY a.height",
    )?;
    let mut rows = stmt.query(params![first, last, cur])?;
    let mut next = first;
    while let Some(row) = rows.next()? {
        let tip = codec::parse_tip(&row.get::<_, [u8; 68]>(2)?)?;
        let header: [u8; 80] = row.get(4)?;
        require(
            row.get::<_, u32>(0)? == next
                && tip.height == next
                && row.get::<_, [u8; 32]>(1)? == tip.hash
                && row.get::<_, [u8; 32]>(3)? == header[4..36],
        )?;
        next = next.checked_add(1).ok_or(sc::Fault::Overflow)?;
    }
    require(next > last)
}

/// Applies one Verus-verified active pruning window plus expired inactive-branch cleanup (`P-15`),
/// returning zero-reference segment files to unlink *after* the SQLite transaction commits (`P-14`).
pub(crate) fn apply(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    window: Window,
) -> Result<Vec<(SegmentKind, u64)>> {
    require(!db.is_autocommit() && m.boot != 0)?;
    if m.network.is_none() {
        return Err(sc::Fault::Unsupported.into());
    }
    let cur = checked_floor(db, m)?;
    if req.generation != m.generation || req.base != m.tip {
        return Err(sc::Fault::Stale.into());
    }
    // Never prune undo still required for buffered CoinCache redo catch-up.
    if window.last > m.coins_height {
        return Err(sc::Fault::Busy.into());
    }
    let foreign: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM staging)
         OR EXISTS(SELECT 1 FROM coins WHERE namespace < ?1)
         OR EXISTS(SELECT 1 FROM coins WHERE namespace > ?1)",
        [m.namespace.to_be_bytes()],
        |r| r.get(0),
    )?;
    if req.kind != sc::Kind::Prune
        || req.sequence != m.seq
        || m.seq <= m.retired
        || crate::recover::read_pending(db)? != Some(req)
        || foreign
        || sc::prune::plan(m.tip.height, cur, 0, true).map_err(|_| sc::Fault::Corrupt)?
            != Some(window)
    {
        return Err(sc::Fault::Conflict.into());
    }

    // A valid plan leaves 288 successors, so the inclusive range below cannot wrap.
    links(db, cur.max(1), window.last + 1, cur)?;

    // Collect segment refs for active blocks in the window + expired inactive blocks
    // in the newly pruned height range `window.first..=window.last` via `blocks_height_idx`
    // (prior windows already pruned all active and inactive blocks at heights <= `cur`,
    // and admission rejects blocks attaching below `cur`).
    let mut released: Vec<(SegmentKind, u64)> = Vec::new();
    let mut hashes: Vec<[u8; 32]> = Vec::new();
    let mut active_pruned = 0usize;
    {
        let mut stmt = db.prepare_cached(
            "SELECT b.hash, b.body_seg, b.undo_seg,
                    EXISTS(SELECT 1 FROM active a WHERE a.hash = b.hash AND a.height BETWEEN ?1 AND ?2)
             FROM blocks b
             WHERE b.height BETWEEN ?1 AND ?2 AND b.pruned = 0",
        )?;
        let mut rows = stmt.query(params![window.first, window.last])?;
        while let Some(row) = rows.next()? {
            let hash: [u8; 32] = row.get(0)?;
            let bseg: i64 = row.get(1)?;
            let useg: i64 = row.get(2)?;
            let is_active: bool = row.get(3)?;
            if is_active {
                active_pruned += 1;
            }
            if bseg >= 1 {
                released.push((SegmentKind::Body, bseg as u64));
            }
            if useg >= 1 {
                released.push((SegmentKind::Undo, useg as u64));
            }
            hashes.push(hash);
        }
    }
    require(active_pruned == (window.last - cur) as usize)?;

    {
        let mut upd = db.prepare_cached(
            "UPDATE blocks SET
                 body = X'', undo = X'',
                 body_seg = 0, body_off = 0, body_len = 0, body_sha = X'',
                 undo_seg = 0, undo_off = 0, undo_len = 0, undo_sha = X'',
                 pruned = 1
             WHERE hash = ?1 AND pruned = 0",
        )?;
        for hash in &hashes {
            require(upd.execute([hash.as_slice()])? == 1)?;
        }
    }

    let dead = segments::release_refs(db, &released)?;
    require(
        db.execute(
            "UPDATE meta SET floor=?1 WHERE id=1 AND floor=?2",
            params![window.last, cur],
        )? == 1,
    )?;
    Ok(dead)
}

/// Re-prunes any active rows at `height <= meta.floor` left `pruned = 0` by an
/// interrupted `rehydrate_streaming` run, releasing their segment references so
/// `prune::check` and `--reindex` never fail on an abandoned restoration.
pub(crate) fn normalize_abandoned_restore(
    db: &Connection,
    m: Meta,
) -> Result<Vec<(SegmentKind, u64)>> {
    require(!db.is_autocommit() && m.boot != 0)?;
    if m.network.is_none() {
        return Ok(Vec::new());
    }
    let cur = floor(db)?;
    if cur == 0 {
        return Ok(Vec::new());
    }
    let mut hashes: Vec<[u8; 32]> = Vec::new();
    let mut released: Vec<(SegmentKind, u64)> = Vec::new();
    {
        let mut stmt = db.prepare_cached(
            "SELECT b.hash, b.body_seg, b.undo_seg
             FROM active a JOIN blocks b ON b.hash = a.hash
             WHERE a.height BETWEEN 1 AND ?1 AND b.pruned = 0",
        )?;
        let mut rows = stmt.query([cur])?;
        while let Some(row) = rows.next()? {
            let hash: [u8; 32] = row.get(0)?;
            let bseg: i64 = row.get(1)?;
            let useg: i64 = row.get(2)?;
            if bseg >= 1 {
                released.push((SegmentKind::Body, bseg as u64));
            }
            if useg >= 1 {
                released.push((SegmentKind::Undo, useg as u64));
            }
            hashes.push(hash);
        }
    }
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    {
        let mut upd = db.prepare_cached(
            "UPDATE blocks SET
                 body = X'', undo = X'',
                 body_seg = 0, body_off = 0, body_len = 0, body_sha = X'',
                 undo_seg = 0, undo_off = 0, undo_len = 0, undo_sha = X'',
                 pruned = 1
             WHERE hash = ?1 AND pruned = 0",
        )?;
        for hash in &hashes {
            require(upd.execute([hash.as_slice()])? == 1)?;
        }
    }
    segments::release_refs(db, &released)
}

pub(crate) fn check(db: &Connection, m: Meta) -> Result<()> {
    let cur = checked_floor(db, m)?;
    let pruned_active: u32 = db.query_row(
        "SELECT count(*) FROM active a JOIN blocks b ON b.hash=a.hash WHERE b.pruned<>0",
        [],
        |r| r.get(0),
    )?;
    require(pruned_active == cur)?;
    if m.network.is_none() {
        return Ok(());
    }
    let complete: bool = db.query_row(
        "SELECT (SELECT count(*) FROM active)=?1+1 AND
         (SELECT count(*) FROM active a JOIN blocks b ON b.hash=a.hash
          WHERE a.height BETWEEN 1 AND ?1 AND b.pruned=(a.height<=?2))=?1",
        params![m.tip.height, cur],
        |r| r.get(0),
    )?;
    require(complete)?;
    if cur > 0 {
        links(db, 1, cur + 1, cur)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::btc::{flags::Network, genesis_hash};
    use crate::segments::{NativeBlockInsert, SegmentStore};

    const WINDOW: Window = Window { first: 1, last: 16 };

    fn seed() -> (Connection, SegmentStore, Meta, sc::Request) {
        let segs = SegmentStore::temp();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("BEGIN").unwrap();
        let mut tip = sc::Tip {
            hash: genesis_hash(Network::Regtest),
            height: 0,
            work: [2, 0, 0, 0],
        };
        schema::initialize(&db, tip, Some(Network::Regtest), 0).unwrap();
        for h in 1..=304u32 {
            let prev = tip.hash;
            tip.hash[..4].copy_from_slice(&h.to_le_bytes());
            tip.height = h;
            tip.work[0] += 2;
            let mut body = [0u8; 81];
            body[4..36].copy_from_slice(&prev);
            body[76..80].copy_from_slice(&h.to_le_bytes());
            let header: [u8; 80] = body[..80].try_into().unwrap();
            db.execute(
                "INSERT INTO active(height,hash) VALUES(?1,?2)",
                params![h, tip.hash],
            )
            .unwrap();
            segments::insert_native_block(
                &db,
                &segs,
                &NativeBlockInsert {
                    hash: &tip.hash,
                    admission: i64::from(h),
                    height: h,
                    parent: &prev,
                    tip_blob: &codec::tip(&tip),
                    header: &header,
                    lineage_ctx: &[1u8; sc::lineage::CONTEXT_BYTES],
                    body: &body,
                    undo: &[0, 0, 0, 0],
                    overwrite: false,
                },
            )
            .unwrap();
        }
        db.execute(
            "UPDATE meta SET boot=?1,tip=?2,generation=?3,seq=?3,coins_synced=1,coins_height=304,coins_hash=?4",
            params![
                1u64.to_be_bytes(),
                codec::tip(&tip),
                305u64.to_be_bytes(),
                tip.hash.as_slice()
            ],
        )
        .unwrap();
        let m = schema::meta(&db).unwrap();
        let req = sc::Request {
            sequence: m.seq,
            digest: [9; 32],
            generation: m.generation,
            base: m.tip,
            kind: sc::Kind::Prune,
        };
        db.execute("INSERT INTO pending VALUES(1,?1)", [codec::request(&req)])
            .unwrap();
        db.execute_batch("COMMIT").unwrap();
        (db, segs, m, req)
    }

    #[test]
    fn keeps_exact_headers_and_retained_boundary() {
        let (mut db, segs, m, req) = seed();
        let tx = db.transaction().unwrap();
        let h1: Vec<u8> = tx
            .query_row("SELECT header FROM blocks WHERE admission=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        let dead = apply(&tx, m, req, WINDOW).unwrap();
        tx.commit().unwrap();
        segs.unlink_dead(&dead);
        check(&db, m).unwrap();
        assert_eq!(floor(&db).unwrap(), 16);
        let header: Vec<u8> = db
            .query_row("SELECT header FROM blocks WHERE admission=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(header, h1);
        let retained: u32 = db
            .query_row(
                "SELECT count(*) FROM blocks WHERE pruned=0 AND body_len=81 AND undo_len=4",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(retained, 288);
    }

    #[test]
    fn rejects_wrong_ticket_range_and_broken_successor_before_writing() {
        let (mut db, _segs, m, req) = seed();
        let tx = db.transaction().unwrap();
        let other = sc::Request {
            digest: [0; 32],
            ..req
        };
        assert!(apply(&tx, m, other, WINDOW).is_err());
        assert!(apply(&tx, m, req, Window { first: 2, last: 16 }).is_err());
        tx.execute(
            "UPDATE blocks SET header=zeroblob(80) WHERE admission=17",
            [],
        )
        .unwrap();
        assert!(apply(&tx, m, req, WINDOW).is_err());
        assert_eq!(floor(&tx).unwrap(), 0);
        let changed = "SELECT EXISTS(SELECT 1 FROM blocks WHERE pruned=1)";
        assert!(!tx.query_row(changed, [], |r| r.get::<_, bool>(0)).unwrap());
    }
}
