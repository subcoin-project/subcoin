use crate::{Result, Store, append, btc, codec, recover, require, sc, schema, utxo};
use rusqlite::Connection;
use rusqlite::params;
use sc::{
    extension::{Anchor, Extension},
    lineage::Lineage,
};

pub struct HistoricalReads<'a> {
    pub(crate) fork: Option<&'a crate::fork::Fork>,
    pub(crate) scratch: &'a Connection,
    pub(crate) history: &'a Connection,
    pub(crate) parent: u32,
    pub(crate) namespace: u64,
}

impl HistoricalReads<'_> {
    pub fn coin(&self, k: &btc::OutPoint) -> Result<Option<btc::Coin>> {
        if let Some(fork) = self.fork {
            return Ok(fork.delta.read(k, &mut |key| {
                crate::fork::coin(self.scratch, self.namespace, key).map_err(|_| sc::Fault::Corrupt)
            })?);
        }
        crate::fork::coin(self.scratch, self.namespace, k)
    }

    pub fn mtp(&self, height: u32) -> Result<u32> {
        require(height <= self.parent)?;
        if let Some(fork) = self.fork
            && height > fork.path.fork.height
        {
            let (tip, mtp) = fork
                .path
                .connect
                .get((height - fork.path.fork.height - 1) as usize)
                .ok_or(sc::Fault::Corrupt)?;
            require(tip.height == height)?;
            return Ok(*mtp);
        }
        Ok(self
            .history
            .query_row("SELECT mtp FROM active WHERE height=?1", [height], |r| {
                r.get(0)
            })?)
    }
}

pub struct Recovered {
    pub lineage: Lineage,
    pub generation: u64,
    pub journal: sc::Journal,
}

impl Store {
    /// Check a direct mainnet replay against a fresh stream, retaining the pruning boundary.
    pub fn resume_stream(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::start(dir, false, false, Some(genesis), |db, m| {
            require(m.network == Some(btc::flags::Network::Mainnet))?;
            crate::stream::audit(db, m, genesis, crypto, now, &mut fetch, &mut validate)
        })
    }

    /// Revalidate restored and retained history before making the store observable.
    pub fn reopen_native(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::reopen_native_mode(dir, genesis, crypto, now, fetch, validate, false)
    }

    /// Buffered variant: same audited verification, but `Self::start` fails closed unless
    /// `coins_synced == true`, and the clean `CoinCache` is hydrated from persisted `coins`.
    /// A pending reservation is preserved in `Recovered.journal` for `Direct::recover`.
    pub fn reopen_native_buffered(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    ) -> Result<(Self, u64, Recovered)> {
        Self::reopen_native_mode(dir, genesis, crypto, now, fetch, validate, true)
    }

