use alloc::collections::{BTreeMap, BTreeSet};
use core::mem::size_of;
use subcoin_consensus::{Change, Coin, OutPoint};

use crate::Fault;
use crate::undo_check::{CoinRef, Transition, classify_change, opt_coin_eq};

const MAX_BYTES: usize = 128 * 1024 * 1024;
const ENTRY_OVERHEAD: usize = size_of::<OutPoint>() + size_of::<Option<Coin>>() + 64;
const SCRATCH_ENTRY: usize = size_of::<OutPoint>() + 32;

/// Discard the whole candidate if any change fails.
#[derive(Debug, Default)]
pub struct Delta {
    entries: BTreeMap<OutPoint, Option<Coin>>,
    charge: usize,
    poisoned: bool,
}

/// Only an unmapped key may read the base. Some(None) records a spend.
pub fn lookup<T>(
    entry: Option<Option<T>>,
    base: impl FnOnce() -> Result<Option<T>, Fault>,
) -> Result<Option<T>, Fault> {
    entry.map_or_else(base, Ok)
}

impl Delta {
    pub fn read(
        &self,
        key: &OutPoint,
        base: &mut impl FnMut(&OutPoint) -> Result<Option<Coin>, Fault>,
    ) -> Result<Option<Coin>, Fault> {
        if self.poisoned {
            return Err(Fault::Corrupt);
        }
        lookup(self.entries.get(key).cloned(), || base(key))
    }

    pub fn disconnect(
        &mut self,
        changes: &[Change],
        base: &mut impl FnMut(&OutPoint) -> Result<Option<Coin>, Fault>,
    ) -> Result<(), Fault> {
        self.run(changes.iter().rev(), true, base)
    }

    pub fn connect(
        &mut self,
        changes: &[Change],
        base: &mut impl FnMut(&OutPoint) -> Result<Option<Coin>, Fault>,
    ) -> Result<(), Fault> {
        self.run(changes.iter(), false, base)
    }

    fn run<'a>(
        &mut self,
        iter: impl Iterator<Item = &'a Change>,
        reverse: bool,
        base: &mut impl FnMut(&OutPoint) -> Result<Option<Coin>, Fault>,
    ) -> Result<(), Fault> {
        if self.poisoned {
            return Err(Fault::Corrupt);
        }
        let res = self.apply(iter, reverse, base);
        if res.is_err() {
            self.poisoned = true;
            self.entries.clear();
            self.charge = 0;
        }
        res
    }

    fn apply<'a>(
        &mut self,
        iter: impl Iterator<Item = &'a Change>,
        reverse: bool,
        base: &mut impl FnMut(&OutPoint) -> Result<Option<Coin>, Fault>,
    ) -> Result<(), Fault> {
        let (mut removed, mut scratch) = (BTreeSet::new(), 0usize);
        for ch in iter {
            let (exp, next) = if reverse {
                (&ch.after, &ch.before)
            } else {
                (&ch.before, &ch.after)
            };
            let already_removed = removed.contains(&ch.key);
            let is_remove = match classify_change(exp.is_some(), next.is_some(), already_removed) {
                Transition::Spend => true,
                Transition::Create => false,
                Transition::Unsupported => return Err(Fault::Unsupported),
                Transition::Corrupt => return Err(Fault::Corrupt),
            };
            let entry = self.entries.get(&ch.key);
            let from_base;
            let current = match entry {
                Some(coin) => coin,
                None => {
                    from_base = base(&ch.key)?;
                    &from_base
                }
            };
            if !opt_coin_eq(current.as_ref().map(coin_ref), exp.as_ref().map(coin_ref)) {
                return Err(Fault::Corrupt);
            }
            let add = if is_remove && !already_removed {
                SCRATCH_ENTRY
            } else {
                0
            };
            let ns = scratch.checked_add(add).ok_or(Fault::Unavailable)?;
            let old = entry.map_or(Ok(0), |e| entry_bytes(e.as_ref()))?;
            let new = entry_bytes(next.as_ref())?;
            let nc = self
                .charge
                .checked_sub(old)
                .ok_or(Fault::Corrupt)?
                .checked_add(new)
                .ok_or(Fault::Unavailable)?;
            if nc.checked_add(ns).ok_or(Fault::Unavailable)? >= MAX_BYTES {
                return Err(Fault::Unavailable);
            }
            let val = next.clone();
            self.entries.insert(ch.key, val);
            self.charge = nc;
            if add != 0 {
                removed.insert(ch.key);
                scratch = ns;
            }
        }
        Ok(())
    }
}

