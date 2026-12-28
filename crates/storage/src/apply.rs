use rusqlite::{Connection, OptionalExtension, params};

use crate::{Meta, Result, btc, codec, read, require, sc};

pub(crate) fn publish(db: &Connection, m: Meta, write: &sc::Write) -> Result<(u64, sc::Tip)> {
    match write {
        sc::Write::Apply(permit) if permit.payload().rebuild => {
            crate::rebuild::publish(db, m, permit.payload(), permit.ticket().request)
        }
        sc::Write::Apply(permit) => {
            apply_activation(db, m, permit.ticket().request, permit.payload())
        }
        sc::Write::Catalog(permit) => {
            apply_catalog(db, m, permit.ticket().request, permit.payload())
        }
        sc::Write::Stage(permit) => apply_stage(db, m, permit.ticket().request, permit.payload()),
        sc::Write::Cancel(_)
        | sc::Write::Prune(_)
        | sc::Write::Reserve(_)
        | sc::Write::AdvanceBranch(_)
        | sc::Write::Extend(_)
        | sc::Write::ExtendBatch(_)
        | sc::Write::ReserveExtension(_) => Err(sc::Fault::Corrupt.into()),
    }
}

fn apply_catalog(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    block: &sc::Block,
) -> Result<(u64, sc::Tip)> {
    require(req.kind == sc::Kind::Catalog)?;
    require(req.generation == m.generation && req.base == m.tip)?;
    require((1..=255).contains(&m.generation))?;
    let next_gen = m.generation.checked_add(1).ok_or(sc::Fault::Corrupt)?;

    let genesis = verify_active(db, m)?;
    validate_new_block(db, m.generation, &genesis, block)?;
    if block.tip.height == 1 {
        require(block.parent == genesis)?;
    } else {
        let parent = load_block(db, &block.parent, m.generation)?;
        require(parent.tip.height == block.tip.height - 1)?;
        if parent.tip.height == 1 {
            require(parent.parent == genesis)?;
        }
    }

    let undo = encode_changes(&block.changes)?;
    insert_block(db, m.generation, block, &undo, false)?;
    db.execute("DELETE FROM staging", [])?;
    Ok((next_gen, m.tip))
}

fn apply_stage(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    stage: &sc::Stage,
) -> Result<(u64, sc::Tip)> {
    require(req.kind == sc::Kind::Stage)?;
    require(req.generation == m.generation && req.base == m.tip)?;
    require((1..=255).contains(&m.generation))?;
    require(stage.cursor <= 254)?;

    let job = stage.namespace;
    let expected_seq = job
        .checked_add(u64::from(stage.cursor))
        .ok_or(sc::Fault::Corrupt)?;
    require(req.sequence == expected_seq)?;

    let genesis = if stage.rebuild {
        btc::REGTEST_GENESIS_HASH
    } else {
        verify_active(db, m)?
    };
    require(stage.target != genesis && stage.step.hash != genesis)?;
    let delta = encode_changes(&stage.step.changes)?;

    if stage.rebuild {
        crate::rebuild::stage(db, m, stage)?;
    } else if stage.step.hash == stage.target {
        require(!block_exists(db, &stage.step.hash)?)?;
        require(active_height_of(db, &stage.step.hash)?.is_none())?;
    } else {
        let stored = load_block(db, &stage.step.hash, m.generation)?;
        if active_height_of(db, &stage.step.hash)?.is_some() {
            require(is_inverse(&stored.changes, &stage.step.changes))?;
        } else {
            require(stored.changes == stage.step.changes)?;
        }
    }

    let job_blob = job.to_be_bytes();
    let base_blob = encode_tip(&req.base)?;
    let gen_blob = req.generation.to_be_bytes();

    if stage.cursor == 0 {
        db.execute("DELETE FROM staging", [])?;
    } else {
        // Each cursor extends exactly its predecessor. Final apply checks the full sequence.
        let previous:bool=db.query_row(
            "SELECT EXISTS(SELECT 1 FROM staging WHERE job=?1 AND cursor=?2 AND base=?3 AND generation=?4 AND target=?5 AND hash<>target)",
            params![job_blob,stage.cursor-1,base_blob,gen_blob,stage.target],
            |r|r.get(0))?;
        require(previous)?;
    }

    let inserted = db.execute(
        "INSERT INTO staging (job, cursor, base, generation, target, hash, delta) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            job_blob.as_slice(),
            i64::from(stage.cursor),
            base_blob.as_slice(),
            gen_blob.as_slice(),
            stage.target.as_slice(),
            stage.step.hash.as_slice(),
            delta.as_slice(),
        ],
    )?;
    require(inserted == 1)?;
    Ok((m.generation, m.tip))
}

