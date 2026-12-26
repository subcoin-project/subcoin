use crate::{Fault, Tip, append::Direct, lease};
use subcoin_consensus::{Coin, Crypto, Hash, OutPoint, flags::Network};

#[path = "read_value.rs"]
mod read_value;

const MAX_MONEY: u64 = 2_100_000_000_000_000;
const MAX_SCRIPT_LEN: usize = 10_000;
const _: () = {
    assert!(MAX_MONEY == read_value::MAX_MONEY);
    assert!(MAX_SCRIPT_LEN == read_value::MAX_SCRIPT_LEN);
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    Tip,
    Header(Hash),
    ActiveHash(u32),
    Coin(OutPoint),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Tip,
    Header(Option<[u8; 80]>),
    ActiveHash(Hash),
    Coin(Option<Coin>),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub generation: u64,
    pub network: Network,
    pub tip: Tip,
    pub value: Value,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    Before(Fault),
    Pinned {
        tip: Tip,
        generation: u64,
        fault: Fault,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotReply {
    pub boot: u64,
    pub id: u64,
    pub generation: u64,
    pub network: Network,
    pub tip: Tip,
    pub query: Query,
    pub pinned_ms: u64,
    pub result: Result<Value, Fault>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct ReadPlan {
    boot: u64,
    id: u64,
    generation: u64,
    network: Network,
    tip: Tip,
    query: Query,
}

impl ReadPlan {
    pub(super) fn issue(
        authority: &Direct,
        boot: u64,
        id: u64,
        query: Query,
    ) -> Result<Self, Fault> {
        let generation = authority.generation();
        if boot == 0 || id == 0 || generation == 0 {
            return Err(Fault::Corrupt);
        }
        let parent = authority.parent();
        Ok(Self {
            boot,
            id,
            generation,
            network: parent.context(0).network,
            tip: parent.tip(),
            query,
        })
    }
    pub fn boot(&self) -> u64 {
        self.boot
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn network(&self) -> Network {
        self.network
    }
    pub fn tip(&self) -> Tip {
        self.tip
    }
    pub fn query(&self) -> Query {
        self.query
    }

    pub fn finish(
        self,
        crypto: &impl Crypto,
        authority: &Direct,
        reply: SnapshotReply,
        now_ms: u64,
    ) -> Result<Answer, Fault> {
        let elapsed = now_ms.checked_sub(reply.pinned_ms).ok_or(Fault::Corrupt)?;
        if elapsed >= lease::PIN_TTL_MS {
            return Err(Fault::Expired);
        }
        authority.verify_boot(self.boot)?;
        let current_generation = authority.generation();
        let parent = authority.parent();
        match lease::authorize(lease::LeaseCheck {
            boot: self.boot,
            plan_id: self.id,
            pin_generation: self.generation,
            current_generation,
            reply_boot: reply.boot,
            reply_id: reply.id,
            reply_generation: reply.generation,
            lease_start_ms: reply.pinned_ms,
            now_ms,
            query_matches: reply.query == self.query,
            rules_match: reply.network == self.network && parent.context(0).network == self.network,
            tip_matches: reply.tip == self.tip
                && (current_generation != self.generation || parent.tip() == self.tip),
        }) {
            lease::OK => (),
            lease::EXPIRED => return Err(Fault::Expired),
            lease::CONFLICT => return Err(Fault::Conflict),
            lease::UNSUPPORTED => return Err(Fault::Unsupported),
            lease::STALE => return Err(Fault::Stale),
            _ => return Err(Fault::Corrupt),
        }
        if current_generation < self.generation {
            return Err(Fault::Stale);
        }
        let value = reply.result?;
        validate_value(crypto, self.query, self.network, self.tip, &value)?;
        Ok(Answer {
            generation: self.generation,
            network: self.network,
            tip: self.tip,
            value,
        })
    }
}

fn validate_value(
    crypto: &impl Crypto,
    query: Query,
    network: Network,
    tip: Tip,
    value: &Value,
) -> Result<(), Fault> {
    use read_value::{Check, CoinView, ReadQuery, ReadValue, TipView};

    let pinned = TipView {
        height: tip.height,
        hash: tip.hash,
    };
    let q = match query {
        Query::Tip => ReadQuery::Tip,
        Query::ActiveHash(h) => ReadQuery::ActiveHash(h),
        Query::Header(h) => ReadQuery::Header(h),
        Query::Coin(_) => ReadQuery::Coin,
    };
    let v = match value {
        Value::Tip => ReadValue::Tip,
        Value::ActiveHash(h) => ReadValue::ActiveHash(*h),
        Value::Header(raw) => ReadValue::Header(*raw),
        Value::Coin(coin) => ReadValue::Coin(coin.as_ref().map(|c| CoinView {
            sats: c.sats,
            height: c.height,
            script_len: c.script.len(),
        })),
    };
    let check = read_value::inspect(pinned, q, v);
    let digest = match &check {
        Check::Genesis(_) => {
            Some(crypto.sha256d(&crate::lineage::Lineage::genesis_bytes(network)[..80]))
        }
        Check::Header(_, raw) => Some(crypto.sha256d(raw)),
        Check::Accept | Check::Reject => None,
    };
    if read_value::finish(check, digest) {
        Ok(())
    } else {
        Err(Fault::Corrupt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Journal, Kind, Outcome, Request, lineage::Lineage};
    use alloc::vec;
    const MERKLE: Hash = [
        0x3b, 0xa3, 0xed, 0xfd, 0x7a, 0x7b, 0x12, 0xb2, 0x7a, 0xc7, 0x2c, 0x3e, 0x67, 0x76, 0x8f,
        0x61, 0x7f, 0xc8, 0x1b, 0xc3, 0x88, 0x8a, 0x51, 0x32, 0x3a, 0x9f, 0xb8, 0xaa, 0x4b, 0x1e,
        0x5e, 0x4a,
    ];
    const MAIN_HASH: Hash = [
        0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7,
        0x4f, 0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0, 0, 0, 0, 0,
    ];
    const REG_HASH: Hash = [
        0x06, 0x22, 0x6e, 0x46, 0x11, 0x1a, 0x0b, 0x59, 0xca, 0xaf, 0x12, 0x60, 0x43, 0xeb, 0x5b,
        0xbf, 0x28, 0xc3, 0x4f, 0x3a, 0x5e, 0x33, 0x2a, 0x1f, 0xc7, 0xb2, 0xb7, 0x3c, 0xf1, 0x88,
        0x91, 0x0f,
    ];
    const PK: [u8; 65] = [
        0x04, 0x67, 0x8a, 0xfd, 0xb0, 0xfe, 0x55, 0x48, 0x27, 0x19, 0x67, 0xf1, 0xa6, 0x71, 0x30,
        0xb7, 0x10, 0x5c, 0xd6, 0xa8, 0x28, 0xe0, 0x39, 0x09, 0xa6, 0x79, 0x62, 0xe0, 0xea, 0x1f,
        0x61, 0xde, 0xb6, 0x49, 0xf6, 0xbc, 0x3f, 0x4c, 0xef, 0x38, 0xc4, 0xf3, 0x55, 0x04, 0xe5,
        0x1e, 0xc1, 0x12, 0xde, 0x5c, 0x38, 0x4d, 0xf7, 0xba, 0x0b, 0x8d, 0x57, 0x8a, 0x4c, 0x70,
        0x2b, 0x6b, 0xf1, 0x1d, 0x5f,
    ];
    fn genesis_bytes(net: Network) -> [u8; 285] {
        let tail: &[u8] = if net == Network::Mainnet {
            &[
                0x29, 0xab, 0x5f, 0x49, 0xff, 0xff, 0, 0x1d, 0x1d, 0xac, 0x2b, 0x7c,
            ]
        } else {
            &[0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 2, 0, 0, 0]
        };
        let (mut out, mut at) = ([0u8; 285], 0);
        for p in [
            &[1, 0, 0, 0][..],
            &[0; 32],
            &MERKLE,
            tail,
            &[1, 1, 0, 0, 0, 1],
            &[0; 32],
            &[
                0xff, 0xff, 0xff, 0xff, 0x4d, 4, 0xff, 0xff, 0, 0x1d, 1, 4, 0x45,
            ],
            b"The Times 03/Jan/2009 Chancellor on brink of second bailout for banks",
            &[
                0xff, 0xff, 0xff, 0xff, 1, 0, 0xf2, 5, 0x2a, 1, 0, 0, 0, 0x43, 0x41,
            ],
            &PK,
            &[0xac, 0, 0, 0, 0],
        ] {
            out[at..at + p.len()].copy_from_slice(p);
            at += p.len();
        }
        out
    }
    struct Stub;
    impl Crypto for Stub {
        fn sha256d(&self, m: &[u8]) -> Hash {
            let (rg, mg) = (
                genesis_bytes(Network::Regtest),
                genesis_bytes(Network::Mainnet),
            );
            if m == &rg[..80] {
                return REG_HASH;
            }
            if m == &mg[..80] {
                return MAIN_HASH;
            }
            if m == &rg[81..] {
                return MERKLE;
            }
            let (mut out, mut s) = ([0u8; 32], 0xcbf2_9ce4_8422_2325u64);
            for &b in m {
                s = (s ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            out[..8].copy_from_slice(&s.to_le_bytes());
            out
        }
    }
    fn fixture() -> (Direct, Direct, Direct, [u8; 80], [u8; 80]) {
        let rg = genesis_bytes(Network::Regtest);
        let l0 = Lineage::genesis(&Stub, Network::Regtest, &rg).unwrap();
        let lm =
            Lineage::genesis(&Stub, Network::Mainnet, &genesis_bytes(Network::Mainnet)).unwrap();
        let mut h1 = [0u8; 80];
        h1[0..4].copy_from_slice(&4i32.to_le_bytes());
        h1[4..36].copy_from_slice(&l0.tip().hash);
        h1[68..72].copy_from_slice(&1_296_688_612u32.to_le_bytes());
        h1[72..76].copy_from_slice(&0x207f_ffffu32.to_le_bytes());
        let l1 = l0.advance(&Stub, &h1, 1_296_688_612).unwrap();
        let (mut j, req) = (
            Journal::default(),
            Request {
                sequence: 1,
                digest: [1; 32],
                generation: 1,
                base: l0.tip(),
                kind: Kind::Apply,
            },
        );
        j.reserve(req).unwrap();
        j.record(Outcome {
            request: req,
            kind: Kind::Apply,
            generation: 2,
            tip: l1.tip(),
        })
        .unwrap();
        (
            Direct::open(7, 1, l0, Journal::default()).unwrap(),
            Direct::open(7, 2, l1, j).unwrap(),
            Direct::open(7, 1, lm, Journal::default()).unwrap(),
            rg[..80].try_into().unwrap(),
            h1,
        )
    }
    fn mk_reply(p: &ReadPlan, pinned_ms: u64, result: Result<Value, Fault>) -> SnapshotReply {
        SnapshotReply {
            boot: p.boot(),
            id: p.id(),
            generation: p.generation(),
            network: p.network(),
            tip: p.tip(),
            query: p.query(),
            pinned_ms,
            result,
        }
    }
    fn run(
        d: &Direct,
        cur: &Direct,
        q: Query,
        res: Result<Value, Fault>,
        now: u64,
    ) -> Result<Answer, Fault> {
        let p = ReadPlan::issue(d, 7, 1, q).unwrap();
        let r = mk_reply(&p, 1_000, res);
        p.finish(&Stub, cur, r, now)
    }
    #[test]
    fn active_hash_binds_height_tip_and_genesis() {
        let (_, d, _, _, _) = fixture();
        let tip = d.parent().tip();
        for (height, hash, ok) in [
            (1, tip.hash, true),
            (0, REG_HASH, true),
            (0, MAIN_HASH, false),
            (1, REG_HASH, false),
            (2, tip.hash, false),
        ] {
            let result = run(
                &d,
                &d,
                Query::ActiveHash(height),
                Ok(Value::ActiveHash(hash)),
                1_001,
            );
            assert_eq!(
                result.map(|a| a.value),
                if ok {
                    Ok(Value::ActiveHash(hash))
                } else {
                    Err(Fault::Corrupt)
                }
            );
        }
        let p = ReadPlan::issue(&d, 7, 1, Query::ActiveHash(0)).unwrap();
        let mut r = mk_reply(&p, 1_000, Ok(Value::ActiveHash(REG_HASH)));
        r.query = Query::ActiveHash(1);
        assert!(p.finish(&Stub, &d, r, 1_001).is_err());
    }

    #[test]
    fn native_readplan_lease_identity_and_bounds() {
        let (d0, d1, dm, h0, h1) = fixture();
        let (t0, t1, op) = (
            d0.parent().tip(),
            d1.parent().tip(),
            OutPoint {
                txid: [9; 32],
                vout: 0,
            },
        );
        assert_eq!(
            (
                ReadPlan::issue(&d0, 0, 1, Query::Tip),
                ReadPlan::issue(&d0, 7, 0, Query::Tip)
            ),
            (Err(Fault::Corrupt), Err(Fault::Corrupt))
        );
        let p = ReadPlan::issue(&d0, 7, 1, Query::Tip).unwrap();
        assert_eq!(
            (
                p.boot(),
                p.id(),
                p.generation(),
                p.network(),
                p.tip(),
                p.query()
            ),
            (7, 1, 1, Network::Regtest, t0, Query::Tip)
        );
        let r = mk_reply(&p, 1_000, Ok(Value::Tip));
        assert_eq!(
            p.finish(&Stub, &d1, r, 5_999),
            Ok(Answer {
                generation: 1,
                network: Network::Regtest,
                tip: t0,
                value: Value::Tip
            })
        );
        assert_eq!(
            run(&dm, &dm, Query::Tip, Ok(Value::Tip), 1_010)
                .unwrap()
                .network,
            Network::Mainnet
        );
        assert_eq!(
            run(&d0, &d0, Query::Tip, Ok(Value::Tip), 999),
            Err(Fault::Corrupt)
        );
        let p = ReadPlan::issue(&d0, 7, 2, Query::Tip).unwrap();
        let mut exp = mk_reply(&p, 1_000, Ok(Value::Tip));
        exp.generation = 9;
        exp.id = 99;
        assert_eq!(p.finish(&Stub, &d0, exp, 6_000), Err(Fault::Expired));
        for f in [
            (|r: &mut SnapshotReply, _, _| r.boot = 8) as fn(&mut SnapshotReply, Tip, OutPoint),
            |r, _, _| r.id = 9,
            |r, _, _| r.generation = 2,
            |r, _, _| r.network = Network::Mainnet,
            |r, t, _| r.tip = t,
            |r, _, o| r.query = Query::Coin(o),
        ] {
            let p = ReadPlan::issue(&d0, 7, 4, Query::Tip).unwrap();
            let mut r = mk_reply(&p, 10, Ok(Value::Tip));
            f(&mut r, t1, op);
            assert!(p.finish(&Stub, &d0, r, 20).is_err());
        }
        assert!(run(&d1, &d0, Query::Tip, Ok(Value::Tip), 1_010).is_err());
        assert_eq!(
            run(&dm, &d0, Query::Tip, Ok(Value::Tip), 1_010),
            Err(Fault::Unsupported)
        );
        assert_eq!(
            (
                run(&d1, &d1, Query::Coin(op), Err(Fault::Unavailable), 1_010),
                run(&d1, &d1, Query::Coin(op), Err(Fault::Busy), 1_010)
            ),
            (Err(Fault::Unavailable), Err(Fault::Busy))
        );
        assert_eq!(
            run(&d1, &d1, Query::Coin(op), Ok(Value::Coin(None)), 1_010)
                .unwrap()
                .value,
            Value::Coin(None)
        );
        assert_eq!(
            run(&d0, &d0, Query::Tip, Ok(Value::Header(None)), 1_010),
            Err(Fault::Corrupt)
        );
        assert_eq!(
            run(
                &d0,
                &d0,
                Query::Header(t0.hash),
                Ok(Value::Header(None)),
                1_010
            ),
            Err(Fault::Corrupt)
        );
        assert_eq!(
            run(
                &d0,
                &d0,
                Query::Header(t1.hash),
                Ok(Value::Header(None)),
                1_010
            )
            .unwrap()
            .value,
            Value::Header(None)
        );
        assert_eq!(
            run(
                &d0,
                &d0,
                Query::Header(t1.hash),
                Ok(Value::Header(Some(h1))),
                1_010
            ),
            Err(Fault::Corrupt)
        );
        assert_eq!(
            run(
                &d1,
                &d1,
                Query::Header(t0.hash),
                Ok(Value::Header(Some(h0))),
                1_010
            )
            .unwrap()
            .value,
            Value::Header(Some(h0))
        );
        let mut bad_h = h1;
        bad_h[0] ^= 1;
        assert_eq!(
            run(
                &d1,
                &d1,
                Query::Header(t1.hash),
                Ok(Value::Header(Some(bad_h))),
                1_010
            ),
            Err(Fault::Corrupt)
        );
        let ok = Coin {
            sats: MAX_MONEY,
            height: 1,
            coinbase: true,
            script: vec![0; MAX_SCRIPT_LEN],
        };
        assert_eq!(
            run(
                &d1,
                &d1,
                Query::Coin(op),
                Ok(Value::Coin(Some(ok.clone()))),
                1_010
            )
            .unwrap()
            .value,
            Value::Coin(Some(ok.clone()))
        );
        assert_eq!(
            run(
                &d0,
                &d0,
                Query::Coin(op),
                Ok(Value::Coin(Some(ok.clone()))),
                1_010
            ),
            Err(Fault::Corrupt)
        );
        for c in [
            Coin {
                sats: MAX_MONEY + 1,
                ..ok.clone()
            },
            Coin {
                height: 0,
                ..ok.clone()
            },
            Coin {
                height: 2,
                ..ok.clone()
            },
            Coin {
                script: vec![0x51; MAX_SCRIPT_LEN + 1],
                ..ok
            },
        ] {
            assert_eq!(
                run(&d1, &d1, Query::Coin(op), Ok(Value::Coin(Some(c))), 1_010),
                Err(Fault::Corrupt)
            );
        }
    }

    #[test]
    fn hashes_only_the_requested_header_after_structural_checks() {
        use core::cell::Cell;

        struct Once<'a>(Cell<Option<&'a [u8]>>, Hash);
        impl Crypto for Once<'_> {
            fn sha256d(&self, bytes: &[u8]) -> Hash {
                assert_eq!(self.0.take(), Some(bytes));
                self.1
            }
        }

        let (d0, d1, _, h0, h1) = fixture();
        let (g, t) = (d0.parent().tip(), d1.parent().tip());
        let check = |net, tip, q, value, bytes: Option<&[u8]>, hash| {
            let oracle = Once(Cell::new(bytes), hash);
            let result = validate_value(&oracle, q, net, tip, &value);
            assert_eq!(oracle.0.take(), None);
            result
        };
        let (reg, main) = (Network::Regtest, Network::Mainnet);
        let genesis = Query::ActiveHash(0);
        let active = Value::ActiveHash;
        let tip = Query::Header(t.hash);
        let header = |h| Value::Header(Some(h));
        let invalid = Err(Fault::Corrupt);
        let main_genesis = genesis_bytes(main);
        let main_header = Some(&main_genesis[..80]);
        assert_eq!(
            check(main, t, genesis, active(MAIN_HASH), main_header, MAIN_HASH),
            Ok(())
        );
        assert_eq!(
            check(reg, g, genesis, active(g.hash), Some(&h0), MAIN_HASH),
            invalid
        );
        assert_eq!(check(reg, t, tip, header(h1), Some(&h1), t.hash), Ok(()));
        assert_eq!(check(reg, t, tip, header(h1), Some(&h1), g.hash), invalid);
        assert_eq!(
            check(reg, g, genesis, active(t.hash), None, t.hash),
            invalid
        );
        assert_eq!(check(reg, t, tip, header(h0), None, t.hash), invalid);
        assert_eq!(check(reg, g, Query::Tip, header(h0), None, g.hash), invalid);
        assert_eq!(
            check(reg, t, Query::ActiveHash(1), active(t.hash), None, t.hash),
            Ok(())
        );
    }
}
