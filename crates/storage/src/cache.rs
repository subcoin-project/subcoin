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
const DISK_FILTER_MIN_BUDGET_BYTES: usize = 256 * 1024 * 1024;
const DISK_FILTER_MIN_BYTES: usize = 16 * 1024 * 1024;
const DISK_FILTER_MAX_BYTES: usize = 512 * 1024 * 1024;

/// Fixed-size zero-false-negative 4-probe Bloom filter over live keys in SQLite `coins`.
///
/// Soundness invariant: every key currently stored in SQLite `coins` for the active
/// namespace has all 4 probe bits set. Returning `false` from `might_contain` therefore
/// guarantees the key is absent on disk; `true` falls through to SQLite.
pub(crate) struct DiskFilter {
    words: Box<[u64]>,
    bit_mask: usize,
    inserts: usize,
    /// Live key count observed when this filter was built from SQLite `coins`.
    base_live: usize,
}

impl DiskFilter {
    pub(crate) fn desired_bytes(budget_bytes: usize) -> usize {
        if budget_bytes < DISK_FILTER_MIN_BUDGET_BYTES {
            return 0;
        }
        let target = (budget_bytes / 16).clamp(DISK_FILTER_MIN_BYTES, DISK_FILTER_MAX_BYTES);
        // Round down to a power of two >= 8 bytes so bit indexing uses a mask.
        let pow2 = 1usize << (usize::BITS - 1 - target.leading_zeros());
        pow2.max(8)
    }

    pub(crate) fn new_bytes(bytes: usize) -> Self {
        let bytes = bytes.max(8);
        debug_assert!(bytes.is_power_of_two());
        let word_count = bytes / 8;
        Self {
            words: vec![0u64; word_count].into_boxed_slice(),
            bit_mask: bytes * 8 - 1,
            inserts: 0,
            base_live: 0,
        }
    }

    /// Snapshots the scanned live-key count so rebuild triggers only after enough
    /// post-build inserts accumulate to justify rescanning SQLite `coins`.
    pub(crate) fn finish_build(&mut self) {
        self.base_live = self.inserts;
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.words.len() * 8
    }

    pub(crate) fn is_saturated(&self) -> bool {
        let threshold = (self.bit_mask + 1) / 8;
        let added = self.inserts.saturating_sub(self.base_live);
        self.inserts > threshold && added > self.base_live.max(threshold) / 2
    }

    #[inline]
    fn probes(&self, k: &[u8; 36]) -> [usize; 4] {
        let vout = u64::from(u32::from_be_bytes([k[32], k[33], k[34], k[35]]));
        let w0 = u64::from_le_bytes([k[0], k[1], k[2], k[3], k[4], k[5], k[6], k[7]]);
        let w1 = u64::from_le_bytes([k[8], k[9], k[10], k[11], k[12], k[13], k[14], k[15]]);
        let w2 = u64::from_le_bytes([k[16], k[17], k[18], k[19], k[20], k[21], k[22], k[23]]);
        let w3 = u64::from_le_bytes([k[24], k[25], k[26], k[27], k[28], k[29], k[30], k[31]]);
        let h0 = w0
            .wrapping_add(vout.wrapping_mul(0x9e37_79b9_7f4a_7c15))
            .wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let h1 = w1
            .wrapping_add(vout.wrapping_mul(0x94d0_49bb_1331_11eb))
            .wrapping_mul(0xd6e8_feb8_6659_fd93);
        let h2 = w2
            .wrapping_add(vout.wrapping_mul(0xa24b_aed4_963e_e407))
            .wrapping_mul(0x9fb2_1c65_1e98_df25);
        let h3 = w3
            .wrapping_add(vout.wrapping_mul(0xc2b2_ae3d_27d4_eb4f))
            .wrapping_mul(0x2545_f491_4f6c_dd1d);
        let m = self.bit_mask;
        [
            ((h0 ^ (h0 >> 32)) as usize) & m,
            ((h1 ^ (h1 >> 32)) as usize) & m,
            ((h2 ^ (h2 >> 32)) as usize) & m,
            ((h3 ^ (h3 >> 32)) as usize) & m,
        ]
    }

    #[inline]
    pub(crate) fn insert(&mut self, k: &[u8; 36]) {
        for idx in self.probes(k) {
            self.words[idx >> 6] |= 1u64 << (idx & 63);
        }
        self.inserts = self.inserts.saturating_add(1);
    }

