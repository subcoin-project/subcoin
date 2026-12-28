//! Bounded 256-shard write-back UTXO cache backed by durable SQLite `coins`.
//!
//! Sharded by `key[0]` (first byte of SHA-256d txid) so flushing dirty entries in
//! shard order yields canonical `(txid, vout_be)` order for `WITHOUT ROWID` writes.
//! Clean entries are evicted when estimated memory exceeds `budget_bytes`; cache
//! misses fall through to the caller's pinned SQLite connection.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

use crate::{Result, btc, codec, require, sc, utxo};

pub(crate) const SHARDS: usize = 256;
pub(crate) const DEFAULT_CACHE_BUDGET_BYTES: usize = 512 * 1024 * 1024;
pub(crate) const MIN_CACHE_BUDGET_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const DEFAULT_MAX_REDO_LAG: u32 = 20_000;
const ENTRY_OVERHEAD_BYTES: usize = 128;

#[derive(Clone, Copy, Default)]
pub(crate) struct BuildTxidHasher;

pub(crate) struct TxidHasher(u64);

impl BuildHasher for BuildTxidHasher {
    type Hasher = TxidHasher;

    fn build_hasher(&self) -> Self::Hasher {
        TxidHasher(0)
    }
}

impl Hasher for TxidHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        if bytes.len() == 36 {
            let head = u64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            let vout = u32::from_be_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]);
            self.0 = head
                .wrapping_add(u64::from(vout).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                .wrapping_mul(0xbf58_476d_1ce4_e5b9);
        } else {
            for &b in bytes {
                self.0 = self.0.wrapping_mul(0x100_0000_01b3) ^ u64::from(b);
            }
        }
    }
}

#[derive(Clone)]
struct CacheEntry {
    /// `Some(bytes)` = live coin; `None` = tombstone (deleted while dirty).
    value: Option<Box<[u8]>>,
    dirty: bool,
}

impl CacheEntry {
    fn mem_bytes(&self) -> usize {
        ENTRY_OVERHEAD_BYTES + self.value.as_ref().map_or(0, |b| b.len())
    }
}

pub(crate) enum CacheLookup<'a> {
    Present(&'a [u8]),
    Absent,
    Miss,
}

type ShardMap = HashMap<[u8; 36], CacheEntry, BuildTxidHasher>;
#[cfg(test)]
pub(crate) type DirtyEntry = ([u8; 36], Option<Vec<u8>>);

pub(crate) struct CoinCache {
    shards: Box<[ShardMap]>,
    /// Per-shard unique dirty keys pushed once on clean->dirty transition so
    /// checkpoint flush and post-commit clear are O(dirty) instead of O(cache).
    dirty_keys: Box<[Vec<[u8; 36]>]>,
    generation: u64,
    budget_bytes: usize,
    live_bytes: usize,
    /// Full resident memory (`mem_bytes()`) of all dirty entries (including tombstones).
    resident_dirty_bytes: usize,
    dirty_count: usize,
    max_redo_lag: u32,
    evict_cursor: usize,
}

pub(crate) struct PreparedChanges {
    ops: Vec<PreparedOp>,
}

enum PreparedOp {
    Delete([u8; 36]),
    Insert([u8; 36], Vec<u8>),
}

impl CoinCache {
    pub(crate) fn new(generation: u64) -> Self {
        Self::with_budget(generation, configured_budget_bytes())
    }

