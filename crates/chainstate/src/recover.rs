use alloc::collections::VecDeque;

use subcoin_consensus::Hash;

use crate::{Fault, Tip};

const MAX_OUTCOMES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Apply,
    Catalog,
    Stage,
    Prune,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub sequence: u64,
    pub digest: Hash,
    pub generation: u64,
    pub base: Tip,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub request: Request,
    pub kind: Kind,
    pub generation: u64,
    pub tip: Tip,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Journal {
    pub sequence: u64,
    pub retired: u64,
    pub pending: Option<Request>,
    pub outcomes: VecDeque<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    Replay(Outcome),
    Revalidate(Request),
    NeedCancel(Request),
    Fresh,
}

impl Journal {
    pub fn resolve(
        &self,
        sequence: u64,
        digest: Hash,
        generation: u64,
        active: Tip,
    ) -> Result<Recovery, Fault> {
        self.check(generation, active)?;

        if sequence <= self.retired {
            return Err(Fault::Retired);
        }

        let retained = u64::try_from(self.outcomes.len()).map_err(|_| Fault::Corrupt)?;
        let outcomes_end = self.retired.checked_add(retained).ok_or(Fault::Corrupt)?;
        if sequence <= outcomes_end {
            let idx = usize::try_from(sequence - self.retired - 1).map_err(|_| Fault::Corrupt)?;
            let outcome = self.outcomes.get(idx).copied().ok_or(Fault::Corrupt)?;
            if outcome.request.digest != digest {
                return Err(Fault::Conflict);
            }
            return Ok(Recovery::Replay(outcome));
        }

        if let Some(req) = self.pending.filter(|req| req.sequence == sequence) {
            if req.digest != digest {
                return Err(Fault::Conflict);
            }
            if req.generation == generation && req.base == active {
                return Ok(Recovery::Revalidate(req));
            }
            return Ok(Recovery::NeedCancel(req));
        }

        let next = self.sequence.checked_add(1).ok_or(Fault::Overflow)?;
        if sequence != next {
            return Err(Fault::Conflict);
        }
        if self.pending.is_some() {
            return Err(Fault::Busy);
        }
        Ok(Recovery::Fresh)
    }

    pub fn check(&self, generation: u64, active: Tip) -> Result<(), Fault> {
        let final_seq = self
            .sequence
            .checked_sub(u64::from(self.pending.is_some()))
            .ok_or(Fault::Corrupt)?;
        let keep = final_seq.min(MAX_OUTCOMES as u64);
        if self.retired != final_seq - keep
            || self.outcomes.len() != keep as usize
            || generation == 0
        {
            return Err(Fault::Corrupt);
        }
        let mut current = (generation, active);
        for (offset, o) in self.outcomes.iter().rev().enumerate() {
            let r = o.request;
            if r.sequence != final_seq - offset as u64
                || (o.generation, o.tip) != current
                || !valid(*o)
            {
                return Err(Fault::Corrupt);
            }
            if o.kind != Kind::Cancel {
                current = (r.generation, r.base)
            }
        }
        if self.retired == 0 && current.0 != 1 {
            return Err(Fault::Corrupt);
        }
        if let Some(r) = self.pending
            && (r.kind == Kind::Cancel
                || r.sequence != self.sequence
                || r.generation == 0
                || r.generation > generation
                || (r.generation == generation && r.base != active))
        {
            return Err(Fault::Corrupt);
        }
        Ok(())
    }

    pub(crate) fn reserve(&mut self, request: Request) -> Result<(), Fault> {
        if self.pending.is_some() {
            return Err(Fault::Busy);
        }
        if request.kind == Kind::Cancel {
            return Err(Fault::Unsupported);
        }

        let next = self.sequence.checked_add(1).ok_or(Fault::Overflow)?;
        if request.sequence <= self.retired {
            return Err(Fault::Retired);
        }
        if request.sequence != next {
            return Err(Fault::Conflict);
        }
        if matches!(request.kind, Kind::Apply | Kind::Catalog) && request.generation == u64::MAX {
            return Err(Fault::Overflow);
        }
        if self
            .outcomes
            .back()
            .is_some_and(|last| request.generation != last.generation || request.base != last.tip)
        {
            return Err(Fault::Stale);
        }

        self.sequence = next;
        self.pending = Some(request);
        Ok(())
    }

