use crate::{Meta, Result, append, btc, codec, require, sc, utxo};
use rusqlite::{CachedStatement, Connection, OptionalExtension, params};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;
const MAX_SUFFIX: usize = 16;
const MAX_DELTA_BYTES: usize = 128 * 1024 * 1024;
#[cfg(test)]
const BLOCK_CHARGE: usize = 80 + 32;

#[cfg(test)]
pub(crate) fn publish(
    db: &Connection,
    m: Meta,
    block: &sc::append::Append,
    kind: sc::Kind,
) -> Result<(u64, sc::Tip)> {
    apply_admission(db, m, block, kind, None)
}
pub(crate) fn apply_admission(
    db: &Connection,
    m: Meta,
    block: &sc::append::Append,
    kind: sc::Kind,
    req: Option<sc::Request>,
) -> Result<(u64, sc::Tip)> {
    let apply = match kind {
        sc::Kind::Apply => true,
        sc::Kind::Catalog => false,
        sc::Kind::Prune => return Err(sc::Fault::Unsupported.into()),
        _ => return Err(sc::Fault::Conflict.into()),
    };
    let b = block.branch.as_ref().ok_or(sc::Fault::Corrupt)?;
    require(!db.is_autocommit() && m.network == Some(block.network) && m.generation >= 1)?;
    let next_gen = m.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
    require(work_gt(block.tip.work, m.tip.work) == apply)?;
    if apply {
        crate::fork::check_retained(db, b.fork, block.tip)?;
    }
    let dup: Option<i64> = db
        .prepare_cached("SELECT 1 FROM blocks WHERE hash = ?1")?
        .query_row([block.tip.hash.as_slice()], |r| r.get(0))
        .optional()?;
    let last: i64 = db
        .prepare_cached("SELECT admission FROM blocks ORDER BY admission DESC LIMIT 1")?
        .query_row([], |r| r.get(0))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    require(dup.is_none() && last >= i64::from(m.tip.height))?;
    let admission = last.checked_add(1).ok_or(sc::Fault::Overflow)?;
    let mut charge = 0;
    add_charge(&mut charge, &block.changes, true)?;
    let (tip_blob, undo) = (codec::tip(&block.tip), utxo::changes(&block.changes));
    require(
        tip_blob.len() == 68
            && codec::parse_tip(&tip_blob)? == block.tip
            && undo.len() < MAX_DELTA_BYTES
            && utxo::parse_changes(&undo)? == block.changes,
    )?;
    if block.staged.is_some() {
        require(apply)?;
        validate(db, db, m, block, true, charge)?;
        crate::native_stage::merge(db, m, req.ok_or(sc::Fault::Corrupt)?, block)?;
    } else if apply {
        if b.disconnect.len() > MAX_SUFFIX || b.connect.len() >= MAX_SUFFIX {
            return Err(sc::Fault::Unavailable.into());
        }
        switch(db, db, m, block)?;
    } else {
        validate(db, db, m, block, false, charge)?;
    }
    let parent = b.connect.last().map_or(b.fork.hash, |(t, _)| t.hash);
    require(db.prepare_cached("INSERT INTO blocks (hash, admission, parent, tip, body, undo, rebuilt, overwrite) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)")?
        .execute(params![block.tip.hash.as_slice(), admission, parent.as_slice(), tip_blob.as_slice(), block.raw.as_slice(), undo.as_slice(), i64::from(block.overwrite)])? == 1)?;
    Ok((next_gen, if apply { block.tip } else { m.tip }))
}

pub(crate) fn switch(
    active: &Connection,
    history: &Connection,
    m: Meta,
    block: &sc::append::Append,
) -> Result<()> {
    require(work_gt(block.tip.work, m.tip.work))?;
    if block.overwrite {
        return Err(sc::Fault::Unavailable.into());
    }
    let mut charge = 0;
    add_charge(&mut charge, &block.changes, true)?;
    let (disc_lens, conn_lens) = validate(active, history, m, block, true, charge)?;
    let branch = block.branch.as_ref().ok_or(sc::Fault::Corrupt)?;
    let mut undo_q = history.prepare_cached("SELECT undo FROM blocks WHERE hash = ?1")?;
    let mut del_a = active.prepare_cached("DELETE FROM active WHERE height = ?1 AND hash = ?2")?;
    for (tip, len) in branch.disconnect.iter().zip(disc_lens) {
        let mut ch = load_changes(&mut undo_q, &tip.hash, len, &mut charge, false)?;
        ch.reverse();
        for c in &mut ch {
            std::mem::swap(&mut c.before, &mut c.after);
        }
        append::write_changes(active, m.namespace, &ch)?;
        require(del_a.execute(params![i64::from(tip.height), tip.hash.as_slice()])? == 1)?;
    }
    let mut ins_a =
        active.prepare_cached("INSERT INTO active (height, hash, mtp) VALUES (?1, ?2, ?3)")?;
    for ((tip, mtp), len) in branch.connect.iter().zip(conn_lens) {
        let ch = load_changes(&mut undo_q, &tip.hash, len, &mut charge, true)?;
        append::write_changes(active, m.namespace, &ch)?;
        require(
            ins_a.execute(params![
                i64::from(tip.height),
                tip.hash.as_slice(),
                i64::from(*mtp)
            ])? == 1,
        )?;
    }
    append::write_changes(active, m.namespace, &block.changes)?;
    require(
        ins_a.execute(params![
            i64::from(block.tip.height),
            block.tip.hash.as_slice(),
            i64::from(block.mtp)
        ])? == 1,
    )
}

