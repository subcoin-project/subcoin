//! Bounded-memory 2-pass manifest reader: pass 1 streams the manifest
//! line-by-line to compute the digest, validate format/heights and spool an
//! immutable private snapshot without holding rows in RAM; pass 2 streams
//! entries lazily from that snapshot during replay. No row-count cap.
use crate::{
    Result,
    btc::{self, flags::Network},
    sc::lineage::Lineage,
};
#[cfg(test)]
use std::io::Cursor;
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
use subcoin_crypto::{Sha256Hasher, sha256 as hash};

const CSV_HEADER: &[u8] = b"height,display_hash,parent,length,sha256\n";
const MAX_LINE: usize = 232;
static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct Entry {
    hash: [u8; 32],
    sha256: [u8; 32],
    len: u32,
}

enum Source {
    Snapshot(File),
    #[cfg(test)]
    Mem(Vec<u8>),
}

struct RowReader {
    kind: RowKind,
    line: String,
    next_height: u32,
    prev_hash: [u8; 32],
}

enum RowKind {
    File(BufReader<File>),
    #[cfg(test)]
    Mem(Cursor<Vec<u8>>),
}

impl RowReader {
    fn read_line(&mut self) -> std::io::Result<usize> {
        self.line.clear();
        match &mut self.kind {
            RowKind::File(r) => r.by_ref().take(MAX_LINE as u64).read_line(&mut self.line),
            #[cfg(test)]
            RowKind::Mem(r) => Read::by_ref(r)
                .take(MAX_LINE as u64)
                .read_line(&mut self.line),
        }
    }

    /// Advance to `height`, returning its entry and the parent hash it chains to.
    fn advance(&mut self, height: u32) -> Result<(Entry, [u8; 32])> {
        while self.next_height <= height {
            let n = self.read_line().map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("incomplete index".into());
            }
            let row = self
                .line
                .strip_suffix('\n')
                .ok_or("overlong or unterminated index row")?;
            let expected = self.next_height;
            let parent = self.prev_hash;
            let entry = parse_row(row, expected, parent)?;
            self.prev_hash = entry.hash;
            self.next_height += 1;
            if expected == height {
                return Ok((entry, parent));
            }
        }
        Err(format!("height {height} outside index").into())
    }
}

pub(super) struct Index {
    digest: [u8; 32],
    last: u32,
    source: Source,
    reader: Option<RowReader>,
    cached: Option<(u32, Entry, [u8; 32])>,
}

