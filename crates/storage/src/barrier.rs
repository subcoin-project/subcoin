use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::{Result, StoreError, sc};

const MAX_QUERY: usize = 32;
const MAX_VALIDATION: usize = 2;

#[derive(Debug)]
pub(crate) struct Gate {
    fenced: Mutex<bool>,
    // Lock-free mirror of `fenced` so active readers can check fencing without blocking on writers.
    is_fenced: AtomicBool,
    query: AtomicUsize,
    validation: AtomicUsize,
    wal_pressure: AtomicBool,
    // Leaf lock (never acquired under Lease::drop with fenced) for bounded reader draining.
    drain: (Mutex<usize>, Condvar),
    _lock: File,
}

#[derive(Debug)]
pub(crate) struct Lease {
    gate: Arc<Gate>,
    validation: bool,
}

impl Gate {
    pub(crate) fn new(lock: File) -> Self {
        Self {
            fenced: Mutex::new(false),
            is_fenced: AtomicBool::new(false),
            query: AtomicUsize::new(0),
            validation: AtomicUsize::new(0),
            wal_pressure: AtomicBool::new(false),
            drain: (Mutex::new(0), Condvar::new()),
            _lock: lock,
        }
    }

    pub(crate) fn active_readers(&self) -> usize {
        self.query.load(Ordering::Acquire) + self.validation.load(Ordering::Acquire)
    }

