use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::{Component, Path};

type Res<T> = Result<T, Box<dyn Error>>;

const OBS: &str = "H1 T1 U1 X1";
const DEPS: &str = "COIN-VIEW TX-BASE TX-MAT";
const RULES: &str = "COIN-VIEW TX-BASE TX-MAT U1-FRAME";
const TASKS: &str = "TASK-COIN-VIEW TASK-TX-BASE TASK-TX-MAT UTXO-001";
const BINDS: &str = "crates/consensus/src/codec.rs crates/consensus/src/coins.rs \
    crates/consensus/src/lib.rs crates/consensus/src/output.rs crates/consensus/src/tx.rs \
    crates/consensus/src/types.rs tools/conformance-runner/src/main.rs \
    verification/verus/ledger.rs";
const ERRORS: &str = "CLASS-ABSENT CLASS-DEFER CLASS-REJECT CLASS-STALE CLASS-UNAVAILABLE \
    CLASS-UNSUPPORTED ERR-IO-FAIL ERR-RUNNER-DISPATCH ERR-U1-01 ERR-U1-02 ERR-U1-03 ERR-U1-04 \
    ERR-U1-05 ERR-U1-06 ERR-U1-07 OK";

pub fn check() -> Result<(), Box<dyn Error>> {
    let rules = check_spec()?;
    check_errors(&rules)?;
    check_bindings()?;
    check_conformance()
}

fn check_spec() -> Res<BTreeSet<String>> {
    let tcols = [
        "task_id",
        "status",
        "rule_ids",
        "dependency_rules",
        "obligations",
    ];
    let mut tasks = BTreeMap::new();
    for [id, st, ru, dep, ob] in load_csv("spec/tasks.csv", tcols, false)? {
        ensure(
            tasks.insert(id, (st, ids(&ru)?, dep, ids(&ob)?)).is_none(),
            "duplicate task",
        )?;
    }
    ensure(eq_set(tasks.keys(), TASKS), "tasks.csv ID mismatch")?;
    for (tid, rid, active) in [
        ("UTXO-001", "U1-FRAME", true),
        ("TASK-TX-BASE", "TX-BASE", false),
        ("TASK-TX-MAT", "TX-MAT", false),
        ("TASK-COIN-VIEW", "COIN-VIEW", false),
    ] {
        let Some((st, ru, dep, ob)) = tasks.get(tid) else {
            return Err(format!("missing task {tid}").into());
        };
        let head = dep.split_once('(').map_or(dep.as_str(), |(h, _)| h);
        let ok = eq_set(ru.iter(), rid)
            && if active {
                !st.starts_with("pending")
                    && eq_set(ob.iter(), OBS)
                    && dep.contains("partial")
                    && eq_set(ids(head)?.iter(), DEPS)
            } else {
                st.starts_with("pending") && dep == "none"
            };
        ensure(ok, "invalid task contract")?;
    }
    let rcols = ["rule_id", "task_id", "obligation", "gap"];
    let mut rules = BTreeMap::new();
    for [id, tid, ob, gap] in load_csv("spec/rules.csv", rcols, false)? {
        let ob = ids(&ob)?;
        let ok = gap.contains("partial")
            && tasks
                .get(&tid)
                .is_some_and(|(_, tr, _, to)| tr.contains(&id) && ob == *to)
            && rules.insert(id, ob).is_none();
        ensure(ok, "invalid or duplicate rule")?;
    }
    ensure(eq_set(rules.keys(), RULES), "rules.csv ID mismatch")?;
    let ocols = ["obligation_id", "rule_ids", "task_id"];
    let mut obs = BTreeMap::new();
    for [id, ru, tid] in load_csv("spec/obligations.csv", ocols, false)? {
        let ru = ids(&ru)?;
        let ok = tid == "UTXO-001"
            && ru
                .iter()
                .all(|r| rules.get(r).is_some_and(|ro| ro.contains(&id)))
            && obs.insert(id, ru).is_none();
        ensure(ok, "invalid or duplicate obligation")?;
    }
    let rev = rules.iter().all(|(r, ro)| {
        ro.iter()
            .all(|o| obs.get(o).is_some_and(|rs| rs.contains(r)))
    });
    ensure(eq_set(obs.keys(), OBS) && rev, "obligations join mismatch")?;
    Ok(rules.into_keys().collect())
}

