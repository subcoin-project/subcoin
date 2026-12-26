mod history;

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write as _};
use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().collect();
    let [_, cmd, f1, v1, f2, v2] = args.as_slice() else {
        return Err("usage: oracle record --manifest <path> --out <new-dir>".into());
    };
    let (manifest, out) = match (cmd.to_str(), f1.to_str(), f2.to_str()) {
        (Some("record"), Some("--manifest"), Some("--out")) => (Path::new(v1), Path::new(v2)),
        (Some("record"), Some("--out"), Some("--manifest")) => (Path::new(v2), Path::new(v1)),
        _ => return Err("usage: oracle record --manifest <path> --out <new-dir>".into()),
    };
    match fs::symlink_metadata(out) {
        Err(e) if e.kind() == ErrorKind::NotFound && !out.as_os_str().is_empty() => {}
        _ => return Err("output directory exists or is invalid".into()),
    }
    if manifest == Path::new("fixtures/manifest.toml") {
        return history::record(manifest, out);
    }
    let bin = PathBuf::from(env::var_os("SUBCOIN_CORE_TRACE").ok_or("missing SUBCOIN_CORE_TRACE")?);
    if !bin.is_absolute() {
        return Err("SUBCOIN_CORE_TRACE must be absolute".into());
    }
    let mut tsv = String::new();
    for (id, payload) in parse_manifest(manifest)? {
        writeln!(tsv, "{id}\t{}", run_frame(&bin, &payload)?)?;
    }
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(out)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out.join("trace.tsv"))?;
    f.write_all(tsv.as_bytes())?;
    Ok(())
}

type Frame = (String, Vec<u8>);

fn parse_manifest(path: &Path) -> Result<Vec<Frame>, Box<dyn Error>> {
    let mut raw = Vec::new();
    File::open(path)?.take(16_385).read_to_end(&mut raw)?;
    if raw.len() > 16_384 {
        return Err("manifest too large".into());
    }
    let text = String::from_utf8(raw)?;
    let mut lines = text.lines();
    if lines.next() != Some("# UTXO-001 v1") {
        return Err("invalid manifest header".into());
    }
    let mut entries = lines;
    let ids = (1..=12)
        .map(|n| format!("U{n:02}"))
        .chain((1..=38).map(|n| format!("E{n:02}")));
    let mut frames = Vec::with_capacity(50);
    for id in ids {
        let line = entries.next().ok_or("missing manifest entry")?;
        let prefix = format!("{id} = \"");
        let hex = line
            .strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix('"'))
            .ok_or("bad line")?;
        let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
        if hex.len() > 96
            || !rest.is_empty()
            || !hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("invalid hex payload".into());
        }
        let mut bytes = Vec::with_capacity(pairs.len());
        for pair in pairs {
            bytes.push(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?);
        }
        let mut case = PathBuf::new();
        for part in ["conformance", "UTXO-001", id.as_str(), "case.in"] {
            case.push(part);
            let ft = fs::symlink_metadata(&case)?.file_type();
            if ft.is_symlink() || (part == "case.in" && !ft.is_file()) {
                return Err("invalid case path".into());
            }
        }
        let mut expected = Vec::with_capacity(49);
        File::open(&case)?.take(49).read_to_end(&mut expected)?;
        if expected.len() > 48 || expected != bytes {
            return Err(format!("{id} manifest payload mismatch").into());
        }
        frames.push((id, bytes));
    }
    if entries.next().is_some() {
        return Err("unexpected trailing manifest line".into());
    }
    Ok(frames)
}

fn run_frame(bin: &Path, payload: &[u8]) -> Result<String, Box<dyn Error>> {
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let write_res = child
        .stdin
        .take()
        .ok_or("missing stdin")?
        .write_all(payload);
    let mut out = Vec::new();
    let read_res = child
        .stdout
        .take()
        .ok_or("missing stdout")?
        .take(4_097)
        .read_to_end(&mut out);
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("oracle exited with {status}").into());
    }
    write_res?;
    read_res?;
    if out.len() > 4_096 {
        return Err("oracle output too large".into());
    }
    let line = std::str::from_utf8(&out)?
        .strip_suffix('\n')
        .ok_or("missing trailing LF")?;
    let is_reason = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let is_fee = |s: &str| {
        !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_digit())
            && (s == "0" || !s.starts_with('0'))
            && s.parse::<u64>()
                .is_ok_and(|fee| fee <= 2_100_000_000_000_000)
    };
    let ok = matches!(line, "local-only malformed" | "local-only unrepresentable")
        || line
            .strip_prefix("reject CheckTransaction ")
            .is_some_and(is_reason)
        || line
            .strip_prefix("reject CheckTxInputs ")
            .is_some_and(is_reason)
        || line.strip_prefix("accept ").is_some_and(is_fee);
    if ok {
        Ok(line.to_owned())
    } else {
        Err("invalid oracle output".into())
    }
}
