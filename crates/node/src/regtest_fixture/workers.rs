use crate::{Result, btc, db, sc};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use subcoin_crypto::Sha256d as Hashing;

const MAX_VALIDATION: usize = 2;
const MAX_WRITE: usize = 1;
const MAX_QUERY: usize = 32;
pub(crate) const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(2);
pub(crate) const SHUTDOWN_EXIT_CODE: i32 = 75;

pub(crate) enum Completion {
    Pinned,
    Event(Box<sc::Event>),
    Query(Box<(sc::QueryPlan, sc::SnapshotReply)>),
    Failed(sc::Fault),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pool {
    Validation,
    Write,
    Query,
}

impl Pool {
    fn index(self) -> usize {
        match self {
            Self::Validation => 0,
            Self::Write => 1,
            Self::Query => 2,
        }
    }

    fn limit(self) -> usize {
        match self {
            Self::Validation => MAX_VALIDATION,
            Self::Write => MAX_WRITE,
            Self::Query => MAX_QUERY,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Validation => "validation",
            Self::Write => "write",
            Self::Query => "query",
        }
    }

    fn short(self) -> &'static str {
        match self {
            Self::Validation => "val",
            Self::Write => "wr",
            Self::Query => "qry",
        }
    }
}

enum PanicFallback {
    Read(Box<btc::Need>),
    Persist(sc::Ticket),
    Failed(sc::Fault),
}

// The worker owns the SQLite snapshot until teardown. Dropping cmd cancels the read.
enum PinState {
    Pinning {
        ready: mpsc::Receiver<()>,
        cmd: mpsc::Sender<()>,
    },
    Held {
        cmd: mpsc::Sender<()>,
    },
}

struct Task {
    pool: Pool,
    handle: JoinHandle<Completion>,
    on_panic: PanicFallback,
    pin: Option<PinState>,
}

fn map_store_fault(err: db::StoreError) -> sc::Fault {
    match err {
        db::StoreError::Fault(fault) => fault,
        db::StoreError::RolledBack(err) => map_store_fault(*err),
        db::StoreError::Uncertain => sc::Fault::Fenced,
        db::StoreError::Sql(_) | db::StoreError::Io(_) => sc::Fault::Unavailable,
    }
}

pub(crate) struct Workers {
    pub(crate) shutdown_start: Arc<OnceLock<Instant>>,
    store: Arc<db::Store>,
    tasks: BTreeMap<u64, Task>,
    busy: [usize; 3],
    #[cfg(test)]
    pub(crate) delay_pin: Option<mpsc::Receiver<()>>,
    #[cfg(test)]
    pub(crate) delay_read: Option<mpsc::Receiver<()>>,
    #[cfg(test)]
    pub(crate) before_read: Option<mpsc::Sender<u64>>,
}

impl Workers {
    pub(crate) fn new(store: Arc<db::Store>) -> Result<Self> {
        Ok(Self {
            store,
            shutdown_start: Arc::default(),
            tasks: BTreeMap::new(),
            busy: [0; 3],
            #[cfg(test)]
            delay_pin: None,
            #[cfg(test)]
            delay_read: None,
            #[cfg(test)]
            before_read: None,
        })
    }

    #[allow(clippy::boxed_local)]
    pub(crate) fn start(&mut self, id: u64, job: Box<sc::ValidationJob>) -> Result<()> {
        self.spawn_task(
            id,
            Pool::Validation,
            PanicFallback::Failed(sc::Fault::Unavailable),
            move || {
                let done = (*job).run(&Hashing);
                Completion::Event(Box::new(sc::Event::Done(Box::new(done))))
            },
        )
    }

    #[allow(clippy::boxed_local)]
    pub(crate) fn read(&mut self, id: u64, p: Box<sc::ReadPlan>) -> Result<()> {
        let store = Arc::clone(&self.store);
        let fallback_need = Box::new(p.need().clone());
        #[cfg(test)]
        let (delay, signal) = (self.delay_read.take(), self.before_read.take());
        self.spawn_task(
            id,
            Pool::Validation,
            PanicFallback::Read(fallback_need),
            move || {
                let request = p.need().clone();
                let active = match store.pin_validation(*p).and_then(|h| {
                    #[cfg(test)]
                    {
                        if let Some(sender) = signal {
                            sender.send(id).unwrap();
                        }
                        if let Some(rx) = delay {
                            rx.recv_timeout(Duration::from_secs(5)).unwrap();
                        }
                    }
                    h.finish()
                }) {
                    Ok(read) if read.request == request => read,
                    Ok(_) | Err(_) => sc::ActiveRead {
                        request,
                        coins: None,
                    },
                };
                Completion::Event(Box::new(sc::Event::Read(active)))
            },
        )
    }