    pub(crate) fn wait_readers_zero(&self, timeout: Duration) -> bool {
        let guard = self.drain.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) = self
            .drain
            .1
            .wait_timeout_while(guard, timeout, |count| {
                *count > 0 && !self.is_fenced.load(Ordering::Acquire) && !self.fenced.is_poisoned()
            })
            .unwrap_or_else(PoisonError::into_inner);
        *guard == 0
    }

    pub(crate) fn has_wal_pressure(&self) -> bool {
        self.wal_pressure.load(Ordering::Acquire)
    }

    pub(crate) fn set_wal_pressure(&self, on: bool) {
        self.wal_pressure.store(on, Ordering::Release);
    }

    fn counter(&self, validation: bool) -> (&AtomicUsize, usize) {
        if validation {
            (&self.validation, MAX_VALIDATION)
        } else {
            (&self.query, MAX_QUERY)
        }
    }

    fn lock_active(&self) -> Result<MutexGuard<'_, bool>> {
        let fenced = self
            .fenced
            .lock()
            .map_err(|_| StoreError::from(sc::Fault::Fenced))?;
        if *fenced {
            return Err(sc::Fault::Fenced.into());
        }
        Ok(fenced)
    }

    pub(crate) fn writer<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut fenced = self.lock_active()?;
        let result = f();
        if matches!(result, Err(StoreError::Uncertain)) {
            *fenced = true;
            self.is_fenced.store(true, Ordering::Release);
            self.drain.1.notify_all();
        }
        result
    }

    pub(crate) fn pruning<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.writer(|| {
            if self.query.load(Ordering::Acquire) != 0
                || self.validation.load(Ordering::Acquire) != 0
            {
                return Err(sc::Fault::Busy.into());
            }
            f()
        })
    }

    pub(crate) fn pin<T>(
        self: &Arc<Self>,
        validation: bool,
        f: impl FnOnce() -> Result<T>,
    ) -> Result<(T, Lease)> {
        let mut fenced = self.lock_active()?;
        // Under WAL pressure, pause all query pins and prevent overlapping validation pins.
        if self.wal_pressure.load(Ordering::Acquire) && (!validation || self.active_readers() > 0) {
            return Err(sc::Fault::Busy.into());
        }
        let (counter, limit) = self.counter(validation);
        // The writer lock serializes admission. Only releases can race this check.
        if counter.load(Ordering::Relaxed) >= limit {
            return Err(sc::Fault::Busy.into());
        }
        let value = match f() {
            Ok(value) => value,
            Err(err) => {
                if matches!(err, StoreError::Uncertain) {
                    *fenced = true;
                    self.is_fenced.store(true, Ordering::Release);
                    self.drain.1.notify_all();
                }
                return Err(err);
            }
        };
        counter.fetch_add(1, Ordering::Relaxed);
        *self.drain.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let lease = Lease {
            gate: Arc::clone(self),
            validation,
        };
        drop(fenced);
        Ok((value, lease))
    }

    pub(crate) fn fence(&self) {
        *self.fenced.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.is_fenced.store(true, Ordering::Release);
        self.drain.1.notify_all();
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_fenced.load(Ordering::Acquire) || self.fenced.is_poisoned() {
            return Err(sc::Fault::Fenced.into());
        }
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let (counter, _) = self.gate.counter(self.validation);
        counter.fetch_sub(1, Ordering::Release);
        let mut active = self
            .gate
            .drain
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *active = active.saturating_sub(1);
        if *active == 0 {
            self.gate.drain.1.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{TryLockError, mpsc},
        thread,
        time::Duration,
    };

    fn gate() -> Arc<Gate> {
        Arc::new(Gate::new(File::open("/dev/null").unwrap()))
    }

    #[test]
    fn prune_requires_both_classes_quiescent() {
        let g = gate();
        for validation in [false, true] {
            let (_, lease) = g.pin(validation, || Ok(())).unwrap();
            g.writer(|| Ok(())).unwrap();
            assert!(matches!(
                g.pruning::<()>(|| panic!()),
                Err(StoreError::Fault(sc::Fault::Busy))
            ));
            drop(lease);
            g.pruning(|| Ok(())).unwrap();
        }
        assert!(g.pruning(|| Err::<(), _>(StoreError::Uncertain)).is_err());
        assert!(matches!(
            g.check(),
            Err(StoreError::Fault(sc::Fault::Fenced))
        ));
    }

    #[test]
    fn failed_acquisition_does_not_charge_a_lease() {
        let g = gate();
        for validation in [false, true] {
            for _ in 0..34 {
                assert!(matches!(
                    g.pin(validation, || Err::<(), _>(sc::Fault::Stale.into())),
                    Err(StoreError::Fault(sc::Fault::Stale))
                ));
            }
            let (_, lease) = g.pin(validation, || Ok(())).unwrap();
            drop(lease);
        }
    }

    #[test]
    fn uncertain_manual_and_poison_fence_both_classes() {
        for mode in 0..4 {
            let g = gate();
            let (_, lease) = g.pin(false, || Ok(())).unwrap();
            let _ = g.writer(|| Err::<(), _>(sc::Fault::Conflict.into()));
            g.check().unwrap();
            match mode {
                0 => g.fence(),
                1 => assert!(matches!(
                    g.writer(|| Err::<(), _>(StoreError::Uncertain)),
                    Err(StoreError::Uncertain)
                )),
                _ => {
                    let other = g.clone();
                    assert!(
                        thread::spawn(move || {
                            if mode == 2 {
                                let _ = other.writer(|| -> Result<()> { panic!("writer") });
                            } else {
                                let _ = other.pin(true, || -> Result<()> { panic!("pin") });
                            }
                        })
                        .join()
                        .is_err()
                    );
                }
            }
            drop(lease);
            assert!(matches!(
                g.check(),
                Err(StoreError::Fault(sc::Fault::Fenced))
            ));
            assert!(matches!(
                g.writer(|| Ok(())),
                Err(StoreError::Fault(sc::Fault::Fenced))
            ));
            for validation in [true, false] {
                assert!(matches!(
                    g.pin(validation, || Ok(())),
                    Err(StoreError::Fault(sc::Fault::Fenced))
                ));
            }
        }
    }

    #[test]
    fn writer_and_select_hold_the_same_barrier_until_return() {
        let g = gate();
        for writer in [true, false] {
            let (started, enter) = mpsc::channel();
            let (resume, release) = mpsc::channel();
            let h = g.clone();
            let worker = thread::spawn(move || {
                let paused = || {
                    started.send(()).unwrap();
                    release.recv_timeout(Duration::from_secs(3)).unwrap();
                    Ok(())
                };
                if writer {
                    h.writer(paused).unwrap()
                } else {
                    drop(h.pin(false, paused).unwrap())
                }
            });
            enter.recv_timeout(Duration::from_secs(3)).unwrap();
            let busy = matches!(g.fenced.try_lock(), Err(TryLockError::WouldBlock));
            resume.send(()).unwrap();
            worker.join().unwrap();
            assert!(busy);
            g.check().unwrap();
        }
    }

    #[test]
    fn release_does_not_wait_on_persistence() {
        let g = gate();
        let q = g.pin(false, || Ok(())).unwrap().1;
        let v = g.pin(true, || Ok(())).unwrap().1;
        let (sent, done) = mpsc::channel();
        let mut worker = None;
        let result = g.writer(|| {
            worker = Some(thread::spawn(move || {
                drop((q, v));
                sent.send(()).unwrap();
            }));
            Ok(done.recv_timeout(Duration::from_secs(2)))
        });
        worker.unwrap().join().unwrap();
        result.unwrap().expect("lease cleanup waited on gate");
    }

    #[test]
    fn wal_pressure_blocks_queries_and_overlapping_validation() {
        let g = gate();
        g.set_wal_pressure(true);
        assert!(g.has_wal_pressure());
        assert!(matches!(
            g.pin(false, || Ok(())),
            Err(StoreError::Fault(sc::Fault::Busy))
        ));
        let (_, v) = g.pin(true, || Ok(())).unwrap();
        assert_eq!(g.active_readers(), 1);
        assert!(matches!(
            g.pin(true, || Ok(())),
            Err(StoreError::Fault(sc::Fault::Busy))
        ));
        drop(v);
        assert_eq!(g.active_readers(), 0);
        g.set_wal_pressure(false);
        drop(g.pin(false, || Ok(())).unwrap());
    }
}
