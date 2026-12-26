#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_money_range(amount: int) -> bool {
    0 <= amount && amount <= 2_100_000_000_000_000
}

pub open spec fn spec_halving_interval(network: u8) -> Option<u32> {
    if network == 0 {
        Some(210_000u32)
    } else if network == 1 {
        Some(150u32)
    } else {
        None
    }
}

pub open spec fn spec_subsidy_from_halvings(halvings: int) -> u64 {
    if halvings < 0 || halvings >= 64 {
        0u64
    } else {
        5_000_000_000u64 >> (halvings as u64)
    }
}

pub open spec fn spec_block_subsidy(network: u8, height: u32) -> Option<u64> {
    if height > 2_147_483_647 {
        None
    } else {
        match spec_halving_interval(network) {
            Some(interval) => Some(spec_subsidy_from_halvings(height as int / interval as int)),
            None => None,
        }
    }
}

pub open spec fn spec_coinbase_reward_sum(
    network: u8,
    height: u32,
    total_fees: u64,
) -> Option<u64> {
    if !spec_money_range(total_fees as int) {
        None
    } else {
        match spec_block_subsidy(network, height) {
            Some(subsidy) => Some((total_fees as int + subsidy as int) as u64),
            None => None,
        }
    }
}

broadcast proof fn lemma_subsidy_from_halvings_bounds(halvings: int)
    ensures
        #[trigger] spec_subsidy_from_halvings(halvings) <= 5_000_000_000u64,
        halvings == 0 ==> spec_subsidy_from_halvings(halvings) == 5_000_000_000u64,
        halvings == 1 ==> spec_subsidy_from_halvings(halvings) == 2_500_000_000u64,
        halvings == 32 ==> spec_subsidy_from_halvings(halvings) == 1u64,
        halvings >= 33 ==> spec_subsidy_from_halvings(halvings) == 0u64,
        halvings >= 64 ==> spec_subsidy_from_halvings(halvings) == 0u64,
{
    if 0 <= halvings && halvings < 64 {
        let s: u64 = halvings as u64;
        assert(
            (5_000_000_000u64 >> s) <= 5_000_000_000u64
            && (s == 0u64 ==> (5_000_000_000u64 >> s) == 5_000_000_000u64)
            && (s == 1u64 ==> (5_000_000_000u64 >> s) == 2_500_000_000u64)
            && (s == 32u64 ==> (5_000_000_000u64 >> s) == 1u64)
            && (s >= 33u64 ==> (5_000_000_000u64 >> s) == 0u64)
        ) by (bit_vector)
            requires s < 64u64;
    }
}



proof fn lemma_subsidy_boundaries() {
    broadcast use lemma_subsidy_from_halvings_bounds;
    assert(spec_block_subsidy(0, 0) == Some(5_000_000_000u64));
    assert(spec_block_subsidy(0, 209_999) == Some(5_000_000_000u64));
    assert(spec_block_subsidy(0, 210_000) == Some(2_500_000_000u64));
    assert(spec_block_subsidy(0, 6_720_000) == Some(1u64));
    assert(spec_block_subsidy(0, 6_930_000) == Some(0u64));
    assert(spec_block_subsidy(0, 13_230_000) == Some(0u64));
    assert(spec_block_subsidy(0, 13_440_000) == Some(0u64));
    assert(spec_block_subsidy(0, 2_147_483_647) == Some(0u64));
    assert(spec_block_subsidy(0, 2_147_483_648) == Option::<u64>::None);

    assert(spec_block_subsidy(1, 0) == Some(5_000_000_000u64));
    assert(spec_block_subsidy(1, 149) == Some(5_000_000_000u64));
    assert(spec_block_subsidy(1, 150) == Some(2_500_000_000u64));
    assert(spec_block_subsidy(1, 4_800) == Some(1u64));
    assert(spec_block_subsidy(1, 4_950) == Some(0u64));
    assert(spec_block_subsidy(1, 9_450) == Some(0u64));
    assert(spec_block_subsidy(1, 9_600) == Some(0u64));
    assert(spec_block_subsidy(1, 2_147_483_647) == Some(0u64));
    assert(spec_block_subsidy(1, 2_147_483_648) == Option::<u64>::None);

    assert(spec_block_subsidy(2, 0) == Option::<u64>::None);
}

}