    fn reopen_native_mode(
        dir: &std::path::Path,
        genesis: &Lineage,
        crypto: &impl btc::Crypto,
        now: u64,
        mut fetch: impl FnMut(u32, btc::Hash) -> Result<Vec<u8>>,
        mut validate: impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
        buffered: bool,
    ) -> Result<(Self, u64, Recovered)> {
        let (store, boot, recovered) = Self::start(
            dir,
            false,
            buffered,
            Some(genesis),
            |db, m| {
                let journal = recover::journal(db, m)?;
                crate::restore::prefix(db, m, genesis, crypto, now, &mut validate, &mut fetch)?;
                let network = m.network.ok_or(sc::Fault::Corrupt)?;
                if m.generation != u64::from(m.tip.height) + 1
                    || journal.pending.is_some_and(|r| {
                        matches!(
                            r.kind,
                            sc::Kind::Catalog | sc::Kind::Stage | sc::Kind::Prune
                        )
                    })
                    || journal.outcomes.iter().any(|o| {
                        matches!(
                            o.request.kind,
                            sc::Kind::Catalog | sc::Kind::Stage | sc::Kind::Prune
                        )
                    })
                {
                    return audit_branches(db, m, genesis, crypto, now, &mut validate, journal);
                }
                let mut audit = sc::resume::begin(genesis.clone(), m.generation, m.tip, journal)?;
                let h = m.tip.height;
                let valid:bool=db.query_row(
                "SELECT (SELECT count(*) FROM active)=?1+1 AND (SELECT count(*) FROM blocks)=?1
                 AND (SELECT mtp FROM active WHERE height=0)=?2 AND NOT EXISTS(SELECT 1 FROM staging)",
                rusqlite::params![h,genesis.context(now).parent_mtp],|r|r.get(0))?;
                require(valid)?;
                // Empty filename gives a private temporary database, deleted on close.
                let scratch = Connection::open("")?;
                scratch.execute_batch("BEGIN; CREATE TABLE coins(namespace BLOB NOT NULL, k BLOB NOT NULL, v BLOB NOT NULL, PRIMARY KEY(namespace,k)) STRICT, WITHOUT ROWID;")?;
                let mut stmt=db.prepare(
                "SELECT a.height,a.hash,a.mtp,b.parent,b.tip,b.body,b.undo,b.overwrite,b.admission,b.rebuilt
                 FROM active a JOIN blocks b ON b.hash=a.hash ORDER BY a.height")?;
                let mut rows = stmt.query([])?;
                for height in 1..=h {
                    let r = rows.next()?.ok_or(sc::Fault::Corrupt)?;
                    let tip = codec::parse_tip(&r.get::<_, Vec<u8>>(4)?)?;
                    let parent = audit.parent();
                    require(
                        tip.height == height
                            && r.get::<_, u32>(0)? == height
                            && r.get::<_, Vec<u8>>(1)? == tip.hash
                            && r.get::<_, Vec<u8>>(3)? == parent.tip().hash
                            && r.get::<_, u32>(8)? == height
                            && !r.get::<_, bool>(9)?,
                    )?;
                    let block = sc::append::Append {
                        staged: None,
                        branch: None,
                        network,
                        tip,
                        mtp: r.get(2)?,
                        raw: r.get(5)?,
                        changes: utxo::parse_changes(&r.get::<_, Vec<u8>>(6)?)?,
                        overwrite: r.get(7)?,
                    };
                    let id = u64::from(height);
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
                        history: db,
                        parent: height - 1,
                        namespace: m.namespace,
                    };
                    let ext = validate(&view, parent, anchor, &block.raw)?;
                    audit.verify_block(crypto, &block, &ext, now)?;
                    append::write_changes(&scratch, m.namespace, &block.changes)?;
                }
                require(rows.next()?.is_none())?;
                compare(db, &scratch)?;
                let (lineage, journal) = audit.finish()?;
                Ok(Recovered {
                    lineage,
                    journal,
                    generation: m.generation,
                })
            },
        )?;
        if buffered {
            let db = store
                .writer
                .lock()
                .map_err(|_| crate::StoreError::Uncertain)?;
            let mut cache = store
                .coin_cache
                .as_ref()
                .ok_or(sc::Fault::Corrupt)?
                .write()
                .map_err(|_| crate::StoreError::Uncertain)?;
            let m = schema::meta(&db)?;
            require(m.coins_synced && cache.generation() == m.generation)?;
            let ns = m.namespace.to_be_bytes();
            let mut stmt = db.prepare("SELECT k, v FROM coins WHERE namespace = ?1 ORDER BY k")?;
            let mut rows = stmt.query(params![ns.as_slice()])?;
            while let Some(row) = rows.next()? {
                let k: Vec<u8> = row.get(0)?;
                let v: Vec<u8> = row.get(1)?;
                let k: [u8; 36] = k.try_into().map_err(|_| sc::Fault::Corrupt)?;
                cache.insert_hydrated(k, v);
            }
            require(cache.dirty_len() == 0)?;
        }
        Ok((store, boot, recovered))
    }
}

pub(crate) fn compare(db: &Connection, scratch: &Connection) -> Result<()> {
    compare_rows(
        db,
        scratch,
        "SELECT namespace,k,v FROM coins ORDER BY namespace,k",
    )
}
fn compare_rows(db: &Connection, scratch: &Connection, query: &str) -> Result<()> {
    let mut expected = scratch.prepare(query)?;
    let mut actual = db.prepare(query)?;
    let (mut a, mut b) = (expected.query([])?, actual.query([])?);
    while let Some(row) = a.next()? {
        let other = b.next()?.ok_or(sc::Fault::Corrupt)?;
        for i in 0..3 {
            require(row.get_ref(i)? == other.get_ref(i)?)?
        }
    }
    require(b.next()?.is_none())
}

