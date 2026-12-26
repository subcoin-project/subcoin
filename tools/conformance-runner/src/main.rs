//! BND-U1 stream boundary for `UTXO-001`.
//! Reads at most 45 bytes from stdin into a fixed stack buffer, passes the unchanged prefix to
//! `subcoin_consensus::decide` once, writes all 65 bytes to stdout, and flushes.
//! Rejects other CLI arguments before I/O and exits nonzero on any read, write, or flush error
//! without fabricating a verdict or inspecting unread input past byte 45.

use std::env;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::process::ExitCode;

const MAX_PREFIX: usize = 45;
const OUTPUT_LEN: usize = 65;

fn valid_args<I: IntoIterator<Item = S>, S: AsRef<OsStr>>(args: I) -> bool {
    let mut it = args.into_iter();
    it.next().is_some()
        && it.next().is_some_and(|a| a.as_ref() == "--task")
        && it.next().is_some_and(|a| a.as_ref() == "UTXO-001")
        && it.next().is_none()
}

fn read_prefix<R: Read>(reader: &mut R, buf: &mut [u8; MAX_PREFIX]) -> io::Result<usize> {
    let mut len = 0;
    while let Some(dst) = buf.get_mut(len..) {
        if dst.is_empty() {
            break;
        }
        match reader.read(dst) {
            Ok(0) => break,
            Ok(n) if n <= dst.len() => len += n,
            Ok(_) => return Err(ErrorKind::InvalidData.into()),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(len)
}

fn run_io<R: Read, W: Write, F>(reader: &mut R, writer: &mut W, decide: F) -> io::Result<()>
where
    F: FnOnce(&[u8]) -> [u8; OUTPUT_LEN],
{
    let mut buf = [0u8; MAX_PREFIX];
    let len = read_prefix(reader, &mut buf)?;
    let Some(prefix) = buf.get(..len) else {
        return Err(ErrorKind::InvalidData.into());
    };
    let verdict = decide(prefix);
    writer.write_all(&verdict)?;
    loop {
        match writer.flush() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn main() -> ExitCode {
    if !valid_args(env::args_os()) {
        return ExitCode::FAILURE;
    }
    // Clone stdin fd into an unbuffered File so reads never consume past byte 45.
    let Ok(stdin_fd) = io::stdin().as_fd().try_clone_to_owned() else {
        return ExitCode::FAILURE;
    };
    let mut stdin = File::from(stdin_fd);
    let mut stdout = io::stdout().lock();
    if run_io(&mut stdin, &mut stdout, subcoin_consensus::decide).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor, ErrorKind, Read};

    use super::{MAX_PREFIX, OUTPUT_LEN, run_io, valid_args};

    #[test]
    fn zero_length() -> io::Result<()> {
        let mut input: &[u8] = &[];
        let mut out = [0u8; OUTPUT_LEN];
        let mut dst = out.as_mut_slice();
        let mut seen_len = usize::MAX;
        run_io(&mut input, &mut dst, |prefix| {
            seen_len = prefix.len();
            subcoin_consensus::decide(prefix)
        })?;
        assert_eq!(seen_len, 0);
        assert!(dst.is_empty());
        assert_eq!(out, subcoin_consensus::decide(&[]));
        Ok(())
    }

    #[test]
    fn split_reads_and_excess_detection() -> io::Result<()> {
        let a = [0xAAu8; 10];
        let b = [0xBBu8; 15];
        let c = [0xCCu8; 20];
        let mut tail = Cursor::new([0xCCu8; 30]);
        let mut reader = a.as_slice().chain(b.as_slice()).chain(&mut tail);
        let mut out = [0u8; OUTPUT_LEN];
        let mut dst = out.as_mut_slice();
        let mut seen = [0u8; MAX_PREFIX];
        run_io(&mut reader, &mut dst, |prefix| {
            seen.copy_from_slice(prefix);
            subcoin_consensus::decide(prefix)
        })?;
        let malformed: [u8; OUTPUT_LEN] = core::array::from_fn(|i| u8::from(i == 0));
        assert_eq!(tail.position(), 20);
        assert_eq!(seen.get(..10), Some(a.as_slice()));
        assert_eq!(seen.get(10..25), Some(b.as_slice()));
        assert_eq!(seen.get(25..), Some(c.as_slice()));
        assert!(dst.is_empty());
        assert_eq!(out, malformed);

        let mut exact = a.as_slice().chain(b.as_slice()).chain(c.as_slice());
        let mut exact_out = [0u8; OUTPUT_LEN];
        let mut exact_dst = exact_out.as_mut_slice();
        run_io(&mut exact, &mut exact_dst, subcoin_consensus::decide)?;
        assert!(exact_dst.is_empty());
        assert_eq!(exact_out, malformed);
        Ok(())
    }

    #[test]
    fn premature_eof() -> io::Result<()> {
        let a = [1u8; 10];
        let b = [2u8; 7];
        let mut reader = a.as_slice().chain(b.as_slice());
        let mut out = [0u8; OUTPUT_LEN];
        let mut dst = out.as_mut_slice();
        let mut seen_len = 0;
        run_io(&mut reader, &mut dst, |prefix| {
            seen_len = prefix.len();
            subcoin_consensus::decide(prefix)
        })?;
        let expected = [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2];
        assert_eq!(seen_len, expected.len());
        assert!(dst.is_empty());
        assert_eq!(out, subcoin_consensus::decide(&expected));
        Ok(())
    }

    #[test]
    fn write_failure() {
        let mut input = Cursor::new([0x5Au8; 44]);
        let mut short = [0u8; 16];
        let mut dst = short.as_mut_slice();
        let res = run_io(&mut input, &mut dst, subcoin_consensus::decide);
        assert!(matches!(res, Err(err) if err.kind() == ErrorKind::WriteZero));
        assert!(dst.is_empty());
    }

    #[test]
    fn unchanged_delivery() -> io::Result<()> {
        let payload: [u8; 44] = core::array::from_fn(|i| u8::try_from(i).unwrap_or(0));
        let want = core::array::from_fn(|i| u8::try_from(i + 1).unwrap_or(0));
        let (first, second) = payload.split_at(19);
        let mut reader = first.chain(second);
        let mut out = [0u8; OUTPUT_LEN];
        let mut dst = out.as_mut_slice();
        let mut calls = 0u8;
        let mut delivered = [0u8; 44];
        run_io(&mut reader, &mut dst, |prefix| {
            calls += 1;
            delivered.copy_from_slice(prefix);
            want
        })?;
        assert_eq!(calls, 1);
        assert_eq!(delivered, payload);
        assert!(dst.is_empty());
        assert_eq!(out, want);
        Ok(())
    }

    #[test]
    fn rejects_invalid_cli_args() {
        assert!(valid_args(["conformance-runner", "--task", "UTXO-001"]));
        assert!(!valid_args(["conformance-runner", "--task"]));
        assert!(!valid_args([
            "conformance-runner",
            "--task",
            "UTXO-001",
            "extra"
        ]));
        assert!(!valid_args(["conformance-runner", "--task", "UTXO-002"]));
        assert!(!valid_args(["conformance-runner", "--task=UTXO-001"]));
        assert!(!valid_args(core::iter::empty::<&str>()));
    }
}

#[cfg(test)]
mod io_tests;
