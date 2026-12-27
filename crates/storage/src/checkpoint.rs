use crate::{Result, Store, StoreError, btc, codec, recover, require, sc, schema, utxo};
use std::io::Write;

impl Store {
    /// Local replay only. Synchronizes any buffered UTXO delta before streaming canonical coins.
    pub fn write_checkpoint(
        &mut self,
        tip: sc::Tip,
        generation: u64,
        out: &mut impl Write,
    ) -> Result<u64> {
        self.gate.check()?;
        let network = self.network.ok_or(sc::Fault::Unsupported)?;
        if self.coin_cache.is_some() {
            self.checkpoint_coins()?;
        }
        let db = self.writer.get_mut().map_err(|_| StoreError::Uncertain)?;
        let tx = db.transaction()?;
        let m = schema::meta(&tx)?;
        require(
            (self.network, self.boot, tip, generation) == (m.network, m.boot, m.tip, m.generation)
                && m.coins_synced,
        )?;
        require(recover::journal(&tx, m)?.pending.is_none())?;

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
