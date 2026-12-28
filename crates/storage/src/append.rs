use crate::segments::{NativeBlockInsert, SegmentStore};
use crate::{Meta, Result, btc, codec, require, sc, segments, utxo};
use rusqlite::{Connection, OptionalExtension, params};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;

pub(crate) fn publish(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    block: &sc::append::Append,
) -> Result<(u64, sc::Tip)> {
    publish_inner(db, segs, m, block, true)
}

pub(crate) fn publish_metadata(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    block: &sc::append::Append,
) -> Result<(u64, sc::Tip)> {
    publish_inner(db, segs, m, block, false)
}

pub(crate) fn publish_batch(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    batch: &sc::append::AppendBatch,
    write_coins: bool,
) -> Result<Vec<sc::Outcome>> {
    require(!db.is_autocommit() && m.network == Some(batch.network))?;
    require(!batch.items.is_empty() && batch.items.len() <= sc::append::MAX_DIRECT_BATCH_BLOCKS)?;

    let (top_h, top_hash): (i64, Vec<u8>) = db
        .prepare_cached("SELECT height, hash FROM active ORDER BY height DESC LIMIT 1")?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    require(top_h == i64::from(m.tip.height) && top_hash.as_slice() == m.tip.hash.as_slice())?;

    let max_adm: Option<i64> = db
        .prepare_cached("SELECT admission FROM blocks ORDER BY admission DESC LIMIT 1")?
        .query_row([], |r| r.get(0))
        .optional()?;
    if m.tip.height > 0 {
        let (p_adm, p_parent, p_tip): (i64, Vec<u8>, Vec<u8>) = db
            .prepare_cached("SELECT admission, parent, tip FROM blocks WHERE hash = ?1")?
            .query_row([m.tip.hash.as_slice()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or(sc::Fault::Corrupt)?;
        let prev_h = m.tip.height.checked_sub(1).ok_or(sc::Fault::Corrupt)?;
        let prev_hash: Vec<u8> = db
            .prepare_cached("SELECT hash FROM active WHERE height = ?1")?
            .query_row([i64::from(prev_h)], |r| r.get(0))
            .optional()?
            .ok_or(sc::Fault::Corrupt)?;
        require(p_parent.as_slice() == prev_hash.as_slice() && codec::parse_tip(&p_tip)? == m.tip)?;
        let last = max_adm.ok_or(sc::Fault::Corrupt)?;
        require(p_adm >= 1 && p_adm <= last && last >= i64::from(m.tip.height))?;
    }

    let genesis = btc::genesis_hash(batch.network);
    let mut cur_tip = m.tip;
    let mut cur_gen = m.generation;
    let mut cur_seq = m.seq;
    let mut cur_adm = max_adm.unwrap_or(0);

    let mut tip_blobs: Vec<Vec<u8>> = Vec::with_capacity(batch.items.len());
    let mut undos: Vec<Vec<u8>> = Vec::with_capacity(batch.items.len());
    let mut parents: Vec<btc::Hash> = Vec::with_capacity(batch.items.len());
    let mut admissions: Vec<i64> = Vec::with_capacity(batch.items.len());
    let mut outcomes: Vec<sc::Outcome> = Vec::with_capacity(batch.items.len());

    for (idx, item) in batch.items.iter().enumerate() {
        let expected_seq = if idx == 0 {
            cur_seq
        } else {
            cur_seq.checked_add(1).ok_or(sc::Fault::Overflow)?
        };
        let next_gen = cur_gen.checked_add(1).ok_or(sc::Fault::Overflow)?;
        let next_h = cur_tip.height.checked_add(1).ok_or(sc::Fault::Overflow)?;
        require(
            item.request.kind == sc::Kind::Apply
                && item.request.sequence == expected_seq
                && item.request.generation == cur_gen
                && item.request.base == cur_tip,
        )?;
        require(
            item.tip.height == next_h && item.tip.hash != cur_tip.hash && item.tip.hash != genesis,
        )?;
        require((MIN_RAW_LEN..=MAX_RAW_LEN).contains(&item.raw.len()))?;
        let header: &[u8; 80] = item
            .raw
            .get(..80)
            .and_then(|s| s.try_into().ok())
            .ok_or(sc::Fault::Corrupt)?;
        require(header[4..36] == cur_tip.hash)?;

        cur_adm = cur_adm.checked_add(1).ok_or(sc::Fault::Overflow)?;
        let tip_blob = codec::tip(&item.tip);
        require(tip_blob.len() == 68)?;
        let undo = utxo::changes(&item.changes);
        require(!undo.is_empty())?;

        parents.push(cur_tip.hash);
        admissions.push(cur_adm);
        tip_blobs.push(tip_blob);
        undos.push(undo);
        outcomes.push(sc::Outcome {
            request: item.request,
            kind: sc::Kind::Apply,
            generation: next_gen,
            tip: item.tip,
        });

        cur_seq = expected_seq;
        cur_gen = next_gen;
        cur_tip = item.tip;
    }

    let inserts: Vec<NativeBlockInsert<'_>> = batch
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| NativeBlockInsert {
            hash: &item.tip.hash,
            admission: admissions[i],
            height: item.tip.height,
            parent: &parents[i],
            tip_blob: &tip_blobs[i],
            header: item.raw[..80]
                .try_into()
                .expect("header length validated above"),
            lineage_ctx: &item.lineage_ctx,
            body: &item.raw,
            undo: &undos[i],
            overwrite: item.overwrite,
        })
        .collect();
    segments::insert_native_block_batch(db, segs, &inserts)?;

    {
        let mut ins_act =
            db.prepare_cached("INSERT INTO active (height, hash, mtp) VALUES (?1, ?2, ?3)")?;
        for item in &batch.items {
            require(
                ins_act.execute(params![
                    i64::from(item.tip.height),
                    item.tip.hash.as_slice(),
                    i64::from(item.mtp),
                ])? == 1,
            )?;
        }
    }

    if write_coins {
        for item in &batch.items {
            write_changes(db, m.namespace, &item.changes)?;
        }
        let last = batch.items.last().ok_or(sc::Fault::Corrupt)?;
        require(
            db.prepare_cached(
                "UPDATE meta SET coins_synced = 1, coins_height = ?1, coins_hash = ?2 WHERE id = 1",
            )?
            .execute(params![
                i64::from(last.tip.height),
                last.tip.hash.as_slice(),
            ])? == 1,
        )?;
    } else {
        require(
            db.prepare_cached("UPDATE meta SET coins_synced = 0 WHERE id = 1")?
                .execute([])?
                == 1,
        )?;
    }
    Ok(outcomes)
}

fn publish_inner(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    block: &sc::append::Append,
    write_coins: bool,
) -> Result<(u64, sc::Tip)> {
    require(!db.is_autocommit() && m.network == Some(block.network))?;
    let next_gen = m.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
    let next_h = m.tip.height.checked_add(1).ok_or(sc::Fault::Overflow)?;
    require(block.tip.height == next_h && block.tip.hash != m.tip.hash)?;
    require((MIN_RAW_LEN..=MAX_RAW_LEN).contains(&block.raw.len()))?;
    let header: &[u8; 80] = block
        .raw
        .get(..80)
        .and_then(|s| s.try_into().ok())
        .ok_or(sc::Fault::Corrupt)?;
    require(header[4..36] == m.tip.hash)?;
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
    segments::insert_native_block(
        db,
        segs,
        &NativeBlockInsert {
            hash: &block.tip.hash,
            admission,
            height: block.tip.height,
            parent: &m.tip.hash,
            tip_blob: &tip_blob,
            header,
            lineage_ctx: &block.lineage_ctx,
            body: &block.raw,
            undo: &undo,
            overwrite: block.overwrite,
        },
    )?;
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
        require(
            db.prepare_cached(
                "UPDATE meta SET coins_synced = 1, coins_height = ?1, coins_hash = ?2 WHERE id = 1",
            )?
            .execute(params![
                i64::from(block.tip.height),
                block.tip.hash.as_slice()
            ])? == 1,
        )?;
    } else {
        require(
            db.prepare_cached("UPDATE meta SET coins_synced = 0 WHERE id = 1")?
                .execute([])?
                == 1,
        )?;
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
        let segs = SegmentStore::temp();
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
                lineage_ctx: [1; sc::lineage::CONTEXT_BYTES],
            }
        };
        for (h, changes) in [(1, vec![put(old.clone())]), (2, vec![])] {
            let tx = db.transaction().unwrap();
            (m.generation, m.tip) = publish(&tx, &segs, m, &block(m.tip, h, changes)).unwrap();
            m.coins_height = m.tip.height;
            m.coins_hash = m.tip.hash;
            tx.commit().unwrap();
        }
        let pair = vec![spend.clone(), put(new.clone())];
        let mut fail = pair.clone();
        fail.push(spend);
        let tx = db.transaction().unwrap();
        assert!(publish(&tx, &segs, m, &block(m.tip, 3, fail)).is_err());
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
        let blk3 = block(m.tip, 3, pair.clone());
        publish(&tx, &segs, m, &blk3).unwrap();
        let undo = segments::read_block_undo(&tx, &segs, &blk3.tip.hash).unwrap();
        assert_eq!(utxo::parse_changes(&undo).unwrap(), pair);
        tx.commit().unwrap();
    }
}
