//! Core v31 CheckTxInputs and ConnectBlock fee accounting on already resolved coins.

use crate::money;
#[cfg(verus_keep_ghost)]
use crate::money::spec_money_range;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoinSpend {
    pub height: u32,
    pub coinbase: bool,
    pub sats: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendStepError {
    InvalidSpendHeight,
    InvalidCoinHeight,
    PrematureCoinbaseSpend,
    InputValueOutOfRange,
    InputsBelowOutputs,
    FeeOutOfRange,
    AccumulatedFeeOutOfRange,
}

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn spec_spend_height_valid(h: u32) -> bool { 1 <= h && h <= 2_147_483_647 }
pub open spec fn spec_coin_height_valid(sh: u32, ch: u32) -> bool { 1 <= ch && ch <= sh }
pub open spec fn spec_coinbase_mature(sh: u32, ch: u32) -> bool { sh as int - ch as int >= 100 }
pub open spec fn spec_coin_valid(sh: u32, c: CoinSpend) -> bool {
    spec_coin_height_valid(sh, c.height)
        && (!c.coinbase || spec_coinbase_mature(sh, c.height))
        && spec_money_range(c.sats as int)
}

pub open spec fn spec_spend_coin(value_in: u64, sh: u32, c: CoinSpend) -> Result<u64, SpendStepError> {
    if !spec_spend_height_valid(sh) { Err(SpendStepError::InvalidSpendHeight) }
    else if !spec_coin_height_valid(sh, c.height) { Err(SpendStepError::InvalidCoinHeight) }
    else if c.coinbase && !spec_coinbase_mature(sh, c.height) { Err(SpendStepError::PrematureCoinbaseSpend) }
    else if !spec_money_range(value_in as int) || !spec_money_range(c.sats as int)
        || !spec_money_range(value_in as int + c.sats as int) { Err(SpendStepError::InputValueOutOfRange) }
    else { Ok((value_in as int + c.sats as int) as u64) }
}

pub open spec fn spec_tx_fee_step(total_fees: u64, value_in: u64, value_out: u64) -> Result<(u64, u64), SpendStepError> {
    if value_in < value_out { Err(SpendStepError::InputsBelowOutputs) }
    else if !spec_money_range(value_in as int) || !spec_money_range(value_out as int) { Err(SpendStepError::FeeOutOfRange) }
    else {
        let fee = value_in as int - value_out as int;
        if !spec_money_range(total_fees as int) || !spec_money_range(total_fees as int + fee) {
            Err(SpendStepError::AccumulatedFeeOutOfRange)
        } else { Ok((fee as u64, (total_fees as int + fee) as u64)) }
    }
}

pub open spec fn spec_coin_sum(coins: Seq<CoinSpend>) -> int decreases coins.len() {
    if coins.len() == 0 { 0 } else { spec_coin_sum(coins.drop_last()) + coins.last().sats as int }
}

pub open spec fn spec_coin_prefix(sh: u32, coins: Seq<CoinSpend>) -> Result<u64, SpendStepError> decreases coins.len() {
    if coins.len() == 0 {
        if spec_spend_height_valid(sh) { Ok(0u64) } else { Err(SpendStepError::InvalidSpendHeight) }
    } else {
        match spec_coin_prefix(sh, coins.drop_last()) {
            Ok(acc) => spec_spend_coin(acc, sh, coins.last()),
            Err(err) => Err(err),
        }
    }
}

pub open spec fn spec_tx_in_sum(txs: Seq<(u64, u64)>) -> int decreases txs.len() {
    if txs.len() == 0 { 0 } else { spec_tx_in_sum(txs.drop_last()) + txs.last().0 as int }
}

pub open spec fn spec_tx_out_sum(txs: Seq<(u64, u64)>) -> int decreases txs.len() {
    if txs.len() == 0 { 0 } else { spec_tx_out_sum(txs.drop_last()) + txs.last().1 as int }
}

pub open spec fn spec_fee_prefix(txs: Seq<(u64, u64)>) -> Result<u64, SpendStepError> decreases txs.len() {
    if txs.len() == 0 { Ok(0u64) } else {
        match spec_fee_prefix(txs.drop_last()) {
            Ok(acc) => match spec_tx_fee_step(acc, txs.last().0, txs.last().1) {
                Ok((_, next)) => Ok(next),
                Err(err) => Err(err),
            },
            Err(err) => Err(err),
        }
    }
}

proof fn lemma_maturity_and_precedence(value_in: u64, total_fees: u64, sh: u32, c: CoinSpend, value_out: u64)
    ensures
        !spec_spend_height_valid(sh) ==> spec_spend_coin(value_in, sh, c) == Err::<u64, SpendStepError>(SpendStepError::InvalidSpendHeight),
        spec_spend_height_valid(sh) && !spec_coin_height_valid(sh, c.height)
            ==> spec_spend_coin(value_in, sh, c) == Err::<u64, SpendStepError>(SpendStepError::InvalidCoinHeight),
        spec_spend_height_valid(sh) && spec_coin_height_valid(sh, c.height) && c.coinbase && sh as int - c.height as int == 99
            ==> spec_spend_coin(value_in, sh, c) == Err::<u64, SpendStepError>(SpendStepError::PrematureCoinbaseSpend),
        spec_spend_height_valid(sh) && spec_coin_height_valid(sh, c.height) && c.coinbase && sh as int - c.height as int == 100
            && spec_money_range(value_in as int) && spec_money_range(c.sats as int) && spec_money_range(value_in as int + c.sats as int)
            ==> spec_spend_coin(value_in, sh, c) == Ok::<u64, SpendStepError>((value_in as int + c.sats as int) as u64),
        spec_spend_height_valid(sh) && c.height == sh && !c.coinbase
            && spec_money_range(value_in as int) && spec_money_range(c.sats as int) && spec_money_range(value_in as int + c.sats as int)
            ==> spec_spend_coin(value_in, sh, c) == Ok::<u64, SpendStepError>((value_in as int + c.sats as int) as u64),
        value_in < value_out ==> spec_tx_fee_step(total_fees, value_in, value_out) == Err::<(u64, u64), SpendStepError>(SpendStepError::InputsBelowOutputs),
        value_in >= value_out && (!spec_money_range(value_in as int) || !spec_money_range(value_out as int))
            ==> spec_tx_fee_step(total_fees, value_in, value_out) == Err::<(u64, u64), SpendStepError>(SpendStepError::FeeOutOfRange),
{}

pub proof fn lemma_coin_prefix_accounting(sh: u32, coins: Seq<CoinSpend>)
    ensures match spec_coin_prefix(sh, coins) {
        Ok(total) => spec_spend_height_valid(sh) && spec_money_range(total as int) && total as int == spec_coin_sum(coins)
            && forall|i: int| 0 <= i < coins.len() ==> spec_coin_valid(sh, #[trigger] coins[i]),
        Err(_) => true,
    },
    decreases coins.len(),
{
    if coins.len() > 0 {
        let p = coins.drop_last();
        lemma_coin_prefix_accounting(sh, p);
        match spec_coin_prefix(sh, p) {
            Ok(acc) => match spec_spend_coin(acc, sh, coins.last()) {
                Ok(_) => {
                    assert forall|i: int| 0 <= i < coins.len() implies spec_coin_valid(sh, #[trigger] coins[i]) by {
                        if i < p.len() { assert(coins[i] == p[i]); } else { assert(coins[i] == coins.last()); }
                    }
                }
                Err(_) => {}
            },
            Err(_) => {}
        }
    }
}

pub proof fn lemma_coin_prefix_push(sh: u32, prefix: Seq<CoinSpend>, acc: u64, coin: CoinSpend)
    requires spec_coin_prefix(sh, prefix) == Ok::<u64, SpendStepError>(acc),
    ensures
        spec_coin_prefix(sh, prefix.push(coin)) == spec_spend_coin(acc, sh, coin),
        match spec_spend_coin(acc, sh, coin) {
            Ok(next) => spec_money_range(next as int) && next as int == spec_coin_sum(prefix.push(coin))
                && next as int == spec_coin_sum(prefix) + coin.sats as int,
            Err(_) => spec_money_range(acc as int) && acc as int == spec_coin_sum(prefix),
        },
{
    let ext = prefix.push(coin);
    assert(ext.drop_last() =~= prefix);
    assert(ext.last() == coin);
    lemma_coin_prefix_accounting(sh, prefix);
    lemma_coin_prefix_accounting(sh, ext);
}

pub proof fn lemma_fee_prefix_accounting(txs: Seq<(u64, u64)>)
    ensures match spec_fee_prefix(txs) {
        Ok(fees) => spec_money_range(fees as int) && fees as int + spec_tx_out_sum(txs) == spec_tx_in_sum(txs),
        Err(_) => true,
    },
    decreases txs.len(),
{
    if txs.len() > 0 { lemma_fee_prefix_accounting(txs.drop_last()); }
}

pub proof fn lemma_fee_prefix_push(prefix: Seq<(u64, u64)>, fees: u64, value_in: u64, value_out: u64)
    requires spec_fee_prefix(prefix) == Ok::<u64, SpendStepError>(fees),
    ensures match spec_tx_fee_step(fees, value_in, value_out) {
        Ok((fee, next)) => spec_fee_prefix(prefix.push((value_in, value_out))) == Ok::<u64, SpendStepError>(next)
            && spec_money_range(fee as int) && spec_money_range(next as int)
            && next as int + spec_tx_out_sum(prefix.push((value_in, value_out))) == spec_tx_in_sum(prefix.push((value_in, value_out))),
        Err(err) => spec_fee_prefix(prefix.push((value_in, value_out))) == Err::<u64, SpendStepError>(err)
            && spec_money_range(fees as int) && fees as int + spec_tx_out_sum(prefix) == spec_tx_in_sum(prefix),
    },
{
    let ext = prefix.push((value_in, value_out));
    assert(ext.drop_last() =~= prefix);
    assert(ext.last() == (value_in, value_out));
    lemma_fee_prefix_accounting(prefix);
    lemma_fee_prefix_accounting(ext);
}
}

/// Validates one spent coin and adds its value into `value_in`, leaving `value_in` unchanged on error.
#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match spec_spend_coin(*old(value_in), spend_height, coin) {
            Ok(next) => result == Ok::<(), SpendStepError>(()) && *final(value_in) == next
                && spec_spend_height_valid(spend_height) && spec_coin_valid(spend_height, coin)
                && spec_money_range(*old(value_in) as int) && spec_money_range(*final(value_in) as int)
                && *final(value_in) as int == *old(value_in) as int + coin.sats as int,
            Err(err) => result == Err::<(), SpendStepError>(err) && *final(value_in) == *old(value_in),
        },
))]
pub fn spend_coin(
    value_in: &mut u64,
    spend_height: u32,
    coin: CoinSpend,
) -> Result<(), SpendStepError> {
    if spend_height == 0 || spend_height > 2_147_483_647 {
        Err(SpendStepError::InvalidSpendHeight)
    } else if coin.height == 0 || coin.height > spend_height {
        Err(SpendStepError::InvalidCoinHeight)
    } else if coin.coinbase && spend_height - coin.height < 100 {
        Err(SpendStepError::PrematureCoinbaseSpend)
    } else {
        match money::add_money(*value_in, coin.sats) {
            Some(next) => {
                *value_in = next;
                Ok(())
            }
            None => Err(SpendStepError::InputValueOutOfRange),
        }
    }
}

