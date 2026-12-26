//! Streaming cross-checker of cold mainnet replay traces against an authenticated ancestry CSV.
//! Request digests are checked for textual shape and record sequencing only; proving their
//! preimages requires external storage-layer binding.
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read},
    path::Path,
    time::SystemTime,
};

const CSV_HEADER: &str = "height,display_hash,parent,length,sha256";
const FIXED_NOW: u64 = 1_780_000_000;
const MAX_LAST_HEIGHT: u32 = 935_000;
const MAX_CSV_LINE: usize = 232;
const MAX_REF_LINE: usize = 176;
const MAX_CAND_LINE: usize = 400;
const MAX_CSV_BYTES: u64 =
    (CSV_HEADER.len() + 1 + (MAX_LAST_HEIGHT as usize + 1) * MAX_CSV_LINE) as u64;
const MAX_REF_BYTES: u64 = MAX_LAST_HEIGHT as u64 * MAX_REF_LINE as u64;
const MAX_CAND_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const GENESIS_DISPLAY: &str = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
const GENESIS_LEN: u32 = 285;
const FROZEN_TIP: &str = "0000000000000000000147034958af1652b2b91bba607beacc5e72a56f0fb5ee";
const GENESIS_WORK: [u8; 32] = {
    let mut w = [0u8; 32];
    w[27] = 1;
    w[29] = 1;
    w[31] = 1;
    w
};

struct Stream {
    name: &'static str,
    reader: BufReader<File>,
    max_line: usize,
    line: u64,
    consumed: u64,
    expected_len: u64,
    modified: Option<SystemTime>,
    hasher: Option<Sha256>,
}

impl Stream {
    fn open(
        name: &'static str,
        path: &Path,
        max_line: usize,
        max_bytes: u64,
        hash: bool,
    ) -> Result<Self, String> {
        let before = path
            .symlink_metadata()
            .map_err(|e| format!("{name}: {e}"))?;
        if !before.is_file() || before.len() > max_bytes {
            return Err(format!("{name}: expected bounded regular file"));
        }
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(0x0004 | 0x0100);
        }
        let file = opts.open(path).map_err(|e| format!("{name}: {e}"))?;
        let meta = file.metadata().map_err(|e| format!("{name}: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (before.dev(), before.ino()) != (meta.dev(), meta.ino()) {
                return Err(format!("{name}: changed during open"));
            }
        }
        if !meta.is_file() || meta.len() != before.len() {
            return Err(format!("{name}: changed during open"));
        }
        Ok(Self {
            name,
            reader: BufReader::new(file),
            max_line,
            line: 0,
            consumed: 0,
            expected_len: meta.len(),
            modified: meta.modified().ok(),
            hasher: hash.then(Sha256::new),
        })
    }

    fn err(&self, msg: impl std::fmt::Display) -> String {
        format!("{}:{}: {msg}", self.name, self.line)
    }

    fn next_line<'a>(&mut self, buf: &'a mut String) -> Result<Option<&'a str>, String> {
        buf.clear();
        let next_no = self
            .line
            .checked_add(1)
            .ok_or_else(|| self.err("line overflow"))?;
        let n = self
            .reader
            .by_ref()
            .take(self.max_line as u64)
            .read_line(buf)
            .map_err(|e| format!("{}:{next_no}: {e}", self.name))?;
        if n == 0 {
            return Ok(None);
        }
        self.line = next_no;
        self.consumed = self
            .consumed
            .checked_add(n as u64)
            .ok_or_else(|| self.err("byte overflow"))?;
        if let Some(h) = &mut self.hasher {
            h.update(buf.as_bytes());
        }
        buf.strip_suffix('\n')
            .map(Some)
            .ok_or_else(|| self.err("overlong or unterminated LF line"))
    }

    fn finish(mut self) -> Result<Option<[u8; 32]>, String> {
        if !self
            .reader
            .fill_buf()
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Err(self.err("trailing data"));
        }
        let after = self.reader.get_ref().metadata().map_err(|e| self.err(e))?;
        if after.len() != self.expected_len
            || after.modified().ok() != self.modified
            || self.consumed != self.expected_len
        {
            return Err(self.err("file changed during read"));
        }
        Ok(self.hasher.map(|h| h.finalize().into()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Pos {
    height: u32,
    hash: [u8; 32],
    work: [u8; 32],
}

fn split_exact<const N: usize>(s: &str, sep: char) -> Result<[&str; N], String> {
    let mut it = s.split(sep);
    let mut out = [""; N];
    for slot in &mut out {
        *slot = it.next().ok_or_else(|| "missing field".to_string())?;
    }
    if it.next().is_some() {
        return Err("unexpected extra field".into());
    }
    Ok(out)
}

fn parse_u64(s: &str) -> Result<u64, String> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("non-canonical decimal integer".into());
    }
    s.parse().map_err(|_| "decimal integer overflow".into())
}

