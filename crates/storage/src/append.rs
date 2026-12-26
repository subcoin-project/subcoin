use crate::{Meta, Result, btc, codec, require, sc, utxo};
use rusqlite::{Connection, OptionalExtension, params};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;

pub(crate) fn publish(
    db: &Connection,
    m: Meta,
    block: &sc::append::Append,
) -> Result<(u64, sc::Tip)> {
    publish_inner(db, m, block, true)
}

pub(crate) fn publish_metadata(
    db: &Connection,
    m: Meta,
    block: &sc::append::Append,
) -> Result<(u64, sc::Tip)> {
    publish_inner(db, m, block, false)
}

fn publish_inner(
    db: &Connection,
    m: Meta,
    block: &sc::append::Append,
    write_coins: bool,
) -> Result<(u64, sc::Tip)> {
    require(!db.is_autocommit() && m.network == Some(block.network))?;
    let next_gen = m.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
    let next_h = m.tip.height.checked_add(1).ok_or(sc::Fault::Overflow)?;
    require(block.tip.height == next_h && block.tip.hash != m.tip.hash)?;
    require((MIN_RAW_LEN..=MAX_RAW_LEN).contains(&block.raw.len()))?;
    require(block.raw.get(4..36) == Some(m.tip.hash.as_slice()))?;
    let genesis = btc::genesis_hash(block.network);
    require(block.tip.hash != genesis)?;
    let mut active_at = db.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
    let (top_h, top_hash): (i64, Vec<u8>) = db
        .prepare_cached("SELECT height, hash FROM active ORDER BY height DESC LIMIT 1")?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    require(top_h == i64::from(m.tip.height) && top_hash.as_slice() == m.tip.hash.as_slice())?;
    let mut blk_by_hash =
        db.prepare_cached("SELECT admission, parent, tip FROM blocks WHERE hash = ?1")?;
    let max_adm: Option<i64> = db
        .prepare_cached("SELECT admission FROM blocks ORDER BY admission DESC LIMIT 1")?
        .query_row([], |r| r.get(0))
        .optional()?;
    if m.tip.height > 0 {
        let (p_adm, p_parent, p_tip): (i64, Vec<u8>, Vec<u8>) = blk_by_hash
            .query_row([m.tip.hash.as_slice()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or(sc::Fault::Corrupt)?;
        let prev_h = m.tip.height.checked_sub(1).ok_or(sc::Fault::Corrupt)?;
        let prev_hash: Vec<u8> = active_at
            .query_row([i64::from(prev_h)], |r| r.get(0))
            .optional()?
            .ok_or(sc::Fault::Corrupt)?;
        require(p_parent.as_slice() == prev_hash.as_slice() && codec::parse_tip(&p_tip)? == m.tip)?;
        let last = max_adm.ok_or(sc::Fault::Corrupt)?;
        require(p_adm >= 1 && p_adm <= last && last >= i64::from(m.tip.height))?;
    }
    let admission = max_adm
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(sc::Fault::Overflow)?;
    let tip_blob = codec::tip(&block.tip);
    require(tip_blob.len() == 68)?;
    let undo = utxo::changes(&block.changes);
    require(!undo.is_empty())?;
    require(db.prepare_cached("INSERT INTO blocks (hash, admission, parent, tip, body, undo, rebuilt, overwrite) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)")?
        .execute(params![block.tip.hash.as_slice(), admission, m.tip.hash.as_slice(), tip_blob.as_slice(), block.raw.as_slice(), undo.as_slice(), i64::from(block.overwrite)])? == 1)?;
    require(
        db.prepare_cached("INSERT INTO active (height, hash, mtp) VALUES (?1, ?2, ?3)")?
            .execute(params![
                i64::from(block.tip.height),
                block.tip.hash.as_slice(),
                i64::from(block.mtp)
            ])?
            == 1,
    )?;
    if write_coins {
        write_changes(db, m.namespace, &block.changes)?;
    }
    Ok((next_gen, block.tip))
}

pub(crate) fn write_changes(
    db: &Connection,
    namespace: u64,
    changes: &[btc::Change],
) -> Result<()> {
    if !changes.is_empty() {
        let ns = namespace.to_be_bytes();
        let mut del =
            db.prepare_cached("DELETE FROM coins WHERE namespace = ?1 AND k = ?2 AND v = ?3")?;
        let mut ins =
            db.prepare_cached("INSERT OR IGNORE INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)")?;
        for ch in changes {
            let k = codec::key_bytes(&ch.key);
            match (&ch.before, &ch.after) {
                (Some(b), None) => require(
                    del.execute(params![
                        ns.as_slice(),
                        k.as_slice(),
                        encode_coin(b)?.as_slice()
                    ])? == 1,
                )?,
                (None, Some(a)) => require(
                    ins.execute(params![
                        ns.as_slice(),
                        k.as_slice(),
                        encode_coin(a)?.as_slice()
                    ])? == 1,
                )?,
                _ => return Err(sc::Fault::Corrupt.into()),
            }
        }
    }
    Ok(())
}

fn encode_coin(c: &btc::Coin) -> Result<Vec<u8>> {
    let raw = utxo::coin(c);
    require(!raw.is_empty())?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_is_ordered_and_rolled_back_on_late_conflict() {
        let mut db = Connection::open_in_memory().unwrap();
        let tx = db.transaction().unwrap();
        let network = btc::flags::Network::Regtest;
        let genesis = sc::Tip {
            hash: btc::genesis_hash(network),
            height: 0,
            work: [2, 0, 0, 0],
        };
        crate::schema::initialize(&tx, genesis, Some(network), 1).unwrap();
        let mut m = crate::schema::meta(&tx).unwrap();
        tx.commit().unwrap();
        let key = btc::OutPoint {
            txid: [0xaa; 32],
            vout: 0,
        };
        let old = btc::Coin {
            sats: 50,
            height: 1,
            coinbase: true,
            script: vec![0x21; 67],
        };
        let new = btc::Coin {
            height: 3,
            ..old.clone()
        };
        let put = |coin: btc::Coin| btc::Change {
            key,
            before: None,
            after: Some(coin),
        };
        let spend = btc::Change {
            key,
            before: Some(old.clone()),
            after: None,
        };
        let block = |tip: sc::Tip, h: u8, changes| {
            let mut raw = vec![0; 81];
            raw[4..36].copy_from_slice(&tip.hash);
            sc::append::Append {
                staged: None,
                branch: None,
                network,
                tip: sc::Tip {
                    hash: [h; 32],
                    height: u32::from(h),
                    work: [2 + 2 * u64::from(h), 0, 0, 0],
                },
                raw,
                changes,
                overwrite: h == 3,
                mtp: u32::from(h) + 1,
            }
        };
        for (h, changes) in [(1, vec![put(old.clone())]), (2, vec![])] {
            let tx = db.transaction().unwrap();
            (m.generation, m.tip) = publish(&tx, m, &block(m.tip, h, changes)).unwrap();
            tx.commit().unwrap();
        }
        let pair = vec![spend.clone(), put(new.clone())];
        let mut fail = pair.clone();
        fail.push(spend);
        let tx = db.transaction().unwrap();
        assert!(publish(&tx, m, &block(m.tip, 3, fail)).is_err());
        assert_eq!(
            crate::read::raw_coin(&tx, m.namespace, &key).unwrap(),
            Some(utxo::coin(&new))
        );
        tx.rollback().unwrap();
        assert_eq!(
            crate::read::raw_coin(&db, m.namespace, &key).unwrap(),
            Some(utxo::coin(&old))
        );
        let tx = db.transaction().unwrap();
        publish(&tx, m, &block(m.tip, 3, pair.clone())).unwrap();
        let undo: Vec<u8> = tx
            .query_row("SELECT undo FROM blocks WHERE admission=3", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(utxo::parse_changes(&undo).unwrap(), pair);
        tx.commit().unwrap();
    }
}
