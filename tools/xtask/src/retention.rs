//! Hardened lossless coin-checkpoint pack/unpack, streaming comparator, and
//! 60-cut contiguous-triple grouping for M4 Run A / Q01 / Q05 evidence.
//!
//! Delta format (`subcoin/delta/2\0`, 128-byte header):
//! - `[0..16]`   delta magic `b"subcoin/delta/2\0"`
//! - `[16..48]`  genesis hash (mainnet)
//! - `[48..80]`  expected `base_tip` (binds delta to exact parent checkpoint)
//! - `[80..84]`  `base_height` (u32 LE)
//! - `[84..116]` `new_tip`
//! - `[116..120]` `new_height` (u32 LE, must satisfy `new_height > base_height`)
//! - `[120..128]` `new_count` (u64 LE)
//!
//! Followed by C/D/I run-length opcodes. Both `pack` and `unpack` enforce full
//! canonical coin semantics (strictly increasing `(txid, vout)`, `vout != u32::MAX`,
//! `sats <= MAX_MONEY`, cumulative sum `<= MAX_MONEY`, `birth in 1..=height`,
//! `coinbase <= 1`, `script_len <= 10_000`, non-OP_RETURN script, and
//! `height == 0 => count == 0 && tip == GENESIS`).

use std::io::{self, BufWriter, Read, Write};

const COINS_MAGIC: [u8; 16] = *b"subcoin/coins/1\0";
const DELTA_MAGIC: [u8; 16] = *b"subcoin/delta/2\0";
const COINS_HEADER_LEN: usize = 88;
const DELTA_HEADER_LEN: usize = 128;
const FIXED_LEN: usize = 53;
const MAX_SCRIPT: usize = 10_000;
const MAX_REC: usize = FIXED_LEN + MAX_SCRIPT;
const MAX_MONEY: u64 = 2_100_000_000_000_000;
const LIMIT: u64 = 1 << 40;
const MAX_INSERT: u64 = 128;
const OP_RETURN: u8 = 0x6a;

pub const MAINNET_GENESIS: [u8; 32] = [
    0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7, 0x4f,
    0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00,
];

pub const Q02_CUT_HEIGHTS: [u32; 60] = [
    0, 1, 91721, 91722, 91723, 91811, 91812, 91813, 91841, 91842, 91843, 91879, 91880, 91881,
    100000, 170059, 170060, 170061, 200000, 209999, 210000, 210001, 227930, 227931, 227932, 300000,
    363724, 363725, 363726, 388380, 388381, 388382, 400000, 419327, 419328, 419329, 419999, 420000,
    420001, 481823, 481824, 481825, 500000, 600000, 629999, 630000, 630001, 692260, 692261, 692262,
    700000, 709631, 709632, 709633, 800000, 839999, 840000, 840001, 900000, 935000,
];

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct CoinKey {
    txid: [u8; 32],
    vout: u32,
}

struct SemanticChecker {
    height: u32,
    prev: Option<CoinKey>,
    total_sats: u64,
}

impl SemanticChecker {
    fn new(height: u32) -> Self {
        Self {
            height,
            prev: None,
            total_sats: 0,
        }
    }

    fn check(&mut self, rec: &[u8]) -> io::Result<CoinKey> {
        if rec.len() < FIXED_LEN || rec.len() > MAX_REC {
            return Err(bad("record length out of bounds"));
        }
        let mut txid = [0u8; 32];
        txid.copy_from_slice(&rec[0..32]);
        let vout = u32::from_le_bytes(rec[32..36].try_into().map_err(|_| bad("vout"))?);
        if vout == u32::MAX {
            return Err(bad("invalid vout u32::MAX"));
        }
        let value = u64::from_le_bytes(rec[36..44].try_into().map_err(|_| bad("value"))?);
        if value > MAX_MONEY {
            return Err(bad("coin value exceeds MAX_MONEY"));
        }
        self.total_sats = self
            .total_sats
            .checked_add(value)
            .filter(|&sum| sum <= MAX_MONEY)
            .ok_or_else(|| bad("cumulative value exceeds MAX_MONEY"))?;
        let birth = u32::from_le_bytes(rec[44..48].try_into().map_err(|_| bad("birth"))?);
        if birth == 0 || birth > self.height {
            return Err(bad("coin birth height out of range"));
        }
        let coinbase = rec[48];
        if coinbase > 1 {
            return Err(bad("coinbase flag must be 0 or 1"));
        }
        let slen = u32::from_le_bytes(rec[49..53].try_into().map_err(|_| bad("slen"))?) as usize;
        if slen > MAX_SCRIPT || rec.len() != FIXED_LEN + slen {
            return Err(bad("script length mismatch"));
        }
        if rec.get(FIXED_LEN) == Some(&OP_RETURN) {
            return Err(bad("OP_RETURN coin forbidden in UTXO set"));
        }
        let key = CoinKey { txid, vout };
        if let Some(prev) = self.prev
            && key <= prev
        {
            return Err(bad("outpoints not strictly ordered"));
        }
        self.prev = Some(key);
        Ok(key)
    }
}