fn apply_activation(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    act: &sc::Activation,
) -> Result<(u64, sc::Tip)> {
    require(req.kind == sc::Kind::Apply)?;
    require(req.generation == m.generation && req.base == m.tip)?;
    require((1..=255).contains(&m.generation))?;
    let next_gen = m.generation.checked_add(1).ok_or(sc::Fault::Corrupt)?;

    let genesis = verify_active(db, m)?;
    let fork_height = active_height_of(db, &act.route.fork)?.ok_or(sc::Fault::Corrupt)?;
    if fork_height > 0 {
        let fork_block = load_block(db, &act.route.fork, m.generation)?;
        require(fork_block.tip.height == fork_height)?;
        require(fork_block.parent == active_hash_at(db, fork_height - 1)?)?;
    } else {
        require(act.route.fork == genesis)?;
    }

    let disc_u32 = m
        .tip
        .height
        .checked_sub(fork_height)
        .ok_or(sc::Fault::Corrupt)?;
    let disc_len = usize::try_from(disc_u32).map_err(|_| sc::Fault::Corrupt)?;
    require(act.route.disconnect.len() == disc_len)?;

    let conn_len = act.route.connect.len();
    require(conn_len >= 1)?;
    let conn_u32 = u32::try_from(conn_len).map_err(|_| sc::Fault::Corrupt)?;
    let new_height = fork_height
        .checked_add(conn_u32)
        .ok_or(sc::Fault::Corrupt)?;
    require(new_height <= 149 && new_height == act.block.tip.height)?;

    let total_steps = disc_len.checked_add(conn_len).ok_or(sc::Fault::Corrupt)?;
    require(total_steps <= 255 && act.steps.len() == total_steps)?;

    if let (Some(last_disc), Some(first_conn)) =
        (act.route.disconnect.last(), act.route.connect.first())
    {
        require(last_disc != first_conn)?;
    }
    require(act.route.connect.last() == Some(&act.block.tip.hash))?;

    validate_new_block(db, m.generation, &genesis, &act.block)?;

    let (disc_steps, conn_steps) = act
        .steps
        .split_at_checked(disc_len)
        .ok_or(sc::Fault::Corrupt)?;

    let mut step_deltas = Vec::with_capacity(total_steps);

    for (i, (&hash, step)) in act.route.disconnect.iter().zip(disc_steps).enumerate() {
        let i_u32 = u32::try_from(i).map_err(|_| sc::Fault::Corrupt)?;
        let height = m.tip.height.checked_sub(i_u32).ok_or(sc::Fault::Corrupt)?;
        require(height >= 1 && step.hash == hash)?;
        require(active_hash_at(db, height)? == hash)?;

        let stored = load_block(db, &hash, m.generation)?;
        let expected_parent = act
            .route
            .disconnect
            .get(i + 1)
            .copied()
            .unwrap_or(act.route.fork);
        require(stored.tip.height == height && stored.parent == expected_parent)?;
        require(is_inverse(&stored.changes, &step.changes))?;
        step_deltas.push(encode_changes(&step.changes)?);
    }

    let mut expected_parent = act.route.fork;
    for (j, (&hash, step)) in act.route.connect.iter().zip(conn_steps).enumerate() {
        let j_u32 = u32::try_from(j).map_err(|_| sc::Fault::Corrupt)?;
        let height = fork_height
            .checked_add(1)
            .and_then(|h| h.checked_add(j_u32))
            .ok_or(sc::Fault::Corrupt)?;
        require(height <= 149 && step.hash == hash)?;
        require(active_height_of(db, &hash)?.is_none())?;

        if j + 1 < conn_len {
            let stored = load_block(db, &hash, m.generation)?;
            require(stored.tip.height == height && stored.parent == expected_parent)?;
            require(stored.changes == step.changes)?;
        } else {
            require(act.block.tip.hash == hash && act.block.tip.height == height)?;
            require(act.block.parent == expected_parent)?;
            require(act.block.changes == step.changes)?;
        }
        step_deltas.push(encode_changes(&step.changes)?);
        expected_parent = hash;
    }

    if let Some(job) = act.staged {
        verify_staging(db, m, req, job, act, &step_deltas)?;
    }

    let new_block_undo = step_deltas.last().ok_or(sc::Fault::Corrupt)?;
    insert_block(db, m.generation, &act.block, new_block_undo, false)?;

    update_active(db, m, act, fork_height)?;
    let ns_blob = m.namespace.to_be_bytes();
    for step in &act.steps {
        apply_changes(db, m.namespace, &ns_blob, &step.changes)?;
    }
    db.execute("DELETE FROM staging", [])?;
    Ok((next_gen, act.block.tip))
}

