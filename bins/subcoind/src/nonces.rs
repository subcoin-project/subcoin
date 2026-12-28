//! Process-wide self-handshake nonce registry for outbound daemon connections.

use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

const SLOTS: usize = 16;
const SEED_MASK: u64 = (1u64 << 48) - 1;
const _: () = assert!(SLOTS == 16);

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(|| Mutex::new(Table::new(seed())));

struct Table {
    slots: [Option<u64>; SLOTS],
    last: u64,
}

impl Table {
    const fn new(seed: u64) -> Self {
        Self {
            slots: [None; SLOTS],
            last: seed,
        }
    }
    fn release(&mut self, slot: usize, value: u64) -> bool {
        self.slots
            .get_mut(slot)
            .and_then(|e| e.take_if(|v| *v == value))
            .is_some()
    }
}

/// Exclusive RAII lease on one live local handshake nonce slot.
pub(crate) struct Nonce {
    table: &'static Mutex<Table>,
    slot: usize,
    value: u64,
}

impl Nonce {
    pub(crate) const fn value(&self) -> u64 {
        self.value
    }
}

impl Drop for Nonce {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.table.lock() {
            guard.release(self.slot, self.value);
        }
    }
}

pub(crate) fn issue() -> Result<Nonce, String> {
    issue_in(&TABLE)
}

pub(crate) fn is_local(nonce: u64) -> Result<bool, String> {
    is_local_in(&TABLE, nonce)
}

pub(crate) fn available_slots() -> usize {
    TABLE
        .lock()
        .map(|g| g.slots.iter().filter(|s| s.is_none()).count())
        .unwrap_or(0)
}

fn lock(table: &Mutex<Table>) -> Result<MutexGuard<'_, Table>, String> {
    table.lock().map_err(|_| "nonce table poisoned".into())
}

fn issue_in(table: &'static Mutex<Table>) -> Result<Nonce, String> {
    let mut guard = lock(table)?;
    let slot = guard
        .slots
        .iter()
        .position(Option::is_none)
        .ok_or("nonce table full")?;
    let value = guard.last.checked_add(1).ok_or("nonce counter exhausted")?;
    guard.last = value;
    guard.slots[slot] = Some(value);
    Ok(Nonce { table, slot, value })
}

fn is_local_in(table: &Mutex<Table>, nonce: u64) -> Result<bool, String> {
    lock(table).map(|g| nonce != 0 && g.slots.contains(&Some(nonce)))
}

fn seed() -> u64 {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let pid = u64::from(std::process::id()) << 16;
    ((n as u64) & SEED_MASK) ^ (((n >> 48) as u64) & SEED_MASK) ^ pid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_slots_cross_slot_and_duplicate_avoidance() {
        static T: Mutex<Table> = Mutex::new(Table::new(100));
        let mut live: Vec<_> = (0..SLOTS).map(|_| issue_in(&T).unwrap()).collect();
        assert!(issue_in(&T).is_err() && is_local_in(&T, 0) == Ok(false));
        for (i, n) in live.iter().enumerate() {
            assert_eq!(
                (n.value(), is_local_in(&T, n.value())),
                (101 + i as u64, Ok(true))
            );
        }
        let dropped = live.remove(3).value();
        assert_eq!(is_local_in(&T, dropped), Ok(false));
        assert!(live.iter().all(|n| is_local_in(&T, n.value()) == Ok(true)));
        let next = issue_in(&T).unwrap();
        assert_eq!((next.slot, next.value()), (3, 101 + SLOTS as u64));
        assert_eq!(
            (is_local_in(&T, next.value()), is_local_in(&T, dropped)),
            (Ok(true), Ok(false))
        );
        drop((live, next));
        assert!(lock(&T).unwrap().slots.iter().all(Option::is_none));
    }

    #[test]
    fn stale_release_exhaustion_poison_and_process_api() {
        static T: Mutex<Table> = Mutex::new(Table::new(10));
        let (slot, old) = {
            let n = issue_in(&T).unwrap();
            (n.slot, n.value())
        };
        let cur = {
            let n = issue_in(&T).unwrap();
            assert!(n.slot == slot && !lock(&T).unwrap().release(slot, old));
            assert!(
                !lock(&T).unwrap().release(SLOTS, n.value())
                    && is_local_in(&T, n.value()) == Ok(true)
            );
            n.value()
        };
        assert!(!lock(&T).unwrap().release(slot, cur) && is_local_in(&T, cur) == Ok(false));
        static EXH: Mutex<Table> = Mutex::new(Table::new(u64::MAX - 1));
        {
            let n = issue_in(&EXH).unwrap();
            assert!(n.value() == u64::MAX && issue_in(&EXH).is_err());
        }
        assert!(issue_in(&EXH).is_err());
        static BAD: Mutex<Table> = Mutex::new(Table::new(1));
        let held = issue_in(&BAD).unwrap();
        let _ = std::thread::spawn(|| {
            let _g = BAD.lock().unwrap();
            panic!("poison");
        })
        .join();
        assert!(
            issue_in(&BAD).is_err()
                && is_local_in(&BAD, held.value()).is_err()
                && is_local_in(&BAD, 0).is_err()
        );
        drop(held);
    }
}
