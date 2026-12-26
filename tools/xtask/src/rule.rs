use sha2::{Digest, Sha256};
use std::{
    env,
    error::Error,
    fs::{self, File, OpenOptions},
    io::{BufWriter, Read, Write},
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

type Res<T> = Result<T, Box<dyn Error>>;

const TASK_ID: &str = "UTXO-001";
const OUTPUT_LEN: usize = 65;
const CASE_LIMIT: Duration = Duration::from_secs(5);
const RUNNER_VERSION: &str = concat!("xtask/", env!("CARGO_PKG_VERSION"));
const MANIFEST_SHA: &str = "bc56de898968828d2fa89c349b0ce6503e90ed18b964388224ecb90a38bc07c7";
const CONTRACT_PINS: &[(&str, &str)] = &[
    (
        "spec/protocol.md",
        "2bf720eb3e645d9747303a6812f4615e2f664f27cedf27235d4072f78a483a5c",
    ),
    (
        "spec/formats/FMT-U1.md",
        "5b02c29a83e2602a53655bc95b9350ad6d9f326f1242198ed8c20df709b8e3c3",
    ),
    (
        "spec/tasks/UTXO-001.md",
        "f05f346a13ad7bda2b532dce36a8f0ff7ee9092a8f9e0ba76ff2721bafb04a15",
    ),
    (
        "spec/observations.md",
        "109bd3a78387a029613e18d6b6682353dc79de873ab71ea0142d2a7193724fe5",
    ),
    (
        "spec/tasks.csv",
        "b818a08e62356a1d751c77880291ee6fad177c8320cb5e9705f412d5f52fd2e5",
    ),
];

struct CaseFixture {
    id: String,
    in_path: PathBuf,
    input: Vec<u8>,
    expected: Vec<u8>,
}

#[derive(PartialEq, Eq)]
struct DirStamp {
    dev: u64,
    ino: u64,
    mode: u32,
    mtime: i64,
    mtime_nsec: i64,
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> Res<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn checked_root() -> Res<PathBuf> {
    let root = env::current_dir()?.canonicalize()?;
    if root != crate::verify::repo_root()?.canonicalize()? {
        return Err("run from the workspace used to build xtask".into());
    }
    Ok(root)
}

fn verify_contract_pins(root: &Path) -> Res<()> {
    for &(rel, expected) in CONTRACT_PINS {
        let bytes = fs::read(root.join(rel))
            .map_err(|e| format!("ERR-RUNNER-DISPATCH {rel} read failed {e}"))?;
        if sha256_hex(&bytes) != expected {
            return Err(format!("ERR-RUNNER-DISPATCH {rel} sha256 mismatch").into());
        }
    }
    Ok(())
}

fn build_runner(root: &Path) -> Res<PathBuf> {
    let cargo = env::var_os("CARGO")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "cargo".into());
    let build = Command::new(cargo)
        .current_dir(root)
        .args(["build", "--offline", "--locked", "-p", "conformance-runner"])
        .status()?;
    if !build.success() {
        return Err(format!("conformance-runner build failed {build}").into());
    }
    let target = env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| root.join("target"), |v| root.join(v));
    let runner = target
        .join("debug")
        .join(format!("conformance-runner{}", env::consts::EXE_SUFFIX));
    if !runner.is_file() {
        return Err(format!("missing runner {}", runner.display()).into());
    }
    Ok(runner)
}

fn prepare_out_dir(canon_root: &Path) -> Res<PathBuf> {
    let raw = env::var_os("SUBCOIN_CASE_OUT")
        .filter(|v| !v.is_empty())
        .ok_or("SUBCOIN_CASE_OUT must be set")?;
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err("SUBCOIN_CASE_OUT must be an absolute path".into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("SUBCOIN_CASE_OUT must not contain parent traversal".into());
    }
    let parent = path
        .parent()
        .ok_or("SUBCOIN_CASE_OUT must have a parent directory")?;
    let name = path
        .file_name()
        .ok_or("SUBCOIN_CASE_OUT must name a new directory")?;
    let canon_parent = parent.canonicalize()?;
    let out_dir = canon_parent.join(name);
    if out_dir.starts_with(canon_root) || canon_root.starts_with(&out_dir) {
        return Err("SUBCOIN_CASE_OUT must be outside the checkout".into());
    }
    fs::create_dir(&out_dir)?;
    Ok(out_dir)
}

fn dir_stamp(dir: &Path) -> Res<DirStamp> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(format!("not a directory {}", dir.display()).into());
    }
    Ok(DirStamp {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
    })
}