/// Bitcoin Core `MoneyRange` check on an unsigned satoshi amount (`<= 21_000_000 * COIN`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> spec_money_range(amount as int),
))]
pub fn in_money_range(amount: u64) -> bool {
    amount <= 2_100_000_000_000_000
}

/// Validates a signed wire `CAmount` (`CTxOut.nValue`) is within `0..=MAX_MONEY`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(v) => v as int == value as int && spec_money_range(v as int),
            None => !spec_money_range(value as int),
        },
))]
pub fn checked_output_value(value: i64) -> Option<u64> {
    if !(0..=2_100_000_000_000_000).contains(&value) {
        None
    } else {
        Some(value as u64)
    }
}

/// Checked accumulation of unsigned satoshi amounts (inputs or block fees) within `0..=MAX_MONEY`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(sum) =>
                spec_money_range(acc as int)
                && spec_money_range(amount as int)
                && sum as int == acc as int + amount as int
                && spec_money_range(sum as int),
            None =>
                !spec_money_range(acc as int)
                || !spec_money_range(amount as int)
                || !spec_money_range(acc as int + amount as int),
        },
))]
pub fn add_money(acc: u64, amount: u64) -> Option<u64> {
    if !in_money_range(acc) || !in_money_range(amount) || amount > 2_100_000_000_000_000 - acc {
        None
    } else {
        Some(acc + amount)
    }
}

/// Checked accumulation of a signed output `CAmount` into a running output total within `0..=MAX_MONEY`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(sum) =>
                spec_money_range(total_out as int)
                && spec_money_range(value as int)
                && sum as int == total_out as int + value as int
                && spec_money_range(sum as int),
            None =>
                !spec_money_range(total_out as int)
                || !spec_money_range(value as int)
                || !spec_money_range(total_out as int + value as int),
        },
))]
pub fn add_output(total_out: u64, value: i64) -> Option<u64> {
    match checked_output_value(value) {
        Some(amount) => add_money(total_out, amount),
        None => None,
    }
}

/// Checked transaction fee (`total_in - total_out`), rejecting out-of-range amounts or `total_in < total_out`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(fee) =>
                spec_money_range(total_in as int)
                && spec_money_range(total_out as int)
                && total_out <= total_in
                && fee as int == total_in as int - total_out as int
                && spec_money_range(fee as int),
            None =>
                !spec_money_range(total_in as int)
                || !spec_money_range(total_out as int)
                || total_out > total_in,
        },
))]
pub fn tx_fee(total_in: u64, total_out: u64) -> Option<u64> {
    if !in_money_range(total_in) || !in_money_range(total_out) || total_out > total_in {
        None
    } else {
        Some(total_in - total_out)
    }
}

/// Pinned Bitcoin Core v31.0 `nSubsidyHalvingInterval` for mainnet (`0`) and default regtest (`1`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_halving_interval(network),
        network == 0 ==> result == Some(210_000u32),
        network == 1 ==> result == Some(150u32),
        (network != 0 && network != 1) ==> result == Option::<u32>::None,
))]
pub fn subsidy_halving_interval(network: u8) -> Option<u32> {
    match network {
        0 => Some(210_000),
        1 => Some(150),
        _ => None,
    }
}

