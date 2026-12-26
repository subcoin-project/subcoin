//! Pure `no_std` streaming crash-recovery audit for a direct-only native [`Lineage`].

use alloc::vec::Vec;

use subcoin_consensus::Crypto;
use subcoin_consensus::precheck::PrecheckError;

use crate::lineage::Lineage;
use crate::{Fault, Journal, Kind, Tip};

/// Opaque streaming audit binding stored headers, tips, MTP, and journal history.
#[derive(Debug)]
pub struct Audit {
    lineage: Lineage,
    expected: Tip,
    journal: Journal,
    checks: Vec<Tip>,
    cursor: usize,
    poisoned: bool,
}

pub fn begin(
    genesis: Lineage,
    generation: u64,
    expected: Tip,
    journal: Journal,
) -> Result<Audit, Fault> {
    let genesis_tip = genesis.tip();
    if genesis_tip.height != 0 {
        return Err(Fault::Corrupt);
    }
    journal.check(generation, expected)?;
    check_gen(genesis_tip, generation, expected, Fault::Unsupported)?;

    let cap = journal
        .outcomes
        .len()
        .checked_add(2)
        .ok_or(Fault::Overflow)?;
    let mut checks = Vec::with_capacity(cap);
    let mut saw_apply = false;

    for &o in &journal.outcomes {
        if o.request.kind != Kind::Apply {
            return Err(Fault::Unsupported);
        }
        check_gen(genesis_tip, o.generation, o.tip, Fault::Unsupported)?;
        if o.kind == Kind::Apply {
            check_gen(
                genesis_tip,
                o.request.generation,
                o.request.base,
                Fault::Unsupported,
            )?;
            if !saw_apply {
                push_nonzero(&mut checks, o.request.base);
                saw_apply = true;
            }
            push_nonzero(&mut checks, o.tip);
        } else {
            check_gen(
                genesis_tip,
                o.request.generation,
                o.request.base,
                Fault::Corrupt,
            )?;
            if o.request.generation < o.generation {
                push_nonzero(&mut checks, o.request.base);
            }
        }
    }
    if !saw_apply {
        push_nonzero(&mut checks, expected);
    }
    if let Some(r) = journal.pending {
        if r.kind != Kind::Apply {
            return Err(Fault::Unsupported);
        }
        check_gen(genesis_tip, r.generation, r.base, Fault::Corrupt)?;
        if r.generation < generation {
            push_nonzero(&mut checks, r.base);
        }
    }

    checks.sort_unstable_by_key(|t| t.height);
    for pair in checks.windows(2) {
        if let [a, b] = pair
            && a.height == b.height
            && a != b
        {
            return Err(Fault::Corrupt);
        }
    }
    checks.dedup();

    Ok(Audit {
        lineage: genesis,
        expected,
        journal,
        checks,
        cursor: 0,
        poisoned: false,
    })
}

impl Audit {
    pub fn parent(&self) -> &Lineage {
        &self.lineage
    }

    pub fn verify_block(
        &mut self,
        crypto: &impl Crypto,
        block: &crate::append::Append,
        ext: &crate::extension::Extension,
        now: u64,
    ) -> Result<(), Fault> {
        let parent = self.lineage.tip();
        let header = block.raw.first_chunk::<80>().ok_or(Fault::Corrupt)?;
        let digest = crypto.sha256d(&block.raw);
        if ext.parent() != parent
            || ext.next().tip() != block.tip
            || ext.changes() != block.changes
            || ext.overwrite() != block.overwrite
            || digest != ext.digest()
            || block.network != self.lineage.context(now).network
        {
            self.poisoned = true;
            return Err(Fault::Corrupt);
        }
        // The first terminal at a generation is its Apply, followed by any cancellations.
        let generation = u64::from(block.tip.height) + 1;
        let i = self
            .journal
            .outcomes
            .partition_point(|o| o.generation < generation);
        if let Some(o) = self.journal.outcomes.get(i)
            && o.generation == generation
            && o.kind == Kind::Apply
            && crate::append::commitment(
                crypto,
                block,
                o.request.sequence,
                generation - 1,
                parent,
                digest,
            )? != o.request.digest
        {
            self.poisoned = true;
            return Err(Fault::Corrupt);
        }
        self.observe(crypto, header, block.tip, block.mtp, now)?;
        if self.lineage != *ext.next() {
            self.poisoned = true;
            return Err(Fault::Corrupt);
        }
        Ok(())
    }

