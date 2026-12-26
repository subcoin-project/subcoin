use crate::{Block, Fault, GENESIS_WORK, Step, restart, transition};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use subcoin_consensus::{
    Coin, Context, Crypto, Hash, Input, Need, OutPoint, ReadReply, RulesId, View, ViewId,
};

const MAX_HEIGHT: u32 = 149;
const MAX_DEPTH: usize = 149;
const HEADER_BYTES: usize = 80;

#[cfg(test)]
fn prefix(
    crypto: &impl Crypto,
    blocks: &BTreeMap<Hash, Block>,
    parent: Hash,
    now: u64,
    boot: u64,
    job: u64,
) -> Result<Vec<Step>, Fault> {
    let (steps, _) = replay_prefix(crypto, blocks, parent, now, boot, job)?;
    Ok(steps)
}

pub(crate) fn reply(
    crypto: &impl Crypto,
    need: &Need,
    blocks: &BTreeMap<Hash, Block>,
) -> Result<(ReadReply, Vec<Step>, crate::overlay::Changes), Fault> {
    let RulesId::RegtestV31Plain = need.view.rules;
    let (steps, coins) = replay_prefix(
        crypto,
        blocks,
        need.view.parent,
        need.now,
        need.boot,
        need.job,
    )?;
    let reads = need
        .keys
        .iter()
        .map(|&key| (key, coins.get(&key).cloned()))
        .collect();
    Ok((
        ReadReply {
            request: need.clone(),
            coins: Some(reads),
        },
        steps,
        coins.into_iter().map(|(k, c)| (k, Some(c))).collect(),
    ))
}