impl Index {
    pub(super) fn load(path: &Path) -> Result<Self> {
        let before = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !before.is_file() {
            return Err("expected regular index file".into());
        }
        let mut opts = OpenOptions::new();
        opts.read(true);
        // Prevent FIFO stalls and symlink races at open time (Darwin / Linux UAPI fcntl.h).
        #[cfg(target_os = "macos")]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0x0004 | 0x0100);
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0o4000 | 0o400000);
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0o4000 | 0o100000);
        let file = opts.open(path).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (before.dev(), before.ino()) != (meta.dev(), meta.ino()) {
                return Err("index changed during open".into());
            }
        }
        if !meta.is_file() || meta.len() != before.len() {
            return Err("index changed during open".into());
        }
        // Pass 1: stream, validate, hash, and spool into a private unlinked snapshot
        // so pass 2 reads the exact bytes that produced `digest`.
        let mut snap = create_private_snapshot()?;
        let (digest, last, consumed) = {
            let mut out = BufWriter::new(&mut snap);
            let res = scan(BufReader::new(&file), Some(&mut out))?;
            out.flush().map_err(|e| e.to_string())?;
            res
        };
        if consumed != meta.len() as usize {
            return Err("incomplete index".into());
        }
        let after = file.metadata().map_err(|e| e.to_string())?;
        if meta.len() != after.len() || meta.modified().ok() != after.modified().ok() {
            return Err("index changed during read".into());
        }
        snap.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        Ok(Self {
            digest,
            last,
            source: Source::Snapshot(snap),
            reader: None,
            cached: None,
        })
    }

    /// Pass 1 only, for tests backed by an in-memory manifest.
    #[cfg(test)]
    fn parse(bytes: &[u8]) -> Result<Self> {
        let (digest, last, consumed) = scan(Cursor::new(bytes), None)?;
        if consumed != bytes.len() {
            return Err("incomplete index".into());
        }
        Ok(Self {
            digest,
            last,
            source: Source::Mem(bytes.to_vec()),
            reader: None,
            cached: None,
        })
    }

    fn reader(&mut self) -> Result<&mut RowReader> {
        if self.reader.is_none() {
            let mut reader = match &self.source {
                Source::Snapshot(snap) => {
                    let mut file = snap.try_clone().map_err(|e| e.to_string())?;
                    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                    RowReader {
                        kind: RowKind::File(BufReader::new(file)),
                        line: String::with_capacity(MAX_LINE),
                        next_height: 0,
                        prev_hash: [0; 32],
                    }
                }
                #[cfg(test)]
                Source::Mem(bytes) => RowReader {
                    kind: RowKind::Mem(Cursor::new(bytes.clone())),
                    line: String::with_capacity(MAX_LINE),
                    next_height: 0,
                    prev_hash: [0; 32],
                },
            };
            let mut header = [0; CSV_HEADER.len()];
            match &mut reader.kind {
                RowKind::File(r) => r.read_exact(&mut header).map_err(|e| e.to_string())?,
                #[cfg(test)]
                RowKind::Mem(r) => r.read_exact(&mut header).map_err(|e| e.to_string())?,
            };
            if header != CSV_HEADER {
                return Err("invalid index header".into());
            }
            self.reader = Some(reader);
        }
        Ok(self.reader.as_mut().expect("reader initialized"))
    }

    fn entry(&mut self, height: u32) -> Result<&Entry> {
        if let Some((cached_height, _, _)) = &self.cached
            && *cached_height == height
        {
            return Ok(&self.cached.as_ref().expect("cached").1);
        }
        if height > self.last {
            return Err(format!("height {height} outside index").into());
        }
        let (entry, parent) = self.reader()?.advance(height)?;
        self.cached = Some((height, entry, parent));
        Ok(&self.cached.as_ref().expect("cached").1)
    }

    pub(super) fn last(&self) -> u32 {
        self.last
    }

    pub(super) fn hash(&mut self, height: u32) -> Result<[u8; 32]> {
        Ok(self.entry(height)?.hash)
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub(super) fn read(&mut self, height: u32, src: &mut impl Read) -> Result<Vec<u8>> {
        let (sha256, len, parent) = {
            let entry = *self.entry(height)?;
            let parent = self
                .cached
                .as_ref()
                .map(|(_, _, p)| *p)
                .ok_or("index entry missing")?;
            (entry.sha256, entry.len, parent)
        };
        let mut len_bytes = [0; 4];
        src.read_exact(&mut len_bytes)
            .map_err(|e| format!("block {height} length: {e}"))?;
        if u32::from_be_bytes(len_bytes) != len {
            return Err(format!("block {height} length mismatch").into());
        }
        let mut raw = Vec::new();
        raw.try_reserve_exact(len as usize)
            .map_err(|e| e.to_string())?;
        raw.resize(len as usize, 0);
        src.read_exact(&mut raw)
            .map_err(|e| format!("block {height} data: {e}"))?;
        if hash(&raw) != sha256 {
            return Err(format!("block {height} digest mismatch").into());
        }
        if hash(&hash(&raw[..80])) != self.entry(height)?.hash {
            return Err(format!("block {height} header mismatch").into());
        }
        if raw[4..36] != parent {
            return Err(format!("block {height} parent mismatch").into());
        }
        Ok(raw)
    }
}

