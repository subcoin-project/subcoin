use crate::verify::{self, SLICE_SHA256, VERUS_TOOLCHAIN, repo_root};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::error::Error;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{env, fs};

const VERUS_PREFIX: &[u8] =
    b"P#Alone;Bracket[Iverus;P:Joint;P:Alone;Iinternal;Parenthesis[Iverus_macro;]]";
const EXPECTED_FNS: usize = 16;
const NEG_FROM: &str = "spend - birth >= 100";
const NEG_TO: &str = "spend - birth >= 99";
const TX_PATH: &str = "crates/consensus/src/tx.rs";

struct Observed {
    n_hash: String,
    n_bytes: usize,
    v_hash: String,
    v_bytes: usize,
    mismatches: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn fresh_out_dir() -> Result<PathBuf, Box<dyn Error>> {
    let raw = env::var_os("SUBCOIN_ERASURE_OUT").ok_or("SUBCOIN_ERASURE_OUT is not set")?;
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err("SUBCOIN_ERASURE_OUT must be an absolute path".into());
    }
    fs::create_dir(&path)
        .map_err(|e| format!("create SUBCOIN_ERASURE_OUT {}: {e}", path.display()))?;
    fs::canonicalize(&path).map_err(|e| format!("canonicalize {}: {e}", path.display()).into())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)?;
    Ok(())
}

fn stamp_source(src: &str, names: &mut BTreeSet<String>) -> Result<String, Box<dyn Error>> {
    let mut out = String::with_capacity(src.len() + 256);
    for line in src.split_inclusive('\n') {
        if let Some(rest) = line
            .strip_prefix("pub fn ")
            .or_else(|| line.strip_prefix("fn "))
        {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let valid_start = name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
            let next_ok = rest[name.len()..].starts_with(['(', '<', ' ', '\t']);
            if !valid_start || !next_ok {
                return Err(format!("invalid fn line: {line}").into());
            }
            if !names.insert(name.clone()) {
                return Err(format!("duplicate observed fn: {name}").into());
            }
            writeln!(out, "#[observer::observe({name})]")?;
        }
        out.push_str(line);
    }
    Ok(out)
}

fn write_snapshot(dir: &Path, files: &[(&str, Vec<u8>)]) -> Result<PathBuf, Box<dyn Error>> {
    fs::create_dir(dir)?;
    for (rel, bytes) in files {
        write_new(&dir.join(rel), bytes)?;
    }
    Ok(dir.join("crates/consensus/src"))
}

fn build_observer(root: &Path, out: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let dylib = out.join("libobserver.dylib");
    let output = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", VERUS_TOOLCHAIN)
        .args([
            "--edition",
            "2024",
            "--crate-type",
            "proc-macro",
            "--crate-name",
            "observer",
            "-o",
        ])
        .arg(&dylib)
        .arg(root.join("tools/xtask/observer.rs"))
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("build observer failed ({}): {stderr}", output.status).into());
    }
    Ok(fs::canonicalize(&dylib)?)
}

fn native_cmd() -> Command {
    let mut cmd = Command::new("rustc");
    cmd.env("RUSTUP_TOOLCHAIN", VERUS_TOOLCHAIN);
    cmd.args([
        "--crate-name",
        "subcoin_consensus",
        "--crate-type",
        "lib",
        "--edition",
        "2024",
        "--cfg",
        "subcoin_leaf",
        "lib.rs",
    ]);
    cmd
}

fn compile(
    mut cmd: Command,
    src_dir: &Path,
    observer: &Path,
    out_dir: &Path,
    obs_dir: &Path,
) -> Result<Output, Box<dyn Error>> {
    fs::create_dir(out_dir)?;
    fs::create_dir(obs_dir)?;
    let mut extern_arg = OsString::from("observer=");
    extern_arg.push(observer);
    let output = cmd
        .current_dir(src_dir)
        .arg("--extern")
        .arg(extern_arg)
        .arg("--emit=mir,link")
        .arg("--out-dir")
        .arg(out_dir)
        .env("OBSERVED", obs_dir)
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("compile failed ({}): {stderr}", output.status).into());
    }
    Ok(output)
}