fn parse_u32(s: &str) -> Result<u32, String> {
    u32::try_from(parse_u64(s)?).map_err(|_| "u32 overflow".into())
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err("expected lowercase hex digit".into()),
    }
}

fn hex32(s: &str) -> Result<[u8; 32], String> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return Err("expected 64 lowercase hex digits".into());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = (hex_nibble(b[2 * i])? << 4) | hex_nibble(b[2 * i + 1])?;
    }
    Ok(out)
}

fn rev32(mut bytes: [u8; 32]) -> [u8; 32] {
    bytes.reverse();
    bytes
}

fn parse_pos(s: &str) -> Result<Pos, String> {
    let [h_s, g_s, hash_s, work_s] = split_exact(s, ':')?;
    let height = parse_u32(h_s)?;
    if parse_u64(g_s)? != u64::from(height) + 1 {
        return Err("generation mismatch".into());
    }
    Ok(Pos {
        height,
        hash: hex32(hash_s)?,
        work: hex32(work_s)?,
    })
}

fn check_seq(prev: &mut u64, s: &str) -> Result<(), String> {
    let seq = parse_u64(s)?;
    if prev.checked_add(1) != Some(seq) {
        return Err(format!("non-consecutive sequence {seq} after {prev}"));
    }
    *prev = seq;
    Ok(())
}

fn parse_manifest_row(
    row: &str,
    height: u32,
    parent: [u8; 32],
    genesis: [u8; 32],
) -> Result<[u8; 32], String> {
    let [h_s, hash_s, par_s, len_s, sha_s] = split_exact(row, ',')?;
    let (h, hash, par, len, _) = (
        parse_u32(h_s)?,
        hex32(hash_s)?,
        hex32(par_s)?,
        parse_u32(len_s)?,
        hex32(sha_s)?,
    );
    if h != height || par != parent || !(81..=4_000_000).contains(&len) {
        return Err("invalid manifest row".into());
    }
    if height == 0 && (hash != genesis || len != GENESIS_LEN) {
        return Err("mainnet genesis anchor mismatch".into());
    }
    Ok(hash)
}

fn parse_ref_row(row: &str, height: u32, hash: [u8; 32], work: [u8; 32]) -> Result<(), String> {
    let [h_s, hash_s, work_s, status] = split_exact(row, ',')?;
    if parse_u32(h_s)? != height
        || hex32(hash_s)? != hash
        || hex32(work_s)? != work
        || status != "BLOCK_VALID_SCRIPTS"
    {
        return Err("reference row mismatch".into());
    }
    Ok(())
}

