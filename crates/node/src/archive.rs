//! Local, direct mainnet replay. Kit admission separately pins the exact ancestry CSV.
mod cuts;
mod input;
use crate::{Result, btc, direct::Replay, hex, sc};
use input::Index;
use std::{
    fs::{self, File},
    io::{BufWriter, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
const NETWORK: btc::flags::Network = btc::flags::Network::Mainnet;
const NOW: u64 = 1_780_000_000;

fn suffix(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(extension);
    PathBuf::from(name)
}

fn parent(path: &Path) -> Result<File> {
    let p = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(File::open(p)?)
}

fn bind(path: &Path, expected: &[u8], resume: bool) -> Result<()> {
    if !resume {
        match File::create_new(path) {
            Ok(mut new) => {
                new.write_all(expected).and_then(|_| new.sync_all())?;
                parent(path)?.sync_all()?;
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() != expected.len() as u64 {
        return Err("missing or invalid replay identity".into());
    }
    let mut actual = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)
        .map_err(|e| e.to_string())?;
    if actual != expected {
        return Err("mainnet replay identity changed".into());
    }
    Ok(())
}

fn position(r: &Replay, index: &mut Index, height: u32) -> Result<sc::Tip> {
    let (tip, generation) = r.position()?;
    if tip.height != height
        || tip.hash != index.hash(height)?
        || generation != u64::from(height) + 1
    {
        return Err(format!("mainnet cursor mismatch at {height}").into());
    }
    Ok(tip)
}

fn checkpoint(r: &mut Replay, path: &Path) -> Result<u64> {
    let mut out = BufWriter::new(File::create_new(path).map_err(|e| e.to_string())?);
    let count = r.write_checkpoint(&mut out)?;
    out.flush()
        .and_then(|_| out.get_ref().sync_all())
        .map_err(|e| e.to_string())?;
    Ok(count)
}

fn describe(tip: sc::Tip) -> String {
    let [a, b, c, d] = tip.work;
    format!(
        "{}:{}:{}:{d:016x}{c:016x}{b:016x}{a:016x}",
        tip.height,
        u64::from(tip.height) + 1,
        hex(&tip.hash)
    )
}

fn event(
    out: &mut impl Write,
    kind: sc::Kind,
    pre: sc::Tip,
    post: sc::Tip,
    o: sc::Outcome,
) -> Result<()> {
    let r = o.request;
    if o.kind != kind
        || r.kind != kind
        || o.tip != post
        || r.base != pre
        || o.generation != u64::from(post.height) + 1
        || r.generation != u64::from(pre.height) + 1
    {
        return Err("unexpected archive write outcome".into());
    }
    writeln!(
        out,
        "{kind:?}\t{}\t{}\t{}\t{}",
        r.sequence,
        hex(&r.digest),
        describe(pre),
        describe(post)
    )?;
    Ok(())
}

/// Consume a length-prefixed stream starting at genesis, also on restart.
/// Validation time defaults to the pinned historical `NOW` for fixtures.
pub fn replay(manifest: &Path, dir: &Path, trace: &Path, src: impl Read) -> Result<()> {
    replay_with_time(manifest, dir, trace, src, NOW)
}

/// As `replay`, with an explicit validation time resolved once per run.
pub fn replay_with_time(
    manifest: &Path,
    dir: &Path,
    trace: &Path,
    mut src: impl Read,
    now: u64,
) -> Result<()> {
    let mut index = Index::load(manifest)?;
    let last = index.last();
    let id = hex(&index.digest());
    let state = match dir.symlink_metadata() {
        Ok(m) if m.is_dir() => true,
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        _ => return Err("bad mainnet state directory".into()),
    };
    let genesis = sc::lineage::Lineage::genesis_bytes(NETWORK);
    if index.read(0, &mut src)?.as_slice() != genesis {
        return Err("wrong mainnet genesis".into());
    }
    let marker = suffix(dir, ".archive");
    let coins = suffix(trace, ".coins");
    let checkpoints = suffix(trace, ".cuts");
    if [trace, &coins, &checkpoints]
        .iter()
        .any(|p| *p == dir || *p == marker || p.try_exists().unwrap_or(true))
    {
        return Err("trace and checkpoint must be fresh".into());
    }
    let identity = format!("subcoin/archive/1\nmainnet-v31\n{now}\n{id}\n{last}\n");
    bind(&marker, identity.as_bytes(), state)?;
    fs::create_dir(&checkpoints).map_err(|e| e.to_string())?;
    let mut log = BufWriter::new(File::create_new(trace).map_err(|e| e.to_string())?);
    writeln!(log, "start\t{id}\t{last}\t{now}\tresume={state}").map_err(|e| e.to_string())?;
    let mut cursor = 0;
    let mut r = if state {
        Replay::resume_mainnet(dir, now, |height, expected| {
            if height != cursor + 1 || expected != index.hash(height)? {
                return Err("recovery stream mismatch".into());
            }
            let raw = index.read(height, &mut src)?;
            cursor = height;
            Ok(raw)
        })?
    } else {
        Replay::create_buffered(dir, NETWORK, genesis)?
    };
    let mut tip = position(&r, &mut index, cursor)?;
    writeln!(log, "open\t{}", describe(tip)).map_err(|e| e.to_string())?;
    loop {
        if cursor == last || cursor.is_multiple_of(16) {
            while let Some(o) = r.prune()? {
                event(
                    &mut log,
                    sc::Kind::Prune,
                    tip,
                    position(&r, &mut index, cursor)?,
                    o,
                )?;
            }
        }
        if cursor == last {
            break;
        }
        if cuts::checkpoint(cursor, last) {
            let path = checkpoints.join(format!("coins-{cursor}.bin"));
            let pending = checkpoints.join("next");
            checkpoint(&mut r, &pending)?;
            // A consumer can read the completed file while the next block is validating.
            fs::rename(pending, path).map_err(|e| e.to_string())?;
            File::open(&checkpoints)
                .and_then(|d| d.sync_all())
                .map_err(|e| e.to_string())?;
        }
        let mut batch_raws = Vec::new();
        let mut batch_bytes = 0usize;
        while cursor < last && batch_raws.len() < sc::append::MAX_DIRECT_BATCH_BLOCKS {
            if !batch_raws.is_empty() && cuts::checkpoint(cursor, last) {
                break;
            }
            let next_h = cursor + 1;
            let raw = index.read(next_h, &mut src)?;
            let len = raw.len();
            if !batch_raws.is_empty() && batch_bytes + len > sc::append::MAX_DIRECT_BATCH_BYTES {
                // Process accumulated batch first, then handle `raw` in the next batch.
                let outcomes = r
                    .connect_batch(batch_raws, now)
                    .map_err(|e| format!("batch ending at {cursor}: {e}"))?;
                for outcome in outcomes {
                    let next = outcome.tip;
                    event(&mut log, sc::Kind::Apply, tip, next, outcome)?;
                    tip = next;
                }
                batch_raws = Vec::new();
                batch_bytes = 0;
            }
            cursor = next_h;
            batch_bytes += len;
            batch_raws.push(raw);
            if cuts::checkpoint(cursor, last) {
                break;
            }
        }
        if !batch_raws.is_empty() {
            let outcomes = r
                .connect_batch(batch_raws, now)
                .map_err(|e| format!("batch ending at {cursor}: {e}"))?;
            for outcome in outcomes {
                let next = outcome.tip;
                event(&mut log, sc::Kind::Apply, tip, next, outcome)?;
                tip = next;
            }
            let _ = position(&r, &mut index, cursor)?;
        }
    }
    if src.read(&mut [0u8]).map_err(|e| e.to_string())? != 0 {
        return Err("trailing archive bytes".into());
    }
    let count = checkpoint(&mut r, &coins)?;
    r.flush_coins()?;
    drop(r);
    parent(trace)?.sync_all().map_err(|e| e.to_string())?;
    writeln!(log, "finish\t{id}\t{}\t{count}", describe(tip))
        .and_then(|_| log.flush())
        .and_then(|_| log.get_ref().sync_all())?;
    Ok(())
}
