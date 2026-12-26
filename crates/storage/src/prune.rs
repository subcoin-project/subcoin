//! Apply pruning under the caller’s exclusive writer gate and native opt-in permit.
use crate::{Meta, Result, codec, read, require, sc, schema};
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

// The active index supplies the validated hash. Only read header bytes, never the undo blob.
fn links(db: &Connection, first: u32, last: u32, cur: u32) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT a.height,a.hash,b.tip,b.parent,substr(b.body,1,80)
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

pub(crate) fn apply(db: &Connection, m: Meta, req: sc::Request, window: Window) -> Result<()> {
    require(!db.is_autocommit() && m.boot != 0)?;
    if m.network.is_none() {
        return Err(sc::Fault::Unsupported.into());
    }
    let cur = checked_floor(db, m)?;
    if req.generation != m.generation || req.base != m.tip {
        return Err(sc::Fault::Stale.into());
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
    let n = db.execute(
        "UPDATE blocks SET body=substr(body,1,80),undo=X'',pruned=1
         WHERE pruned=0 AND hash IN (SELECT hash FROM active WHERE height BETWEEN ?1 AND ?2)",
        params![window.first, window.last],
    )?;
    require(n == (window.last - cur) as usize)?;
    require(
        db.execute(
            "UPDATE meta SET floor=?1 WHERE id=1 AND floor=?2",
            params![window.last, cur],
        )? == 1,
    )
}

pub(crate) fn check(db: &Connection, m: Meta) -> Result<()> {
    let cur = checked_floor(db, m)?;
    let pruned: u32 = db.query_row("SELECT count(*) FROM blocks WHERE pruned<>0", [], |r| {
        r.get(0)
    })?;
    require(pruned == cur)?;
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
    use crate::btc::{flags::Network, native::genesis_hash};

    const WINDOW: Window = Window { first: 1, last: 16 };

    // Structural rows exercise the v4 schema and index links. Chainstate checks the hashes.
    fn seed() -> (Connection, Meta, sc::Request) {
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
            db.execute(
                "INSERT INTO active(height,hash) VALUES(?1,?2)",
                params![h, tip.hash],
            )
            .unwrap();
            db.execute(
                "INSERT INTO blocks(hash,admission,parent,tip,body,undo)
                 VALUES(?1,?2,?3,?4,?5,X'00000000')",
                params![tip.hash, h, prev, codec::tip(&tip), body],
            )
            .unwrap();
        }
        db.execute(
            "UPDATE meta SET boot=?1,tip=?2,generation=?3,seq=?3",
            params![1u64.to_be_bytes(), codec::tip(&tip), 305u64.to_be_bytes()],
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
        (db, m, req)
    }

    #[test]
    fn keeps_exact_headers_and_retained_boundary() {
        let (mut db, m, req) = seed();
        let tx = db.transaction().unwrap();
        let first = "SELECT body FROM blocks WHERE admission=1";
        let raw: Vec<u8> = tx.query_row(first, [], |r| r.get(0)).unwrap();
        apply(&tx, m, req, WINDOW).unwrap();
        tx.commit().unwrap();
        check(&db, m).unwrap();
        assert_eq!(floor(&db).unwrap(), 16);
        let header: Vec<u8> = db.query_row(first, [], |r| r.get(0)).unwrap();
        assert_eq!(header, raw[..80]);
        let retained = "SELECT count(*) FROM blocks WHERE length(undo)=4 AND length(body)=81";
        assert_eq!(
            db.query_row(retained, [], |r| r.get::<_, u32>(0)).unwrap(),
            288
        );
        db.execute(
            "UPDATE blocks SET body=substr(body,1,80),undo=X'',pruned=1 WHERE admission=17",
            [],
        )
        .unwrap();
        assert!(check(&db, m).is_err());
    }

    #[test]
    fn rejects_wrong_ticket_range_and_broken_successor_before_writing() {
        let (mut db, m, req) = seed();
        let tx = db.transaction().unwrap();
        let other = sc::Request {
            digest: [0; 32],
            ..req
        };
        assert!(apply(&tx, m, other, WINDOW).is_err());
        assert!(apply(&tx, m, req, Window { first: 2, last: 16 }).is_err());
        tx.execute("UPDATE blocks SET body=zeroblob(81) WHERE admission=17", [])
            .unwrap();
        assert!(apply(&tx, m, req, WINDOW).is_err());
        assert_eq!(floor(&tx).unwrap(), 0);
        let changed = "SELECT EXISTS(SELECT 1 FROM blocks WHERE pruned=1)";
        assert!(!tx.query_row(changed, [], |r| r.get::<_, bool>(0)).unwrap());
    }
}
