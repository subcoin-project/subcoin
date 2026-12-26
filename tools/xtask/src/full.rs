use super::coverage::{ensure, ids, load_csv, read_regular};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::path::Path;

type Res<T> = Result<T, Box<dyn Error>>;

struct Task {
    rule: String,
    ev: String,
    obs: BTreeSet<String>,
    clauses: BTreeSet<String>,
    cases: BTreeSet<String>,
}

// The outer check verifies inventory integrity against the local pin.
pub fn check() -> Result<(), Box<dyn Error>> {
    structural().map(|_| ())
}

fn structural() -> Res<BTreeMap<String, Task>> {
    let tasks = check_projections()?;
    check_profile(&tasks)?;
    check_production(&tasks)?;
    check_branches(&tasks)?;
    println!("checked structural links for 48 projections, 441 clauses and their examples");
    Ok(tasks)
}

// Accept a list to verify the pinned corpus once per focused run.
pub(super) fn check_rules(rules: &[&str]) -> Res<()> {
    let tasks = structural()?;
    let mut pending = BTreeMap::new();
    ensure(!rules.is_empty(), "no rule requested")?;
    for &rule in rules {
        let id = format!("TASK-{rule}");
        let task = tasks.get(&id).ok_or("unknown rule")?;
        ensure(
            task.rule == rule && pending.insert(id, task.cases.clone()).is_none(),
            "invalid or repeated rule",
        )?;
    }
    let mut count = 0;
    let cols = [
        "task_id",
        "case",
        "network",
        "input_sha256",
        "output_sha256",
        "tag",
        "derivation",
    ];
    for [id, name, _, ih, oh, _, _] in
        load_csv("conformance/dispatch/projection-cases.csv", cols, true)?
    {
        let Some(cases) = pending.get_mut(&id) else {
            continue;
        };
        ensure(cases.remove(&name), "unexpected or repeated case")?;
        let base = format!("conformance/{id}/{name}");
        let input = read_regular(&format!("{base}/case.in"))?;
        let output = read_regular(&format!("{base}/case.out"))?;
        ensure(
            format!("{:x}", Sha256::digest(&input)) == ih
                && format!("{:x}", Sha256::digest(&output)) == oh,
            "fixture index digest mismatch",
        )?;
        let got = super::adapters::run(&tasks[&id].rule, &input)
            .map_err(|err| format!("{id}/{name}: {err}"))?;
        if got != output {
            return Err(format!(
                "native projection mismatch {id}/{name}, actual {got:02x?}, expected {output:02x?}"
            )
            .into());
        }
        count += 1;
    }
    ensure(
        count > 0 && pending.values().all(BTreeSet::is_empty),
        "missing projection cases",
    )?;
    println!(
        "native projections {} matched {count} exact outputs",
        rules.join(" ")
    );
    Ok(())
}

fn check_projections() -> Res<BTreeMap<String, Task>> {
    let cols = [
        "task_id",
        "version",
        "rule_id",
        "obligation",
        "evidence_id",
        "clauses",
        "cases",
        "contract_sha256",
    ];
    let mut tasks = BTreeMap::new();
    for [tid, ver, rid, ob, ev, cls, cases_s, sha] in
        load_csv("spec/formats/projections.csv", cols, true)?
    {
        let ok_rid = !rid.is_empty()
            && rid
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-');
        ensure(
            ver == "1" && ok_rid && tid == format!("TASK-{rid}") && ev == format!("EV-{rid}"),
            "invalid projection identity",
        )?;
        let obs = ids(&ob)?;
        ensure(!obs.is_empty(), "empty obligation set")?;
        let md = read_regular(&format!("spec/tasks/{tid}.md"))?;
        ensure(
            format!("{:x}", Sha256::digest(&md)) == sha,
            "contract digest mismatch",
        )?;
        let md_text = std::str::from_utf8(&md)?;
        let mut clauses = BTreeSet::new();
        for (i, c) in cls.split(' ').enumerate() {
            let want = format!("R-{rid}-{:02}", i + 1);
            ensure(
                c == want && has_token(md_text, c),
                "invalid or missing clause",
            )?;
            clauses.insert(want);
        }
        let want_cases: usize = cases_s.parse()?;
        ensure(
            !clauses.is_empty() && want_cases > 0,
            "empty clauses or cases",
        )?;
        let cases = check_cases(&tid, want_cases)?;
        let task = Task {
            rule: rid,
            ev,
            obs,
            clauses,
            cases,
        };
        ensure(
            tasks.insert(tid, task).is_none(),
            "duplicate projection task",
        )?;
    }
    ensure(
        tasks.len() == 48 && tasks.values().map(|t| t.clauses.len()).sum::<usize>() == 441,
        "projection inventory mismatch",
    )?;
    for entry in fs::read_dir("conformance")? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| "non-utf8 dir")?;
        if name.starts_with("TASK-") {
            ensure(tasks.contains_key(&name), "unexpected task conformance dir")?;
        }
    }
    Ok(tasks)
}

