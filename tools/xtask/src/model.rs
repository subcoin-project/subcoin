mod project;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, error::Error, ffi::OsStr, thread};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type RunStats = (u64, u64, u64, u64, Vec<String>);

const PINS: &str = include_str!("../../../verification/pins.toml");
const MAX_LOG: u64 = 16 * 1024 * 1024;
const VIOL_EXIT: i32 = 12;
const CLEAN_FAULT: &str = r#"CONSTANT Fault = "clean""#;
const TRACE_HDR: &str = "Error: The behavior up to this point is:";
const MUTANTS: &str =
    "partial stale duplicate context twice historical restarted sharedQuery sharedValidation";
const WITNESSES: &str = "NoC NoRecoveryRead NoLateRead NoQueryFirst NoValidationFirst \
NoLostAck NoCancel NoPressure NoStale NoDelta NoRebuild NoShorter NoTie NoContextReject NoDuplicateReject NoDrain NoDelayed NoOldRecovery NoNewRecovery NoHistorical NoRestarted";

pub fn check(native_only: bool) -> Result<()> {
    let root = fs::canonicalize(super::verify::repo_root()?)?;
    let (java, tlc) = (
        pinned_env("SUBCOIN_JAVA", "jdk")?,
        pinned_env("SUBCOIN_TLC", "tlc")?,
    );
    let raw = PathBuf::from(env::var_os("SUBCOIN_MODEL_OUT").ok_or("SUBCOIN_MODEL_OUT unset")?);
    let par = raw
        .parent()
        .filter(|_| raw.is_absolute())
        .ok_or("bad SUBCOIN_MODEL_OUT")?;
    let out = fs::canonicalize(par)?.join(raw.file_name().ok_or("bad SUBCOIN_MODEL_OUT")?);
    (!out.starts_with(&root))
        .then_some(())
        .ok_or("SUBCOIN_MODEL_OUT inside repo")?;
    fs::create_dir(&out)?;
    let (tla, ctx) = (root.join("verification/tla"), (&*java, &*tlc, &*out));
    for m in ["Node.tla", "Ledger.tla", "Storage.tla", "Invariants.tla"] {
        fs::copy(tla.join(m), out.join(m))?;
    }
    native(ctx, &root)?;
    if native_only {
        return Ok(());
    }
    for name in ["fork", "crash", "progress"] {
        run_case(
            ctx,
            name,
            &fs::read_to_string(tla.join(format!("{name}.cfg")))?,
            None,
        )?;
    }
    let tpl = fs::read_to_string(tla.join("mutants.cfg"))?;
    let ok = tpl.lines().filter(|l| l.trim() == CLEAN_FAULT).count() == 1
        && tpl.matches(CLEAN_FAULT).count() == 1
        && tpl
            .lines()
            .filter(|l| l.trim() == "INVARIANT Safety")
            .count()
            == 1;
    ok.then_some(())
        .ok_or("mutants.cfg needs one clean Fault and INVARIANT Safety")?;
    run_case(ctx, "mutants", &tpl, None)?;
    for f in MUTANTS.split(' ') {
        let cfg = tpl.replace(CLEAN_FAULT, &format!(r#"CONSTANT Fault = "{f}""#));
        run_case(ctx, &format!("mutant-{f}"), &cfg, Some("Safety"))?;
    }
    for inv in WITNESSES.split(' ') {
        let cfg = format!("{}\nINVARIANT {inv}\n", tpl.trim_end_matches('\n'));
        run_case(ctx, &format!("witness-{inv}"), &cfg, Some(inv))?;
    }
    Ok(())
}

fn pinned_env(var: &str, section: &str) -> Result<PathBuf> {
    let (mut cur, mut want) = ("", None);
    for l in PINS.lines().map(str::trim) {
        if let Some(s) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            cur = s.trim();
        } else if cur == section
            && let Some((k, v)) = l.split_once('=')
            && k.trim() == "sha256"
        {
            let h = v
                .trim()
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .ok_or("bad pin")?;
            let hex = h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            (hex && want.replace(h).is_none())
                .then_some(())
                .ok_or("bad/dup sha256 pin")?;
        }
    }
    let want = want.ok_or_else(|| format!("missing [{section}] sha256"))?;
    let raw = env::var_os(var)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("{var} unset"))?;
    let path = fs::canonicalize(raw)?;
    let (mut f, mut h) = (File::open(&path)?, Sha256::new());
    f.metadata()?
        .is_file()
        .then_some(())
        .ok_or_else(|| format!("{var} is not a file"))?;
    io::copy(&mut f, &mut h)?;
    let got = format!("{:x}", h.finalize());
    (got == want)
        .then_some(path)
        .ok_or_else(|| format!("{var} sha256 mismatch: {got}").into())
}

