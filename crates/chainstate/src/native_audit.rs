//! Pure `no_std` streaming journal-to-admission auditor for restored native direct and fork admissions.

use subcoin_consensus::Crypto;
use subcoin_consensus::flags::Network;

use crate::append::{Append, Branch};
use crate::preference::preferred;
use crate::work::greater as work_gt;
use crate::{Fault, Journal, Kind, Tip};

const MIN_RAW_LEN: usize = 81;
const MAX_RAW_LEN: usize = 4_000_000;

/// Streaming auditor binding admitted blocks in admission order to active state and retained journal history.
#[derive(Debug)]
pub struct Admissions {
    genesis: Tip,
    active: Tip,
    generation: u64,
    target_generation: u64,
    target_tip: Tip,
    network: Option<Network>,
    journal: Journal,
    cursor: usize,
    poisoned: bool,
}

impl Admissions {
    pub fn begin(genesis: Tip, generation: u64, tip: Tip, journal: Journal) -> Result<Self, Fault> {
        if genesis.height != 0 {
            return Err(Fault::Corrupt);
        }
        journal.check(generation, tip)?;
        if generation == 1 {
            if tip != genesis {
                return Err(Fault::Corrupt);
            }
        } else if tip.height == 0 || !work_gt(tip.work, genesis.work) {
            return Err(Fault::Corrupt);
        }

        for &o in &journal.outcomes {
            check_native_kind(o.request)?;
            if matches!(o.kind, Kind::Cancel | Kind::Stage | Kind::Prune)
                && (o.request.generation != o.generation || o.request.base != o.tip)
            {
                return Err(Fault::Corrupt);
            }
            if o.kind == Kind::Apply && !work_gt(o.tip.work, o.request.base.work) {
                return Err(Fault::Corrupt);
            }
            if o.request.generation == 1 && o.request.base != genesis {
                return Err(Fault::Corrupt);
            }
        }

        if let Some(r) = journal.pending {
            check_native_kind(r)?;
            if r.generation != generation || r.base != tip {
                return Err(Fault::Corrupt);
            }
        }

        let mut audit = Self {
            genesis,
            active: genesis,
            generation: 1,
            target_generation: generation,
            target_tip: tip,
            network: None,
            journal,
            cursor: 0,
            poisoned: false,
        };
        audit.consume_nonpublishing()?;
        Ok(audit)
    }

    pub fn accept(
        &mut self,
        block: &crate::append::Append,
        crypto: &impl Crypto,
    ) -> Result<(), Fault> {
        if self.poisoned {
            return Err(Fault::Corrupt);
        }
        let res = self.step(block, crypto);
        if res.is_err() {
            self.poisoned = true;
        }
        res
    }

    pub fn finish(self) -> Result<Journal, Fault> {
        if self.poisoned
            || self.generation != self.target_generation
            || self.active != self.target_tip
            || self.cursor != self.journal.outcomes.len()
        {
            return Err(Fault::Corrupt);
        }
        Ok(self.journal)
    }