/// Pinned Bitcoin Core v31.0 `GetBlockSubsidy` with BIP-42 `halvings >= 64` zero cutoff.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_block_subsidy(network, height),
        ((network != 0 && network != 1) || height > 2_147_483_647)
            ==> result == Option::<u64>::None,
        ((network == 0 || network == 1) && height <= 2_147_483_647) ==> match result {
            Some(subsidy) =>
                subsidy <= 5_000_000_000u64 && spec_money_range(subsidy as int),
            None => false,
        },
        (network == 0 && height <= 2_147_483_647 && height as int / 210_000 >= 64)
            ==> result == Some(0u64),
        (network == 1 && height <= 2_147_483_647 && height as int / 150 >= 64)
            ==> result == Some(0u64),
        (network == 0 && height <= 2_147_483_647 && height as int / 210_000 >= 33)
            ==> result == Some(0u64),
        (network == 1 && height <= 2_147_483_647 && height as int / 150 >= 33)
            ==> result == Some(0u64),
        (network == 0 && height <= 2_147_483_647 && height as int / 210_000 == 32)
            ==> result == Some(1u64),
        (network == 1 && height <= 2_147_483_647 && height as int / 150 == 32)
            ==> result == Some(1u64),
        (network == 0 && height < 210_000) ==> result == Some(5_000_000_000u64),
        (network == 1 && height < 150) ==> result == Some(5_000_000_000u64),
))]
pub fn block_subsidy(network: u8, height: u32) -> Option<u64> {
    if height > 2_147_483_647 {
        None
    } else {
        match subsidy_halving_interval(network) {
            Some(interval) => {
                let halvings = height / interval;
                #[cfg(verus_keep_ghost)]
                proof! {lemma_subsidy_from_halvings_bounds(halvings as int);}
                if halvings >= 64 {
                    Some(0)
                } else {
                    Some(5_000_000_000u64 >> (halvings as u64))
                }
            }
            None => None,
        }
    }
}

/// Exact Bitcoin Core `ConnectBlock` coinbase reward cap (`total_fees + GetBlockSubsidy`).
///
/// Matches Core v31.0 (`validation.cpp#L2607-L2611`): `total_fees` is validated in
/// `0..=MAX_MONEY`, `subsidy <= 50 * COIN`, and `total_fees + subsidy` is formed without
/// clamping to `MAX_MONEY` (coinbase outputs are separately bounded by `MAX_MONEY`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_coinbase_reward_sum(network, height, total_fees),
        match result {
            Some(limit) =>
                spec_money_range(total_fees as int)
                && match spec_block_subsidy(network, height) {
                    Some(subsidy) =>
                        limit as int == total_fees as int + subsidy as int
                        && limit <= 2_100_005_000_000_000u64,
                    None => false,
                },
            None =>
                !spec_money_range(total_fees as int)
                || spec_block_subsidy(network, height) == Option::<u64>::None,
        },
))]
#[cfg_attr(
    not(verus_keep_ghost),
    expect(
        clippy::manual_map,
        reason = "Verus needs the subsidy bound in the Some arm"
    )
)]
pub fn coinbase_reward_sum(network: u8, height: u32, total_fees: u64) -> Option<u64> {
    if !in_money_range(total_fees) {
        None
    } else {
        match block_subsidy(network, height) {
            Some(subsidy) => Some(total_fees + subsidy),
            None => None,
        }
    }
}