fn run_case(ctx: (&Path, &Path, &Path), name: &str, cfg: &str, viol: Option<&str>) -> Result<()> {
    let (java, tlc, out) = ctx;
    let mk = |p: &Path| OpenOptions::new().write(true).create_new(true).open(p);
    let p = |e| out.join(format!("{name}.{e}"));
    let (cp, op, ep, meta) = (
        p("cfg"),
        p("stdout"),
        p("stderr"),
        out.join(format!("meta-{name}")),
    );
    mk(&cp)?.write_all(cfg.as_bytes())?;
    let mut cmd = Command::new(java);
    for k in [
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "CLASSPATH",
    ] {
        cmd.env_remove(k);
    }
    let mut child = cmd
        .current_dir(out)
        .args([
            "-XX:ActiveProcessorCount=2",
            "-Xmx2g",
            "-XX:+UseParallelGC",
            "-cp",
        ])
        .arg(tlc)
        .args([
            "tlc2.TLC",
            "-workers",
            "2",
            "-fp",
            "0",
            "-coverage",
            "1",
            "-noGenerateSpecTE",
        ])
        .args([
            OsStr::new("-metadir"),
            OsStr::new(&meta),
            OsStr::new("-config"),
            OsStr::new(&cp),
        ])
        .arg(if name.starts_with("native-") {
            "Observation.tla"
        } else {
            "Node.tla"
        })
        .stdin(Stdio::null())
        .stdout(Stdio::from(mk(&op)?))
        .stderr(Stdio::from(mk(&ep)?))
        .spawn()?;
    let (start, to, poll) = (
        Instant::now(),
        Duration::from_secs(180),
        Duration::from_millis(50),
    );
    let status = loop {
        let big = [&op, &ep]
            .iter()
            .any(|f| fs::metadata(f).map_or(true, |m| m.len() > MAX_LOG));
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if !big && start.elapsed() < to => thread::sleep(poll),
            r => {
                let _ = child.kill();
                child.wait()?;
                r?;
                return Err(format!("{name}: {}", if big { "log>16M" } else { "timeout" }).into());
            }
        }
    };
    let read = |path: &Path| -> Result<String> {
        let mut b = Vec::new();
        File::open(path)?.take(MAX_LOG + 1).read_to_end(&mut b)?;
        Ok(String::from_utf8(
            (b.len() as u64 <= MAX_LOG)
                .then_some(b)
                .ok_or("log > 16 MiB")?,
        )?)
    };
    let stdout = read(&op)?;
    if name == "progress" && !stdout.contains("Finished checking temporal properties") {
        return Err("progress was not checked".into());
    }
    let res = classify(status.code(), &stdout, &read(&ep)?, viol);
    let (g, d, l, dep, cov) = res.map_err(|e| format!("{name}: {e}"))?;
    println!(
        "{name}: {} generated={g} distinct={d} left={l} depth={dep}",
        viol.unwrap_or("PASS")
    );
    cov.iter().for_each(|c| println!("  {c}"));
    Ok(())
}