fn check_errors(rule_ids: &BTreeSet<String>) -> Res<()> {
    let cols = [
        "error_id",
        "record_type",
        "code",
        "semantic_class",
        "precedence",
        "scope",
        "owner",
        "condition",
        "canonical_output",
        "trace",
    ];
    let (mut seen, mut wire) = (BTreeSet::new(), BTreeSet::new());
    for [id, ty, co, cls, pr, _, _, _, ef, tr] in load_csv("spec/errors.csv", cols, false)? {
        let bad_tr = {
            let want = match id.as_str() {
                "ERR-U1-02" | "ERR-U1-03" => Some("TX-BASE"),
                "ERR-U1-04" | "ERR-U1-06" | "ERR-U1-07" => Some("COIN-VIEW"),
                "ERR-U1-05" => Some("TX-MAT"),
                _ => None,
            };
            let (mut seen, mut rules, mut bad) = (BTreeSet::new(), Vec::new(), false);
            for p in tr.split(" / ") {
                bad |= p.is_empty()
                    || p.trim() != p
                    || p.starts_with('/')
                    || p.ends_with('/')
                    || p.contains(" /")
                    || p.contains("/ ")
                    || !seen.insert(p);
                if let Some(r) = p.strip_prefix("spec/rules.csv#") {
                    rules.push(r);
                } else if p.contains("spec/rules.csv#") {
                    bad = true;
                }
            }
            bad || match want {
                Some(w) => rules != [w] || !rule_ids.contains(w),
                None => !rules.is_empty(),
            }
        };
        ensure(
            seen.insert(id.clone()) && !bad_tr,
            "duplicate or unjoined error",
        )?;
        let ok = match (ty.as_str(), id.as_str()) {
            ("wire_status", "OK") => {
                co == "0"
                    && wire.insert(0)
                    && cls == "accept"
                    && pr == "8"
                    && has(&ef, &["status 0", "fee"])
            }
            ("wire_status", "ERR-U1-01") => {
                co == "1"
                    && wire.insert(1)
                    && cls == "reject"
                    && pr == "1"
                    && has(&ef, &["status 1", "64 zero", "no decoded state"])
            }
            ("wire_status", _) => co.parse::<u8>().is_ok_and(|c| {
                (2..=7).contains(&c)
                    && wire.insert(c)
                    && id == format!("ERR-U1-0{c}")
                    && cls == "reject"
                    && pr == c.to_string()
                    && has(
                        &ef,
                        &[
                            &format!("status {c}"),
                            "original parent view",
                            "28 zero undo",
                            "zero fee",
                        ],
                    )
            }),
            ("runner_failure", "ERR-IO-FAIL") => {
                cls == "unavailable" && has(&ef, &["discard", "nonzero exit"])
            }
            ("runner_failure", "ERR-RUNNER-DISPATCH") => {
                cls == "unsupported" && ef.contains("before dispatch")
            }
            ("error_class", "CLASS-REJECT") => cls == "reject" && ef.contains("65-byte"),
            ("error_class", "CLASS-UNAVAILABLE") => {
                cls == "unavailable" && ef.contains("nonzero exit")
            }
            ("error_class", "CLASS-UNSUPPORTED") => {
                cls == "unsupported" && ef.contains("before dispatch")
            }
            ("error_class", s) => s.starts_with("CLASS-"),
            _ => false,
        };
        ensure(ok, "invalid error effect")?;
    }
    ensure(
        eq_set(seen.iter(), ERRORS) && wire.len() == 8,
        "errors.csv mismatch",
    )
}

fn check_bindings() -> Res<()> {
    let mut trusted = BTreeSet::new();
    for [id] in load_csv("verification/trusted.csv", ["id"], false)? {
        ensure(trusted.insert(id), "duplicate trusted id")?;
    }
    let cols = [
        "rule_id",
        "task_id",
        "module",
        "proof_target",
        "evidence",
        "trust_contract",
        "fixture_id",
        "replay_command",
    ];
    let mut paths = BTreeSet::new();
    for [rule, task, module, target, evidence, trust, fixture, cmd] in
        load_csv("profiles/rust/rust-bindings.csv", cols, true)?
    {
        let want_trust = if module == "tools/conformance-runner/src/main.rs" {
            "TR-IO"
        } else {
            "TR-U1-FRAME"
        };
        let ok = rule == "U1-FRAME"
            && task == "UTXO-001"
            && target.strip_prefix("FrameDecision / ") == Some(OBS)
            && evidence == "rust/EV-U1-FRAME"
            && trust == want_trust
            && trusted.contains(&trust)
            && fixture == "UTXO-001/U01-U12 E01-E38"
            && cmd == "xtask check-rule U1-FRAME"
            && BINDS.split_ascii_whitespace().any(|path| path == module)
            && paths.insert(module.clone());
        ensure(ok, "invalid rust-bindings row")?;
        read_regular(&module)?;
    }
    ensure(eq_set(paths.iter(), BINDS), "rust-bindings path mismatch")
}