fn read_coins_header(
    r: &mut impl Read,
    height: u32,
    expected_tip: Option<[u8; 32]>,
) -> io::Result<([u8; 32], u64)> {
    let mut hdr = [0u8; COINS_HEADER_LEN];
    r.read_exact(&mut hdr)?;
    if hdr[..16] != COINS_MAGIC {
        return Err(bad("invalid coins magic"));
    }
    if hdr[16..48] != MAINNET_GENESIS {
        return Err(bad("genesis mismatch"));
    }
    let mut tip = [0u8; 32];
    tip.copy_from_slice(&hdr[48..80]);
    let count = u64::from_le_bytes(hdr[80..88].try_into().map_err(|_| bad("count"))?);
    if count > LIMIT {
        return Err(bad("coin count out of range"));
    }
    if let Some(want) = expected_tip
        && tip != want
    {
        return Err(bad("checkpoint tip mismatch"));
    }
    if height == 0 && (count != 0 || tip != MAINNET_GENESIS) {
        return Err(bad("height 0 must have genesis tip and 0 coins"));
    }
    Ok((tip, count))
}

fn read_raw_record(r: &mut impl Read, buf: &mut [u8; MAX_REC]) -> io::Result<usize> {
    r.read_exact(&mut buf[..FIXED_LEN])?;
    let slen = u32::from_le_bytes(buf[49..53].try_into().map_err(|_| bad("slen"))?) as usize;
    if slen > MAX_SCRIPT {
        return Err(bad("script length exceeds MAX_SCRIPT"));
    }
    r.read_exact(&mut buf[FIXED_LEN..FIXED_LEN + slen])?;
    Ok(FIXED_LEN + slen)
}

fn read_checked_record(
    r: &mut impl Read,
    remaining: &mut u64,
    checker: &mut SemanticChecker,
    buf: &mut [u8; MAX_REC],
) -> io::Result<Option<(CoinKey, usize)>> {
    if *remaining == 0 {
        return Ok(None);
    }
    *remaining -= 1;
    let len = read_raw_record(r, buf)?;
    let key = checker.check(&buf[..len])?;
    Ok(Some((key, len)))
}

fn ensure_eof(r: &mut impl Read) -> io::Result<()> {
    let mut tail = [0u8; 1];
    if r.read(&mut tail)? != 0 {
        return Err(bad("trailing bytes at EOF"));
    }
    Ok(())
}

