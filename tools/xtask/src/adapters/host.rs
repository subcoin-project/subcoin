//! Compact trace observations. Identity bits choose representatives for the real
//! completion and lease checks. Fencing and observed effects remain trace inputs.
use subcoin_chainstate::completion::{
    Binding, DoneAction, DoneGuard, Phase, SlotState, ViewKey, guard_done,
};
use subcoin_chainstate::lease::{self, LeaseCheck};

pub(super) fn host(input: &[u8]) -> u8 {
    let &[
        1,
        net @ 0..=1,
        known @ 0..=1,
        instance @ 0..=1,
        step @ 0..=1,
        context @ 0..=1,
        uncertain @ 0..=1,
        kind @ 0..=3,
    ] = input
    else {
        return 1;
    };
    let boot = u64::from(net) + 1;
    if kind >= 2 {
        return if known & instance & step & context == 0 {
            1
        } else if uncertain == 1 {
            3
        } else {
            0
        };
    }
    if kind == 1 {
        return match lease::authorize(LeaseCheck {
            boot,
            plan_id: 1,
            pin_generation: 1,
            current_generation: 2,
            reply_boot: if instance == 1 { boot } else { boot + 1 },
            reply_id: if known == 1 { 1 } else { 2 },
            reply_generation: if context == 1 { 1 } else { 2 },
            lease_start_ms: 0,
            now_ms: 0,
            query_matches: step == 1,
            rules_match: true,
            tip_matches: context == 1,
        }) {
            lease::OK => 0,
            lease::CONFLICT => 2,
            lease::STALE => 5,
            _ => 1,
        };
    }
    let active = [net; 32];
    let expected_view = ViewKey {
        generation: 1,
        active,
        parent: [0u8; 32],
        snapshot: 1,
    };
    let expected = Binding {
        boot,
        job: 1,
        view: expected_view,
        digest: active,
        now: 1,
        phase: Phase::Resume(1),
    };
    let actual = Binding {
        boot: if instance == 1 { boot } else { boot + 1 },
        phase: if step == 1 {
            Phase::Resume(1)
        } else {
            Phase::Resume(2)
        },
        ..expected
    };
    let live = if context == 1 {
        expected_view
    } else {
        ViewKey {
            generation: 2,
            ..expected_view
        }
    };
    let slot = if known == 1 {
        SlotState::Running(expected)
    } else {
        SlotState::Missing
    };
    match guard_done(&DoneGuard {
        jobs_boot: boot,
        slot,
        actual,
        live,
    }) {
        DoneAction::StaleKeep => 2,
        DoneAction::StaleDrop => 5,
        DoneAction::Proceed => 0,
    }
}

pub(super) fn observed(input: &[u8]) -> u8 {
    match input {
        [
            1,
            0..=1,
            0..=2,
            authorized @ 0..=1,
            exact @ 0..=1,
            duplicate @ 0..=1,
        ] => {
            if *authorized == 0 {
                2
            } else if *exact == 0 {
                5
            } else if *duplicate == 1 {
                6
            } else {
                0
            }
        }
        _ => 1,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_precedes_mismatch_and_pins_survive_a_new_commit() {
        for kind in 0..=1 {
            assert_eq!(host(&[1, 0, 1, 1, 1, 1, 1, kind]), 0);
            assert_eq!(host(&[1, 1, 1, 1, 1, 0, 0, kind]), 5);
            for i in 2..=4 {
                let mut frame = [1, 0, 1, 1, 1, 0, 1, kind];
                frame[i] = 0;
                assert_eq!(host(&frame), 2);
            }
        }
    }
}
