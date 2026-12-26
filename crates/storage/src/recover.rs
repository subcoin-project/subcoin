use std::collections::{BTreeMap, VecDeque};

use rusqlite::{Connection, params};

use crate::{Meta, Result, btc, codec, require, sc};

const MAX_BLOCKS: usize = 255;
const MAX_BLOCKS_LIMIT: i64 = 256;
const MAX_HEIGHT: u32 = 149;
const MAX_ACTIVE_LIMIT: i64 = 151;
const MAX_COINS: usize = 150 * 3;
const MAX_COINS_LIMIT: i64 = 150 * 3 + 1;
const MAX_OUTCOMES: usize = 4096;
const MAX_OUTCOMES_LIMIT: i64 = 4097;
const MIN_BLOCK_BYTES: usize = 81;
const MAX_BLOCK_BYTES: usize = 4096;
const MIN_UNDO_BYTES: usize = 52;
const MAX_UNDO_BYTES: usize = 460;
const MAX_CHANGES: usize = 9;

struct BlockRef {
    parent: btc::Hash,
    tip: sc::Tip,
}

pub(crate) fn journal(db: &Connection, m: Meta) -> Result<sc::Journal> {
    require(m.retired <= m.seq)?;

    let pending = read_pending(db)?;
    let outcomes = read_outcomes(db)?;
    let journal = sc::Journal {
        sequence: m.seq,
        retired: m.retired,
        pending,
        outcomes,
    };
    journal.check(m.generation, m.tip)?;
    Ok(journal)
}

pub(crate) fn image(db: &Connection, m: Meta) -> Result<sc::Image> {
    require(m.generation >= 1)?;
    require(m.tip.height <= MAX_HEIGHT)?;

    let genesis = btc::Context::genesis().tip();
    let journal = journal(db, m)?;
    require(
        journal.pending.is_none_or(|r| r.kind != sc::Kind::Prune)
            && journal
                .outcomes
                .iter()
                .all(|o| o.request.kind != sc::Kind::Prune),
    )?;
    let (blocks, by_hash) = read_blocks(db, genesis)?;
    require(m.generation == 1 + blocks.len() as u64)?;
    let expected_active = reconstruct_active(genesis, m.tip, &by_hash)?;
    verify_active(db, &expected_active)?;
    let coins = read_coins(db, m.tip.height, m.namespace)?;

    Ok(sc::Image {
        rules: btc::RulesId::RegtestV31Plain,
        genesis,
        generation: m.generation,
        tip: m.tip,
        blocks,
        coins,
        journal,
    })
}

pub(crate) fn read_pending(db: &Connection) -> Result<Option<sc::Request>> {
    let mut stmt = db.prepare_cached("SELECT id, request FROM pending ORDER BY id ASC LIMIT 2")?;
    let mut rows = stmt.query([])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let id: i64 = row.get(0)?;
    let bytes: Vec<u8> = row.get(1)?;
    require(rows.next()?.is_none())?;
    require(id == 1)?;
    let req = codec::parse_request(&bytes)?;
    Ok(Some(req))
}

fn read_outcomes(db: &Connection) -> Result<VecDeque<sc::Outcome>> {
    let mut stmt = db.prepare("SELECT seq, result FROM outcomes ORDER BY seq ASC LIMIT ?1")?;
    let mut rows = stmt.query(params![MAX_OUTCOMES_LIMIT])?;
    let mut outcomes = VecDeque::new();

    while let Some(row) = rows.next()? {
        require(outcomes.len() < MAX_OUTCOMES)?;
        let seq_bytes: Vec<u8> = row.get(0)?;
        let result_bytes: Vec<u8> = row.get(1)?;
        let key_seq = codec::num(&seq_bytes)?;
        let outcome = codec::parse_outcome(&result_bytes)?;

        require(key_seq == outcome.request.sequence)?;
        outcomes.push_back(outcome);
    }
    Ok(outcomes)
}