    pub(crate) fn record(&mut self, outcome: Outcome) -> Result<(), Fault> {
        let pending = self.pending.ok_or(Fault::Conflict)?;
        if outcome.request != pending {
            return Err(Fault::Conflict);
        }
        if !valid(outcome) {
            return Err(Fault::Conflict);
        }

        let next_retired = if self.outcomes.len() == MAX_OUTCOMES {
            Some(
                self.outcomes
                    .front()
                    .ok_or(Fault::Corrupt)?
                    .request
                    .sequence,
            )
        } else {
            None
        };

        if let Some(retired) = next_retired {
            let _ = self.outcomes.pop_front();
            self.retired = retired;
        }
        self.outcomes.push_back(outcome);
        self.pending = None;
        Ok(())
    }
}
fn valid(o: Outcome) -> bool {
    let r = o.request;
    if r.generation == 0 || r.kind == Kind::Cancel {
        return false;
    }
    if o.kind == Kind::Cancel {
        return o.generation > r.generation || (o.generation == r.generation && o.tip == r.base);
    }
    if o.kind != r.kind {
        return false;
    }
    match o.kind {
        Kind::Apply | Kind::Catalog => {
            r.generation.checked_add(1) == Some(o.generation)
                && (if o.kind == Kind::Apply {
                    o.tip.hash != r.base.hash
                } else {
                    o.tip == r.base
                })
        }
        Kind::Stage | Kind::Prune => o.generation == r.generation && o.tip == r.base,
        Kind::Cancel => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tip(n: u8) -> Tip {
        Tip {
            hash: [n; 32],
            height: n as u32,
            work: [2, 0, 0, 0],
        }
    }
    fn next(seq: u64, g: u64) -> Request {
        Request {
            sequence: seq,
            digest: [3; 32],
            generation: g,
            base: tip(g as u8),
            kind: Kind::Apply,
        }
    }
    fn apply(j: &mut Journal, seq: u64, g: u64) -> Outcome {
        let request = next(seq, g);
        j.reserve(request).unwrap();
        let o = Outcome {
            request,
            kind: Kind::Apply,
            generation: g + 1,
            tip: tip((g + 1) as u8),
        };
        j.record(o).unwrap();
        o
    }
    #[test]
    fn pending_cannot_mask_wrong_active_tip() {
        let mut j = Journal::default();
        let old = apply(&mut j, 1, 1);
        let second = next(2, 2);
        j.reserve(second).unwrap();
        assert_eq!(j.resolve(1, [3; 32], 2, tip(2)), Ok(Recovery::Replay(old)));
        assert_eq!(
            j.resolve(2, [3; 32], 2, tip(2)),
            Ok(Recovery::Revalidate(second))
        );
        assert_eq!(j.resolve(2, [4; 32], 2, tip(2)), Err(Fault::Conflict));
        assert_eq!(j.resolve(3, [3; 32], 2, tip(2)), Err(Fault::Busy));
        assert_eq!(j.check(3, tip(3)), Err(Fault::Corrupt));
        j.pending = Some(Request {
            base: tip(9),
            ..second
        });
        assert_eq!(j.check(2, tip(9)), Err(Fault::Corrupt));
    }
    #[test]
    fn cancellation_does_not_publish() {
        let mut j = Journal::default();
        apply(&mut j, 1, 1);
        let stale = next(2, 1);
        j.pending = Some(stale);
        j.sequence = 2;
        assert_eq!(
            j.resolve(2, stale.digest, 2, tip(2)),
            Ok(Recovery::NeedCancel(stale))
        );
        let cancel = Outcome {
            request: stale,
            kind: Kind::Cancel,
            generation: 2,
            tip: tip(2),
        };
        j.record(cancel).unwrap();
        j.check(2, tip(2)).unwrap();
        assert_eq!(
            j.resolve(2, stale.digest, 2, tip(2)),
            Ok(Recovery::Replay(cancel))
        );
    }
    #[test]
    fn retire_exactly_at_4097() {
        let mut j = Journal::default();
        for seq in 1..=4097 {
            apply(&mut j, seq, seq);
        }
        assert_eq!(j.retired, 1);
        assert_eq!(j.resolve(1, [3; 32], 4098, tip(2)), Err(Fault::Retired));
        assert!(matches!(
            j.resolve(2, [3; 32], 4098, tip(2)),
            Ok(Recovery::Replay(_))
        ));
        j.outcomes.pop_front();
        j.retired += 1;
        assert_eq!(j.check(4098, tip(2)), Err(Fault::Corrupt));
    }
    #[test]
    fn ids_and_generations_do_not_wrap() {
        let mut j = Journal::default();
        assert_eq!(j.reserve(next(1, u64::MAX)), Err(Fault::Overflow));
        assert_eq!(j, Journal::default());
        j.sequence = u64::MAX;
        assert_eq!(j.reserve(next(1, 1)), Err(Fault::Overflow));
    }
}
