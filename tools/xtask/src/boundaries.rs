use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const META: &str = "metadata --locked --offline --format-version 1 --all-features";
const FORBID: &str = "polkadot- sc- sp- frame- bitcoin subcoin-";
const NULLS: &str = "kind rename target registry";

#[derive(Clone, Copy)]
enum Dep {
    CratesIo(&'static str, &'static str),
    Local(&'static str, &'static str, bool),
}

impl Dep {
    const fn name(self) -> &'static str {
        match self {
            Self::CratesIo(n, _) | Self::Local(n, _, _) => n,
        }
    }
}

struct Member {
    name: &'static str,
    dir: &'static str,
    no_std: bool,
    deps: &'static [Dep],
}

const MEMBERS: [Member; 17] = [
    Member {
        name: "subcoind",
        dir: "bins/subcoind",
        no_std: false,
        deps: &[
            Dep::CratesIo("signal-hook", "0.3.18"),
            Dep::Local("subcoin-crypto", "crates/crypto", false),
            Dep::Local("subcoin-node", "crates/node", false),
            Dep::Local("subcoin-p2p", "crates/p2p", false),
            Dep::Local("subcoin-rpc", "crates/rpc", false),
        ],
    },
    Member {
        name: "subcoin-primitives",
        dir: "crates/primitives",
        no_std: true,
        deps: &[],
    },
    Member {
        name: "subcoin-script",
        dir: "crates/script",
        no_std: true,
        deps: &[Dep::Local("subcoin-primitives", "crates/primitives", false)],
    },
    Member {
        name: "subcoin-rpc",
        dir: "crates/rpc",
        no_std: false,
        deps: &[
            Dep::Local("subcoin-primitives", "crates/primitives", false),
            Dep::Local("subcoin-chainstate", "crates/chainstate", false),
        ],
    },
    Member {
        name: "subcoin-p2p",
        dir: "crates/p2p",
        no_std: false,
        deps: &[Dep::Local("subcoin-primitives", "crates/primitives", false)],
    },
    Member {
        name: "subcoin-crypto",
        dir: "crates/crypto",
        no_std: false,
        deps: &[
            Dep::Local("subcoin-primitives", "crates/primitives", false),
            Dep::CratesIo("secp256k1", "0.31.1"),
            Dep::CratesIo("sha1", "0.10.7"),
            Dep::CratesIo("ripemd", "0.1.3"),
            Dep::CratesIo("sha2", "0.10.9"),
        ],
    },
    Member {
        name: "subcoin-node",
        dir: "crates/node",
        no_std: false,
        deps: &[
            Dep::Local("subcoin-consensus", "crates/consensus", false),
            Dep::Local("subcoin-chainstate", "crates/chainstate", false),
            Dep::Local("subcoin-crypto", "crates/crypto", false),
            Dep::Local("subcoin-storage", "crates/storage", false),
        ],
    },
    Member {
        name: "subcoin-replay",
        dir: "bins/replay",
        no_std: false,
        deps: &[Dep::Local("subcoin-node", "crates/node", false)],
    },
    Member {
        name: "scenarios",
        dir: "tests/scenarios",
        no_std: false,
        deps: &[
            Dep::Local("subcoin-p2p", "crates/p2p", false),
            Dep::Local("subcoin-consensus", "crates/consensus", false),
            Dep::Local("subcoin-chainstate", "crates/chainstate", false),
            Dep::Local("subcoin-crypto", "crates/crypto", false),
            Dep::Local("subcoin-storage", "crates/storage", false),
            Dep::Local("subcoin-node", "crates/node", false),
            Dep::CratesIo("sha2", "0.10.9"),
        ],
    },
    Member {
        name: "fault-driver",
        dir: "tools/fault-driver",
        no_std: false,
        deps: &[
            Dep::Local("subcoin-consensus", "crates/consensus", false),
            Dep::Local("subcoin-chainstate", "crates/chainstate", false),
            Dep::Local("subcoin-storage", "crates/storage", false),
            Dep::Local("subcoin-node", "crates/node", false),
            Dep::CratesIo("sha2", "0.10.9"),
        ],
    },
    Member {
        name: "oracle",
        dir: "tools/oracle",
        no_std: false,
        deps: &[Dep::CratesIo("sha2", "0.10.9")],
    },
    Member {
        name: "subcoin-chainstate",
        dir: "crates/chainstate",
        no_std: true,
        deps: &[Dep::Local("subcoin-consensus", "crates/consensus", false)],
    },
    Member {
        name: "subcoin-storage",
        dir: "crates/storage",
        no_std: false,
        deps: &[
            Dep::CratesIo("rusqlite", "0.32.1"),
            Dep::Local("subcoin-chainstate", "crates/chainstate", false),
            Dep::Local("subcoin-primitives", "crates/primitives", false),
        ],
    },
    Member {
        name: "xtask",
        dir: "tools/xtask",
        no_std: false,
        deps: &[
            Dep::Local("subcoin-storage", "crates/storage", false),
            Dep::Local("subcoin-chainstate", "crates/chainstate", false),
            Dep::Local("subcoin-consensus", "crates/consensus", false),
            Dep::Local("subcoin-crypto", "crates/crypto", false),
            Dep::Local("subcoin-p2p", "crates/p2p", false),
            Dep::Local("subcoin-rpc", "crates/rpc", false),
            Dep::CratesIo("csv", "1.4.0"),
            Dep::CratesIo("serde_json", "1.0.157"),
            Dep::CratesIo("sha2", "0.10.9"),
        ],
    },
    Member {
        name: "storage-pilot",
        dir: "tools/storage-pilot",
        no_std: false,
        deps: &[Dep::CratesIo("rusqlite", "0.32.1")],
    },
    Member {
        name: "subcoin-consensus",
        dir: "crates/consensus",
        no_std: true,
        deps: &[
            Dep::Local("subcoin-primitives", "crates/primitives", false),
            Dep::Local("subcoin-script", "crates/script", false),
        ],
    },
    Member {
        name: "conformance-runner",
        dir: "tools/conformance-runner",
        no_std: false,
        deps: &[Dep::Local("subcoin-consensus", "crates/consensus", false)],
    },
];