fn check_cases(tid: &str, want: usize) -> Res<BTreeSet<String>> {
    let dir = Path::new("conformance").join(tid);
    let ft = fs::symlink_metadata(&dir)?.file_type();
    ensure(
        !ft.is_symlink() && ft.is_dir(),
        "invalid task conformance dir",
    )?;
    let (mut dirs, mut ok, mut err) = (BTreeSet::new(), [false; 2], [false; 2]);
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let eft = fs::symlink_metadata(entry.path())?.file_type();
        ensure(!eft.is_symlink() && eft.is_dir(), "invalid case entry")?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "non-utf8 case dir")?;
        let ok_name = !name.is_empty() && name.is_ascii() && !name.contains(char::is_whitespace);
        ensure(
            ok_name && dirs.insert(name.clone()),
            "invalid or duplicate case dir",
        )?;
        let mut files = BTreeSet::new();
        for f in fs::read_dir(entry.path())? {
            let f = f?;
            let fft = fs::symlink_metadata(f.path())?.file_type();
            let fname = f.file_name().into_string().map_err(|_| "non-utf8 file")?;
            ensure(
                !fft.is_symlink() && fft.is_file() && files.insert(fname),
                "invalid case file",
            )?;
        }
        ensure(
            files
                .iter()
                .map(String::as_str)
                .eq(["case.in", "case.out", "fields.md"]),
            "case dir must contain only case.in, case.out, fields.md",
        )?;
        let base = format!("conformance/{tid}/{name}");
        let inp = read_regular(&format!("{base}/case.in"))?;
        let out = read_regular(&format!("{base}/case.out"))?;
        ensure(
            !read_regular(&format!("{base}/fields.md"))?.is_empty(),
            "empty fields.md",
        )?;
        let st = out.first().copied().ok_or("empty case.out")?;
        match inp.get(1).copied() {
            Some(n @ (0 | 1)) if st == 0 => ok[n as usize] = true,
            Some(n @ (0 | 1)) => err[n as usize] = true,
            _ => ensure(st != 0, "success without network 0/1")?,
        }
    }
    ensure(
        dirs.len() == want && ok == [true, true] && err == [true, true],
        "case count or network success/error coverage mismatch",
    )?;
    Ok(dirs)
}

fn check_profile(tasks: &BTreeMap<String, Task>) -> Res<()> {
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
    let (mut pairs, mut covered) = (BTreeSet::new(), BTreeSet::new());
    for [rid, tid, module, target, ev, trust, fixture, cmd] in
        load_csv("profiles/rust/projections.csv", cols, true)?
    {
        let t = tasks.get(&tid).ok_or("unknown profile task")?;
        let (proof, ob_s) = target.split_once(" / ").ok_or("malformed proof_target")?;
        let ok = rid == t.rule
            && valid_mod(&module)
            && !proof.is_empty()
            && proof.trim() == proof
            && !proof.contains('/')
            && ob_s.trim() == ob_s
            && ids(ob_s)? == t.obs
            && ev == format!("rust/{}", t.ev)
            && trust == format!("TR-{rid}")
            && fixture == format!("CASE-{rid}")
            && cmd == format!("xtask check-rule {rid}")
            && pairs.insert((tid.clone(), module));
        ensure(ok, "invalid or duplicate rust profile row")?;
        covered.insert(tid);
    }
    ensure(
        covered.len() == tasks.len() && pairs.len() == 65,
        "incomplete rust profile coverage",
    )
}