/// Checks `coinbase_out` is in `MoneyRange` and does not overclaim `total_fees + subsidy` (`bad-cb-amount`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            spec_money_range(coinbase_out as int)
            && match spec_coinbase_reward_sum(network, height, total_fees) {
                Some(limit) => coinbase_out <= limit,
                None => false,
            }
        ),
))]
pub fn coinbase_within_reward(
    coinbase_out: u64,
    network: u8,
    height: u32,
    total_fees: u64,
) -> bool {
    if !in_money_range(coinbase_out) {
        false
    } else {
        match coinbase_reward_sum(network, height, total_fees) {
            Some(limit) => coinbase_out <= limit,
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_MONEY: u64 = 2_100_000_000_000_000;
    const INITIAL_SUBSIDY: u64 = 5_000_000_000;
    const MAX_HEIGHT: u32 = 2_147_483_647;

    #[test]
    fn money_range_and_output_value_boundaries() {
        assert!(in_money_range(0));
        assert!(in_money_range(1));
        assert!(in_money_range(MAX_MONEY));
        assert!(!in_money_range(MAX_MONEY + 1));
        assert!(!in_money_range(u64::MAX));

        assert_eq!(checked_output_value(i64::MIN), None);
        assert_eq!(checked_output_value(-1), None);
        assert_eq!(checked_output_value(0), Some(0));
        assert_eq!(checked_output_value(1_000), Some(1_000));
        assert_eq!(checked_output_value(MAX_MONEY as i64), Some(MAX_MONEY));
        assert_eq!(checked_output_value(MAX_MONEY as i64 + 1), None);
        assert_eq!(checked_output_value(i64::MAX), None);
    }

    #[test]
    fn input_and_output_accumulation_boundaries() {
        assert_eq!(add_money(0, 0), Some(0));
        assert_eq!(add_money(MAX_MONEY, 0), Some(MAX_MONEY));
        assert_eq!(add_money(0, MAX_MONEY), Some(MAX_MONEY));
        assert_eq!(
            add_money(1_050_000_000_000_000, 1_050_000_000_000_000),
            Some(MAX_MONEY)
        );
        assert_eq!(add_money(MAX_MONEY, 1), None);
        assert_eq!(add_money(1, MAX_MONEY), None);
        assert_eq!(add_money(MAX_MONEY + 1, 0), None);
        assert_eq!(add_money(0, MAX_MONEY + 1), None);
        assert_eq!(add_money(u64::MAX, 1), None);
        assert_eq!(add_money(u64::MAX, u64::MAX), None);

        assert_eq!(add_output(0, 0), Some(0));
        assert_eq!(add_output(1_000, 2_500), Some(3_500));
        assert_eq!(add_output(MAX_MONEY, 0), Some(MAX_MONEY));
        assert_eq!(add_output(MAX_MONEY - 1, 1), Some(MAX_MONEY));
        assert_eq!(add_output(MAX_MONEY, 1), None);
        assert_eq!(add_output(0, -1), None);
        assert_eq!(add_output(10, i64::MIN), None);
        assert_eq!(add_output(0, MAX_MONEY as i64 + 1), None);
        assert_eq!(add_output(0, i64::MAX), None);
        assert_eq!(add_output(MAX_MONEY + 1, 0), None);
    }

    #[test]
    fn fee_boundaries_and_invalids() {
        assert_eq!(tx_fee(0, 0), Some(0));
        assert_eq!(tx_fee(1_000, 1_000), Some(0));
        assert_eq!(tx_fee(1_000, 400), Some(600));
        assert_eq!(tx_fee(MAX_MONEY, 0), Some(MAX_MONEY));
        assert_eq!(tx_fee(MAX_MONEY, MAX_MONEY), Some(0));

        assert_eq!(tx_fee(999, 1_000), None);
        assert_eq!(tx_fee(0, 1), None);
        assert_eq!(tx_fee(MAX_MONEY + 1, 0), None);
        assert_eq!(tx_fee(MAX_MONEY + 1, MAX_MONEY + 1), None);
        assert_eq!(tx_fee(u64::MAX, 0), None);
    }

    #[test]
    fn subsidy_intervals_and_halving_cutoffs() {
        assert_eq!(subsidy_halving_interval(0), Some(210_000));
        assert_eq!(subsidy_halving_interval(1), Some(150));
        assert_eq!(subsidy_halving_interval(2), None);
        assert_eq!(subsidy_halving_interval(u8::MAX), None);

        // Mainnet boundaries
        assert_eq!(block_subsidy(0, 0), Some(INITIAL_SUBSIDY));
        assert_eq!(block_subsidy(0, 209_999), Some(INITIAL_SUBSIDY));
        assert_eq!(block_subsidy(0, 210_000), Some(2_500_000_000));
        assert_eq!(block_subsidy(0, 419_999), Some(2_500_000_000));
        assert_eq!(block_subsidy(0, 420_000), Some(1_250_000_000));
        assert_eq!(block_subsidy(0, 6_720_000), Some(1));
        assert_eq!(block_subsidy(0, 6_929_999), Some(1));
        assert_eq!(block_subsidy(0, 6_930_000), Some(0));
        assert_eq!(block_subsidy(0, 13_230_000), Some(0));
        assert_eq!(block_subsidy(0, 13_439_999), Some(0));
        assert_eq!(block_subsidy(0, 13_440_000), Some(0));
        assert_eq!(block_subsidy(0, MAX_HEIGHT), Some(0));
        assert_eq!(block_subsidy(0, MAX_HEIGHT + 1), None);
        assert_eq!(block_subsidy(0, u32::MAX), None);

        // Regtest boundaries
        assert_eq!(block_subsidy(1, 0), Some(INITIAL_SUBSIDY));
        assert_eq!(block_subsidy(1, 149), Some(INITIAL_SUBSIDY));
        assert_eq!(block_subsidy(1, 150), Some(2_500_000_000));
        assert_eq!(block_subsidy(1, 299), Some(2_500_000_000));
        assert_eq!(block_subsidy(1, 300), Some(1_250_000_000));
        assert_eq!(block_subsidy(1, 4_800), Some(1));
        assert_eq!(block_subsidy(1, 4_949), Some(1));
        assert_eq!(block_subsidy(1, 4_950), Some(0));
        assert_eq!(block_subsidy(1, 9_450), Some(0));
        assert_eq!(block_subsidy(1, 9_599), Some(0));
        assert_eq!(block_subsidy(1, 9_600), Some(0));
        assert_eq!(block_subsidy(1, MAX_HEIGHT), Some(0));
        assert_eq!(block_subsidy(1, MAX_HEIGHT + 1), None);

        // Invalid network
        assert_eq!(block_subsidy(2, 0), None);
        assert_eq!(block_subsidy(u8::MAX, 0), None);
    }

    #[test]
    fn coinbase_reward_sum_and_overclaim_checks() {
        assert_eq!(coinbase_reward_sum(0, 0, 1_000), Some(5_000_001_000));
        assert!(coinbase_within_reward(5_000_001_000, 0, 0, 1_000));
        assert!(coinbase_within_reward(4_999_999_999, 0, 0, 1_000));
        assert!(coinbase_within_reward(0, 0, 0, 1_000));
        assert!(!coinbase_within_reward(5_000_001_001, 0, 0, 1_000));

        // Post-64-halving cutoff on regtest: subsidy is 0, only fees may be claimed
        assert_eq!(coinbase_reward_sum(1, 9_600, 500), Some(500));
        assert!(coinbase_within_reward(500, 1, 9_600, 500));
        assert!(!coinbase_within_reward(501, 1, 9_600, 500));

        // Zero subsidy and zero fees
        assert_eq!(coinbase_reward_sum(0, 6_930_000, 0), Some(0));
        assert!(coinbase_within_reward(0, 0, 6_930_000, 0));
        assert!(!coinbase_within_reward(1, 0, 6_930_000, 0));

        // Max-money fees plus initial subsidy: cap does not overflow, coinbase still bounded by MAX_MONEY
        assert_eq!(
            coinbase_reward_sum(0, 0, MAX_MONEY),
            Some(MAX_MONEY + INITIAL_SUBSIDY)
        );
        assert!(coinbase_within_reward(MAX_MONEY, 0, 0, MAX_MONEY));
        assert!(!coinbase_within_reward(MAX_MONEY + 1, 0, 0, MAX_MONEY));

        // Invalid fees, network, or height
        assert_eq!(coinbase_reward_sum(0, 0, MAX_MONEY + 1), None);
        assert_eq!(coinbase_reward_sum(0, 0, u64::MAX), None);
        assert_eq!(coinbase_reward_sum(2, 0, 0), None);
        assert_eq!(coinbase_reward_sum(0, MAX_HEIGHT + 1, 0), None);

        assert!(!coinbase_within_reward(0, 0, 0, MAX_MONEY + 1));
        assert!(!coinbase_within_reward(0, 2, 0, 0));
        assert!(!coinbase_within_reward(0, 0, MAX_HEIGHT + 1, 0));
    }
}