fn classify(exit: Option<i32>, out: &str, err: &str, viol: Option<&str>) -> Result<RunStats> {
    err.is_empty().then_some(()).ok_or("nonempty stderr")?;
    (exit == Some(viol.map_or(0, |_| VIOL_EXIT)))
        .then_some(())
        .ok_or("unexpected exit")?;
    let lines: Vec<&str> = out.lines().collect();
    let (mut init, mut open, mut cov, mut stats, mut dep) = (None, None, None, None, None::<u64>);
    let (mut done, mut fin, mut bc, mut errs) = (false, false, false, Vec::new());
    let pfx = "The depth of the complete state graph search is ";
    for (i, &s) in lines.iter().enumerate() {
        match s {
            "End of statistics." => cov = Some((open.take().ok_or("orphan cov end")?, i)),
            "Model checking completed. No error has been found." => done = true,
            _ if s.starts_with("Finished computing initial states:") => _ = init.get_or_insert(i),
            _ if s.trim_start().starts_with("Error:") => errs.push((i, s)),
            _ if s.starts_with("The coverage statistics at ") => bc |= open.replace(i).is_some(),
            _ if s.starts_with("Finished in ") => fin = true,
            _ => {
                stats = parse_stats(s).or(stats);
                dep = s
                    .strip_prefix(pfx)
                    .and_then(|d| d.strip_suffix('.')?.parse().ok())
                    .or(dep);
            }
        }
    }
    let init = init.ok_or("no init")?;
    let (cs, ce) = cov
        .filter(|_| open.is_none() && !bc)
        .ok_or("bad coverage")?;
    let ((g, d, l), dep) = (stats.ok_or("no stats")?, dep.ok_or("no depth")?);
    (g > 0 && d > 0 && dep > 0 && fin)
        .then_some(())
        .ok_or("zero counts/depth or no Finished")?;
    if let Some(inv) = viol {
        let e0 = format!("Error: Invariant {inv} is violated.");
        let ok = !done
            && matches!(errs.as_slice(), [(i0, s0), (i1, s1)]
                if *i0 > init && *i1 > *i0 && *i1 < cs && *s0 == e0.as_str() && *s1 == TRACE_HDR);
        ok.then_some(()).ok_or("violation error mismatch")?;
        let tr = &lines[errs[1].0 + 1..cs];
        let hdr = |s: &str, p| {
            s.strip_prefix(p)
                .is_some_and(|r| r.len() > 1 && r.ends_with('>'))
        };
        let s1 = tr
            .iter()
            .position(|&s| hdr(s, "State 1: <"))
            .ok_or("no State 1")?;
        let has_s2 = dep >= 2 && tr[s1 + 1..].iter().any(|&s| hdr(s, "State 2: <"));
        has_s2.then_some(()).ok_or("no State 2+ trace")?;
    } else if !errs.is_empty() || !done || l != 0 {
        return Err("clean run failed".into());
    }
    let c: Vec<String> = lines[cs + 1..ce]
        .iter()
        .filter(|s| s.starts_with('<'))
        .map(|&s| s.into())
        .collect();
    if !c
        .iter()
        .any(|line| line.starts_with("<Init line ") || line.starts_with("<TraceInit line "))
    {
        return Err("missing action coverage".into());
    }
    Ok((g, d, l, dep, c))
}

fn parse_stats(s: &str) -> Option<(u64, u64, u64)> {
    let (g, r) = s.split_once(" states generated, ")?;
    let (d, r) = r.split_once(" distinct states found, ")?;
    Some((
        g.parse().ok()?,
        d.parse().ok()?,
        r.strip_suffix(" states left on queue.")?.parse().ok()?,
    ))
}