    pub fn observe(
        &mut self,
        crypto: &impl Crypto,
        header: &[u8; 80],
        tip: Tip,
        mtp: u32,
        now: u64,
    ) -> Result<(), Fault> {
        if self.poisoned {
            return Err(Fault::Corrupt);
        }
        let res = self.step(crypto, header, tip, mtp, now);
        if res.is_err() {
            self.poisoned = true;
        }
        res
    }

    fn step(
        &mut self,
        crypto: &impl Crypto,
        header: &[u8; 80],
        tip: Tip,
        mtp: u32,
        now: u64,
    ) -> Result<(), Fault> {
        let height = self
            .lineage
            .tip()
            .height
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if height > self.expected.height || tip.height != height {
            return Err(Fault::Corrupt);
        }
        let next = self
            .lineage
            .advance(crypto, header, now)
            .map_err(map_precheck)?;
        if next.tip() != tip || next.context(0).parent_mtp != mtp {
            return Err(Fault::Corrupt);
        }
        if let Some(&want) = self.checks.get(self.cursor)
            && want.height == height
        {
            if next.tip() != want {
                return Err(Fault::Corrupt);
            }
            self.cursor = self.cursor.checked_add(1).ok_or(Fault::Overflow)?;
        }
        self.lineage = next;
        Ok(())
    }

    pub fn finish(self) -> Result<(Lineage, Journal), Fault> {
        if self.poisoned || self.lineage.tip() != self.expected || self.cursor != self.checks.len()
        {
            return Err(Fault::Corrupt);
        }
        Ok((self.lineage, self.journal))
    }
}

fn check_gen(genesis: Tip, generation: u64, tip: Tip, mismatch: Fault) -> Result<(), Fault> {
    if generation == 1 && tip != genesis {
        return Err(Fault::Corrupt);
    }
    if generation
        != u64::from(tip.height)
            .checked_add(1)
            .ok_or(Fault::Overflow)?
    {
        return Err(mismatch);
    }
    Ok(())
}

fn push_nonzero(checks: &mut Vec<Tip>, tip: Tip) {
    if tip.height > 0 {
        checks.push(tip);
    }
}

