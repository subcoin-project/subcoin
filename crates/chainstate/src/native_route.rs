//! Pure `no_std` RG-02/03/04 native fork walk and incumbent-preferred tie check.

use alloc::vec::Vec;
use subcoin_consensus::Hash;

use crate::preference::preferred;
use crate::work::greater;
use crate::{Fault, Tip};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub fork: Tip,
    pub disconnect: Vec<Tip>,
    pub connect: Vec<Tip>,
}

pub fn wins(active: Tip, candidate: Tip) -> bool {
    preferred(
        candidate.work,
        candidate.hash,
        active.work,
        active.hash,
        active.hash,
    )
}

pub fn route(
    active: Tip,
    target: Tip,
    genesis: Hash,
    mut parent: impl FnMut(Tip) -> Result<Tip, Fault>,
) -> Result<Route, Fault> {
    check_tip(active, genesis)?;
    check_tip(target, genesis)?;
    if active.hash == target.hash {
        return (active == target)
            .then(|| Route {
                fork: active,
                disconnect: Vec::new(),
                connect: Vec::new(),
            })
            .ok_or(Fault::Corrupt);
    }
    let (mut a, mut b, mut disconnect, mut connect) = (active, target, Vec::new(), Vec::new());
    align(&mut a, b, &mut disconnect, genesis, &mut parent)?;
    align(&mut b, a, &mut connect, genesis, &mut parent)?;
    while a.hash != b.hash {
        push(&mut disconnect, a)?;
        push(&mut connect, b)?;
        a = step(a, genesis, &mut parent)?;
        b = step(b, genesis, &mut parent)?;
    }
    if a != b {
        return Err(Fault::Corrupt);
    }
    connect.reverse();
    let out = Route {
        fork: a,
        disconnect,
        connect,
    };
    check_unique(&out)?;
    Ok(out)
}

fn check_tip(tip: Tip, genesis: Hash) -> Result<(), Fault> {
    (tip.work != [0; 4] && (tip.height == 0) == (tip.hash == genesis))
        .then_some(())
        .ok_or(Fault::Corrupt)
}

fn align(
    cur: &mut Tip,
    other: Tip,
    out: &mut Vec<Tip>,
    genesis: Hash,
    parent: &mut impl FnMut(Tip) -> Result<Tip, Fault>,
) -> Result<(), Fault> {
    while cur.height > other.height {
        if cur.hash == other.hash {
            return Err(Fault::Corrupt);
        }
        push(out, *cur)?;
        *cur = step(*cur, genesis, parent)?;
    }
    Ok(())
}

fn step(
    cur: Tip,
    genesis: Hash,
    parent: &mut impl FnMut(Tip) -> Result<Tip, Fault>,
) -> Result<Tip, Fault> {
    let expected = cur.height.checked_sub(1).ok_or(Fault::Corrupt)?;
    let prev = parent(cur)?;
    check_tip(prev, genesis)?;
    (prev.height == expected && prev.hash != cur.hash && greater(cur.work, prev.work))
        .then_some(prev)
        .ok_or(Fault::Corrupt)
}

fn push(out: &mut Vec<Tip>, tip: Tip) -> Result<(), Fault> {
    out.try_reserve(1).map_err(|_| Fault::Unavailable)?;
    out.push(tip);
    Ok(())
}

