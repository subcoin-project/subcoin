use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::block::Transaction;
use crate::{Change, Coin, Error, OP_TRUE, OutPoint, money, script, tx};

const REGTEST: u8 = 1;
pub(crate) fn keys(txs: &[Transaction]) -> Vec<OutPoint> {
    let mut out = Vec::new();
    for item in txs {
        if !item.coinbase {
            out.extend_from_slice(&item.inputs);
        }
        out.push(OutPoint {
            txid: item.id,
            vout: 0,
        });
    }
    out.sort();
    out.dedup();
    out
}

pub(crate) fn apply(
    height: u32,
    txs: &[Transaction],
    base: &[(OutPoint, Option<Coin>)],
) -> Result<Vec<Change>, Error> {
    let Some((coinbase, rest)) = txs.split_first() else {
        return Err(Error::Invalid("bad-blk-length"));
    };
    for tx in txs {
        let key = OutPoint {
            txid: tx.id,
            vout: 0,
        };
        if base.iter().any(|(k, v)| *k == key && v.is_some()) {
            return Err(Error::Invalid("bad-txns-BIP30"));
        }
    }
    let mut staged: BTreeMap<OutPoint, Option<Coin>> = base
        .iter()
        .map(|(key, coin)| (*key, coin.clone()))
        .collect();
    let mut changes = Vec::new();

    let cb_out = OutPoint {
        txid: coinbase.id,
        vout: 0,
    };
    let cb_coin = Coin {
        sats: coinbase.sats,
        height,
        coinbase: true,
        script: vec![OP_TRUE],
    };
    staged.insert(cb_out, Some(cb_coin.clone()));
    changes.push(Change {
        key: cb_out,
        before: None,
        after: Some(cb_coin),
    });

    let mut total_fees: u64 = 0;
    for item in rest {
        if item
            .inputs
            .iter()
            .any(|p| staged.get(p).and_then(Option::as_ref).is_none())
        {
            return Err(Error::Invalid("bad-txns-inputs-missingorspent"));
        }
        let mut value_in: u64 = 0;
        for prev in &item.inputs {
            let coin = staged
                .get(prev)
                .and_then(Option::as_ref)
                .ok_or(Error::Invalid("bad-txns-inputs-missingorspent"))?;
            if !tx::mature(coin.coinbase, coin.height, height) {
                return Err(Error::Invalid("bad-txns-premature-spend-of-coinbase"));
            }
            value_in = money::add_money(value_in, coin.sats)
                .ok_or(Error::Invalid("bad-txns-inputvalues-outofrange"))?;
        }
        let fee =
            money::tx_fee(value_in, item.sats).ok_or(Error::Invalid("bad-txns-in-belowout"))?;
        total_fees = money::add_money(total_fees, fee)
            .ok_or(Error::Invalid("bad-txns-accumulated-fee-outofrange"))?;
        for prev in &item.inputs {
            let coin = staged
                .get(prev)
                .and_then(Option::as_ref)
                .ok_or(Error::Invalid("bad-txns-inputs-missingorspent"))?;
            script::check(coin, &item.script)?;
        }
        let out = OutPoint {
            txid: item.id,
            vout: 0,
        };
        if matches!(staged.get(&out), Some(Some(_))) {
            return Err(Error::Invalid("bad-txns-BIP30"));
        }
        for &prev in &item.inputs {
            let before = staged.insert(prev, None).flatten();
            changes.push(Change {
                key: prev,
                before,
                after: None,
            });
        }
        let created = Coin {
            sats: item.sats,
            height,
            coinbase: false,
            script: vec![OP_TRUE],
        };
        staged.insert(out, Some(created.clone()));
        changes.push(Change {
            key: out,
            before: None,
            after: Some(created),
        });
    }

    if !money::coinbase_within_reward(coinbase.sats, REGTEST, height, total_fees) {
        return Err(Error::Invalid("bad-cb-amount"));
    }
    Ok(changes)
}

pub fn undo(view: &mut BTreeMap<OutPoint, Coin>, changes: &[Change]) -> Result<(), Error> {
    let mut staged: BTreeMap<OutPoint, Option<Coin>> = BTreeMap::new();
    for change in changes.iter().rev() {
        let current = staged
            .entry(change.key)
            .or_insert_with(|| view.get(&change.key).cloned());
        if *current != change.after {
            return Err(Error::Deferred("undo-mismatch"));
        }
        *current = change.before.clone();
    }
    for (key, value) in staged {
        if let Some(coin) = value {
            view.insert(key, coin);
        } else {
            view.remove(&key);
        }
    }
    Ok(())
}
