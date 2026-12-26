//! Replay the authenticated early prefix in a new, private directory.
//! Require a successful command and complete.txt. Failed runs may leave partial files.

use sha2::{Digest as _, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const END_HEIGHT: usize = 91_881;
const END_HEIGHT_STR: &str = "91881";
const EARLY_BLOCKS_BYTES: usize = 40_538_282;
const COIN_COUNT: usize = 63_191;
const MAX_TRACE_BYTES: usize = 64 * 1024 * 1024;
const MAX_COINS_BYTES: usize = 128 * 1024 * 1024;
const EXPECTED_MANIFEST: &[u8] = include_bytes!("../../../fixtures/manifest.toml");

struct Expected<'a> {
    external_input_sha256: &'a str,
    trace_sha256: &'a str,
    sorted_csv_sha256: &'a str,
    tip: &'a str,
    chainwork: &'a str,
}

pub(super) fn record(manifest: &Path, out: &Path) -> Result<(), Box<dyn Error>> {
    if !out.is_absolute() {
        return Err("output directory must be absolute".into());
    }
    let manifest_bytes = read_bounded(manifest, EXPECTED_MANIFEST.len(), true)?;
    if manifest_bytes.as_slice() != EXPECTED_MANIFEST {
        return Err("manifest does not match pinned fixtures/manifest.toml".into());
    }
    let expected = parse_manifest(std::str::from_utf8(&manifest_bytes)?)?;

    let bin =
        PathBuf::from(env::var_os("SUBCOIN_CORE_HISTORY").ok_or("missing SUBCOIN_CORE_HISTORY")?);
    if !bin.is_absolute() || !fs::metadata(&bin)?.is_file() {
        return Err("SUBCOIN_CORE_HISTORY must be an absolute file path".into());
    }
    let blocks_path =
        PathBuf::from(env::var_os("SUBCOIN_EARLY_BLOCKS").ok_or("missing SUBCOIN_EARLY_BLOCKS")?);
    if !blocks_path.is_absolute() {
        return Err("SUBCOIN_EARLY_BLOCKS must be absolute".into());
    }
    let blocks = read_bounded(&blocks_path, EARLY_BLOCKS_BYTES, true)?;
    if sha256_hex(&blocks) != expected.external_input_sha256 {
        return Err("SUBCOIN_EARLY_BLOCKS sha256 mismatch".into());
    }

    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(out)?;

    let core_dir = out.join("core");
    let trace_tmp = out.join("trace.csv.tmp");
    run_history(&bin, &core_dir, &trace_tmp, &blocks)?;
    drop(blocks);

    let trace_bytes = read_bounded(&trace_tmp, MAX_TRACE_BYTES, false)?;
    validate_trace(&trace_bytes, &expected)?;

    let coins_raw = read_bounded(&core_dir.join("coins.csv"), MAX_COINS_BYTES, false)?;
    let sorted_coins = sort_and_validate_coins(&coins_raw, expected.sorted_csv_sha256)?;

    let coins_tmp = out.join("coins.sorted.csv.tmp");
    write_new_file(&coins_tmp, &sorted_coins)?;
    fs::rename(&coins_tmp, out.join("coins.sorted.csv"))?;
    fs::rename(&trace_tmp, out.join("trace.csv"))?;

    let completion = format!(
        "end_height={END_HEIGHT}\ncoin_count={COIN_COUNT}\ntip={}\nchainwork={}\nexternal_input_sha256={}\ntrace_sha256={}\nsorted_csv_sha256={}\n",
        expected.tip,
        expected.chainwork,
        expected.external_input_sha256,
        expected.trace_sha256,
        expected.sorted_csv_sha256,
    );
    let marker = out.join("complete.txt.tmp");
    write_new_file(&marker, completion.as_bytes())?;
    fs::rename(marker, out.join("complete.txt"))?;
    Ok(())
}

fn parse_manifest(text: &str) -> Result<Expected<'_>, Box<dyn Error>> {
    let (mut in_section, mut sections, mut lines) = (false, 0usize, Vec::new());
    for line in text.lines() {
        if line == "[mainnet_history]" {
            sections += 1;
            in_section = true;
        } else if line.starts_with('[') {
            in_section = false;
        } else if in_section {
            lines.push(line);
        }
    }
    if sections != 1 {
        return Err("expected exactly one [mainnet_history] section".into());
    }
    Ok(Expected {
        external_input_sha256: section_hex64(&lines, "external_input_sha256")?,
        trace_sha256: section_hex64(&lines, "trace_sha256")?,
        sorted_csv_sha256: section_hex64(&lines, "sorted_csv_sha256")?,
        tip: section_hex64(&lines, "tip")?,
        chainwork: section_hex64(&lines, "chainwork")?,
    })
}