fn s<'a>(v: &'a Value, k: &str) -> Result<&'a str, &'static str> {
    v.get(k).and_then(Value::as_str).ok_or("bad string")
}

fn a<'a>(v: &'a Value, k: &str) -> Result<&'a [Value], &'static str> {
    v.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or("bad array")
}

fn null(v: &Value, k: &str) -> bool {
    v.get(k).is_none_or(Value::is_null)
}

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> Option<usize> {
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                return None;
            }
            continue;
        }
        break;
    }
    Some(i)
}

fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> Option<usize> {
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = i.checked_add(2)?;
            continue;
        }
        if bytes[i] == quote {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

enum RawScan {
    NotRaw,
    Closed(usize),
    Unterminated,
}

fn skip_raw_string(bytes: &[u8], i: usize) -> RawScan {
    let mut j = i + 1;
    let mut hashes = 0usize;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'"' {
        return RawScan::NotRaw;
    }
    j += 1;
    while j < bytes.len() {
        if bytes[j] == b'"'
            && j + hashes < bytes.len()
            && bytes[j + 1..=j + hashes].iter().all(|&b| b == b'#')
        {
            return RawScan::Closed(j + 1 + hashes);
        }
        j += 1;
    }
    RawScan::Unterminated
}

fn skip_char_literal(src: &str, i: usize) -> Option<usize> {
    let rest = src.get(i + 1..)?;
    if rest.starts_with('\\') {
        return skip_quoted(src.as_bytes(), i, b'\'');
    }
    let ch = rest.chars().next()?;
    if ch == '\'' || ch == '\n' {
        return None;
    }
    let end = i + 1 + ch.len_utf8();
    (src.as_bytes().get(end) == Some(&b'\'')).then_some(end + 1)
}

fn has_active_no_std(src: &str) -> bool {
    let bytes = src.as_bytes();
    let mut i = 0;
    while let Some(next) = skip_ws_and_comments(bytes, i) {
        i = next;
        if !(i + 2 < bytes.len()
            && bytes[i] == b'#'
            && bytes[i + 1] == b'!'
            && bytes[i + 2] == b'[')
        {
            break;
        }
        let start = i + 3;
        let mut depth = 1usize;
        i = start;
        while i < bytes.len() && depth > 0 {
            match bytes[i] {
                b'/' if i + 1 < bytes.len() && matches!(bytes[i + 1], b'/' | b'*') => {
                    let Some(after) = skip_ws_and_comments(bytes, i) else {
                        return false;
                    };
                    i = after;
                }
                b'"' => {
                    let Some(after) = skip_quoted(bytes, i, b'"') else {
                        return false;
                    };
                    i = after;
                }
                b'b' | b'c' if i + 1 < bytes.len() && bytes[i + 1] == b'"' => {
                    let Some(after) = skip_quoted(bytes, i + 1, b'"') else {
                        return false;
                    };
                    i = after;
                }
                b'r' | b'b' | b'c' => {
                    let raw_start = if bytes[i] == b'r' {
                        Some(i)
                    } else if i + 1 < bytes.len() && bytes[i + 1] == b'r' {
                        Some(i + 1)
                    } else {
                        None
                    };
                    match raw_start.map(|rs| skip_raw_string(bytes, rs)) {
                        Some(RawScan::Closed(after)) => i = after,
                        Some(RawScan::Unterminated) => return false,
                        Some(RawScan::NotRaw) | None => i += 1,
                    }
                }
                b'\'' => {
                    if let Some(after) = skip_char_literal(src, i) {
                        i = after;
                    } else {
                        i += 1;
                    }
                }
                b'[' => {
                    depth += 1;
                    i += 1;
                }
                b']' => {
                    depth -= 1;
                    i += 1;
                }
                _ => i += 1,
            }
        }
        if depth != 0 {
            return false;
        }
        if src[start..i - 1].trim() == "no_std" {
            return true;
        }
    }
    false
}

fn ok(cond: bool, msg: &'static str) -> Result<(), &'static str> {
    cond.then_some(()).ok_or(msg)
}

fn forbidden(name: &str) -> bool {
    let n = name.to_ascii_lowercase().replace('_', "-");
    n == "subcoin" || FORBID.split(' ').any(|p| n.starts_with(p))
}

fn local_id<'a>(name: &str, dir: &str, ids: &[&'a str]) -> Option<&'a str> {
    MEMBERS
        .iter()
        .position(|m| m.name == name && m.dir == dir)
        .and_then(|i| ids.get(i).copied())
}