fn check_production(tasks: &BTreeMap<String, Task>) -> Res<()> {
    let cols = [
        "task_id",
        "dependencies",
        "success_effect",
        "failure_effect",
        "scope",
        "owner",
    ];
    let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for [tid, dep_s, _se, _fe, scope, _owner] in load_csv("spec/production.csv", cols, true)? {
        let excluded = matches!(
            tid.as_str(),
            "TASK-NET-152" | "TASK-NET-155" | "TASK-NET-324" | "TASK-POL-STD"
        );
        let ok_scope =
            tasks.contains_key(&tid) && scope == if excluded { "exclusion" } else { "required" };
        ensure(ok_scope, "invalid production scope or task")?;
        let list = if dep_s == "-" {
            Vec::new()
        } else {
            let toks: Vec<&str> = dep_s.split(' ').collect();
            let ok = !toks.is_empty()
                && toks
                    .iter()
                    .all(|t| !t.is_empty() && !t.contains(char::is_whitespace) && *t != "-")
                && toks.windows(2).all(|w| w[0] < w[1]);
            ensure(ok, "unsorted or malformed dependencies")?;
            toks.into_iter().map(str::to_owned).collect()
        };
        ensure(deps.insert(tid, list).is_none(), "duplicate production row")?;
    }
    ensure(
        tasks.keys().all(|k| deps.contains_key(k)),
        "missing task in production.csv",
    )?;
    let mut state = BTreeMap::new();
    for k in deps.keys() {
        visit(k, &deps, &mut state)?;
    }
    Ok(())
}

fn check_branches(tasks: &BTreeMap<String, Task>) -> Res<()> {
    let cols = ["clause", "task_id", "decision", "cases"];
    let mut seen = BTreeSet::new();
    let mut callers = BTreeMap::new();
    let mut sources: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for [id, tasks_s, source] in load_csv("spec/examples.csv", ["id", "tasks", "source"], true)? {
        let owners = ids(&tasks_s)?;
        ensure(
            !owners.is_empty()
                && owners.iter().all(|t| tasks.contains_key(t))
                && callers.insert(id.clone(), owners).is_none(),
            "unknown or duplicate caller example",
        )?;
        ensure(
            source.starts_with("conformance/dispatch/") || source.starts_with("fixtures/"),
            "invalid example source",
        )?;
        sources.entry(source).or_default().insert(id);
    }
    check_sources(sources)?;
    check_trace(tasks, &callers)?;
    for [clause, tid, _decision, case_s] in load_csv("spec/branches.csv", cols, true)? {
        let t = tasks.get(&tid).ok_or("unknown branch task")?;
        ensure(
            t.clauses.contains(&clause) && seen.insert(clause),
            "invalid or duplicate branch clause",
        )?;
        let refs = ids(&case_s)?;
        ensure(
            !refs.is_empty()
                && refs.iter().all(|c| {
                    t.cases.contains(c)
                        || c.strip_prefix('@')
                            .and_then(|id| callers.get(id))
                            .is_some_and(|owners| owners.contains(&tid))
                }),
            "invalid branch case",
        )?;
    }
    let total: usize = tasks.values().map(|t| t.clauses.len()).sum();
    ensure(seen.len() == total, "missing clause in branches.csv")
}

fn check_trace(
    tasks: &BTreeMap<String, Task>,
    callers: &BTreeMap<String, BTreeSet<String>>,
) -> Res<()> {
    let bytes = read_regular("conformance/dispatch/trace.tsv")?;
    let mut rows = csv::ReaderBuilder::new()
        .delimiter(b'\t')
        .quoting(false)
        .from_reader(bytes.as_slice());
    ensure(
        rows.headers()?.iter().eq([
            "clause",
            "reference",
            "tasks",
            "obligations",
            "examples",
            "open",
        ]),
        "invalid trace header",
    )?;
    let mut clauses = BTreeSet::new();
    for row in rows.records() {
        let row = row?;
        ensure(
            row.iter().all(|f| !f.trim().is_empty()) && clauses.insert(row[0].to_owned()),
            "empty or duplicate trace",
        )?;
        let mut required = BTreeSet::new();
        for task in ids(&row[2])? {
            required.extend(
                tasks
                    .get(&task)
                    .ok_or("unknown trace task")?
                    .obs
                    .iter()
                    .cloned(),
            );
        }
        ensure(required == ids(&row[3])?, "incorrect trace obligations")?;
        for key in ids(&row[4])? {
            if key.starts_with("fixtures/") {
                ensure(!read_regular(&key)?.is_empty(), "empty trace fixture")?;
            } else if let Some((task, case)) = key.split_once('/') {
                ensure(
                    tasks.get(task).is_some_and(|t| t.cases.contains(case)),
                    "unknown trace case",
                )?;
            } else {
                ensure(callers.contains_key(&key), "unknown trace example")?;
            }
        }
    }
    ensure(clauses.len() == 129, "incomplete trace")
}