fn section_hex64<'a>(lines: &[&'a str], key: &str) -> Result<&'a str, Box<dyn Error>> {
    let prefix = format!("{key} = ");
    let mut found = None;
    for &line in lines {
        if let Some(rest) = line.strip_prefix(&prefix) {
            let val = rest
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or_else(|| format!("invalid quoted value for {key}"))?;
            if val.len() != 64 || !val.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err(format!("invalid hex64 for {key}").into());
            }
            if found.replace(val).is_some() {
                return Err(format!("duplicate {key} in [mainnet_history]").into());
            }
        }
    }
    found.ok_or_else(|| format!("missing {key} in [mainnet_history]").into())
}

fn run_history(
    bin: &Path,
    core_dir: &Path,
    trace_tmp: &Path,
    blocks: &[u8],
) -> Result<(), Box<dyn Error>> {
    let trace_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(trace_tmp)?;
    let mut child = Command::new(bin)
        .arg(core_dir)
        .arg(END_HEIGHT_STR)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(trace_file))
        .stderr(Stdio::inherit())
        .spawn()?;
    let write_res = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(blocks),
        None => Err(io::Error::other("missing child stdin")),
    };
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("history failed with {status}").into());
    }
    write_res?;
    Ok(())
}

fn split_lf_rows<'a>(
    bytes: &'a [u8],
    count: usize,
    label: &str,
) -> Result<Vec<&'a [u8]>, Box<dyn Error>> {
    let body = bytes
        .strip_suffix(b"\n")
        .ok_or_else(|| format!("{label} missing trailing LF"))?;
    if body.contains(&b'\r') {
        return Err(format!("{label} contains CR").into());
    }
    let rows: Vec<&[u8]> = body.split(|&b| b == b'\n').take(count + 1).collect();
    if rows.len() != count || rows.iter().any(|r| r.is_empty()) {
        return Err(format!("invalid {label} row count or empty row").into());
    }
    Ok(rows)
}

fn validate_trace(trace_bytes: &[u8], expected: &Expected<'_>) -> Result<(), Box<dyn Error>> {
    let rows = split_lf_rows(trace_bytes, END_HEIGHT, "trace.csv")?;
    let last = std::str::from_utf8(rows.last().copied().ok_or("missing final trace row")?)?;
    if last
        != format!(
            "{END_HEIGHT},{},{},BLOCK_VALID_SCRIPTS",
            expected.tip, expected.chainwork
        )
    {
        return Err("final trace row does not match manifest status".into());
    }
    if sha256_hex(trace_bytes) != expected.trace_sha256 {
        return Err("trace.csv sha256 mismatch".into());
    }
    Ok(())
}

fn sort_and_validate_coins(
    coins_raw: &[u8],
    expected_sha256: &str,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut rows = split_lf_rows(coins_raw, COIN_COUNT, "coins.csv")?;
    rows.sort_unstable();
    let mut sorted = Vec::with_capacity(coins_raw.len());
    for row in rows {
        sorted.extend_from_slice(row);
        sorted.push(b'\n');
    }
    if sha256_hex(&sorted) != expected_sha256 {
        return Err("sorted coins.csv sha256 mismatch".into());
    }
    Ok(sorted)
}

fn read_bounded(path: &Path, max_bytes: usize, exact: bool) -> Result<Vec<u8>, Box<dyn Error>> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(format!("not a regular file {}", path.display()).into());
    }
    let len = usize::try_from(meta.len()).map_err(|_| "file size overflow")?;
    if (exact && len != max_bytes) || len > max_bytes {
        return Err(format!("unexpected file size {}", path.display()).into());
    }
    let mut buf = Vec::with_capacity(len);
    file.take(max_bytes as u64 + 1).read_to_end(&mut buf)?;
    if (exact && buf.len() != max_bytes) || buf.len() > max_bytes {
        return Err(format!("unexpected byte count {}", path.display()).into());
    }
    Ok(buf)
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
