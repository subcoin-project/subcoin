use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::cmp::Ordering;

use subcoin_consensus::Hash;

use crate::work::greater;
use crate::{Fault, Tip, Work};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub fork: Hash,
    pub disconnect: Vec<Hash>,
    pub connect: Vec<Hash>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Choice {
    Keep,
    Switch(Route),
    Wait(Hash),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Selection {
    pub choice: Choice,
    pub lag: bool,
    pub request: Vec<Hash>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Only the abstract selection tests admit incomplete or invalid ancestry in this regtest slice"
    )
)]
pub(crate) enum Status {
    Valid,
    Missing,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Link {
    pub tip: Tip,
    pub parent: Option<Hash>,
    pub block_work: Work,
    pub status: Status,
}

pub(crate) fn add_work(a: Work, b: Work) -> Result<Work, Fault> {
    crate::add_work::add_work(a, b).ok_or(Fault::Overflow)
}

pub(crate) fn route(index: &BTreeMap<Hash, Link>, from: Hash, to: Hash) -> Result<Route, Fault> {
    let a = trace(index, from)?;
    let b = trace(index, to)?;
    let (Some(ra), Some(rb)) = (a.first(), b.first()) else {
        return Err(Fault::Corrupt);
    };
    if ra.tip.hash != rb.tip.hash {
        return Err(Fault::Corrupt);
    }
    let common = a
        .iter()
        .zip(b.iter())
        .take_while(|(x, y)| x.tip.hash == y.tip.hash)
        .count();
    let fork = common
        .checked_sub(1)
        .and_then(|i| a.get(i))
        .ok_or(Fault::Corrupt)?
        .tip
        .hash;
    let disconnect = a
        .get(common..)
        .ok_or(Fault::Corrupt)?
        .iter()
        .rev()
        .map(|l| l.tip.hash)
        .collect();
    let connect = b
        .get(common..)
        .ok_or(Fault::Corrupt)?
        .iter()
        .map(|l| l.tip.hash)
        .collect();
    Ok(Route {
        fork,
        disconnect,
        connect,
    })
}

pub(crate) fn choose(
    index: &BTreeMap<Hash, Link>,
    active: Hash,
    genesis: Hash,
) -> Result<Selection, Fault> {
    let mut eligible = Vec::new();
    let mut incomplete = Vec::new();
    let mut active_tip = None;

    for &hash in index.keys() {
        let path = trace(index, hash)?;
        let (Some(root), Some(last)) = (path.first(), path.last()) else {
            return Err(Fault::Corrupt);
        };
        if root.tip.hash != genesis {
            return Err(Fault::Corrupt);
        }
        let mut invalid = false;
        let mut missing = Vec::new();
        for link in &path {
            match link.status {
                Status::Valid => {}
                Status::Missing => missing.push(link.tip.hash),
                Status::Invalid => invalid = true,
            }
        }
        if invalid {
            continue;
        }
        if missing.is_empty() {
            if hash == active {
                active_tip = Some(last.tip);
            }
            eligible.push(last.tip);
        } else {
            incomplete.push((last.tip, missing));
        }
    }

    let mut selected = active_tip.ok_or(Fault::Corrupt)?;
    for tip in eligible {
        if beats(tip, selected, active) {
            selected = tip;
        }
    }

    let mut pending: Vec<_> = incomplete
        .into_iter()
        .filter(|(tip, _)| greater(tip.work, selected.work))
        .collect();
    pending.sort_by(|(a, _), (b, _)| {
        if greater(a.work, b.work) {
            Ordering::Less
        } else if greater(b.work, a.work) {
            Ordering::Greater
        } else {
            a.hash.cmp(&b.hash)
        }
    });

    let mut seen = BTreeSet::new();
    let mut request = Vec::new();
    for (_, missing) in &pending {
        for &hash in missing {
            if seen.insert(hash) {
                request.push(hash);
            }
        }
    }

    let lag = !request.is_empty();
    let choice = if selected.hash != active {
        Choice::Switch(route(index, active, selected.hash)?)
    } else if let Some(&first) = request.first() {
        Choice::Wait(first)
    } else {
        Choice::Keep
    };
    Ok(Selection {
        choice,
        lag,
        request,
    })
}

fn beats(cand: Tip, best: Tip, active: Hash) -> bool {
    crate::preference::preferred(cand.work, cand.hash, best.work, best.hash, active)
}

fn trace(index: &BTreeMap<Hash, Link>, start: Hash) -> Result<Vec<&Link>, Fault> {
    let mut path = Vec::new();
    let mut cur = start;
    loop {
        if path.len() >= index.len() {
            return Err(Fault::Corrupt);
        }
        let link = index.get(&cur).ok_or(Fault::Corrupt)?;
        if link.tip.hash != cur || link.block_work == [0; 4] {
            return Err(Fault::Corrupt);
        }
        path.push(link);
        match link.parent {
            None => break,
            Some(parent) => cur = parent,
        }
    }
    path.reverse();
    let Some((root, rest)) = path.split_first() else {
        return Err(Fault::Corrupt);
    };
    if root.tip.height != 0 || root.tip.work != root.block_work {
        return Err(Fault::Corrupt);
    }
    let mut height = 0u32;
    let mut work = root.block_work;
    for link in rest {
        height = height.checked_add(1).ok_or(Fault::Overflow)?;
        work = add_work(work, link.block_work)?;
        if link.tip.height != height || link.tip.work != work {
            return Err(Fault::Corrupt);
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn h(first: u8, last: u8) -> Hash {
        let mut b = [0u8; 32];
        b[0] = first;
        b[31] = last;
        b
    }

    fn w(n: u64) -> Work {
        [n, 0, 0, 0]
    }

    fn put(
        map: &mut BTreeMap<Hash, Link>,
        hash: Hash,
        parent: Option<Hash>,
        bw: u64,
        status: Status,
    ) {
        let (height, work) = match parent {
            None => (0, w(bw)),
            Some(p) => {
                let pl = map.get(&p).expect("parent");
                (
                    pl.tip.height + 1,
                    add_work(pl.tip.work, w(bw)).expect("work"),
                )
            }
        };
        map.insert(
            hash,
            Link {
                tip: Tip { hash, height, work },
                parent,
                block_work: w(bw),
                status,
            },
        );
    }

    #[test]
    fn add_work_carry_and_overflow() {
        assert_eq!(
            add_work([u64::MAX, 0, 0, 0], [1, 0, 0, 0]),
            Ok([0, 1, 0, 0])
        );
        assert_eq!(
            add_work([u64::MAX, u64::MAX, u64::MAX, 0], [1, 0, 0, 0]),
            Ok([0, 0, 0, 1])
        );
        assert_eq!(add_work([u64::MAX; 4], [1, 0, 0, 0]), Err(Fault::Overflow));
    }

    #[test]
    fn higher_limb_beats_all_lower_limbs() {
        for limb in 1..4 {
            let mut high = [0; 4];
            let mut low = [0; 4];
            high[limb] = 1;
            low[..limb].fill(u64::MAX);
            assert!(greater(high, low));
            assert!(!greater(low, high));
        }
    }

    #[test]
    fn equal_work_keeps_first_even_when_challenger_iterates_last() {
        let (g, a, b) = (h(0, 0), h(1, 0), h(2, 0));
        let mut m = BTreeMap::new();
        put(&mut m, g, None, 2, Status::Valid);
        put(&mut m, a, Some(g), 2, Status::Valid);
        put(&mut m, b, Some(g), 2, Status::Valid);
        assert_eq!(choose(&m, a, g).expect("equal").choice, Choice::Keep);
    }

    #[test]
    fn raw_hash_order_and_equal_work_incumbent() {
        let (g, a, b) = (h(0, 0), h(1, 0xff), h(2, 0x00));
        let mut m = BTreeMap::new();
        put(&mut m, g, None, 1, Status::Valid);
        put(&mut m, a, Some(g), 4, Status::Valid);
        put(&mut m, b, Some(g), 4, Status::Valid);
        let sel = choose(&m, g, g).expect("choose");
        assert_eq!(
            sel.choice,
            Choice::Switch(Route {
                fork: g,
                disconnect: vec![],
                connect: vec![a],
            })
        );
        assert_eq!(
            choose(&m, b, g).expect("incumbent"),
            Selection {
                choice: Choice::Keep,
                lag: false,
                request: vec![],
            }
        );
    }

    #[test]
    fn missing_strict_lead_and_eligible_switch() {
        let (g, a, e, m0, m1) = (h(0, 0), h(1, 0), h(2, 0), h(3, 0), h(4, 0));
        let mut m = BTreeMap::new();
        put(&mut m, g, None, 1, Status::Valid);
        put(&mut m, a, Some(g), 4, Status::Valid);
        put(&mut m, m0, Some(g), 4, Status::Missing);
        assert_eq!(
            choose(&m, a, g).expect("equal missing").choice,
            Choice::Keep
        );
        put(&mut m, m1, Some(m0), 5, Status::Missing);
        assert_eq!(
            choose(&m, a, g).expect("wait"),
            Selection {
                choice: Choice::Wait(m0),
                lag: true,
                request: vec![m0, m1],
            }
        );
        put(&mut m, e, Some(a), 2, Status::Valid);
        assert_eq!(
            choose(&m, a, g).expect("switch with lag"),
            Selection {
                choice: Choice::Switch(Route {
                    fork: a,
                    disconnect: vec![],
                    connect: vec![e],
                }),
                lag: true,
                request: vec![m0, m1],
            }
        );
    }

    #[test]
    fn invalid_ancestry_excludes_descendants() {
        let (g, bad, child, miss) = (h(0, 0), h(1, 0), h(2, 0), h(3, 0));
        let mut m = BTreeMap::new();
        put(&mut m, g, None, 1, Status::Valid);
        put(&mut m, bad, Some(g), 5, Status::Invalid);
        put(&mut m, child, Some(bad), 20, Status::Valid);
        put(&mut m, miss, Some(bad), 30, Status::Missing);
        assert_eq!(
            choose(&m, g, g).expect("exclude invalid"),
            Selection {
                choice: Choice::Keep,
                lag: false,
                request: vec![],
            }
        );
    }

    #[test]
    fn wrong_genesis_and_forged_height_or_work_rejected() {
        let (g, a, other) = (h(0, 0), h(1, 0), h(9, 0));
        let mut m = BTreeMap::new();
        put(&mut m, g, None, 1, Status::Valid);
        put(&mut m, a, Some(g), 2, Status::Valid);
        assert_eq!(choose(&m, g, other), Err(Fault::Corrupt));

        let mut bad_h = m.clone();
        bad_h.get_mut(&a).expect("a").tip.height = 5;
        assert_eq!(choose(&bad_h, g, g), Err(Fault::Corrupt));

        let mut bad_w = m.clone();
        bad_w.get_mut(&a).expect("a").tip.work = w(99);
        assert_eq!(choose(&bad_w, g, g), Err(Fault::Corrupt));

        let mut zero_w = m;
        zero_w.get_mut(&a).expect("a").block_work = [0; 4];
        assert_eq!(choose(&zero_w, g, g), Err(Fault::Corrupt));
    }

    #[test]
    fn shorter_heavier_fork_ordered_suffixes() {
        let (g, p, a1, a2, a3, b1, b2) = (
            h(0, 0),
            h(1, 0),
            h(2, 0),
            h(3, 0),
            h(4, 0),
            h(5, 0),
            h(6, 0),
        );
        let mut m = BTreeMap::new();
        put(&mut m, g, None, 1, Status::Valid);
        put(&mut m, p, Some(g), 1, Status::Valid);
        put(&mut m, a1, Some(p), 1, Status::Valid);
        put(&mut m, a2, Some(a1), 1, Status::Valid);
        put(&mut m, a3, Some(a2), 1, Status::Valid);
        put(&mut m, b1, Some(p), 3, Status::Valid);
        put(&mut m, b2, Some(b1), 3, Status::Valid);
        assert_eq!(
            choose(&m, a3, g).expect("shorter heavier"),
            Selection {
                choice: Choice::Switch(Route {
                    fork: p,
                    disconnect: vec![a3, a2, a1],
                    connect: vec![b1, b2],
                }),
                lag: false,
                request: vec![],
            }
        );
        assert_eq!(
            route(&m, p, p).expect("same tip"),
            Route {
                fork: p,
                disconnect: vec![],
                connect: vec![],
            }
        );
    }
}
