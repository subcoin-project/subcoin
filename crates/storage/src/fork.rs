use crate::{Meta, Result, btc, codec, read, require, sc, utxo};
use rusqlite::{Connection, OptionalExtension};
use sc::{Fault, Tip, append::Branch, lineage::Lineage, native_overlay::Delta};

pub(crate) struct Fork {
    pub parent: Lineage,
    pub path: Branch,
    pub delta: Delta,
}

impl crate::HistoricalReads<'_> {
    /// Check retention on the same pinned branch before authorizing any staging writes.
    pub fn check_candidate(&self, child: Tip) -> Result<()> {
        let path = &self.fork.ok_or(Fault::Unsupported)?.path;
        let active = *path.disconnect.first().ok_or(Fault::Corrupt)?;
        if sc::native_route::wins(active, child) {
            check_retained(self.history, path.fork, child)?;
        }
        Ok(())
    }
}

pub(crate) fn check_retained(db: &Connection, fork: Tip, child: Tip) -> Result<()> {
    let floor = crate::prune::floor(db)?;
    if fork.height < floor || floor > child.height.saturating_sub(sc::retention::RETAIN) {
        return Err(Fault::Unavailable.into());
    }
    Ok(())
}

fn lookup(db: &Connection, genesis: Tip, hash: btc::Hash, limit: u64) -> Result<Tip> {
    if hash == genesis.hash {
        return Ok(genesis);
    }
    let bytes: Vec<u8> = db
        .query_row(
            "SELECT tip FROM blocks WHERE hash=?1 AND admission<?2",
            rusqlite::params![hash.as_slice(), limit],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Fault::Unavailable)?;
    let tip = codec::parse_tip(&bytes)?;
    require(tip.hash == hash && tip.height > 0)?;
    Ok(tip)
}

fn parent(db: &Connection, genesis: Tip, tip: Tip, limit: u64) -> Result<Tip> {
    let hash: Vec<u8> = db.query_row(
        "SELECT parent FROM blocks WHERE hash=?1 AND admission<?2",
        rusqlite::params![tip.hash.as_slice(), limit],
        |r| r.get(0),
    )?;
    lookup(
        db,
        genesis,
        hash.try_into().map_err(|_| Fault::Corrupt)?,
        limit,
    )
}

fn advance(
    db: &Connection,
    crypto: &impl btc::Crypto,
    prev: &Lineage,
    tip: Tip,
    now: u64,
) -> Result<Lineage> {
    let raw: Vec<u8> = db.query_row(
        "SELECT substr(body,1,80) FROM blocks WHERE hash=?1",
        [tip.hash.as_slice()],
        |r| r.get(0),
    )?;
    let next = prev
        .advance(
            crypto,
            raw.as_slice().try_into().map_err(|_| Fault::Corrupt)?,
            now,
        )
        .map_err(|_| Fault::Corrupt)?;
    require(next.tip() == tip)?;
    Ok(next)
}

pub(crate) fn coin(db: &Connection, ns: u64, k: &btc::OutPoint) -> Result<Option<btc::Coin>> {
    read::raw_coin(db, ns, k)?
        .as_deref()
        .map(utxo::parse_coin)
        .transpose()
}

// Recovery may read only previously audited ancestors, never a later admission.
pub(crate) fn reconstruct(
    active: &Connection,
    history: &Connection,
    m: Meta,
    crypto: &impl btc::Crypto,
    hash: btc::Hash,
    now: u64,
) -> Result<Fork> {
    let network = m.network.ok_or(Fault::Unsupported)?;
    let mut lineage = Lineage::genesis(crypto, network, Lineage::genesis_bytes(network))
        .map_err(|_| Fault::Corrupt)?;
    let genesis = lineage.tip();
    let target = lookup(history, genesis, hash, m.generation)?;
    let floor = crate::prune::floor(history)?;
    let mut hops = 0;
    let route = sc::native_route::route(m.tip, target, genesis.hash, |tip| {
        if tip.height <= floor {
            return Err(Fault::Unavailable);
        }
        hops += 1;
        if hops > sc::staging::MAX_STEPS {
            return Err(Fault::Unsupported);
        }
        parent(history, genesis, tip, m.generation).map_err(|_| Fault::Corrupt)
    })?;
    if route.disconnect.is_empty() {
        return Err(Fault::Unsupported.into());
    }
    let mut ancestors =
        active.prepare("SELECT hash FROM active WHERE height BETWEEN 1 AND ?1 ORDER BY height")?;
    let mut rows = ancestors.query([route.fork.height])?;
    while let Some(row) = rows.next()? {
        let h: Vec<u8> = row.get(0)?;
        let tip = lookup(
            history,
            genesis,
            h.try_into().map_err(|_| Fault::Corrupt)?,
            m.generation,
        )?;
        lineage = advance(history, crypto, &lineage, tip, now)?;
    }
    require(lineage.tip() == route.fork)?;
    let mut delta = Delta::default();
    let mut base = |key: &btc::OutPoint| coin(active, m.namespace, key).map_err(|_| Fault::Corrupt);
    let mut remaining = 134_217_728u64;
    let mut charged = 0;
    let mut connect = Vec::new();
    for (undo, tip) in route
        .disconnect
        .iter()
        .map(|t| (true, *t))
        .chain(route.connect.iter().map(|t| (false, *t)))
    {
        let (len, overwrite, pruned): (u64, bool, bool) = history.query_row(
            "SELECT length(undo)+length(body),overwrite,pruned FROM blocks WHERE hash=?1",
            [tip.hash.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if pruned {
            return Err(Fault::Unavailable.into());
        }
        if overwrite || len >= remaining {
            return Err(Fault::Unsupported.into());
        }
        remaining -= len;
        let raw: Vec<u8> = history.query_row(
            "SELECT undo FROM blocks WHERE hash=?1",
            [tip.hash.as_slice()],
            |r| r.get(0),
        )?;
        let changes = utxo::parse_changes(&raw)?;
        charged = sc::charge_block(charged, &changes, !undo)
            .filter(|&n| n < 134_217_728)
            .ok_or(Fault::Unsupported)?;
        if undo {
            let h: Vec<u8> = active.query_row(
                "SELECT hash FROM active WHERE height=?1",
                [tip.height],
                |r| r.get(0),
            )?;
            require(h == tip.hash)?;
            delta.disconnect(&changes, &mut base)?;
        } else {
            lineage = advance(history, crypto, &lineage, tip, now)?;
            delta.connect(&changes, &mut base)?;
            connect.push((tip, lineage.context(now).parent_mtp));
        }
    }
    require(lineage.tip() == target)?;
    Ok(Fork {
        parent: lineage,
        path: Branch {
            fork: route.fork,
            disconnect: route.disconnect,
            connect,
        },
        delta,
    })
}