    pub(crate) fn with_budget(generation: u64, budget_bytes: usize) -> Self {
        let shards = (0..SHARDS)
            .map(|_| HashMap::with_hasher(BuildTxidHasher))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let dirty_keys = (0..SHARDS)
            .map(|_| Vec::new())
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            shards,
            dirty_keys,
            generation,
            budget_bytes: budget_bytes.max(1024),
            live_bytes: 0,
            resident_dirty_bytes: 0,
            dirty_count: 0,
            max_redo_lag: configured_max_redo_lag(),
            evict_cursor: 0,
        }
    }

    pub(crate) fn set_budget_bytes(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes.max(MIN_CACHE_BUDGET_BYTES);
        self.evict_clean_if_needed();
    }

    #[allow(dead_code)]
    pub(crate) fn set_max_redo_lag(&mut self, lag: u32) {
        self.max_redo_lag = lag.max(1);
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn dirty_len(&self) -> usize {
        self.dirty_count
    }

    #[allow(dead_code)]
    pub(crate) fn dirty_bytes(&self) -> usize {
        self.resident_dirty_bytes
    }

    pub(crate) fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    /// Conservative upper bound on resident dirty bytes added by `changes`,
    /// using the authoritative `utxo::COIN_HEADER_LEN` encoding size.
    pub(crate) fn estimate_changes_bytes(changes: &[btc::Change]) -> usize {
        changes.iter().fold(0usize, |acc, ch| {
            let val_len = ch
                .after
                .as_ref()
                .map_or(0, |c| c.script.len().saturating_add(utxo::COIN_HEADER_LEN));
            acc.saturating_add(ENTRY_OVERHEAD_BYTES.saturating_add(val_len))
        })
    }

    /// True if applying `delta_bytes` at `next_tip_height` would exceed the hard
    /// `budget_bytes` ceiling or `max_redo_lag` limit.
    pub(crate) fn hard_bound_exceeded(
        &self,
        delta_bytes: usize,
        next_tip_height: u32,
        coins_height: u32,
    ) -> bool {
        self.resident_dirty_bytes.saturating_add(delta_bytes) > self.budget_bytes
            || next_tip_height.saturating_sub(coins_height) > self.max_redo_lag
    }

    /// Triggers flush when resident dirty memory hits 50% of budget (bounding
    /// resident dirty + flush scratch strictly within `budget_bytes`) or when
    /// redo lag reaches `max_redo_lag`.
    pub(crate) fn needs_flush(&self, tip_height: u32, coins_height: u32) -> bool {
        if self.dirty_count == 0 {
            return false;
        }
        let dirty_limit = self.budget_bytes / 2;
        self.resident_dirty_bytes >= dirty_limit
            || tip_height.saturating_sub(coins_height) >= self.max_redo_lag
    }

    pub(crate) fn lookup(&self, key: &[u8; 36]) -> CacheLookup<'_> {
        match self.shards[usize::from(key[0])].get(key) {
            Some(entry) => match entry.value.as_deref() {
                Some(bytes) => CacheLookup::Present(bytes),
                None => CacheLookup::Absent,
            },
            None => CacheLookup::Miss,
        }
    }

    pub(crate) fn prepare_changes(
        &self,
        changes: &[btc::Change],
        db_lookup: impl FnMut(&[u8; 36]) -> Result<Option<Vec<u8>>>,
    ) -> Result<PreparedChanges> {
        self.prepare_batch_changes(&[changes], db_lookup)
    }

    /// Pre-encodes and validates changes across one or more contiguous blocks against
    /// cached state with fallback to `db_lookup` on cache misses, without mutating `self`.
    pub(crate) fn prepare_batch_changes(
        &self,
        batches: &[&[btc::Change]],
        mut db_lookup: impl FnMut(&[u8; 36]) -> Result<Option<Vec<u8>>>,
    ) -> Result<PreparedChanges> {
        let total: usize = batches.iter().map(|b| b.len()).sum();
        let mut ops = Vec::with_capacity(total);
        let mut local: HashMap<[u8; 36], Option<usize>, BuildTxidHasher> =
            HashMap::with_capacity_and_hasher(total, BuildTxidHasher);

        for changes in batches {
            for ch in *changes {
                let k = codec::key_bytes(&ch.key);
                match (&ch.before, &ch.after) {
                    (Some(b), None) => {
                        let expected = utxo::coin(b);
                        require(!expected.is_empty())?;
                        let matches_expected = match local.get(&k) {
                            Some(Some(index)) => match ops.get(*index) {
                                Some(PreparedOp::Insert(_, bytes)) => {
                                    bytes.as_slice() == expected.as_slice()
                                }
                                _ => return Err(sc::Fault::Corrupt.into()),
                            },
                            Some(None) => false,
                            None => match self.lookup(&k) {
                                CacheLookup::Present(bytes) => bytes == expected.as_slice(),
                                CacheLookup::Absent => false,
                                CacheLookup::Miss => {
                                    db_lookup(&k)?.as_deref() == Some(expected.as_slice())
                                }
                            },
                        };
                        require(matches_expected)?;
                        local.insert(k, None);
                        ops.push(PreparedOp::Delete(k));
                    }
                    (None, Some(a)) => {
                        let encoded = utxo::coin(a);
                        require(!encoded.is_empty())?;
                        let occupied = match local.get(&k) {
                            Some(entry) => entry.is_some(),
                            None => match self.lookup(&k) {
                                CacheLookup::Present(_) => true,
                                CacheLookup::Absent => false,
                                CacheLookup::Miss => db_lookup(&k)?.is_some(),
                            },
                        };
                        require(!occupied)?;
                        local.insert(k, Some(ops.len()));
                        ops.push(PreparedOp::Insert(k, encoded));
                    }
                    _ => return Err(sc::Fault::Corrupt.into()),
                }
            }
        }
        Ok(PreparedChanges { ops })
    }

    /// Applies pre-validated changes after SQLite commit succeeds. Cannot fail.
    pub(crate) fn apply_prepared(&mut self, prepared: PreparedChanges, next_generation: u64) {
        for op in prepared.ops {
            let (k, new_val) = match op {
                PreparedOp::Delete(k) => (k, None),
                PreparedOp::Insert(k, v) => (k, Some(v.into_boxed_slice())),
            };
            self.upsert_entry(k, new_val, true);
        }
        self.generation = next_generation;
        self.evict_clean_if_needed();
    }

    /// Streams all dirty entries shard-by-shard in canonical `(txid, vout_be)` order
    /// by reference in O(dirty log dirty), touching zero clean entries.
    pub(crate) fn for_each_dirty_sorted<E>(
        &self,
        mut f: impl FnMut(&[u8; 36], Option<&[u8]>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let mut refs: Vec<(&[u8; 36], Option<&[u8]>)> = Vec::new();
        for (shard, keys) in self.shards.iter().zip(self.dirty_keys.iter()) {
            if keys.is_empty() {
                continue;
            }
            refs.clear();
            refs.reserve(keys.len());
            for k in keys {
                if let Some(entry) = shard.get(k)
                    && entry.dirty
                {
                    refs.push((k, entry.value.as_deref()));
                }
            }
            refs.sort_unstable_by_key(|a| a.0);
            for &(k, v) in &refs {
                f(k, v)?;
            }
        }
        Ok(())
    }

    /// Collects all dirty entries sorted in canonical `(txid, vout_be)` order WITHOUT clearing
    /// dirty flags so a rolled-back SQLite flush loses zero dirty state.
    #[cfg(test)]
    pub(crate) fn collect_dirty_sorted(&self) -> Vec<DirtyEntry> {
        let mut out = Vec::with_capacity(self.dirty_count);
        let _ = self.for_each_dirty_sorted::<std::convert::Infallible>(|k, v| {
            out.push((*k, v.map(|b| b.to_vec())));
            Ok(())
        });
        out
    }

    /// Marks all dirty entries clean and removes dirty tombstones ONLY after SQLite flush commits.
    pub(crate) fn clear_dirty_after_commit(&mut self) {
        for (shard, keys) in self.shards.iter_mut().zip(self.dirty_keys.iter_mut()) {
            for k in keys.drain(..) {
                let remove = if let Some(entry) = shard.get_mut(&k)
                    && entry.dirty
                {
                    self.resident_dirty_bytes =
                        self.resident_dirty_bytes.saturating_sub(entry.mem_bytes());
                    self.dirty_count = self.dirty_count.saturating_sub(1);
                    entry.dirty = false;
                    entry.value.is_none()
                } else {
                    false
                };
                if remove && let Some(old) = shard.remove(&k) {
                    self.live_bytes = self.live_bytes.saturating_sub(old.mem_bytes());
                }
            }
        }
        debug_assert_eq!(self.dirty_count, 0);
        debug_assert_eq!(self.resident_dirty_bytes, 0);
        self.evict_clean_if_needed();
    }

    /// Clears all cached entries after a write-through reorg/branch switch and advances generation.
    pub(crate) fn invalidate_all(&mut self, next_generation: u64) {
        for (shard, keys) in self.shards.iter_mut().zip(self.dirty_keys.iter_mut()) {
            shard.clear();
            keys.clear();
        }
        self.live_bytes = 0;
        self.resident_dirty_bytes = 0;
        self.dirty_count = 0;
        self.generation = next_generation;
    }

    pub(crate) fn set_generation(&mut self, next_generation: u64) {
        self.generation = next_generation;
    }

    fn upsert_entry(&mut self, k: [u8; 36], value: Option<Box<[u8]>>, dirty: bool) {
        let shard_idx = usize::from(k[0]);
        let shard = &mut self.shards[shard_idx];
        let mut was_dirty = false;
        if let Some(old) = shard.remove(&k) {
            let old_mem = old.mem_bytes();
            self.live_bytes = self.live_bytes.saturating_sub(old_mem);
            if old.dirty {
                was_dirty = true;
                self.resident_dirty_bytes = self.resident_dirty_bytes.saturating_sub(old_mem);
                self.dirty_count = self.dirty_count.saturating_sub(1);
            }
        }
        let entry = CacheEntry { value, dirty };
        let new_mem = entry.mem_bytes();
        self.live_bytes = self.live_bytes.saturating_add(new_mem);
        if entry.dirty {
            if !was_dirty {
                self.dirty_keys[shard_idx].push(k);
            }
            self.resident_dirty_bytes = self.resident_dirty_bytes.saturating_add(new_mem);
            self.dirty_count = self.dirty_count.saturating_add(1);
        }
        shard.insert(k, entry);
    }

    fn evict_clean_if_needed(&mut self) {
        if self.live_bytes <= self.budget_bytes {
            return;
        }
        for _ in 0..SHARDS {
            if self.live_bytes <= self.budget_bytes {
                break;
            }
            let idx = self.evict_cursor;
            self.evict_cursor = (self.evict_cursor + 1) % SHARDS;
            let shard = &mut self.shards[idx];
            let mut drop_keys = Vec::new();
            for (k, entry) in shard.iter() {
                if !entry.dirty {
                    drop_keys.push(*k);
                }
            }
            for k in drop_keys {
                if let Some(old) = shard.remove(&k) {
                    self.live_bytes = self.live_bytes.saturating_sub(old.mem_bytes());
                }
                if self.live_bytes <= self.budget_bytes {
                    break;
                }
            }
        }
    }
}