fn validate(
    active: &Connection,
    history: &Connection,
    m: Meta,
    block: &sc::append::Append,
    need_undo: bool,
    mut undo_budget: usize,
) -> Result<(Vec<usize>, Vec<usize>)> {
    require(!active.is_autocommit() && m.network == Some(block.network) && m.generation >= 1)?;
    let branch = block.branch.as_ref().ok_or(sc::Fault::Corrupt)?;
    require(
        !branch.disconnect.is_empty() && (MIN_RAW_LEN..=MAX_RAW_LEN).contains(&block.raw.len()),
    )?;
    if branch.disconnect.len().saturating_add(branch.connect.len()) > sc::staging::MAX_STEPS {
        return Err(sc::Fault::Unavailable.into());
    }
    let (genesis, fork) = (btc::native::genesis_hash(block.network), branch.fork);
    require(
        fork.height
            .checked_add(u32::try_from(branch.disconnect.len()).map_err(|_| sc::Fault::Corrupt)?)
            == Some(m.tip.height),
    )?;
    let (top_h, top_hash): (i64, Vec<u8>) = active
        .prepare_cached("SELECT height, hash FROM active ORDER BY height DESC LIMIT 1")?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    require(top_h == i64::from(m.tip.height) && top_hash.as_slice() == m.tip.hash.as_slice())?;
    let mut act_q = active.prepare_cached("SELECT hash FROM active WHERE height = ?1")?;
    let mut blk_q = history.prepare_cached(
        "SELECT parent, tip, overwrite, rebuilt, length(undo) FROM blocks WHERE hash = ?1",
    )?;
    let act_h = |q: &mut CachedStatement<'_>, h: u32| -> Result<Vec<u8>> {
        q.query_row([i64::from(h)], |r| r.get(0))
            .optional()?
            .ok_or_else(|| sc::Fault::Corrupt.into())
    };
    require(act_h(&mut act_q, fork.height)?.as_slice() == fork.hash.as_slice())?;
    if fork.height == 0 {
        require(fork.hash == genesis && fork.work != [0; 4])?;
    } else {
        let p = act_h(&mut act_q, fork.height - 1)?;
        check_block(&mut blk_q, fork, &p, false, &mut undo_budget)?;
    }
    let mut disc_lens = Vec::with_capacity(branch.disconnect.len());
    for (i, &tip) in branch.disconnect.iter().enumerate() {
        let parent = branch.disconnect.get(i + 1).copied().unwrap_or(fork);
        require(i > 0 || tip == m.tip)?;
        link_ok(tip, parent, genesis)?;
        require(act_h(&mut act_q, tip.height)?.as_slice() == tip.hash.as_slice())?;
        disc_lens.push(check_block(
            &mut blk_q,
            tip,
            &parent.hash,
            need_undo,
            &mut undo_budget,
        )?);
    }
    let mut prev = fork;
    let mut conn_lens = Vec::with_capacity(branch.connect.len());
    for &(tip, _) in &branch.connect {
        link_ok(tip, prev, genesis)?;
        conn_lens.push(check_block(
            &mut blk_q,
            tip,
            &prev.hash,
            need_undo,
            &mut undo_budget,
        )?);
        prev = tip;
    }
    link_ok(block.tip, prev, genesis)?;
    require(block.tip.hash != m.tip.hash && block.raw.get(4..36) == Some(prev.hash.as_slice()))?;
    require(
        branch
            .connect
            .first()
            .map_or(block.tip.hash, |(t, _)| t.hash)
            != branch.disconnect.last().ok_or(sc::Fault::Corrupt)?.hash,
    )?;
    Ok((disc_lens, conn_lens))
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