fn check_conformance() -> Res<()> {
    let cids: BTreeSet<String> = (1..=12)
        .map(|i| format!("U{i:02}"))
        .chain((1..=38).map(|i| format!("E{i:02}")))
        .collect();
    let mut expected = BTreeSet::from(["cases.csv".to_owned()]);
    for id in &cids {
        for f in ["case.in", "case.out", "fields.md"] {
            expected.insert(format!("UTXO-001/{id}/{f}"));
        }
    }
    let mut disk = BTreeSet::new();
    walk_dir(Path::new("conformance"), "", &mut disk)?;
    ensure(
        disk.remove("manifest")
            && disk.remove("projections.sha256")
            && expected.iter().all(|rel| disk.remove(rel)),
        "conformance inventory mismatch",
    )?;
    check_manifest(
        "conformance/",
        &expected,
        &read_regular("conformance/manifest")?,
    )?;
    // The original suite stays independently pinned by the UTXO runner.
    const PROJ_MANIFEST_SHA: &str =
        "7700e74f70e2a5d18421c74de8cb7d0d30146d2c21a3f2341b5324ca68150fec";
    let projections = read_regular("conformance/projections.sha256")?;
    ensure(
        format!("{:x}", Sha256::digest(&projections)) == PROJ_MANIFEST_SHA,
        "projections manifest digest mismatch",
    )?;
    check_manifest("conformance/", &disk, &projections)?;
    let mut contracts = BTreeSet::from([
        "verification/correspondence.csv".to_owned(),
        "verification/trusted.csv".to_owned(),
    ]);
    for prefix in ["spec", "profiles/rust", "fixtures"] {
        walk_dir(Path::new(prefix), prefix, &mut contracts)?;
    }
    check_manifest(
        "",
        &contracts,
        &read_regular("conformance/dispatch/contracts.sha256")?,
    )?;
    let cols = ["id", "task_id", "description", "status", "core", "trace"];
    let mut seen = BTreeSet::new();
    for [id, tid, _, st, _, _] in load_csv("conformance/cases.csv", cols, true)? {
        let status: u8 = st.parse()?;
        let ok = tid == "UTXO-001" && status <= 7 && cids.contains(&id) && seen.insert(id.clone());
        ensure(ok, "invalid or duplicate case")?;
        check_case_io(&id, status)?;
    }
    ensure(seen == cids, "cases.csv ID mismatch")
}

fn check_manifest(prefix: &str, expected: &BTreeSet<String>, got: &[u8]) -> Res<()> {
    let mut want = String::new();
    for rel in expected {
        let bytes = read_regular(&format!("{prefix}{rel}"))?;
        want.push_str(&format!("{:x}  {rel}\n", Sha256::digest(&bytes)));
    }
    ensure(got == want.as_bytes(), "manifest mismatch")
}

fn check_case_io(id: &str, status: u8) -> Res<()> {
    let inp = read_regular(&format!("conformance/UTXO-001/{id}/case.in"))?;
    let out = read_regular(&format!("conformance/UTXO-001/{id}/case.out"))?;
    ensure(out.first() == Some(&status), "case.out status mismatch")?;
    check_result(id, &inp, &out)
}

pub(super) fn check_result(id: &str, inp: &[u8], out: &[u8]) -> Res<()> {
    let Ok(out): Result<&[u8; 65], _> = out.try_into() else {
        return Err(format!("{id} output must be 65 bytes").into());
    };
    let status = out[0];
    ensure(status <= 7, "unknown status")?;
    if status == 1 {
        return ensure(is_zero(&out[1..]), "status 1 tail nonzero");
    }
    let Ok(inp): Result<&[u8; 44], _> = inp.try_into() else {
        return Err(format!("{id} case.in != 44 bytes").into());
    };
    let p = &inp[5..33];
    if status == 0 {
        let (p0, p1) = p.split_at(14);
        let (r0, r1) = out[1..29].split_at(14);
        let (u0, u1) = out[29..57].split_at(14);
        let ok = !is_zero(&out[29..57]) && slot_ok(p0, r0, u0) && slot_ok(p1, r1, u1);
        ensure(ok, "status 0 parent reconstruction failed")
    } else {
        let ok = &out[1..29] == p && is_zero(&out[29..57]) && is_zero(&out[57..65]);
        ensure(ok, "reject must preserve parent with zero undo and fee")
    }
}

