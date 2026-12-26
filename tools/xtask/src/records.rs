use std::error::Error;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, ErrorKind, Read};
use std::path::Path;

const MAGIC: &[u8; 16] = b"subcoin/coins/1\0";
const GENESIS: [u8; 32] = [
    0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7, 0x4f,
    0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const HEADER_LEN: u64 = 88;
const REC_FIXED_LEN: u64 = 53;
const MAX_SCRIPT_SIZE: usize = 10_000;
const MAX_MONEY: u64 = 2_100_000_000_000_000;
const OP_RETURN: u8 = 0x6a;
const BUF_CAP: usize = 64 * 1024;

struct Record {
    offset: u64,
    txid: [u8; 32],
    vout: u32,
    value: u64,
    birth: u32,
    coinbase: u8,
    script_len: usize,
}

struct Stream {
    role: &'static str,
    reader: BufReader<File>,
    count: u64,
    seen: u64,
    offset: u64,
    prev: Option<([u8; 32], u32)>,
    total: u64,
    script: Box<[u8]>,
}

fn open_regular(path: &Path, role: &str) -> Result<File, Box<dyn Error>> {
    let lmeta = fs::symlink_metadata(path).map_err(|e| format!("{role}: stat: {e}"))?;
    if !lmeta.is_file() {
        return Err(format!("{role}: not a regular non-symlink file").into());
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "macos")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0x0104); // O_NOFOLLOW | O_NONBLOCK
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0x20800); // O_NOFOLLOW | O_NONBLOCK
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0x10800); // O_NOFOLLOW | O_NONBLOCK
    let file = opts.open(path).map_err(|e| format!("{role}: open: {e}"))?;
    let fmeta = file.metadata().map_err(|e| format!("{role}: fstat: {e}"))?;
    if !fmeta.file_type().is_file() {
        return Err(format!("{role}: opened path is not a regular file").into());
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(unix)]
    if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
        return Err(format!("{role}: file changed during open").into());
    }
    Ok(file)
}

impl Stream {
    fn open(
        path: &Path,
        role: &'static str,
        height: u32,
        expected: [u8; 32],
    ) -> Result<Self, Box<dyn Error>> {
        let mut reader = BufReader::with_capacity(BUF_CAP, open_regular(path, role)?);
        let mut hdr = [0u8; 88];
        reader
            .read_exact(&mut hdr)
            .map_err(|e| format!("{role}: truncated header: {e}"))?;
        if hdr[..16] != MAGIC[..] {
            return Err(format!("{role}: invalid magic").into());
        }
        if hdr[16..48] != GENESIS[..] {
            return Err(format!("{role}: genesis mismatch").into());
        }
        if hdr[48..80] != expected[..] {
            return Err(format!("{role}: tip mismatch").into());
        }
        let count = u64::from_le_bytes(hdr[80..88].try_into()?);
        if height == 0 && count != 0 {
            return Err(format!("{role}: non-zero count {count} at genesis").into());
        }
        Ok(Self {
            role,
            reader,
            count,
            seen: 0,
            offset: HEADER_LEN,
            prev: None,
            total: 0,
            script: vec![0u8; MAX_SCRIPT_SIZE].into_boxed_slice(),
        })
    }

    fn next_record(&mut self, height: u32) -> Result<Option<Record>, Box<dyn Error>> {
        if self.seen == self.count {
            return Ok(None);
        }
        let (role, offset) = (self.role, self.offset);
        let mut rec = [0u8; 53];
        self.reader
            .read_exact(&mut rec)
            .map_err(|e| format!("{role}: truncated record at {offset}: {e}"))?;
        let txid: [u8; 32] = rec[..32].try_into()?;
        let vout = u32::from_le_bytes(rec[32..36].try_into()?);
        let value = u64::from_le_bytes(rec[36..44].try_into()?);
        let birth = u32::from_le_bytes(rec[44..48].try_into()?);
        let coinbase = rec[48];
        let slen = u32::from_le_bytes(rec[49..53].try_into()?);
        if vout == u32::MAX {
            return Err(format!("{role}: sentinel bad index at {offset}").into());
        }
        let key = (txid, vout);
        if self.prev.is_some_and(|p| p >= key) {
            return Err(format!("{role}: key order violation at {offset}").into());
        }
        if value > MAX_MONEY {
            return Err(format!("{role}: value out of range at {offset}").into());
        }
        let total = self
            .total
            .checked_add(value)
            .filter(|&t| t <= MAX_MONEY)
            .ok_or_else(|| format!("{role}: total value out of range at {offset}"))?;
        if birth == 0 || birth > height {
            return Err(format!("{role}: invalid birth {birth} at {offset}").into());
        }
        if coinbase > 1 {
            return Err(format!("{role}: invalid coinbase {coinbase} at {offset}").into());
        }
        let script_len = usize::try_from(slen)
            .ok()
            .filter(|&n| n <= MAX_SCRIPT_SIZE)
            .ok_or_else(|| format!("{role}: script length {slen} exceeds limit at {offset}"))?;
        self.reader
            .read_exact(&mut self.script[..script_len])
            .map_err(|e| format!("{role}: truncated script at {offset}: {e}"))?;
        if script_len > 0 && self.script[0] == OP_RETURN {
            return Err(format!("{role}: OP_RETURN script at {offset}").into());
        }
        self.offset = offset
            .checked_add(REC_FIXED_LEN)
            .and_then(|o| o.checked_add(u64::from(slen)))
            .ok_or_else(|| format!("{role}: offset overflow at {offset}"))?;
        self.seen = self
            .seen
            .checked_add(1)
            .ok_or_else(|| format!("{role}: count overflow"))?;
        self.prev = Some(key);
        self.total = total;
        Ok(Some(Record {
            offset,
            txid,
            vout,
            value,
            birth,
            coinbase,
            script_len,
        }))
    }