/// Encodes a one-level bound delta from `base` (`base_height`, `base_tip`) to
/// `new` (`new_height`, `new_tip`). Validates both input streams semantically.
pub fn pack_delta(
    mut base: impl Read,
    base_height: u32,
    base_tip: [u8; 32],
    mut new: impl Read,
    new_height: u32,
    new_tip: [u8; 32],
    out: impl Write,
) -> io::Result<()> {
    if new_height <= base_height {
        return Err(bad("delta new_height must exceed base_height"));
    }
    let (_, mut base_rem) = read_coins_header(&mut base, base_height, Some(base_tip))?;
    let (_, mut new_rem) = read_coins_header(&mut new, new_height, Some(new_tip))?;
    let new_count = new_rem;

    let mut hdr = [0u8; DELTA_HEADER_LEN];
    hdr[0..16].copy_from_slice(&DELTA_MAGIC);
    hdr[16..48].copy_from_slice(&MAINNET_GENESIS);
    hdr[48..80].copy_from_slice(&base_tip);
    hdr[80..84].copy_from_slice(&base_height.to_le_bytes());
    hdr[84..116].copy_from_slice(&new_tip);
    hdr[116..120].copy_from_slice(&new_height.to_le_bytes());
    hdr[120..128].copy_from_slice(&new_count.to_le_bytes());

    let mut out = BufWriter::new(out);
    out.write_all(&hdr)?;

    let mut base_chk = SemanticChecker::new(base_height);
    let mut new_chk = SemanticChecker::new(new_height);
    let mut a_buf = [0u8; MAX_REC];
    let mut b_buf = [0u8; MAX_REC];
    let mut a = read_checked_record(&mut base, &mut base_rem, &mut base_chk, &mut a_buf)?;
    let mut b = read_checked_record(&mut new, &mut new_rem, &mut new_chk, &mut b_buf)?;

    let mut staged = Vec::new();
    let mut tag = 0u8;
    let mut run_len = 0u64;

    let flush_run =
        |out: &mut BufWriter<_>, tag: u8, count: u64, staged: &[u8]| -> io::Result<()> {
            if count == 0 {
                return Ok(());
            }
            out.write_all(&[tag])?;
            out.write_all(&count.to_le_bytes())?;
            if tag == b'I' {
                out.write_all(staged)?;
            }
            Ok(())
        };

    loop {
        let ev = match (a, b) {
            (None, None) => break,
            (Some(_), None) => b'D',
            (None, Some(_)) => b'I',
            (Some((ak, alen)), Some((bk, blen))) => {
                if ak < bk {
                    b'D'
                } else if bk < ak {
                    b'I'
                } else if a_buf[..alen] == b_buf[..blen] {
                    b'C'
                } else {
                    b'D'
                }
            }
        };
        if ev != tag {
            flush_run(&mut out, tag, run_len, &staged)?;
            staged.clear();
            tag = ev;
            run_len = 0;
        }
        if ev == b'I' {
            let (_, blen) = b.ok_or_else(|| bad("missing insert"))?;
            staged.extend_from_slice(&(blen as u16).to_le_bytes());
            staged.extend_from_slice(&b_buf[..blen]);
        }
        if ev == b'C' || ev == b'D' {
            a = read_checked_record(&mut base, &mut base_rem, &mut base_chk, &mut a_buf)?;
        }
        if ev == b'C' || ev == b'I' {
            b = read_checked_record(&mut new, &mut new_rem, &mut new_chk, &mut b_buf)?;
        }
        run_len += 1;
        if ev == b'I' && run_len == MAX_INSERT {
            flush_run(&mut out, tag, run_len, &staged)?;
            staged.clear();
            run_len = 0;
        }
    }
    flush_run(&mut out, tag, run_len, &staged)?;
    ensure_eof(&mut base)?;
    ensure_eof(&mut new)?;
    out.flush()
}

