//! Cold direct-only mainnet replay verifier for pruned native storage.
use crate::segments::SegmentStore;
use crate::{
    Meta, Result, append, btc, codec,
    history::{HistoricalReads, Recovered, compare},
    prune, recover, require, sc, segments, utxo,
};
use rusqlite::{Connection, params};
use sc::{
    Fault, Kind,
    extension::{Anchor, Extension},
    lineage::Lineage,
    native_audit::Admissions,
};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;

#[allow(clippy::too_many_arguments)]
pub(crate) fn audit(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    genesis: &Lineage,
    crypto: &impl btc::Crypto,
    now: u64,
    fetch: &mut impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
    validate: &mut impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
) -> Result<Recovered> {
    let network = btc::flags::Network::Mainnet;
    let gctx = genesis.context(now);
    if gctx.network != network {
        return Err(Fault::Unsupported.into());
    }
    let h = m.tip.height;
    require(!db.is_autocommit() && m.boot != 0)?;
    let floor = prune::floor(db)?;
    require(
        m.network == Some(network) && m.generation == u64::from(h) + 1 && (floor == 0 || floor < h),
    )?;

    let journal = recover::journal(db, m)?;
    let direct = |k| matches!(k, Kind::Apply | Kind::Prune);
    require(
        journal.pending.is_none_or(|r| direct(r.kind))
            && journal.outcomes.iter().all(|o| {
                direct(o.request.kind) && (o.kind == o.request.kind || o.kind == Kind::Cancel)
            }),
    )?;
    sc::native_audit::check_pruning(crypto, network, &journal, floor)?;
    let mut audit = Admissions::begin(genesis.tip(), m.generation, m.tip, journal)?;
    let valid: bool = db.query_row(
        "SELECT (SELECT count(*) FROM active)=?1+1 AND (SELECT count(*) FROM blocks)=?1
         AND EXISTS(SELECT 1 FROM active WHERE height=0 AND hash=?2 AND mtp=?3)
         AND NOT EXISTS(SELECT 1 FROM staging)",
        params![h, genesis.tip().hash, gctx.parent_mtp],
        |r| r.get(0),
    )?;
    require(valid)?;

    // Empty filename gives a private temporary database, deleted on close.
    let scratch = Connection::open("")?;
    scratch.execute_batch(
        "BEGIN; CREATE TABLE coins(namespace BLOB NOT NULL, k BLOB NOT NULL, v BLOB NOT NULL,
         PRIMARY KEY(namespace,k)) STRICT, WITHOUT ROWID;",
    )?;

    let mut stmt = db.prepare(
        "SELECT a.height,a.hash,a.mtp,b.parent,b.tip,b.header,b.overwrite,b.admission,b.rebuilt,b.pruned
         FROM active a CROSS JOIN blocks b ON b.hash=a.hash WHERE a.height>0 ORDER BY a.height",
    )?;
    let mut rows = stmt.query([])?;
    let mut lineage = genesis.clone();
    for height in 1..=h {
        let r = rows.next()?.ok_or(Fault::Corrupt)?;
        let (id, pruned) = (u64::from(height), height <= floor);
        let (hash, mtp, parent_hash): (btc::Hash, u32, btc::Hash) =
            (r.get(1)?, r.get(2)?, r.get(3)?);
        let tip = codec::parse_tip(&r.get::<_, [u8; 68]>(4)?)?;
        let stored_header: [u8; 80] = r.get(5)?;
        require(
            r.get::<_, u32>(0)? == height
                && r.get::<_, u64>(7)? == id
                && r.get::<_, i64>(8)? == 0
                && r.get::<_, i64>(9)? == i64::from(pruned)
                && tip.hash == hash
                && parent_hash == lineage.tip().hash,
        )?;
        let raw = fetch(height, hash)?;
        require(
            (MIN_RAW_LEN..=MAX_RAW_LEN).contains(&raw.len())
                && raw.get(..80) == Some(stored_header.as_slice()),
        )?;
        if !pruned {
            let stored_body = segments::read_block_body(db, segs, &hash)?;
            require(raw == stored_body)?;
        }
        let header = raw.first_chunk::<80>().ok_or(Fault::Corrupt)?;
        let expected = lineage
            .advance(crypto, header, now)
            .map_err(|_| Fault::Corrupt)?;
        require(expected.tip() == tip && expected.context(now).parent_mtp == mtp)?;
        let anchor = Anchor {
            boot: m.boot,
            generation: id,
            snapshot: id,
            job: id,
            now,
        };
        let view = HistoricalReads {
            fork: None,
            scratch: &scratch,
            history: db,
            parent: height - 1,
            namespace: m.namespace,
        };
        let ext = validate(&view, &lineage, anchor, &raw)?;
        let overwrite = ext.overwrite();
        let stored_undo_ok = if pruned {
            true
        } else {
            let stored_undo = segments::read_block_undo(db, segs, &hash)?;
            stored_undo == utxo::changes(ext.changes())
        };
        require(
            ext.anchor() == anchor
                && ext.parent() == lineage.tip()
                && ext.next() == &expected
                && r.get::<_, u8>(6)? == u8::from(overwrite)
                && ext.digest() == crypto.sha256d(&raw)
                && stored_undo_ok,
        )?;

        let (next, changes) = ext.into_parts();
        let lineage_ctx = next.encode_context();
        let block = sc::append::Append {
            staged: None,
            branch: None,
            network,
            raw,
            tip,
            changes,
            overwrite,
            mtp,
            lineage_ctx,
        };
        audit.accept(&block, crypto)?;
        append::write_changes(&scratch, m.namespace, &block.changes)?;
        lineage = next;
    }
    require(rows.next()?.is_none())?;
    let journal = audit.finish()?;
    compare(db, &scratch)?;
    Ok(Recovered {
        lineage,
        generation: m.generation,
        journal,
    })
}