fn check_sources(sources: BTreeMap<String, BTreeSet<String>>) -> Res<()> {
    const BIN_ALIASES: [(&str, &str); 4] = [
        ("fixtures/regtest/fork-102/a-101.bin", "CASE-A101"),
        ("fixtures/regtest/fork-102/b-101.bin", "CASE-B101"),
        ("fixtures/regtest/fork-102/b-102.bin", "CASE-B102"),
        ("fixtures/regtest/order/ordered-101.bin", "CASE-ORDER"),
    ];
    for (src, expected) in sources {
        match Path::new(&src).extension().and_then(|e| e.to_str()) {
            Some("bin") => {
                let alias = BIN_ALIASES
                    .iter()
                    .find_map(|&(p, id)| (p == src.as_str()).then_some(id));
                let ok = matches!(alias, Some(id) if expected.len() == 1 && expected.contains(id));
                ensure(ok, "invalid binary example alias")?;
                ensure(!read_regular(&src)?.is_empty(), "empty binary example")?;
            }
            ext @ (Some("tsv") | Some("csv")) => {
                let bytes = read_regular(&src)?;
                let tsv = ext == Some("tsv");
                let mut rows = csv::ReaderBuilder::new()
                    .delimiter(if tsv { b'\t' } else { b',' })
                    .quoting(!tsv)
                    .from_reader(bytes.as_slice());
                ensure(
                    rows.headers()?.get(0) == Some("id"),
                    "missing example id header",
                )?;
                let mut seen = BTreeSet::new();
                for row in rows.records() {
                    let row = row?;
                    let id = row.get(0).ok_or("missing example id")?;
                    ensure(
                        !id.trim().is_empty() && seen.insert(id.to_owned()),
                        "empty or duplicate example id",
                    )?;
                }
                ensure(expected.is_subset(&seen), "missing example id")?;
            }
            _ => ensure(false, "unsupported example source")?,
        }
    }
    Ok(())
}

fn visit<'a>(
    node: &'a str,
    deps: &'a BTreeMap<String, Vec<String>>,
    state: &mut BTreeMap<&'a str, u8>,
) -> Res<()> {
    if let Some(s) = state.get(node).copied() {
        return ensure(s == 2, "dependency cycle in production.csv");
    }
    let list = deps
        .get(node)
        .ok_or("dangling dependency in production.csv")?;
    state.insert(node, 1);
    for next in list {
        visit(next, deps, state)?;
    }
    state.insert(node, 2);
    Ok(())
}

fn has_token(text: &str, tok: &str) -> bool {
    let b = text.as_bytes();
    let id = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
    text.match_indices(tok).any(|(i, _)| {
        (i == 0 || !id(b[i - 1])) && (i + tok.len() == b.len() || !id(b[i + tok.len()]))
    })
}

fn valid_mod(m: &str) -> bool {
    let ident = |s: &str| {
        let mut b = s.bytes();
        b.next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == b'_')
            && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    };
    let p: Vec<&str> = m.split('/').collect();
    p.len() >= 4
        && p[0] == "crates"
        && matches!(
            p[1],
            "consensus" | "chainstate" | "storage" | "p2p" | "rpc" | "node"
        )
        && p[2] == "src"
        && p[3..p.len() - 1].iter().all(|s| ident(s))
        && p[p.len() - 1].strip_suffix(".rs").is_some_and(ident)
}