// Reconstruct each admitted parent from already audited rows. The final active
// index cannot serve as the historical UTXO view for a competing branch.
pub(crate) fn audit_branches(
    db: &Connection,
    m: crate::Meta,
    genesis: &Lineage,
    crypto: &impl btc::Crypto,
    now: u64,
    validate: &mut impl FnMut(&HistoricalReads<'_>, &Lineage, Anchor, &[u8]) -> Result<Extension>,
    journal: sc::Journal,
) -> Result<Recovered> {
    use sc::{Fault, native_audit::Admissions};
    let network = m.network.ok_or(Fault::Corrupt)?;
    let mut audit = Admissions::begin(genesis.tip(), m.generation, m.tip, journal)?;
    require(db.query_row("SELECT NOT EXISTS(SELECT 1 FROM staging)", [], |r| r.get(0))?)?;
    let scratch = Connection::open("")?;
    scratch.execute_batch("BEGIN")?;
    crate::schema::initialize(
        &scratch,
        genesis.tip(),
        m.network,
        genesis.context(now).parent_mtp,
    )?;
    let mut lineage = genesis.clone();
    let mut state = crate::Meta {
        tip: genesis.tip(),
        generation: 1,
        ..m
    };
    let mut stmt=db.prepare("SELECT hash,admission,parent,tip,body,undo,overwrite,rebuilt FROM blocks ORDER BY admission")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id = state.generation;
        require(id < m.generation && row.get::<_, u64>(1)? == id && !row.get::<_, bool>(7)?)?;
        let tip = codec::parse_tip(&row.get::<_, Vec<u8>>(3)?)?;
        let raw: Vec<u8> = row.get(4)?;
        let hash: btc::Hash = row
            .get::<_, Vec<u8>>(2)?
            .try_into()
            .map_err(|_| Fault::Corrupt)?;
        require(row.get::<_, Vec<u8>>(0)? == tip.hash && raw.get(4..36) == Some(hash.as_slice()))?;
        let fork = if hash == state.tip.hash {
            None
        } else {
            Some(crate::fork::reconstruct(
                &scratch, db, state, crypto, hash, now,
            )?)
        };
        let parent = fork.as_ref().map_or(&lineage, |f| &f.parent);
        let view = HistoricalReads {
            fork: fork.as_ref(),
            scratch: &scratch,
            history: &scratch,
            parent: parent.tip().height,
            namespace: m.namespace,
        };
        let anchor = Anchor {
            boot: m.boot,
            generation: id,
            snapshot: id,
            job: id,
            now,
        };
        let ext = validate(&view, parent, anchor, &raw)?;
        let overwrite = row.get(6)?;
        require(
            ext.anchor() == anchor
                && ext.parent() == parent.tip()
                && ext.next().tip() == tip
                && ext.overwrite() == overwrite
                && ext.digest() == crypto.sha256d(&raw)
                && row
                    .get_ref(5)?
                    .as_blob()
                    .is_ok_and(|stored| stored == utxo::changes(ext.changes())),
        )?;
        let (next, changes) = ext.into_parts();
        let mtp = next.context(now).parent_mtp;
        let block = sc::append::Append {
            staged: None,
            branch: fork.map(|f| f.path),
            network,
            raw,
            tip,
            changes,
            overwrite,
            mtp,
        };
        audit.accept(&block, crypto)?;
        if sc::native_route::wins(state.tip, tip) {
            if block.branch.is_some() {
                crate::native_publish::switch(&scratch, db, state, &block)?;
            } else {
                append::write_changes(&scratch, state.namespace, &block.changes)?;
                require(
                    scratch.execute(
                        "INSERT INTO active (height,hash,mtp) VALUES (?1,?2,?3)",
                        rusqlite::params![tip.height, tip.hash.as_slice(), mtp],
                    )? == 1,
                )?;
            }
            lineage = next;
            state.tip = tip;
        }
        state.generation = id.checked_add(1).ok_or(Fault::Overflow)?;
    }
    require(state.tip == m.tip && state.generation == m.generation)?;
    let journal = audit.finish()?;
    compare(db, &scratch)?;
    compare_rows(
        db,
        &scratch,
        "SELECT height,hash,mtp FROM active ORDER BY height",
    )?;
    Ok(Recovered {
        lineage,
        journal,
        generation: m.generation,
    })
}