type Prefix = (Vec<Step>, BTreeMap<OutPoint, Coin>);
fn replay_prefix(
    crypto: &impl Crypto,
    blocks: &BTreeMap<Hash, Block>,
    parent: Hash,
    now: u64,
    boot: u64,
    job: u64,
) -> Result<Prefix, Fault> {
    let genesis = Context::genesis();
    let genesis_hash = genesis.tip();

    let mut path = Vec::new();
    let mut seen = BTreeSet::new();
    let mut cursor = parent;
    while cursor != genesis_hash {
        if !seen.insert(cursor) {
            return Err(Fault::Corrupt);
        }
        if path.len() >= MAX_DEPTH {
            return Err(Fault::Corrupt);
        }
        let stored = blocks.get(&cursor).ok_or(Fault::Unavailable)?;
        if stored.tip.hash != cursor || stored.parent == cursor {
            return Err(Fault::Corrupt);
        }
        if stored.bytes.len() <= HEADER_BYTES {
            return Err(Fault::Unavailable);
        }
        path.push(stored);
        cursor = stored.parent;
    }
    path.reverse();

    let mut prior_context = genesis;
    let mut prior_work = GENESIS_WORK;
    let mut coins = BTreeMap::new();
    let mut steps = Vec::with_capacity(path.len());

    for stored in path {
        let height = prior_context.height();
        let expected_height = height.checked_add(1).ok_or(Fault::Overflow)?;
        if expected_height > MAX_HEIGHT {
            return Err(Fault::Corrupt);
        }
        let prior_hash = prior_context.tip();
        let view = View {
            id: ViewId {
                rules: RulesId::RegtestV31Plain,
                generation: 1,
                active: prior_hash,
                parent: prior_hash,
                snapshot: 1,
            },
            context: prior_context.clone(),
            now,
        };
        let input = Input {
            bytes: stored.bytes.clone(),
            boot,
            job,
        };
        let rebuilt = restart::revalidate(crypto, view, input, prior_work, &coins)?;
        if rebuilt.tip.height != expected_height
            || rebuilt.tip != stored.tip
            || rebuilt.parent != stored.parent
            || rebuilt.context != stored.context
        {
            return Err(Fault::Corrupt);
        }
        let step = Step {
            hash: rebuilt.tip.hash,
            changes: rebuilt.changes,
        };
        transition::apply_steps_in_place(&mut coins, core::slice::from_ref(&step))?;
        prior_context = rebuilt.context;
        prior_work = rebuilt.tip.work;
        steps.push(step);
    }

    Ok((steps, coins))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tip;
    use alloc::vec;
    use subcoin_consensus::Change;

    struct DummyCrypto;

    impl Crypto for DummyCrypto {
        fn sha256d(&self, _msg: &[u8]) -> Hash {
            [0u8; 32]
        }
    }

    fn non_genesis_hash(tag: u8) -> Hash {
        let mut hash = Context::genesis().tip();
        hash[0] ^= tag.max(1);
        hash
    }

    fn dummy_block(hash: Hash, parent: Hash, bytes: Vec<u8>) -> Block {
        Block {
            tip: Tip {
                hash,
                height: 1,
                work: [4, 0, 0, 0],
            },
            parent,
            context: Context::genesis(),
            bytes,
            changes: Vec::new(),
        }
    }

    fn dummy_need(parent: Hash, keys: Vec<OutPoint>) -> Need {
        Need {
            view: ViewId {
                rules: RulesId::RegtestV31Plain,
                generation: 1,
                active: parent,
                parent,
                snapshot: 1,
            },
            context: Context::genesis(),
            boot: 1,
            job: 1,
            step: 1,
            digest: [0u8; 32],
            now: 0,
            keys,
        }
    }

    #[test]
    fn missing_block_and_missing_body_are_unavailable() {
        let genesis_hash = Context::genesis().tip();
        let parent = non_genesis_hash(1);
        let outpoint = OutPoint {
            txid: [7u8; 32],
            vout: 0,
        };
        let cached_change = Change {
            key: outpoint,
            before: None,
            after: Some(Coin {
                sats: 5_000_000_000,
                height: 1,
                coinbase: true,
                script: vec![0x51],
            }),
        };
        let need = dummy_need(parent, vec![outpoint]);

        let empty = BTreeMap::new();
        assert_eq!(
            prefix(&DummyCrypto, &empty, parent, 0, 1, 1),
            Err(Fault::Unavailable)
        );
        assert_eq!(reply(&DummyCrypto, &need, &empty), Err(Fault::Unavailable));

        let mut no_body = BTreeMap::new();
        let mut empty_body_block = dummy_block(parent, genesis_hash, Vec::new());
        empty_body_block.changes.push(cached_change.clone());
        no_body.insert(parent, empty_body_block);
        assert_eq!(
            prefix(&DummyCrypto, &no_body, parent, 0, 1, 1),
            Err(Fault::Unavailable)
        );
        assert_eq!(
            reply(&DummyCrypto, &need, &no_body),
            Err(Fault::Unavailable)
        );

        let mut header_only = BTreeMap::new();
        let mut hdr_block = dummy_block(parent, genesis_hash, vec![0u8; HEADER_BYTES]);
        hdr_block.changes.push(cached_change);
        header_only.insert(parent, hdr_block);
        assert_eq!(
            prefix(&DummyCrypto, &header_only, parent, 0, 1, 1),
            Err(Fault::Unavailable)
        );
        assert_eq!(
            reply(&DummyCrypto, &need, &header_only),
            Err(Fault::Unavailable)
        );
    }

    #[test]
    fn genesis_parent_returns_empty_without_fallback() {
        let genesis_hash = Context::genesis().tip();
        let side = non_genesis_hash(2);
        let outpoint = OutPoint {
            txid: [9u8; 32],
            vout: 0,
        };
        let cached_change = Change {
            key: outpoint,
            before: None,
            after: Some(Coin {
                sats: 5_000_000_000,
                height: 1,
                coinbase: true,
                script: vec![0x51],
            }),
        };
        let mut blocks = BTreeMap::new();
        let mut side_block = dummy_block(side, genesis_hash, vec![0u8; 100]);
        side_block.changes.push(cached_change);
        blocks.insert(side, side_block);

        assert_eq!(
            prefix(&DummyCrypto, &blocks, genesis_hash, 0, 1, 1),
            Ok(Vec::new())
        );

        let need = dummy_need(genesis_hash, vec![outpoint]);
        assert_eq!(
            reply(&DummyCrypto, &need, &blocks),
            Ok((
                ReadReply {
                    request: need,
                    coins: Some(vec![(outpoint, None)]),
                },
                Vec::new(),
                BTreeMap::new()
            ))
        );
    }

    #[test]
    fn cycles_and_excess_depth_are_corrupt() {
        let a = non_genesis_hash(3);
        let b = non_genesis_hash(4);
        let mut cycle = BTreeMap::new();
        cycle.insert(a, dummy_block(a, b, vec![0u8; 100]));
        cycle.insert(b, dummy_block(b, a, vec![0u8; 100]));
        assert_eq!(
            prefix(&DummyCrypto, &cycle, a, 0, 1, 1),
            Err(Fault::Corrupt)
        );

        let mut deep = BTreeMap::new();
        let mut prev = Context::genesis().tip();
        for i in 1u8..=150 {
            let hash = non_genesis_hash(i);
            deep.insert(hash, dummy_block(hash, prev, vec![0u8; 100]));
            prev = hash;
        }
        assert_eq!(
            prefix(&DummyCrypto, &deep, prev, 0, 1, 1),
            Err(Fault::Corrupt)
        );
    }
}
