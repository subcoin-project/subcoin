use std::io::{
    self,
    ErrorKind::{self, BrokenPipe, Interrupted, Other},
    Read, Write,
};

use super::{OUTPUT_LEN, run_io};

fn next<T: Copy>(steps: &[Result<T, ErrorKind>], calls: &mut usize) -> io::Result<T> {
    let step = steps.get(*calls).copied().unwrap_or(Err(Other));
    *calls = calls.saturating_add(1);
    step.map_err(io::Error::from)
}

struct Reader<'a>(&'a [Result<&'a [u8], ErrorKind>], usize);
impl Read for Reader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let chunk = next(self.0, &mut self.1)?;
        for (d, &s) in buf.iter_mut().zip(chunk) {
            *d = s;
        }
        Ok(chunk.len().min(buf.len()))
    }
}

#[derive(Default)]
struct Writer<'a> {
    writes: &'a [Result<usize, ErrorKind>],
    flushes: &'a [Result<(), ErrorKind>],
    write_calls: usize,
    flush_calls: usize,
    out: Vec<u8>,
}
impl Write for Writer<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(next(self.writes, &mut self.write_calls)?);
        self.out.extend(buf.iter().take(n).copied());
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        next(self.flushes, &mut self.flush_calls)
    }
}

#[test]
fn short_read_then_hard_error_skips_decide_and_output() {
    let mut r = Reader(&[Ok(&[0x5a; 10]), Err(BrokenPipe), Ok(&[])], 0);
    let mut w = Writer::default();
    let mut calls = 0usize;
    let res = run_io(&mut r, &mut w, |_| {
        calls = calls.saturating_add(1);
        [0u8; OUTPUT_LEN]
    });
    assert_eq!(res.as_ref().err().map(io::Error::kind), Some(BrokenPipe));
    assert_eq!((r.1, calls, w.write_calls, w.flush_calls), (2, 0, 0, 0));
    assert!(w.out.is_empty());
}

#[test]
fn interrupted_io_retries_and_propagates_flush_error() {
    let verdict: [u8; OUTPUT_LEN] = std::array::from_fn(|i| u8::try_from(i).unwrap_or(0));
    let mut r = Reader(
        &[
            Err(Interrupted),
            Ok(&[1, 2]),
            Err(Interrupted),
            Ok(&[3, 4]),
            Ok(&[]),
        ],
        0,
    );
    let mut w = Writer {
        writes: &[
            Err(Interrupted),
            Ok(19),
            Err(Interrupted),
            Ok(21),
            Ok(OUTPUT_LEN),
        ],
        flushes: &[Err(Interrupted), Ok(())],
        ..Writer::default()
    };
    let mut seen = Vec::new();
    let ok = run_io(&mut r, &mut w, |p| {
        seen.extend_from_slice(p);
        verdict
    });
    assert!(ok.is_ok());
    assert_eq!(seen.as_slice(), [1u8, 2, 3, 4].as_slice());
    assert_eq!(w.out.as_slice(), verdict.as_slice());
    assert_eq!((r.1, w.write_calls, w.flush_calls), (5, 5, 2));
    let mut r2 = Reader(&[Ok(&[9, 8]), Ok(&[])], 0);
    let mut w2 = Writer {
        writes: &[Ok(OUTPUT_LEN)],
        flushes: &[Err(Interrupted), Err(BrokenPipe), Ok(())],
        ..Writer::default()
    };
    let err = run_io(&mut r2, &mut w2, |p| {
        assert_eq!(p, [9u8, 8].as_slice());
        verdict
    });
    assert_eq!(err.as_ref().err().map(io::Error::kind), Some(BrokenPipe));
    assert_eq!(
        (w2.out.as_slice(), w2.write_calls, w2.flush_calls),
        (verdict.as_slice(), 1, 2)
    );
}