fn check_unique(r: &Route) -> Result<(), Fault> {
    let n = r
        .disconnect
        .len()
        .checked_add(r.connect.len())
        .and_then(|n| n.checked_add(1))
        .ok_or(Fault::Overflow)?;
    let mut hashes = Vec::new();
    hashes
        .try_reserve_exact(n)
        .map_err(|_| Fault::Unavailable)?;
    hashes.push(r.fork.hash);
    hashes.extend(r.disconnect.iter().chain(&r.connect).map(|t| t.hash));
    hashes.sort_unstable();
    hashes
        .windows(2)
        .all(|w| w[0] != w[1])
        .then_some(())
        .ok_or(Fault::Corrupt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;

    fn h(tag: u8, n: u32) -> Hash {
        let mut out = [0u8; 32];
        out[0] = tag;
        out[28..32].copy_from_slice(&n.to_be_bytes());
        out
    }
    fn tip(tag: u8, height: u32, work: u64) -> Tip {
        Tip {
            hash: h(tag, height),
            height,
            work: [work, 0, 0, 0],
        }
    }

    #[test]
    fn wins_and_routes_both_reversals() {
        let (g, p0, p18) = (h(0, 0), tip(0, 0, 2), tip(0, 18, 38));
        let (a19, a20, b19, b20, b21) = (
            tip(1, 19, 40),
            tip(1, 20, 42),
            tip(2, 19, 40),
            tip(2, 20, 42),
            tip(2, 21, 44),
        );
        let eq_lo = Tip {
            hash: [0; 32],
            height: 20,
            work: a20.work,
        };
        assert!(!wins(a20, a20) && !wins(a20, eq_lo) && !wins(b21, a20) && wins(a20, b21));
        for limb in 1..4 {
            let (mut hi, mut lo) = ([0u64; 4], [0u64; 4]);
            hi[limb] = 1;
            lo[..limb].fill(u64::MAX);
            let (t_lo, t_hi) = (
                Tip { work: lo, ..eq_lo },
                Tip {
                    hash: [0xff; 32],
                    height: 1,
                    work: hi,
                },
            );
            assert!(wins(t_lo, t_hi) && !wins(t_hi, t_lo));
        }
        let parents = BTreeMap::from([
            (a19.hash, p18),
            (a20.hash, a19),
            (b19.hash, p18),
            (b20.hash, b19),
            (b21.hash, b20),
        ]);
        let get = |t: Tip| parents.get(&t.hash).copied().ok_or(Fault::Unavailable);
        for same in [p0, p18] {
            assert_eq!(
                route(same, same, g, |_| Err(Fault::Corrupt)),
                Ok(Route {
                    fork: same,
                    disconnect: vec![],
                    connect: vec![]
                })
            );
        }
        assert_eq!(
            route(p18, b21, g, get),
            Ok(Route {
                fork: p18,
                disconnect: vec![],
                connect: vec![b19, b20, b21]
            })
        );
        assert_eq!(
            route(b21, p18, g, get),
            Ok(Route {
                fork: p18,
                disconnect: vec![b21, b20, b19],
                connect: vec![]
            })
        );
        assert_eq!(
            route(a20, b21, g, get),
            Ok(Route {
                fork: p18,
                disconnect: vec![a20, a19],
                connect: vec![b19, b20, b21]
            })
        );
        assert_eq!(
            route(b21, a20, g, get),
            Ok(Route {
                fork: p18,
                disconnect: vec![b21, b20, b19],
                connect: vec![a19, a20]
            })
        );
    }

    #[test]
    fn deep_spine_and_corrupt_or_reserve_bounds() {
        let (g, fh, fork) = (h(0, 0), 500_000u32, tip(0, 500_000, 1_000_000));
        let (a, b, mut calls) = (tip(1, fh + 70, 1_000_140), tip(2, fh + 80, 1_000_240), 0u32);
        let r = route(a, b, g, |t| {
            calls += 1;
            if t.height <= fh {
                return Err(Fault::Corrupt);
            }
            if t.height == fh + 1 {
                return Ok(fork);
            }
            Ok(tip(
                t.hash[0],
                t.height - 1,
                t.work[0] - if t.hash[0] == 1 { 2 } else { 3 },
            ))
        })
        .unwrap();
        assert_eq!(
            (r.fork, r.disconnect.len(), r.connect.len(), calls),
            (fork, 70, 80, 150)
        );
        assert_eq!(
            (
                r.disconnect[0],
                r.disconnect[69],
                r.connect[0],
                r.connect[79]
            ),
            (a, tip(1, fh + 1, 1_000_002), tip(2, fh + 1, 1_000_003), b)
        );
        let (g0, a1, b1, b2) = (tip(0, 0, 2), tip(1, 1, 4), tip(2, 1, 5), tip(2, 2, 7));
        for (x, y) in [
            (tip(0, 0, 0), g0),
            (tip(9, 0, 2), g0),
            (
                Tip {
                    hash: g,
                    height: 1,
                    work: [4, 0, 0, 0],
                },
                g0,
            ),
            (
                a1,
                Tip {
                    work: [9, 0, 0, 0],
                    ..a1
                },
            ),
            (a1, Tip { height: 2, ..a1 }),
        ] {
            assert_eq!(route(x, y, g, |_| Ok(g0)), Err(Fault::Corrupt));
        }
        for (src, bad) in [
            (b2, b2),
            (
                b2,
                Tip {
                    work: b2.work,
                    ..b1
                },
            ),
            (a1, tip(9, 0, 1)),
        ] {
            assert_eq!(route(src, g0, g, |_| Ok(bad)), Err(Fault::Corrupt));
        }
        assert_eq!(
            route(a1, g0, g, |_| Err(Fault::Unavailable)),
            Err(Fault::Unavailable)
        );
        assert_eq!(
            route(a1, b1, g, |t| Ok(if t == a1 {
                g0
            } else {
                Tip {
                    work: [3, 0, 0, 0],
                    ..g0
                }
            })),
            Err(Fault::Corrupt)
        );
        let (dup_a, dup_b) = (
            Tip {
                hash: h(7, 0),
                height: 3,
                work: [9, 0, 0, 0],
            },
            Tip {
                hash: h(7, 0),
                height: 1,
                work: [4, 0, 0, 0],
            },
        );
        assert_eq!(
            route(dup_a, b2, g, |t| Ok(match t.height {
                3 => tip(1, 2, 6),
                2 if t.hash == h(1, 2) => a1,
                2 => dup_b,
                _ => g0,
            })),
            Err(Fault::Corrupt)
        );
        assert_eq!(
            route(tip(1, u32::MAX, u64::MAX), g0, g, |_| Err(
                Fault::Unavailable
            )),
            Err(Fault::Unavailable)
        );
    }
}