    fn step(&mut self, block: &Append, crypto: &impl Crypto) -> Result<(), Fault> {
        // Cold replay reconstructs the path from admissions. A live seal cannot survive a restart.
        if block.staged.is_some() || self.generation >= self.target_generation {
            return Err(Fault::Corrupt);
        }
        if let Some(net) = self.network
            && net != block.network
        {
            return Err(Fault::Corrupt);
        }

        let parent = match block.branch.as_ref() {
            None => self.active,
            Some(branch) => self.verify_branch(branch, block.tip)?,
        };

        let expected_height = parent.height.checked_add(1).ok_or(Fault::Overflow)?;
        if block.tip.height != expected_height
            || block.tip.hash == parent.hash
            || block.tip.hash == self.active.hash
            || block.tip.hash == self.genesis.hash
            || !work_gt(block.tip.work, parent.work)
        {
            return Err(Fault::Corrupt);
        }

        if !(MIN_RAW_LEN..=MAX_RAW_LEN).contains(&block.raw.len()) {
            return Err(Fault::Corrupt);
        }
        let header = block.raw.first_chunk::<80>().ok_or(Fault::Corrupt)?;
        if header[4..36] != parent.hash || crypto.sha256d(header) != block.tip.hash {
            return Err(Fault::Corrupt);
        }

        let beats_active = preferred(
            block.tip.work,
            block.tip.hash,
            self.active.work,
            self.active.hash,
            self.active.hash,
        );
        let (expected_kind, next_active) = if beats_active {
            (Kind::Apply, block.tip)
        } else {
            (Kind::Catalog, self.active)
        };
        let next_gen = self.generation.checked_add(1).ok_or(Fault::Overflow)?;

        if let Some(&o) = self.journal.outcomes.get(self.cursor) {
            if o.request.generation < self.generation {
                return Err(Fault::Corrupt);
            }
            if o.request.generation == self.generation {
                if o.kind != expected_kind
                    || o.request.kind != expected_kind
                    || o.generation != next_gen
                    || o.request.base != self.active
                    || o.tip != next_active
                {
                    return Err(Fault::Corrupt);
                }
                let input_digest = crypto.sha256d(&block.raw);
                let digest = crate::append::commitment(
                    crypto,
                    block,
                    o.request.sequence,
                    o.request.generation,
                    o.request.base,
                    input_digest,
                )?;
                if digest != o.request.digest {
                    return Err(Fault::Corrupt);
                }
                self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }

        self.network = Some(block.network);
        self.active = next_active;
        self.generation = next_gen;
        self.consume_nonpublishing()
    }

    fn verify_branch(&self, branch: &Branch, child: Tip) -> Result<Tip, Fault> {
        let Some(&first_disc) = branch.disconnect.first() else {
            return Err(Fault::Corrupt);
        };
        if first_disc != self.active {
            return Err(Fault::Corrupt);
        }
        let mut cur = first_disc;
        for &next in &branch.disconnect[1..] {
            if next.height.checked_add(1) != Some(cur.height)
                || next.hash == cur.hash
                || !work_gt(cur.work, next.work)
            {
                return Err(Fault::Corrupt);
            }
            cur = next;
        }
        if branch.fork.height.checked_add(1) != Some(cur.height)
            || branch.fork.hash == cur.hash
            || !work_gt(cur.work, branch.fork.work)
        {
            return Err(Fault::Corrupt);
        }
        if branch.fork.height == 0 {
            if branch.fork != self.genesis {
                return Err(Fault::Corrupt);
            }
        } else if branch.fork.hash == self.genesis.hash
            || !work_gt(branch.fork.work, self.genesis.work)
        {
            return Err(Fault::Corrupt);
        }

        let active_fork_child = cur;
        let mut parent = branch.fork;
        for &(tip, _mtp) in &branch.connect {
            let expected_height = parent.height.checked_add(1).ok_or(Fault::Overflow)?;
            if tip.height != expected_height
                || tip.hash == parent.hash
                || tip.hash == self.active.hash
                || tip.hash == self.genesis.hash
                || !work_gt(tip.work, parent.work)
            {
                return Err(Fault::Corrupt);
            }
            parent = tip;
        }
        let side_fork_child_hash = branch
            .connect
            .first()
            .map_or(child.hash, |(tip, _)| tip.hash);
        if side_fork_child_hash == active_fork_child.hash {
            return Err(Fault::Corrupt);
        }
        if work_gt(parent.work, self.active.work) {
            return Err(Fault::Corrupt);
        }
        Ok(parent)
    }

    fn consume_nonpublishing(&mut self) -> Result<(), Fault> {
        while let Some(&o) = self.journal.outcomes.get(self.cursor) {
            if !matches!(o.kind, Kind::Cancel | Kind::Stage | Kind::Prune)
                || o.generation != self.generation
            {
                break;
            }
            if o.tip != self.active
                || o.request.generation != self.generation
                || o.request.base != self.active
            {
                return Err(Fault::Corrupt);
            }
            self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok(())
    }
}

/// Audit a direct replay that only advances its prune floor, never rehydrates it.
/// The caller separately checks journal order and every historical tip.
pub fn check_pruning(
    crypto: &impl Crypto,
    network: Network,
    journal: &Journal,
    mut floor: u32,
) -> Result<(), Fault> {
    let matches = |r: crate::Request, before: u32, after: Option<u32>| -> Result<bool, Fault> {
        let Ok(Some(w)) = crate::prune::plan(r.base.height, before, 0, true) else {
            return Ok(false);
        };
        if after.is_some_and(|end| end != w.last) {
            return Ok(false);
        }
        let digest = crate::append::prune_commitment(
            crypto,
            network,
            r.sequence,
            r.generation,
            r.base,
            before,
            w,
        )?;
        Ok(digest == r.digest)
    };
    if let Some(r) = journal.pending
        && r.kind == Kind::Prune
        && !matches(r, floor, None)?
    {
        return Err(Fault::Corrupt);
    }
    for o in journal.outcomes.iter().rev() {
        let r = o.request;
        if r.kind != Kind::Prune {
            continue;
        }
        if o.kind == Kind::Cancel {
            if !matches(r, floor, None)? {
                return Err(Fault::Corrupt);
            }
            continue;
        }
        if o.kind != Kind::Prune {
            return Err(Fault::Corrupt);
        }
        // At most one batch could have been removed. The digest selects its exact start.
        let mut previous = None;
        for start in floor.saturating_sub(crate::prune::MAX_BATCH)..floor {
            if matches(r, start, Some(floor))? && previous.replace(start).is_some() {
                return Err(Fault::Corrupt);
            }
        }
        floor = previous.ok_or(Fault::Corrupt)?;
    }
    // A retired request could publish one block or prune one batch, never both.
    if let Some(r) = journal
        .outcomes
        .front()
        .map(|o| o.request)
        .or(journal.pending)
    {
        if !crate::prune_history::retired_prefix_feasible(
            journal.retired,
            r.base.height,
            r.generation,
            floor,
        ) {
            return Err(Fault::Corrupt);
        }
    } else if floor != 0 {
        return Err(Fault::Corrupt);
    }
    Ok(())
}

fn check_native_kind(r: crate::Request) -> Result<(), Fault> {
    match r.kind {
        Kind::Prune if r.base.height > 288 => Ok(()),
        Kind::Apply | Kind::Catalog | Kind::Stage => Ok(()),
        Kind::Prune => Err(Fault::Unsupported),
        Kind::Cancel => Err(Fault::Corrupt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use subcoin_consensus::{Change, Coin, Hash, OutPoint};

    use crate::{Outcome, Request, staging::Seal};

    struct TestCrypto;
    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            let mut s = [0x9e37_79b9_7f4a_7c15u64; 4];
            for (i, &b) in msg.iter().enumerate() {
                let k = i & 3;
                s[k] = s[k].rotate_left(13).wrapping_mul(0xbf58_476d_1ce4_e5b9)
                    ^ u64::from(b)
                    ^ (i as u64);
                s[(k + 1) & 3] ^= s[k].rotate_right(7);
            }
            let mut out = [0u8; 32];
            for (i, v) in s.into_iter().enumerate() {
                out[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            }
            out
        }
    }

    #[test]
    fn direct_prune_digests_bind_floor_including_cancel_and_pending() {
        let net = Network::Mainnet;
        let tip = Tip {
            height: 307,
            ..genesis()
        };
        let req = |sequence, before| {
            let window = crate::prune::plan(tip.height, before, 0, true)
                .unwrap()
                .unwrap();
            let digest = crate::append::prune_commitment(
                &TestCrypto,
                net,
                sequence,
                308,
                tip,
                before,
                window,
            )
            .unwrap();
            Request {
                kind: Kind::Prune,
                sequence,
                digest,
                generation: 308,
                base: tip,
            }
        };
        let mut journal = Journal {
            retired: 307,
            ..Journal::default()
        };
        for (i, (kind, start)) in [(Kind::Prune, 0), (Kind::Cancel, 16), (Kind::Prune, 16)]
            .into_iter()
            .enumerate()
        {
            let request = req(i as u64 + 308, start);
            journal.outcomes.push_back(Outcome {
                request,
                kind,
                generation: 308,
                tip,
            });
        }
        journal.sequence = 310;
        let check = |q: &Journal, floor| super::check_pruning(&TestCrypto, net, q, floor);
        check(&journal, 19).unwrap();
        assert_eq!(check(&journal, 18), Err(Fault::Corrupt));
        for i in 0..3 {
            let mut bad = journal.clone();
            bad.outcomes[i].request.digest[0] ^= 1;
            assert_eq!(check(&bad, 19), Err(Fault::Corrupt));
        }
        journal.pending = Some(journal.outcomes.pop_back().unwrap().request);
        check(&journal, 16).unwrap();
        journal.pending.as_mut().unwrap().digest[31] ^= 1;
        assert_eq!(check(&journal, 16), Err(Fault::Corrupt));
        journal.pending = Some(req(310, 16));
        journal.outcomes.pop_front();
        assert_eq!(check(&journal, 16), Err(Fault::Corrupt));
        journal.retired = 308;
        check(&journal, 16).unwrap();
    }

    fn genesis() -> Tip {
        Tip {
            hash: [0x11; 32],
            height: 0,
            work: [2, 0, 0, 0],
        }
    }

    fn make_block(
        network: Network,
        parent: Tip,
        work: [u64; 4],
        nonce: u32,
        mtp: u32,
        branch: Option<Branch>,
    ) -> Append {
        let mut raw = vec![0u8; 96];
        raw[4..36].copy_from_slice(&parent.hash);
        raw[76..80].copy_from_slice(&nonce.to_le_bytes());
        raw[80] = 1;
        raw[81] = nonce as u8;
        let hash = TestCrypto.sha256d(&raw[..80]);
        Append {
            staged: None,
            network,
            tip: Tip {
                hash,
                height: parent.height + 1,
                work,
            },
            raw,
            changes: vec![Change {
                key: OutPoint {
                    txid: hash,
                    vout: 0,
                },
                before: None,
                after: Some(Coin {
                    sats: 50,
                    height: parent.height + 1,
                    coinbase: true,
                    script: vec![0x51],
                }),
            }],
            overwrite: false,
            mtp,
            lineage_ctx: [0; crate::lineage::CONTEXT_BYTES],
            branch,
        }
    }

    fn record_admission(
        j: &mut Journal,
        generation: u64,
        base: Tip,
        block: &Append,
        kind: Kind,
    ) -> (u64, Tip) {
        let seq = j.sequence + 1;
        let digest = crate::append::commitment(
            &TestCrypto,
            block,
            seq,
            generation,
            base,
            TestCrypto.sha256d(&block.raw),
        )
        .unwrap();
        let request = Request {
            sequence: seq,
            digest,
            generation,
            base,
            kind,
        };
        j.reserve(request).unwrap();
        let next_gen = generation + 1;
        let next_tip = if kind == Kind::Apply { block.tip } else { base };
        j.record(Outcome {
            request,
            kind,
            generation: next_gen,
            tip: next_tip,
        })
        .unwrap();
        (next_gen, next_tip)
    }

    fn record_cancel(j: &mut Journal, generation: u64, base: Tip, req_kind: Kind) {
        let seq = j.sequence + 1;
        let request = Request {
            sequence: seq,
            digest: [seq as u8; 32],
            generation,
            base,
            kind: req_kind,
        };
        j.reserve(request).unwrap();
        j.record(Outcome {
            request,
            kind: Kind::Cancel,
            generation,
            tip: base,
        })
        .unwrap();
    }

    #[test]
    fn direct_fork_catalog_tie_apply_cancels_and_pending() {
        let g = genesis();
        let a1 = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        // Equal-work fork keeps incumbent a1 -> Catalog.
        let b1 = make_block(
            Network::Regtest,
            g,
            [4, 0, 0, 0],
            2,
            11,
            Some(Branch {
                fork: g,
                disconnect: vec![a1.tip],
                connect: Vec::new(),
            }),
        );
        // Lower-work fork -> Catalog.
        let c1 = make_block(
            Network::Regtest,
            g,
            [3, 0, 0, 0],
            3,
            12,
            Some(Branch {
                fork: g,
                disconnect: vec![a1.tip],
                connect: Vec::new(),
            }),
        );
        // Side child b2 beats incumbent a1 -> Apply reorg.
        let b2 = make_block(
            Network::Regtest,
            b1.tip,
            [6, 0, 0, 0],
            4,
            13,
            Some(Branch {
                fork: g,
                disconnect: vec![a1.tip],
                connect: vec![(b1.tip, b1.mtp)],
            }),
        );
        // Direct extension of new active b2 -> Apply.
        let b3 = make_block(Network::Regtest, b2.tip, [8, 0, 0, 0], 5, 14, None);

        let mut j = Journal::default();
        let (mut generation, mut active) = (1u64, g);
        record_cancel(&mut j, generation, active, Kind::Apply);
        (generation, active) = record_admission(&mut j, generation, active, &a1, Kind::Apply);
        record_cancel(&mut j, generation, active, Kind::Catalog);
        (generation, active) = record_admission(&mut j, generation, active, &b1, Kind::Catalog);
        (generation, active) = record_admission(&mut j, generation, active, &c1, Kind::Catalog);
        (generation, active) = record_admission(&mut j, generation, active, &b2, Kind::Apply);
        (generation, active) = record_admission(&mut j, generation, active, &b3, Kind::Apply);
        record_cancel(&mut j, generation, active, Kind::Apply);
        j.reserve(Request {
            sequence: j.sequence + 1,
            digest: [0xaa; 32],
            generation,
            base: active,
            kind: Kind::Catalog,
        })
        .unwrap();

        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        for blk in [&a1, &b1, &c1, &b2, &b3] {
            audit.accept(blk, &TestCrypto).unwrap();
        }
        assert_eq!(audit.finish().unwrap(), j);
    }

    #[test]
    fn retired_prefix_midway_cancels_and_all_cancel_window() {
        let g = genesis();
        let a1 = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        let a2 = make_block(Network::Regtest, a1.tip, [6, 0, 0, 0], 2, 20, None);
        let a3 = make_block(Network::Regtest, a2.tip, [8, 0, 0, 0], 3, 30, None);

        // Retired admissions followed by a retained window starting midway at cancels before final apply.
        let mut j = Journal::default();
        let (mut generation, mut active) = (1u64, g);
        (generation, active) = record_admission(&mut j, generation, active, &a1, Kind::Apply);
        (generation, active) = record_admission(&mut j, generation, active, &a2, Kind::Apply);
        for _ in 0..4096 {
            record_cancel(&mut j, generation, active, Kind::Apply);
        }
        (generation, active) = record_admission(&mut j, generation, active, &a3, Kind::Apply);
        assert!(j.retired > 0);
        assert_eq!(j.outcomes.front().unwrap().kind, Kind::Cancel);

        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        for blk in [&a1, &a2, &a3] {
            audit.accept(blk, &TestCrypto).unwrap();
        }
        assert_eq!(audit.finish().unwrap(), j);

        // Tampering the historical base at the start of the retained cancel window fails at a2.
        let mut bad_a2 = make_block(Network::Regtest, a1.tip, [6, 0, 0, 0], 99, 20, None);
        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&bad_a2, &TestCrypto), Err(Fault::Corrupt));
        assert_eq!(audit.finish(), Err(Fault::Corrupt));

        // All 4096 retained outcomes are cancels at final generation.
        let mut jc = Journal::default();
        let (mut generation, mut active) = (1u64, g);
        (generation, active) = record_admission(&mut jc, generation, active, &a1, Kind::Apply);
        (generation, active) = record_admission(&mut jc, generation, active, &a2, Kind::Apply);
        for _ in 0..4096 {
            record_cancel(&mut jc, generation, active, Kind::Apply);
        }
        assert_eq!(jc.retired, 2);
        let mut audit = Admissions::begin(g, generation, active, jc.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        audit.accept(&a2, &TestCrypto).unwrap();
        assert_eq!(audit.finish().unwrap(), jc);

        // Wrong retired block fails when hitting the final cancel window.
        bad_a2.tip.work = [6, 0, 0, 0];
        let mut audit = Admissions::begin(g, generation, active, jc).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&bad_a2, &TestCrypto), Err(Fault::Corrupt));
    }

