use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use subcoin_consensus::{
    Coin, Context, Crypto, Decision, Hash, Input, Need, OutPoint, ReadReply, RulesId, View, ViewId,
    begin, overlay, resume,
};

use crate::branch::Route;
use crate::{Block, Fault, Work};

const MAX_BLOCK_BYTES: usize = 4096;

pub(crate) fn read_keys(
    need: &Need,
    path: &Route,
    blocks: &BTreeMap<Hash, Block>,
) -> Result<Vec<OutPoint>, Fault> {
    Ok(prepare(need, path, blocks)?.2)
}

pub(crate) type Changes = BTreeMap<OutPoint, Option<Coin>>;

pub(crate) fn reconstruct(
    crypto: &impl Crypto,
    need: &Need,
    path: &Route,
    blocks: &BTreeMap<Hash, Block>,
    base: &[(OutPoint, Option<Coin>)],
) -> Result<(ReadReply, Changes), Fault> {
    let (mut ctx, mut work, expected) = prepare(need, path, blocks)?;
    if base.windows(2).any(|w| w[0].0 >= w[1].0)
        || base.iter().any(|(k, _)| expected.binary_search(k).is_err())
    {
        return Err(Fault::Corrupt);
    }
    if base.len() != expected.len() {
        return Err(Fault::Unavailable);
    }
    let mut state: BTreeMap<OutPoint, Option<Coin>> =
        base.iter().map(|(k, c)| (*k, c.clone())).collect();
    for h in &path.disconnect {
        let b = blocks.get(h).ok_or(Fault::Unavailable)?;
        let mut touched = BTreeMap::new();
        for ch in &b.changes {
            if let Some(c) = state.get(&ch.key).ok_or(Fault::Corrupt)? {
                touched.entry(ch.key).or_insert_with(|| c.clone());
            }
        }
        overlay::undo(&mut touched, &b.changes).map_err(|_| Fault::Corrupt)?;
        for ch in &b.changes {
            state.insert(ch.key, touched.get(&ch.key).cloned());
        }
    }
    if path.fork == Context::genesis().tip() && state.values().any(Option::is_some) {
        return Err(Fault::Corrupt);
    }
    for h in &path.connect {
        let b = blocks.get(h).ok_or(Fault::Unavailable)?;
        (ctx, work) = replay(crypto, need, b, &ctx, work, &mut state)?;
    }
    Ok((
        ReadReply {
            request: need.clone(),
            coins: Some(read_coins(&need.keys, &state)?),
        },
        state,
    ))
}

fn prepare(
    need: &Need,
    path: &Route,
    blocks: &BTreeMap<Hash, Block>,
) -> Result<(Context, Work, Vec<OutPoint>), Fault> {
    if need.view.rules != RulesId::RegtestV31Plain {
        return Err(Fault::Unsupported);
    }
    let genesis = Context::genesis();
    let g_hash = genesis.tip();
    if need.keys.windows(2).any(|w| w[0] >= w[1])
        || genesis.height() != 0
        || blocks.contains_key(&g_hash)
    {
        return Err(Fault::Corrupt);
    }
    let (fork_ctx, fork_work) = if path.fork == g_hash {
        (genesis, crate::GENESIS_WORK)
    } else {
        let b = blocks.get(&path.fork).ok_or(Fault::Unavailable)?;
        check_block(path.fork, b, None, g_hash)?;
        (b.context.clone(), b.tip.work)
    };
    if path
        .disconnect
        .last()
        .is_some_and(|d| path.connect.first() == Some(d))
    {
        return Err(Fault::Corrupt);
    }
    let mut keys = need.keys.clone();
    let mut prev = (path.fork, fork_ctx.height());
    for &h in path.disconnect.iter().rev() {
        let b = blocks.get(&h).ok_or(Fault::Unavailable)?;
        check_block(h, b, Some(prev), g_hash)?;
        keys.extend(b.changes.iter().map(|c| c.key));
        prev = (h, b.tip.height);
    }
    let (mut end, mut end_ctx) = ((path.fork, fork_ctx.height()), &fork_ctx);
    for &h in &path.connect {
        let b = blocks.get(&h).ok_or(Fault::Unavailable)?;
        check_block(h, b, Some(end), g_hash)?;
        keys.extend(b.changes.iter().map(|c| c.key));
        (end, end_ctx) = ((h, b.tip.height), &b.context);
    }
    if prev.0 != need.view.active || end.0 != need.view.parent || need.context != *end_ctx {
        return Err(Fault::Corrupt);
    }
    keys.sort_unstable();
    keys.dedup();
    Ok((fork_ctx, fork_work, keys))
}

fn check_block(h: Hash, b: &Block, p: Option<(Hash, u32)>, g: Hash) -> Result<(), Fault> {
    if (b.tip.hash, b.context.tip(), b.tip.height) != (h, h, b.context.height())
        || b.tip.height == 0
        || b.parent == h
        || b.bytes.len() > MAX_BLOCK_BYTES
    {
        return Err(Fault::Corrupt);
    }
    match p {
        Some((ph, ph_h)) if b.parent != ph || Some(b.tip.height) != ph_h.checked_add(1) => {
            Err(if ph_h == u32::MAX {
                Fault::Overflow
            } else {
                Fault::Corrupt
            })
        }
        None if (b.tip.height == 1) != (b.parent == g) => Err(Fault::Corrupt),
        _ => Ok(()),
    }
}

fn replay(
    crypto: &impl Crypto,
    need: &Need,
    b: &Block,
    p_ctx: &Context,
    p_work: Work,
    state: &mut BTreeMap<OutPoint, Option<Coin>>,
) -> Result<(Context, Work), Fault> {
    let view = View {
        id: ViewId {
            parent: b.parent,
            ..need.view
        },
        context: p_ctx.clone(),
        now: need.now,
    };
    let input = Input {
        bytes: b.bytes.clone(),
        boot: need.boot,
        job: need.job,
    };
    let Decision::Need(pending) = begin(crypto, view, input) else {
        return Err(Fault::Unavailable);
    };
    let request = pending.need().clone();
    let coins = read_coins(&request.keys, state)?;
    let Decision::Validated(v) = resume(
        crypto,
        pending,
        ReadReply {
            request,
            coins: Some(coins),
        },
    ) else {
        return Err(Fault::Corrupt);
    };
    let work = crate::branch::add_work(p_work, v.work())?;
    if *v.context() != b.context || work != b.tip.work || v.changes() != b.changes {
        return Err(Fault::Corrupt);
    }
    for ch in v.changes() {
        let slot = state.get_mut(&ch.key).ok_or(Fault::Corrupt)?;
        if *slot != ch.before {
            return Err(Fault::Corrupt);
        }
        *slot = ch.after.clone();
    }
    Ok((v.context().clone(), work))
}

fn read_coins(
    keys: &[OutPoint],
    state: &BTreeMap<OutPoint, Option<Coin>>,
) -> Result<Vec<(OutPoint, Option<Coin>)>, Fault> {
    keys.iter()
        .map(|&k| Ok((k, state.get(&k).ok_or(Fault::Corrupt)?.clone())))
        .collect()
}