fn run_case(
    runner: &Path,
    out_dir: &Path,
    candidate_identity: &str,
    case: &CaseFixture,
) -> Res<(serde_json::Value, Option<String>)> {
    let case_dir = out_dir.join("work").join(&case.id);
    fs::create_dir(&case_dir)?;
    let before = dir_stamp(&case_dir)?;

    let stdout_path = out_dir.join("stdout").join(format!("{}.stdout", case.id));
    let stdout_file = File::create_new(&stdout_path)?;
    let stderr_path = out_dir.join("stderr").join(format!("{}.stderr", case.id));
    let stderr_file = File::create_new(&stderr_path)?;
    let stdin_file = File::open(&case.in_path)?;

    let start = Instant::now();
    let mut child = Command::new(runner)
        .current_dir(&case_dir)
        .args(["--task", TASK_ID])
        .stdin(Stdio::from(stdin_file))
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()?;

    // Capture outside the case directory so a stalled producer cannot block the deadline check.
    let mut reasons = Vec::new();
    let status = loop {
        let pending = child.try_wait();
        if start.elapsed() >= CASE_LIMIT {
            reasons.push("case deadline exceeded".into());
        } else if let Ok(Some(status)) = pending {
            break status;
        } else if pending.is_ok()
            && fs::metadata(&stdout_path).is_ok_and(|m| m.len() <= OUTPUT_LEN as u64)
            && fs::metadata(&stderr_path).is_ok_and(|m| m.len() <= 1024 * 1024)
        {
            thread::sleep(Duration::from_millis(2));
            continue;
        } else {
            reasons.push("stream limit or monitor failure".into());
        }
        let _ = child.kill();
        let status = child.wait()?;
        pending?;
        break status;
    };
    let mut got = Vec::with_capacity(OUTPUT_LEN + 1);
    let read_res = File::open(&stdout_path)?
        .take((OUTPUT_LEN + 1) as u64)
        .read_to_end(&mut got);
    let exceeded = got.len() > OUTPUT_LEN;
    let duration_ns = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;

    if let Err(e) = &read_res {
        reasons.push(format!("stdout read failed {e}"));
    }
    if exceeded {
        reasons.push(format!("stdout exceeded {OUTPUT_LEN} bytes"));
    } else if got.len() < OUTPUT_LEN {
        reasons.push(format!(
            "stdout had {} bytes expected {OUTPUT_LEN}",
            got.len()
        ));
    }

    if read_res.is_ok() && !exceeded && !status.success() {
        if let Some(sig) = status.signal() {
            reasons.push(format!("terminated by signal {sig}"));
        } else if let Some(code) = status.code() {
            reasons.push(format!("nonzero exit {code}"));
        } else {
            reasons.push(format!("runner failed {status}"));
        }
    }

    match dir_stamp(&case_dir) {
        Ok(after) if after == before => {
            if fs::read_dir(&case_dir)?.next().is_some() {
                reasons.push("unexpected working-directory entry".into());
            }
        }
        Ok(_) => reasons.push("unexpected working-directory mutation".into()),
        Err(e) => reasons.push(format!("working-directory check failed {e}")),
    }

    let stderr_sha256 = sha256_file(&stderr_path)?;

    if status.success()
        && got.len() == OUTPUT_LEN
        && let Err(e) = crate::coverage::check_result(&case.id, &case.input, &got)
    {
        reasons.push(format!("result check failed {e}"));
    }

    let exact_match = got == case.expected;
    if !exact_match && got.len() == OUTPUT_LEN {
        reasons.push("output mismatch".into());
    }

    let error = if reasons.is_empty() {
        None
    } else {
        Some(reasons.join(", "))
    };

    let record = serde_json::json!({
        "case_id": &case.id,
        "task_id": TASK_ID,
        "expected_bytes": hex_encode(&case.expected),
        "actual_bytes": hex_encode(&got),
        "exact_match": exact_match,
        "runner_version": RUNNER_VERSION,
        "duration_ns": duration_ns,
        "limit_ms": CASE_LIMIT.as_millis() as u64,
        "candidate_identity": candidate_identity,
        "stderr_sha256": stderr_sha256,
        "exit_code": status.code(),
        "signal": status.signal(),
        "ok": error.is_none(),
        "error": &error,
    });

    Ok((record, error))
}

pub(super) fn cases() -> Res<()> {
    let root = checked_root()?;
    verify_contract_pins(&root)?;
    if sha256_file(&root.join("conformance/manifest"))? != MANIFEST_SHA {
        return Err("ERR-RUNNER-DISPATCH conformance manifest mismatch".into());
    }
    crate::coverage::check().map_err(|e| format!("ERR-RUNNER-DISPATCH {e}"))?;
    let runner = build_runner(&root)?;
    let candidate_identity = format!("sha256:{}", sha256_file(&runner)?);

    let out_dir = prepare_out_dir(&root)?;
    for name in ["work", "stdout", "stderr"] {
        fs::create_dir(out_dir.join(name))?;
    }
    let report_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out_dir.join("report.jsonl"))?;
    let mut report = BufWriter::new(report_file);

    let mut failures = Vec::new();
    for id in (1..=12)
        .map(|i| format!("U{i:02}"))
        .chain((1..=38).map(|i| format!("E{i:02}")))
    {
        let dir = root.join("conformance/UTXO-001").join(&id);
        let in_path = dir.join("case.in");
        let case = CaseFixture {
            id,
            input: fs::read(&in_path)?,
            in_path,
            expected: fs::read(dir.join("case.out"))?,
        };
        let (record, error) = run_case(&runner, &out_dir, &candidate_identity, &case)?;
        writeln!(report, "{record}")?;
        if let Some(reason) = error {
            failures.push(format!("case {} {reason}", case.id));
        }
    }
    report.flush()?;

    if !failures.is_empty() {
        return Err(format!(
            "{} of {} cases failed {}",
            failures.len(),
            50,
            failures.join(" | ")
        )
        .into());
    }
    Ok(())
}

pub(super) fn check() -> Res<()> {
    crate::boundaries::check()?;
    cases()?;
    crate::verify::check()?;
    crate::erasure::check()?;
    println!("U1-FRAME ok 50 cases metadata proof erasure verified");
    Ok(())
}
