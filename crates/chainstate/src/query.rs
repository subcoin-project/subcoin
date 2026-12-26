use alloc::vec::Vec;
use subcoin_consensus::{Coin, Hash, OutPoint, RulesId};

use crate::{Fault, Tip};

const MAX_REGTEST_HEIGHT: u32 = 149;
use crate::lease;
const MAX_MONEY: u64 = 21_000_000 * 100_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Tip,
    Coin(OutPoint),
    Header(u32),
    Block(Hash),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Tip,
    Coin(Option<Coin>),
    Header(Option<Hash>),
    Block(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub generation: u64,
    pub rules: RulesId,
    pub tip: Tip,
    pub value: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub struct QueryPlan {
    boot: u64,
    id: u64,
    generation: u64,
    tip: Tip,
    rules: RulesId,
    query: Query,
}

impl QueryPlan {
    pub fn boot(&self) -> u64 {
        self.boot
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn tip(&self) -> Tip {
        self.tip
    }

    pub fn rules(&self) -> RulesId {
        self.rules
    }

    pub fn query(&self) -> &Query {
        &self.query
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotReply {
    pub boot: u64,
    pub id: u64,
    pub generation: u64,
    pub tip: Tip,
    pub rules: RulesId,
    pub query: Query,
    pub pinned_ms: u64,
    pub result: Result<Value, Fault>,
}

pub(crate) fn plan_query(
    boot: u64,
    id: u64,
    generation: u64,
    tip: Tip,
    query: Query,
) -> Result<QueryPlan, Fault> {
    if matches!(query, Query::Block(_)) {
        return Err(Fault::NoService);
    }
    if boot == 0 || id == 0 || generation == 0 {
        return Err(Fault::Corrupt);
    }
    if tip.height > MAX_REGTEST_HEIGHT {
        return Err(Fault::Unsupported);
    }
    Ok(QueryPlan {
        boot,
        id,
        generation,
        tip,
        rules: RulesId::RegtestV31Plain,
        query,
    })
}

pub(crate) fn finish_query(
    plan: QueryPlan,
    reply: SnapshotReply,
    now_ms: u64,
    current_generation: u64,
) -> Result<Answer, Fault> {
    if matches!(plan.query, Query::Block(_)) {
        return Err(Fault::NoService);
    }
    match lease::authorize(lease::LeaseCheck {
        boot: plan.boot,
        plan_id: plan.id,
        pin_generation: plan.generation,
        current_generation,
        reply_boot: reply.boot,
        reply_id: reply.id,
        reply_generation: reply.generation,
        lease_start_ms: reply.pinned_ms,
        now_ms,
        query_matches: reply.query == plan.query,
        rules_match: reply.rules == plan.rules,
        tip_matches: reply.tip == plan.tip,
    }) {
        lease::OK => (),
        lease::EXPIRED => return Err(Fault::Expired),
        lease::CONFLICT => return Err(Fault::Conflict),
        lease::UNSUPPORTED => return Err(Fault::Unsupported),
        lease::STALE => return Err(Fault::Stale),
        lease::CORRUPT => return Err(Fault::Corrupt),
        _ => return Err(Fault::Corrupt),
    }
    let value = reply.result?;
    validate_value(&plan.query, &plan.tip, &value)?;
    Ok(Answer {
        generation: plan.generation,
        rules: plan.rules,
        tip: plan.tip,
        value,
    })
}

fn validate_value(query: &Query, tip: &Tip, value: &Value) -> Result<(), Fault> {
    match (query, value) {
        (Query::Tip, Value::Tip) => Ok(()),
        (Query::Header(height), Value::Header(header)) => match header {
            None if *height > tip.height => Ok(()),
            Some(hash) if *height == tip.height && *hash == tip.hash => Ok(()),
            Some(_) if *height < tip.height => Ok(()),
            _ => Err(Fault::Corrupt),
        },
        (Query::Coin(_), Value::Coin(coin)) => match coin {
            Some(c)
                if c.sats > MAX_MONEY
                    || c.height == 0
                    || c.height > tip.height
                    || c.script != [0x51] =>
            {
                Err(Fault::Corrupt)
            }
            _ => Ok(()),
        },
        (Query::Block(_), _) => Err(Fault::NoService),
        _ => Err(Fault::Corrupt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tip(height: u32, byte: u8) -> Tip {
        Tip {
            hash: [byte; 32],
            height,
            work: [u64::from(height), 0, 0, 0],
        }
    }

    fn reply_for(plan: &QueryPlan, pinned_ms: u64, result: Result<Value, Fault>) -> SnapshotReply {
        SnapshotReply {
            boot: plan.boot(),
            id: plan.id(),
            generation: plan.generation(),
            tip: plan.tip(),
            rules: plan.rules(),
            query: plan.query().clone(),
            pinned_ms,
            result,
        }
    }

    #[test]
    fn plan_enforces_no_service_identity_and_regtest_slice() {
        let t = tip(149, 7);
        assert_eq!(
            plan_query(1, 2, 3, t, Query::Block([9; 32])),
            Err(Fault::NoService)
        );
        assert_eq!(plan_query(0, 2, 3, t, Query::Tip), Err(Fault::Corrupt));
        assert_eq!(plan_query(1, 0, 3, t, Query::Tip), Err(Fault::Corrupt));
        assert_eq!(plan_query(1, 2, 0, t, Query::Tip), Err(Fault::Corrupt));
        assert_eq!(
            plan_query(1, 2, 3, tip(150, 7), Query::Tip),
            Err(Fault::Unsupported)
        );

        let plan = plan_query(1, 2, 3, t, Query::Header(10)).expect("valid plan");
        assert_eq!(plan.boot(), 1);
        assert_eq!(plan.id(), 2);
        assert_eq!(plan.generation(), 3);
        assert_eq!(plan.tip(), t);
        assert_eq!(plan.rules(), RulesId::RegtestV31Plain);
        assert_eq!(plan.query(), &Query::Header(10));
    }

    #[test]
    fn ttl_edge_keeps_pinned_label_and_rejects_backwards_time() {
        let t = tip(12, 3);
        let plan = plan_query(1, 4, 9, t, Query::Tip).expect("plan");
        let reply = reply_for(&plan, 1_000, Ok(Value::Tip));
        let ans = finish_query(plan, reply, 5_999, 10).expect("valid at 4999ms");
        assert_eq!(
            ans,
            Answer {
                generation: 9,
                rules: RulesId::RegtestV31Plain,
                tip: t,
                value: Value::Tip,
            }
        );

        let plan = plan_query(1, 5, 9, t, Query::Tip).expect("plan");
        let reply = reply_for(&plan, 1_000, Ok(Value::Tip));
        assert_eq!(finish_query(plan, reply, 999, 10), Err(Fault::Corrupt));
    }

    #[test]
    fn expiry_precedes_binding_mismatches() {
        let t = tip(20, 4);
        let plan = plan_query(1, 6, 10, t, Query::Tip).expect("plan");
        let mut stale_reply = reply_for(&plan, 1_000, Ok(Value::Tip));
        stale_reply.generation = 11;
        stale_reply.id = 99;
        assert_eq!(
            finish_query(plan, stale_reply, 6_000, 10),
            Err(Fault::Expired)
        );

        let plan = plan_query(1, 7, 10, t, Query::Tip).expect("plan");
        let mut gen_mismatch = reply_for(&plan, 1_000, Ok(Value::Tip));
        gen_mismatch.generation = 11;
        assert_eq!(
            finish_query(plan, gen_mismatch, 1_100, 10),
            Err(Fault::Stale)
        );

        let plan = plan_query(1, 8, 10, t, Query::Header(5)).expect("plan");
        let mut key_mismatch = reply_for(&plan, 1_000, Ok(Value::Header(Some([1; 32]))));
        key_mismatch.query = Query::Header(6);
        assert_eq!(
            finish_query(plan, key_mismatch, 1_100, 10),
            Err(Fault::Conflict)
        );
    }

    #[test]
    fn unavailable_is_distinct_from_absent() {
        let t = tip(5, 2);
        let op = OutPoint {
            txid: [8; 32],
            vout: 0,
        };

        let plan = plan_query(1, 9, 2, t, Query::Coin(op)).expect("plan");
        let reply = reply_for(&plan, 100, Err(Fault::Unavailable));
        assert_eq!(finish_query(plan, reply, 200, 10), Err(Fault::Unavailable));

        let plan = plan_query(1, 10, 2, t, Query::Coin(op)).expect("plan");
        let reply = reply_for(&plan, 100, Ok(Value::Coin(None)));
        let ans = finish_query(plan, reply, 200, 10).expect("absent coin");
        assert_eq!(ans.value, Value::Coin(None));

        let plan = plan_query(1, 11, 2, t, Query::Header(6)).expect("plan");
        let reply = reply_for(&plan, 100, Ok(Value::Header(None)));
        let ans = finish_query(plan, reply, 200, 10).expect("absent future header");
        assert_eq!(ans.value, Value::Header(None));
    }

    #[test]
    fn shape_header_and_coin_ranges_are_verified() {
        let t = tip(10, 5);
        let op = OutPoint {
            txid: [6; 32],
            vout: 1,
        };

        let plan = plan_query(1, 12, 3, t, Query::Tip).expect("plan");
        let reply = reply_for(&plan, 10, Ok(Value::Header(None)));
        assert_eq!(finish_query(plan, reply, 20, 10), Err(Fault::Corrupt));

        let plan = plan_query(1, 13, 3, t, Query::Header(10)).expect("plan");
        let reply = reply_for(&plan, 10, Ok(Value::Header(Some([9; 32]))));
        assert_eq!(finish_query(plan, reply, 20, 10), Err(Fault::Corrupt));

        let plan = plan_query(1, 14, 3, t, Query::Header(11)).expect("plan");
        let reply = reply_for(&plan, 10, Ok(Value::Header(Some([9; 32]))));
        assert_eq!(finish_query(plan, reply, 20, 10), Err(Fault::Corrupt));

        let bad_value = Coin {
            sats: MAX_MONEY + 1,
            height: 1,
            coinbase: true,
            script: alloc::vec![0x51],
        };
        let plan = plan_query(1, 15, 3, t, Query::Coin(op)).expect("plan");
        let reply = reply_for(&plan, 10, Ok(Value::Coin(Some(bad_value))));
        assert_eq!(finish_query(plan, reply, 20, 10), Err(Fault::Corrupt));

        let future_coin = Coin {
            sats: 5_000_000_000,
            height: 11,
            coinbase: true,
            script: alloc::vec![0x51],
        };
        let plan = plan_query(1, 16, 3, t, Query::Coin(op)).expect("plan");
        let reply = reply_for(&plan, 10, Ok(Value::Coin(Some(future_coin))));
        assert_eq!(finish_query(plan, reply, 20, 10), Err(Fault::Corrupt));
    }
}