    #[inline]
    pub(crate) fn might_contain(&self, k: &[u8; 36]) -> bool {
        for idx in self.probes(k) {
            if (self.words[idx >> 6] & (1u64 << (idx & 63))) == 0 {
                return false;
            }
        }
        true
    }
}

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
    disk_filter: Option<DiskFilter>,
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
            disk_filter: None,
        }
    }

    pub(crate) fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    pub(crate) fn filter_bytes(&self) -> usize {
        self.disk_filter.as_ref().map_or(0, DiskFilter::byte_len)
    }

    pub(crate) fn entry_budget_bytes(&self) -> usize {
        self.budget_bytes.saturating_sub(self.filter_bytes())
    }

    pub(crate) fn set_budget_bytes(&mut self, budget_bytes: usize) {
        // Floor the effective budget at `resident_dirty_bytes` so shrinking never
        // leaves unflushed dirty entries above `entry_budget_bytes`.
        self.budget_bytes = budget_bytes
            .max(MIN_CACHE_BUDGET_BYTES)
            .max(self.resident_dirty_bytes);
        let cur_filter = self.filter_bytes();
        let desired = DiskFilter::desired_bytes(self.budget_bytes);
        if cur_filter > 0
            && (desired == 0
                || cur_filter != desired
                || self.resident_dirty_bytes > self.budget_bytes.saturating_sub(cur_filter))
        {
            self.disk_filter = None;
        }
        self.evict_clean_if_needed();
    }

    pub(crate) fn disable_disk_filter(&mut self) {
        self.disk_filter = None;
    }

    /// Evicts clean entries down to the post-filter entry budget before allocating `filter_bytes`.
    pub(crate) fn reserve_filter_space(&mut self, filter_bytes: usize) {
        self.evict_clean_to_cap(self.budget_bytes.saturating_sub(filter_bytes));
    }

    pub(crate) fn install_disk_filter(&mut self, filter: DiskFilter) {
        self.disk_filter = Some(filter);
        self.evict_clean_if_needed();
    }

    pub(crate) fn mark_disk_inserted(&mut self, k: &[u8; 36]) {
        if let Some(ref mut f) = self.disk_filter {
            f.insert(k);
        }
    }

    pub(crate) fn disk_filter_needs_rebuild(&self) -> bool {
        let desired = DiskFilter::desired_bytes(self.budget_bytes);
        if desired == 0 {
            return false;
        }
        if self.resident_dirty_bytes > self.budget_bytes.saturating_sub(desired) {
            return false;
        }
        match &self.disk_filter {
            None => true,
            Some(f) => f.byte_len() != desired || f.is_saturated(),
        }
    }

    #[inline]
    pub(crate) fn disk_definitely_absent(&self, k: &[u8; 36]) -> bool {
        self.disk_filter
            .as_ref()
            .is_some_and(|f| !f.might_contain(k))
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

    #[cfg(test)]
    pub(crate) fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    pub(crate) fn total_resident_bytes(&self) -> usize {
        self.live_bytes.saturating_add(self.filter_bytes())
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
    /// `entry_budget_bytes` ceiling (leaving room for `disk_filter`) or `max_redo_lag` limit.
    pub(crate) fn hard_bound_exceeded(
        &self,
        delta_bytes: usize,
        next_tip_height: u32,
        coins_height: u32,
    ) -> bool {
        self.resident_dirty_bytes.saturating_add(delta_bytes) > self.entry_budget_bytes()
            || next_tip_height.saturating_sub(coins_height) > self.max_redo_lag
    }

    /// Triggers flush when resident dirty memory hits 50% of `entry_budget_bytes`
    /// or when redo lag reaches `max_redo_lag`.
    pub(crate) fn needs_flush(&self, tip_height: u32, coins_height: u32) -> bool {
        if self.dirty_count == 0 {
            return false;
        }
        let dirty_limit = self.entry_budget_bytes() / 2;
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
                                    if self.disk_definitely_absent(&k) {
                                        false
                                    } else {
                                        db_lookup(&k)?.as_deref() == Some(expected.as_slice())
                                    }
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
                                CacheLookup::Miss => {
                                    if self.disk_definitely_absent(&k) {
                                        false
                                    } else {
                                        db_lookup(&k)?.is_some()
                                    }
                                }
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

    /// Populates clean entries fetched from SQLite during `DirectReadPin`,
    /// stopping before exceeding `entry_budget_bytes` and never touching existing keys.
    pub(crate) fn insert_clean_batch(&mut self, entries: Vec<([u8; 36], Vec<u8>)>) {
        let cap = self.entry_budget_bytes();
        for (k, v) in entries {
            let entry = CacheEntry {
                value: Some(v.into_boxed_slice()),
                dirty: false,
            };
            let mem = entry.mem_bytes();
            if self.live_bytes.saturating_add(mem) > cap {
                break;
            }
            let shard = &mut self.shards[usize::from(k[0])];
            if shard.contains_key(&k) {
                continue;
            }
            self.live_bytes = self.live_bytes.saturating_add(mem);
            shard.insert(k, entry);
        }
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
        // Write-through/branch writes modify SQLite `coins` directly; disable filter until rebuild.
        self.disk_filter = None;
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
        self.evict_clean_to_cap(self.entry_budget_bytes());
    }

    fn evict_clean_to_cap(&mut self, cap: usize) {
        if self.live_bytes <= cap {
            return;
        }
        for _ in 0..SHARDS {
            if self.live_bytes <= cap {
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
                if self.live_bytes <= cap {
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

    #[test]
    fn disk_filter_soundness_budget_accounting_and_clean_batch_insert() {
        let mut cache = CoinCache::with_budget(1, 4_096);
        let mut filter = DiskFilter::new_bytes(1_024);
        let on_disk_k = codec::key_bytes(&btc::OutPoint {
            txid: [0x11; 32],
            vout: 0,
        });
        let absent_k = codec::key_bytes(&btc::OutPoint {
            txid: [0x22; 32],
            vout: 1,
        });
        filter.insert(&on_disk_k);
        cache.install_disk_filter(filter);

        // Filter bytes reduce entry_budget_bytes and count toward total_resident_bytes.
        assert_eq!(cache.filter_bytes(), 1_024);
        assert_eq!(cache.entry_budget_bytes(), 3_072);
        assert_eq!(cache.total_resident_bytes(), 1_024);
        assert!(!cache.disk_definitely_absent(&on_disk_k));
        assert!(cache.disk_definitely_absent(&absent_k));

        // prepare_changes skips db_lookup for definitely-absent newly created keys.
        let mut lookups = 0usize;
        let p = cache
            .prepare_changes(
                &[btc::Change {
                    key: btc::OutPoint {
                        txid: [0x22; 32],
                        vout: 1,
                    },
                    before: None,
                    after: Some(coin(1, 50)),
                }],
                |_| {
                    lookups += 1;
                    Ok(None)
                },
            )
            .unwrap();
        assert_eq!(
            lookups, 0,
            "disk_filter must short-circuit absent new output"
        );
        cache.apply_prepared(p, 2);

        // insert_clean_batch populates clean hits without exceeding entry_budget_bytes
        // and never clobbers an existing dirty entry.
        let on_disk_bytes = utxo::coin(&coin(1, 77));
        let dirty_bytes_before = cache.dirty_bytes();
        cache.insert_clean_batch(vec![
            (absent_k, vec![0xff; 20]),
            (on_disk_k, on_disk_bytes.clone()),
        ]);
        assert!(matches!(
            cache.lookup(&on_disk_k),
            CacheLookup::Present(b) if b == on_disk_bytes.as_slice()
        ));
        assert_eq!(cache.dirty_bytes(), dirty_bytes_before);
        assert!(cache.total_resident_bytes() <= cache.budget_bytes());

        // invalidate_all disables disk_filter so subsequent reads conservatively hit SQLite.
        cache.invalidate_all(3);
        assert_eq!(cache.filter_bytes(), 0);
        assert!(!cache.disk_definitely_absent(&absent_k));

        // Saturation uses post-build inserts: an already-dense rebuilt filter does not
        // immediately trigger another full SQLite scan until > max(base_live, threshold)/2
        // additional keys are inserted.
        let mut dense = DiskFilter::new_bytes(8); // threshold = 8 keys
        for i in 0..20u32 {
            let mut k = [0u8; 36];
            k[..4].copy_from_slice(&i.to_le_bytes());
            dense.insert(&k);
        }
        dense.finish_build();
        assert!(
            !dense.is_saturated(),
            "freshly rebuilt dense filter must not immediately rescan"
        );
        for i in 20..30u32 {
            let mut k = [0u8; 36];
            k[..4].copy_from_slice(&i.to_le_bytes());
            dense.insert(&k);
        }
        assert!(!dense.is_saturated());
        let extra_k = [0x99u8; 36];
        dense.insert(&extra_k);
        assert!(
            dense.is_saturated(),
            "filter must rescan once added keys exceed base_live/2"
        );

        // reserve_filter_space evicts clean entries down to (budget - filter_bytes)
        // before filter allocation, and set_budget_bytes never leaves dirty > entry_budget
        // even when resident dirty bytes exceed MIN_CACHE_BUDGET_BYTES (16 MiB).
        let mut sized = CoinCache::with_budget(1, 20 * 1024 * 1024);
        sized.insert_clean_batch(vec![(on_disk_k, vec![1u8; 4096])]);
        assert!(sized.live_bytes() > 0);
        sized.reserve_filter_space(20 * 1024 * 1024);
        assert_eq!(sized.live_bytes(), 0);

        let large_dirty_changes: Vec<btc::Change> = (0u32..2_000)
            .map(|vout| btc::Change {
                key: btc::OutPoint {
                    txid: [0x55; 32],
                    vout,
                },
                before: None,
                after: Some(btc::Coin {
                    sats: 50,
                    height: 1,
                    coinbase: false,
                    script: vec![0x51; 9_000],
                }),
            })
            .collect();
        let p2 = sized
            .prepare_changes(&large_dirty_changes, |_| Ok(None))
            .unwrap();
        sized.apply_prepared(p2, 2);
        assert!(sized.dirty_bytes() > MIN_CACHE_BUDGET_BYTES);
        sized.set_budget_bytes(1);
        assert_eq!(sized.budget_bytes(), sized.dirty_bytes());
        assert!(sized.dirty_bytes() <= sized.entry_budget_bytes());
    }
}