fn check_block(
    q: &mut CachedStatement<'_>,
    tip: sc::Tip,
    parent: &[u8],
    need_undo: bool,
    undo_budget: &mut usize,
) -> Result<usize> {
    let (p, t, ow, rb, n): (Vec<u8>, Vec<u8>, i64, i64, i64) = q
        .query_row([tip.hash.as_slice()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    let len = usize::try_from(n).map_err(|_| sc::Fault::Corrupt)?;
    require(p.as_slice() == parent && codec::parse_tip(&t)? == tip)?;
    if need_undo {
        if ow != 0 || rb != 0 || len < 4 {
            return Err(sc::Fault::Unavailable.into());
        }
        *undo_budget = undo_budget
            .checked_add(len)
            .filter(|&b| b < MAX_DELTA_BYTES)
            .ok_or(sc::Fault::Unavailable)?;
    }
    Ok(len)
}

fn load_changes(
    q: &mut CachedStatement<'_>,
    hash: &btc::Hash,
    expected: usize,
    charge: &mut usize,
    connecting: bool,
) -> Result<Vec<btc::Change>> {
    let raw: Vec<u8> = q
        .query_row([hash.as_slice()], |r| r.get(0))
        .optional()?
        .ok_or(sc::Fault::Corrupt)?;
    require(raw.len() == expected)?;
    let ch = utxo::parse_changes(&raw)?;
    add_charge(charge, &ch, connecting)?;
    Ok(ch)
}

fn add_charge(total: &mut usize, changes: &[btc::Change], connecting: bool) -> Result<()> {
    require(
        changes
            .iter()
            .all(|c| c.before.is_some() != c.after.is_some()),
    )?;
    *total = sc::charge_block(*total as u64, changes, connecting)
        .filter(|&n| n < MAX_DELTA_BYTES as u64)
        .ok_or(sc::Fault::Unavailable)? as usize;
    Ok(())
}

fn work_gt(a: sc::Work, b: sc::Work) -> bool {
    a.into_iter().rev().gt(b.into_iter().rev())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StoreError;

    #[test]
    fn catalog_apply_cold_switch_and_bounds() {
        let net = btc::flags::Network::Regtest;
        let genesis = sc::Tip {
            hash: btc::native::genesis_hash(net),
            height: 0,
            work: [2, 0, 0, 0],
        };
        let open = || {
            let mut db = Connection::open_in_memory().unwrap();
            let tx = db.transaction().unwrap();
            crate::schema::initialize(&tx, genesis, Some(net), 1).unwrap();
            let m = crate::schema::meta(&tx).unwrap();
            tx.commit().unwrap();
            (db, m)
        };
        let ((mut db, mut m), (mut scratch, mut sm)) = (open(), open());
        let key = |b: u8| btc::OutPoint {
            txid: [b; 32],
            vout: 0,
        };
        let coin = |h: u32, s: u8| btc::Coin {
            sats: 50,
            height: h,
            coinbase: true,
            script: vec![s],
        };
        let (put, sp) = (
            |k, c| btc::Change {
                key: k,
                before: None,
                after: Some(c),
            },
            |k, c| btc::Change {
                key: k,
                before: Some(c),
                after: None,
            },
        );
        let tip = |id: u8, h: u32, w: u64| sc::Tip {
            hash: [id; 32],
            height: h,
            work: [w, 0, 0, 0],
        };
        let mk = |p: btc::Hash, tip: sc::Tip, ch, mtp, branch| {
            let mut raw = vec![0; MIN_RAW_LEN];
            raw[4..36].copy_from_slice(&p);
            sc::append::Append {
                staged: None,
                network: net,
                tip,
                raw,
                changes: ch,
                overwrite: false,
                mtp,
                branch,
            }
        };
        let (a1, a2, b2t, b3t) = (tip(1, 1, 4), tip(2, 2, 6), tip(12, 2, 6), tip(13, 3, 8));
        let (c1, c2, ct, c3, c4) = (
            coin(1, 0x51),
            coin(2, 0x52),
            coin(2, 0x53),
            coin(2, 0x54),
            coin(3, 0x55),
        );
        for blk in [
            mk(genesis.hash, a1, vec![put(key(1), c1.clone())], 10, None),
            mk(
                a1.hash,
                a2,
                vec![
                    sp(key(1), c1.clone()),
                    put(key(9), ct.clone()),
                    sp(key(9), ct),
                    put(key(2), c2.clone()),
                ],
                20,
                None,
            ),
        ] {
            for (c, meta) in [(&mut db, &mut m), (&mut scratch, &mut sm)] {
                let tx = c.transaction().unwrap();
                (meta.generation, meta.tip) = append::publish(&tx, *meta, &blk).unwrap();
                tx.commit().unwrap();
            }
        }
        scratch.execute("DELETE FROM blocks", []).unwrap();
        let b2 = mk(
            a1.hash,
            b2t,
            vec![sp(key(1), c1), put(key(3), c3.clone())],
            22,
            Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a2],
                connect: vec![],
            }),
        );
        let tx = db.transaction().unwrap();
        assert!(
            publish(
                &tx,
                m,
                &mk(a2.hash, tip(9, 3, 8), vec![], 30, None),
                sc::Kind::Apply
            )
            .is_err()
                && publish(&tx, m, &b2, sc::Kind::Stage).is_err()
                && publish(&tx, m, &b2, sc::Kind::Apply).is_err()
        );
        assert_eq!(
            publish(&tx, m, &b2, sc::Kind::Catalog).unwrap(),
            (m.generation + 1, a2)
        );
        m.generation += 1;
        assert!(
            publish(&tx, m, &b2, sc::Kind::Catalog).is_err()
                && crate::read::raw_coin(&tx, m.namespace, &key(2)).unwrap()
                    == Some(utxo::coin(&c2))
                && crate::read::raw_coin(&tx, m.namespace, &key(3))
                    .unwrap()
                    .is_none()
        );
        tx.commit().unwrap();
        let b3 = mk(
            b2t.hash,
            b3t,
            vec![put(key(4), c4.clone())],
            33,
            Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a2],
                connect: vec![(b2t, 22)],
            }),
        );
        let tx = db.transaction().unwrap();
        let mut ow = mk(b2t.hash, b3t, vec![], 33, b3.branch.clone());
        ow.overwrite = true;
        let bad_fork = mk(
            a2.hash,
            b3t,
            vec![],
            33,
            Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a2],
                connect: vec![(a2, 20)],
            }),
        );
        let big_d = mk(
            b2t.hash,
            b3t,
            vec![],
            33,
            Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a2; MAX_SUFFIX + 1],
                connect: vec![],
            }),
        );
        let big_c = mk(
            b2t.hash,
            b3t,
            vec![],
            33,
            Some(sc::append::Branch {
                fork: a1,
                disconnect: vec![a2],
                connect: vec![(b2t, 22); MAX_SUFFIX],
            }),
        );
        assert!(
            publish(&tx, m, &b3, sc::Kind::Catalog).is_err()
                && publish(&tx, m, &bad_fork, sc::Kind::Apply).is_err()
        );
        for bad in [&ow, &big_d, &big_c] {
            assert!(matches!(
                publish(&tx, m, bad, sc::Kind::Apply),
                Err(StoreError::Fault(sc::Fault::Unavailable))
            ));
        }
        assert_eq!(
            publish(&tx, m, &b3, sc::Kind::Apply).unwrap(),
            (m.generation + 1, b3t)
        );
        tx.commit().unwrap();
        let expect = (None, Some(utxo::coin(&c3)), Some(utxo::coin(&c4)));
        let coins = |c: &Connection, ns| {
            (
                crate::read::raw_coin(c, ns, &key(2)).unwrap(),
                crate::read::raw_coin(c, ns, &key(3)).unwrap(),
                crate::read::raw_coin(c, ns, &key(4)).unwrap(),
            )
        };
        assert_eq!(coins(&db, m.namespace), expect);
        let top: (Vec<u8>, i64) = db
            .query_row("SELECT hash, mtp FROM active WHERE height = 3", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((top.0.as_slice(), top.1), (b3t.hash.as_slice(), 33));
        {
            let stx = scratch.transaction().unwrap();
            stx.execute("DELETE FROM coins", []).unwrap();
            assert!(switch(&stx, &db, sm, &b3).is_err());
            stx.rollback().unwrap();
        }
        {
            let stx = scratch.transaction().unwrap();
            switch(&stx, &db, sm, &b3).unwrap();
            assert_eq!(coins(&stx, sm.namespace), expect);
            stx.rollback().unwrap();
        }
        for sql in [
            "UPDATE blocks SET overwrite=1 WHERE hash=?1",
            "UPDATE blocks SET overwrite=0, rebuilt=1 WHERE hash=?1",
        ] {
            db.execute(sql, [a2.hash.as_slice()]).unwrap();
            let stx = scratch.transaction().unwrap();
            assert!(matches!(
                switch(&stx, &db, sm, &b3),
                Err(StoreError::Fault(sc::Fault::Unavailable))
            ));
            stx.rollback().unwrap();
        }
        db.execute(
            "UPDATE blocks SET rebuilt=0 WHERE hash=?1",
            [a2.hash.as_slice()],
        )
        .unwrap();
        let mut q = db
            .prepare_cached(
                "SELECT parent, tip, overwrite, rebuilt, length(undo) FROM blocks WHERE hash = ?1",
            )
            .unwrap();
        assert!(
            matches!(
                check_block(&mut q, a2, &a1.hash, true, &mut (MAX_DELTA_BYTES - 4)),
                Err(StoreError::Fault(sc::Fault::Unavailable))
            ) && matches!(
                add_charge(&mut (MAX_DELTA_BYTES - BLOCK_CHARGE), &[], true),
                Err(StoreError::Fault(sc::Fault::Unavailable))
            )
        );
    }
}
