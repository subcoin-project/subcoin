//! Refill pruned bodies and verified undo without publishing a chain change.
use crate::{
    HistoricalReads, Result, Store, StoreError, append, btc, codec, prune, recover, require,
    restore, sc, schema, segments, utxo,
};
use rusqlite::{Connection, TransactionBehavior, params};
use sc::{
    Fault,
    extension::{Anchor, Extension},
    lineage::Lineage,
};

/// Bounded cursor returned when a competing fork crosses below the local prune floor (`P-09`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingHistoryRange {
    pub generation: u64,
    pub seq: u64,
    pub fork_height: u32,
    pub floor: u32,
}

impl Store {
    /// Checks whether `parent` lies on the active chain strictly below the prune floor.
    pub fn missing_history_for_parent(
        &self,
        tip: sc::Tip,
        generation: u64,
        parent: btc::Hash,
    ) -> Result<Option<MissingHistoryRange>> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network.is_some() && self.network == m.network)?;
            if (m.tip, m.generation) != (tip, generation) {
                return Err(Fault::Stale.into());
            }
            let floor = prune::floor(&db)?;
            if floor == 0 {
                return Ok(None);
            }
            let fork_height: Option<u32> = db
                .prepare_cached("SELECT height FROM active WHERE hash = ?1 AND height < ?2")?
                .query_row(params![parent.as_slice(), floor], |r| r.get(0))
                .optional()?;
            Ok(fork_height.map(|fork_height| MissingHistoryRange {
                generation: m.generation,
                seq: m.seq,
                fork_height,
                floor,
            }))
        })
    }

    /// Reads one bounded page of active hashes (`start..=end`, at most `limit` hashes)
    /// needing historical validation to reconstruct deleted undo.
    pub fn active_hash_page(
        &self,
        tip: sc::Tip,
        generation: u64,
        start_height: u32,
        limit: u32,
    ) -> Result<Vec<(u32, btc::Hash)>> {
        require(start_height >= 1 && (1..=2048).contains(&limit))?;
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network.is_some() && self.network == m.network)?;
            if (m.tip, m.generation) != (tip, generation) {
                return Err(Fault::Stale.into());
            }
            let end_height = start_height.saturating_add(limit - 1).min(m.tip.height);
            let mut stmt = db.prepare_cached(
                "SELECT height, hash FROM active WHERE height BETWEEN ?1 AND ?2 ORDER BY height",
            )?;
            let mut rows = stmt.query(params![start_height, end_height])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push((row.get(0)?, row.get(1)?));
            }
            Ok(out)
        })
    }

    /// The active locator names a fork. A parent at the floor needs only retained undo.
    pub fn deep_prefix(
        &self,
        tip: sc::Tip,
        generation: u64,
        parent: btc::Hash,
    ) -> Result<Option<(u64, Vec<btc::Hash>)>> {
        let Some(range) = self.missing_history_for_parent(tip, generation, parent)? else {
            return Ok(None);
        };
        if range.floor as usize > sc::staging::MAX_STEPS {
            return Ok(None);
        }
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            if (m.tip, m.generation, m.seq) != (tip, generation, range.seq) {
                return Err(Fault::Stale.into());
            }
            let mut read = db
                .prepare("SELECT hash FROM active WHERE height BETWEEN 1 AND ?1 ORDER BY height")?;
            let hashes = read
                .query_map([range.floor], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            require(hashes.len() == range.floor as usize)?;
            Ok(Some((m.seq, hashes)))
        })
    }

    /// Reconstructs and restores pruned blocks `1..=floor` in bounded transactional chunks
    /// (works for both Mainnet and Regtest, checking `(generation, seq)` staleness per chunk).
    pub fn rehydrate_streaming(
        &self,
        crypto: &impl btc::Crypto,
        active: &Lineage,
        revision: (u64, u64),
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<()> {
        let network = self.network.ok_or(Fault::Unsupported)?;
        require(active.context(now).network == network)?;
        let genesis = Lineage::genesis(crypto, network, Lineage::genesis_bytes(network))
            .map_err(|_| Fault::Corrupt)?;

        // Check floor and revision under writer gate before fetching.
        let floor = self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.boot == self.boot && m.network == Some(network))?;
            if (m.generation, m.seq) != revision || active.tip() != m.tip {
                return Err(Fault::Stale.into());
            }
            if recover::journal(&db, m)?.pending.is_some() {
                return Err(Fault::Busy.into());
            }
            prune::floor(&db)
        })?;
        if floor == 0 {
            return Ok(());
        }

        // Maintain a private temporary scratch UTXO DB across bounded chunks to compute valid undo.
        let scratch = Connection::open("")?;
        scratch.execute_batch("BEGIN")?;
        schema::initialize(
            &scratch,
            genesis.tip(),
            Some(network),
            genesis.context(now).parent_mtp,
        )?;
        let mut lineage = genesis.clone();
        const CHUNK_BLOCKS: u32 = 64;
        let mut next_height = 1u32;

        while next_height <= floor {
            let chunk_end = next_height.saturating_add(CHUNK_BLOCKS - 1).min(floor);
            let page = self.active_hash_page(
                active.tip(),
                revision.0,
                next_height,
                chunk_end - next_height + 1,
            )?;
            require(page.len() == (chunk_end - next_height + 1) as usize)?;
            let mut fetched = Vec::with_capacity(page.len());
            for (h, hash) in page {
                let raw = fetch(h, hash)?;
                fetched.push((h, hash, raw));
            }

            // Validate and restore this bounded chunk inside one short pruning-gated transaction.
            self.gate.pruning(|| {
                let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
                if !db.is_autocommit() {
                    return Err(StoreError::Uncertain);
                }
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let res = (|| -> Result<()> {
                    let m = schema::meta(&tx)?;
                    require(m.boot == self.boot && m.network == Some(network))?;
                    if (m.generation, m.seq) != revision || active.tip() != m.tip {
                        return Err(Fault::Stale.into());
                    }
                    if recover::journal(&tx, m)?.pending.is_some() {
                        return Err(Fault::Busy.into());
                    }
                    let mut sel = tx.prepare_cached(
                        "SELECT a.hash, a.mtp, b.tip, b.header, b.overwrite, b.pruned
                         FROM active a JOIN blocks b ON b.hash = a.hash WHERE a.height = ?1",
                    )?;
                    for (height, expected_hash, raw) in &fetched {
                        let (hash, mtp, tip_b, header, overwrite, pruned): (
                            btc::Hash,
                            u32,
                            [u8; 68],
                            [u8; 80],
                            bool,
                            bool,
                        ) = sel.query_row([height], |r| {
                            Ok((
                                r.get(0)?,
                                r.get(1)?,
                                r.get(2)?,
                                r.get(3)?,
                                r.get(4)?,
                                r.get(5)?,
                            ))
                        })?;
                        require(hash == *expected_hash && crypto.sha256d(&header) == hash)?;
                        require(header[4..36] == lineage.tip().hash)?;
                        let stored_tip = codec::parse_tip(&tip_b)?;
                        let expected_lin = lineage
                            .advance(crypto, &header, now)
                            .map_err(|_| Fault::Corrupt)?;
                        require(
                            expected_lin.tip() == stored_tip
                                && expected_lin.context(now).parent_mtp == mtp,
                        )?;
                        require(
                            (81..=4_000_000).contains(&raw.len())
                                && raw.get(..80) == Some(header.as_slice()),
                        )?;
                        let digest = crypto.sha256d(raw);
                        let id = u64::from(*height);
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
                            history: &tx,
                            parent: height - 1,
                            namespace: m.namespace,
                        };
                        let ext = validate(&view, &lineage, anchor, raw)?;
                        require(
                            ext.anchor() == anchor
                                && ext.parent() == lineage.tip()
                                && ext.next() == &expected_lin
                                && ext.overwrite() == overwrite
                                && ext.digest() == digest,
                        )?;
                        let (next_lin, changes) = ext.into_parts();
                        let undo = utxo::changes(&changes);
                        require(utxo::parse_changes(&undo)? == changes)?;
                        append::write_changes(&scratch, m.namespace, &changes)?;
                        if pruned {
                            segments::restore_native_block(&tx, &self.segments, &hash, raw, &undo)?;
                        }
                        lineage = next_lin;
                    }
                    if chunk_end == floor {
                        require(
                            tx.execute(
                                "UPDATE meta SET floor = 0 WHERE id = 1 AND floor = ?1",
                                [floor],
                            )? == 1,
                        )?;
                    }
                    Ok(())
                })();
                match res {
                    Ok(()) => tx.commit().map_err(|_| StoreError::Uncertain),
                    Err(e) => {
                        tx.rollback().map_err(|_| StoreError::Uncertain)?;
                        Err(e)
                    }
                }
            })?;
            next_height = chunk_end.saturating_add(1);
        }
        Ok(())
    }

    /// The caller prefetches the entire bounded prefix outside the exclusive gate.
    /// Recheck both generation and sequence because pruning does not change generation.
    pub fn rehydrate(
        &self,
        crypto: &impl btc::Crypto,
        active: &Lineage,
        revision: (u64, u64),
        now: u64,
        bodies: Vec<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<()> {
        let network = self.network.ok_or(Fault::Unsupported)?;
        require(active.context(now).network == network)?;
        let genesis = Lineage::genesis(crypto, network, Lineage::genesis_bytes(network))
            .map_err(|_| Fault::Corrupt)?;
        self.gate.pruning(|| {
            let mut db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            if !db.is_autocommit() {
                return Err(StoreError::Uncertain);
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = schema::meta(&tx).and_then(|m| {
                require(m.boot == self.boot && m.network == self.network)?;
                if (m.generation, m.seq) != revision || active.tip() != m.tip {
                    return Err(Fault::Stale.into());
                }
                let floor = prune::floor(&tx)?;
                if bodies.is_empty()
                    || bodies.len() != floor as usize
                    || bodies.len() > sc::staging::MAX_STEPS
                {
                    return Err(Fault::Unavailable.into());
                }
                let journal = recover::journal(&tx, m)?;
                if journal.pending.is_some() {
                    return Err(Fault::Busy.into());
                }
                let mut blocks = bodies.into_iter();
                restore::prefix(
                    &tx,
                    &self.segments,
                    m,
                    &genesis,
                    crypto,
                    now,
                    &mut validate,
                    &mut |_, _| blocks.next().ok_or(Fault::Unavailable.into()),
                )?;
                require(blocks.next().is_none() && prune::floor(&tx)? == 0)?;
                prune::check(&tx, m)
            });
            match result {
                Ok(()) => tx.commit().map_err(|_| StoreError::Uncertain),
                Err(error) => {
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;
                    Err(error)
                }
            }
        })
    }
}

use rusqlite::OptionalExtension;