    #[allow(clippy::boxed_local)]
    pub(crate) fn persist(&mut self, id: u64, p: Box<sc::Write>) -> Result<()> {
        let store = Arc::clone(&self.store);
        let ticket = p.ticket();
        self.spawn_task(id, Pool::Write, PanicFallback::Persist(ticket), move || {
            let event = match store.persist(*p) {
                Ok(receipt) if receipt.ticket == ticket => sc::Event::Durable(receipt),
                Ok(_) | Err(_) => sc::Event::Uncertain(ticket),
            };
            Completion::Event(Box::new(event))
        })
    }

    pub(crate) fn pin(&mut self, id: u64, q: sc::QueryPlan) -> Result<()> {
        let store = Arc::clone(&self.store);
        #[cfg(test)]
        let delay = self.delay_pin.take();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        self.spawn_task_with_pin(
            id,
            Pool::Query,
            PanicFallback::Failed(sc::Fault::Unavailable),
            Some(PinState::Pinning {
                ready: ready_rx,
                cmd: cmd_tx,
            }),
            move || {
                #[cfg(test)]
                if let Some(rx) = delay {
                    rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                let handle = match store.pin(q) {
                    Ok(h) => h,
                    Err(e) => return Completion::Failed(map_store_fault(e)),
                };
                if ready_tx.send(()).is_err() {
                    drop(handle);
                    return Completion::Failed(sc::Fault::Expired);
                }
                drop(ready_tx);
                match cmd_rx.recv() {
                    Ok(()) => match handle.finish() {
                        Ok(result) => Completion::Query(Box::new(result)),
                        Err(e) => Completion::Failed(map_store_fault(e)),
                    },
                    Err(_) => {
                        drop(handle);
                        Completion::Failed(sc::Fault::Expired)
                    }
                }
            },
        )
    }

    pub(crate) fn finish(&mut self, id: u64) -> Result<()> {
        let Some(task) = self.tasks.get_mut(&id) else {
            return Err(format!("unknown query worker {id}").into());
        };
        let Some(PinState::Held { cmd }) = task.pin.take() else {
            return Err(format!("query worker {id} is not held").into());
        };
        let _ = cmd.send(());
        Ok(())
    }

    pub(crate) fn cancel_pin(&mut self, id: u64) {
        if let Some(task) = self.tasks.get_mut(&id) {
            task.pin = None;
        }
    }

    pub(crate) fn poll(&mut self) -> Result<Option<(u64, Completion)>> {
        if let Some(id) = self
            .tasks
            .iter()
            .find_map(|(&id, task)| task.handle.is_finished().then_some(id))
        {
            let (completion, _) = self.reap(id);
            return Ok(Some((id, completion)));
        }
        for (&id, task) in &mut self.tasks {
            let status = match &task.pin {
                Some(PinState::Pinning { ready, .. }) => ready.try_recv(),
                _ => continue,
            };
            match status {
                Ok(()) => {
                    if let Some(PinState::Pinning { cmd, .. }) = task.pin.take() {
                        task.pin = Some(PinState::Held { cmd });
                    }
                    return Ok(Some((id, Completion::Pinned)));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    task.pin = None;
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn shutdown(mut self) -> Result<()> {
        if self.drain(SHUTDOWN_TIMEOUT) {
            return Err("worker panicked during shutdown".into());
        }
        Ok(())
    }

    fn spawn_task<F>(&mut self, id: u64, pool: Pool, on_panic: PanicFallback, work: F) -> Result<()>
    where
        F: FnOnce() -> Completion + Send + 'static,
    {
        self.spawn_task_with_pin(id, pool, on_panic, None, work)
    }

    fn spawn_task_with_pin<F>(
        &mut self,
        id: u64,
        pool: Pool,
        on_panic: PanicFallback,
        pin: Option<PinState>,
        work: F,
    ) -> Result<()>
    where
        F: FnOnce() -> Completion + Send + 'static,
    {
        if self.tasks.contains_key(&id) {
            return Err(format!("duplicate worker task id {id}").into());
        }
        let idx = pool.index();
        if self.busy[idx] >= pool.limit() {
            return Err(format!("{} worker pool busy", pool.name()).into());
        }
        let name = format!("sc-{}-{id}", pool.short());
        let handle = thread::Builder::new()
            .name(name)
            .spawn(work)
            .map_err(|e| format!("{e:?}"))?;
        self.busy[idx] += 1;
        self.tasks.insert(
            id,
            Task {
                pool,
                handle,
                on_panic,
                pin,
            },
        );
        Ok(())
    }

    fn reap(&mut self, id: u64) -> (Completion, bool) {
        let Some(task) = self.tasks.remove(&id) else {
            return (Completion::Failed(sc::Fault::Unavailable), true);
        };
        drop(task.pin);
        let joined = task.handle.join();
        let idx = task.pool.index();
        self.busy[idx] = self.busy[idx].saturating_sub(1);
        match joined {
            Ok(completion) => (completion, false),
            Err(_) => {
                let fallback = match task.on_panic {
                    PanicFallback::Read(request) => {
                        Completion::Event(Box::new(sc::Event::Read(sc::ActiveRead {
                            request: *request,
                            coins: None,
                        })))
                    }
                    PanicFallback::Persist(ticket) => {
                        Completion::Event(Box::new(sc::Event::Uncertain(ticket)))
                    }
                    PanicFallback::Failed(fault) => Completion::Failed(fault),
                };
                (fallback, true)
            }
        }
    }

    fn drain(&mut self, timeout: Duration) -> bool {
        let start = *self.shutdown_start.get_or_init(Instant::now);
        for task in self.tasks.values_mut() {
            task.pin = None;
        }
        if !self.tasks.is_empty() {
            self.store.interrupt_writer();
        }
        let mut panicked = false;
        while !self.tasks.is_empty() {
            let finished: Vec<u64> = self
                .tasks
                .iter()
                .filter_map(|(&id, task)| task.handle.is_finished().then_some(id))
                .collect();
            if !finished.is_empty() {
                for id in finished {
                    if self.reap(id).1 {
                        panicked = true;
                    }
                }
                continue;
            }
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                std::process::exit(SHUTDOWN_EXIT_CODE);
            }
            let wait = timeout.saturating_sub(elapsed).min(SHUTDOWN_POLL_INTERVAL);
            thread::sleep(wait);
        }
        panicked
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        if !self.tasks.is_empty() {
            let _ = self.drain(SHUTDOWN_TIMEOUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeSet,
        env, fs,
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc,
        },
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = env::temp_dir().join(format!("subcoin-workers-{pid}-{seq}"));
            assert!(!path.try_exists().unwrap());
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_workers() -> (TempDir, Workers) {
        let dir = TempDir::new();
        let (store, _, _) = db::Store::create(&dir.0).expect("create test store");
        let workers = Workers::new(Arc::new(store)).expect("create workers");
        (dir, workers)
    }

    fn spawn_blocked(
        workers: &mut Workers,
        id: u64,
        pool: Pool,
        releases: &mut Vec<mpsc::Sender<()>>,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        workers.spawn_task(
            id,
            pool,
            PanicFallback::Failed(sc::Fault::Busy),
            move || {
                let _ = rx.recv();
                Completion::Failed(sc::Fault::Busy)
            },
        )?;
        releases.push(tx);
        Ok(())
    }

    fn poll_next(workers: &mut Workers) -> (u64, Completion) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(done) = workers.poll().expect("poll") {
                return done;
            }
            assert!(Instant::now() < deadline, "timed out waiting for worker");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn pool_bounds_and_isolation() {
        let (_dir, mut workers) = test_workers();
        let mut releases = Vec::new();

        for id in 1..=2 {
            spawn_blocked(&mut workers, id, Pool::Validation, &mut releases).expect("validation");
        }
        assert!(spawn_blocked(&mut workers, 100, Pool::Validation, &mut releases).is_err());

        spawn_blocked(&mut workers, 3, Pool::Write, &mut releases).expect("write");
        assert!(spawn_blocked(&mut workers, 101, Pool::Write, &mut releases).is_err());

        for id in 10..42 {
            spawn_blocked(&mut workers, id, Pool::Query, &mut releases).expect("query");
        }
        assert!(spawn_blocked(&mut workers, 102, Pool::Query, &mut releases).is_err());

        assert!(workers.poll().expect("nonblocking poll").is_none());
        drop(releases);

        let mut seen = BTreeSet::new();
        for _ in 0..35 {
            let (id, _) = poll_next(&mut workers);
            assert!(seen.insert(id));
        }
        assert_eq!(workers.busy, [0, 0, 0]);
        assert!(workers.poll().expect("empty poll").is_none());
        workers.shutdown().expect("shutdown");
    }

    #[test]
    fn duplicate_id_rejected_across_pools() {
        let (_dir, mut workers) = test_workers();
        let mut releases = Vec::new();

        spawn_blocked(&mut workers, 7, Pool::Validation, &mut releases).expect("first");
        assert!(spawn_blocked(&mut workers, 7, Pool::Validation, &mut releases).is_err());
        assert!(spawn_blocked(&mut workers, 7, Pool::Write, &mut releases).is_err());
        assert!(spawn_blocked(&mut workers, 7, Pool::Query, &mut releases).is_err());

        drop(releases);
        let (id, _) = poll_next(&mut workers);
        assert_eq!(id, 7);

        workers
            .spawn_task(
                7,
                Pool::Write,
                PanicFallback::Failed(sc::Fault::Busy),
                || Completion::Failed(sc::Fault::Busy),
            )
            .expect("id reusable after join");
        let (id, _) = poll_next(&mut workers);
        assert_eq!(id, 7);
        workers.shutdown().expect("shutdown");
    }

    #[test]
    fn busy_count_held_until_join() {
        let (_dir, mut workers) = test_workers();
        workers
            .spawn_task(
                1,
                Pool::Write,
                PanicFallback::Failed(sc::Fault::Busy),
                || Completion::Failed(sc::Fault::Busy),
            )
            .expect("spawn write");

        let deadline = Instant::now() + Duration::from_secs(2);
        while !workers.tasks[&1].handle.is_finished() {
            assert!(Instant::now() < deadline, "worker did not finish");
            thread::sleep(Duration::from_millis(1));
        }

        let err = workers.spawn_task(
            2,
            Pool::Write,
            PanicFallback::Failed(sc::Fault::Busy),
            || Completion::Failed(sc::Fault::Busy),
        );
        assert!(err.is_err());

        let (id, completion) = workers.poll().expect("poll").expect("ready");
        assert_eq!(id, 1);
        assert!(matches!(completion, Completion::Failed(sc::Fault::Busy)));
        assert_eq!(workers.busy[Pool::Write.index()], 0);

        workers
            .spawn_task(
                2,
                Pool::Write,
                PanicFallback::Failed(sc::Fault::Busy),
                || Completion::Failed(sc::Fault::Busy),
            )
            .expect("slot released after join");
        let (id, _) = poll_next(&mut workers);
        assert_eq!(id, 2);
        workers.shutdown().expect("shutdown");
    }

    #[test]
    fn panic_releases_slot_without_propagating() {
        let (_dir, mut workers) = test_workers();
        workers
            .spawn_task(
                9,
                Pool::Query,
                PanicFallback::Failed(sc::Fault::Unavailable),
                || panic!("simulated worker panic"),
            )
            .expect("spawn panicking task");

        let (id, completion) = poll_next(&mut workers);
        assert_eq!(id, 9);
        assert!(matches!(
            completion,
            Completion::Failed(sc::Fault::Unavailable)
        ));
        assert_eq!(workers.busy[Pool::Query.index()], 0);
        workers.shutdown().expect("shutdown");
    }

    #[test]
    fn shutdown_joins_in_flight_worker() {
        let (_dir, mut workers) = test_workers();
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        workers
            .spawn_task(
                1,
                Pool::Query,
                PanicFallback::Failed(sc::Fault::Busy),
                move || {
                    thread::sleep(Duration::from_millis(30));
                    flag.store(true, Ordering::Release);
                    Completion::Failed(sc::Fault::Busy)
                },
            )
            .expect("spawn");

        workers.shutdown().expect("shutdown");
        assert!(done.load(Ordering::Acquire));
    }

    #[test]
    fn drop_joins_in_flight_worker() {
        let (_dir, mut workers) = test_workers();
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        workers
            .spawn_task(
                1,
                Pool::Query,
                PanicFallback::Failed(sc::Fault::Busy),
                move || {
                    thread::sleep(Duration::from_millis(30));
                    flag.store(true, Ordering::Release);
                    Completion::Failed(sc::Fault::Busy)
                },
            )
            .expect("spawn");

        drop(workers);
        assert!(done.load(Ordering::Acquire));
    }
}

#[cfg(test)]
mod supervisor {
    use super::super::NOW;
    use super::*;
    use std::{env, fs, path::PathBuf, process::Command, sync::mpsc};

    fn child(dir: PathBuf) {
        let (store, boot, image) = db::Store::create(&dir).unwrap();
        let (mut state, opening) = sc::State::open(&Hashing, boot, image, NOW).unwrap();
        assert!(matches!(opening, sc::Effect::Idle));
        let mut e = state.step(
            &Hashing,
            sc::Event::Submit {
                bytes: include_bytes!("../../../../fixtures/regtest/plain/c001.bin").to_vec(),
                now: NOW,
            },
        );
        for _ in 0..3 {
            let event = match e {
                sc::Effect::Validate(j) => sc::Event::Done(Box::new(j.run(&Hashing))),
                sc::Effect::Read(p) => {
                    sc::Event::Read(store.pin_validation(*p).unwrap().finish().unwrap())
                }
                _ => panic!("expected a validation step"),
            };
            e = state.step(&Hashing, event);
        }
        let sc::Effect::Persist(w) = e else {
            panic!("reserve")
        };
        let store = Arc::new(store);
        let mut workers = Workers::new(store.clone()).unwrap();
        let (tx, rx) = mpsc::channel();
        workers
            .spawn_task(
                1,
                Pool::Write,
                PanicFallback::Persist(w.ticket()),
                move || {
                    let r = store.persist(*w).unwrap();
                    assert_eq!(r.result, sc::ResultKind::Reserved);
                    fs::File::create_new(dir.join("reserved")).unwrap();
                    tx.send(()).unwrap();
                    loop {
                        thread::park();
                    }
                },
            )
            .unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        workers.shutdown().unwrap();
        panic!("returned with writer still alive");
    }

    #[test]
    fn unjoined_writer_forces_process_exit() {
        const VAR: &str = "SUBCOIN_TEST_STALLED_PROCESS";
        if let Some(dir) = env::var_os(VAR) {
            child(dir.into());
            return;
        }
        let dir = env::temp_dir().join(format!("subcoin-exclusive-{}", std::process::id()));
        assert!(!dir.try_exists().unwrap());
        let mut process = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "regtest_fixture::workers::supervisor::unjoined_writer_forces_process_exit",
            ])
            .env(VAR, &dir)
            .spawn()
            .unwrap();
        let start = Instant::now();
        let mut refused = false;
        let status = loop {
            if let Some(status) = process.try_wait().unwrap() {
                break status;
            }
            if !refused && dir.join("reserved").is_file() {
                match db::Store::open(&dir) {
                    Err(db::StoreError::Fault(sc::Fault::Busy)) => refused = true,
                    _ => {
                        let _ = process.kill();
                        let _ = process.wait();
                        panic!("replacement was not excluded");
                    }
                }
            }
            if start.elapsed() > Duration::from_secs(12) {
                let _ = process.kill();
                let _ = process.wait();
                panic!("shutdown timeout was not enforced");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert!(refused && start.elapsed() >= Duration::from_secs(5));
        assert_eq!(status.code(), Some(75));
        let (store, boot, image) = db::Store::open(&dir).unwrap();
        assert_eq!(image.generation, 1);
        let pending = image.journal.pending.unwrap();
        let (mut state, initial) = sc::State::open(&Hashing, boot, image, NOW).unwrap();
        let sc::Effect::Persist(cancel) = initial else {
            panic!("no cancellation")
        };
        assert_eq!(cancel.ticket().request, pending);
        let r = store.persist(*cancel).unwrap();
        assert!(
            matches!(state.step(&Hashing,sc::Event::Durable(r)),sc::Effect::Reply(sc::Reply::Committed(o)) if o.kind==sc::Kind::Cancel)
        );
        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }
}
