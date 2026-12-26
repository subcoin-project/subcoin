//! Verus specifications and proof lemmas for `money.rs` (`#[cfg(verus_keep_ghost)]` only).

use vstd::prelude::*;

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

pub broadcast proof fn lemma_subsidy_from_halvings_bounds(halvings: int)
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
