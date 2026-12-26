//! PE-11. The peer query lease ends after materialization and before socket I/O.
use super::{
    Connection, Meta, Pin, Result, Store, StoreError, btc, read, require, sc, schema, utxo,
};
use crate::{codec, prune};
use btc::flags::Network;
use sc::{
    Fault, peer_read,
    retention::{RETAIN, oldest_required},
};

fn checked_floor(db: &Connection, m: Meta) -> Result<u32> {
    let floor = prune::floor(db)?;
    require(floor <= m.tip.height.saturating_sub(RETAIN))?;
    require(read::header(db, m, m.tip.height)? == Some(m.tip.hash))?;
    Ok(floor)
}

fn read_retained_body(pin: &Pin, height: u32, hash: btc::Hash, audit: bool) -> Result<Vec<u8>> {
    pin.check()?;
    let mut stmt = pin.db.prepare_cached(
        "SELECT b.tip,b.parent,b.body,CASE WHEN ?3 THEN b.undo END
         FROM active a JOIN blocks b ON b.hash=a.hash
         JOIN active p ON p.height=a.height-1 AND p.hash=b.parent
         WHERE a.height=?1 AND a.hash=?2 AND b.pruned=0
           AND length(b.tip)=68 AND length(b.parent)=32
           AND length(b.body) BETWEEN 81 AND 4000000
           AND length(b.undo) BETWEEN 4 AND 300000000",
    )?;
    let mut rows = stmt.query(rusqlite::params![height, hash.as_slice(), audit])?;
    let row = rows.next()?.ok_or(Fault::Corrupt)?;
    let tip = codec::parse_tip(&row.get::<_, [u8; 68]>(0)?)?;
    let parent: btc::Hash = row.get(1)?;
    let body: Vec<u8> = row.get(2)?;
    require(
        tip.height == height && tip.hash == hash && body.get(4..36) == Some(parent.as_slice()),
    )?;
    if height == pin.meta.tip.height {
        require(tip == pin.meta.tip)?;
    }
    if audit {
        // Connect and cold recovery compare the actual changes. Recheck decodability before advertising.
        utxo::parse_changes(row.get_ref(3)?.as_blob().map_err(|_| Fault::Corrupt)?)?;
    }
    Ok(body)
}

impl Store {
    /// Reject absent and out-of-window hashes before allocating a lease. Never authorizes a reply.
    pub fn peer_index(
        &self,
        tip: sc::Tip,
        generation: u64,
        hash: btc::Hash,
    ) -> Result<(u32, Option<u32>)> {
        self.gate.writer(|| {
            let db = self.writer.lock().map_err(|_| StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(
                self.network == Some(Network::Regtest)
                    && m.network == self.network
                    && m.boot == self.boot,
            )?;
            if (m.tip, m.generation) != (tip, generation) {
                return Err(Fault::Stale.into());
            }
            let floor = checked_floor(&db, m)?;
            let (count, height): (u32, Option<u32>) = db.query_row(
                "SELECT count(*),max(CASE WHEN a.hash=?3 THEN a.height END)
                 FROM active a JOIN blocks b ON b.hash=a.hash
                 JOIN active p ON p.height=a.height-1 AND p.hash=b.parent
                 WHERE a.height BETWEEN ?1 AND ?2 AND b.pruned=0",
                rusqlite::params![
                    oldest_required(tip.height).max(1),
                    tip.height,
                    hash.as_slice()
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            require(count == tip.height.min(RETAIN))?;
            Ok((floor, height))
        })
    }

    fn peer_pin<T>(
        &self,
        tip: sc::Tip,
        generation: u64,
        read: impl FnOnce(&Pin, u32) -> Result<T>,
    ) -> Result<T> {
        require(self.network == Some(Network::Regtest))?;
        let pin = self.snapshot(false)?;
        let result = (|| {
            pin.check()?;
            if (pin.meta.tip, pin.meta.generation) != (tip, generation) {
                return Err(Fault::Stale.into());
            }
            read(&pin, checked_floor(&pin.db, pin.meta)?)
        })();
        // An uncertain rollback overrides even a stale or expired request.
        pin.release()?;
        pin.check()?;
        result
    }

    pub fn verify_peer_window(
        &self,
        crypto: &impl btc::Crypto,
        tip: sc::Tip,
        generation: u64,
    ) -> Result<u32> {
        self.peer_pin(tip, generation, |pin, _| {
            let mut hash = tip.hash;
            // Genesis has no stored undo. Walk at most 288 linked bodies, one at a time.
            for height in (oldest_required(tip.height).max(1)..=tip.height).rev() {
                let raw = read_retained_body(pin, height, hash, true)?;
                hash = peer_read::check_body(crypto, &raw, hash)?.prev_block();
            }
            Ok(tip.height.min(RETAIN))
        })
    }

    pub fn read_peer_block(
        &self,
        crypto: &impl btc::Crypto,
        direct: &sc::append::Direct,
        plan: peer_read::Plan,
    ) -> Result<Vec<u8>> {
        self.peer_pin(plan.tip(), plan.generation(), |pin, floor| {
            let query = plan.query();
            let raw = read_retained_body(pin, query.height, query.hash, false)?;
            let reply = peer_read::SnapshotReply {
                boot: pin.meta.boot,
                id: plan.id(),
                generation: pin.meta.generation,
                tip: pin.meta.tip,
                floor,
                query,
                pinned_ms: pin.start_ms,
                raw,
            };
            Ok(plan.finish(crypto, direct, reply, self.now_ms())?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Genesis;
    impl btc::Crypto for Genesis {
        fn sha256d(&self, msg: &[u8]) -> btc::Hash {
            let bytes = sc::lineage::Lineage::genesis_bytes(Network::Regtest);
            if msg == &bytes[..80] {
                btc::native::genesis_hash(Network::Regtest)
            } else {
                assert_eq!(msg, &bytes[81..]);
                bytes[36..68].try_into().unwrap()
            }
        }
    }

    #[test]
    fn peer_pin_blocks_prune_and_releases_on_stale_and_failure() {
        let dir = std::env::temp_dir().join(format!(
            "subcoin-serve-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let network = Network::Regtest;
        let genesis = sc::lineage::Lineage::genesis(
            &Genesis,
            network,
            sc::lineage::Lineage::genesis_bytes(network),
        )
        .unwrap();
        let (store, _) = Store::create_native(&dir, &genesis).unwrap();
        let tip = genesis.tip();
        assert!(matches!(
            store.peer_pin(tip, 2, |_, _| Ok(())),
            Err(StoreError::Fault(Fault::Stale))
        ));
        let failed: Result<()> = store.peer_pin(tip, 1, |_, _| {
            std::thread::scope(|s| {
                let prune = s.spawn(|| store.gate.pruning(|| Ok(())));
                assert!(matches!(
                    prune.join().unwrap(),
                    Err(StoreError::Fault(Fault::Busy))
                ));
            });
            Err(Fault::Corrupt.into())
        });
        assert!(matches!(failed, Err(StoreError::Fault(Fault::Corrupt))));
        store.gate.pruning(|| Ok(())).unwrap();
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