fn check_manifest_deps(p: &Value, m: &Member, root: &Path) -> Result<(), Box<dyn Error>> {
    let deps = a(p, "dependencies")?;
    ok(deps.len() == m.deps.len(), "member dep count mismatch")?;
    let mut seen = HashSet::new();
    for d in deps {
        let name = s(d, "name")?;
        let secp = m.name == "subcoin-crypto" && name == "secp256k1";
        let no_defaults = secp || (m.name == "subcoind" && name == "signal-hook");
        let exact_features = if secp {
            d.get("features") == Some(&serde_json::json!(["alloc"]))
        } else if name == "sha2" {
            d.get("features") == Some(&serde_json::json!(["asm"]))
        } else {
            a(d, "features")?.is_empty()
        };
        let base = NULLS.split(' ').all(|k| null(d, k))
            && d.get("optional") == Some(&Value::Bool(false))
            && exact_features;
        ok(base, "unexpected member dep attrs")?;
        let i = m
            .deps
            .iter()
            .position(|spec| spec.name() == name)
            .ok_or("unexpected member dependency")?;
        ok(seen.insert(i), "duplicate member dependency")?;
        match m.deps[i] {
            Dep::CratesIo(_, ver) => {
                let good = s(d, "source").ok() == Some(CRATES_IO)
                    && null(d, "path")
                    && d.get("uses_default_features") == Some(&Value::Bool(!no_defaults))
                    && s(d, "req")?.strip_prefix('=') == Some(ver);
                ok(good, "member registry dep mismatch")?;
            }
            Dep::Local(_, dir, def) => {
                let path = fs::canonicalize(s(d, "path")?)?;
                let good = null(d, "source")
                    && path == root.join(dir)
                    && d.get("uses_default_features") == Some(&Value::Bool(def))
                    && s(d, "req")? == "*";
                ok(good, "member path dep mismatch")?;
            }
        }
    }
    ok(seen.len() == m.deps.len(), "missing member dependency")?;
    Ok(())
}