    fn finish(&mut self) -> Result<(), Box<dyn Error>> {
        match self.reader.read_exact(&mut [0u8; 1]) {
            Ok(()) => Err(format!("{}: trailing bytes at {}", self.role, self.offset).into()),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(()),
            Err(e) => Err(format!("{}: eof check at {}: {e}", self.role, self.offset).into()),
        }
    }
}

fn hex32(b: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for byte in b.iter().rev() {
        let _ = write!(s, "{byte:02x}");
    }
    s
}

pub(super) fn check(
    reference: &str,
    candidate: &str,
    height: &str,
    tip: &str,
) -> Result<(), Box<dyn Error>> {
    let h: u32 = height.parse()?;
    if h.to_string() != height
        || tip.len() != 64
        || !tip
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("expected a canonical height and lowercase display block hash".into());
    }
    let mut expected = [0; 32];
    for (i, byte) in expected.iter_mut().rev().enumerate() {
        *byte = u8::from_str_radix(&tip[2 * i..2 * i + 2], 16)?;
    }
    if (h == 0) != (expected == GENESIS) {
        return Err("wrong genesis identity".into());
    }
    let n = compare(Path::new(reference), Path::new(candidate), h, expected)?;
    println!("{h} {tip} {n}");
    Ok(())
}

fn compare(
    reference: &Path,
    candidate: &Path,
    height: u32,
    expected: [u8; 32],
) -> Result<u64, Box<dyn Error>> {
    let mut ref_s = Stream::open(reference, "reference", height, expected)?;
    let mut cand_s = Stream::open(candidate, "candidate", height, expected)?;
    let diff =
        |i: u64, what: &str, txid: &[u8; 32], vout: u32, ro: u64, co: u64| -> Box<dyn Error> {
            format!(
                "diff at record {i}: {what} {}:{} (ref offset {ro}, cand offset {co})",
                hex32(txid),
                vout
            )
            .into()
        };
    let mut matched = 0u64;
    loop {
        match (ref_s.next_record(height)?, cand_s.next_record(height)?) {
            (Some(r), Some(c)) => {
                let (rk, ck) = ((r.txid, r.vout), (c.txid, c.vout));
                if rk != ck {
                    let (w, k) = if rk < ck {
                        ("missing key", rk)
                    } else {
                        ("extra key", ck)
                    };
                    return Err(diff(matched, w, &k.0, k.1, r.offset, c.offset));
                }
                if r.value != c.value
                    || r.birth != c.birth
                    || r.coinbase != c.coinbase
                    || r.script_len != c.script_len
                    || ref_s.script[..r.script_len] != cand_s.script[..c.script_len]
                {
                    return Err(diff(
                        matched,
                        "record mismatch",
                        &r.txid,
                        r.vout,
                        r.offset,
                        c.offset,
                    ));
                }
                matched = matched.checked_add(1).ok_or("record count overflow")?;
            }
            (Some(r), None) => {
                cand_s.finish()?;
                return Err(diff(
                    matched,
                    "missing key",
                    &r.txid,
                    r.vout,
                    r.offset,
                    cand_s.offset,
                ));
            }
            (None, Some(c)) => {
                ref_s.finish()?;
                return Err(diff(
                    matched,
                    "extra key",
                    &c.txid,
                    c.vout,
                    ref_s.offset,
                    c.offset,
                ));
            }
            (None, None) => {
                ref_s.finish()?;
                cand_s.finish()?;
                return Ok(matched);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    fn tmp(data: &[u8]) -> Tmp {
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "sc_rec_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        use std::io::Write;
        File::create_new(&p).unwrap().write_all(data).unwrap();
        Tmp(p)
    }
    type Rec<'a> = ([u8; 32], u32, u64, u32, u8, &'a [u8]);
    fn enc(magic: &[u8; 16], genesis: [u8; 32], tip: [u8; 32], recs: &[Rec<'_>]) -> Vec<u8> {
        let mut out = Vec::with_capacity(88);
        out.extend_from_slice(magic);
        out.extend_from_slice(&genesis);
        out.extend_from_slice(&tip);
        out.extend_from_slice(&(recs.len() as u64).to_le_bytes());
        for &(tx, vo, val, b, cb, sc) in recs {
            out.extend_from_slice(&tx);
            out.extend_from_slice(&vo.to_le_bytes());
            out.extend_from_slice(&val.to_le_bytes());
            out.extend_from_slice(&b.to_le_bytes());
            out.push(cb);
            out.extend_from_slice(&(sc.len() as u32).to_le_bytes());
            out.extend_from_slice(sc);
        }
        out
    }

    #[test]
    fn compare_vectors() {
        let (tip, t1, t2) = ([0xaa; 32], [0x01; 32], [0x02; 32]);
        let g0 = tmp(&enc(MAGIC, GENESIS, GENESIS, &[]));
        assert_eq!(compare(&g0.0, &g0.0, 0, GENESIS).unwrap(), 0);
        let g1 = tmp(&enc(MAGIC, GENESIS, GENESIS, &[(t1, 0, 1, 1, 0, &[0x51])]));
        assert!(compare(&g1.0, &g1.0, 0, GENESIS).is_err());
        let ok = tmp(&enc(
            MAGIC,
            GENESIS,
            tip,
            &[(t1, 255, 5, 1, 0, &[0x51]), (t1, 256, 6, 2, 1, &[])],
        ));
        assert_eq!(compare(&ok.0, &ok.0, 2, tip).unwrap(), 2);
        let a1 = tmp(&enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 1, 0, &[1, 2])]));
        let a2 = tmp(&enc(
            MAGIC,
            GENESIS,
            tip,
            &[(t1, 0, 1, 1, 0, &[1, 2]), (t2, 0, 2, 1, 0, &[3])],
        ));
        let a1b = tmp(&enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 1, 0, &[1, 2, 3])]));
        let e1 = compare(&a2.0, &a1.0, 1, tip).unwrap_err().to_string();
        assert!(
            e1.contains("missing key") && e1.contains(&hex32(&t2)) && e1.contains("ref offset 143")
        );
        let e2 = compare(&a1.0, &a2.0, 1, tip).unwrap_err().to_string();
        assert!(
            e2.contains("extra key") && e2.contains(&hex32(&t2)) && e2.contains("cand offset 143")
        );
        let e3 = compare(&a1.0, &a1b.0, 1, tip).unwrap_err().to_string();
        assert!(e3.contains("record mismatch") && e3.contains("ref offset 88"));
        let mut trailing = enc(MAGIC, GENESIS, tip, &[]);
        trailing.push(0);
        let (tr, clean) = (tmp(&trailing), tmp(&enc(MAGIC, GENESIS, tip, &[])));
        assert!(
            compare(&clean.0, &tr.0, 2, tip)
                .unwrap_err()
                .to_string()
                .contains("trailing")
        );
        let big = vec![0x51; MAX_SCRIPT_SIZE + 1];
        for bad in [
            enc(b"subcoin/coins/2\0", GENESIS, tip, &[]),
            enc(MAGIC, [0; 32], tip, &[]),
            enc(MAGIC, GENESIS, [0; 32], &[]),
            enc(
                MAGIC,
                GENESIS,
                tip,
                &[(t1, 256, 6, 2, 1, &[]), (t1, 255, 5, 1, 0, &[1])],
            ),
            enc(
                MAGIC,
                GENESIS,
                tip,
                &[(t1, 1, 5, 1, 0, &[1]), (t1, 1, 5, 1, 0, &[1])],
            ),
            enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 1, 2, &[1])]),
            enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 0, 0, &[1])]),
            enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 3, 0, &[1])]),
            enc(MAGIC, GENESIS, tip, &[(t1, 0, MAX_MONEY + 1, 1, 0, &[1])]),
            enc(
                MAGIC,
                GENESIS,
                tip,
                &[(t1, 0, MAX_MONEY, 1, 0, &[1]), (t1, 1, 1, 1, 0, &[1])],
            ),
            enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 1, 0, &[OP_RETURN])]),
            enc(MAGIC, GENESIS, tip, &[(t1, u32::MAX, 1, 1, 0, &[1])]),
            enc(MAGIC, GENESIS, tip, &[(t1, 0, 1, 1, 0, &big)]),
            trailing,
            vec![0u8; 10],
        ] {
            let f = tmp(&bad);
            assert!(compare(&f.0, &f.0, 2, tip).is_err());
        }
        #[cfg(unix)]
        {
            let path = clean.0.with_extension("link");
            std::os::unix::fs::symlink(&clean.0, &path).unwrap();
            let link = Tmp(path);
            assert!(compare(&link.0, &clean.0, 2, tip).is_err());
        }
    }
}
