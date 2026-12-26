//! Local differential probe for native Rust validation of archived early mainnet blocks.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::Path;
use std::process::ExitCode;
use subcoin_chainstate::add_work;
use subcoin_chainstate::{
    extension::{self, Anchor},
    lineage::Lineage,
};
use subcoin_consensus::ancestry::Context;
use subcoin_consensus::difficulty::block_work;
use subcoin_consensus::flags::Network;
use subcoin_consensus::{Change, Coin, Hash, OutPoint};
use subcoin_crypto::ScriptVerifier;

const PINNED_NOW: u64 = 1_780_000_000;
const MAX_HEIGHT: u32 = 91_881;
const MAX_BLOCK_BYTES: usize = 4_000_000;
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 1_000_000;
const MAX_CSV_ROWS: usize = 5_000_000;
const GENESIS_HASH_DISPLAY: &str =
    "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";

const PINNED_SHA256: &[(&str, &str)] = &[
    (
        "bip30/clean-91841.csv",
        "479f1c556741e4bfdc7a289b2d336aac013348070a9cbf17a79c2e2016673cb6",
    ),
    (
        "bip30/clean-91842.csv",
        "673802bbd8fd17c28f62e8fe6466da1873f6f915d86a4f3165f1b9f436067e53",
    ),
    (
        "bip30/clean-91879.csv",
        "8e657362f94db17f36f41ab32e7cbe673e8463f660a4975bacdcbea025f85be9",
    ),
    (
        "bip30/clean-91880.csv",
        "c9a8da806791bf57390026b061d6ab26c62b1ecb3c3d027488835a6cc7d35ee7",
    ),
    (
        "early/mainnet.bin",
        "dc0ac0a750e6cd98e3b1472a12b914d6ad6d8ce5055787200fe587a5c2917fbe",
    ),
    (
        "mainnet1/coins.csv",
        "19c3f4ea3e510ca32bc3f7a58002ba3608dd699215e58c13f3004b375b7ecb27",
    ),
    (
        "mainnet1/trace.csv",
        "02ae4f3e2b7d489d7ab9d64114a87db87e5f5967441c7db7fa3ad0d093cc2193",
    ),
    (
        "prefixA/genesis.bin",
        "5299fac924b5a2fc19a88876a0042c19ac4d11fe69c3f66e47516e26185f9e99",
    ),
];

const BIP30_SNAPSHOTS: &[(u32, &str)] = &[
    (91_841, "bip30/clean-91841.csv"),
    (91_842, "bip30/clean-91842.csv"),
    (91_879, "bip30/clean-91879.csv"),
    (91_880, "bip30/clean-91880.csv"),
];

fn sha256d(data: &[u8]) -> Hash {
    let mut h1 = [0u8; 32];
    h1.copy_from_slice(&Sha256::digest(data));
    let mut h2 = [0u8; 32];
    h2.copy_from_slice(&Sha256::digest(h1));
    h2
}

fn hex_iter(it: impl Iterator<Item = u8>) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::new();
    for b in it {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 0xf) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err("odd hex length".into());
    }
    let val = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let (Some(hi), Some(lo)) = (val(pair[0]), val(pair[1])) else {
            return Err("invalid hex digit".into());
        };
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn parse_display_hash(s: &str) -> Result<Hash, String> {
    let mut b = decode_hex(s)?;
    if b.len() != 32 {
        return Err("hash must be 32 bytes".into());
    }
    b.reverse();
    b.try_into().map_err(|_| "hash length".into())
}

fn parse_work_be(s: &str) -> Result<[u64; 4], String> {
    let b: [u8; 32] = decode_hex(s)?
        .try_into()
        .map_err(|_| "work must be 32 bytes")?;
    let limb = |i: usize| {
        u64::from_be_bytes([
            b[i],
            b[i + 1],
            b[i + 2],
            b[i + 3],
            b[i + 4],
            b[i + 5],
            b[i + 6],
            b[i + 7],
        ])
    };
    Ok([limb(24), limb(16), limb(8), limb(0)])
}