fn read_blocks(
    db: &Connection,
    genesis: btc::Hash,
) -> Result<(Vec<sc::StoredBlock>, BTreeMap<btc::Hash, BlockRef>)> {
    let mut stmt = db.prepare(
        "SELECT hash, admission, parent, tip, body, undo, rebuilt \
         FROM blocks ORDER BY admission ASC LIMIT ?1",
    )?;
    let mut rows = stmt.query(params![MAX_BLOCKS_LIMIT])?;
    let mut blocks = Vec::new();
    let mut by_hash = BTreeMap::<btc::Hash, BlockRef>::new();

    while let Some(row) = rows.next()? {
        require(blocks.len() < MAX_BLOCKS)?;
        let hash_bytes: Vec<u8> = row.get(0)?;
        let admission: i64 = row.get(1)?;
        let parent_bytes: Vec<u8> = row.get(2)?;
        let tip_bytes: Vec<u8> = row.get(3)?;
        let body: Vec<u8> = row.get(4)?;
        let undo_bytes: Vec<u8> = row.get(5)?;

        let expected_admission = i64::try_from(blocks.len() + 1).map_err(|_| sc::Fault::Corrupt)?;
        require(admission == expected_admission)?;

        let block_hash = parse_hash(&hash_bytes)?;
        let parent = parse_hash(&parent_bytes)?;
        let tip = codec::parse_tip(&tip_bytes)?;

        require(block_hash == tip.hash)?;
        require(block_hash != genesis)?;
        require((MIN_BLOCK_BYTES..=MAX_BLOCK_BYTES).contains(&body.len()))?;
        let header_parent = body.get(4..36).ok_or(sc::Fault::Corrupt)?;
        require(header_parent == parent.as_slice())?;

        let parent_height = if parent == genesis {
            0
        } else {
            by_hash.get(&parent).ok_or(sc::Fault::Corrupt)?.tip.height
        };
        let expected_height = parent_height.checked_add(1).ok_or(sc::Fault::Corrupt)?;
        require(tip.height == expected_height && tip.height <= MAX_HEIGHT)?;

        require((MIN_UNDO_BYTES..=MAX_UNDO_BYTES).contains(&undo_bytes.len()))?;
        let changes = codec::parse_changes(&undo_bytes)?;
        require((1..=MAX_CHANGES).contains(&changes.len()))?;

        require(
            by_hash
                .insert(block_hash, BlockRef { parent, tip })
                .is_none(),
        )?;
        blocks.push(sc::StoredBlock {
            rebuilt: row.get(6)?,
            bytes: body,
            tip,
            changes,
        });
    }

    Ok((blocks, by_hash))
}

fn reconstruct_active(
    genesis: btc::Hash,
    tip: sc::Tip,
    by_hash: &BTreeMap<btc::Hash, BlockRef>,
) -> Result<Vec<btc::Hash>> {
    if tip.height == 0 {
        require(tip.hash == genesis)?;
    } else {
        let tip_block = by_hash.get(&tip.hash).ok_or(sc::Fault::Corrupt)?;
        require(tip_block.tip == tip)?;
    }

    let active_len = usize::try_from(tip.height)
        .ok()
        .and_then(|h| h.checked_add(1))
        .ok_or(sc::Fault::Corrupt)?;
    let mut active = Vec::with_capacity(active_len);
    let mut cur = tip.hash;
    for height in (1..=tip.height).rev() {
        let entry = by_hash.get(&cur).ok_or(sc::Fault::Corrupt)?;
        require(entry.tip.height == height)?;
        active.push(cur);
        cur = entry.parent;
    }
    require(cur == genesis)?;
    active.push(genesis);
    active.reverse();
    Ok(active)
}

fn verify_active(db: &Connection, expected: &[btc::Hash]) -> Result<()> {
    let mut stmt = db.prepare("SELECT height, hash FROM active ORDER BY height ASC LIMIT ?1")?;
    let mut rows = stmt.query(params![MAX_ACTIVE_LIMIT])?;
    let mut seen = 0usize;

    while let Some(row) = rows.next()? {
        let expected_hash = expected.get(seen).ok_or(sc::Fault::Corrupt)?;
        let height: i64 = row.get(0)?;
        let hash_bytes: Vec<u8> = row.get(1)?;
        let expected_height = i64::try_from(seen).map_err(|_| sc::Fault::Corrupt)?;
        require(height == expected_height)?;
        require(parse_hash(&hash_bytes)? == *expected_hash)?;
        seen += 1;
    }

    require(seen == expected.len())?;
    Ok(())
}

fn read_coins(
    db: &Connection,
    tip_height: u32,
    namespace: u64,
) -> Result<BTreeMap<btc::OutPoint, btc::Coin>> {
    let mut stmt = db.prepare("SELECT k, v FROM coins WHERE namespace=?2 ORDER BY k LIMIT ?1")?;
    let mut rows = stmt.query(params![MAX_COINS_LIMIT, namespace.to_be_bytes()])?;
    let mut coins = BTreeMap::new();

    while let Some(row) = rows.next()? {
        require(coins.len() < MAX_COINS)?;
        let key_bytes: Vec<u8> = row.get(0)?;
        let coin_bytes: Vec<u8> = row.get(1)?;
        let key = codec::parse_key(&key_bytes)?;
        let coin = codec::parse_coin(&coin_bytes)?;
        require(coin.height <= tip_height)?;
        require(coins.insert(key, coin).is_none())?;
    }

    Ok(coins)
}

fn parse_hash(bytes: &[u8]) -> Result<btc::Hash> {
    bytes.try_into().map_err(|_| sc::Fault::Corrupt.into())
}