fn configured_budget_bytes() -> usize {
    std::env::var("SUBCOIN_DBCACHE_MIB")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|mib| mib.checked_mul(1024 * 1024))
        .filter(|&b| b >= MIN_CACHE_BUDGET_BYTES)
        .unwrap_or(DEFAULT_CACHE_BUDGET_BYTES)
}

fn configured_max_redo_lag() -> u32 {
    std::env::var("SUBCOIN_MAX_REDO_LAG")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(DEFAULT_MAX_REDO_LAG)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coin(height: u32, sats: u64) -> btc::Coin {
        btc::Coin {
            sats,
            height,
            coinbase: true,
            script: vec![0x51; 32],
        }
    }

    #[test]
    fn bounded_cache_evicts_clean_entries_and_preserves_dirty_tombstones() {
        let mut cache = CoinCache::with_budget(1, 2_048);
        let mut keys = Vec::new();
        for i in 0u8..20 {
            let k = btc::OutPoint {
                txid: [i; 32],
                vout: 0,
            };
            let p = cache
                .prepare_changes(
                    &[btc::Change {
                        key: k,
                        before: None,
                        after: Some(coin(1, u64::from(i) + 1)),
                    }],
                    |_| Ok(None),
                )
                .unwrap();
            cache.apply_prepared(p, u64::from(i) + 2);
            keys.push(k);
        }
        assert_eq!(cache.dirty_len(), 20);
        // Simulate SQLite commit -> entries become clean and excess clean entries evict under budget.
        cache.clear_dirty_after_commit();
        assert_eq!(cache.dirty_len(), 0);
        assert!(cache.live_bytes() <= cache.budget_bytes);

        // Spend an evicted key via db_lookup fallback; must record dirty Absent tombstone.
        let evicted_k = keys
            .iter()
            .find(|k| matches!(cache.lookup(&codec::key_bytes(k)), CacheLookup::Miss))
            .copied()
            .expect("at least one clean key evicted");
        let expected_coin = coin(1, u64::from(evicted_k.txid[0]) + 1);
        let p = cache
            .prepare_changes(
                &[btc::Change {
                    key: evicted_k,
                    before: Some(expected_coin.clone()),
                    after: None,
                }],
                |_| Ok(Some(utxo::coin(&expected_coin))),
            )
            .unwrap();
        cache.apply_prepared(p, 25);
        assert!(matches!(
            cache.lookup(&codec::key_bytes(&evicted_k)),
            CacheLookup::Absent
        ));
        let dirty = cache.collect_dirty_sorted();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0], (codec::key_bytes(&evicted_k), None));
    }

    #[test]
    fn prepare_handles_bip30_same_block_overwrite() {
        let mut cache = CoinCache::new(1);
        let k = btc::OutPoint {
            txid: [0xab; 32],
            vout: 2,
        };
        let c1 = coin(1, 50);
        let c2 = coin(3, 50);
        let p1 = cache
            .prepare_changes(
                &[btc::Change {
                    key: k,
                    before: None,
                    after: Some(c1.clone()),
                }],
                |_| Ok(None),
            )
            .unwrap();
        cache.apply_prepared(p1, 2);

        let p2 = cache
            .prepare_changes(
                &[
                    btc::Change {
                        key: k,
                        before: Some(c1),
                        after: None,
                    },
                    btc::Change {
                        key: k,
                        before: None,
                        after: Some(c2.clone()),
                    },
                ],
                |_| Ok(None),
            )
            .unwrap();
        cache.apply_prepared(p2, 3);
        assert!(matches!(
            cache.lookup(&codec::key_bytes(&k)),
            CacheLookup::Present(b) if b == utxo::coin(&c2).as_slice()
        ));
    }

    #[test]
    fn resident_dirty_threshold_bounds_tombstone_heavy_cache() {
        // Budget 2048 B -> 50% resident dirty threshold = 1024 B (~8 entries @ 128 B overhead).
        let mut cache = CoinCache::with_budget(1, 2_048);
        assert!(!cache.needs_flush(1, 0));
        let mut changes = Vec::new();
        for i in 0u8..9 {
            let c = coin(1, 10);
            changes.push(btc::Change {
                key: btc::OutPoint {
                    txid: [i; 32],
                    vout: 0,
                },
                before: Some(c),
                after: None,
            });
        }
        let prep = cache
            .prepare_changes(&changes, |_| Ok(Some(utxo::coin(&coin(1, 10)))))
            .unwrap();
        cache.apply_prepared(prep, 2);
        // 9 tombstones * 128 B = 1152 B >= 1024 B -> triggers flush before hitting 2048 B budget.
        assert!(cache.needs_flush(2, 0));
        assert!(cache.dirty_bytes() >= 1_024);
        // Hard ceiling rejects additional dirty bytes that would exceed 2048 B budget
        // and rejects advancing past max_redo_lag regardless of prior dirtiness.
        assert!(!cache.hard_bound_exceeded(512, 2, 0));
        assert!(cache.hard_bound_exceeded(1_024, 2, 0));
        assert!(!cache.hard_bound_exceeded(0, DEFAULT_MAX_REDO_LAG, 0));
        assert!(cache.hard_bound_exceeded(0, DEFAULT_MAX_REDO_LAG + 1, 0));

        // Clean cache also detects oversized redo lag and matches encoded coin growth exactly.
        let mut clean = CoinCache::with_budget(1, 4_096);
        assert!(clean.hard_bound_exceeded(0, DEFAULT_MAX_REDO_LAG + 1, 0));
        let create = [btc::Change {
            key: btc::OutPoint {
                txid: [0xaa; 32],
                vout: 0,
            },
            before: None,
            after: Some(coin(1, 50)),
        }];
        let est = CoinCache::estimate_changes_bytes(&create);
        let prep = clean.prepare_changes(&create, |_| Ok(None)).unwrap();
        clean.apply_prepared(prep, 2);
        assert_eq!(
            est,
            clean.dirty_bytes(),
            "estimator must match authoritative COIN_HEADER_LEN resident growth"
        );
    }
}
