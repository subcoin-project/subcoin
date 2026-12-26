#![no_std]

#[cfg(verus_keep_ghost)]
#[path = "../../../verification/verus/ledger.rs"]
mod ledger;

mod codec;
mod coins;
mod output;
pub mod tx;
mod types;

pub use output::undo;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn verdict(raw: &[u8], out: &[u8; 65]) -> bool {
    if !codec::well_formed(raw) {
        output::encoded(raw, out, 1, 0, false, false)
    } else {
        let f = codec::decoded(raw);
        let st = coins::status(&f);
        let fe = coins::fee(&f);
        let ok = st == 0;
        output::encoded(
            raw,
            out,
            st as u8,
            fe as u64,
            ok && coins::selected(&f, 0),
            ok && coins::selected(&f, 1),
        )
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        verdict(raw, &result),
        !codec::well_formed(raw) ==> output::encoded(raw, &result, 1, 0, false, false),
))]
pub fn decide(raw: &[u8]) -> [u8; 65] {
    match codec::decode(raw) {
        None => output::encode(raw, 1, 0, false, false),
        Some(frame) => {
            let (status, fee) = coins::spend(&frame);
            let take0 = status == 0
                && ((frame.count == 1 && frame.first == 0)
                    || (frame.count == 2 && (frame.first == 0 || frame.second == 0)));
            let take1 = status == 0
                && ((frame.count == 1 && frame.first == 1)
                    || (frame.count == 2 && (frame.first == 1 || frame.second == 1)));
            output::encode(raw, status, fee, take0, take1)
        }
    }
}

// The UTXO-001 proof builds only the allocation-free leaf.
#[cfg(not(subcoin_leaf))]
extern crate alloc;
#[cfg(not(subcoin_leaf))]
mod block;
#[cfg(not(subcoin_leaf))]
mod context;
#[cfg(not(subcoin_leaf))]
mod decision;
#[cfg(not(subcoin_leaf))]
mod header;
#[cfg(not(subcoin_leaf))]
pub mod overlay;
#[cfg(not(subcoin_leaf))]
mod script;
#[cfg(not(subcoin_leaf))]
mod types_block;

#[cfg(not(subcoin_leaf))]
pub use context::Context;
#[cfg(not(subcoin_leaf))]
pub use decision::{
    Decision, Input, Need, Pending, ReadReply, RulesId, Validated, View, ViewId, ancestry, begin,
    bip30, buried, checker, compact, control, deployment, der, difficulty, ecdsa_args, encoding,
    engine, eval, flags, fragment, legacy, locks, math, median, merkle, money, native, number,
    operand, precheck, push, readset, resume, sanity, signature, sigops, spend, spend_step, stack,
    tapsighash, target, timelock, timestamp, truth, v0_bytes, wiretx, witness,
};
#[cfg(not(subcoin_leaf))]
pub(crate) use decision::{
    advance, arithmetic, cost, decode_num, drive, encode_num, fetch, initial, limits, result_stack,
    stack_index, step,
};
#[cfg(not(subcoin_leaf))]
use header::Header;
#[cfg(not(subcoin_leaf))]
pub use types_block::{
    BlockHash, Change, Coin, Crypto, Error, Hash, HexError, OutPoint, Txid, Wtxid,
};
#[cfg(not(subcoin_leaf))]
pub(crate) use types_block::{MAX_MONEY, OP_TRUE};
