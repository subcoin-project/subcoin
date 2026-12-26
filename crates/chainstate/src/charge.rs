#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const STAGE_BRANCH_LIMIT: u64 = 16;
pub const STAGE_CHARGE_LIMIT: u64 = 134_217_728;
pub const HEADER_AND_WORK_BYTES: u64 = 80 + 32;
pub const CHANGE_BASE_BYTES: u64 = 36 + 2;
pub const COIN_FIXED_BYTES: u64 = 17;
pub const UNDO_BASE_BYTES: u64 = 36 + 1;

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn block_bytes_spec() -> nat { (80nat + 32nat) as nat }

pub open spec fn coin_bytes_spec(script: Option<u64>) -> nat {
    match script { Some(len) => (17nat + (len as nat)) as nat, None => 0nat }
}

pub open spec fn change_bytes_spec(
    before: Option<u64>, after: Option<u64>, connecting: bool,
) -> nat {
    let undo: nat = if connecting { (37nat + coin_bytes_spec(before)) as nat } else { 0nat };
    (38nat + coin_bytes_spec(before) + coin_bytes_spec(after) + undo) as nat
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result is None) <==> (a as nat) + (b as nat) > u64::MAX as nat,
        (result is Some) <==> (a as nat) + (b as nat) <= u64::MAX as nat,
        match result { Some(s) => (s as nat) == (a as nat) + (b as nat), None => true }
))]
fn checked_add(a: u64, b: u64) -> Option<u64> {
    if a > u64::MAX - b { None } else { Some(a + b) }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result is None) <==> (total as nat) + coin_bytes_spec(script) > u64::MAX as nat,
        (result is Some) <==> (total as nat) + coin_bytes_spec(script) <= u64::MAX as nat,
        match result { Some(n) => (n as nat) == (total as nat) + coin_bytes_spec(script), None => true }
))]
fn add_coin(total: u64, script: Option<u64>) -> Option<u64> {
    match script {
        None => Some(total),
        Some(len) => match checked_add(COIN_FIXED_BYTES, len) {
            Some(coin) => checked_add(total, coin),
            None => None,
        },
    }
}

/// Adds one disconnected or connected block's header and cumulative work charge.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result is None) <==> (total as nat) + block_bytes_spec() > u64::MAX as nat,
        (result is Some) <==> (total as nat) + block_bytes_spec() <= u64::MAX as nat,
        match result { Some(n) => (n as nat) == (total as nat) + block_bytes_spec(), None => true }
))]
pub fn add_block(total: u64) -> Option<u64> {
    checked_add(total, HEADER_AND_WORK_BYTES)
}

/// The caller checks that each change creates or spends one coin.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result is None) <==> (total as nat) + change_bytes_spec(before, after, connecting) > u64::MAX as nat,
        (result is Some) <==> (total as nat) + change_bytes_spec(before, after, connecting) <= u64::MAX as nat,
        match result {
            Some(n) => (n as nat) == (total as nat) + change_bytes_spec(before, after, connecting),
            None => true,
        }
))]
pub fn add_change(
    total: u64,
    before: Option<u64>,
    after: Option<u64>,
    connecting: bool,
) -> Option<u64> {
    let total = checked_add(total, CHANGE_BASE_BYTES)?;
    let total = add_coin(total, before)?;
    let total = add_coin(total, after)?;
    if connecting {
        let total = checked_add(total, UNDO_BASE_BYTES)?;
        add_coin(total, before)
    } else {
        Some(total)
    }
}

/// Returns true when branch lengths or accumulated Delta charge require cursor staging.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> ((disconnect as nat) > 16nat
            || (connect as nat) > 16nat
            || (total as nat) >= 134_217_728nat)
))]
pub fn stage(disconnect: u64, connect: u64, total: u64) -> bool {
    disconnect > STAGE_BRANCH_LIMIT || connect > STAGE_BRANCH_LIMIT || total >= STAGE_CHARGE_LIMIT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_boundaries() {
        assert!(!stage(0, 0, 0));
        assert!(!stage(
            STAGE_BRANCH_LIMIT,
            STAGE_BRANCH_LIMIT,
            STAGE_CHARGE_LIMIT - 1
        ));
        assert!(stage(STAGE_BRANCH_LIMIT + 1, 0, 0));
        assert!(stage(0, STAGE_BRANCH_LIMIT + 1, 0));
        assert!(stage(0, 0, STAGE_CHARGE_LIMIT));
        assert!(stage(u64::MAX, 0, 0));
        assert!(stage(0, u64::MAX, 0));
        assert!(stage(0, 0, u64::MAX));
    }

    #[test]
    fn asymmetric_disconnect_connect_and_malformed_pairs() {
        assert_eq!(add_block(0), Some(112));
        assert_eq!(add_change(0, None, Some(25), false), Some(80));
        assert_eq!(add_change(0, Some(25), None, false), Some(80));
        assert_eq!(add_change(0, None, Some(25), true), Some(117));
        assert_eq!(add_change(0, Some(25), None, true), Some(159));
        // Malformed or overwrite pairs are accounted identically; caller enforces pair domain.
        assert_eq!(add_change(0, None, None, false), Some(38));
        assert_eq!(add_change(0, None, None, true), Some(75));
        assert_eq!(add_change(0, Some(10), Some(20), false), Some(102));
        assert_eq!(add_change(0, Some(10), Some(20), true), Some(166));
        let t = add_block(0).unwrap();
        let t = add_change(t, None, Some(22), false).unwrap();
        let t = add_change(t, Some(34), None, false).unwrap();
        let t = add_block(t).unwrap();
        let t = add_change(t, Some(22), None, true).unwrap();
        assert_eq!(add_change(t, None, Some(34), true), Some(669));
    }

    #[test]
    fn checked_overflow_boundaries() {
        assert_eq!(add_block(u64::MAX - 112), Some(u64::MAX));
        assert_eq!(add_block(u64::MAX - 111), None);
        assert_eq!(add_change(u64::MAX - 38, None, None, false), Some(u64::MAX));
        assert_eq!(add_change(u64::MAX - 37, None, None, false), None);
        assert_eq!(add_change(u64::MAX - 75, None, None, true), Some(u64::MAX));
        assert_eq!(add_change(u64::MAX - 74, None, None, true), None);
        assert_eq!(add_change(0, Some(u64::MAX - 16), None, false), None);
        assert_eq!(add_change(0, None, Some(u64::MAX - 16), false), None);
        assert_eq!(
            add_change(0, Some(u64::MAX - 55), None, false),
            Some(u64::MAX)
        );
        assert_eq!(add_change(1, Some(u64::MAX - 55), None, false), None);
        assert_eq!(
            add_change(0, None, Some(u64::MAX - 92), true),
            Some(u64::MAX)
        );
        assert_eq!(add_change(1, None, Some(u64::MAX - 92), true), None);
        let half = (u64::MAX - 109) / 2;
        assert_eq!(add_change(0, Some(half), None, true), Some(u64::MAX));
        assert_eq!(add_change(1, Some(half), None, true), None);
        assert_eq!(add_change(0, Some(half + 1), None, true), None);
    }
}