fn coin_ref(coin: &Coin) -> CoinRef<'_> {
    let Coin {
        sats,
        height,
        coinbase,
        script,
    } = coin;
    CoinRef {
        sats: *sats,
        height: *height,
        coinbase: *coinbase,
        script,
    }
}

fn entry_bytes(val: Option<&Coin>) -> Result<usize, Fault> {
    val.map_or(Ok(ENTRY_OVERHEAD), |c| {
        ENTRY_OVERHEAD
            .checked_add(c.script.len())
            .ok_or(Fault::Unavailable)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use core::cell::Cell;

    fn k(b: u8) -> OutPoint {
        OutPoint {
            txid: [b; 32],
            vout: 0,
        }
    }
    fn c(sats: u64, sc: &[u8]) -> Coin {
        Coin {
            sats,
            height: 1,
            coinbase: false,
            script: Vec::from(sc),
        }
    }
    fn ch(key: OutPoint, before: Option<Coin>, after: Option<Coin>) -> Change {
        Change { key, before, after }
    }

    fn assert_poisoned(d: &mut Delta) {
        let mut fail = |_: &OutPoint| -> Result<Option<Coin>, Fault> { Err(Fault::Unavailable) };
        assert_eq!(
            (
                d.read(&k(1), &mut fail),
                d.connect(&[], &mut fail),
                d.disconnect(&[], &mut fail)
            ),
            (
                Err(Fault::Corrupt),
                Err(Fault::Corrupt),
                Err(Fault::Corrupt)
            )
        );
    }

    #[test]
    fn intra_block_spend_reorg_and_tombstones() {
        let (c1, c2, c3, c3b, c4, c5, c6) = (
            c(1, &[1]),
            c(2, &[2]),
            c(3, &[3]),
            c(30, &[3]),
            c(4, &[4]),
            c(5, &[5]),
            c(6, &[6]),
        );
        let base_map = BTreeMap::from([(k(1), c1.clone()), (k(3), c3.clone())]);
        let (calls, mut d) = (Cell::new(0usize), Delta::default());
        let mut base = |key: &OutPoint| {
            calls.set(calls.get() + 1);
            Ok(base_map.get(key).cloned())
        };
        let blk_a = [
            ch(k(3), None, Some(c3)),
            ch(k(4), Some(c4.clone()), None),
            ch(k(5), None, Some(c5.clone())),
            ch(k(5), Some(c5), None),
        ];
        d.disconnect(&blk_a, &mut base).unwrap();
        let n = calls.get();
        assert_eq!(
            (
                d.read(&k(3), &mut base),
                d.read(&k(4), &mut base),
                d.read(&k(5), &mut base)
            ),
            (Ok(None), Ok(Some(c4)), Ok(None))
        );
        assert_eq!(calls.get(), n);
        assert_eq!(
            (d.read(&k(1), &mut base), calls.get()),
            (Ok(Some(c1.clone())), n + 1)
        );
        let blk_b = [
            ch(k(1), Some(c1), None),
            ch(k(2), None, Some(c2.clone())),
            ch(k(2), Some(c2), None),
            ch(k(6), None, Some(c6.clone())),
            ch(k(3), None, Some(c3b.clone())),
        ];
        d.connect(&blk_b, &mut base).unwrap();
        let m = calls.get();
        assert_eq!(
            (
                d.read(&k(1), &mut base),
                d.read(&k(2), &mut base),
                d.read(&k(6), &mut base),
                d.read(&k(3), &mut base)
            ),
            (Ok(None), Ok(None), Ok(Some(c6)), Ok(Some(c3b)))
        );
        assert_eq!(
            (
                calls.get(),
                d.charge,
                d.connect(&[], &mut base),
                d.disconnect(&[], &mut base)
            ),
            (m, 6 * ENTRY_OVERHEAD + 3, Ok(()), Ok(()))
        );
    }

    #[test]
    fn shape_errors_precede_base_reads_and_poison_the_delta() {
        let mut unavailable =
            |_: &OutPoint| -> Result<Option<Coin>, Fault> { panic!("unexpected base read") };
        for (change, fault) in [
            (ch(k(1), None, None), Fault::Corrupt),
            (
                ch(k(1), Some(c(1, &[])), Some(c(2, &[]))),
                Fault::Unsupported,
            ),
        ] {
            let mut d = Delta::default();
            assert_eq!(d.disconnect(&[change], &mut unavailable), Err(fault));
            assert_poisoned(&mut d);
        }
    }

    #[test]
    fn undo_checks_every_field_of_the_cached_coin() {
        let coin = c(0, &[0x51, 0]);
        for wrong in [
            c(1, &[0x51, 0]),
            Coin {
                height: 2,
                ..coin.clone()
            },
            Coin {
                coinbase: true,
                ..coin.clone()
            },
            c(0, &[0x51]),
            c(0, &[0x51, 1]),
        ] {
            let mut d = Delta::default();
            d.connect(&[ch(k(1), None, Some(coin.clone()))], &mut |_| Ok(None))
                .unwrap();
            let undo = [ch(k(1), None, Some(wrong))];
            assert_eq!(
                d.disconnect(&undo, &mut |_| Err(Fault::Unavailable)),
                Err(Fault::Corrupt)
            );
            assert!(d.entries.is_empty());
            assert_poisoned(&mut d);
        }
    }

    #[test]
    fn direction_mismatch_missing_overwrite_and_limits() {
        let (c1, c2) = (c(10, &[0x51]), c(20, &[0x51, 0x51]));
        let (b1, b2) = (
            BTreeMap::from([(k(1), c1.clone())]),
            BTreeMap::from([(k(1), c2.clone())]),
        );
        let mut get1 = |key: &OutPoint| Ok(b1.get(key).cloned());
        let mut no_base = |_: &OutPoint| -> Result<Option<Coin>, Fault> { Err(Fault::Unavailable) };
        for (rev, one) in [
            (false, ch(k(1), None, Some(c1.clone()))),
            (true, ch(k(2), None, Some(c1.clone()))),
            (true, ch(k(1), Some(c1.clone()), None)),
            (false, ch(k(1), Some(c2.clone()), None)),
            (true, ch(k(1), None, Some(c2.clone()))),
            (false, ch(k(1), None, None)),
        ] {
            let mut d = Delta::default();
            assert_eq!(
                if rev {
                    d.disconnect(&[one], &mut get1)
                } else {
                    d.connect(&[one], &mut get1)
                },
                Err(Fault::Corrupt)
            );
            assert_poisoned(&mut d);
        }
        let mut d = Delta::default();
        d.connect(&[ch(k(1), Some(c1.clone()), None)], &mut get1)
            .unwrap();
        assert_eq!(
            d.connect(&[ch(k(1), Some(c1.clone()), None)], &mut no_base),
            Err(Fault::Corrupt)
        );
        assert_poisoned(&mut d);
        let mut d = Delta::default();
        assert_eq!(
            d.connect(&[ch(k(1), Some(c1.clone()), None)], &mut no_base),
            Err(Fault::Unavailable)
        );
        assert_poisoned(&mut d);
        let single = [ch(k(1), Some(c1.clone()), Some(c2.clone()))];
        let ow = [
            ch(k(1), Some(c1.clone()), None),
            ch(k(1), None, Some(c2.clone())),
        ];
        for (rev, slice, map) in [
            (false, &single[..], &b1),
            (true, &single[..], &b2),
            (false, &ow[..], &b1),
            (true, &ow[..], &b2),
        ] {
            let mut d = Delta::default();
            let mut f = |key: &OutPoint| Ok(map.get(key).cloned());
            assert_eq!(
                if rev {
                    d.disconnect(slice, &mut f)
                } else {
                    d.connect(slice, &mut f)
                },
                Err(Fault::Unsupported)
            );
            assert_poisoned(&mut d);
        }
        let mut empty = |_: &OutPoint| Ok(None);
        let big = c(1, &[0x51; 4]);
        let mut d = Delta {
            charge: MAX_BYTES - ENTRY_OVERHEAD - 5,
            ..Delta::default()
        };
        assert_eq!(
            (
                d.connect(&[ch(k(9), None, Some(big.clone()))], &mut empty),
                d.charge
            ),
            (Ok(()), MAX_BYTES - 1)
        );
        for (charge, slice, use_b1) in [
            (
                MAX_BYTES - ENTRY_OVERHEAD - 4,
                ch(k(9), None, Some(big)),
                false,
            ),
            (
                MAX_BYTES - ENTRY_OVERHEAD - SCRATCH_ENTRY,
                ch(k(1), Some(c1.clone()), None),
                true,
            ),
            (usize::MAX, ch(k(9), None, Some(c1)), false),
        ] {
            let mut d = Delta {
                charge,
                ..Delta::default()
            };
            let mut f = |key: &OutPoint| Ok(if use_b1 { b1.get(key).cloned() } else { None });
            assert_eq!(d.connect(&[slice], &mut f), Err(Fault::Unavailable));
            assert!(d.entries.is_empty());
            assert_poisoned(&mut d);
        }
    }
}