fn check_resolved_deps(
    m: &Member,
    dids: &[Value],
    deps: &[Value],
    pkgs: &HashMap<&str, &Value>,
    member_ids: &[&str],
) -> Result<(), &'static str> {
    ok(
        dids.len() == m.deps.len() && deps.len() == m.deps.len(),
        "member resolved dep count",
    )?;
    let mut seen = HashSet::new();
    for d in deps {
        let (direct, pid) = (s(d, "name")?, s(d, "pkg")?);
        let target = pkgs.get(pid).ok_or("unknown dep")?;
        let (pkg_name, pkg_ver) = (s(target, "name")?, s(target, "version")?);
        let ks = a(d, "dep_kinds")?;
        let normal = !ks.is_empty() && ks.iter().all(|k| null(k, "kind") && null(k, "target"));
        ok(normal, "unexpected member dep kind")?;
        let i = m
            .deps
            .iter()
            .position(|spec| spec.name() == pkg_name)
            .ok_or("unexpected resolved member dep")?;
        ok(seen.insert(i), "duplicate resolved member dep")?;
        ok(
            direct == pkg_name.replace('-', "_"),
            "resolved direct name mismatch",
        )?;
        match m.deps[i] {
            Dep::CratesIo(_, ver) => {
                let good = s(target, "source").ok() == Some(CRATES_IO) && pkg_ver == ver;
                ok(good, "resolved registry dep mismatch")?;
            }
            Dep::Local(n, dir, _) => {
                let expected = local_id(n, dir, member_ids).ok_or("missing local dep")?;
                ok(pid == expected, "resolved local dep mismatch")?;
            }
        }
    }
    ok(seen.len() == m.deps.len(), "missing resolved member dep")?;
    Ok(())
}

#[cfg(test)]
mod graph_mutations;

pub fn check() -> Result<(), Box<dyn Error>> {
    let (root, meta) = metadata()?;
    validate(&root, &meta)
}

fn metadata() -> Result<(PathBuf, Value), Box<dyn Error>> {
    let root = fs::canonicalize(
        env::current_dir()?
            .ancestors()
            .find(|p| p.join("Cargo.toml").is_file() && p.join("tools").is_dir())
            .ok_or("workspace root not found")?,
    )?;
    let out = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .current_dir(&root)
        .args(META.split(' '))
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("cargo metadata failed {}", err.trim()).into());
    }
    Ok((root, serde_json::from_slice(&out.stdout)?))
}