/// Restores a canonical `subcoin/coins/1` stream from `base` + bound `delta`,
/// verifying `base_tip`/`base_height`, `new_height`/`new_tip`, exact EOF, and
/// full semantic coin invariants on every emitted record.
pub fn unpack_delta(
    mut base: impl Read,
    expected_base_height: u32,
    mut delta: impl Read,
    expected_new_height: u32,
    expected_new_tip: [u8; 32],
    mut out: impl Write,
) -> io::Result<()> {
    let mut dhdr = [0u8; DELTA_HEADER_LEN];
    delta.read_exact(&mut dhdr)?;
    if dhdr[0..16] != DELTA_MAGIC {
        return Err(bad("invalid delta magic"));
    }
    if dhdr[16..48] != MAINNET_GENESIS {
        return Err(bad("delta genesis mismatch"));
    }
    let mut delta_base_tip = [0u8; 32];
    delta_base_tip.copy_from_slice(&dhdr[48..80]);
    let delta_base_height =
        u32::from_le_bytes(dhdr[80..84].try_into().map_err(|_| bad("base_height"))?);
    let mut delta_new_tip = [0u8; 32];
    delta_new_tip.copy_from_slice(&dhdr[84..116]);
    let delta_new_height =
        u32::from_le_bytes(dhdr[116..120].try_into().map_err(|_| bad("new_height"))?);
    let delta_count = u64::from_le_bytes(dhdr[120..128].try_into().map_err(|_| bad("new_count"))?);

    if delta_base_height != expected_base_height
        || delta_new_height != expected_new_height
        || delta_new_height <= delta_base_height
        || delta_new_tip != expected_new_tip
        || delta_count > LIMIT
    {
        return Err(bad("delta header identity mismatch"));
    }
    let (_, base_count) = read_coins_header(&mut base, delta_base_height, Some(delta_base_tip))?;

    let mut out_hdr = [0u8; COINS_HEADER_LEN];
    out_hdr[0..16].copy_from_slice(&COINS_MAGIC);
    out_hdr[16..48].copy_from_slice(&MAINNET_GENESIS);
    out_hdr[48..80].copy_from_slice(&delta_new_tip);
    out_hdr[80..88].copy_from_slice(&delta_count.to_le_bytes());
    out.write_all(&out_hdr)?;

    let mut base_chk = SemanticChecker::new(delta_base_height);
    let mut out_chk = SemanticChecker::new(delta_new_height);
    let mut left = base_count;
    let mut emitted = 0u64;
    let mut rec = [0u8; MAX_REC];
    let mut tag = [0u8; 1];

    while delta.read(&mut tag)? != 0 {
        let mut c = [0u8; 8];
        delta.read_exact(&mut c)?;
        let n = u64::from_le_bytes(c);
        if n == 0 || n > LIMIT {
            return Err(bad("invalid run count"));
        }
        match tag[0] {
            b'C' => {
                if n > left || n > delta_count - emitted {
                    return Err(bad("copy run exceeds remaining"));
                }
                left -= n;
                emitted += n;
                for _ in 0..n {
                    let len = read_raw_record(&mut base, &mut rec)?;
                    let _ = base_chk.check(&rec[..len])?;
                    let _ = out_chk.check(&rec[..len])?;
                    out.write_all(&rec[..len])?;
                }
            }
            b'D' => {
                if n > left {
                    return Err(bad("delete run exceeds remaining"));
                }
                left -= n;
                for _ in 0..n {
                    let len = read_raw_record(&mut base, &mut rec)?;
                    let _ = base_chk.check(&rec[..len])?;
                }
            }
            b'I' => {
                if n > MAX_INSERT || n > delta_count - emitted {
                    return Err(bad("insert run exceeds remaining"));
                }
                emitted += n;
                for _ in 0..n {
                    let mut w = [0u8; 2];
                    delta.read_exact(&mut w)?;
                    let width = u16::from_le_bytes(w) as usize;
                    if !(FIXED_LEN..=MAX_REC).contains(&width)
                        || read_raw_record(&mut delta, &mut rec)? != width
                    {
                        return Err(bad("invalid insert record width"));
                    }
                    let _ = out_chk.check(&rec[..width])?;
                    out.write_all(&rec[..width])?;
                }
            }
            _ => return Err(bad("unknown delta opcode")),
        }
    }
    if left != 0 || emitted != delta_count {
        return Err(bad("record accounting mismatch"));
    }
    ensure_eof(&mut base)?;
    out.flush()
}

/// Bounded 8 KiB streaming byte comparator distinguishing clean EOF,
/// `UnexpectedEof` (short expected stream), trailing bytes, and byte mismatch.
pub struct Compare<R: Read> {
    pub expected: R,
    pub compared: u64,
}

impl<R: Read> Compare<R> {
    pub fn new(expected: R) -> Self {
        Self {
            expected,
            compared: 0,
        }
    }

    pub fn finish(&mut self) -> io::Result<()> {
        let mut b = [0u8; 1];
        match self.expected.read(&mut b)? {
            0 => Ok(()),
            _ => Err(bad("trailing bytes in expected stream")),
        }
    }
}

