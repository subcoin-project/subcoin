use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use crate::{Result, btc};

const MANIFEST_NAME: &str = "manifest.tsv";
const MANIFEST_SHA256: &str = "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2";
const MAX_MANIFEST_BYTES: usize = 128 * 1024;
const MANIFEST_LINES: usize = 112;
const MAX_BIN_BYTES: usize = 4096;
const FORK_TAIL: &[&str] = &["a101", "b101", "inv_dblspend_102", "c102"];
const ORDER_TAIL: &[&str] = &[
    "inv_neg_amount_101",
    "inv_over_max_money_101",
    "inv_dup_inputs_101",
    "inv_neg_fee_101",
    "inv_reverse_order_101",
    "inv_excess_subsidy_101",
    "order_valid_101",
];

#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) items: Vec<Item>,
}

#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) id: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) digest: btc::Hash,
}

impl Plan {
    pub(crate) fn load(manifest: &Path, case: &str) -> Result<Self> {
        let selected = case_ids(case)?;
        let dir = validate_manifest_path(manifest)?;
        let raw = read_bounded_regular_file(manifest, MAX_MANIFEST_BYTES)?;
        verify_digest(&raw, MANIFEST_SHA256)?;
        let records = parse_manifest(&raw)?;

        let mut items = Vec::with_capacity(selected.len());
        for id in selected {
            if !is_safe_id(&id) {
                return Err(format!("unsafe fixture id: {id}").into());
            }
            let expected = records
                .get(&id)
                .ok_or_else(|| format!("missing manifest id: {id}"))?;
            let bin_path = dir.join(format!("{id}.bin"));
            let bytes = read_bounded_regular_file(&bin_path, MAX_BIN_BYTES)?;
            let digest = verify_digest(&bytes, expected)?;
            items.push(Item { id, bytes, digest });
        }
        Ok(Self { items })
    }
}

fn case_ids(case: &str) -> Result<Vec<String>> {
    match case {
        "fork" => {
            let mut ids = Vec::with_capacity(100 + FORK_TAIL.len());
            for i in 1..=100 {
                ids.push(format!("c{i:03}"));
            }
            for &id in FORK_TAIL {
                ids.push(id.to_owned());
            }
            Ok(ids)
        }
        "order" => {
            let mut ids = Vec::with_capacity(101 + ORDER_TAIL.len());
            for i in 1..=99 {
                ids.push(format!("c{i:03}"));
            }
            ids.push("inv_age99_100".to_owned());
            ids.push("c100".to_owned());
            for &id in ORDER_TAIL {
                ids.push(id.to_owned());
            }
            Ok(ids)
        }
        _ => Err(format!("unknown case: {case}").into()),
    }
}

fn validate_manifest_path(manifest: &Path) -> Result<PathBuf> {
    if manifest.as_os_str().is_empty() {
        return Err("empty manifest path".to_owned().into());
    }
    let raw = manifest.as_os_str().as_encoded_bytes();
    if raw.ends_with(b"/") || raw.ends_with(b"\\") {
        return Err("manifest path must name a file".into());
    }
    for comp in manifest.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("path escape in manifest path".into());
        }
    }
    if manifest.file_name() != Some(OsStr::new(MANIFEST_NAME)) {
        return Err("unexpected manifest basename".into());
    }
    let parent = manifest.parent().unwrap_or_else(|| Path::new(""));
    let dir = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    {
        let mut prefix = PathBuf::new();
        for comp in dir.components() {
            prefix.push(comp.as_os_str());
            if !matches!(comp, Component::CurDir) {
                check_non_symlink_dir(&prefix)?;
            }
        }
    }
    check_non_symlink_dir(dir)?;
    Ok(dir.to_path_buf())
}

fn check_non_symlink_dir(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir).map_err(|e| format!("{e:?}"))?;
    let ft = meta.file_type();
    if ft.is_symlink() || !ft.is_dir() {
        return Err(format!("invalid directory: {}", dir.display()).into());
    }
    Ok(())
}

fn check_regular_metadata(meta: &fs::Metadata, max_bytes: usize, path: &Path) -> Result<()> {
    let ft = meta.file_type();
    if ft.is_symlink() || !ft.is_file() {
        return Err(format!("not a regular file: {}", path.display()).into());
    }
    #[cfg(unix)]
    if meta.nlink() != 1 {
        return Err(format!("hardlinked file rejected: {}", path.display()).into());
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!("file exceeds {max_bytes} bytes: {}", path.display()).into());
    }
    Ok(())
}

fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let lmeta = fs::symlink_metadata(path).map_err(|e| format!("{e:?}"))?;
    check_regular_metadata(&lmeta, max_bytes, path)?;

    let mut opts = OpenOptions::new();
    opts.read(true);
    // Prevent FIFO stalls and symlink races at open time (Darwin / Linux UAPI fcntl.h).
    #[cfg(target_os = "macos")]
    opts.custom_flags(0x0004 | 0x0100);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    opts.custom_flags(0o4000 | 0o400000);
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    opts.custom_flags(0o4000 | 0o100000);
    let mut file = opts.open(path).map_err(|e| format!("{e:?}"))?;
    let fmeta = file.metadata().map_err(|e| format!("{e:?}"))?;
    check_regular_metadata(&fmeta, max_bytes, path)?;
    #[cfg(unix)]
    if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
        return Err(format!("file changed during open: {}", path.display()).into());
    }

    let cap = usize::try_from(fmeta.len()).map_err(|e| format!("{e:?}"))?;
    let mut buf = Vec::with_capacity(cap);
    let mut chunk = [0u8; 4096];
    loop {
        let n = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("{e:?}").into()),
        };
        if buf.len().saturating_add(n) > max_bytes {
            return Err(format!("file exceeds {max_bytes} bytes: {}", path.display()).into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(buf)
}

fn parse_manifest(raw: &[u8]) -> Result<BTreeMap<String, String>> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err(format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes").into());
    }
    if raw.last() != Some(&b'\n') {
        return Err("manifest must end with LF".into());
    }
    if raw
        .iter()
        .any(|&b| b != b'\n' && b != b'\t' && !b.is_ascii_graphic())
    {
        return Err("manifest contains non-ASCII or control characters".into());
    }
    let text = std::str::from_utf8(raw).map_err(|e| format!("{e:?}"))?;
    let body = text
        .strip_suffix('\n')
        .ok_or_else(|| "manifest must end with LF".to_owned())?;

    let mut entries = BTreeMap::new();
    for (idx, line) in body.split('\n').enumerate() {
        if idx >= MANIFEST_LINES {
            return Err(format!("manifest exceeds {MANIFEST_LINES} lines").into());
        }
        let fields = split_nine(line, idx + 1)?;
        if fields.contains(&"") {
            return Err(format!("manifest line {} has empty field", idx + 1).into());
        }
        let [id, _, bin_digest, _, height, tip, work, coins, coins_digest] = fields;
        if !is_safe_id(id) || !is_known_id(id) {
            return Err(format!("unexpected manifest id: {id}").into());
        }
        if !height.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid height in manifest line {}", idx + 1).into());
        }
        let coins_ok =
            (coins == "-" && coins_digest == "-") || (coins != "-" && is_lower_hex64(coins_digest));
        if !is_lower_hex64(bin_digest) || !is_lower_hex64(tip) || !is_lower_hex64(work) || !coins_ok
        {
            return Err(format!("invalid digest in manifest line {}", idx + 1).into());
        }
        if entries
            .insert(id.to_owned(), bin_digest.to_owned())
            .is_some()
        {
            return Err(format!("duplicate manifest id: {id}").into());
        }
    }
    if entries.len() != MANIFEST_LINES {
        return Err(format!(
            "expected {MANIFEST_LINES} manifest lines, got {}",
            entries.len()
        )
        .into());
    }
    Ok(entries)
}

fn split_nine(line: &str, line_no: usize) -> Result<[&str; 9]> {
    let mut parts = line.split('\t');
    let mut fields = [""; 9];
    for slot in &mut fields {
        *slot = parts
            .next()
            .ok_or_else(|| format!("manifest line {line_no} must have 9 fields"))?;
    }
    if parts.next().is_some() {
        return Err(format!("manifest line {line_no} must have 9 fields").into());
    }
    Ok(fields)
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_known_id(id: &str) -> bool {
    let is_main = id
        .strip_prefix('c')
        .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u16>().ok())
        .is_some_and(|n| (1..=100).contains(&n));
    is_main || id == "inv_age99_100" || FORK_TAIL.contains(&id) || ORDER_TAIL.contains(&id)
}

fn is_lower_hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn verify_digest(bytes: &[u8], expected_hex: &str) -> Result<btc::Hash> {
    if !is_lower_hex64(expected_hex) {
        return Err("invalid expected digest".into());
    }
    let digest = subcoin_crypto::sha256(bytes);
    let actual = crate::hex(&digest);
    if actual != expected_hex {
        return Err(format!("digest mismatch: expected {expected_hex}, got {actual}").into());
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn sample_row(id: &str, digest: &str) -> String {
        format!("{id}\tgenesis\t{digest}\tok\t1\t{digest}\t{digest}\t-\t-\n")
    }

    fn all_manifest_ids() -> Vec<String> {
        let mut ids = Vec::with_capacity(MANIFEST_LINES);
        for i in 1..=100 {
            ids.push(format!("c{i:03}"));
        }
        ids.push("inv_age99_100".to_owned());
        for &id in FORK_TAIL {
            ids.push(id.to_owned());
        }
        for &id in ORDER_TAIL {
            ids.push(id.to_owned());
        }
        ids
    }

    #[test]
    fn parser_rejects_duplicate_ids() {
        let digest = "a".repeat(64);
        let ids = all_manifest_ids();
        let valid: String = ids.iter().map(|id| sample_row(id, &digest)).collect();
        assert_eq!(
            parse_manifest(valid.as_bytes()).unwrap().len(),
            MANIFEST_LINES
        );

        let mut dup_ids = ids;
        let pos = dup_ids.iter().position(|id| id == "b101").unwrap();
        dup_ids[pos] = "a101".to_owned();
        let dup: String = dup_ids.iter().map(|id| sample_row(id, &digest)).collect();
        let err = parse_manifest(dup.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("duplicate"));
    }

    #[test]
    fn rejects_wrong_digest() {
        let empty_sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert!(verify_digest(b"", empty_sha256).is_ok());
        assert!(verify_digest(b"wrong", empty_sha256).is_err());
        assert!(verify_digest(b"", &empty_sha256.to_uppercase()).is_err());
        assert!(verify_digest(b"wrong-manifest", MANIFEST_SHA256).is_err());
    }

    #[test]
    fn validates_fixed_cases_and_manifest_path() {
        let fork = case_ids("fork").unwrap();
        let order = case_ids("order").unwrap();
        assert_eq!(fork.len(), 104);
        assert_eq!(order.len(), 108);
        let all: BTreeSet<&str> = fork
            .iter()
            .chain(order.iter())
            .map(String::as_str)
            .collect();
        assert_eq!(all.len(), MANIFEST_LINES);
        assert!(case_ids("other").is_err());
        assert!(validate_manifest_path(Path::new("../manifest.tsv")).is_err());
        assert!(validate_manifest_path(Path::new("other.tsv")).is_err());
    }
}