fn check_sha256(path: &Path, expected: &str) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    let mut total = 0u64;
    for _ in 0..=(MAX_FILE_BYTES / 4096 + 64) {
        let n = match f.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        if n == 0 {
            let mut digest = [0u8; 32];
            digest.copy_from_slice(&hasher.finalize());
            let got = hex_iter(digest.into_iter());
            return if got == expected {
                Ok(())
            } else {
                Err(format!(
                    "{}: sha256 got {got}, expected {expected}",
                    path.display()
                ))
            };
        }
        total = total.checked_add(n as u64).ok_or("file size overflow")?;
        if total > MAX_FILE_BYTES {
            return Err(format!(
                "{}: exceeds {MAX_FILE_BYTES} bytes",
                path.display()
            ));
        }
        hasher.update(&buf[..n]);
    }
    Err(format!("{}: read iteration limit exceeded", path.display()))
}

fn mtp_of(times: &[u32]) -> Result<u32, String> {
    if times.is_empty() || times.len() > 11 {
        return Err(format!("invalid mtp window {}", times.len()));
    }
    let mut buf = [0u32; 11];
    buf[..times.len()].copy_from_slice(times);
    buf[..times.len()].sort_unstable();
    Ok(buf[times.len() / 2])
}

fn read_bounded_line<R: BufRead>(r: &mut R, buf: &mut String) -> Result<bool, String> {
    buf.clear();
    let n = r
        .by_ref()
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_line(buf)
        .map_err(|e| format!("read line: {e}"))?;
    if n == 0 {
        return Ok(false);
    }
    if buf.len() > MAX_LINE_BYTES {
        return Err("line exceeds byte limit".into());
    }
    Ok(true)
}

fn read_block<R: BufRead>(r: &mut R, buf: &mut Vec<u8>) -> Result<Option<()>, String> {
    if r.fill_buf()
        .map_err(|e| format!("peek block: {e}"))?
        .is_empty()
    {
        return Ok(None);
    }
    let mut len_be = [0u8; 4];
    r.read_exact(&mut len_be)
        .map_err(|e| format!("read block len: {e}"))?;
    let len = usize::try_from(u32::from_be_bytes(len_be)).map_err(|_| "block len overflow")?;
    if !(80..=MAX_BLOCK_BYTES).contains(&len) {
        return Err(format!("invalid block length {len}"));
    }
    buf.resize(len, 0);
    r.read_exact(buf)
        .map_err(|e| format!("read block body: {e}"))?;
    Ok(Some(()))
}

fn parse_trace_line(line: &str) -> Result<(u32, Hash, [u64; 4]), String> {
    let mut it = line.trim_end_matches(['\r', '\n']).split(',');
    let (Some(h), Some(hash), Some(work), Some(status), None) =
        (it.next(), it.next(), it.next(), it.next(), it.next())
    else {
        return Err("trace row must have 4 fields".into());
    };
    if status != "BLOCK_VALID_SCRIPTS" {
        return Err(format!("unexpected trace status {status}"));
    }
    Ok((
        h.parse().map_err(|_| "bad trace height")?,
        parse_display_hash(hash)?,
        parse_work_be(work)?,
    ))
}

fn parse_coin_line(line: &str) -> Result<(OutPoint, Coin), String> {
    let mut it = line.trim_end_matches(['\r', '\n']).split(',');
    let (Some(txid), Some(vout), Some(sats), Some(h), Some(cb), Some(script), None) = (
        it.next(),
        it.next(),
        it.next(),
        it.next(),
        it.next(),
        it.next(),
        it.next(),
    ) else {
        return Err("coin row must have 6 fields".into());
    };
    let coinbase = match cb {
        "0" => false,
        "1" => true,
        _ => return Err("bad coinbase flag".into()),
    };
    Ok((
        OutPoint {
            txid: parse_display_hash(txid)?,
            vout: vout.parse().map_err(|_| "bad vout")?,
        },
        Coin {
            sats: sats.parse().map_err(|_| "bad sats")?,
            height: h.parse().map_err(|_| "bad height")?,
            coinbase,
            script: decode_hex(script)?,
        },
    ))
}