impl<R: Read> Write for Compare<R> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut expected_buf = [0u8; 8192];
        let mut done = 0usize;
        while done < buf.len() {
            let n = (buf.len() - done).min(expected_buf.len());
            self.expected.read_exact(&mut expected_buf[..n])?;
            for i in 0..n {
                if expected_buf[i] != buf[done + i] {
                    return Err(bad(format!(
                        "mismatch at offset {}",
                        self.compared + done as u64 + i as u64
                    )));
                }
            }
            done += n;
        }
        self.compared = self
            .compared
            .checked_add(buf.len() as u64)
            .ok_or_else(|| bad("compared offset overflow"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Groups the 60 Q02 cut heights into minimal contiguous triples `(height, base_height)`.
pub fn group_q02_cuts(heights: &[u32]) -> io::Result<Vec<(u32, u32)>> {
    if heights != Q02_CUT_HEIGHTS {
        return Err(bad("cut manifest does not match exact Q02 60-cut schedule"));
    }
    let mut out = Vec::with_capacity(heights.len());
    let mut i = 0;
    while i < heights.len() {
        let base = heights[i];
        out.push((base, base));
        let mut j = 1;
        while j < 3 && i + j < heights.len() && heights[i + j] == heights[i + j - 1] + 1 {
            out.push((heights[i + j], base));
            j += 1;
        }
        i += j;
    }
    Ok(out)
}

fn parse_hash32(hex: &str) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    if hex.len() != 64 {
        return Err("expected 64-char hex hash".into());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)?;
    }
    Ok(out)
}

pub(super) fn cli_pack(
    base: &std::path::Path,
    base_height: u32,
    base_tip_hex: &str,
    new: &std::path::Path,
    new_height: u32,
    new_tip_hex: &str,
    out: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let base_f = std::io::BufReader::new(std::fs::File::open(base)?);
    let new_f = std::io::BufReader::new(std::fs::File::open(new)?);
    let out_f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)?;
    pack_delta(
        base_f,
        base_height,
        parse_hash32(base_tip_hex)?,
        new_f,
        new_height,
        parse_hash32(new_tip_hex)?,
        out_f,
    )?;
    Ok(())
}

pub(super) fn cli_unpack_compare(
    base: &std::path::Path,
    base_height: u32,
    delta: &std::path::Path,
    new_height: u32,
    new_tip_hex: &str,
    expected: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let base_f = std::io::BufReader::new(std::fs::File::open(base)?);
    let delta_f = std::io::BufReader::new(std::fs::File::open(delta)?);
    let expected_f = std::io::BufReader::new(std::fs::File::open(expected)?);
    let mut cmp = Compare::new(expected_f);
    unpack_delta(
        base_f,
        base_height,
        delta_f,
        new_height,
        parse_hash32(new_tip_hex)?,
        &mut cmp,
    )?;
    cmp.finish()?;
    println!("restored_bytes={}", cmp.compared);
    Ok(())
}

