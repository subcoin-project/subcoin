use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use crate::{Result, btc, hex, sc};

const PROFILE: &str = "regtest-v31-plain";
const MAX_ROWS: u64 = 32_768;
const MAX_TOKEN_BYTES: usize = 256;
const MAX_LINE_BYTES: usize = 1_024;
const MAX_TOTAL_BYTES: u64 = MAX_ROWS * 1_024;
use crate::{
    db,
    workers::{SHUTDOWN_EXIT_CODE, SHUTDOWN_POLL_INTERVAL, SHUTDOWN_TIMEOUT},
};
use std::sync::{Arc, OnceLock};

pub(crate) struct Trace {
    tx: Option<mpsc::SyncSender<String>>,
    // Keep the directory exclusive until both the workers and trace have drained.
    store: Option<Arc<db::Store>>,
    shutdown_start: Arc<OnceLock<Instant>>,
    handle: Option<JoinHandle<Result<()>>>,
    rows: u64,
    bytes: u64,
    failed: bool,
}

impl Trace {
    pub(crate) fn attach(&mut self, store: Arc<db::Store>, start: Arc<OnceLock<Instant>>) {
        self.store = Some(store);
        self.shutdown_start = start;
    }
    pub(crate) fn create(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("{e:?}"))?;
        Self::from_writer(BufWriter::new(file))
    }

    fn from_writer<W: Write + Send + 'static>(writer: W) -> Result<Self> {
        let queue_cap = usize::try_from(MAX_ROWS).map_err(|e| format!("{e:?}"))?;
        let (tx, rx) = mpsc::sync_channel(queue_cap);
        let handle = thread::Builder::new()
            .name("sc-trace".to_owned())
            .spawn(move || run_writer(writer, rx))
            .map_err(|e| format!("{e:?}"))?;
        Ok(Self {
            tx: Some(tx),
            store: None,
            shutdown_start: Arc::default(),
            handle: Some(handle),
            rows: 0,
            bytes: 0,
            failed: false,
        })
    }

    pub(crate) fn row(
        &mut self,
        op: u64,
        event: &str,
        digest: btc::Hash,
        before: (u64, sc::Tip),
        after: (u64, sc::Tip),
        detail: &str,
    ) -> Result<()> {
        if self.failed {
            return Err("trace writer previously failed".to_owned());
        }
        validate_token("event", event)?;
        validate_token("detail", detail)?;

        let index = self
            .rows
            .checked_add(1)
            .filter(|&n| n <= MAX_ROWS)
            .ok_or_else(|| "trace row limit exceeded".to_owned())?;

        let line = format!(
            "{index}\t{op}\t{event}\t{}\t{}\t{}\t{}\t{}\t{PROFILE}\t{detail}\n",
            hex(&digest),
            before.0,
            hex(&before.1.hash),
            after.0,
            hex(&after.1.hash),
        );

        if line.len() > MAX_LINE_BYTES {
            return Err("trace line size limit exceeded".to_owned());
        }
        let line_len = u64::try_from(line.len()).map_err(|e| format!("{e:?}"))?;
        let next_bytes = self
            .bytes
            .checked_add(line_len)
            .filter(|&n| n <= MAX_TOTAL_BYTES)
            .ok_or_else(|| "trace total size limit exceeded".to_owned())?;

        let Some(tx) = self.tx.as_ref() else {
            self.failed = true;
            return Err("trace sink disconnected".to_owned());
        };
        match tx.try_send(line) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                return Err("trace queue full".to_owned());
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.failed = true;
                return Err("trace sink disconnected".to_owned());
            }
        }
        self.rows = index;
        self.bytes = next_bytes;
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        let writer_result = self.drain();
        if let Err(err) = writer_result {
            self.failed = true;
            return Err(err);
        }
        if self.failed {
            return Err("trace writer previously failed".to_owned());
        }
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        drop(self.tx.take());
        let Some(handle) = self.handle.take() else {
            return Ok(());
        };
        let start = self.shutdown_start.get_or_init(Instant::now);
        let store = &mut self.store;
        // SQLite can checkpoint on last close. Keep that close under the same deadline.
        thread::scope(|scope| {
            let cleanup = thread::Builder::new()
                .name("sc-close".into())
                .spawn_scoped(scope, move || {
                    let result = handle.join();
                    drop(store.take());
                    result.unwrap_or_else(|_| Err("trace writer panicked".into()))
                })
                .unwrap_or_else(|_| std::process::exit(SHUTDOWN_EXIT_CODE));
            while !cleanup.is_finished() {
                let elapsed = start.elapsed();
                if elapsed >= SHUTDOWN_TIMEOUT {
                    std::process::exit(SHUTDOWN_EXIT_CODE);
                }
                thread::sleep((SHUTDOWN_TIMEOUT - elapsed).min(SHUTDOWN_POLL_INTERVAL));
            }
            cleanup
                .join()
                .unwrap_or_else(|_| Err("store cleanup panicked".into()))
        })
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        let _ = self.drain();
    }
}

