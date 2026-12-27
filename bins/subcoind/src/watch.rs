//! Supervise local owner work with non-fatal slow-operation diagnostics.
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::{Duration, Instant},
};
use subcoin_node::{Result, direct::Replay};

pub(super) const DEADLINE: Duration = Duration::from_secs(5);
pub(super) const BOOT_DEADLINE: Duration = Duration::from_secs(120);
pub(super) const CHECKPOINT_DEADLINE: Duration = Duration::from_secs(120);

const WARN_REPEAT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
struct WatchItem {
    op: &'static str,
    started: Instant,
    threshold: Duration,
    next_warn: Instant,
}

impl WatchItem {
    fn new(op: &'static str, started: Instant, threshold: Duration) -> Self {
        Self {
            op,
            started,
            threshold,
            next_warn: started + threshold,
        }
    }
}

fn monitor(rx: Receiver<Option<WatchItem>>, first: WatchItem) {
    let mut current = Some(first);
    loop {
        match current {
            None => match rx.recv() {
                Ok(next) => current = next,
                Err(_) => return,
            },
            Some(mut item) => {
                let wait = item.next_warn.saturating_duration_since(Instant::now());
                match rx.recv_timeout(wait) {
                    Ok(next) => current = next,
                    Err(RecvTimeoutError::Timeout) => {
                        eprintln!(
                            "WARN slow_op op={} elapsed_ms={} threshold_ms={}",
                            item.op,
                            item.started.elapsed().as_millis(),
                            item.threshold.as_millis()
                        );
                        item.next_warn = Instant::now() + WARN_REPEAT;
                        current = Some(item);
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }
}

pub(super) struct Guarded {
    chain: Option<Replay>,
    alarm: SyncSender<Option<WatchItem>>,
}

/// Resets the boot slow-operation timer on recovery progress.
pub(super) struct Heartbeat {
    alarm: SyncSender<Option<WatchItem>>,
    threshold: Duration,
}

impl Heartbeat {
    pub(super) fn beat(&self) {
        let now = Instant::now();
        let _ = self
            .alarm
            .try_send(Some(WatchItem::new("open", now, self.threshold)));
    }
}

#[cfg(test)]
pub(super) fn run(
    open: impl FnOnce() -> Result<Replay>,
    use_chain: impl FnOnce(&mut Guarded) -> Result<()>,
) -> Result<()> {
    run_with_boot(BOOT_DEADLINE, |_| open(), use_chain)
}

pub(super) fn run_with_boot(
    boot_threshold: Duration,
    open: impl FnOnce(&Heartbeat) -> Result<Replay>,
    use_chain: impl FnOnce(&mut Guarded) -> Result<()>,
) -> Result<()> {
    thread::scope(|scope| {
        let (alarm, rx) = mpsc::sync_channel(4);
        let first = WatchItem::new("open", Instant::now(), boot_threshold);
        thread::Builder::new()
            .name("subcoind-watch".into())
            .spawn_scoped(scope, move || monitor(rx, first))
            .map_err(|e| format!("watchdog: {e}"))?;
        let heartbeat = Heartbeat {
            alarm: alarm.clone(),
            threshold: boot_threshold,
        };
        let mut owner = Guarded { chain: None, alarm };
        owner.chain = Some(open(&heartbeat)?);
        owner.disarm();
        use_chain(&mut owner)
    })
}

impl Guarded {
    fn arm(&self, op: &'static str, started: Instant, threshold: Duration) {
        let _ = self
            .alarm
            .try_send(Some(WatchItem::new(op, started, threshold)));
    }

    fn disarm(&self) {
        let _ = self.alarm.try_send(None);
    }

    pub(super) fn shutdown(&mut self) {
        self.arm("shutdown", Instant::now(), DEADLINE);
    }

    pub(super) fn call<T>(
        &mut self,
        start: Instant,
        job: impl FnOnce(&mut Replay) -> Result<T>,
    ) -> Result<T> {
        self.call_with_deadline(start, DEADLINE, job)
    }

    pub(super) fn call_with_deadline<T>(
        &mut self,
        start: Instant,
        threshold: Duration,
        job: impl FnOnce(&mut Replay) -> Result<T>,
    ) -> Result<T> {
        self.arm("owner_call", start, threshold);
        let result = job(self.chain.as_mut().ok_or("closed owner")?);
        self.disarm();
        result
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.shutdown();
        drop(self.chain.take());
        self.disarm();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_op_is_non_fatal_and_completes() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-watch-nonfatal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ran = run_with_boot(
            Duration::from_millis(20),
            |hb| {
                thread::sleep(Duration::from_millis(35));
                hb.beat();
                Replay::regtest(&path, 1_780_000_000)
            },
            |guard| {
                guard.call_with_deadline(Instant::now(), Duration::from_millis(15), |c| {
                    thread::sleep(Duration::from_millis(30));
                    let _ = c.position()?;
                    Ok(())
                })
            },
        );
        assert!(ran.is_ok(), "slow op must not abort: {ran:?}");
        let _ = std::fs::remove_dir_all(path);
    }
}