fn create_private_snapshot() -> Result<File> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("subcoin-manifest-snap-{pid}-{seq}.tmp"));
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        match opts.open(&path) {
            Ok(file) => {
                // Immediately unlink so no external path can mutate or observe the snapshot.
                let _ = std::fs::remove_file(&path);
                return Ok(file);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("snapshot create: {e}").into()),
        }
    }
    Err("snapshot create: exhausted unique names".into())
}

/// Pass 1: stream rows, validate, hash, and optionally tee into a snapshot.
fn scan(
    mut reader: impl BufRead,
    mut sink: Option<&mut dyn Write>,
) -> Result<([u8; 32], u32, usize)> {
    let mut header = [0; CSV_HEADER.len()];
    reader.read_exact(&mut header).map_err(|e| e.to_string())?;
    if header != CSV_HEADER {
        return Err("invalid index header".into());
    }
    if let Some(w) = sink.as_deref_mut() {
        w.write_all(&header).map_err(|e| e.to_string())?;
    }
    let mut hasher = Sha256Hasher::new();
    hasher.update(&header);
    let mut consumed = header.len();
    let mut prev_hash = [0; 32];
    let mut height = 0u32;
    let mut line = String::with_capacity(MAX_LINE);
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE as u64)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if let Some(w) = sink.as_deref_mut() {
            w.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        }
        hasher.update(line.as_bytes());
        consumed += n;
        let row = line
            .strip_suffix('\n')
            .ok_or("overlong or unterminated index row")?;
        let entry = parse_row(row, height, prev_hash)?;
        if height == 0 {
            let genesis = Lineage::genesis_bytes(Network::Mainnet);
            if entry.len as usize != genesis.len()
                || entry.sha256 != hash(genesis)
                || entry.hash != hash(&hash(&genesis[..80]))
            {
                return Err("mainnet genesis mismatch".into());
            }
        }
        prev_hash = entry.hash;
        height += 1;
    }
    if height == 0 {
        return Err("incomplete index".into());
    }
    Ok((hasher.finalize(), height - 1, consumed))
}

fn parse_row(row: &str, expected: u32, parent: [u8; 32]) -> Result<Entry> {
    let mut fields = row.split(',');
    let mut next = || fields.next().ok_or("missing index field");
    let height = number(next()?)?;
    let block_hash = btc::BlockHash::from_display_hex(next()?)
        .map_err(|e| e.to_string())?
        .to_wire_bytes();
    let row_parent = btc::BlockHash::from_display_hex(next()?)
        .map_err(|e| e.to_string())?
        .to_wire_bytes();
    let len = number(next()?)?;
    let sha256 = raw_sha256_hex(next()?)?;
    if fields.next().is_some()
        || height != expected
        || !(81..=4_000_000).contains(&len)
        || row_parent != parent
    {
        return Err(format!("invalid index row at height {expected}").into());
    }
    Ok(Entry {
        hash: block_hash,
        sha256,
        len,
    })
}

fn number(s: &str) -> Result<u32> {
    if s.starts_with('+') || s.starts_with('0') && s.len() > 1 {
        return Err("noncanonical index integer".into());
    }
    s.parse().map_err(|_| "invalid index integer".into())
}