fn list_files(dir: &Path) -> Result<BTreeSet<String>, Box<dyn Error>> {
    let mut set = BTreeSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(format!("unexpected non-file in {}", dir.display()).into());
        }
        set.insert(
            entry
                .file_name()
                .into_string()
                .map_err(|_| "non-utf8 observed entry")?,
        );
    }
    Ok(set)
}

fn feed_seq(hasher: &mut Sha256, name: &str, bytes: &[u8]) {
    hasher.update((name.len() as u64).to_le_bytes());
    hasher.update(name.as_bytes());
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn strip_single_verus_marker(bytes: &[u8]) -> Option<Vec<u8>> {
    let pos = bytes
        .windows(VERUS_PREFIX.len())
        .position(|w| w == VERUS_PREFIX)?;
    // Require exactly one marker immediately before `pub fn` or `fn`.
    let tail = &bytes[pos + VERUS_PREFIX.len()..];
    if tail.windows(VERUS_PREFIX.len()).any(|w| w == VERUS_PREFIX) {
        return None;
    }
    if !tail.starts_with(b"Ipub;Ifn;") && !tail.starts_with(b"Ifn;") {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() - VERUS_PREFIX.len());
    out.extend_from_slice(&bytes[..pos]);
    out.extend_from_slice(tail);
    Some(out)
}

fn compare_observed_native(
    names: &BTreeSet<String>,
    n_dir: &Path,
    v_dir: &Path,
) -> Result<Observed, Box<dyn Error>> {
    let expected_n: BTreeSet<String> = names.iter().map(|n| format!("{n}-0")).collect();
    if list_files(n_dir)? != expected_n {
        return Err(format!("native observed entries mismatch in {}", n_dir.display()).into());
    }
    let mut expected_v = BTreeSet::new();
    for name in names {
        expected_v.insert(format!("{name}-0"));
        expected_v.insert(format!("{name}-1"));
    }
    if list_files(v_dir)? != expected_v {
        return Err(format!("verus observed entries mismatch in {}", v_dir.display()).into());
    }
    let (mut n_hasher, mut v_hasher) = (Sha256::new(), Sha256::new());
    let (mut n_bytes, mut v_bytes) = (0usize, 0usize);
    let mut mismatches = Vec::new();
    for name in names {
        if fs::read(v_dir.join(format!("{name}-0")))?.is_empty() {
            return Err(format!("empty ghost observation v/{name}-0").into());
        }
        let n0 = fs::read(n_dir.join(format!("{name}-0")))?;
        if n0.is_empty() {
            return Err(format!("empty native observation n/{name}-0").into());
        }
        let v1 = fs::read(v_dir.join(format!("{name}-1")))?;
        let Some(v1_stripped) = strip_single_verus_marker(&v1) else {
            return Err(format!("missing single verus marker in v/{name}-1").into());
        };
        feed_seq(&mut n_hasher, name, &n0);
        feed_seq(&mut v_hasher, name, &v1_stripped);
        n_bytes += n0.len();
        v_bytes += v1_stripped.len();
        if n0 != v1_stripped {
            mismatches.push(name.clone());
        }
    }
    Ok(Observed {
        n_hash: format!("{:x}", n_hasher.finalize()),
        n_bytes,
        v_hash: format!("{:x}", v_hasher.finalize()),
        v_bytes,
        mismatches,
    })
}

pub fn check() -> Result<(), Box<dyn Error>> {
    let root = repo_root()?;
    let raw_files = verify::sources()?;
    let mut names = BTreeSet::new();
    let mut stamped = Vec::with_capacity(raw_files.len());
    for (rel, bytes) in raw_files {
        if rel.starts_with("crates/consensus/src/") {
            let text = std::str::from_utf8(&bytes)?;
            stamped.push((rel, stamp_source(text, &mut names)?.into_bytes()));
        } else {
            stamped.push((rel, bytes));
        }
    }
    if names.len() != EXPECTED_FNS {
        return Err(format!(
            "expected {EXPECTED_FNS} observed fns, found {}",
            names.len()
        )
        .into());
    }
    let mut verus_cmd = crate::verify::verifier()?;
    verus_cmd.args(["--compile", "--"]);
    let out = fresh_out_dir()?;
    let snapshot_src = write_snapshot(&out.join("snapshot"), &stamped)?;
    let observer = build_observer(root, &out)?;
    let (native_out, n_dir) = (out.join("native"), out.join("n"));
    let (verus_out, v_dir) = (out.join("verus"), out.join("v"));
    compile(native_cmd(), &snapshot_src, &observer, &native_out, &n_dir)?;
    let verus_output = compile(verus_cmd, &snapshot_src, &observer, &verus_out, &v_dir)?;
    verify::report(&verus_output.stdout)?;
    write_new(&out.join("verification.json"), &verus_output.stdout)?;
    let obs = compare_observed_native(&names, &n_dir, &v_dir)?;
    if !obs.mismatches.is_empty() {
        return Err(format!("token mismatch: {}", obs.mismatches.join(", ")).into());
    }
    let native_mir = fs::read_to_string(native_out.join("subcoin_consensus.mir"))?;
    let verified_mir = fs::read_to_string(verus_out.join("subcoin_consensus.mir"))?;
    crate::mir::compare(&native_mir, &verified_mir)?;
    let native_rlib = fs::read(native_out.join("libsubcoin_consensus.rlib"))?;
    let verified_rlib = fs::read(verus_out.join("libsubcoin_consensus.rlib"))?;

    let mut neg_files = stamped;
    let (_, tx_bytes) = neg_files
        .iter_mut()
        .find(|(rel, _)| *rel == TX_PATH)
        .ok_or("missing tx.rs")?;
    let tx_src = std::str::from_utf8(tx_bytes)?;
    if tx_src.matches(NEG_FROM).count() != 1 {
        return Err(format!("expected single `{NEG_FROM}` in {TX_PATH}").into());
    }
    *tx_bytes = tx_src.replacen(NEG_FROM, NEG_TO, 1).into_bytes();
    let neg_src = write_snapshot(&out.join("neg-snapshot"), &neg_files)?;
    let (neg_out, neg_n) = (out.join("neg-native"), out.join("neg-n"));
    compile(native_cmd(), &neg_src, &observer, &neg_out, &neg_n)?;
    let neg_obs = compare_observed_native(&names, &neg_n, &v_dir)?;
    if neg_obs.mismatches != ["mature"] {
        return Err(format!("negative control token mismatch: {:?}", neg_obs.mismatches).into());
    }
    let neg_mir = fs::read_to_string(neg_out.join("subcoin_consensus.mir"))?;
    match crate::mir::compare(&neg_mir, &verified_mir) {
        Ok(_) => return Err("negative control MIR compare unexpectedly succeeded".into()),
        Err(err) if !err.to_string().contains("mature") => {
            return Err(format!("negative control MIR error missed mature: {err}").into());
        }
        Err(_) => {}
    }

    println!("negative_control=mature(100->99) rejected_by=tokens,mir");
    println!("manifest_sha256={}", sha256_hex(SLICE_SHA256.as_bytes()));
    println!(
        "native_tokens_sha256={} native_tokens_bytes={}",
        obs.n_hash, obs.n_bytes
    );
    println!(
        "verus_tokens_sha256={} verus_tokens_bytes={}",
        obs.v_hash, obs.v_bytes
    );
    println!("native_mir_sha256={}", sha256_hex(native_mir.as_bytes()));
    println!("verus_mir_sha256={}", sha256_hex(verified_mir.as_bytes()));
    println!("native_rlib_sha256={}", sha256_hex(&native_rlib));
    println!("verus_rlib_sha256={}", sha256_hex(&verified_rlib));
    Ok(())
}

/// Checks erased token-tree equality between plain `rustc` and `verus --compile`
/// on the pinned native `leaves` crate (`verification/verus/leaves.rs` + all
/// shared production modules), plus a negative-control mutation in `money.rs`.
pub fn check_native() -> Result<(), Box<dyn Error>> {
    let root = repo_root()?;
    let pins_str = include_str!("../../../verification/verus/fragments.sha256");
    let mut raw_files = Vec::new();
    for line in pins_str.lines() {
        let Some((want, rel)) = line.split_once("  ") else {
            return Err("malformed fragments.sha256".into());
        };
        let bytes = fs::read(root.join(rel))?;
        if sha256_hex(&bytes) != want {
            return Err(format!("fragments pin mismatch: {rel}").into());
        }
        raw_files.push((rel.to_owned(), bytes));
    }

    // Stamp representative shared executable functions across consensus, chainstate, and p2p.
    const STAMP_TARGETS: [(&str, &str); 6] = [
        ("crates/consensus/src/tx/money.rs", "in_money_range"),
        ("crates/consensus/src/script/step.rs", "check_script_size"),
        ("crates/consensus/src/script/step.rs", "finish_step"),
        ("crates/consensus/src/codec/compact.rs", "decode"),
        ("crates/chainstate/src/retention.rs", "may_prune"),
        ("crates/p2p/src/serving.rs", "serve_block_bytes"),
    ];
    let mut names = BTreeSet::new();
    let mut stamped = Vec::with_capacity(raw_files.len());
    for (rel, bytes) in raw_files {
        let mut content = bytes;
        for &(target_rel, fn_name) in &STAMP_TARGETS {
            if rel == target_rel {
                let text = std::str::from_utf8(&content)?;
                let needle = format!("pub fn {fn_name}");
                if text.matches(&needle).count() != 1 {
                    return Err(format!("expected single `{needle}` in {rel}").into());
                }
                let attr = format!("#[observer::observe({fn_name})]\n{needle}");
                content = text.replacen(&needle, &attr, 1).into_bytes();
                names.insert(fn_name.to_owned());
            }
        }
        stamped.push((rel, content));
    }
    if names.len() != STAMP_TARGETS.len() {
        return Err("failed to stamp all native erasure targets".into());
    }

    let out = fresh_out_dir()?;
    let snap = out.join("snapshot");
    fs::create_dir(&snap)?;
    for (rel, bytes) in &stamped {
        write_new(&snap.join(rel), bytes)?;
    }
    let observer = build_observer(root, &out)?;

    let native_leaves_cmd = || {
        let mut cmd = Command::new("rustc");
        cmd.env("RUSTUP_TOOLCHAIN", VERUS_TOOLCHAIN).args([
            "--crate-name",
            "leaves",
            "--crate-type",
            "lib",
            "--edition",
            "2024",
            "verification/verus/leaves.rs",
        ]);
        cmd
    };
    let mut verus_cmd = verify::pinned_verus_for_erasure()?;
    verus_cmd.args([
        "--crate-name",
        "leaves",
        "verification/verus/leaves.rs",
        "--compile",
        "--",
    ]);

    let (native_out, n_dir) = (out.join("native"), out.join("n"));
    let (verus_out, v_dir) = (out.join("verus"), out.join("v"));
    compile(native_leaves_cmd(), &snap, &observer, &native_out, &n_dir)?;
    let verus_output = compile(verus_cmd, &snap, &observer, &verus_out, &v_dir)?;
    write_new(&out.join("verification.json"), &verus_output.stdout)?;

    let obs = compare_observed_native(&names, &n_dir, &v_dir)?;
    if !obs.mismatches.is_empty() {
        return Err(format!("native token mismatch: {}", obs.mismatches.join(", ")).into());
    }
    let mod_imports = collect_leaves_mod_imports(&snap)?;
    let native_mir = fs::read_to_string(native_out.join("leaves.mir"))?;
    let verified_mir = fs::read_to_string(verus_out.join("leaves.mir"))?;
    let mir_matched = crate::mir::compare_native(&native_mir, &verified_mir, &mod_imports)?;

    // Negative control: mutate MAX_MONEY bound in money.rs and verify both token and MIR erasure reject it.
    let mut neg_files = stamped;
    let (_, money_bytes) = neg_files
        .iter_mut()
        .find(|(rel, _)| rel == "crates/consensus/src/tx/money.rs")
        .ok_or("missing money.rs")?;
    let money_src = std::str::from_utf8(money_bytes)?;
    const MUT_FROM: &str =
        "pub fn in_money_range(amount: u64) -> bool {\n    amount <= 2_100_000_000_000_000";
    const MUT_TO: &str =
        "pub fn in_money_range(amount: u64) -> bool {\n    amount <= 2_100_000_000_000_001";
    if money_src.matches(MUT_FROM).count() != 1 {
        return Err("expected single money range check in money.rs".into());
    }
    *money_bytes = money_src.replacen(MUT_FROM, MUT_TO, 1).into_bytes();
    let neg_snap = out.join("neg-snapshot");
    fs::create_dir(&neg_snap)?;
    for (rel, bytes) in &neg_files {
        write_new(&neg_snap.join(rel), bytes)?;
    }
    let (neg_out, neg_n) = (out.join("neg-native"), out.join("neg-n"));
    compile(native_leaves_cmd(), &neg_snap, &observer, &neg_out, &neg_n)?;
    let neg_obs = compare_observed_native(&names, &neg_n, &v_dir)?;
    if neg_obs.mismatches != ["in_money_range"] {
        return Err(format!("native negative control mismatch: {:?}", neg_obs.mismatches).into());
    }
    let neg_mir = fs::read_to_string(neg_out.join("leaves.mir"))?;
    match crate::mir::compare_native(&neg_mir, &verified_mir, &mod_imports) {
        Ok(_) => return Err("negative control MIR unexpectedly matched".into()),
        Err(err) if !err.to_string().contains("in_money_range") => {
            return Err(format!("negative control MIR missed in_money_range: {err}").into());
        }
        Err(_) => {}
    }

    println!(
        "scope=native stamped_fns={} mir_fns={mir_matched}",
        names.len()
    );
    println!("negative_control=in_money_range(MAX_MONEY->+1) rejected_by=tokens,mir");
    println!("manifest_sha256={}", sha256_hex(pins_str.as_bytes()));
    println!(
        "native_tokens_sha256={} native_tokens_bytes={}",
        obs.n_hash, obs.n_bytes
    );
    println!(
        "verus_tokens_sha256={} verus_tokens_bytes={}",
        obs.v_hash, obs.v_bytes
    );
    println!("native_mir_sha256={}", sha256_hex(native_mir.as_bytes()));
    println!("verus_mir_sha256={}", sha256_hex(verified_mir.as_bytes()));
    Ok(())
}

fn collect_leaves_mod_imports(
    snap: &Path,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, Box<dyn Error>> {
    use std::collections::{BTreeMap, BTreeSet};
    let leaves_dir = snap.join("verification/verus");
    let leaves_src = fs::read_to_string(leaves_dir.join("leaves.rs"))?;
    let mut mod_paths = BTreeMap::<String, PathBuf>::new();
    let mut pending_path: Option<PathBuf> = None;
    for raw_line in leaves_src.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line
            .strip_prefix("#[path")
            .and_then(|s| s.trim_start().strip_prefix('='))
            .and_then(|s| s.trim_start().strip_prefix('"'))
            .and_then(|s| s.strip_suffix("\"]"))
        {
            pending_path = Some(leaves_dir.join(rest));
            continue;
        }
        let mod_name = line
            .strip_prefix("pub mod ")
            .or_else(|| line.strip_prefix("mod "))
            .and_then(|s| s.strip_suffix(';'));
        if let Some(name) = mod_name {
            let p = pending_path
                .take()
                .unwrap_or_else(|| leaves_dir.join(format!("{name}.rs")));
            mod_paths.insert(name.to_owned(), p);
        }
    }
    let all_mods: BTreeSet<String> = mod_paths.keys().cloned().collect();
    let mut out = BTreeMap::new();
    for (m, path) in &mod_paths {
        let txt = fs::read_to_string(path)?;
        let imps = extract_mod_imports(m, &txt, &all_mods);
        out.insert(m.clone(), imps);
    }
    Ok(out)
}

/// Strips Rust line comments, nested block comments (`/* ... */`), multiline `"..."`
/// string literals, and `r#*"..."#*` raw string literals so import extraction inspects
/// only real Rust code tokens.
fn strip_rust_comments_and_strings(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut block_depth = 0usize;
    while i < b.len() {
        if block_depth > 0 {
            if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if i + 1 < b.len() && b[i] == b'*' && b[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                out.push(' ');
            } else {
                if b[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        // Line comment
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment start
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        // Raw string literal: r"...", r#"..."#, br"...", br#"..."#, cr"...", cr#"..."#
        let raw_start = if b[i] == b'r' {
            Some(i + 1)
        } else if i + 1 < b.len() && matches!(b[i], b'b' | b'c') && b[i + 1] == b'r' {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut k) = raw_start {
            let prev_id = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            if !prev_id {
                let mut hashes = 0usize;
                while k < b.len() && b[k] == b'#' {
                    hashes += 1;
                    k += 1;
                }
                if k < b.len() && b[k] == b'"' {
                    k += 1;
                    while k < b.len() {
                        if b[k] == b'"'
                            && k + hashes < b.len()
                            && b[k + 1..k + 1 + hashes].iter().all(|&c| c == b'#')
                        {
                            k += 1 + hashes;
                            break;
                        }
                        if b[k] == b'\n' {
                            out.push('\n');
                        }
                        k += 1;
                    }
                    out.push(' ');
                    i = k;
                    continue;
                }
            }
        }
        // Regular or byte string literal (may span multiple lines)
        if b[i] == b'"' {
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' && i + 1 < b.len() {
                    if b[i + 1] == b'\n' {
                        out.push('\n');
                    }
                    i += 2;
                } else if b[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        // Char / byte literal (avoid treating `'"'` as string start)
        if b[i] == b'\'' {
            if i + 2 < b.len() && b[i + 1] == b'\\' && i + 3 < b.len() && b[i + 3] == b'\'' {
                out.push(' ');
                i += 4;
                continue;
            }
            if i + 2 < b.len() && b[i + 2] == b'\'' && b[i + 1] != b'\'' {
                out.push(' ');
                i += 3;
                continue;
            }
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_mod_imports(
    own_mod: &str,
    src: &str,
    all_mods: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    let mut imps = std::collections::BTreeSet::new();
    imps.insert(format!("{own_mod}::"));
    let stripped = strip_rust_comments_and_strings(src);
    let mut in_use = false;
    for raw_line in stripped.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("use ")
            || trimmed.starts_with("pub use ")
            || trimmed.starts_with("pub(crate) use ")
            || trimmed.starts_with("pub(super) use ")
        {
            in_use = true;
        }
        if in_use {
            for tok in trimmed.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                if all_mods.contains(tok) {
                    imps.insert(format!("{tok}::"));
                }
            }
            if trimmed.contains(';') {
                in_use = false;
            }
        }
        for anchor in ["crate::", "super::"] {
            let mut rest = trimmed;
            while let Some(pos) = rest.find(anchor) {
                let after = &rest[pos + anchor.len()..];
                let id: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if after[id.len()..].starts_with("::") && all_mods.contains(&id) {
                    imps.insert(format!("{id}::"));
                }
                rest = after;
            }
        }
    }
    imps.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_extractor_ignores_nested_block_comments_and_multiline_and_raw_strings() {
        let all: BTreeSet<String> = ["a", "b", "c", "d"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let src = r###"
/* outer /* nested crate::b::check */ use crate::b::foo; */
const S1: &str = "line1
crate::c::check()
use crate::c::bar;
";
const S2: &str = r#"
crate::d::check()
use crate::d::baz;
"#;
const S3: &core::ffi::CStr = cr#"" crate::b::check "#;
// crate::b::line_comment()
const Q: char = '"';
use crate::a::real_fn;
"###;
        let imps = extract_mod_imports("own", src, &all);
        assert_eq!(imps, vec!["a::", "own::"]);
    }
}
