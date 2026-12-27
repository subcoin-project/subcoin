//! Supervise local owner work, including teardown, independently of the socket workers.
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread,
    time::{Duration, Instant},
};
use subcoin_node::{Result, direct::Replay};

pub(super) const DEADLINE: Duration = Duration::from_secs(5);

// Cold validation may replay the entire retained history. Progress beats
// extend this hang budget during recovery; a genuine hang still exits 75.
pub(super) const BOOT_DEADLINE: Duration = Duration::from_secs(120);

/// Generous hang budget for a buffered `checkpoint_coins()` flush.
pub(super) const CHECKPOINT_DEADLINE: Duration = Duration::from_secs(120);

fn monitor(rx: Receiver<Option<Instant>>, first: Instant) {
    let mut until = Some(first);
    loop {
        until = match until {
            None => match rx.recv() {
                Ok(next) => next,
                Err(_) => return,
            },
            Some(end) => match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(next) => next,
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    std::process::exit(75)
                }
            },
        };
    }
}

pub(super) struct Guarded {
    chain: Option<Replay>,
    alarm: SyncSender<Option<Instant>>,
    until: Option<Instant>,
}

/// Resets the boot hang timer on recovery progress. Each `beat` extends both
/// the monitor deadline and the recorded boot deadline; a genuine hang still exits `75`.
pub(super) struct Heartbeat {
    alarm: SyncSender<Option<Instant>>,
    deadline: Duration,
    latest: std::cell::Cell<Instant>,
}

impl Heartbeat {
    pub(super) fn beat(&self) {
        let next = Instant::now() + self.deadline;
        self.latest.set(next);
        let _ = self.alarm.send(Some(next));
    }
}

pub(super) fn run(
    open: impl FnOnce() -> Result<Replay>,
    use_chain: impl FnOnce(&mut Guarded) -> Result<()>,
) -> Result<()> {
    run_with_boot(BOOT_DEADLINE, |_| open(), use_chain)
}

pub(super) fn run_with_boot(
    boot_deadline: Duration,
    open: impl FnOnce(&Heartbeat) -> Result<Replay>,
    use_chain: impl FnOnce(&mut Guarded) -> Result<()>,
) -> Result<()> {
    thread::scope(|scope| {
        let (alarm, rx) = mpsc::sync_channel(2);
        let boot = Instant::now() + boot_deadline;
        thread::Builder::new()
            .name("subcoind-watch".into())
            .spawn_scoped(scope, move || monitor(rx, boot))
            .map_err(|e| format!("watchdog: {e}"))?;
        let heartbeat = Heartbeat {
            alarm: alarm.clone(),
            deadline: boot_deadline,
            latest: std::cell::Cell::new(boot),
        };
        let mut owner = Guarded {
            chain: None,
            alarm,
            until: Some(boot),
        };
        owner.chain = Some(open(&heartbeat)?);
        owner.until = Some(heartbeat.latest.get());
        owner.update(None);
        use_chain(&mut owner)
    })
}

impl Guarded {
    fn update(&mut self, next: Option<Instant>) {
        if self.until.is_some_and(|end| Instant::now() >= end)
            || next.is_some_and(|end| Instant::now() >= end)
            || self.alarm.send(next).is_err()
        {
            std::process::exit(75);
        }
        self.until = next;
    }

    pub(super) fn shutdown(&mut self) {
        if self.until.is_none() {
            self.update(Some(Instant::now() + DEADLINE));
        }
    }

    pub(super) fn supervise<T>(
        &mut self,
        deadline: Duration,
        work: impl FnOnce() -> T,
    ) -> Result<T> {
        if self.until.is_some() {
            return Err("native owner stopping".into());
        }
        self.update(Some(Instant::now() + deadline));
        let value = work();
        self.update(None);
        Ok(value)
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
        deadline: Duration,
        job: impl FnOnce(&mut Replay) -> Result<T>,
    ) -> Result<T> {
        if self.until.is_some() {
            return Err("native owner stopping".into());
        }
        self.update(Some(start + deadline));
        let result = job(self.chain.as_mut().ok_or("closed owner")?)?;
        self.update(None);
        Ok(result)
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.shutdown();
        drop(self.chain.take());
        self.update(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    const CHILD_ENV: &str = "SUBCOIN_WATCH_TEST_CHILD";

    #[test]
    fn watchdog_child() {
        let Ok(action) = std::env::var(CHILD_ENV) else {
            return;
        };
        thread::scope(|scope| {
            let (alarm, rx) = mpsc::sync_channel(2);
            scope.spawn(move || monitor(rx, Instant::now() + BOOT_DEADLINE));
            alarm.send(None).unwrap();
            let mut guard = Guarded {
                chain: None,
                alarm,
                until: None,
            };
            guard.shutdown();
            if action == "miss" {
                // Model a stuck join while keeping the sender alive.
                thread::sleep(DEADLINE + Duration::from_secs(2));
                std::process::exit(70);
            }
            drop(guard);
        });
    }

    fn run_child(action: &str, expected: i32) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("watch::tests::watchdog_child")
            .env(CHILD_ENV, action)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let bound = Instant::now() + DEADLINE + Duration::from_secs(5);
        let status = loop {
            match child.try_wait().unwrap() {
                Some(status) => break status,
                None if Instant::now() >= bound => {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("watchdog child timed out: {action}")
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        };
        assert_eq!(status.code(), Some(expected), "watchdog child: {action}");
    }

    #[test]
    fn watchdog_missed_deadline_exits_75() {
        run_child("miss", 75);
    }

    #[test]
    fn watchdog_disarm_returns() {
        run_child("disarm", 0);
    }
}