fn native(ctx: (&Path, &Path, &Path), root: &Path) -> Result<()> {
    let out = ctx.2;
    let path = env::var_os("SUBCOIN_FORK_TRACE").ok_or("SUBCOIN_FORK_TRACE unset")?;
    let mut trace = String::new();
    File::open(path)?
        .take(2_000_001)
        .read_to_string(&mut trace)?;
    if trace.len() > 2_000_000 {
        return Err("fork trace too large".into());
    }
    let manifest = fs::read_to_string(root.join("fixtures/regtest/plain/manifest.tsv"))?;
    let labels = project::project(&trace, &manifest)?;
    // Bind every byte, including private operation commitments, after independent structural checks.
    let digest = format!("{:x}", Sha256::digest(trace.as_bytes()));
    if digest != "45db703f8c9bec4c3f632e5dbf775855b9cc8b0946d0fb539647b0429688c090" {
        return Err("fork trace changed".into());
    }
    let mut rows: Vec<_> = trace.lines().collect();
    let i = rows
        .iter()
        .position(|r| r.contains("\t104\tdurable\t"))
        .ok_or("missing C commit")?;
    rows.swap(i, i + 1);
    let reorder = rows.join("\n") + "\n";
    rows.remove(i + 1);
    let missing = rows.join("\n") + "\n";
    for (kind, bad) in [
        ("extra-read", trace.replacen("308.1.2", "308.1.7", 1)),
        ("drop", missing),
        ("reorder", reorder),
        ("unknown", trace.replacen("\tdurable\t", "\tunknown\t", 1)),
        (
            "changed",
            trace.replacen("4999999000.101.0.51", "4999999001.101.0.51", 1),
        ),
        ("extra", trace.clone() + rows[0] + "\n"),
    ] {
        if bad == trace || project::project(&bad, &manifest).is_ok() {
            return Err(format!("bad observation accepted: {kind}").into());
        }
        println!("projection rejected {kind}");
    }
    let tla = root.join("verification/tla");
    fs::copy(tla.join("NativeTrace.tla"), out.join("NativeTrace.tla"))?;
    let steps = labels
        .iter()
        .map(|s| format!("{s:?}"))
        .collect::<Vec<_>>()
        .join(",");
    let spec = format!(
        "---- MODULE Observation ----\nEXTENDS NativeTrace\nObservedSteps == <<{steps}>>\n====\n"
    );
    File::create_new(out.join("Observation.tla"))?.write_all(spec.as_bytes())?;
    let cfg = fs::read_to_string(tla.join("native.cfg"))?.replace(
        "CONSTANT Steps <- SampleSteps",
        "CONSTANT Steps <- ObservedSteps",
    );
    if cfg
        .lines()
        .filter(|s| *s == "CONSTANT Steps <- ObservedSteps")
        .count()
        != 1
    {
        return Err("trace override".into());
    }
    println!(
        "consumed {} rows, {} labels, trace {digest}",
        trace.lines().count(),
        labels.len()
    );
    run_case(ctx, "native-safety", &cfg, None)?;
    run_case(
        ctx,
        "native-cover",
        &(cfg + "\nINVARIANT NoEndReached\n"),
        Some("NoEndReached"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_classification() {
        let tail = "The coverage statistics at t.\n<Init line 1>: 1:1\nEnd of statistics.\n\
            3 states generated, 2 distinct states found, 0 states left on queue.\n\
            The depth of the complete state graph search is 2.\nFinished in 00s\n";
        let cl = format!(
            "Finished computing initial states: 1.\n\
            Model checking completed. No error has been found.\n{tail}"
        );
        let vl = format!(
            "Finished computing initial states: 1.\nError: Invariant Witness is violated.\n\
            {TRACE_HDR}\nState 1: <Init>\nState 2: <Step of Probe>\n{tail}"
        );
        let ok = |c, o: &str, e, v| classify(Some(c), o, e, v).is_ok();
        assert!(ok(0, &cl, "", None) && ok(VIOL_EXIT, &vl, "", Some("Witness")));
        assert!(!ok(0, &cl, "e", None) && !ok(VIOL_EXIT, &vl, "e", Some("Witness")));
        assert!(!ok(10, &vl, "", Some("Witness")) && !ok(VIOL_EXIT, &vl, "", Some("Safety")));
        assert!(!ok(
            VIOL_EXIT,
            &format!("{vl}Error: extra\n"),
            "",
            Some("Witness")
        ));
        assert!(!ok(
            VIOL_EXIT,
            &vl.replace("State 2: <Step of Probe>\n", ""),
            "",
            Some("Witness")
        ));
        let pre = vl.replace("Finished computing initial states: 1.\n", "");
        assert!(!ok(VIOL_EXIT, &pre, "", Some("Witness")));
        let bad = |a, b| !ok(0, &cl.replace(a, b), "", None);
        assert!(bad("End of statistics.\n", "") && bad("0 states left", "1 states left"));
        assert!(bad("3 states generated", "0 states generated") && bad("is 2.\n", "is 0.\n"));
        assert!(bad(
            "The depth of the complete state graph search is 2.\n",
            ""
        ));
    }
}
