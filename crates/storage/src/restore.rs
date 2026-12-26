use crate::{HistoricalReads, Meta, Result, append, btc, codec, prune, require, sc, utxo};
use rusqlite::{Connection, params};
use sc::{
    extension::{Anchor, Extension},
    lineage::Lineage,
};

pub(crate) fn prefix(
    db: &Connection,
    m: Meta,
    genesis: &Lineage,
    crypto: &impl btc::Crypto,
    now: u64,
    validate: &mut impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    fetch: &mut impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
) -> Result<()> {
    require(!db.is_autocommit())?;
    prune::check(db, m)?;
    let floor = prune::floor(db)?;
    if floor == 0 {
        return Ok(());
    }
    require(
        m.network == Some(genesis.context(now).network)
            && m.boot != 0
            && floor <= m.tip.height.saturating_sub(sc::retention::RETAIN),
    )?;
    let scratch = Connection::open("")?;
    scratch.execute_batch("BEGIN")?;
    crate::schema::initialize(
        &scratch,
        genesis.tip(),
        m.network,
        genesis.context(now).parent_mtp,
    )?;
    let mut select = db.prepare(
        "SELECT a.hash,a.mtp,b.tip,b.body,b.overwrite FROM active a JOIN blocks b ON b.hash=a.hash
         WHERE a.height=?1 AND b.pruned=1 AND b.rebuilt=0 AND length(b.body)=80 AND length(b.undo)=0",
    )?;
    let mut update =
        db.prepare("UPDATE blocks SET body=?1,undo=?2,pruned=0 WHERE hash=?3 AND pruned=1")?;
    let mut lineage = genesis.clone();
    for height in 1..=floor {
        let (hash, mtp, tip, header, overwrite) = select.query_row([height], |r| {
            Ok((
                r.get::<_, btc::Hash>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, [u8; 68]>(2)?,
                r.get::<_, [u8; 80]>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?;
        let id = u64::from(height);
        require(crypto.sha256d(&header) == hash && header[4..36] == lineage.tip().hash)?;
        let stored_tip = codec::parse_tip(&tip)?;
        let expected = lineage
            .advance(crypto, &header, now)
            .map_err(|_| sc::Fault::Corrupt)?;
        require(expected.tip() == stored_tip && expected.context(now).parent_mtp == mtp)?;
        let raw = fetch(height, hash)?;
        require((81..=4_000_000).contains(&raw.len()) && raw.get(..80) == Some(header.as_slice()))?;
        let digest = crypto.sha256d(&raw);
        let parent = height.checked_sub(1).ok_or(sc::Fault::Corrupt)?;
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
            parent,
            namespace: m.namespace,
        };
        let ext = validate(&view, &lineage, anchor, &raw)?;
        require(
            ext.anchor() == anchor
                && ext.parent() == lineage.tip()
                && ext.next() == &expected
                && ext.overwrite() == overwrite
                && ext.digest() == digest,
        )?;
        let (next, changes) = ext.into_parts();
        let undo = utxo::changes(&changes);
        require(utxo::parse_changes(&undo)? == changes)?;
        append::write_changes(&scratch, m.namespace, &changes)?;
        require(update.execute(params![raw, undo, hash])? == 1)?;
        lineage = next;
    }
    // The caller still audits every admission and compares the complete coin set before commit.
    require(db.execute("UPDATE meta SET floor=0 WHERE id=1 AND floor=?1", [floor])? == 1)
}
