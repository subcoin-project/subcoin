use rusqlite::{Connection, OptionalExtension, params};

use crate::{Meta, Result, btc, codec, require, sc};

const MAX_READ_KEYS: usize = 4096;

pub(crate) fn coin(
    db: &Connection,
    namespace: u64,
    k: &btc::OutPoint,
) -> Result<Option<btc::Coin>> {
    raw_coin(db, namespace, k)?
        .as_deref()
        .map(codec::parse_coin)
        .transpose()
}
pub(crate) fn raw_coin(
    db: &Connection,
    namespace: u64,
    k: &btc::OutPoint,
) -> Result<Option<Vec<u8>>> {
    let ns = namespace.to_be_bytes();
    let key = codec::key_bytes(k);
    let mut stmt = db.prepare_cached("SELECT v FROM coins WHERE namespace = ?1 AND k = ?2")?;
    let raw: Option<Vec<u8>> = stmt
        .query_row(params![ns.as_slice(), key.as_slice()], |row| row.get(0))
        .optional()?;
    Ok(raw)
}

pub(crate) fn answer(db: &Connection, m: Meta, q: &sc::Query) -> Result<sc::Value> {
    match q {
        sc::Query::Tip => Ok(sc::Value::Tip),
        sc::Query::Coin(key) => Ok(sc::Value::Coin(coin(db, m.namespace, key)?)),
        sc::Query::Header(height) => Ok(sc::Value::Header(header(db, m, *height)?)),
        sc::Query::Block(_) => Err(sc::Fault::Unsupported.into()),
    }
}

pub(crate) fn validation(db: &Connection, m: Meta, p: &sc::ReadPlan) -> Result<sc::ActiveRead> {
    let keys = p.keys();
    require(keys.len() <= MAX_READ_KEYS)?;
    require(keys.is_sorted_by(|a, b| a < b))?;

    let need = p.need();
    if m.boot == 0
        || m.generation == 0
        || need.boot != m.boot
        || need.view.rules != btc::RulesId::RegtestV31Plain
        || need.view.generation != m.generation
        || need.view.snapshot != m.generation
        || need.view.active != m.tip.hash
    {
        return Ok(sc::ActiveRead {
            request: need.clone(),
            coins: None,
        });
    }

    let mut coins = Vec::with_capacity(keys.len());
    for key in keys {
        coins.push((*key, coin(db, m.namespace, key)?));
    }
    Ok(sc::ActiveRead {
        request: need.clone(),
        coins: Some(coins),
    })
}

pub(crate) fn header(db: &Connection, m: Meta, height: u32) -> Result<Option<btc::Hash>> {
    let mut stmt = db.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
    let raw: Option<Vec<u8>> = stmt
        .query_row(params![i64::from(height)], |row| row.get(0))
        .optional()?;
    if height > m.tip.height {
        require(raw.is_none())?;
        return Ok(None);
    }
    let bytes = raw.ok_or(sc::Fault::Corrupt)?;
    let hash: btc::Hash = bytes.try_into().map_err(|_| sc::Fault::Corrupt)?;
    if height == m.tip.height {
        require(hash == m.tip.hash)?;
    }
    Ok(Some(hash))
}