pub(crate) fn update_active(
    db: &Connection,
    m: Meta,
    act: &sc::Activation,
    fork_height: u32,
) -> Result<()> {
    for (i, &hash) in act.route.disconnect.iter().enumerate() {
        let i_u32 = u32::try_from(i).map_err(|_| sc::Fault::Corrupt)?;
        let height = m.tip.height.checked_sub(i_u32).ok_or(sc::Fault::Corrupt)?;
        let deleted = db.execute(
            "DELETE FROM active WHERE height = ?1 AND hash = ?2",
            params![i64::from(height), hash.as_slice()],
        )?;
        require(deleted == 1)?;
    }

    for (j, &hash) in act.route.connect.iter().enumerate() {
        let j_u32 = u32::try_from(j).map_err(|_| sc::Fault::Corrupt)?;
        let height = fork_height
            .checked_add(1)
            .and_then(|h| h.checked_add(j_u32))
            .ok_or(sc::Fault::Corrupt)?;
        let inserted = db.execute(
            "INSERT INTO active (height, hash) VALUES (?1, ?2)",
            params![i64::from(height), hash.as_slice()],
        )?;
        require(inserted == 1)?;
    }

    Ok(())
}

pub(crate) fn verify_staging(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    job: u64,
    act: &sc::Activation,
    deltas: &[Vec<u8>],
) -> Result<()> {
    let steps_u64 = u64::try_from(act.steps.len()).map_err(|_| sc::Fault::Corrupt)?;
    let expected_seq = job.checked_add(steps_u64).ok_or(sc::Fault::Corrupt)?;
    require(req.sequence == expected_seq)?;

    let rows = load_staging(db)?;
    require(rows.len() == act.steps.len() && deltas.len() == act.steps.len())?;

    let job_blob = job.to_be_bytes();
    let base_blob = encode_tip(&m.tip)?;
    let gen_blob = m.generation.to_be_bytes();

    for (idx, ((row, step), delta)) in rows.iter().zip(&act.steps).zip(deltas).enumerate() {
        let expected_cursor = i64::try_from(idx).map_err(|_| sc::Fault::Corrupt)?;
        require(row.job.as_slice() == job_blob.as_slice())?;
        require(row.cursor == expected_cursor)?;
        require(row.base.as_slice() == base_blob.as_slice())?;
        require(row.generation.as_slice() == gen_blob.as_slice())?;
        require(row.target.as_slice() == act.block.tip.hash.as_slice())?;
        require(row.hash.as_slice() == step.hash.as_slice())?;
        require(row.delta.as_slice() == delta.as_slice())?;
    }
    Ok(())
}

pub(crate) fn apply_changes(
    db: &Connection,
    namespace: u64,
    ns_blob: &[u8; 8],
    changes: &[btc::Change],
) -> Result<()> {
    for ch in changes {
        let k = encode_key(&ch.key)?;
        match (&ch.before, &ch.after) {
            (Some(before), None) => {
                let v = encode_coin(before)?;
                let deleted = db.execute(
                    "DELETE FROM coins WHERE namespace = ?1 AND k = ?2 AND v = ?3",
                    params![ns_blob.as_slice(), k.as_slice(), v.as_slice()],
                )?;
                require(deleted == 1)?;
            }
            (None, Some(after)) => {
                require(read::coin(db, namespace, &ch.key)?.is_none())?;
                let v = encode_coin(after)?;
                let inserted = db.execute(
                    "INSERT INTO coins (namespace, k, v) VALUES (?1, ?2, ?3)",
                    params![ns_blob.as_slice(), k.as_slice(), v.as_slice()],
                )?;
                require(inserted == 1)?;
            }
            _ => return Err(sc::Fault::Corrupt.into()),
        }
    }
    Ok(())
}

