use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Meta, Result, btc, codec, require, sc};

use crate::apply::{
    active_hash_at, active_height_of, block_exists, encode_changes, encode_coin, encode_key,
    encode_tip, insert_block, parse_hash, update_active, validate_body, validate_new_block,
};
const MAX_HEIGHT: u32 = 149;

pub(crate) fn stage(db: &Connection, m: Meta, stage: &sc::Stage) -> Result<()> {
    require(stage.rebuild)?;
    require((1..=255).contains(&m.generation))?;
    require(stage.namespace > m.namespace)?;

    let height = stage.cursor.checked_add(1).ok_or(sc::Fault::Corrupt)?;
    require((1..=MAX_HEIGHT).contains(&height))?;

    let genesis = verify_active(db, m)?;
    require(stage.target != genesis && stage.step.hash != genesis)?;
    encode_changes(&stage.step.changes)?;

    let ns_blob = stage.namespace.to_be_bytes();
    let expected_parent = if stage.cursor == 0 {
        require(!db.query_row(
            "SELECT EXISTS(SELECT 1 FROM coins WHERE namespace=?1)",
            [ns_blob],
            |r| r.get::<_, bool>(0),
        )?)?;
        // A new permit from a validated base supersedes any interrupted private rebuild.
        db.execute(
            "DELETE FROM coins WHERE namespace>?1 AND namespace<?2",
            params![m.namespace.to_be_bytes(), ns_blob],
        )?;
        genesis
    } else {
        let base_blob = encode_tip(&m.tip)?;
        let gen_blob = m.generation.to_be_bytes();
        let prev_blob: Vec<u8> = db
            .query_row(
                "SELECT hash FROM staging \
                 WHERE job = ?1 AND cursor = ?2 AND base = ?3 AND generation = ?4 \
                 AND target = ?5 AND hash <> target",
                params![
                    ns_blob.as_slice(),
                    i64::from(stage.cursor - 1),
                    base_blob.as_slice(),
                    gen_blob.as_slice(),
                    stage.target.as_slice(),
                ],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(sc::Fault::Corrupt)?;
        let prev_hash = parse_hash(&prev_blob)?;
        let prev = load_block(db, &prev_hash, m.generation)?;
        require(prev.tip.height == height - 1)?;
        if prev.tip.height == 1 {
            require(prev.parent == genesis)?;
        }
        prev_hash
    };

    if stage.step.hash == stage.target {
        require(stage.step.hash != expected_parent)?;
        require(!block_exists(db, &stage.step.hash)?)?;
        require(active_height_of(db, &stage.step.hash)?.is_none())?;
    } else {
        let stored = load_block(db, &stage.step.hash, m.generation)?;
        require(stored.tip.height == height && stored.parent == expected_parent)?;
    }

    crate::apply::apply_changes(db, stage.namespace, &ns_blob, &stage.step.changes)
}

pub(crate) fn publish(
    db: &Connection,
    m: Meta,
    a: &sc::Activation,
    req: sc::Request,
) -> Result<(u64, sc::Tip)> {
    require(a.rebuild)?;
    require(req.kind == sc::Kind::Apply)?;
    require(req.generation == m.generation && req.base == m.tip)?;
    require((1..=255).contains(&m.generation))?;
    let next_gen = m.generation.checked_add(1).ok_or(sc::Fault::Corrupt)?;

    let job = a.staged.ok_or(sc::Fault::Corrupt)?;
    require(job > m.namespace)?;

    let genesis = verify_active(db, m)?;
    let fork_height = active_height_of(db, &a.route.fork)?.ok_or(sc::Fault::Corrupt)?;
    if fork_height > 0 {
        let fork_block = load_block(db, &a.route.fork, m.generation)?;
        require(fork_block.tip.height == fork_height)?;
        require(fork_block.parent == active_hash_at(db, fork_height - 1)?)?;
    } else {
        require(a.route.fork == genesis)?;
    }

    let disc_u32 = m
        .tip
        .height
        .checked_sub(fork_height)
        .ok_or(sc::Fault::Corrupt)?;
    let disc_len = usize::try_from(disc_u32).map_err(|_| sc::Fault::Corrupt)?;
    require(a.route.disconnect.len() == disc_len)?;

    let conn_len = a.route.connect.len();
    require(conn_len >= 1)?;
    let conn_u32 = u32::try_from(conn_len).map_err(|_| sc::Fault::Corrupt)?;
    let new_height = fork_height
        .checked_add(conn_u32)
        .ok_or(sc::Fault::Corrupt)?;
    require((1..=MAX_HEIGHT).contains(&new_height) && new_height == a.block.tip.height)?;

    let total_steps = usize::try_from(new_height).map_err(|_| sc::Fault::Corrupt)?;
    require(a.steps.len() == total_steps)?;

    if let (Some(last_disc), Some(first_conn)) =
        (a.route.disconnect.last(), a.route.connect.first())
    {
        require(last_disc != first_conn)?;
    }
    require(a.route.connect.last() == Some(&a.block.tip.hash))?;

    validate_new_block(db, m.generation, &genesis, &a.block)?;

    for (i, &hash) in a.route.disconnect.iter().enumerate() {
        let i_u32 = u32::try_from(i).map_err(|_| sc::Fault::Corrupt)?;
        let height = m.tip.height.checked_sub(i_u32).ok_or(sc::Fault::Corrupt)?;
        require(height >= 1 && active_hash_at(db, height)? == hash)?;

        let stored = load_block(db, &hash, m.generation)?;
        let expected_parent = a
            .route
            .disconnect
            .get(i + 1)
            .copied()
            .unwrap_or(a.route.fork);
        require(stored.tip.height == height && stored.parent == expected_parent)?;
    }

    let fork_len = usize::try_from(fork_height).map_err(|_| sc::Fault::Corrupt)?;
    let (prefix_steps, conn_steps) = a
        .steps
        .split_at_checked(fork_len)
        .ok_or(sc::Fault::Corrupt)?;

    let mut deltas = Vec::with_capacity(total_steps);
    let mut expected_parent = genesis;

    for (i, step) in prefix_steps.iter().enumerate() {
        let i_u32 = u32::try_from(i).map_err(|_| sc::Fault::Corrupt)?;
        let height = i_u32.checked_add(1).ok_or(sc::Fault::Corrupt)?;
        require(active_hash_at(db, height)? == step.hash)?;

        let stored = load_block(db, &step.hash, m.generation)?;
        require(stored.tip.height == height && stored.parent == expected_parent)?;
        deltas.push(encode_changes(&step.changes)?);
        expected_parent = step.hash;
    }
    require(expected_parent == a.route.fork)?;

    for (j, (&hash, step)) in a.route.connect.iter().zip(conn_steps).enumerate() {
        let j_u32 = u32::try_from(j).map_err(|_| sc::Fault::Corrupt)?;
        let height = fork_height
            .checked_add(1)
            .and_then(|h| h.checked_add(j_u32))
            .ok_or(sc::Fault::Corrupt)?;
        require(height <= MAX_HEIGHT && step.hash == hash)?;
        require(active_height_of(db, &hash)?.is_none())?;

        if j + 1 < conn_len {
            let stored = load_block(db, &hash, m.generation)?;
            require(stored.tip.height == height && stored.parent == expected_parent)?;
        } else {
            require(a.block.tip.hash == hash && a.block.tip.height == height)?;
            require(a.block.parent == expected_parent)?;
            require(a.block.changes == step.changes)?;
        }
        deltas.push(encode_changes(&step.changes)?);
        expected_parent = hash;
    }

    crate::apply::verify_staging(db, m, req, job, a, &deltas)?;

    let ns_blob = job.to_be_bytes();
    verify_private_coins(db, &ns_blob, &a.steps)?;

    let new_block_undo = deltas.last().ok_or(sc::Fault::Corrupt)?;
    insert_block(db, m.generation, &a.block, new_block_undo, true)?;
    update_active(db, m, a, fork_height)?;
    let old_ns_blob = m.namespace.to_be_bytes();
    let updated = db.execute(
        "UPDATE meta SET namespace = ?1 WHERE id = 1 AND namespace = ?2",
        params![ns_blob.as_slice(), old_ns_blob.as_slice()],
    )?;
    require(updated == 1)?;

    db.execute("DELETE FROM staging", [])?;
    Ok((next_gen, a.block.tip))
}

fn verify_private_coins(db: &Connection, ns_blob: &[u8; 8], steps: &[sc::Step]) -> Result<()> {
    let mut expected: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for step in steps {
        for ch in &step.changes {
            let k = encode_key(&ch.key)?;
            match (&ch.before, &ch.after) {
                (Some(before), None) => {
                    let v = encode_coin(before)?;
                    let removed = expected.remove(&k).ok_or(sc::Fault::Corrupt)?;
                    require(removed == v)?;
                }
                (None, Some(after)) => {
                    let v = encode_coin(after)?;
                    require(expected.insert(k, v).is_none())?;
                }
                _ => return Err(sc::Fault::Corrupt.into()),
            }
        }
    }

    let mut stmt = db.prepare("SELECT k, v FROM coins WHERE namespace = ?1")?;
    let mut rows = stmt.query(params![ns_blob.as_slice()])?;
    while let Some(row) = rows.next()? {
        let k: Vec<u8> = row.get(0)?;
        let v: Vec<u8> = row.get(1)?;
        let Some(exp_v) = expected.remove(&k) else {
            return Err(sc::Fault::Corrupt.into());
        };
        require(exp_v == v)?;
    }
    require(expected.is_empty())
}

fn verify_active(db: &Connection, m: Meta) -> Result<btc::Hash> {
    require(m.tip.height <= MAX_HEIGHT)?;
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

struct StoredBlock {
    parent: btc::Hash,
    tip: sc::Tip,
}

fn load_block(db: &Connection, hash: &btc::Hash, max_gen: u64) -> Result<StoredBlock> {
    type RawBlock = (i64, Vec<u8>, Vec<u8>, Vec<u8>);
    let row: Option<RawBlock> = db
        .query_row(
            "SELECT admission, parent, tip, body FROM blocks WHERE hash = ?1",
            params![hash.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (admission, parent_blob, tip_blob, body_blob) = row.ok_or(sc::Fault::Corrupt)?;
    let admission_u64 = u64::try_from(admission).map_err(|_| sc::Fault::Corrupt)?;
    require((1..=255).contains(&admission_u64) && admission_u64 < max_gen)?;
    let parent = parse_hash(&parent_blob)?;
    let tip = codec::parse_tip(&tip_blob)?;
    require(tip.hash == *hash && (1..=MAX_HEIGHT).contains(&tip.height))?;
    validate_body(&body_blob, &parent)?;
    Ok(StoredBlock { parent, tip })
}