fn validate(root: &Path, meta: &Value) -> Result<(), Box<dyn Error>> {
    let v1 = meta.get("version").and_then(Value::as_u64) == Some(1);
    let wr = fs::canonicalize(s(meta, "workspace_root")?)?;
    ok(v1 && wr == root, "workspace root mismatch")?;
    let raw = a(meta, "workspace_members")?;
    let members: HashSet<_> = raw.iter().filter_map(Value::as_str).collect();
    ok(
        raw.len() == MEMBERS.len() && members.len() == MEMBERS.len(),
        "bad member count",
    )?;
    let mut build_code = Vec::new();
    let mut pkgs = HashMap::new();
    let mut by_idx = [None; MEMBERS.len()];
    let mut by_id = HashMap::new();
    for p in a(meta, "packages")? {
        let (id, name) = (s(p, "id")?, s(p, "name")?);
        let version = s(p, "version")?;
        ok(pkgs.insert(id, p).is_none(), "duplicate package")?;
        match p.get("source") {
            Some(Value::Null) => {
                let real = fs::canonicalize(s(p, "manifest_path")?)?;
                let targets = a(p, "targets")?;
                let good_targets = !targets.is_empty()
                    && targets.iter().all(|t| {
                        a(t, "kind").is_ok_and(|ks| {
                            !ks.is_empty()
                                && ks.iter().all(|k| {
                                    k.as_str()
                                        .is_some_and(|k| k != "custom-build" && k != "proc-macro")
                                })
                        })
                    });
                let no_features = p
                    .get("features")
                    .and_then(Value::as_object)
                    .is_some_and(Map::is_empty);
                ok(
                    members.contains(id) && good_targets && no_features,
                    "unexpected local package",
                )?;
                let idx = MEMBERS
                    .iter()
                    .position(|m| m.name == name && root.join(m.dir).join("Cargo.toml") == real)
                    .ok_or("unexpected workspace member")?;
                ok(
                    by_idx[idx].replace(id).is_none(),
                    "duplicate workspace member",
                )?;
                by_id.insert(id, idx);
                let publish_disabled = p
                    .get("publish")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
                ok(publish_disabled, "member must set publish = false")?;
                let has_desc = p
                    .get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|d| !d.trim().is_empty());
                ok(has_desc, "member missing description")?;
                let m = &MEMBERS[idx];
                if m.dir.starts_with("crates/") || m.dir.starts_with("bins/") {
                    let readme = root.join(m.dir).join("README.md");
                    let has_readme = fs::read_to_string(&readme)
                        .ok()
                        .is_some_and(|s| !s.trim().is_empty());
                    ok(has_readme, "member missing README.md")?;
                }
                if m.no_std {
                    let lib = fs::read_to_string(root.join(m.dir).join("src/lib.rs"))?;
                    ok(has_active_no_std(&lib), "pure member missing #![no_std]")?;
                }
                check_manifest_deps(p, m, root)?;
            }
            Some(Value::String(src)) if src == CRATES_IO && !members.contains(id) => {
                ok(!forbidden(name), "forbidden package")?;
                let targets = a(p, "targets")?;
                ok(!targets.is_empty(), "no registry targets")?;
                for t in targets {
                    let [kind] = a(t, "kind")? else {
                        return Err("invalid registry target".into());
                    };
                    let k = kind.as_str().ok_or("invalid registry target")?;
                    match k {
                        "custom-build" | "proc-macro" => {
                            build_code.push(format!("{name}@{version} {k} {}", s(t, "name")?))
                        }
                        "lib" | "test" | "bin" | "example" | "bench" => {}
                        _ => return Err("unknown registry target".into()),
                    }
                }
            }
            _ => return Err("unexpected package source".into()),
        }
    }
    let mut member_ids = [""; MEMBERS.len()];
    for (slot, id) in member_ids.iter_mut().zip(by_idx) {
        *slot = id.ok_or("missing workspace member")?;
    }

    let nodes = a(meta.get("resolve").ok_or("no resolve")?, "nodes")?;
    ok(nodes.len() == pkgs.len(), "node count mismatch")?;
    let mut seen = HashSet::new();
    for node in nodes {
        let id = s(node, "id")?;
        ok(pkgs.contains_key(id) && seen.insert(id), "bad node")?;
        let (dids, deps) = (a(node, "dependencies")?, a(node, "deps")?);
        let set: HashSet<_> = dids.iter().filter_map(Value::as_str).collect();
        ok(set.len() == dids.len(), "duplicate dep edge")?;
        let member = by_id.get(id).map(|&i| &MEMBERS[i]);
        for &d in &set {
            let allowed_local = member.is_some_and(|m| {
                m.deps.iter().any(|spec| match *spec {
                    Dep::Local(n, dir, _) => local_id(n, dir, &member_ids) == Some(d),
                    Dep::CratesIo(_, _) => false,
                })
            });
            ok(
                pkgs.contains_key(d) && (!members.contains(d) || allowed_local),
                "bad edge",
            )?;
        }
        let mut seen_pids = HashSet::new();
        for d in deps {
            let (name, pid) = (s(d, "name")?, s(d, "pkg")?);
            ok(pkgs.contains_key(pid) && set.contains(pid), "bad edge")?;
            if member.is_none() {
                let kinds = a(d, "dep_kinds")?;
                ok(!kinds.is_empty(), "missing dependency kind")?;
                for kind in kinds {
                    match kind.get("kind") {
                        Some(Value::Null) => {}
                        Some(Value::String(k)) if k == "dev" => {}
                        Some(Value::String(k)) if k == "build" => {
                            let (src, dst) = (pkgs[id], pkgs[pid]);
                            build_code.push(format!(
                                "{}@{} build {}@{}",
                                s(src, "name")?,
                                s(src, "version")?,
                                s(dst, "name")?,
                                s(dst, "version")?
                            ));
                        }
                        _ => return Err("unknown dependency kind".into()),
                    }
                }
            }
            seen_pids.insert(pid);
            // Local edges must also match the exact resolved path, name and member allowlist.
            ok(
                !forbidden(name) || (member.is_some() && members.contains(pid)),
                "forbidden edge",
            )?;
        }
        ok(seen_pids.len() == set.len(), "missing dep entry")?;
        if let Some(m) = member {
            ok(
                a(node, "features")?.is_empty(),
                "unexpected member features",
            )?;
            check_resolved_deps(m, dids, deps, &pkgs, &member_ids)?;
        }
    }
    build_code.sort_unstable();
    ok(
        build_code
            .iter()
            .map(String::as_str)
            .eq(include_str!("boundaries/build-code.txt").lines()),
        "unapproved registry build code",
    )?;
    let lock = Sha256::digest(fs::read(root.join("Cargo.lock"))?);
    ok(
        format!("{lock:x}  Cargo.lock\n") == include_str!("boundaries/lock.sha256"),
        "unreviewed lockfile",
    )?;
    Ok(())
}
