//! 256-shard in-memory UTXO cache for fail-closed bulk archive replay.
//!
//! Sharded by `key[0]` (first byte of SHA-256d txid) so sorting shards `0..256`
//! yields exact canonical `(txid, vout_be)` order for checkpoints and final
//! right-edge SQLite `WITHOUT ROWID` flushes.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

use crate::{Result, btc, codec, require, sc, utxo};

pub(crate) const SHARDS: usize = 256;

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
        // Keys are 36 bytes: 32-byte SHA-256d txid + 4-byte BE vout.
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

pub(crate) type ShardMap = HashMap<[u8; 36], Vec<u8>, BuildTxidHasher>;

pub(crate) struct CoinCache {
    shards: Box<[ShardMap]>,
    len: u64,
    generation: u64,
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
        let shards = (0..SHARDS)
            .map(|_| HashMap::with_hasher(BuildTxidHasher))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            shards,
            len: 0,
            generation,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn get(&self, key: &[u8; 36]) -> Option<&[u8]> {
        self.shards[usize::from(key[0])].get(key).map(Vec::as_slice)
    }

    pub(crate) fn shard(&self, idx: usize) -> &ShardMap {
        &self.shards[idx]
    }

    pub(crate) fn take_shard(&mut self, idx: usize) -> ShardMap {
        let taken = std::mem::replace(&mut self.shards[idx], HashMap::with_hasher(BuildTxidHasher));
        self.len = self.len.saturating_sub(taken.len() as u64);
        taken
    }

    /// Pre-encodes and validates all changes against the current cache before SQLite commits,
    /// handling same-block spend/create pairs (including BIP30 overwrites) without mutating `self`.
    pub(crate) fn prepare_changes(&self, changes: &[btc::Change]) -> Result<PreparedChanges> {
        let mut ops = Vec::with_capacity(changes.len());
        let mut local: HashMap<[u8; 36], Option<Vec<u8>>, BuildTxidHasher> =
            HashMap::with_capacity_and_hasher(changes.len(), BuildTxidHasher);

        for ch in changes {
            let k = codec::key_bytes(&ch.key);
            match (&ch.before, &ch.after) {
                (Some(b), None) => {
                    let expected = utxo::coin(b);
                    require(!expected.is_empty())?;
                    let current = match local.get(&k) {
                        Some(entry) => entry.as_deref(),
                        None => self.get(&k),
                    };
                    require(current == Some(expected.as_slice()))?;
                    local.insert(k, None);
                    ops.push(PreparedOp::Delete(k));
                }
                (None, Some(a)) => {
                    let encoded = utxo::coin(a);
                    require(!encoded.is_empty())?;
                    let occupied = match local.get(&k) {
                        Some(entry) => entry.is_some(),
                        None => self.get(&k).is_some(),
                    };
                    require(!occupied)?;
                    local.insert(k, Some(encoded.clone()));
                    ops.push(PreparedOp::Insert(k, encoded));
                }
                _ => return Err(sc::Fault::Corrupt.into()),
            }
        }
        Ok(PreparedChanges { ops })
    }

    /// Applies pre-validated changes after SQLite commit succeeds. Cannot fail.
    pub(crate) fn apply_prepared(&mut self, prepared: PreparedChanges, next_generation: u64) {
        for op in prepared.ops {
            match op {
                PreparedOp::Delete(k) => {
                    let removed = self.shards[usize::from(k[0])].remove(&k);
                    debug_assert!(removed.is_some());
                    if removed.is_some() {
                        self.len = self.len.saturating_sub(1);
                    }
                }
                PreparedOp::Insert(k, v) => {
                    let prev = self.shards[usize::from(k[0])].insert(k, v);
                    debug_assert!(prev.is_none());
                    if prev.is_none() {
                        self.len = self.len.saturating_add(1);
                    }
                }
            }
        }
        self.generation = next_generation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coin(height: u32, sats: u64) -> btc::Coin {
        btc::Coin {
            sats,
            height,
            coinbase: true,
            script: vec![0x51],
        }
    }

    #[test]
    fn prepare_validates_same_block_spend_overwrite_and_rejects_mismatch_without_mutating() {
        let mut cache = CoinCache::new(1);
        let k = btc::OutPoint {
            txid: [0xab; 32],
            vout: 2,
        };
        let c1 = coin(1, 50);
        let c2 = coin(3, 50);

        let p1 = cache
            .prepare_changes(&[btc::Change {
                key: k,
                before: None,
                after: Some(c1.clone()),
            }])
            .unwrap();
        cache.apply_prepared(p1, 2);
        assert_eq!((cache.len(), cache.generation()), (1, 2));
        assert_eq!(
            cache.get(&codec::key_bytes(&k)),
            Some(utxo::coin(&c1).as_slice())
        );

        // Duplicate insert must fail without mutating cache.
        assert!(
            cache
                .prepare_changes(&[btc::Change {
                    key: k,
                    before: None,
                    after: Some(c2.clone()),
                }])
                .is_err()
        );
        assert_eq!((cache.len(), cache.generation()), (1, 2));

        // Same-block spend + re-create (BIP30 overwrite) must succeed atomically.
        let p2 = cache
            .prepare_changes(&[
                btc::Change {
                    key: k,
                    before: Some(c1.clone()),
                    after: None,
                },
                btc::Change {
                    key: k,
                    before: None,
                    after: Some(c2.clone()),
                },
            ])
            .unwrap();
        cache.apply_prepared(p2, 3);
        assert_eq!((cache.len(), cache.generation()), (1, 3));
        assert_eq!(
            cache.get(&codec::key_bytes(&k)),
            Some(utxo::coin(&c2).as_slice())
        );

        // Wrong before-image must fail without mutating cache.
        assert!(
            cache
                .prepare_changes(&[btc::Change {
                    key: k,
                    before: Some(c1),
                    after: None,
                }])
                .is_err()
        );
        assert_eq!(
            cache.get(&codec::key_bytes(&k)),
            Some(utxo::coin(&c2).as_slice())
        );
    }
}