fn compare_coins_reader<R: BufRead>(
    mut r: R,
    utxos: &BTreeMap<OutPoint, Coin>,
    height: u32,
    label: &str,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut line = String::new();
    for row in 1..=MAX_CSV_ROWS {
        if !read_bounded_line(&mut r, &mut line)? {
            if seen.len() != utxos.len() {
                let first = utxos
                    .keys()
                    .find(|k| !seen.contains(*k))
                    .map(|k| format!("{}:{}", hex_iter(k.txid.into_iter().rev()), k.vout))
                    .unwrap_or_default();
                return Err(format!(
                    "height {height}: {label}: missing {} UTXOs (first {first})",
                    utxos.len().saturating_sub(seen.len())
                ));
            }
            return Ok(());
        }
        let (key, coin) =
            parse_coin_line(&line).map_err(|e| format!("height {height}: {label}:{row}: {e}"))?;
        let key_disp = || format!("{}:{}", hex_iter(key.txid.into_iter().rev()), key.vout);
        if !seen.insert(key) {
            return Err(format!(
                "height {height}: {label}:{row}: duplicate {}",
                key_disp()
            ));
        }
        match utxos.get(&key) {
            Some(actual) if actual == &coin => {}
            Some(_) => {
                return Err(format!(
                    "height {height}: {label}:{row}: mismatch {}",
                    key_disp()
                ));
            }
            None => {
                return Err(format!(
                    "height {height}: {label}:{row}: extra {}",
                    key_disp()
                ));
            }
        }
    }
    Err(format!(
        "height {height}: {label}: exceeds {MAX_CSV_ROWS} rows"
    ))
}

fn apply_changes(
    utxos: &mut BTreeMap<OutPoint, Coin>,
    changes: Vec<Change>,
    height: u32,
    overwrite: bool,
) -> Result<(), String> {
    let expect_ov = height == 91_842 || height == 91_880;
    if overwrite != expect_ov {
        return Err(format!(
            "height {height}: overwrite flag {overwrite}, expected {expect_ov}"
        ));
    }
    let saw_ov = matches!(changes.as_slice(), [Change{key:k1,before:Some(a),after:None}, Change{key:k2,before:None,after:Some(b)}, ..] if k1==k2 && a.coinbase && b.coinbase && a.height<height && b.height==height);
    for ch in changes {
        if utxos.get(&ch.key) != ch.before.as_ref() {
            return Err(format!(
                "height {height}: UTXO before mismatch {}:{}",
                hex_iter(ch.key.txid.into_iter().rev()),
                ch.key.vout
            ));
        }
        match (ch.before.is_some(), ch.after) {
            (false, Some(coin)) => {
                utxos.insert(ch.key, coin);
            }
            (true, None) => {
                utxos.remove(&ch.key);
            }
            (true, Some(_)) => return Err(format!("height {height}: unexpected overwrite")),
            (false, None) => return Err(format!("height {height}: empty UTXO change")),
        }
    }
    if saw_ov != expect_ov {
        return Err(format!(
            "height {height}: overwrite change {saw_ov}, expected {expect_ov}"
        ));
    }
    Ok(())
}