    #[test]
    fn rejects_tie_apply_wrong_kind_and_digest_tampering() {
        let g = genesis();
        let a1 = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        let b1 = make_block(
            Network::Regtest,
            g,
            [4, 0, 0, 0],
            2,
            11,
            Some(Branch {
                fork: g,
                disconnect: vec![a1.tip],
                connect: Vec::new(),
            }),
        );

        // Equal-work Apply in journal is rejected in begin (strict greater work required).
        let mut j_tie = Journal::default();
        let (generation, active) = record_admission(&mut j_tie, 1, g, &a1, Kind::Apply);
        let (generation, active) =
            record_admission(&mut j_tie, generation, active, &b1, Kind::Apply);
        assert_eq!(
            Admissions::begin(g, generation, active, j_tie).unwrap_err(),
            Fault::Corrupt
        );

        // Greater-work fork marked as Catalog in journal is rejected on accept.
        let b1_heavy = make_block(
            Network::Regtest,
            g,
            [5, 0, 0, 0],
            2,
            11,
            Some(Branch {
                fork: g,
                disconnect: vec![a1.tip],
                connect: Vec::new(),
            }),
        );
        let mut j_cat = Journal::default();
        let (generation, active) = record_admission(&mut j_cat, 1, g, &a1, Kind::Apply);
        let (generation, active) =
            record_admission(&mut j_cat, generation, active, &b1_heavy, Kind::Catalog);
        let mut audit = Admissions::begin(g, generation, active, j_cat).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&b1_heavy, &TestCrypto), Err(Fault::Corrupt));
        assert_eq!(audit.finish(), Err(Fault::Corrupt));

        // Body byte, MTP, or changes tampering fails commitment check and poisons auditor.
        let mut j = Journal::default();
        let (generation, active) = record_admission(&mut j, 1, g, &a1, Kind::Apply);
        let mut tampered_body = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        tampered_body.raw[81] ^= 1;
        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        assert_eq!(
            audit.accept(&tampered_body, &TestCrypto),
            Err(Fault::Corrupt)
        );
        assert_eq!(audit.accept(&a1, &TestCrypto), Err(Fault::Corrupt));
        assert_eq!(audit.finish(), Err(Fault::Corrupt));

        let mut tampered_changes = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        tampered_changes.changes.clear();
        let mut audit = Admissions::begin(g, generation, active, j).unwrap();
        assert_eq!(
            audit.accept(&tampered_changes, &TestCrypto),
            Err(Fault::Corrupt)
        );
    }

    #[test]
    fn rejects_invalid_branches_headers_and_journal_rules() {
        let g = genesis();
        let a1 = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        let a2 = make_block(Network::Regtest, a1.tip, [6, 0, 0, 0], 2, 20, None);

        {
            let kind = Kind::Prune;
            let mut jp = Journal::default();
            jp.reserve(Request {
                sequence: 1,
                digest: [1; 32],
                generation: 1,
                base: g,
                kind,
            })
            .unwrap();
            assert_eq!(
                Admissions::begin(g, 1, g, jp.clone()).unwrap_err(),
                Fault::Unsupported
            );
            let req = jp.pending.unwrap();
            jp.record(Outcome {
                request: req,
                kind,
                generation: 1,
                tip: g,
            })
            .unwrap();
            assert_eq!(
                Admissions::begin(g, 1, g, jp).unwrap_err(),
                Fault::Unsupported
            );
        }

        // Stale Cancel and stale pending are rejected under native current-base rule.
        let mut j = Journal::default();
        let (generation, active) = record_admission(&mut j, 1, g, &a1, Kind::Apply);
        let stale_req = Request {
            sequence: 2,
            digest: [2; 32],
            generation: 1,
            base: g,
            kind: Kind::Apply,
        };
        let mut j_stale_pending = j.clone();
        j_stale_pending.sequence = 2;
        j_stale_pending.pending = Some(stale_req);
        assert_eq!(
            Admissions::begin(g, generation, active, j_stale_pending).unwrap_err(),
            Fault::Corrupt
        );
        let mut j_stale_cancel = j.clone();
        j_stale_cancel.sequence = 2;
        j_stale_cancel.pending = Some(stale_req);
        j_stale_cancel
            .record(Outcome {
                request: stale_req,
                kind: Kind::Cancel,
                generation,
                tip: active,
            })
            .unwrap();
        assert_eq!(
            Admissions::begin(g, generation, active, j_stale_cancel).unwrap_err(),
            Fault::Corrupt
        );

        // Empty disconnect, non-diverging fork, wrong parent in header, and extra/missing blocks.
        let (gen2, active2) = record_admission(&mut j, generation, active, &a2, Kind::Apply);
        let mut empty_disc = make_block(
            Network::Regtest,
            a1.tip,
            [6, 0, 0, 0],
            2,
            20,
            Some(Branch {
                fork: a1.tip,
                disconnect: Vec::new(),
                connect: Vec::new(),
            }),
        );
        let mut audit = Admissions::begin(g, gen2, active2, j.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&empty_disc, &TestCrypto), Err(Fault::Corrupt));

        // Non-diverging fork re-submitting active child at fork+1.
        empty_disc.branch = Some(Branch {
            fork: g,
            disconnect: vec![a1.tip],
            connect: Vec::new(),
        });
        let mut non_div = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        non_div.branch = Some(Branch {
            fork: g,
            disconnect: vec![a1.tip],
            connect: Vec::new(),
        });
        let mut audit = Admissions::begin(g, gen2, active2, j.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&non_div, &TestCrypto), Err(Fault::Corrupt));

        // Header pointing to active instead of fork parent.
        let mut wrong_hdr = make_block(
            Network::Regtest,
            a1.tip,
            [6, 0, 0, 0],
            7,
            21,
            Some(Branch {
                fork: g,
                disconnect: vec![a1.tip],
                connect: Vec::new(),
            }),
        );
        wrong_hdr.tip.height = 1;
        let mut audit = Admissions::begin(g, gen2, active2, j.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&wrong_hdr, &TestCrypto), Err(Fault::Corrupt));

        // Early EOF and extra accept past target_generation.
        let mut audit = Admissions::begin(g, gen2, active2, j.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.finish(), Err(Fault::Corrupt));

        let a3 = make_block(Network::Regtest, a2.tip, [8, 0, 0, 0], 3, 30, None);
        let mut audit = Admissions::begin(g, gen2, active2, j).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        audit.accept(&a2, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&a3, &TestCrypto), Err(Fault::Corrupt));
        assert_eq!(audit.finish(), Err(Fault::Corrupt));

        // Genesis-only journal with zero admissions succeeds.
        let mut j0 = Journal::default();
        record_cancel(&mut j0, 1, g, Kind::Apply);
        assert_eq!(
            Admissions::begin(g, 1, g, j0.clone())
                .unwrap()
                .finish()
                .unwrap(),
            j0
        );
    }

    fn record_stage(j: &mut Journal, generation: u64, base: Tip) {
        let seq = j.sequence + 1;
        let request = Request {
            sequence: seq,
            digest: [seq as u8; 32],
            generation,
            base,
            kind: Kind::Stage,
        };
        j.reserve(request).unwrap();
        j.record(Outcome {
            request,
            kind: Kind::Stage,
            generation,
            tip: base,
        })
        .unwrap();
    }

    #[test]
    fn stage_deep_branch_apply_interspersed_cancel_and_pending_stage() {
        let g = genesis();
        let mut a = Vec::new();
        let mut parent = g;
        for i in 1..=17u32 {
            let blk = make_block(
                Network::Regtest,
                parent,
                [2 + u64::from(i) * 2, 0, 0, 0],
                i,
                10 + i,
                None,
            );
            parent = blk.tip;
            a.push(blk);
        }

        let disconnect: Vec<Tip> = a.iter().rev().map(|blk| blk.tip).collect();
        let mut connect = Vec::new();
        let mut b = Vec::new();
        parent = g;
        for i in 1..=17u32 {
            let blk = make_block(
                Network::Regtest,
                parent,
                [2 + u64::from(i) * 2, 0, 0, 0],
                100 + i,
                100 + i,
                Some(Branch {
                    fork: g,
                    disconnect: disconnect.clone(),
                    connect: connect.clone(),
                }),
            );
            parent = blk.tip;
            connect.push((blk.tip, blk.mtp));
            b.push(blk);
        }
        let mut b18 = make_block(
            Network::Regtest,
            parent,
            [38, 0, 0, 0],
            118,
            118,
            Some(Branch {
                fork: g,
                disconnect,
                connect,
            }),
        );

        let mut j = Journal::default();
        let (mut generation, mut active) = (1u64, g);
        for blk in &a {
            (generation, active) = record_admission(&mut j, generation, active, blk, Kind::Apply);
        }
        for blk in &b {
            (generation, active) = record_admission(&mut j, generation, active, blk, Kind::Catalog);
        }
        record_stage(&mut j, generation, active);
        record_cancel(&mut j, generation, active, Kind::Stage);
        let stage_job = j.sequence + 1;
        record_stage(&mut j, generation, active);
        record_stage(&mut j, generation, active);
        record_stage(&mut j, generation, active);
        record_cancel(&mut j, generation, active, Kind::Apply);
        (generation, active) = record_admission(&mut j, generation, active, &b18, Kind::Apply);
        record_stage(&mut j, generation, active);
        record_cancel(&mut j, generation, active, Kind::Stage);
        j.reserve(Request {
            sequence: j.sequence + 1,
            digest: [0xbb; 32],
            generation,
            base: active,
            kind: Kind::Stage,
        })
        .unwrap();

        // Only canonical admissions survive, including after interrupted stages.
        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        for blk in a.iter().chain(b.iter()) {
            audit.accept(blk, &TestCrypto).unwrap();
        }
        audit.accept(&b18, &TestCrypto).unwrap();
        assert_eq!(audit.finish().unwrap(), j);

        b18.staged = Some(Seal {
            job: stage_job,
            batches: 3,
            plan: [0x55; 32],
        });
        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        for blk in a.iter().chain(b.iter()) {
            audit.accept(blk, &TestCrypto).unwrap();
        }
        assert_eq!(audit.accept(&b18, &TestCrypto), Err(Fault::Corrupt));
    }

    #[test]
    fn stage_rejects_wrong_base_generation_and_mismatched_requests() {
        let g = genesis();
        let a1 = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        let a2 = make_block(Network::Regtest, a1.tip, [6, 0, 0, 0], 2, 20, None);

        let mut j = Journal::default();
        let (generation, active) = record_admission(&mut j, 1, g, &a1, Kind::Apply);

        let stage_req = Request {
            sequence: 2,
            digest: [2; 32],
            generation,
            base: active,
            kind: Kind::Stage,
        };
        let mut j_bad_gen = j.clone();
        j_bad_gen.sequence = 2;
        j_bad_gen.outcomes.push_back(Outcome {
            request: stage_req,
            kind: Kind::Stage,
            generation: generation + 1,
            tip: active,
        });
        assert_eq!(
            Admissions::begin(g, generation + 1, active, j_bad_gen).unwrap_err(),
            Fault::Corrupt
        );

        let mut j_bad_tip = j.clone();
        j_bad_tip.sequence = 2;
        j_bad_tip.outcomes.push_back(Outcome {
            request: stage_req,
            kind: Kind::Stage,
            generation,
            tip: a2.tip,
        });
        assert_eq!(
            Admissions::begin(g, generation, a2.tip, j_bad_tip).unwrap_err(),
            Fault::Corrupt
        );

        let mut j_bad_req_kind = j.clone();
        j_bad_req_kind.sequence = 2;
        j_bad_req_kind.outcomes.push_back(Outcome {
            request: Request {
                kind: Kind::Apply,
                ..stage_req
            },
            kind: Kind::Stage,
            generation,
            tip: active,
        });
        assert_eq!(
            Admissions::begin(g, generation, active, j_bad_req_kind).unwrap_err(),
            Fault::Corrupt
        );

        let mut j_gen1_bad_base = Journal {
            sequence: 1,
            ..Journal::default()
        };
        j_gen1_bad_base.outcomes.push_back(Outcome {
            request: Request {
                sequence: 1,
                digest: [1; 32],
                generation: 1,
                base: a1.tip,
                kind: Kind::Stage,
            },
            kind: Kind::Stage,
            generation: 1,
            tip: a1.tip,
        });
        assert_eq!(
            Admissions::begin(g, 1, a1.tip, j_gen1_bad_base).unwrap_err(),
            Fault::Corrupt
        );

        // Stale or wrong-base Cancel and pending after interrupted Stage are rejected.
        let stale_stage = Request {
            sequence: 2,
            digest: [3; 32],
            generation: 1,
            base: g,
            kind: Kind::Stage,
        };
        let mut j_stale_cancel = j.clone();
        j_stale_cancel.sequence = 2;
        j_stale_cancel.pending = Some(stale_stage);
        j_stale_cancel
            .record(Outcome {
                request: stale_stage,
                kind: Kind::Cancel,
                generation,
                tip: active,
            })
            .unwrap();
        assert_eq!(
            Admissions::begin(g, generation, active, j_stale_cancel).unwrap_err(),
            Fault::Corrupt
        );

        let wrong_base_stage = Request {
            sequence: 2,
            digest: [4; 32],
            generation,
            base: g,
            kind: Kind::Stage,
        };
        let mut j_wrong_base_cancel = j.clone();
        j_wrong_base_cancel.sequence = 2;
        j_wrong_base_cancel.outcomes.push_back(Outcome {
            request: wrong_base_stage,
            kind: Kind::Cancel,
            generation,
            tip: active,
        });
        assert_eq!(
            Admissions::begin(g, generation, active, j_wrong_base_cancel).unwrap_err(),
            Fault::Corrupt
        );

        let mut j_stale_pending = j.clone();
        j_stale_pending.sequence = 2;
        j_stale_pending.pending = Some(stale_stage);
        assert_eq!(
            Admissions::begin(g, generation, active, j_stale_pending).unwrap_err(),
            Fault::Corrupt
        );

        let mut j_wrong_base_pending = j.clone();
        j_wrong_base_pending.sequence = 2;
        j_wrong_base_pending.pending = Some(wrong_base_stage);
        assert_eq!(
            Admissions::begin(g, generation, active, j_wrong_base_pending).unwrap_err(),
            Fault::Corrupt
        );

        let mut j_prune_cancel = j;
        record_cancel(&mut j_prune_cancel, generation, active, Kind::Prune);
        assert_eq!(
            Admissions::begin(g, generation, active, j_prune_cancel).unwrap_err(),
            Fault::Unsupported
        );
    }

    #[test]
    fn stage_retired_prefix_cursor_cut_and_base_tampering() {
        let g = genesis();
        let a1 = make_block(Network::Regtest, g, [4, 0, 0, 0], 1, 10, None);
        let a2 = make_block(Network::Regtest, a1.tip, [6, 0, 0, 0], 2, 20, None);
        let a3 = make_block(Network::Regtest, a2.tip, [8, 0, 0, 0], 3, 30, None);

        // Retired prefix cuts mid-stage before final Apply with interspersed Cancel(Stage).
        let mut j = Journal::default();
        let (mut generation, mut active) = (1u64, g);
        (generation, active) = record_admission(&mut j, generation, active, &a1, Kind::Apply);
        (generation, active) = record_admission(&mut j, generation, active, &a2, Kind::Apply);
        for i in 0..4096u32 {
            if i == 10 {
                record_cancel(&mut j, generation, active, Kind::Stage);
            } else {
                record_stage(&mut j, generation, active);
            }
        }
        (generation, active) = record_admission(&mut j, generation, active, &a3, Kind::Apply);
        assert_eq!(j.retired, 3);
        assert_eq!(j.outcomes.front().unwrap().kind, Kind::Stage);

        let mut audit = Admissions::begin(g, generation, active, j.clone()).unwrap();
        for blk in [&a1, &a2, &a3] {
            audit.accept(blk, &TestCrypto).unwrap();
        }
        assert_eq!(audit.finish().unwrap(), j);

        let bad_a2 = make_block(Network::Regtest, a1.tip, [6, 0, 0, 0], 99, 20, None);
        let mut audit = Admissions::begin(g, generation, active, j).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&bad_a2, &TestCrypto), Err(Fault::Corrupt));
        assert_eq!(audit.finish(), Err(Fault::Corrupt));

        // All 4096 retained outcomes are Stage/Cancel at final generation after retired Stage.
        let mut js = Journal::default();
        let (mut generation, mut active) = (1u64, g);
        (generation, active) = record_admission(&mut js, generation, active, &a1, Kind::Apply);
        (generation, active) = record_admission(&mut js, generation, active, &a2, Kind::Apply);
        for i in 0..4097u32 {
            if i == 4096 {
                record_cancel(&mut js, generation, active, Kind::Stage);
            } else {
                record_stage(&mut js, generation, active);
            }
        }
        assert_eq!(js.retired, 3);
        assert_eq!(js.outcomes.front().unwrap().kind, Kind::Stage);
        assert_eq!(js.outcomes.back().unwrap().kind, Kind::Cancel);

        let mut audit = Admissions::begin(g, generation, active, js.clone()).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        audit.accept(&a2, &TestCrypto).unwrap();
        assert_eq!(audit.finish().unwrap(), js);

        let mut audit = Admissions::begin(g, generation, active, js).unwrap();
        audit.accept(&a1, &TestCrypto).unwrap();
        assert_eq!(audit.accept(&bad_a2, &TestCrypto), Err(Fault::Corrupt));
    }
}