pub(super) fn cli_q02_cuts() -> Result<(), Box<dyn std::error::Error>> {
    for (h, base) in group_q02_cuts(&Q02_CUT_HEIGHTS)? {
        println!("{h}\t{base}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_coin(
        tx_byte: u8,
        vout: u32,
        value: u64,
        birth: u32,
        coinbase: u8,
        script: &[u8],
    ) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&[tx_byte; 32]);
        v.extend_from_slice(&vout.to_le_bytes());
        v.extend_from_slice(&value.to_le_bytes());
        v.extend_from_slice(&birth.to_le_bytes());
        v.push(coinbase);
        v.extend_from_slice(&(script.len() as u32).to_le_bytes());
        v.extend_from_slice(script);
        v
    }

    fn mk_stream(tip: [u8; 32], coins: &[Vec<u8>]) -> Vec<u8> {
        let mut s = Vec::new();
        s.extend_from_slice(&COINS_MAGIC);
        s.extend_from_slice(&MAINNET_GENESIS);
        s.extend_from_slice(&tip);
        s.extend_from_slice(&(coins.len() as u64).to_le_bytes());
        for c in coins {
            s.extend_from_slice(c);
        }
        s
    }

    #[test]
    fn roundtrip_and_tamper_controls() {
        let tip1 = [0x11; 32];
        let tip2 = [0x22; 32];
        let c1 = mk_coin(0x01, 0, 5_000_000_000, 1, 1, &[0x51]);
        let c2 = mk_coin(0x02, 0, 1_000, 1, 0, &[0x51]);
        let c3 = mk_coin(0x03, 0, 2_000, 2, 0, &[0x51]);
        let base = mk_stream(tip1, &[c1.clone(), c2]);
        let new = mk_stream(tip2, &[c1, c3]);

        let mut delta = Vec::new();
        pack_delta(
            base.as_slice(),
            1,
            tip1,
            new.as_slice(),
            2,
            tip2,
            &mut delta,
        )
        .unwrap();

        // Streaming unpack directly into Compare<R> verifies byte-for-byte equality + exact EOF.
        let mut cmp = Compare::new(new.as_slice());
        unpack_delta(base.as_slice(), 1, delta.as_slice(), 2, tip2, &mut cmp).unwrap();
        cmp.finish().unwrap();
        assert_eq!(cmp.compared, new.len() as u64);

        // Control 1: Swapped base tip must be rejected.
        let wrong_base = mk_stream(
            [0x99; 32],
            &[mk_coin(0x01, 0, 5_000_000_000, 1, 1, &[0x51])],
        );
        assert!(
            unpack_delta(
                wrong_base.as_slice(),
                1,
                delta.as_slice(),
                2,
                tip2,
                io::sink()
            )
            .is_err()
        );

        // Control 2: Malformed coin semantics in delta insert (OP_RETURN + MAX_MONEY+1) rejected by unpack.
        let empty_base = mk_stream(MAINNET_GENESIS, &[]);
        let bad_coin = mk_coin(0x05, u32::MAX, MAX_MONEY + 1, 0, 2, &[OP_RETURN]);
        let mut bad_delta = vec![0u8; DELTA_HEADER_LEN];
        bad_delta[0..16].copy_from_slice(&DELTA_MAGIC);
        bad_delta[16..48].copy_from_slice(&MAINNET_GENESIS);
        bad_delta[48..80].copy_from_slice(&MAINNET_GENESIS);
        bad_delta[80..84].copy_from_slice(&0u32.to_le_bytes());
        bad_delta[84..116].copy_from_slice(&tip1);
        bad_delta[116..120].copy_from_slice(&1u32.to_le_bytes());
        bad_delta[120..128].copy_from_slice(&1u64.to_le_bytes());
        bad_delta.push(b'I');
        bad_delta.extend_from_slice(&1u64.to_le_bytes());
        bad_delta.extend_from_slice(&(bad_coin.len() as u16).to_le_bytes());
        bad_delta.extend_from_slice(&bad_coin);
        assert!(
            unpack_delta(
                empty_base.as_slice(),
                0,
                bad_delta.as_slice(),
                1,
                tip1,
                io::sink()
            )
            .is_err()
        );

        // Control 3: Compare catches trailing bytes, short expected (UnexpectedEof), and mismatch.
        let mut with_tail = new.clone();
        with_tail.push(0x00);
        let mut cmp_tail = Compare::new(with_tail.as_slice());
        unpack_delta(base.as_slice(), 1, delta.as_slice(), 2, tip2, &mut cmp_tail).unwrap();
        assert!(cmp_tail.finish().is_err());

        let mut cmp_short = Compare::new(&new[..new.len() - 1]);
        let err = unpack_delta(
            base.as_slice(),
            1,
            delta.as_slice(),
            2,
            tip2,
            &mut cmp_short,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);

        let mut flipped = new.clone();
        flipped[90] ^= 0x01;
        let mut cmp_flip = Compare::new(flipped.as_slice());
        assert!(
            unpack_delta(base.as_slice(), 1, delta.as_slice(), 2, tip2, &mut cmp_flip).is_err()
        );

        // Control 4: Height 0 with non-genesis tip rejected.
        let bad_gen = mk_stream(tip1, &[]);
        assert!(
            pack_delta(
                bad_gen.as_slice(),
                0,
                tip1,
                new.as_slice(),
                2,
                tip2,
                io::sink()
            )
            .is_err()
        );

        // Control 5: 60-cut grouping yields optimal 27 groups.
        let grouped = group_q02_cuts(&Q02_CUT_HEIGHTS).unwrap();
        assert_eq!(grouped.len(), 60);
        let bases: std::collections::BTreeSet<u32> = grouped.iter().map(|&(_, b)| b).collect();
        assert_eq!(bases.len(), 27);
        assert!(group_q02_cuts(&Q02_CUT_HEIGHTS[..59]).is_err());
    }
}
