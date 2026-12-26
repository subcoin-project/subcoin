use crate::branch::{Choice, Link, Route, Status, add_work, choose};
use crate::effect::{Activation, Step};
use crate::{Block, Fault, Tip, Work};
use alloc::collections::{BTreeMap, btree_map::Entry};
use alloc::vec::Vec;
use subcoin_consensus::{Change, Coin, Context, Hash, OutPoint};

const BLOCK_WORK: Work = [2, 0, 0, 0];
const MAX_HEIGHT: u32 = 149;
const MAX_BLOCK_BYTES: usize = 4096;
const MAX_CATALOG_ENTRIES: usize = 256;
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plan {
    Catalog(Block),
    Apply(Activation),
}

pub(crate) fn plan(
    index: &BTreeMap<Hash, Link>,
    blocks: &BTreeMap<Hash, Block>,
    active: Tip,
    coins: &BTreeMap<OutPoint, Coin>,
    candidate: Block,
    prefix: Option<&[Step]>,
) -> Result<Plan, Fault> {
    let genesis = Context::genesis();
    let genesis_hash = genesis.tip();

    validate_candidate(index, blocks, &candidate)?;

    let mut next_index = index.clone();
    next_index.insert(
        candidate.tip.hash,
        Link {
            tip: candidate.tip,
            parent: Some(candidate.parent),
            block_work: BLOCK_WORK,
            status: Status::Valid,
        },
    );

    let selection = choose(&next_index, active.hash, genesis_hash)?;
    match selection.choice {
        Choice::Keep => Ok(Plan::Catalog(candidate)),
        Choice::Wait(_) => Err(Fault::Unavailable),
        Choice::Switch(route) => {
            if let Some(prefix) = prefix {
                let mut steps = prefix.to_vec();
                if route.disconnect.is_empty()
                    || steps.last().map_or(genesis_hash, |s| s.hash) != candidate.parent
                    || steps.len() + 1 != candidate.tip.height as usize
                {
                    return Err(Fault::Corrupt);
                }
                steps.push(Step {
                    hash: candidate.tip.hash,
                    changes: candidate.changes.clone(),
                });
                apply_steps_in_place(&mut BTreeMap::new(), &steps)?;
                return Ok(Plan::Apply(Activation {
                    block: candidate,
                    route,
                    steps,
                    staged: None,
                    rebuild: true,
                }));
            }
            let steps = build_steps(index, blocks, active, &candidate, &route, genesis_hash)?;
            let (disconnect_steps, connect_steps) = steps
                .split_at_checked(route.disconnect.len())
                .ok_or(Fault::Corrupt)?;
            let mut replay = coins.clone();
            apply_steps_in_place(&mut replay, disconnect_steps)?;
            if route.fork == genesis_hash && !replay.is_empty() {
                return Err(Fault::Corrupt);
            }
            apply_steps_in_place(&mut replay, connect_steps)?;
            Ok(Plan::Apply(Activation {
                block: candidate,
                route,
                steps,
                staged: None,
                rebuild: false,
            }))
        }
    }
}

pub(crate) fn needs_stage(a: &Activation) -> bool {
    a.rebuild
        || crate::charge::stage(
            a.route.disconnect.len() as u64,
            a.route.connect.len() as u64,
            planning_charge(a).unwrap_or(u64::MAX),
        )
}

pub(crate) fn apply_steps(
    coins: &BTreeMap<OutPoint, Coin>,
    steps: &[Step],
) -> Result<BTreeMap<OutPoint, Coin>, Fault> {
    let mut next = coins.clone();
    apply_steps_in_place(&mut next, steps)?;
    Ok(next)
}

pub(crate) fn apply_steps_in_place(
    coins: &mut BTreeMap<OutPoint, Coin>,
    steps: &[Step],
) -> Result<(), Fault> {
    for step in steps {
        for change in &step.changes {
            match (&change.before, &change.after) {
                (None, Some(after)) => match coins.entry(change.key) {
                    Entry::Vacant(slot) => {
                        slot.insert(after.clone());
                    }
                    Entry::Occupied(_) => return Err(Fault::Corrupt),
                },
                (Some(before), None) => match coins.entry(change.key) {
                    Entry::Occupied(slot) if slot.get() == before => {
                        slot.remove();
                    }
                    _ => return Err(Fault::Corrupt),
                },
                (None, None) | (Some(_), Some(_)) => return Err(Fault::Corrupt),
            }
        }
    }
    Ok(())
}

fn is_create_or_spend(change: &Change) -> bool {
    matches!(
        (&change.before, &change.after),
        (None, Some(_)) | (Some(_), None)
    )
}