fn run(dir: &Path, durable: Option<&Path>) -> Result<(), String> {
    for &(rel, sha) in PINNED_SHA256 {
        check_sha256(&dir.join(rel), sha)?;
    }
    let mut genesis = Vec::new();
    File::open(dir.join("prefixA/genesis.bin"))
        .map_err(|e| format!("open genesis: {e}"))?
        .take(MAX_BLOCK_BYTES as u64 + 1)
        .read_to_end(&mut genesis)
        .map_err(|e| format!("read genesis: {e}"))?;
    let ghdr: &[u8; 80] = genesis
        .get(..80)
        .and_then(|s| s.try_into().ok())
        .ok_or("genesis < 80 bytes")?;
    let mut parent_time = u32::from_le_bytes([ghdr[68], ghdr[69], ghdr[70], ghdr[71]]);
    let mut parent_bits = u32::from_le_bytes([ghdr[72], ghdr[73], ghdr[74], ghdr[75]]);
    let mut parent_hash = sha256d(ghdr);
    if hex_iter(parent_hash.into_iter().rev()) != GENESIS_HASH_DISPLAY {
        return Err("genesis hash mismatch".into());
    }
    let mut chain_work =
        block_work(Network::Mainnet, parent_bits).map_err(|e| format!("genesis work: {e:?}"))?;
    let mut utxos = BTreeMap::<OutPoint, Coin>::new();
    let (mut times, mut mtps, mut parent_mtp) = (vec![parent_time], vec![parent_time], parent_time);
    let verifier = ScriptVerifier::new();
    let mut lineage = Lineage::genesis(&verifier, Network::Mainnet, &genesis)
        .map_err(|e| format!("genesis: {e:?}"))?;
    let mut live = durable
        .map(|root| subcoin_node::direct::Replay::create(root, Network::Mainnet, &genesis))
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut blocks_r = BufReader::new(
        File::open(dir.join("early/mainnet.bin")).map_err(|e| format!("open blocks: {e}"))?,
    );
    let mut trace_r = BufReader::new(
        File::open(dir.join("mainnet1/trace.csv")).map_err(|e| format!("open trace: {e}"))?,
    );
    let (mut raw, mut line) = (Vec::new(), String::new());
    let mut next_trace = if read_bounded_line(&mut trace_r, &mut line)? {
        Some(parse_trace_line(&line)?)
    } else {
        return Err("empty trace.csv".into());
    };
    let (mut last_height, mut checked_coins, mut bip30_checked) = (0u32, false, 0usize);
    for height in 1..=MAX_HEIGHT {
        if read_block(&mut blocks_r, &mut raw)?.is_none() {
            break;
        }
        let parent_height = height - 1;
        let epoch_first_time = if height % 2016 == 0 {
            let idx = usize::try_from(parent_height.checked_sub(2015).ok_or("epoch underflow")?)
                .map_err(|_| "idx")?;
            Some(*times.get(idx).ok_or("missing epoch time")?)
        } else {
            None
        };
        let ctx = Context {
            network: Network::Mainnet,
            parent_hash,
            parent_height,
            parent_bits,
            parent_time,
            parent_mtp,
            epoch_first_time,
            bip34_ancestor: None,
            now: PINNED_NOW,
        };
        let local = lineage.context(PINNED_NOW);
        if local.parent_hash != ctx.parent_hash
            || local.parent_height != ctx.parent_height
            || local.parent_time != ctx.parent_time
            || local.parent_bits != ctx.parent_bits
            || local.parent_mtp != ctx.parent_mtp
            || local.bip34_ancestor != ctx.bip34_ancestor
            || (height % 2016 == 0 && local.epoch_first_time != ctx.epoch_first_time)
        {
            return Err(format!("height {height}: branch context mismatch"));
        }
        let id = u64::from(height);
        let anchor = Anchor {
            boot: 1,
            generation: id,
            snapshot: id,
            job: id,
            now: PINNED_NOW,
        };
        let err = |e| format!("height {height}: {e:?}");
        let probe = extension::start(&verifier, &lineage, anchor, &raw).map_err(err)?;
        let coins = probe
            .keys()
            .iter()
            .map(|k| (*k, utxos.get(k).cloned()))
            .collect();
        let request = probe.id();
        let pending = probe.coins(request, coins).map_err(err)?;
        let times_read = pending
            .heights()
            .iter()
            .map(|h| mtps.get(*h as usize).map(|t| (*h, *t)).ok_or("missing MTP"))
            .collect::<Result<_, _>>()?;
        let request = pending.id();
        let ext = pending
            .complete(&verifier, request, times_read)
            .map_err(err)?;
        let hdr: &[u8; 80] = raw
            .get(..80)
            .and_then(|s| s.try_into().ok())
            .ok_or("short block")?;
        let hash = sha256d(hdr);
        let bits = u32::from_le_bytes([hdr[72], hdr[73], hdr[74], hdr[75]]);
        chain_work = add_work(
            chain_work,
            block_work(Network::Mainnet, bits).map_err(|e| format!("work {e:?}"))?,
        )
        .ok_or("work overflow")?;
        if ext.next().tip()
            != (subcoin_chainstate::Tip {
                height,
                hash,
                work: chain_work,
            })
        {
            return Err(format!("height {height}: extension mismatch"));
        }
        if let (Some(db), Some(root)) = (&mut live, durable) {
            let outcome = db
                .connect(raw.clone(), PINNED_NOW)
                .map_err(|e| format!("durable height {height}: {e}"))?;
            if outcome.tip != ext.next().tip() || outcome.generation != u64::from(height) + 1 {
                return Err(format!("durable position mismatch at {height}"));
            }
            if [1, 150, 2049, 91841, 91842, 91879, 91880, 91881].contains(&height) {
                let file = File::create_new(root.join(format!("{height}.coins")))
                    .map_err(|e| e.to_string())?;
                let mut output = std::io::BufWriter::new(file);
                let count = db
                    .write_checkpoint(&mut output)
                    .map_err(|e| e.to_string())?;
                output.get_ref().sync_all().map_err(|e| e.to_string())?;
                println!("checkpoint={height} count={count}");
            }
        }
        let overwrite = ext.overwrite();
        let (next, changes) = ext.into_parts();
        apply_changes(&mut utxos, changes, height, overwrite)?;
        lineage = next;
        if let Some((th, thash, twork)) = next_trace.take() {
            if th != height || thash != hash || twork != chain_work {
                return Err(format!("height {height}: trace mismatch (row height={th})"));
            }
            next_trace = if read_bounded_line(&mut trace_r, &mut line)? {
                Some(parse_trace_line(&line)?)
            } else {
                None
            };
            if next_trace.is_none() {
                if height != MAX_HEIGHT {
                    return Err(format!("premature trace end at {height}"));
                }
                let f = BufReader::new(
                    File::open(dir.join("mainnet1/coins.csv"))
                        .map_err(|e| format!("open coins: {e}"))?,
                );
                compare_coins_reader(f, &utxos, height, "mainnet1/coins.csv")?;
                checked_coins = true;
            }
        }
        for &(snap_h, rel) in BIP30_SNAPSHOTS {
            if snap_h == height {
                let f = BufReader::new(
                    File::open(dir.join(rel)).map_err(|e| format!("open {rel}: {e}"))?,
                );
                compare_coins_reader(f, &utxos, height, rel)?;
                bip30_checked += 1;
            }
        }
        parent_hash = hash;
        parent_time = u32::from_le_bytes([hdr[68], hdr[69], hdr[70], hdr[71]]);
        parent_bits = u32::from_le_bytes([hdr[72], hdr[73], hdr[74], hdr[75]]);
        times.push(parent_time);
        parent_mtp = mtp_of(&times[times.len().saturating_sub(11)..])?;
        mtps.push(parent_mtp);
        last_height = height;
        if height % 10_000 == 0 {
            println!(
                "height={height} utxos={} hash={}",
                utxos.len(),
                hex_iter(parent_hash.into_iter().rev())
            );
        }
    }
    if !blocks_r
        .fill_buf()
        .map_err(|e| format!("eof check: {e}"))?
        .is_empty()
    {
        return Err(format!("trailing bytes after height {MAX_HEIGHT}"));
    }
    if next_trace.is_some()
        || !checked_coins
        || bip30_checked != BIP30_SNAPSHOTS.len()
        || last_height != MAX_HEIGHT
    {
        return Err(format!(
            "incomplete run at height {last_height} (coins={checked_coins}, bip30={bip30_checked})"
        ));
    }
    println!(
        "ok height={last_height} utxos={} hash={}",
        utxos.len(),
        hex_iter(parent_hash.into_iter().rev())
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let (_, Some(dir), durable, None) = (args.next(), args.next(), args.next(), args.next()) else {
        eprintln!("usage: early <D02-dir> [new-datadir]");
        return ExitCode::FAILURE;
    };
    match run(Path::new(&dir), durable.as_deref().map(Path::new)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("FAIL: {msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mtp_and_trace_vectors() {
        assert_eq!(mtp_of(&[10]), Ok(10));
        assert_eq!(mtp_of(&[30, 10]), Ok(30));
        assert_eq!(mtp_of(&[40, 10, 30, 20]), Ok(30));
        assert_eq!(mtp_of(&[11, 1, 9, 3, 7, 5, 10, 2, 8, 4, 6]), Ok(6));
        assert!(mtp_of(&[]).is_err() && mtp_of(&[0; 12]).is_err());
        let (h1, hash1, w1) = parse_trace_line("1,00000000839a8e6886ab5951d76f411475428afc90947ee320161bbf18eb6048,0000000000000000000000000000000000000000000000000000000200020002,BLOCK_VALID_SCRIPTS\n").unwrap();
        let (h2, _, w2) = parse_trace_line("2,000000006a625f06636b8bb6ac7b960a8d03705d1ace08b1a19da3fdcc99ddbd,0000000000000000000000000000000000000000000000000000000300030003,BLOCK_VALID_SCRIPTS").unwrap();
        assert_eq!((h1, h2, hash1[0], hash1[31]), (1, 2, 0x48, 0x00));
        let unit = [4_295_032_833, 0, 0, 0];
        assert_eq!(add_work(unit, unit), Some(w1));
        assert_eq!(add_work(w1, unit), Some(w2));
    }

    #[test]
    fn coin_csv_exact_duplicates_and_omissions() {
        let r1 = "00017ca689b72cfdb75bf7b34ad144f9c4e8fa1858d5b403dcc2ffcc857b49c4,0,3000000000,68653,0,4104a92c7bb832e83068676867788feedb13a0518f6b8a57633ebbb0979d5de482d6714098f0f8f9819dc96758ab50144c6730b968217758f0bc1a09bf409237ed64ac";
        let r2 = "0001a2947462c162d8c1a3ca53e46339a089d7cce32cffb7e9f6fe10edcd90f4,0,5000000000,65336,0,76a914c64fdf28414ed7264d4eefa8166692a60c7d1f4688ac";
        let ((k1, c1), (k2, c2)) = (parse_coin_line(r1).unwrap(), parse_coin_line(r2).unwrap());
        let utxos = BTreeMap::from([(k1, c1), (k2, c2)]);
        assert!(
            compare_coins_reader(format!("{r2}\n{r1}\n").as_bytes(), &utxos, 91_880, "ok").is_ok()
        );
        assert!(
            compare_coins_reader(format!("{r1}\n{r1}\n").as_bytes(), &utxos, 91_880, "dup")
                .is_err()
        );
        assert!(
            compare_coins_reader(format!("{r1}\n").as_bytes(), &utxos, 91_880, "omit").is_err()
        );
        assert!(compare_coins_reader(format!("{r1}\n{r2}\n0000000000000000000000000000000000000000000000000000000000000001,1,1,1,1,\n").as_bytes(), &utxos, 91_880, "extra").is_err());
    }

    #[test]
    fn apply_changes_and_framing_guards() {
        let key = OutPoint {
            txid: [7; 32],
            vout: 0,
        };
        let c1 = Coin {
            sats: 50,
            height: 1,
            coinbase: true,
            script: vec![0x51],
        };
        let c2 = Coin {
            sats: 50,
            height: 91_842,
            coinbase: true,
            script: vec![0x51],
        };
        let mut map = BTreeMap::new();
        assert!(
            apply_changes(
                &mut map,
                vec![Change {
                    key,
                    before: None,
                    after: Some(c1.clone())
                }],
                1,
                false
            )
            .is_ok()
        );
        assert!(
            apply_changes(
                &mut map,
                vec![Change {
                    key,
                    before: Some(c1.clone()),
                    after: Some(c2.clone())
                }],
                91_841,
                false
            )
            .is_err()
        );
        assert!(
            apply_changes(
                &mut map,
                vec![
                    Change {
                        key,
                        before: Some(c1.clone()),
                        after: None
                    },
                    Change {
                        key,
                        before: None,
                        after: Some(c2.clone())
                    }
                ],
                91_842,
                true
            )
            .is_ok()
        );
        assert_eq!(map.get(&key), Some(&c2));
        assert!(
            apply_changes(
                &mut map,
                vec![Change {
                    key,
                    before: Some(c1),
                    after: None
                }],
                91_843,
                false
            )
            .is_err()
        );
        let mut buf = Vec::new();
        assert_eq!(read_block(&mut &[][..], &mut buf), Ok(None));
        assert!(read_block(&mut &[0u8, 0, 1][..], &mut buf).is_err());
        assert!(read_block(&mut &79u32.to_be_bytes()[..], &mut buf).is_err());
    }
}