fn verify_active(db: &Connection, m: Meta) -> Result<btc::Hash> {
    require(m.tip.height <= 149)?;
    let (count, min_h, max_h): (i64, Option<i64>, Option<i64>) = db.query_row(
        "SELECT COUNT(*), MIN(height), MAX(height) FROM active",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let tip_h = i64::from(m.tip.height);
    require(count == tip_h + 1 && min_h == Some(0) && max_h == Some(tip_h))?;

    let genesis = active_hash_at(db, 0)?;
    let meta_genesis: Option<Vec<u8>> = db
        .query_row("SELECT genesis FROM meta WHERE id = 1", [], |r| r.get(0))
        .optional()?;
    let meta_genesis = meta_genesis.ok_or(sc::Fault::Corrupt)?;
    require(meta_genesis.as_slice() == genesis.as_slice())?;
    require(!block_exists(db, &genesis)?)?;

    require(active_hash_at(db, m.tip.height)? == m.tip.hash)?;
    if m.tip.height > 0 {
        let tip_block = load_block(db, &m.tip.hash, m.generation)?;
        require(tip_block.tip == m.tip)?;
        require(tip_block.parent == active_hash_at(db, m.tip.height - 1)?)?;
    } else {
        require(m.tip.hash == genesis)?;
    }
    Ok(genesis)
}

pub(crate) fn validate_new_block(
    db: &Connection,
    admission: u64,
    genesis: &btc::Hash,
    block: &sc::Block,
) -> Result<()> {
    require((1..=149).contains(&block.tip.height))?;
    require(block.tip.hash != *genesis && block.tip.hash != block.parent)?;
    validate_body(&block.bytes, &block.parent)?;
    require(!block_exists(db, &block.tip.hash)?)?;
    require(!admission_exists(db, admission)?)?;
    require(active_height_of(db, &block.tip.hash)?.is_none())?;
    Ok(())
}

pub(crate) fn insert_block(
    db: &Connection,
    admission: u64,
    block: &sc::Block,
    undo: &[u8],
    rebuilt: bool,
) -> Result<()> {
    let tip_blob = encode_tip(&block.tip)?;
    let admission_i64 = i64::try_from(admission).map_err(|_| sc::Fault::Corrupt)?;
    let inserted = db.execute(
        "INSERT INTO blocks (hash, admission, parent, tip, body, undo, rebuilt) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            block.tip.hash.as_slice(),
            admission_i64,
            block.parent.as_slice(),
            tip_blob.as_slice(),
            block.bytes.as_slice(),
            undo,
            rebuilt,
        ],
    )?;
    require(inserted == 1)
}

struct StoredBlockRow {
    parent: btc::Hash,
    tip: sc::Tip,
    changes: Vec<btc::Change>,
}

