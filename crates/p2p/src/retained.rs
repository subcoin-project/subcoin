use std::collections::BTreeMap;

use crate::session::MAX_PROTOCOL_MESSAGE_LENGTH;
use crate::sync::{BlockHash, MAX_BODY_RESERVED_BYTES, MIN_BLOCK_LEN, SessionId};

pub const MAX_CONSUMERS_PER_BODY: usize = 32;
pub const MAX_RETAINED_BODIES: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Waiter {
    pub job: u64,
    pub consumer: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token {
    tid: u64,
    origin: SessionId,
    hash: BlockHash,
    job: u64,
    consumer: u64,
    bytes: u32,
}

impl Token {
    pub const fn tid(self) -> u64 {
        self.tid
    }
    pub const fn origin(self) -> SessionId {
        self.origin
    }
    pub const fn hash(self) -> BlockHash {
        self.hash
    }
    pub const fn job(self) -> u64 {
        self.job
    }
    pub const fn consumer(self) -> u64 {
        self.consumer
    }
    pub const fn bytes(self) -> u32 {
        self.bytes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferError {
    InvalidLength,
    NoWaiters,
    TooManyWaiters,
    TooManyBodies,
    BudgetExceeded,
    IdExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    Freed(u32),
    Held,
    Stale,
}

#[derive(Debug, Clone, Copy)]
struct Body {
    bytes: u32,
    holders: usize,
}

#[derive(Debug, Clone, Copy)]
struct Ticket {
    body_id: u64,
    token: Token,
}

#[derive(Debug)]
pub struct Transfers {
    bodies: BTreeMap<u64, Body>,
    tickets: BTreeMap<u64, Ticket>,
    charged: u32,
    next_body_id: Option<u64>,
    next_tid: Option<u64>,
}

impl Default for Transfers {
    fn default() -> Self {
        Self::new()
    }
}

impl Transfers {
    pub fn new() -> Self {
        Self {
            bodies: BTreeMap::new(),
            tickets: BTreeMap::new(),
            charged: 0,
            next_body_id: Some(1),
            next_tid: Some(1),
        }
    }

    pub fn charged(&self) -> u32 {
        self.charged
    }
    pub fn active_bodies(&self) -> usize {
        self.bodies.len()
    }
    pub fn active_tokens(&self) -> usize {
        self.tickets.len()
    }

    /// A queued payload already owns its byte budget. Its handoff ID names the local job,
    /// with one distinct consumer slot per joined reader.
    pub(crate) fn handoff_queued(
        &mut self,
        origin: SessionId,
        hash: BlockHash,
        bytes: u32,
        consumers: u32,
    ) -> Result<Vec<Token>, TransferError> {
        let job = self.next_body_id.ok_or(TransferError::IdExhausted)?;
        let waiters = (0..consumers).map(|slot| Waiter {
            job,
            consumer: u64::from(slot) + 1,
        });
        self.issue(origin, hash, bytes, waiters, bytes)
    }

    pub fn handoff(
        &mut self,
        origin: SessionId,
        hash: BlockHash,
        bytes: u32,
        waiters: &[Waiter],
        remaining_budget: u32,
    ) -> Result<Vec<Token>, TransferError> {
        self.issue(
            origin,
            hash,
            bytes,
            waiters.iter().copied(),
            remaining_budget,
        )
    }

    fn issue(
        &mut self,
        origin: SessionId,
        hash: BlockHash,
        bytes: u32,
        waiters: impl ExactSizeIterator<Item = Waiter>,
        remaining_budget: u32,
    ) -> Result<Vec<Token>, TransferError> {
        let max_len = MAX_PROTOCOL_MESSAGE_LENGTH;
        if bytes < MIN_BLOCK_LEN || bytes > max_len {
            return Err(TransferError::InvalidLength);
        }
        if waiters.len() == 0 {
            return Err(TransferError::NoWaiters);
        }
        if waiters.len() > MAX_CONSUMERS_PER_BODY {
            return Err(TransferError::TooManyWaiters);
        }
        if self.bodies.len() >= MAX_RETAINED_BODIES {
            return Err(TransferError::TooManyBodies);
        }
        if bytes > remaining_budget {
            return Err(TransferError::BudgetExceeded);
        }
        let next_charged = self
            .charged
            .checked_add(bytes)
            .ok_or(TransferError::BudgetExceeded)?;
        if next_charged > MAX_BODY_RESERVED_BYTES {
            return Err(TransferError::BudgetExceeded);
        }
        let body_id = self.next_body_id.ok_or(TransferError::IdExhausted)?;
        let after_body_id = body_id.checked_add(1);
        let mut next_tid = self.next_tid;
        let mut out = Vec::with_capacity(waiters.len());
        for w in waiters {
            let tid = next_tid.ok_or(TransferError::IdExhausted)?;
            next_tid = tid.checked_add(1);
            out.push(Token {
                tid,
                origin,
                hash,
                job: w.job,
                consumer: w.consumer,
                bytes,
            });
        }
        for &token in &out {
            self.tickets.insert(token.tid, Ticket { body_id, token });
        }
        self.bodies.insert(
            body_id,
            Body {
                bytes,
                holders: out.len(),
            },
        );
        self.charged = next_charged;
        self.next_body_id = after_body_id;
        self.next_tid = next_tid;
        Ok(out)
    }

    pub fn release(&mut self, token: Token, bytes: u32) -> ReleaseOutcome {
        let Some(&entry) = self.tickets.get(&token.tid) else {
            return ReleaseOutcome::Stale;
        };
        if entry.token != token || entry.token.bytes != bytes {
            return ReleaseOutcome::Stale;
        }
        let Some(body) = self.bodies.get_mut(&entry.body_id) else {
            return ReleaseOutcome::Stale;
        };
        let Some(remaining) = body.holders.checked_sub(1) else {
            return ReleaseOutcome::Stale;
        };
        if remaining == 0 {
            let Some(next_charged) = self.charged.checked_sub(body.bytes) else {
                return ReleaseOutcome::Stale;
            };
            let freed = body.bytes;
            self.bodies.remove(&entry.body_id);
            self.tickets.remove(&token.tid);
            self.charged = next_charged;
            ReleaseOutcome::Freed(freed)
        } else {
            body.holders = remaining;
            self.tickets.remove(&token.tid);
            ReleaseOutcome::Held
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(b: u8) -> BlockHash {
        [b; 32]
    }

    #[test]
    fn multi_waiter_duplicate_and_wrong_bytes() {
        let mut t = Transfers::new();
        let h = hash(0xAA);
        let ws = [
            Waiter {
                job: 10,
                consumer: 1,
            },
            Waiter {
                job: 20,
                consumer: 2,
            },
        ];
        let toks = t.handoff(SessionId(7), h, 1_000, &ws, 1_000).unwrap();
        assert_eq!(
            (
                toks.len(),
                t.charged(),
                t.active_bodies(),
                t.active_tokens()
            ),
            (2, 1_000, 1, 2)
        );
        assert_eq!(
            (
                toks[0].tid(),
                toks[0].origin(),
                toks[0].hash(),
                toks[0].job(),
                toks[0].consumer(),
                toks[0].bytes()
            ),
            (1, SessionId(7), h, 10, 1, 1_000)
        );
        assert_eq!(toks[1].tid(), 2);
        assert_eq!(t.release(toks[0], 999), ReleaseOutcome::Stale);
        let mut bad = toks[0];
        bad.origin = SessionId(8);
        assert_eq!(t.release(bad, 1_000), ReleaseOutcome::Stale);
        let mut bad = toks[0];
        bad.consumer = 99;
        assert_eq!(t.release(bad, 1_000), ReleaseOutcome::Stale);
        assert_eq!(t.release(toks[0], 1_000), ReleaseOutcome::Held);
        assert_eq!(t.release(toks[0], 1_000), ReleaseOutcome::Stale);
        assert_eq!(t.charged(), 1_000);
        assert_eq!(t.release(toks[1], 1_000), ReleaseOutcome::Freed(1_000));
        assert_eq!(t.release(toks[1], 1_000), ReleaseOutcome::Stale);
        assert_eq!(
            (t.charged(), t.active_bodies(), t.active_tokens()),
            (0, 0, 0)
        );
    }

    #[test]
    fn stale_reconnect_and_same_hash_isolation() {
        let mut t = Transfers::default();
        let (h, w) = (
            hash(0xBB),
            Waiter {
                job: 1,
                consumer: 1,
            },
        );
        let t1 = t.handoff(SessionId(1), h, 1_024, &[w], 4_096).unwrap()[0];
        let t2 = t.handoff(SessionId(2), h, 2_048, &[w], 4_096).unwrap()[0];
        assert_ne!(t1.tid(), t2.tid());
        assert_eq!(t.charged(), 3_072);
        assert_eq!(t.release(t1, 1_024), ReleaseOutcome::Freed(1_024));
        assert_eq!(t.release(t1, 1_024), ReleaseOutcome::Stale);
        assert_eq!(t.release(t1, 2_048), ReleaseOutcome::Stale);
        assert_eq!(t.charged(), 2_048);
        assert_eq!(t.release(t2, 2_048), ReleaseOutcome::Freed(2_048));
        assert_eq!(t.charged(), 0);
    }

    #[test]
    fn bounds_and_budget() {
        let mut t = Transfers::new();
        let (h, w) = (
            hash(0xCC),
            Waiter {
                job: 1,
                consumer: 1,
            },
        );
        let max_len = MAX_PROTOCOL_MESSAGE_LENGTH;
        assert_eq!(
            t.handoff(SessionId(1), h, MIN_BLOCK_LEN - 1, &[w], max_len),
            Err(TransferError::InvalidLength)
        );
        assert_eq!(
            t.handoff(SessionId(1), h, max_len + 1, &[w], max_len + 1),
            Err(TransferError::InvalidLength)
        );
        assert_eq!(
            t.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[], max_len),
            Err(TransferError::NoWaiters)
        );
        assert_eq!(
            t.handoff(
                SessionId(1),
                h,
                MIN_BLOCK_LEN,
                &[w; MAX_CONSUMERS_PER_BODY + 1],
                max_len
            ),
            Err(TransferError::TooManyWaiters)
        );
        assert_eq!(
            t.handoff(SessionId(1), h, 500, &[w], 499),
            Err(TransferError::BudgetExceeded)
        );
        for _ in 0..(MAX_BODY_RESERVED_BYTES / max_len) {
            assert!(t.handoff(SessionId(1), h, max_len, &[w], max_len).is_ok());
        }
        let rem = MAX_BODY_RESERVED_BYTES - t.charged();
        assert_eq!(
            t.handoff(SessionId(1), h, rem + 1, &[w], max_len),
            Err(TransferError::BudgetExceeded)
        );
        let mut cap = Transfers::new();
        for _ in 0..MAX_RETAINED_BODIES {
            assert!(
                cap.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w], MIN_BLOCK_LEN)
                    .is_ok()
            );
        }
        assert_eq!(
            cap.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w], MIN_BLOCK_LEN),
            Err(TransferError::TooManyBodies)
        );
    }

    #[test]
    fn issue_exhaustion() {
        let (h, w) = (
            hash(0xDD),
            Waiter {
                job: 1,
                consumer: 1,
            },
        );
        let mut t = Transfers::new();
        t.next_tid = Some(u64::MAX);
        assert_eq!(
            t.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w, w], MIN_BLOCK_LEN),
            Err(TransferError::IdExhausted)
        );
        assert_eq!(
            (t.charged(), t.active_bodies(), t.next_tid),
            (0, 0, Some(u64::MAX))
        );
        let last = t
            .handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w], MIN_BLOCK_LEN)
            .unwrap()[0];
        assert_eq!(last.tid(), u64::MAX);
        assert_eq!(
            t.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w], MIN_BLOCK_LEN),
            Err(TransferError::IdExhausted)
        );
        let mut b = Transfers::new();
        b.next_body_id = Some(u64::MAX);
        assert!(
            b.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w], MIN_BLOCK_LEN)
                .is_ok()
        );
        assert_eq!(
            b.handoff(SessionId(1), h, MIN_BLOCK_LEN, &[w], MIN_BLOCK_LEN),
            Err(TransferError::IdExhausted)
        );
    }
}