fn raw_sha256_hex(s: &str) -> Result<[u8; 32]> {
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("expected 64 lowercase hex digits".into());
    }
    let mut out = [0; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = include_str!("../../../../fixtures/mainnet/prefix.csv");
    const FIRST: &[u8] = include_bytes!("../../../../fixtures/mainnet/001.bin");

    #[test]
    fn canonical_prefix() {
        let mut index = Index::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mainnet/prefix.csv"),
        )
        .unwrap();
        assert_eq!(index.last(), 128);
        assert_eq!(index.digest(), hash(PREFIX.as_bytes()));
        assert!(index.hash(129).is_err());
        for (height, raw) in [Lineage::genesis_bytes(Network::Mainnet), FIRST]
            .into_iter()
            .enumerate()
        {
            let len = (raw.len() as u32).to_be_bytes();
            let mut frame = len.as_slice().chain(raw);
            assert_eq!(index.read(height as u32, &mut frame).unwrap(), raw);
        }
    }

    #[test]
    fn reject_noncanonical_or_disconnected_rows() {
        let csv = PREFIX.split_inclusive('\n').take(3).collect::<String>();
        let parse = |s: &str| Index::parse(s.as_bytes());
        assert!(parse(&csv).is_ok());
        for (old, new) in [
            ("height", "Height"),
            ("\n0,", "\n00,"),
            ("\n1,", "\n2,"),
            ("5299fac9", "5299fac8"),
            ("839a8e", "839A8E"),
            (",215,", ",+215,"),
            (",215,", ",0215,"),
            (",215,", ",80,"),
            (",215,", ",4000001,"),
            (",215,", ",215,x,"),
            ("e26f,215", "e26e,215"),
            ("\n", "\r\n"),
        ] {
            assert!(parse(&csv.replace(old, new)).is_err(), "{old} to {new}");
        }
        assert!(parse(csv.trim_end()).is_err());
        let oversized = [CSV_HEADER, &[b'1'; MAX_LINE + 1]].concat();
        assert!(Index::parse(&oversized).is_err());
    }

    #[test]
    fn reject_wrong_body_header_and_parent() {
        let mut index = Index::parse(PREFIX.as_bytes()).unwrap();
        let frame = |raw: &[u8]| [(FIRST.len() as u32).to_be_bytes().as_slice(), raw].concat();
        let mut wrong = frame(FIRST);
        wrong[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        let mut input = wrong.as_slice();
        assert!(index.read(1, &mut input).is_err());
        assert_eq!(input, FIRST);
        assert!(index.read(1, &mut frame(&FIRST[..80]).as_slice()).is_err());
        let mut raw = FIRST.to_vec();
        raw[80] ^= 1;
        assert!(index.read(1, &mut frame(&raw).as_slice()).is_err());
        raw[76] ^= 1;
        assert!(index.read(1, &mut frame(&raw).as_slice()).is_err());
        raw[4] ^= 1;
        assert!(index.read(1, &mut frame(&raw).as_slice()).is_err());
    }

    /// >935,001 rows parse with bounded memory: pass 1 keeps no row table.
    #[test]
    fn parses_over_935001_rows() {
        let real = PREFIX.split_inclusive('\n').collect::<Vec<_>>();
        let mut csv = String::new();
        for line in &real {
            csv.push_str(line);
        }
        // Chain synthetic rows from the last real row's wire hash.
        let last_line = real[real.len() - 1].trim_end_matches('\n');
        let display: String = last_line.split(',').nth(1).unwrap().to_owned();
        let mut prev_hash = [0u8; 32];
        for (i, slot) in prev_hash.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&display[2 * i..2 * i + 2], 16).unwrap();
        }
        let start = real.len() as u32 - 1; // header + rows -> last height + 1
        let end = 935_001 + 10;
        for height in start..=end {
            let h: String = (0..32).map(|_| "00").collect();
            let p: String = prev_hash.iter().map(|b| format!("{b:02x}")).collect();
            csv.push_str(&format!("{height},{h},{p},81,{h}\n"));
            prev_hash = [0u8; 32];
        }
        let index = Index::parse(csv.as_bytes()).unwrap();
        assert_eq!(index.last(), end);
    }

    #[test]
    fn pass2_reads_immutable_snapshot_after_file_mutation() {
        let path = std::env::temp_dir().join(format!(
            "subcoin-manifest-snap-test-{}-{}.csv",
            std::process::id(),
            SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, PREFIX).unwrap();
        let mut index = Index::load(&path).unwrap();
        let expected_h0 = index.hash(0).unwrap();
        // Overwrite and remove the original manifest file before reading row 1.
        std::fs::write(&path, b"corrupted\n").unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(index.hash(0).unwrap(), expected_h0);
        let len = (FIRST.len() as u32).to_be_bytes();
        let mut frame = len.as_slice().chain(FIRST);
        assert_eq!(index.read(1, &mut frame).unwrap(), FIRST);
    }
}
