//! A consistent package still needs an external digest pin and independent block validation.
use crate::{
    Result,
    btc::{self, flags::Network},
    sc::lineage::Lineage,
};
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read},
    path::Path,
};
use subcoin_crypto::{Sha256Hasher, sha256 as hash};

const CSV_HEADER: &[u8] = b"height,display_hash,parent,length,sha256\n";
const MAX_ROWS: usize = 935_001;
const MAX_LINE: usize = 232;
const MAX_CSV_BYTES: u64 = (CSV_HEADER.len() + MAX_ROWS * MAX_LINE) as u64;

struct Entry {
    hash: [u8; 32],
    sha256: [u8; 32],
    len: u32,
}

const _: () = assert!(MAX_ROWS * size_of::<Entry>() <= 90 * 1024 * 1024);

pub(super) struct Index {
    entries: Vec<Entry>,
    digest: [u8; 32],
}

impl Index {
    pub(super) fn load(path: &Path) -> Result<Self> {
        let before = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !before.is_file() || before.len() > MAX_CSV_BYTES {
            return Err("expected bounded regular index file".into());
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
        let index = Self::parse(BufReader::new(&file), meta.len() as usize)?;
        let after = file.metadata().map_err(|e| e.to_string())?;
        if meta.len() != after.len() || meta.modified().ok() != after.modified().ok() {
            return Err("index changed during read".into());
        }
        Ok(index)
    }

    fn parse(mut reader: impl BufRead, bytes: usize) -> Result<Self> {
        // Three 64-byte hex fields per row. Reserve once to avoid two resident tables on growth.
        let limit = (bytes / (3 * 64)).min(MAX_ROWS);
        let mut entries = Vec::<Entry>::new();
        entries
            .try_reserve_exact(limit)
            .map_err(|e| e.to_string())?;
        let mut header = [0; CSV_HEADER.len()];
        reader.read_exact(&mut header).map_err(|e| e.to_string())?;
        if header != CSV_HEADER {
            return Err("invalid index header".into());
        }
        let mut hasher = Sha256Hasher::new();
        hasher.update(&header);
        let mut consumed = header.len();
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
            hasher.update(line.as_bytes());
            consumed += n;
            if entries.len() == limit {
                return Err("too many index rows".into());
            }
            let row = line
                .strip_suffix('\n')
                .ok_or("overlong or unterminated index row")?;
            let mut fields = row.split(',');
            let mut next = || fields.next().ok_or("missing index field");
            let height = number(next()?)?;
            let block_hash = btc::BlockHash::from_display_hex(next()?)
                .map_err(|e| e.to_string())?
                .to_wire_bytes();
            let parent = btc::BlockHash::from_display_hex(next()?)
                .map_err(|e| e.to_string())?
                .to_wire_bytes();
            let len = number(next()?)?;
            let sha256 = raw_sha256_hex(next()?)?;
            if fields.next().is_some()
                || height as usize != entries.len()
                || !(81..=4_000_000).contains(&len)
            {
                return Err(format!("invalid index row at height {}", entries.len()).into());
            }
            if parent != entries.last().map_or([0; 32], |prev| prev.hash) {
                return Err(format!("index parent mismatch at {height}").into());
            }
            if height == 0 {
                let genesis = Lineage::genesis_bytes(Network::Mainnet);
                if len as usize != genesis.len()
                    || sha256 != hash(genesis)
                    || block_hash != hash(&hash(&genesis[..80]))
                {
                    return Err("mainnet genesis mismatch".into());
                }
            }
            entries.push(Entry {
                hash: block_hash,
                sha256,
                len,
            });
        }
        if entries.is_empty() || consumed != bytes {
            return Err("incomplete index".into());
        }
        Ok(Self {
            entries,
            digest: hasher.finalize(),
        })
    }

    pub(super) fn last(&self) -> u32 {
        (self.entries.len() - 1) as u32
    }

    fn entry(&self, height: u32) -> Result<&Entry> {
        self.entries
            .get(height as usize)
            .ok_or_else(|| format!("height {height} outside index").into())
    }

    pub(super) fn hash(&self, height: u32) -> Result<[u8; 32]> {
        Ok(self.entry(height)?.hash)
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub(super) fn read(&self, height: u32, src: &mut impl Read) -> Result<Vec<u8>> {
        let entry = self.entry(height)?;
        let mut len = [0; 4];
        src.read_exact(&mut len)
            .map_err(|e| format!("block {height} length: {e}"))?;
        if u32::from_be_bytes(len) != entry.len {
            return Err(format!("block {height} length mismatch").into());
        }
        let mut raw = Vec::new();
        raw.try_reserve_exact(entry.len as usize)
            .map_err(|e| e.to_string())?;
        raw.resize(entry.len as usize, 0);
        src.read_exact(&mut raw)
            .map_err(|e| format!("block {height} data: {e}"))?;
        if hash(&raw) != entry.sha256 {
            return Err(format!("block {height} digest mismatch").into());
        }
        if hash(&hash(&raw[..80])) != entry.hash {
            return Err(format!("block {height} header mismatch").into());
        }
        let parent = if height == 0 {
            [0; 32]
        } else {
            self.hash(height - 1)?
        };
        if raw[4..36] != parent {
            return Err(format!("block {height} parent mismatch").into());
        }
        Ok(raw)
    }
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
        let index = Index::load(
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
        let parse = |s: &str| Index::parse(s.as_bytes(), s.len());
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
        let mut stream = oversized.as_slice();
        assert!(Index::parse(&mut stream, oversized.len()).is_err());
        assert_eq!(stream, b"1");
    }

    #[test]
    fn reject_wrong_body_header_and_parent() {
        let mut index = Index::parse(PREFIX.as_bytes(), PREFIX.len()).unwrap();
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
        index.entries[1].sha256 = hash(&raw);
        assert!(index.read(1, &mut frame(&raw).as_slice()).is_err());
        raw[4] ^= 1;
        index.entries[1].sha256 = hash(&raw);
        index.entries[1].hash = hash(&hash(&raw[..80]));
        assert!(index.read(1, &mut frame(&raw).as_slice()).is_err());
    }
}
