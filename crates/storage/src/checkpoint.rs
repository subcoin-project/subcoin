use crate::{Result, Store, StoreError, btc, cache, codec, recover, require, sc, schema, utxo};
use std::io::Write;

impl Store {
    /// Local replay only. The caller owns the output and discards it on any error.
    pub fn write_checkpoint(
        &mut self,
        tip: sc::Tip,
        generation: u64,
        out: &mut impl Write,
    ) -> Result<u64> {
        self.gate.check()?;
        let network = self.network.ok_or(sc::Fault::Unsupported)?;
        let db = self.writer.get_mut().map_err(|_| StoreError::Uncertain)?;
        let tx = db.transaction()?;
        let m = schema::meta(&tx)?;
        require(
            (self.network, self.boot, tip, generation) == (m.network, m.boot, m.tip, m.generation)
                && (self.coin_cache.is_some() || m.coins_synced),
        )?;
        require(recover::journal(&tx, m)?.pending.is_none())?;

        if let Some(ref cache_arc) = self.coin_cache {
            tx.rollback()?;
            let guard = cache_arc.read().map_err(|_| StoreError::Uncertain)?;
            require(
                guard.generation() == generation && (!m.coins_synced || guard.dirty_len() == 0),
            )?;
            let count = guard.len();
            out.write_all(b"subcoin/coins/1\0")?;
            out.write_all(&btc::genesis_hash(network))?;
            out.write_all(&tip.hash)?;
            out.write_all(&count.to_le_bytes())?;

            // Shards are partitioned by key[0], so sorting batches of 16 shards in parallel
            // produces exact canonical (txid, vout_be) order with bounded transient RAM.
            const BATCH: usize = 16;
            let mut prev = None;
            let mut written: u64 = 0;
            for start in (0..cache::SHARDS).step_by(BATCH) {
                let end = (start + BATCH).min(cache::SHARDS);
                let sorted_batch: Vec<Vec<(&[u8; 36], &[u8])>> = std::thread::scope(|s| {
                    let handles: Vec<_> = (start..end)
                        .map(|idx| {
                            let shard = guard.shard(idx);
                            s.spawn(move || {
                                let mut entries: Vec<(&[u8; 36], &[u8])> =
                                    shard.iter().map(|(k, v)| (k, v.as_slice())).collect();
                                entries.sort_unstable_by_key(|a| a.0);
                                entries
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().expect("shard sort thread panicked"))
                        .collect()
                });
                for entries in sorted_batch {
                    for (raw_k, raw_v) in entries {
                        let k = codec::parse_key(raw_k)?;
                        let v = utxo::parse_coin(raw_v)?;
                        require(prev.is_none_or(|key| key < k) && v.height <= tip.height)?;
                        prev = Some(k);
                        write_coin(out, k, &v)?;
                        written = written.checked_add(1).ok_or(sc::Fault::Overflow)?;
                    }
                }
            }
            require(written == count)?;
            out.flush()?;
            return Ok(count);
        }

        let ns = m.namespace.to_be_bytes();
        let count: u64 =
            tx.query_row("SELECT count(*) FROM coins WHERE namespace=?1", [ns], |r| {
                r.get(0)
            })?;
        out.write_all(b"subcoin/coins/1\0")?;
        out.write_all(&btc::genesis_hash(network))?;
        out.write_all(&tip.hash)?;
        out.write_all(&count.to_le_bytes())?;
        // The stored key uses big-endian vout. BLOB order gives numeric vout order.
        let mut stmt = tx.prepare("SELECT k,v FROM coins WHERE namespace=?1 ORDER BY k")?;
        let mut rows = stmt.query([ns])?;
        let mut prev = None;
        for _ in 0..count {
            let row = rows.next()?.ok_or(sc::Fault::Corrupt)?;
            let k = codec::parse_key(row.get_ref(0)?.as_blob().map_err(|_| sc::Fault::Corrupt)?)?;
            let v = utxo::parse_coin(row.get_ref(1)?.as_blob().map_err(|_| sc::Fault::Corrupt)?)?;
            require(prev.is_none_or(|key| key < k) && v.height <= tip.height)?;
            prev = Some(k);
            write_coin(out, k, &v)?;
        }
        require(rows.next()?.is_none())?;
        drop(rows);
        drop(stmt);
        tx.rollback()?;
        out.flush()?;
        Ok(count)
    }
}

fn write_coin(out: &mut impl Write, k: btc::OutPoint, v: &btc::Coin) -> Result<()> {
    let n = u32::try_from(v.script.len()).map_err(|_| sc::Fault::Overflow)?;
    out.write_all(&k.txid)?;
    out.write_all(&k.vout.to_le_bytes())?;
    out.write_all(&v.sats.to_le_bytes())?;
    out.write_all(&v.height.to_le_bytes())?;
    out.write_all(&[u8::from(v.coinbase)])?;
    out.write_all(&n.to_le_bytes())?;
    out.write_all(&v.script)?;
    Ok(())
}
