#[path = "script/advance.rs"]
pub(crate) mod advance;
#[path = "context/ancestry.rs"]
pub mod ancestry;
#[path = "script/arithmetic.rs"]
pub(crate) mod arithmetic;
#[path = "context/bip30.rs"]
pub mod bip30;
#[path = "context/buried.rs"]
pub mod buried;
#[path = "script/checker.rs"]
pub mod checker;
#[path = "codec/compact.rs"]
pub mod compact;
#[path = "script/control.rs"]
pub mod control;
#[path = "script/cost.rs"]
pub(crate) mod cost;
#[path = "script/decode_num.rs"]
pub(crate) mod decode_num;
#[path = "context/deployment.rs"]
pub mod deployment;
#[path = "script/der.rs"]
pub mod der;
#[path = "header/difficulty.rs"]
pub mod difficulty;
#[path = "script/drive.rs"]
pub(crate) mod drive;
#[path = "script/ecdsa_args.rs"]
pub mod ecdsa_args;
#[path = "script/encode_num.rs"]
pub(crate) mod encode_num;
#[path = "script/encoding.rs"]
pub mod encoding;
#[path = "script/engine.rs"]
pub mod engine;
#[path = "script/eval.rs"]
pub mod eval;
#[path = "script/eval_one.rs"]
pub(crate) mod eval_one;
#[path = "script/fetch.rs"]
pub(crate) mod fetch;
#[path = "context/flags.rs"]
pub mod flags;
#[path = "../../../verification/verus/fragment.rs"]
pub mod fragment;
#[path = "script/initial.rs"]
pub(crate) mod initial;
#[path = "script/legacy.rs"]
pub mod legacy;
#[path = "tx/limits.rs"]
pub(crate) mod limits;
#[path = "tx/locks.rs"]
pub mod locks;
#[path = "script/math.rs"]
pub mod math;
#[path = "context/median.rs"]
pub mod median;
#[path = "header/merkle.rs"]
pub mod merkle;
#[path = "tx/money.rs"]
pub mod money;
#[path = "native.rs"]
pub mod native;
#[path = "script/number.rs"]
pub mod number;
#[path = "script/dispatch.rs"]
mod opcode;
#[path = "script/operand.rs"]
pub mod operand;
#[path = "precheck.rs"]
pub mod precheck;
#[path = "script/push.rs"]
pub mod push;
#[path = "readset.rs"]
pub mod readset;
#[path = "script/result_stack.rs"]
pub(crate) mod result_stack;
#[path = "tx/sanity.rs"]
pub mod sanity;
#[path = "script/sighash_plan.rs"]
mod sighash_plan;
#[path = "script/signature.rs"]
pub mod signature;
#[path = "script/sigops.rs"]
pub mod sigops;
#[path = "script/spend.rs"]
pub mod spend;
#[path = "tx/spend_step.rs"]
pub mod spend_step;
#[path = "script/stack.rs"]
pub mod stack;
#[path = "script/stack_index.rs"]
pub(crate) mod stack_index;
#[path = "script/step.rs"]
pub(crate) mod step;
#[path = "script/tapsighash.rs"]
pub mod tapsighash;
#[path = "header/target.rs"]
pub mod target;
#[path = "script/timelock.rs"]
pub mod timelock;
#[path = "header/timestamp.rs"]
pub mod timestamp;
#[path = "script/truth.rs"]
pub mod truth;
#[path = "script/v0_bind.rs"]
mod v0_bind;
#[path = "script/v0_bytes.rs"]
pub mod v0_bytes;
#[path = "wiretx.rs"]
pub mod wiretx;
#[path = "script/witness.rs"]
pub mod witness;

use alloc::vec::Vec;

use crate::block::{self, Transaction};
use crate::{Change, Coin, Context, Crypto, Error, Hash, MAX_MONEY, OutPoint};
use crate::{header, overlay, script};