fn validate_candidate(
    index: &BTreeMap<Hash, Link>,
    blocks: &BTreeMap<Hash, Block>,
    candidate: &Block,
) -> Result<(), Fault> {
    if index.contains_key(&candidate.tip.hash) || blocks.contains_key(&candidate.tip.hash) {
        return Err(Fault::Conflict);
    }
    if index.len() >= MAX_CATALOG_ENTRIES {
        return Err(Fault::Overflow);
    }
    if candidate.bytes.len() > MAX_BLOCK_BYTES
        || candidate.tip.hash == candidate.parent
        || !candidate.changes.iter().all(is_create_or_spend)
    {
        return Err(Fault::Corrupt);
    }
    let Some(parent) = index.get(&candidate.parent) else {
        return Err(Fault::Unavailable);
    };
    if parent.status != Status::Valid {
        return Err(Fault::Corrupt);
    }
    let expected_height = parent.tip.height.checked_add(1).ok_or(Fault::Overflow)?;
    if candidate.tip.height != expected_height {
        return Err(Fault::Corrupt);
    }
    if candidate.tip.height > MAX_HEIGHT {
        return Err(Fault::Unsupported);
    }
    let expected_work = add_work(parent.tip.work, BLOCK_WORK)?;
    if candidate.tip.work != expected_work {
        return Err(Fault::Corrupt);
    }
    Ok(())
}

fn build_steps(
    index: &BTreeMap<Hash, Link>,
    blocks: &BTreeMap<Hash, Block>,
    active: Tip,
    candidate: &Block,
    route: &Route,
    genesis_hash: Hash,
) -> Result<Vec<Step>, Fault> {
    if route.connect.last() != Some(&candidate.tip.hash) {
        return Err(Fault::Corrupt);
    }
    let Some(fork_link) = index.get(&route.fork) else {
        return Err(Fault::Corrupt);
    };
    if fork_link.status != Status::Valid {
        return Err(Fault::Corrupt);
    }

    let total = route
        .disconnect
        .len()
        .checked_add(route.connect.len())
        .ok_or(Fault::Overflow)?;
    let mut steps = Vec::with_capacity(total);

    let mut expected_hash = active.hash;
    let mut expected_height = active.height;
    for &hash in &route.disconnect {
        if hash == genesis_hash || hash == route.fork || hash != expected_hash {
            return Err(Fault::Corrupt);
        }
        let Some(block) = blocks.get(&hash) else {
            return Err(Fault::Corrupt);
        };
        if block.tip.height != expected_height {
            return Err(Fault::Corrupt);
        }
        expected_height = expected_height.checked_sub(1).ok_or(Fault::Corrupt)?;
        expected_hash = block.parent;

        let mut changes = Vec::with_capacity(block.changes.len());
        for change in block.changes.iter().rev() {
            changes.push(Change {
                key: change.key,
                before: change.after.clone(),
                after: change.before.clone(),
            });
        }
        steps.push(Step { hash, changes });
    }
    if expected_hash != route.fork || expected_height != fork_link.tip.height {
        return Err(Fault::Corrupt);
    }

    let mut expected_parent = route.fork;
    let mut connect_height = fork_link.tip.height;
    for &hash in &route.connect {
        if hash == genesis_hash || hash == route.fork {
            return Err(Fault::Corrupt);
        }
        let block = if hash == candidate.tip.hash {
            candidate
        } else {
            blocks.get(&hash).ok_or(Fault::Corrupt)?
        };
        connect_height = connect_height.checked_add(1).ok_or(Fault::Overflow)?;
        if block.parent != expected_parent || block.tip.height != connect_height {
            return Err(Fault::Corrupt);
        }
        expected_parent = hash;
        steps.push(Step {
            hash,
            changes: block.changes.clone(),
        });
    }
    if expected_parent != candidate.tip.hash {
        return Err(Fault::Corrupt);
    }

    Ok(steps)
}

pub fn charge_block(total: u64, changes: &[Change], connecting: bool) -> Option<u64> {
    let mut total = crate::charge::add_block(total)?;
    for change in changes {
        let len = |coin: &Coin| coin.script.len() as u64;
        total = crate::charge::add_change(
            total,
            change.before.as_ref().map(len),
            change.after.as_ref().map(len),
            connecting,
        )?;
    }
    Some(total)
}

fn planning_charge(a: &Activation) -> Option<u64> {
    a.steps.iter().enumerate().try_fold(0, |sum, (idx, step)| {
        charge_block(sum, &step.changes, idx >= a.route.disconnect.len())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn disconnect_must_match_even_if_outpoint_exists() {
        use subcoin_consensus::OutPoint;
        let key = OutPoint {
            txid: [5; 32],
            vout: 0,
        };
        let coin = Coin {
            sats: 123,
            height: 1,
            script: vec![81],
            coinbase: true,
        };
        let coins = BTreeMap::from([(key, coin.clone())]);
        let wrong = Change {
            key,
            before: Some(Coin { sats: 122, ..coin }),
            after: None,
        };
        let step = Step {
            hash: [4; 32],
            changes: vec![wrong],
        };
        assert_eq!(apply_steps(&coins, &[step]), Err(Fault::Corrupt));
        assert_eq!(coins[&key].sats, 123);
    }
}
