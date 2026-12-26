use crate::{Block, Fault, Tip, branch, recover::Journal};
use alloc::{collections::BTreeMap, vec::Vec};
use subcoin_consensus::{
    Change, Coin, Crypto, Decision, Hash, Input, OutPoint, ReadReply, RulesId, View, begin, resume,
};

/// Retained block data in durable admission order, including side branches.
#[derive(Debug, Clone)]
pub struct StoredBlock {
    pub rebuilt: bool,
    pub bytes: Vec<u8>,
    pub tip: Tip,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone)]
pub struct Image {
    pub rules: RulesId,
    pub genesis: Hash,
    pub generation: u64,
    pub tip: Tip,
    pub blocks: Vec<StoredBlock>,
    pub coins: BTreeMap<OutPoint, Coin>,
    pub journal: Journal,
}

pub(crate) fn revalidate(
    crypto: &impl Crypto,
    view: View,
    input: Input,
    parent_work: crate::Work,
    coins: &BTreeMap<OutPoint, Coin>,
) -> Result<Block, Fault> {
    let bytes = input.bytes.clone();
    let Decision::Need(pending) = begin(crypto, view, input) else {
        return Err(Fault::Corrupt);
    };
    let request = pending.need().clone();
    let reads = request
        .keys
        .iter()
        .map(|&k| (k, coins.get(&k).cloned()))
        .collect();
    let decision = resume(
        crypto,
        pending,
        ReadReply {
            request,
            coins: Some(reads),
        },
    );
    let Decision::Validated(v) = decision else {
        return Err(Fault::Corrupt);
    };
    let context = v.context().clone();
    let tip = Tip {
        hash: context.tip(),
        height: context.height(),
        work: branch::add_work(parent_work, v.work())?,
    };
    Ok(Block {
        tip,
        parent: v.need().view.parent,
        context,
        bytes,
        changes: v.changes().to_vec(),
    })
}