const MAX_INPUT_BYTES: usize = 4096;
const BLOCK_WORK: [u64; 4] = [2, 0, 0, 0];
const BASE_READ_STEP: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RulesId {
    RegtestV31Plain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewId {
    pub rules: RulesId,
    pub generation: u64,
    pub active: Hash,
    pub parent: Hash,
    pub snapshot: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub id: ViewId,
    pub context: Context,
    pub now: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub bytes: Vec<u8>,
    pub boot: u64,
    pub job: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub view: ViewId,
    pub context: Context,
    pub boot: u64,
    pub job: u64,
    pub step: u32,
    pub digest: Hash,
    pub now: u64,
    pub keys: Vec<OutPoint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadReply {
    pub request: Need,
    pub coins: Option<Vec<(OutPoint, Option<Coin>)>>,
}

#[derive(Debug)]
pub struct Pending {
    need: Need,
    next: Context,
    txs: Vec<Transaction>,
}

impl Pending {
    pub fn need(&self) -> &Need {
        &self.need
    }
}

#[derive(Debug)]
pub struct Validated {
    need: Need,
    context: Context,
    reads: Vec<(OutPoint, Option<Coin>)>,
    changes: Vec<Change>,
}

impl Validated {
    pub fn need(&self) -> &Need {
        &self.need
    }
    pub fn context(&self) -> &Context {
        &self.context
    }
    pub fn work(&self) -> [u64; 4] {
        BLOCK_WORK
    }
    pub fn reads(&self) -> &[(OutPoint, Option<Coin>)] {
        &self.reads
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
}

#[derive(Debug)]
pub enum Decision {
    Need(Pending),
    Reject(&'static str),
    Defer(&'static str),
    Unsupported(&'static str),
    Validated(Validated),
}

fn from_error(err: Error) -> Decision {
    match err {
        Error::Invalid(reason) => Decision::Reject(reason),
        Error::Deferred(reason) => Decision::Defer(reason),
        Error::Unsupported(reason) => Decision::Unsupported(reason),
    }
}

pub fn begin(crypto: &impl Crypto, view: View, input: Input) -> Decision {
    match begin_inner(crypto, view, input) {
        Ok(pending) => Decision::Need(pending),
        Err(err) => from_error(err),
    }
}

fn begin_inner(crypto: &impl Crypto, view: View, input: Input) -> Result<Pending, Error> {
    if input.bytes.len() > MAX_INPUT_BYTES {
        return Err(Error::Unsupported("input-too-large"));
    }
    let (raw, body) = input
        .bytes
        .split_at_checked(80)
        .ok_or(Error::Invalid("bad-header-length"))?;
    let header = header::parse(crypto, raw)?;
    let txs = block::parse(crypto, body, header.merkle)?;
    if view.id.parent != view.context.tip() {
        return Err(Error::Deferred("parent-context-mismatch"));
    }
    let next = view.context.checked_next(&header, view.now)?;
    script::coinbase_height(&txs[0].script, next.height())?;
    let keys = overlay::keys(&txs);
    let digest = crypto.sha256d(&input.bytes);
    let need = Need {
        view: view.id,
        context: view.context,
        boot: input.boot,
        job: input.job,
        step: BASE_READ_STEP,
        digest,
        now: view.now,
        keys,
    };
    Ok(Pending { need, next, txs })
}

pub fn resume(_crypto: &impl Crypto, pending: Pending, reply: ReadReply) -> Decision {
    match resume_inner(pending, reply) {
        Ok(validated) => Decision::Validated(validated),
        Err(err) => from_error(err),
    }
}

fn resume_inner(pending: Pending, reply: ReadReply) -> Result<Validated, Error> {
    let Pending { need, next, txs } = pending;
    if reply.request != need {
        return Err(Error::Deferred("reply-mismatch"));
    }
    let reads = reply.coins.ok_or(Error::Deferred("read-unavailable"))?;
    if !reads.iter().map(|(k, _)| k).eq(need.keys.iter()) {
        return Err(Error::Deferred("reply-keys-mismatch"));
    }
    for coin in reads.iter().filter_map(|(_, v)| v.as_ref()) {
        if coin.height == 0 || coin.height >= next.height() || coin.sats > MAX_MONEY {
            return Err(Error::Deferred("invalid-coin-reply"));
        }
    }
    let changes = overlay::apply(next.height(), &txs, &reads)?;
    Ok(Validated {
        need,
        context: next,
        reads,
        changes,
    })
}