/// Validates a transaction fee and adds it into `total_fees`, leaving `total_fees` unchanged on error.
#[inline]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match spec_tx_fee_step(*old(total_fees), value_in, value_out) {
            Ok((fee, next_total)) => result == Ok::<u64, SpendStepError>(fee) && *final(total_fees) == next_total
                && spec_money_range(value_in as int) && spec_money_range(value_out as int) && value_out <= value_in
                && fee as int == value_in as int - value_out as int && spec_money_range(fee as int)
                && spec_money_range(*old(total_fees) as int) && spec_money_range(*final(total_fees) as int)
                && *final(total_fees) as int == *old(total_fees) as int + fee as int
                && *final(total_fees) as int + value_out as int == *old(total_fees) as int + value_in as int,
            Err(err) => result == Err::<u64, SpendStepError>(err) && *final(total_fees) == *old(total_fees),
        },
))]
pub fn accumulate_tx_fee(
    total_fees: &mut u64,
    value_in: u64,
    value_out: u64,
) -> Result<u64, SpendStepError> {
    if value_in < value_out {
        Err(SpendStepError::InputsBelowOutputs)
    } else {
        match money::tx_fee(value_in, value_out) {
            Some(tx_fee) => match money::add_money(*total_fees, tx_fee) {
                Some(next_total) => {
                    *total_fees = next_total;
                    Ok(tx_fee)
                }
                None => Err(SpendStepError::AccumulatedFeeOutOfRange),
            },
            None => Err(SpendStepError::FeeOutOfRange),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SpendStepError::*;
    use super::*;

    const MAX_MONEY: u64 = 2_100_000_000_000_000;
    const MAX_HEIGHT: u32 = 2_147_483_647;
    fn coin(height: u32, coinbase: bool, sats: u64) -> CoinSpend {
        CoinSpend {
            height,
            coinbase,
            sats,
        }
    }

    #[test]
    fn spend_coin_precedence_maturity_and_bounds() {
        let mut acc = 77;
        for (height, coin, err) in [
            (0, coin(0, true, u64::MAX), InvalidSpendHeight),
            (MAX_HEIGHT + 1, coin(0, true, u64::MAX), InvalidSpendHeight),
            (10, coin(0, true, u64::MAX), InvalidCoinHeight),
            (10, coin(11, true, u64::MAX), InvalidCoinHeight),
            (119, coin(20, true, MAX_MONEY + 1), PrematureCoinbaseSpend),
            (20, coin(20, true, 1), PrematureCoinbaseSpend),
            (120, coin(20, true, MAX_MONEY + 1), InputValueOutOfRange),
            (120, coin(20, true, MAX_MONEY - 76), InputValueOutOfRange),
        ] {
            assert_eq!(spend_coin(&mut acc, height, coin), Err(err));
            assert_eq!(acc, 77);
        }
        assert_eq!(spend_coin(&mut acc, 120, coin(20, true, 23)), Ok(()));
        assert_eq!(spend_coin(&mut acc, 20, coin(20, false, 50)), Ok(()));
        assert_eq!(
            spend_coin(
                &mut acc,
                MAX_HEIGHT,
                coin(MAX_HEIGHT - 100, true, MAX_MONEY - 150)
            ),
            Ok(())
        );
        assert_eq!(acc, MAX_MONEY);
        let mut bad_acc = MAX_MONEY + 1;
        assert_eq!(
            spend_coin(&mut bad_acc, 1, coin(1, false, 0)),
            Err(InputValueOutOfRange)
        );
        assert_eq!(bad_acc, MAX_MONEY + 1);
    }

    #[test]
    fn fee_step_precedence_bounds_and_prefix_conservation() {
        let mut fees = u64::MAX;
        for (vin, vout, err) in [
            (0, MAX_MONEY + 1, InputsBelowOutputs),
            (MAX_MONEY + 1, 0, FeeOutOfRange),
            (MAX_MONEY + 1, MAX_MONEY + 1, FeeOutOfRange),
            (100, 100, AccumulatedFeeOutOfRange),
        ] {
            assert_eq!(accumulate_tx_fee(&mut fees, vin, vout), Err(err));
            assert_eq!(fees, u64::MAX);
        }

        let mut total_fees = 0;
        let (mut sum_in, mut sum_out) = (0u64, 0u64);
        for (vin, vout, expected_fee) in [(1_000, 800, 200), (800, 700, 100), (500, 500, 0)] {
            assert_eq!(
                accumulate_tx_fee(&mut total_fees, vin, vout),
                Ok(expected_fee)
            );
            sum_in += vin;
            sum_out += vout;
            assert_eq!(total_fees + sum_out, sum_in);
        }
        assert_eq!(
            accumulate_tx_fee(&mut total_fees, MAX_MONEY, 299),
            Err(AccumulatedFeeOutOfRange)
        );
        assert_eq!(total_fees, 300);
        assert_eq!(
            accumulate_tx_fee(&mut total_fees, MAX_MONEY, 300),
            Ok(MAX_MONEY - 300)
        );
        assert_eq!(total_fees, MAX_MONEY);
        assert_eq!(accumulate_tx_fee(&mut total_fees, 10, 10), Ok(0));
        assert_eq!(total_fees, MAX_MONEY);
    }
}