fn run_writer<W: Write>(mut writer: W, rx: mpsc::Receiver<String>) -> Result<()> {
    while let Ok(line) = rx.recv() {
        if let Err(e) = writer.write_all(line.as_bytes()) {
            drop(rx);
            return Err(format!("{e:?}"));
        }
    }
    writer.flush().map_err(|e| format!("{e:?}"))
}

fn validate_token(name: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(format!("trace {name} must not be empty"));
    }
    if value.len() > MAX_TOKEN_BYTES {
        return Err(format!("trace {name} exceeds max length"));
    }
    if !value.as_bytes().iter().all(u8::is_ascii_graphic) {
        return Err(format!("trace {name} must be ASCII graphic"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    struct TempPath(PathBuf);

    impl TempPath {
        fn unique(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let name = format!("subcoin-observe-{label}-{pid}-{id}.tsv");
            let path = std::env::temp_dir().join(name);
            assert!(!path.try_exists().unwrap());
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn tip(byte: u8, height: u32) -> sc::Tip {
        sc::Tip {
            hash: [byte; 32],
            height,
            work: [u64::from(height), 0, 0, 0],
        }
    }

    fn wait_writer_exit(trace: &Trace) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !trace.handle.as_ref().unwrap().is_finished() {
            assert!(Instant::now() < deadline, "observer thread did not exit");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn exact_format_and_sequence() {
        let temp = TempPath::unique("format");
        let mut trace = Trace::create(temp.path()).expect("create trace");
        let t0 = tip(0x00, 0);
        let t1 = tip(0x11, 1);
        let t2 = tip(0x22, 2);
        let op2 = u64::MAX;

        let r1 = trace.row(0, "submit", [0x01; 32], (0, t0), (1, t1), "accepted");
        assert!(r1.is_ok());
        let r2 = trace.row(op2, "commit", [0xab; 32], (1, t1), (2, t2), "height=2");
        assert!(r2.is_ok());
        trace.finish().expect("finish trace");

        let got = fs::read_to_string(temp.path()).expect("read trace");
        let h00 = "00".repeat(32);
        let h01 = "01".repeat(32);
        let h11 = "11".repeat(32);
        let h22 = "22".repeat(32);
        let hab = "ab".repeat(32);
        let p = "regtest-v31-plain";
        let row1 = format!("1\t0\tsubmit\t{h01}\t0\t{h00}\t1\t{h11}\t{p}\taccepted\n");
        let row2 = format!("2\t{op2}\tcommit\t{hab}\t1\t{h11}\t2\t{h22}\t{p}\theight=2\n");
        assert_eq!(got, format!("{row1}{row2}"));
        for line in got.lines() {
            assert_eq!(line.split('\t').count(), 10);
        }
    }

    #[test]
    fn refuses_overwrite_existing_file() {
        let temp = TempPath::unique("no-overwrite");
        File::create_new(temp.path())
            .unwrap()
            .write_all(b"existing\n")
            .unwrap();

        assert!(Trace::create(temp.path()).is_err());
        let after = fs::read_to_string(temp.path()).expect("read existing file");
        assert_eq!(after, "existing\n");
    }

    #[test]
    fn rejects_malformed_fields_without_advancing_sequence() {
        let temp = TempPath::unique("malformed");
        let mut trace = Trace::create(temp.path()).expect("create trace");
        let t0 = tip(0, 0);
        let oversized = "a".repeat(MAX_TOKEN_BYTES + 1);

        for bad in ["", "has space", "has\ttab", "has\nlf", "has\rcr"] {
            assert!(trace.row(1, bad, [2; 32], (0, t0), (0, t0), "ok").is_err());
            assert!(trace.row(1, "ev", [2; 32], (0, t0), (0, t0), bad).is_err());
        }
        for bad in ["\x1f", "\x7f", "\0", "\u{00e9}", oversized.as_str()] {
            assert!(trace.row(1, bad, [2; 32], (0, t0), (0, t0), "ok").is_err());
            assert!(trace.row(1, "ev", [2; 32], (0, t0), (0, t0), bad).is_err());
        }

        let valid = trace.row(7, "ok", [3; 32], (0, t0), (0, t0), "clean");
        assert!(valid.is_ok());
        trace.finish().expect("finish trace");

        let got = fs::read_to_string(temp.path()).expect("read trace");
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("1\t7\tok\t"));
    }

    #[test]
    fn enforces_row_and_size_bounds() {
        let t0 = tip(0, 0);
        let temp = TempPath::unique("row-bound");
        let mut trace = Trace::create(temp.path()).expect("create trace");
        trace.rows = MAX_ROWS - 1;
        let last = trace.row(9, "last", [4; 32], (0, t0), (0, t0), "ok");
        assert!(last.is_ok());
        let over = trace.row(10, "over", [4; 32], (0, t0), (0, t0), "ok");
        assert!(over.is_err());
        trace.finish().expect("finish trace");

        let got = fs::read_to_string(temp.path()).expect("read trace");
        assert_eq!(got.lines().count(), 1);
        assert!(got.starts_with("32768\t9\tlast\t"));

        let temp_bytes = TempPath::unique("byte-bound");
        let mut trace = Trace::create(temp_bytes.path()).expect("create trace");
        trace.bytes = MAX_TOTAL_BYTES - 10;
        let over_bytes = trace.row(1, "over", [5; 32], (0, t0), (0, t0), "ok");
        assert!(over_bytes.is_err());
        trace.finish().expect("finish trace");

        let got = fs::read_to_string(temp_bytes.path()).expect("read trace");
        assert!(got.is_empty());
    }

    #[test]
    fn nonblocking_enqueue_while_sink_stalled_then_flushes() {
        struct StallSink {
            entered: Option<mpsc::Sender<()>>,
            release: Option<mpsc::Receiver<()>>,
            output: Arc<Mutex<(Vec<u8>, bool)>>,
        }

        impl Write for StallSink {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if let Some(tx) = self.entered.take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release.take() {
                    rx.recv_timeout(Duration::from_secs(2))
                        .map_err(|_| io::Error::other("stall release timed out"))?;
                }
                self.output.lock().unwrap().0.extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                self.output.lock().unwrap().1 = true;
                Ok(())
            }
        }

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let output = Arc::new(Mutex::new((Vec::new(), false)));
        let mut trace = Trace::from_writer(StallSink {
            entered: Some(entered_tx),
            release: Some(release_rx),
            output: Arc::clone(&output),
        })
        .expect("create trace");

        let t0 = tip(0, 0);
        trace
            .row(1, "first", [1; 32], (0, t0), (0, t0), "a")
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let start = Instant::now();
        trace
            .row(2, "second", [2; 32], (0, t0), (0, t0), "b")
            .unwrap();
        trace
            .row(3, "third", [3; 32], (0, t0), (0, t0), "c")
            .unwrap();
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(output.lock().unwrap().0.is_empty());

        release_tx.send(()).unwrap();
        trace.finish().expect("finish trace");

        let guard = output.lock().unwrap();
        assert!(guard.1);
        let text = String::from_utf8(guard.0.clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("1\t1\tfirst\t"));
        assert!(lines[1].starts_with("2\t2\tsecond\t"));
        assert!(lines[2].starts_with("3\t3\tthird\t"));
    }

    #[test]
    fn writer_error_rejects_disconnected_sink_and_fails_finish() {
        struct FailWriteSink;

        impl Write for FailWriteSink {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("disk full"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut trace = Trace::from_writer(FailWriteSink).expect("create trace");
        let t0 = tip(0, 0);
        trace
            .row(1, "first", [1; 32], (0, t0), (0, t0), "ok")
            .unwrap();
        wait_writer_exit(&trace);

        assert!(
            trace
                .row(2, "second", [2; 32], (0, t0), (0, t0), "ok")
                .is_err()
        );
        assert_eq!(trace.rows, 1);
        assert!(trace.finish().is_err());
    }

    #[test]
    fn flush_error_fails_finish() {
        struct FailFlushSink;

        impl Write for FailFlushSink {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("flush failed"))
            }
        }

        let mut trace = Trace::from_writer(FailFlushSink).expect("create trace");
        let t0 = tip(0, 0);
        trace
            .row(1, "first", [1; 32], (0, t0), (0, t0), "ok")
            .unwrap();
        assert!(trace.finish().is_err());
    }

    #[test]
    fn panicking_sink_disconnects_and_fails_finish() {
        struct PanicSink;

        impl Write for PanicSink {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                panic!("simulated sink panic");
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut trace = Trace::from_writer(PanicSink).expect("create trace");
        let t0 = tip(0, 0);
        trace
            .row(1, "first", [1; 32], (0, t0), (0, t0), "ok")
            .unwrap();
        wait_writer_exit(&trace);

        assert!(
            trace
                .row(2, "second", [2; 32], (0, t0), (0, t0), "ok")
                .is_err()
        );
        assert!(trace.finish().is_err());
    }

    #[test]
    fn drop_flushes_pending_rows_on_error_shutdown() {
        struct DelayedSink {
            delayed: bool,
            output: Arc<Mutex<(Vec<u8>, bool)>>,
        }

        impl Write for DelayedSink {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if !self.delayed {
                    self.delayed = true;
                    thread::sleep(Duration::from_millis(20));
                }
                self.output.lock().unwrap().0.extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                self.output.lock().unwrap().1 = true;
                Ok(())
            }
        }

        let output = Arc::new(Mutex::new((Vec::new(), false)));
        let mut trace = Trace::from_writer(DelayedSink {
            delayed: false,
            output: Arc::clone(&output),
        })
        .expect("create trace");
        let t0 = tip(0, 0);
        trace
            .row(1, "open", [1; 32], (0, t0), (0, t0), "a")
            .unwrap();
        trace
            .row(2, "fence", [2; 32], (0, t0), (0, t0), "b")
            .unwrap();
        drop(trace);

        let guard = output.lock().unwrap();
        assert!(guard.1);
        let text = String::from_utf8(guard.0.clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("1\t1\topen\t"));
        assert!(lines[1].starts_with("2\t2\tfence\t"));
    }
}
