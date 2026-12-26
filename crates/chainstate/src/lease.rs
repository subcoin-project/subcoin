#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const PIN_TTL_MS: u64 = 5_000;
pub const OK: u8 = 0;
pub const CORRUPT: u8 = 1;
pub const EXPIRED: u8 = 2;
pub const CONFLICT: u8 = 3;
pub const UNSUPPORTED: u8 = 4;
pub const STALE: u8 = 5;

/// Snapshot query reply eligibility inputs.
/// Distinguishes `pin_generation`, `current_generation`, and `lease_start_ms`;
/// caller checks exact equality for `query_matches`, `rules_match`, and `tip_matches`.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, Clone, Copy, PartialEq, Eq))]
pub struct LeaseCheck {
    pub boot: u64,
    pub plan_id: u64,
    pub pin_generation: u64,
    pub current_generation: u64,
    pub reply_boot: u64,
    pub reply_id: u64,
    pub reply_generation: u64,
    pub lease_start_ms: u64,
    pub now_ms: u64,
    pub query_matches: bool,
    pub rules_match: bool,
    pub tip_matches: bool,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <= 5,
        result == 1 <==> (
            check.boot == 0 || check.plan_id == 0 || check.pin_generation == 0
            || check.current_generation == 0 || check.now_ms < check.lease_start_ms
        ),
        result == 2 <==> (
            check.boot != 0 && check.plan_id != 0 && check.pin_generation != 0
            && check.current_generation != 0 && check.now_ms >= check.lease_start_ms
            && (check.now_ms as int) >= (check.lease_start_ms as int) + 5_000
        ),
        result == 3 <==> (
            check.boot != 0 && check.plan_id != 0 && check.pin_generation != 0
            && check.current_generation != 0 && check.now_ms >= check.lease_start_ms
            && (check.now_ms as int) < (check.lease_start_ms as int) + 5_000
            && (check.reply_boot != check.boot || check.reply_id != check.plan_id
                || !check.query_matches)
        ),
        result == 4 <==> (
            check.boot != 0 && check.plan_id != 0 && check.pin_generation != 0
            && check.current_generation != 0 && check.now_ms >= check.lease_start_ms
            && (check.now_ms as int) < (check.lease_start_ms as int) + 5_000
            && check.reply_boot == check.boot && check.reply_id == check.plan_id
            && check.query_matches && !check.rules_match
        ),
        result == 5 <==> (
            check.boot != 0 && check.plan_id != 0 && check.pin_generation != 0
            && check.current_generation != 0 && check.now_ms >= check.lease_start_ms
            && (check.now_ms as int) < (check.lease_start_ms as int) + 5_000
            && check.reply_boot == check.boot && check.reply_id == check.plan_id
            && check.query_matches && check.rules_match
            && (check.reply_generation != check.pin_generation
                || check.current_generation < check.pin_generation || !check.tip_matches)
        ),
        result == 0 <==> (
            check.boot != 0 && check.plan_id != 0 && check.pin_generation != 0
            && check.current_generation != 0 && check.now_ms >= check.lease_start_ms
            && (check.now_ms as int) < (check.lease_start_ms as int) + 5_000
            && check.reply_boot == check.boot && check.reply_id == check.plan_id
            && check.query_matches && check.rules_match
            && check.reply_generation == check.pin_generation
            && check.current_generation >= check.pin_generation && check.tip_matches
        )
))]
pub fn authorize(check: LeaseCheck) -> u8 {
    if check.boot == 0
        || check.plan_id == 0
        || check.pin_generation == 0
        || check.current_generation == 0
        || check.now_ms < check.lease_start_ms
    {
        1
    } else if check.now_ms - check.lease_start_ms >= PIN_TTL_MS {
        2
    } else if check.reply_boot != check.boot
        || check.reply_id != check.plan_id
        || !check.query_matches
    {
        3
    } else if !check.rules_match {
        4
    } else if check.reply_generation != check.pin_generation
        || check.current_generation < check.pin_generation
        || !check.tip_matches
    {
        5
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> LeaseCheck {
        LeaseCheck {
            boot: 1,
            plan_id: 4,
            pin_generation: 5,
            current_generation: 5,
            reply_boot: 1,
            reply_id: 4,
            reply_generation: 5,
            lease_start_ms: 1_000,
            now_ms: 1_000,
            query_matches: true,
            rules_match: true,
            tip_matches: true,
        }
    }

    #[test]
    fn ttl_overflow_and_overlapping_commit() {
        let ok = base();
        assert_eq!(authorize(ok), OK);
        assert_eq!(
            authorize(LeaseCheck {
                now_ms: 1_000 + PIN_TTL_MS - 1,
                ..ok
            }),
            OK
        );
        assert_eq!(
            authorize(LeaseCheck {
                current_generation: 7,
                now_ms: 5_999,
                ..ok
            }),
            OK
        );
        assert_eq!(authorize(LeaseCheck { now_ms: 999, ..ok }), CORRUPT);
        assert_eq!(
            authorize(LeaseCheck {
                now_ms: 1_000 + PIN_TTL_MS,
                ..ok
            }),
            EXPIRED
        );
        assert_eq!(
            authorize(LeaseCheck {
                lease_start_ms: u64::MAX,
                now_ms: u64::MAX,
                ..ok
            }),
            OK
        );
        assert_eq!(
            authorize(LeaseCheck {
                lease_start_ms: u64::MAX - 4_999,
                now_ms: u64::MAX,
                ..ok
            }),
            OK
        );
        assert_eq!(
            authorize(LeaseCheck {
                lease_start_ms: u64::MAX - 5_000,
                now_ms: u64::MAX,
                ..ok
            }),
            EXPIRED
        );
        assert_eq!(
            authorize(LeaseCheck {
                lease_start_ms: 0,
                now_ms: u64::MAX,
                ..ok
            }),
            EXPIRED
        );
        assert_eq!(
            authorize(LeaseCheck {
                lease_start_ms: u64::MAX,
                now_ms: u64::MAX - 1,
                ..ok
            }),
            CORRUPT
        );
    }

    #[test]
    fn precedence_zeros_and_stale_effects() {
        let bad = LeaseCheck {
            reply_boot: 0,
            reply_id: 99,
            reply_generation: 0,
            now_ms: 6_000,
            query_matches: false,
            rules_match: false,
            tip_matches: false,
            ..base()
        };
        assert_eq!(authorize(LeaseCheck { boot: 0, ..bad }), CORRUPT);
        assert_eq!(authorize(LeaseCheck { plan_id: 0, ..bad }), CORRUPT);
        assert_eq!(
            authorize(LeaseCheck {
                pin_generation: 0,
                ..bad
            }),
            CORRUPT
        );
        assert_eq!(
            authorize(LeaseCheck {
                current_generation: 0,
                ..bad
            }),
            CORRUPT
        );
        assert_eq!(authorize(bad), EXPIRED);
        assert_eq!(
            authorize(LeaseCheck {
                now_ms: 1_100,
                ..bad
            }),
            CONFLICT
        );
        assert_eq!(
            authorize(LeaseCheck {
                reply_boot: 1,
                now_ms: 1_100,
                ..bad
            }),
            CONFLICT
        );
        assert_eq!(
            authorize(LeaseCheck {
                reply_boot: 1,
                reply_id: 4,
                now_ms: 1_100,
                ..bad
            }),
            CONFLICT
        );
        assert_eq!(
            authorize(LeaseCheck {
                reply_boot: 1,
                reply_id: 4,
                query_matches: true,
                now_ms: 1_100,
                ..bad
            }),
            UNSUPPORTED
        );
        assert_eq!(
            authorize(LeaseCheck {
                current_generation: 7,
                reply_generation: 7,
                ..base()
            }),
            STALE
        );
        assert_eq!(
            authorize(LeaseCheck {
                reply_generation: 0,
                ..base()
            }),
            STALE
        );
        assert_eq!(
            authorize(LeaseCheck {
                current_generation: 4,
                ..base()
            }),
            STALE
        );
        assert_eq!(
            authorize(LeaseCheck {
                tip_matches: false,
                ..base()
            }),
            STALE
        );
    }
}