fn map_precheck(err: PrecheckError) -> Fault {
    match err {
        PrecheckError::Resource(_) => Fault::Overflow,
        PrecheckError::Unsupported(_) => Fault::Unsupported,
        _ => Fault::Corrupt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Outcome, Request};
    use subcoin_consensus::Hash;
    use subcoin_consensus::flags::Network;

    const MERKLE: Hash = [
        0x3b, 0xa3, 0xed, 0xfd, 0x7a, 0x7b, 0x12, 0xb2, 0x7a, 0xc7, 0x2c, 0x3e, 0x67, 0x76, 0x8f,
        0x61, 0x7f, 0xc8, 0x1b, 0xc3, 0x88, 0x8a, 0x51, 0x32, 0x3a, 0x9f, 0xb8, 0xaa, 0x4b, 0x1e,
        0x5e, 0x4a,
    ];
    const REGTEST_HASH: Hash = [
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

    fn genesis_bytes() -> [u8; 285] {
        let mut out = [0u8; 285];
        let mut at = 0usize;
        for part in [
            &[1u8, 0, 0, 0][..],
            &[0; 32],
            &MERKLE,
            &[0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 2, 0, 0, 0],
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
            out[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        out
    }

    struct TestCrypto;
    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            let g = genesis_bytes();
            if msg == &g[..80] {
                return REGTEST_HASH;
            }
            if msg == &g[81..] {
                return MERKLE;
            }
            let mut out = [0u8; 32];
            let mut s = 0xcbf2_9ce4_8422_2325u64;
            for &b in msg {
                s = (s ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            out[..8].copy_from_slice(&s.to_le_bytes());
            out
        }
    }

    type Observation = ([u8; 80], Tip, u32, u64);
    fn chain(n: u32) -> (Lineage, Vec<Observation>) {
        let g = Lineage::genesis(&TestCrypto, Network::Regtest, &genesis_bytes()).unwrap();
        let (mut cur, mut out) = (g.clone(), Vec::with_capacity(n as usize));
        for h in 1..=n {
            let mut hdr = [0u8; 80];
            let t = 1_296_688_602u32 + h * 10;
            hdr[0..4].copy_from_slice(&4i32.to_le_bytes());
            hdr[4..36].copy_from_slice(&cur.tip().hash);
            hdr[68..72].copy_from_slice(&t.to_le_bytes());
            hdr[72..76].copy_from_slice(&0x207f_ffffu32.to_le_bytes());
            hdr[76..80].copy_from_slice(&h.to_le_bytes());
            cur = cur.advance(&TestCrypto, &hdr, u64::from(t)).unwrap();
            out.push((hdr, cur.tip(), cur.context(0).parent_mtp, u64::from(t)));
        }
        (g, out)
    }

    fn req(seq: u64, generation: u64, base: Tip, kind: Kind) -> Request {
        Request {
            sequence: seq,
            digest: [seq as u8; 32],
            generation,
            base,
            kind,
        }
    }
    fn add_apply(j: &mut Journal, seq: u64, generation: u64, base: Tip, tip: Tip) {
        let request = req(seq, generation, base, Kind::Apply);
        j.reserve(request).unwrap();
        j.record(Outcome {
            request,
            kind: Kind::Apply,
            generation: generation + 1,
            tip,
        })
        .unwrap();
    }
    fn add_cancel(j: &mut Journal, seq: u64, rgen: u64, base: Tip, ogen: u64, tip: Tip) {
        let request = req(seq, rgen, base, Kind::Apply);
        j.sequence = seq;
        j.pending = Some(request);
        j.record(Outcome {
            request,
            kind: Kind::Cancel,
            generation: ogen,
            tip,
        })
        .unwrap();
    }

    #[test]
    fn direct_cancellations_pending_and_retired_prefix() {
        let (g, ch) = chain(3);
        let (t0, t1, t2, t3) = (g.tip(), ch[0].1, ch[1].1, ch[2].1);
        let mut j = Journal::default();
        add_cancel(&mut j, 1, 1, t0, 1, t0);
        add_apply(&mut j, 2, 1, t0, t1);
        add_cancel(&mut j, 3, 2, t1, 2, t1);
        add_cancel(&mut j, 4, 1, t0, 2, t1);
        add_apply(&mut j, 5, 2, t1, t2);
        add_apply(&mut j, 6, 3, t2, t3);
        add_cancel(&mut j, 7, 2, t1, 4, t3);
        j.sequence = 8;
        j.pending = Some(req(8, 3, t2, Kind::Apply));

        let mut audit = begin(g.clone(), 4, t3, j.clone()).unwrap();
        for &(hdr, tip, mtp, now) in &ch {
            audit.observe(&TestCrypto, &hdr, tip, mtp, now).unwrap();
        }
        let (lin, out_j) = audit.finish().unwrap();
        assert_eq!((lin.tip(), out_j), (t3, j));

        let mut jr = Journal::default();
        add_apply(&mut jr, 1, 1, t0, t1);
        add_apply(&mut jr, 2, 2, t1, t2);
        for seq in 3..=4098 {
            add_cancel(&mut jr, seq, 2, t1, 3, t2);
        }
        assert_eq!(jr.retired, 2);
        let mut audit = begin(g.clone(), 3, t2, jr.clone()).unwrap();
        for &(hdr, tip, mtp, now) in &ch[..2] {
            audit.observe(&TestCrypto, &hdr, tip, mtp, now).unwrap();
        }
        assert_eq!(audit.finish().unwrap().0.tip(), t2);

        for o in &mut jr.outcomes {
            o.request.base.hash[0] ^= 1;
        }
        let mut bad = begin(g, 3, t2, jr).unwrap();
        assert_eq!(
            bad.observe(&TestCrypto, &ch[0].0, ch[0].1, ch[0].2, ch[0].3),
            Err(Fault::Corrupt)
        );
        assert_eq!(
            bad.observe(&TestCrypto, &ch[1].0, ch[1].1, ch[1].2, ch[1].3),
            Err(Fault::Corrupt)
        );
        assert_eq!(bad.finish(), Err(Fault::Corrupt));
    }

    #[test]
    fn wrong_heights_poison_and_non_direct_rejected() {
        let (g, ch) = chain(2);
        let (t0, t1, t2) = (g.tip(), ch[0].1, ch[1].1);

        let mut j0 = Journal::default();
        add_cancel(&mut j0, 1, 1, t0, 1, t0);
        assert_eq!(
            begin(g.clone(), 1, t0, j0)
                .unwrap()
                .finish()
                .unwrap()
                .0
                .tip(),
            t0
        );

        let l1 = g.advance(&TestCrypto, &ch[0].0, ch[0].3).unwrap();
        assert_eq!(
            begin(l1, 1, t0, Journal::default()).unwrap_err(),
            Fault::Corrupt
        );

        let mut j = Journal::default();
        add_apply(&mut j, 1, 1, t0, t1);
        add_apply(&mut j, 2, 2, t1, t2);

        let mut a = begin(g.clone(), 3, t2, j.clone()).unwrap();
        assert_eq!(
            a.observe(&TestCrypto, &ch[1].0, ch[1].1, ch[1].2, ch[1].3),
            Err(Fault::Corrupt)
        );
        assert_eq!(
            a.observe(&TestCrypto, &ch[0].0, ch[0].1, ch[0].2, ch[0].3),
            Err(Fault::Corrupt)
        );
        assert_eq!(a.finish(), Err(Fault::Corrupt));

        let mut a = begin(g.clone(), 3, t2, j.clone()).unwrap();
        assert_eq!(
            a.observe(&TestCrypto, &ch[0].0, ch[0].1, ch[0].2 + 1, ch[0].3),
            Err(Fault::Corrupt)
        );
        assert_eq!(a.finish(), Err(Fault::Corrupt));

        let mut a = begin(g.clone(), 3, t2, j.clone()).unwrap();
        a.observe(&TestCrypto, &ch[0].0, ch[0].1, ch[0].2, ch[0].3)
            .unwrap();
        assert_eq!(a.finish(), Err(Fault::Corrupt));

        let mut j1 = Journal::default();
        add_apply(&mut j1, 1, 1, t0, t1);
        let mut a = begin(g.clone(), 2, t1, j1).unwrap();
        a.observe(&TestCrypto, &ch[0].0, ch[0].1, ch[0].2, ch[0].3)
            .unwrap();
        assert_eq!(
            a.observe(&TestCrypto, &ch[1].0, ch[1].1, ch[1].2, ch[1].3),
            Err(Fault::Corrupt)
        );
        assert_eq!(a.finish(), Err(Fault::Corrupt));

        let mut jb = j;
        add_cancel(&mut jb, 3, 2, t2, 3, t2);
        assert_eq!(begin(g.clone(), 3, t2, jb).unwrap_err(), Fault::Corrupt);

        let mut jc = Journal::default();
        let rc = req(1, 1, t0, Kind::Catalog);
        jc.reserve(rc).unwrap();
        jc.record(Outcome {
            request: rc,
            kind: Kind::Catalog,
            generation: 2,
            tip: t0,
        })
        .unwrap();
        assert_eq!(begin(g.clone(), 2, t0, jc).unwrap_err(), Fault::Unsupported);

        let mut jp = Journal::default();
        jp.reserve(req(1, 1, t0, Kind::Prune)).unwrap();
        assert_eq!(begin(g.clone(), 1, t0, jp).unwrap_err(), Fault::Unsupported);

        let mut jr = Journal::default();
        let mut t2_alt = t2;
        t2_alt.hash[0] ^= 1;
        add_apply(&mut jr, 1, 1, t0, t2_alt);
        add_apply(&mut jr, 2, 2, t2_alt, t2);
        assert_eq!(begin(g, 3, t2, jr).unwrap_err(), Fault::Unsupported);
    }
}