fn load_block(db: &Connection, hash: &btc::Hash, max_gen: u64) -> Result<StoredBlockRow> {
    type RawBlock = (i64, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>);
    let row: Option<RawBlock> = db
        .query_row(
            "SELECT admission, parent, tip, body, undo FROM blocks WHERE hash = ?1",
            params![hash.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let (admission, parent_blob, tip_blob, body_blob, undo_blob) = row.ok_or(sc::Fault::Corrupt)?;
    let admission_u64 = u64::try_from(admission).map_err(|_| sc::Fault::Corrupt)?;
    require((1..=255).contains(&admission_u64) && admission_u64 < max_gen)?;
    let parent = parse_hash(&parent_blob)?;
    let tip = codec::parse_tip(&tip_blob)?;
    require(tip.hash == *hash && (1..=149).contains(&tip.height))?;
    validate_body(&body_blob, &parent)?;
    require((52..=460).contains(&undo_blob.len()))?;
    let changes = codec::parse_changes(&undo_blob)?;
    Ok(StoredBlockRow {
        parent,
        tip,
        changes,
    })
}

struct StageRow {
    job: Vec<u8>,
    cursor: i64,
    base: Vec<u8>,
    generation: Vec<u8>,
    target: Vec<u8>,
    hash: Vec<u8>,
    delta: Vec<u8>,
}

fn load_staging(db: &Connection) -> Result<Vec<StageRow>> {
    let mut stmt = db.prepare(
        "SELECT job, cursor, base, generation, target, hash, delta \
         FROM staging ORDER BY cursor ASC, job ASC LIMIT 256",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(StageRow {
            job: r.get(0)?,
            cursor: r.get(1)?,
            base: r.get(2)?,
            generation: r.get(3)?,
            target: r.get(4)?,
            hash: r.get(5)?,
            delta: r.get(6)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) fn block_exists(db: &Connection, hash: &btc::Hash) -> Result<bool> {
    let found: Option<i64> = db
        .query_row(
            "SELECT 1 FROM blocks WHERE hash = ?1",
            params![hash.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn admission_exists(db: &Connection, admission: u64) -> Result<bool> {
    let admission_i64 = i64::try_from(admission).map_err(|_| sc::Fault::Corrupt)?;
    let found: Option<i64> = db
        .query_row(
            "SELECT 1 FROM blocks WHERE admission = ?1",
            params![admission_i64],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn active_hash_at(db: &Connection, height: u32) -> Result<btc::Hash> {
    let blob: Option<Vec<u8>> = db
        .query_row(
            "SELECT hash FROM active WHERE height = ?1",
            params![i64::from(height)],
            |r| r.get(0),
        )
        .optional()?;
    parse_hash(&blob.ok_or(sc::Fault::Corrupt)?)
}

pub(crate) fn active_height_of(db: &Connection, hash: &btc::Hash) -> Result<Option<u32>> {
    let height: Option<i64> = db
        .query_row(
            "SELECT height FROM active WHERE hash = ?1",
            params![hash.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    height
        .map(|h| -> Result<u32> {
            let h = u32::try_from(h).map_err(|_| sc::Fault::Corrupt)?;
            require(h <= 149)?;
            Ok(h)
        })
        .transpose()
}

pub(crate) fn validate_body(body: &[u8], parent: &btc::Hash) -> Result<()> {
    require((81..=4096).contains(&body.len()))?;
    require(body.get(4..36) == Some(parent.as_slice()))
}

pub(crate) fn encode_coin(c: &btc::Coin) -> Result<Vec<u8>> {
    let bytes = codec::coin(c);
    require(bytes.len() == 14 && codec::parse_coin(&bytes)? == *c)?;
    Ok(bytes)
}

pub(crate) fn encode_key(k: &btc::OutPoint) -> Result<Vec<u8>> {
    let bytes = codec::key(k);
    require(bytes.len() == 36 && codec::parse_key(&bytes)? == *k)?;
    Ok(bytes)
}

pub(crate) fn encode_tip(tip: &sc::Tip) -> Result<Vec<u8>> {
    let bytes = codec::tip(tip);
    require(bytes.len() == 68 && codec::parse_tip(&bytes)? == *tip)?;
    Ok(bytes)
}

pub(crate) fn encode_changes(changes: &[btc::Change]) -> Result<Vec<u8>> {
    let bytes = codec::changes(changes);
    require((52..=460).contains(&bytes.len()) && codec::parse_changes(&bytes)? == changes)?;
    Ok(bytes)
}

fn is_inverse(forward: &[btc::Change], reversed: &[btc::Change]) -> bool {
    forward.len() == reversed.len()
        && forward
            .iter()
            .rev()
            .zip(reversed)
            .all(|(f, r)| f.key == r.key && f.before == r.after && f.after == r.before)
}

pub(crate) fn parse_hash(bytes: &[u8]) -> Result<btc::Hash> {
    bytes.try_into().map_err(|_| sc::Fault::Corrupt.into())
}

#[test]
fn failed_before_image_rolls_back_the_verified_prefix() {
    let mut db = Connection::open_in_memory().unwrap();
    let genesis = sc::Tip {
        height: 0,
        hash: btc::REGTEST_GENESIS_HASH,
        work: [2, 0, 0, 0],
    };
    let setup = db.transaction().unwrap();
    crate::schema::create(&setup, genesis).unwrap();
    let ns = 0u64.to_be_bytes();
    let c = btc::Coin {
        sats: 42,
        height: 1,
        coinbase: true,
        script: vec![81],
    };
    let key = btc::OutPoint {
        txid: [7; 32],
        vout: 0,
    };
    let create = btc::Change {
        key,
        before: None,
        after: Some(c.clone()),
    };
    apply_changes(&setup, 0, &ns, std::slice::from_ref(&create)).unwrap();
    setup.commit().unwrap();
    let other = btc::OutPoint {
        txid: [8; 32],
        vout: 0,
    };
    let wrong = btc::Change {
        key,
        before: Some(btc::Coin {
            sats: 43,
            ..c.clone()
        }),
        after: None,
    };
    let tx = db.transaction().unwrap();
    assert!(
        apply_changes(
            &tx,
            0,
            &ns,
            &[
                btc::Change {
                    key: other,
                    ..create
                },
                wrong
            ]
        )
        .is_err()
    );
    tx.rollback().unwrap();
    assert_eq!(read::coin(&db, 0, &key).unwrap(), Some(c));
    assert_eq!(read::coin(&db, 0, &other).unwrap(), None);
}