pub(super) fn compare(
    manifest: &Path,
    reference: &Path,
    candidate: &Path,
    expected_index_digest: &str,
    expected_last: u32,
    expected_tip: &str,
    final_coin_count: u64,
) -> Result<(), Box<dyn Error>> {
    if expected_last == 0 || expected_last > MAX_LAST_HEIGHT {
        return Err("expected_last out of bounds".into());
    }
    let expected_digest = hex32(expected_index_digest)?;
    let expected_tip_bytes = hex32(expected_tip)?;
    if expected_last == MAX_LAST_HEIGHT && expected_tip != FROZEN_TIP {
        return Err("expected_tip does not match frozen mainnet tip".into());
    }
    let genesis_display = hex32(GENESIS_DISPLAY)?;
    let mut mf = Stream::open("manifest", manifest, MAX_CSV_LINE, MAX_CSV_BYTES, true)?;
    let mut rf = Stream::open("reference", reference, MAX_REF_LINE, MAX_REF_BYTES, false)?;
    let mut cf = Stream::open("candidate", candidate, MAX_CAND_LINE, MAX_CAND_BYTES, false)?;
    let (mut mbuf, mut rbuf, mut cbuf) = (
        String::with_capacity(MAX_CSV_LINE),
        String::with_capacity(MAX_REF_LINE),
        String::with_capacity(MAX_CAND_LINE),
    );
    if mf.next_line(&mut mbuf)? != Some(CSV_HEADER) {
        return Err(mf.err("invalid manifest header").into());
    }
    let row0 = mf
        .next_line(&mut mbuf)?
        .ok_or_else(|| mf.err("missing genesis row"))?;
    let mut prev_display =
        parse_manifest_row(row0, 0, [0; 32], genesis_display).map_err(|e| mf.err(e))?;
    let start = cf
        .next_line(&mut cbuf)?
        .ok_or_else(|| cf.err("missing start record"))?;
    let [k, id, last_s, now_s, resume] = split_exact(start, '\t').map_err(|e| cf.err(e))?;
    if k != "start"
        || id != expected_index_digest
        || parse_u32(last_s).map_err(|e| cf.err(e))? != expected_last
        || parse_u64(now_s).map_err(|e| cf.err(e))? != FIXED_NOW
        || resume != "resume=false"
    {
        return Err(cf.err("invalid start record").into());
    }
    let open = cf
        .next_line(&mut cbuf)?
        .ok_or_else(|| cf.err("missing open record"))?;
    let [ok, pos_s] = split_exact(open, '\t').map_err(|e| cf.err(e))?;
    let mut cur = parse_pos(pos_s).map_err(|e| cf.err(e))?;
    if ok != "open"
        || cur
            != (Pos {
                height: 0,
                hash: rev32(genesis_display),
                work: GENESIS_WORK,
            })
    {
        return Err(cf.err("invalid genesis open position").into());
    }
    let (mut prev_seq, mut prune_due, mut finished) = (0u64, false, false);
    while let Some(row) = cf.next_line(&mut cbuf)? {
        if finished {
            return Err(cf.err("trailing record after finish").into());
        }
        if prune_due != row.starts_with("Prune\t") {
            return Err(cf.err("unexpected or missing Prune").into());
        }
        match row.split('\t').next() {
            Some("Apply") => {
                let [_, seq_s, req_s, pre_s, post_s] =
                    split_exact(row, '\t').map_err(|e| cf.err(e))?;
                check_seq(&mut prev_seq, seq_s).map_err(|e| cf.err(e))?;
                let _ = hex32(req_s).map_err(|e| cf.err(e))?;
                let (pre, post) = (
                    parse_pos(pre_s).map_err(|e| cf.err(e))?,
                    parse_pos(post_s).map_err(|e| cf.err(e))?,
                );
                let next_h = cur
                    .height
                    .checked_add(1)
                    .ok_or_else(|| cf.err("height overflow"))?;
                if pre != cur
                    || next_h > expected_last
                    || post.height != next_h
                    || post.work <= cur.work
                {
                    return Err(cf.err("invalid Apply transition").into());
                }
                let mrow = mf
                    .next_line(&mut mbuf)?
                    .ok_or_else(|| mf.err("unexpected EOF"))?;
                let display = parse_manifest_row(mrow, next_h, prev_display, genesis_display)
                    .map_err(|e| mf.err(e))?;
                if post.hash != rev32(display) {
                    return Err(cf.err("Apply hash disagrees with manifest").into());
                }
                let rrow = rf
                    .next_line(&mut rbuf)?
                    .ok_or_else(|| rf.err("unexpected EOF"))?;
                parse_ref_row(rrow, next_h, display, post.work).map_err(|e| rf.err(e))?;
                prev_display = display;
                cur = post;
                // Cold direct replay has no readers. One batch covers the 16-block cadence.
                prune_due = cur.height > 288
                    && (cur.height.is_multiple_of(16) || cur.height == expected_last);
            }
            Some("Prune") => {
                let [_, seq_s, req_s, pre_s, post_s] =
                    split_exact(row, '\t').map_err(|e| cf.err(e))?;
                prune_due = false;
                check_seq(&mut prev_seq, seq_s).map_err(|e| cf.err(e))?;
                let _ = hex32(req_s).map_err(|e| cf.err(e))?;
                if parse_pos(pre_s).map_err(|e| cf.err(e))? != cur
                    || parse_pos(post_s).map_err(|e| cf.err(e))? != cur
                {
                    return Err(cf.err("Prune must preserve pre=post").into());
                }
            }
            Some("finish") => {
                let [_, fid, tip_s, count_s] = split_exact(row, '\t').map_err(|e| cf.err(e))?;
                if cur.height != expected_last
                    || fid != expected_index_digest
                    || parse_pos(tip_s).map_err(|e| cf.err(e))? != cur
                    || parse_u64(count_s).map_err(|e| cf.err(e))? != final_coin_count
                {
                    return Err(cf.err("invalid finish record").into());
                }
                finished = true;
            }
            _ => return Err(cf.err("unexpected candidate record").into()),
        }
    }
    if !finished || prev_display != expected_tip_bytes {
        return Err("incomplete trace or tip mismatch".into());
    }
    let digest = mf.finish()?.ok_or("missing manifest digest")?;
    rf.finish()?;
    cf.finish()?;
    if digest != expected_digest {
        return Err("manifest digest mismatch".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
    fn fixture() -> (String, String, String, String, String) {
        let mut mf = format!(
            "{CSV_HEADER}\n0,{GENESIS_DISPLAY},{:064x},{GENESIS_LEN},{:064x}\n",
            0u8, 0u8
        );
        let (mut rf, mut evs, mut prev_d) =
            (String::new(), String::new(), GENESIS_DISPLAY.to_string());
        let mut prev_pos = format!(
            "0:1:{}:{:064x}",
            hex(&rev32(hex32(GENESIS_DISPLAY).unwrap())),
            0x1_0001_0001u128
        );

        for h in 1u32..=17 {
            let d = format!("{:064x}", 0xaa00u128 + u128::from(h));
            let w = format!("{:064x}", 0x1_0001_0001u128 * (u128::from(h) + 1));
            mf.push_str(&format!("{h},{d},{prev_d},215,{:064x}\n", h));
            rf.push_str(&format!("{h},{d},{w},BLOCK_VALID_SCRIPTS\n"));
            let pos = format!(
                "{h}:{}:{}:{w}",
                u64::from(h) + 1,
                hex(&rev32(hex32(&d).unwrap()))
            );
            let seq = h;
            evs.push_str(&format!("Apply\t{seq}\t{:064x}\t{prev_pos}\t{pos}\n", seq));
            prev_d = d;
            prev_pos = pos;
        }
        let dig = hex(&Sha256::digest(mf.as_bytes()));
        let cf = format!(
            "start\t{dig}\t17\t{FIXED_NOW}\tresume=false\nopen\t0:1:{}:{:064x}\n{evs}finish\t{dig}\t{prev_pos}\t42\n",
            hex(&rev32(hex32(GENESIS_DISPLAY).unwrap())),
            0x1_0001_0001u128
        );
        (mf, rf, cf, dig, prev_d)
    }
    fn run(mf: &str, rf: &str, cf: &str, dig: &str, tip: &str) -> Result<(), Box<dyn Error>> {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "xtask-hist-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let dir = TempDir(path);
        let (mp, rp, cp) = (
            dir.0.join("m.csv"),
            dir.0.join("r.csv"),
            dir.0.join("c.log"),
        );
        fs::write(&mp, mf)?;
        fs::write(&rp, rf)?;
        fs::write(&cp, cf)?;
        compare(&mp, &rp, &cp, dig, 17, tip, 42)
    }

    #[test]
    fn valid_and_regression_vectors() {
        let (mf, rf, cf, dig, tip) = fixture();
        assert!(run(&mf, &rf, &cf, &dig, &tip).is_ok());
        assert!(run(&mf, &rf, &cf, &format!("{:064x}", 1u8), &tip).is_err());
        assert!(run(&mf, &rf, &cf, &dig, &format!("{:064x}", 1u8)).is_err());
        for (a, b) in [
            ("height,", "Height,"),
            (",285,", ",286,"),
            ("8ce26f,0000", "8ce26e,0000"),
            ("8ce26f,215", "8ce26e,215"),
            (",215,", ",80,"),
            (",215,", ",4000001,"),
            ("\n1,", "\n01,"),
            ("aa01,", "AA01,"),
        ] {
            let m2 = mf.replace(a, b);
            let d2 = hex(&Sha256::digest(m2.as_bytes()));
            assert!(
                run(&m2, &rf, &cf.replace(&dig, &d2), &d2, &tip).is_err(),
                "mf {a}->{b}"
            );
        }
        let m_extra = format!("{mf}18,{:064x},{tip},215,{:064x}\n", 0xbbu8, 18u8);
        let d_extra = hex(&Sha256::digest(m_extra.as_bytes()));
        assert!(run(&m_extra, &rf, &cf.replace(&dig, &d_extra), &d_extra, &tip).is_err());
        for (a, b) in [
            ("BLOCK_VALID_SCRIPTS", "BLOCK_VALID_TREE"),
            ("000200020002", "000200020003"),
            ("aa01,", "aa99,"),
        ] {
            assert!(
                run(&mf, &rf.replace(a, b), &cf, &dig, &tip).is_err(),
                "rf {a}->{b}"
            );
        }
        assert!(
            run(
                &mf,
                &format!("{rf}18,{tip},{:064x},BLOCK_VALID_SCRIPTS\n", 1u8),
                &cf,
                &dig,
                &tip
            )
            .is_err()
        );
        for (a, b) in [
            ("resume=false", "resume=true"),
            ("\t1780000000\t", "\t1780000001\t"),
            ("000100010001\n", "000100010002\n"),
            ("\t1:2:", "\t1:3:"),
            ("Apply\t2\t", "Apply\t3\t"),
            ("Apply\t1\t0000", "Apply\t1\t000A"),
            ("000200020002\n", "000100010001\n"),
            ("\t42\n", "\t43\n"),
            ("\n", "\r\n"),
        ] {
            assert!(
                run(&mf, &rf, &cf.replace(a, b), &dig, &tip).is_err(),
                "cf {a}->{b}"
            );
        }
        let bad_cands = [
            format!("start\t{dig}\t17\t{FIXED_NOW}\tresume=false\n{cf}"),
            cf.replace(
                "Apply\t1\t",
                &format!(
                    "Prune\t0\t{:064x}\t0:1:{}:{:064x}\t0:1:{}:{:064x}\nApply\t1\t",
                    0u8,
                    hex(&rev32(hex32(GENESIS_DISPLAY).unwrap())),
                    0x1_0001_0001u128,
                    hex(&rev32(hex32(GENESIS_DISPLAY).unwrap())),
                    0x1_0001_0001u128
                ),
            ),
            cf.replace(
                "Apply\t2\t",
                &format!(
                    "Prune\t2\t{:064x}\t1:2:{}:{:064x}\t1:2:{}:{:064x}\nApply\t3\t",
                    2u8,
                    hex(&rev32(hex32(&format!("{:064x}", 0xaa01u128)).unwrap())),
                    0x2_0002_0002u128,
                    hex(&rev32(hex32(&format!("{:064x}", 0xaa01u128)).unwrap())),
                    0x2_0002_0002u128
                ),
            ),
            cf.rsplit_once('\n')
                .unwrap()
                .0
                .rsplit_once('\n')
                .unwrap()
                .0
                .to_string()
                + "\n",
            format!(
                "{cf}finish\t{dig}\t0:1:{}:{:064x}\t42\n",
                hex(&rev32(hex32(GENESIS_DISPLAY).unwrap())),
                0x1_0001_0001u128
            ),
            cf.trim_end_matches('\n').to_string(),
        ];
        for (i, bad) in bad_cands.iter().enumerate() {
            assert!(run(&mf, &rf, bad, &dig, &tip).is_err(), "bad_cand {i}");
        }
    }
}