fn slot_ok(p: &[u8], r: &[u8], u: &[u8]) -> bool {
    match (!is_zero(r), !is_zero(u)) {
        (true, true) => false,
        (true, false) => r == p,
        (false, true) => u == p,
        (false, false) => is_zero(p),
    }
}

fn is_zero(b: &[u8]) -> bool {
    b.iter().all(|&x| x == 0)
}

fn has(s: &str, needles: &[&str]) -> bool {
    needles.iter().all(|n| s.contains(n))
}

pub(super) fn ensure(ok: bool, msg: &str) -> Res<()> {
    if ok { Ok(()) } else { Err(msg.into()) }
}

fn eq_set<'a>(got: impl Iterator<Item = &'a String>, want: &str) -> bool {
    got.map(String::as_str).eq(want.split_whitespace())
}

pub(super) fn ids(s: &str) -> Res<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for tok in s.split_whitespace() {
        ensure(out.insert(tok.to_owned()), "duplicate token")?;
    }
    Ok(out)
}

fn check_rel(rel: &str) -> Res<()> {
    let ok = !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.ends_with('/')
        && !rel.contains('\\')
        && !rel.contains("//")
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
    ensure(ok, "invalid or traversal path")
}

pub(super) fn read_regular(rel: &str) -> Res<Vec<u8>> {
    read_under(Path::new(""), rel)
}

pub(super) fn read_under(root: &Path, rel: &str) -> Res<Vec<u8>> {
    check_rel(rel)?;
    let mut cur = root.to_owned();
    let mut parts = Path::new(rel).components().peekable();
    while let Some(part) = parts.next() {
        cur.push(part);
        let ft = fs::symlink_metadata(&cur)?.file_type();
        let ok = !ft.is_symlink()
            && if parts.peek().is_some() {
                ft.is_dir()
            } else {
                ft.is_file()
            };
        ensure(ok, "symlink or non-regular file rejected")?;
    }
    use std::io::Read;
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut buf = Vec::new();
    fs::File::open(cur)?.take(LIMIT + 1).read_to_end(&mut buf)?;
    ensure(buf.len() as u64 <= LIMIT, "coverage file exceeds 8 MiB")?;
    Ok(buf)
}

fn walk_dir(dir: &Path, prefix: &str, out: &mut BTreeSet<String>) -> Res<()> {
    let ft = fs::symlink_metadata(dir)?.file_type();
    ensure(!ft.is_symlink() && ft.is_dir(), "invalid coverage dir")?;
    let mut count = 0usize;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        count += 1;
        let path = entry.path();
        let eft = fs::symlink_metadata(&path)?.file_type();
        ensure(!eft.is_symlink(), "symlink rejected in coverage")?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "non-utf8 filename")?;
        ensure(
            name.is_ascii() && !name.contains(char::is_whitespace),
            "invalid fixture name",
        )?;
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if eft.is_dir() {
            walk_dir(&path, &rel, out)?;
        } else {
            ensure(eft.is_file() && out.insert(rel), "invalid coverage entry")?;
        }
    }
    ensure(count > 0, "empty coverage directory")
}

pub(super) fn load_csv<const N: usize>(
    path: &str,
    cols: [&str; N],
    exact: bool,
) -> Res<Vec<[String; N]>> {
    let bytes = read_regular(path)?;
    let mut rdr = csv::ReaderBuilder::new().from_reader(bytes.as_slice());
    let hdr: Vec<String> = rdr.headers()?.iter().map(str::to_owned).collect();
    if exact {
        ensure(
            hdr.len() == N && hdr.iter().zip(cols).all(|(h, w)| h == w),
            "csv schema mismatch",
        )?;
    }
    let mut seen = BTreeSet::new();
    ensure(
        hdr.iter().all(|h| seen.insert(h.as_str())),
        "duplicate csv header",
    )?;
    let mut idx = [0usize; N];
    for (slot, want) in idx.iter_mut().zip(cols) {
        *slot = hdr
            .iter()
            .position(|h| h == want)
            .ok_or_else(|| format!("{path} missing {want}"))?;
    }
    let mut out = Vec::new();
    for rec in rdr.records() {
        let rec = rec?;
        let mut row: [String; N] = std::array::from_fn(|_| String::new());
        for (dst, i) in row.iter_mut().zip(idx) {
            let v = rec
                .get(i)
                .filter(|s| !s.trim().is_empty())
                .ok_or("empty csv cell")?;
            *dst = v.to_owned();
        }
        out.push(row);
    }
    Ok(out)
}
