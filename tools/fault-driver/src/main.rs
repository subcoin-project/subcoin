#![forbid(unsafe_code)]

mod retire;

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fmt::Debug;
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subcoin_chainstate as sc;
use subcoin_consensus as btc;
use subcoin_storage as db;

const NOW: u64 = 1_780_000_000;
const MANIFEST_SHA256: &str = "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2";
const CHILD_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_PUMP: usize = 1024;
const REBUILD_STAGES: u32 = 102;
const MID_REBUILD_STAGE: u32 = 51;

type Result<T> = std::result::Result<T, String>;

fn err(e: impl Debug) -> String {
    format!("{e:?}")
}

fn ensure(ok: bool, msg: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(msg.to_owned()) }
}

fn sha256(bytes: &[u8]) -> btc::Hash {
    Sha256::digest(bytes).into()
}

struct Host;

impl btc::Crypto for Host {
    fn sha256d(&self, bytes: &[u8]) -> btc::Hash {
        sha256(&sha256(bytes))
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex byte {b}")),
    }
}

fn unhex(s: &str) -> Result<Vec<u8>> {
    let raw = s.as_bytes();
    ensure(raw.len().is_multiple_of(2), "odd hex length")?;
    let mut out = Vec::with_capacity(raw.len() / 2);
    for pair in raw.as_chunks::<2>().0 {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Ok(out)
}

fn unhex32(s: &str) -> Result<btc::Hash> {
    unhex(s)?
        .try_into()
        .map_err(|_| format!("expected 32-byte hex, got len {}", s.len()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Delta,
    Rebuild,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Delta => "delta",
            Self::Rebuild => "rebuild",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "delta" => Ok(Self::Delta),
            "rebuild" => Ok(Self::Rebuild),
            _ => Err(format!("unknown mode {s}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cut {
    BeforeFinalReserve,
    AfterFinalReserved,
    AfterApplyPersist,
    PausedAfterApply,
    AfterStateConsume,
    AfterClientResponse,
    MidRebuildStage51,
}

impl Cut {
    fn as_str(self) -> &'static str {
        match self {
            Self::BeforeFinalReserve => "before_final_reserve",
            Self::AfterFinalReserved => "after_final_reserved",
            Self::AfterApplyPersist => "after_apply_persist",
            Self::PausedAfterApply => "paused_after_apply",
            Self::AfterStateConsume => "after_state_consume",
            Self::AfterClientResponse => "after_client_response",
            Self::MidRebuildStage51 => "mid_rebuild_stage51",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "before_final_reserve" => Ok(Self::BeforeFinalReserve),
            "after_final_reserved" => Ok(Self::AfterFinalReserved),
            "after_apply_persist" => Ok(Self::AfterApplyPersist),
            "paused_after_apply" => Ok(Self::PausedAfterApply),
            "after_state_consume" => Ok(Self::AfterStateConsume),
            "after_client_response" => Ok(Self::AfterClientResponse),
            "mid_rebuild_stage51" => Ok(Self::MidRebuildStage51),
            _ => Err(format!("unknown cut {s}")),
        }
    }

    fn exit_code(self, mode: Mode) -> i32 {
        let base = match mode {
            Mode::Delta => 10,
            Mode::Rebuild => 20,
        };
        let off = match self {
            Self::BeforeFinalReserve => 1,
            Self::AfterFinalReserved => 2,
            Self::AfterApplyPersist => 3,
            Self::AfterStateConsume => 4,
            Self::AfterClientResponse => 5,
            Self::MidRebuildStage51 => 6,
            Self::PausedAfterApply => 7,
        };
        base + off
    }

    fn is_new(self) -> bool {
        matches!(
            self,
            Self::AfterApplyPersist
                | Self::PausedAfterApply
                | Self::AfterStateConsume
                | Self::AfterClientResponse
        )
    }
}

const MATRIX: &[(Mode, Cut)] = &[
    (Mode::Delta, Cut::BeforeFinalReserve),
    (Mode::Delta, Cut::AfterFinalReserved),
    (Mode::Delta, Cut::AfterApplyPersist),
    (Mode::Delta, Cut::PausedAfterApply),
    (Mode::Delta, Cut::AfterStateConsume),
    (Mode::Delta, Cut::AfterClientResponse),
    (Mode::Rebuild, Cut::BeforeFinalReserve),
    (Mode::Rebuild, Cut::AfterFinalReserved),
    (Mode::Rebuild, Cut::AfterApplyPersist),
    (Mode::Rebuild, Cut::PausedAfterApply),
    (Mode::Rebuild, Cut::AfterStateConsume),
    (Mode::Rebuild, Cut::AfterClientResponse),
    (Mode::Rebuild, Cut::MidRebuildStage51),
];

struct Fixtures {
    dir: PathBuf,
    digests: HashMap<String, btc::Hash>,
}

fn read_fixture(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure(
        path.symlink_metadata().map_err(err)?.is_file(),
        "expected a regular fixture",
    )?;
    let mut opts = OpenOptions::new();
    opts.read(true);
    // Prevent FIFO stalls and symlink races at open time (Darwin / Linux UAPI fcntl.h).
    #[cfg(target_os = "macos")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0x0104);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0o4000 | 0o400000);
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, 0o4000 | 0o100000);
    let file = opts.open(path).map_err(err)?;
    let meta = file.metadata().map_err(err)?;
    ensure(
        meta.is_file() && meta.len() <= limit,
        "invalid fixture or size",
    )?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(err)?;
    ensure(bytes.len() as u64 <= limit, "fixture exceeds limit")?;
    Ok(bytes)
}

impl Fixtures {
    fn load(root: &Path) -> Result<Self> {
        ensure(
            root.is_absolute() && root.canonicalize().map_err(err)?.as_os_str() == root.as_os_str(),
            "expected canonical absolute fixture directory",
        )?;
        let dir = root.to_path_buf();
        let raw = read_fixture(&dir.join("manifest.tsv"), 64 * 1024)?;
        ensure(
            hex(&sha256(&raw)) == MANIFEST_SHA256,
            "manifest sha256 mismatch",
        )?;
        let text = std::str::from_utf8(&raw).map_err(err)?;
        let mut digests = HashMap::new();
        for (idx, line) in text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let mut cols = line.split('\t');
            let id = cols.next().ok_or_else(|| "missing id column".to_owned())?;
            if idx == 0 && id == "id" {
                continue;
            }
            let _parent = cols
                .next()
                .ok_or_else(|| "missing parent column".to_owned())?;
            let digest_hex = cols
                .next()
                .ok_or_else(|| "missing digest column".to_owned())?;
            let digest = unhex32(digest_hex)?;
            ensure(
                digests.insert(id.to_owned(), digest).is_none(),
                &format!("duplicate fixture id {id}"),
            )?;
        }
        ensure(digests.len() == 112, "manifest must have 112 unique ids")?;
        Ok(Self { dir, digests })
    }

    fn block(&self, id: &str) -> Result<Vec<u8>> {
        let expected = *self
            .digests
            .get(id)
            .ok_or_else(|| format!("missing fixture id {id}"))?;
        let bytes = read_fixture(&self.dir.join(format!("{id}.bin")), 4_000_000)?;
        ensure(sha256(&bytes) == expected, "fixture hash mismatch")?;
        Ok(bytes)
    }
}

fn tip_from_header(bytes: &[u8], height: u32) -> Result<sc::Tip> {
    let header = bytes
        .get(..80)
        .ok_or_else(|| "block shorter than 80-byte header".to_owned())?;
    let work = 2u64
        .checked_add(u64::from(height) * 2)
        .ok_or_else(|| "work overflow".to_owned())?;
    Ok(sc::Tip {
        hash: btc::Crypto::sha256d(&Host, header),
        height,
        work: [work, 0, 0, 0],
    })
}

fn kind_str(kind: sc::Kind) -> &'static str {
    match kind {
        sc::Kind::Apply => "apply",
        sc::Kind::Catalog => "catalog",
        sc::Kind::Stage => "stage",
        sc::Kind::Prune => "prune",
        sc::Kind::Cancel => "cancel",
    }
}

fn parse_kind(s: &str) -> Result<sc::Kind> {
    match s {
        "apply" => Ok(sc::Kind::Apply),
        "catalog" => Ok(sc::Kind::Catalog),
        "stage" => Ok(sc::Kind::Stage),
        "prune" => Ok(sc::Kind::Prune),
        "cancel" => Ok(sc::Kind::Cancel),
        _ => Err(format!("unknown kind {s}")),
    }
}

fn fmt_work(w: [u64; 4]) -> String {
    format!("{},{},{},{}", w[0], w[1], w[2], w[3])
}

fn parse_work(s: &str) -> Result<[u64; 4]> {
    let mut parts = s.split(',');
    let mut out = [0u64; 4];
    for slot in &mut out {
        let p = parts.next().ok_or_else(|| "short work field".to_owned())?;
        *slot = p.parse().map_err(err)?;
    }
    ensure(parts.next().is_none(), "extra work field")?;
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClientObs {
    None,
    Committed { generation: u64, tip: sc::Tip },
}

struct Transcript {
    mode: Mode,
    cut: Cut,
    stages: u32,
    b_seq: u64,
    b_digest: btc::Hash,
    last_req: sc::Request,
    client: ClientObs,
}

impl Transcript {
    fn write_new(&self, path: &Path) -> Result<()> {
        let client_line = match self.client {
            ClientObs::None => "none".to_owned(),
            ClientObs::Committed { generation, tip } => format!(
                "committed:{generation}:{}:{}:{}",
                tip.height,
                hex(&tip.hash),
                fmt_work(tip.work),
            ),
        };
        let body = format!(
            "mode={}\ncut={}\nstages={}\nb_seq={}\nb_digest={}\n\
             req_seq={}\nreq_digest={}\nreq_gen={}\nreq_base_hash={}\n\
             req_base_height={}\nreq_base_work={}\nreq_kind={}\nclient={}\n",
            self.mode.as_str(),
            self.cut.as_str(),
            self.stages,
            self.b_seq,
            hex(&self.b_digest),
            self.last_req.sequence,
            hex(&self.last_req.digest),
            self.last_req.generation,
            hex(&self.last_req.base.hash),
            self.last_req.base.height,
            fmt_work(self.last_req.base.work),
            kind_str(self.last_req.kind),
            client_line,
        );
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(err)?;
        file.write_all(body.as_bytes()).map_err(err)?;
        file.flush().map_err(err)?;
        file.sync_all().map_err(err)?;
        Ok(())
    }

    fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(err)?;
        let mut map = HashMap::new();
        for line in text.lines() {
            let (k, v) = line
                .split_once('=')
                .ok_or_else(|| format!("bad transcript line: {line}"))?;
            ensure(
                map.insert(k, v).is_none(),
                &format!("duplicate transcript key {k}"),
            )?;
        }
        let get = |k: &str| -> Result<&str> {
            map.get(k)
                .copied()
                .ok_or_else(|| format!("missing transcript key {k}"))
        };
        let client = match get("client")? {
            "none" => ClientObs::None,
            raw => {
                let rest = raw
                    .strip_prefix("committed:")
                    .ok_or_else(|| format!("bad client field {raw}"))?;
                let mut parts = rest.split(':');
                let generation = parts
                    .next()
                    .ok_or_else(|| "missing client gen".to_owned())?
                    .parse()
                    .map_err(err)?;
                let height = parts
                    .next()
                    .ok_or_else(|| "missing client height".to_owned())?
                    .parse()
                    .map_err(err)?;
                let hash = unhex32(
                    parts
                        .next()
                        .ok_or_else(|| "missing client hash".to_owned())?,
                )?;
                let work = parse_work(
                    parts
                        .next()
                        .ok_or_else(|| "missing client work".to_owned())?,
                )?;
                ensure(parts.next().is_none(), "extra client field")?;
                ClientObs::Committed {
                    generation,
                    tip: sc::Tip { hash, height, work },
                }
            }
        };
        Ok(Self {
            mode: Mode::parse(get("mode")?)?,
            cut: Cut::parse(get("cut")?)?,
            stages: get("stages")?.parse().map_err(err)?,
            b_seq: get("b_seq")?.parse().map_err(err)?,
            b_digest: unhex32(get("b_digest")?)?,
            last_req: sc::Request {
                sequence: get("req_seq")?.parse().map_err(err)?,
                digest: unhex32(get("req_digest")?)?,
                generation: get("req_gen")?.parse().map_err(err)?,
                base: sc::Tip {
                    hash: unhex32(get("req_base_hash")?)?,
                    height: get("req_base_height")?.parse().map_err(err)?,
                    work: parse_work(get("req_base_work")?)?,
                },
                kind: parse_kind(get("req_kind")?)?,
            },
            client,
        })
    }
}

fn pump(store: &db::Store, state: &mut sc::State, mut eff: sc::Effect) -> Result<sc::Effect> {
    for _ in 0..MAX_PUMP {
        eff = match eff {
            sc::Effect::Validate(job) => {
                state.step(&Host, sc::Event::Done(Box::new(job.run(&Host))))
            }
            sc::Effect::Read(plan) => {
                let read = store
                    .pin_validation(*plan)
                    .map_err(err)?
                    .finish()
                    .map_err(err)?;
                state.step(&Host, sc::Event::Read(read))
            }
            other => return Ok(other),
        };
    }
    Err("pump iteration limit exceeded".to_owned())
}

fn query_tip(store: &db::Store, state: &mut sc::State) -> Result<sc::Answer> {
    let plan = state.plan_query(sc::Query::Tip).map_err(err)?;
    let done = store.pin(plan).map_err(err)?.finish().map_err(err)?;
    state
        .finish_query(done.0, done.1, store.now_ms())
        .map_err(err)
}

fn check_tip_answer(answer: &sc::Answer, expected: sc::Tip) -> Result<()> {
    ensure(
        answer.tip == expected
            && answer.value == sc::Value::Tip
            && answer.rules == btc::RulesId::RegtestV31Plain
            && answer.generation == u64::from(expected.height) + 2,
        "tip query mismatch",
    )
}

fn commit_block(
    store: &db::Store,
    state: &mut sc::State,
    bytes: Vec<u8>,
    expected_kind: sc::Kind,
) -> Result<(sc::Outcome, u32)> {
    let mut eff = state.step(&Host, sc::Event::Submit { bytes, now: NOW });
    let mut stages = 0u32;
    loop {
        eff = pump(store, state, eff)?;
        let sc::Effect::Persist(write) = eff else {
            return Err(format!("expected reserve persist, got {eff:?}"));
        };
        ensure(
            matches!(*write, sc::Write::Reserve(_)),
            "expected reserve permit",
        )?;
        let req = write.ticket().request;
        let res = store.persist(*write).map_err(err)?;
        ensure(res.result == sc::ResultKind::Reserved, "not reserved")?;
        let sc::Effect::Persist(op) = state.step(&Host, sc::Event::Durable(res)) else {
            return Err("reserve did not yield op permit".to_owned());
        };
        let done = store.persist(*op).map_err(err)?;
        let sc::ResultKind::Terminal(out) = &done.result else {
            return Err(format!("expected terminal receipt, got {:?}", done.result));
        };
        let out = **out;
        eff = state.step(&Host, sc::Event::Durable(done));
        if req.kind == sc::Kind::Stage {
            ensure(out.kind == sc::Kind::Stage, "stage outcome mismatch")?;
            ensure(stages < REBUILD_STAGES, "excess rebuild stages")?;
            stages += 1;
            continue;
        }
        ensure(out.kind == expected_kind, "unexpected commit kind")?;
        ensure(
            matches!(eff, sc::Effect::Reply(sc::Reply::Committed(o)) if o == out),
            "committed reply mismatch",
        )?;
        return Ok((out, stages));
    }
}

fn run_child(
    mode: Mode,
    cut: Cut,
    db_dir: &Path,
    transcript_path: &Path,
    root: &Path,
) -> Result<()> {
    ensure(
        !(mode == Mode::Delta && cut == Cut::MidRebuildStage51),
        "mid-rebuild cut requires rebuild mode",
    )?;
    ensure(
        db_dir.symlink_metadata().is_err(),
        "child db_dir must be new",
    )?;
    ensure(
        transcript_path.symlink_metadata().is_err(),
        "child transcript path must be new",
    )?;
    ensure(
        !transcript_path.starts_with(db_dir),
        "transcript must be outside db_dir",
    )?;

    let fixtures = Fixtures::load(root)?;
    let a_bytes = fixtures.block("a101")?;
    let b_bytes = fixtures.block("b101")?;
    let c_bytes = fixtures.block("c102")?;
    let tip_a = tip_from_header(&a_bytes, 101)?;
    let tip_c = tip_from_header(&c_bytes, 102)?;

    let (store, boot, image) = db::Store::create(db_dir).map_err(err)?;
    let (mut state, open_eff) = sc::State::open(&Host, boot, image, NOW).map_err(err)?;
    ensure(matches!(open_eff, sc::Effect::Idle), "fresh open not idle")?;

    for n in 1..=100u32 {
        let id = format!("c{n:03}");
        let (_, stages) = commit_block(&store, &mut state, fixtures.block(&id)?, sc::Kind::Apply)?;
        ensure(stages == 0, "unexpected stage during c001..c100")?;
    }
    let (a_out, a_stages) = commit_block(&store, &mut state, a_bytes, sc::Kind::Apply)?;
    ensure(
        a_stages == 0 && a_out.generation == 102 && a_out.tip == tip_a,
        "a101 commit mismatch",
    )?;
    let (b_out, b_stages) = commit_block(&store, &mut state, b_bytes, sc::Kind::Catalog)?;
    ensure(
        b_stages == 0 && b_out.generation == 103 && b_out.tip == tip_a,
        "b101 catalog mismatch",
    )?;

    if mode == Mode::Rebuild {
        state.without_undo().map_err(err)?;
    }

    let mut eff = state.step(
        &Host,
        sc::Event::Submit {
            bytes: c_bytes,
            now: NOW,
        },
    );
    let mut stages = 0u32;
    loop {
        eff = pump(&store, &mut state, eff)?;
        let sc::Effect::Persist(write) = eff else {
            return Err(format!("expected reserve persist for c102, got {eff:?}"));
        };
        ensure(
            matches!(*write, sc::Write::Reserve(_)),
            "expected reserve permit for c102",
        )?;
        let req = write.ticket().request;
        match req.kind {
            sc::Kind::Stage => {
                ensure(mode == Mode::Rebuild, "delta mode emitted stage")?;
                ensure(stages < REBUILD_STAGES, "excess rebuild stages")?;
                let res = store.persist(*write).map_err(err)?;
                ensure(res.result == sc::ResultKind::Reserved, "stage not reserved")?;
                let sc::Effect::Persist(op) = state.step(&Host, sc::Event::Durable(res)) else {
                    return Err("stage reserve did not yield stage permit".to_owned());
                };
                ensure(matches!(*op, sc::Write::Stage(_)), "expected stage permit")?;
                let done = store.persist(*op).map_err(err)?;
                let sc::ResultKind::Terminal(out) = &done.result else {
                    return Err(format!("stage expected terminal, got {:?}", done.result));
                };
                let out = **out;
                ensure(
                    out.kind == sc::Kind::Stage && out.generation == 103 && out.tip == tip_a,
                    "stage outcome mismatch",
                )?;
                eff = state.step(&Host, sc::Event::Durable(done));
                stages += 1;
                if cut == Cut::MidRebuildStage51 && stages == MID_REBUILD_STAGE {
                    Transcript {
                        mode,
                        cut,
                        stages,
                        b_seq: b_out.request.sequence,
                        b_digest: b_out.request.digest,
                        last_req: out.request,
                        client: ClientObs::None,
                    }
                    .write_new(transcript_path)?;
                    std::process::exit(cut.exit_code(mode));
                }
            }
            sc::Kind::Apply => {
                let expected_stages = match mode {
                    Mode::Delta => 0,
                    Mode::Rebuild => REBUILD_STAGES,
                };
                ensure(
                    stages == expected_stages,
                    &format!("stage count mismatch: got {stages}, expected {expected_stages}"),
                )?;
                ensure(
                    req.generation == 103 && req.base == tip_a,
                    "final apply base mismatch",
                )?;
                let mut tr = Transcript {
                    mode,
                    cut,
                    stages,
                    b_seq: b_out.request.sequence,
                    b_digest: b_out.request.digest,
                    last_req: req,
                    client: ClientObs::None,
                };
                if cut == Cut::BeforeFinalReserve {
                    tr.write_new(transcript_path)?;
                    std::process::exit(cut.exit_code(mode));
                }
                let res = store.persist(*write).map_err(err)?;
                ensure(res.result == sc::ResultKind::Reserved, "final not reserved")?;
                if cut == Cut::AfterFinalReserved {
                    tr.write_new(transcript_path)?;
                    std::process::exit(cut.exit_code(mode));
                }
                let sc::Effect::Persist(op) = state.step(&Host, sc::Event::Durable(res)) else {
                    return Err("final reserve did not yield apply permit".to_owned());
                };
                let sc::Write::Apply(ref permit) = *op else {
                    return Err(format!("expected apply permit, got {op:?}"));
                };
                ensure(
                    permit.payload().staged.is_some() == (mode == Mode::Rebuild),
                    "apply staged flag mismatch",
                )?;
                let done = store.persist(*op).map_err(err)?;
                let sc::ResultKind::Terminal(out) = &done.result else {
                    return Err(format!("apply expected terminal, got {:?}", done.result));
                };
                let c_out = **out;
                ensure(
                    stages
                        == (if tr.mode == Mode::Rebuild {
                            REBUILD_STAGES
                        } else {
                            0
                        })
                        && c_out.kind == sc::Kind::Apply
                        && c_out.generation == 104
                        && c_out.tip == tip_c,
                    "apply outcome mismatch",
                )?;
                if matches!(cut, Cut::AfterApplyPersist | Cut::PausedAfterApply) {
                    tr.write_new(transcript_path)?;
                    if cut == Cut::PausedAfterApply {
                        std::fs::File::create_new(transcript_path.with_extension("ready"))
                            .map_err(err)?;
                        // Bound a stranded child if its supervisor exits.
                        thread::sleep(CHILD_TIMEOUT + Duration::from_secs(10));
                        return Err("paused writer was not interrupted".into());
                    }
                    std::process::exit(cut.exit_code(mode));
                }
                let after = state.step(&Host, sc::Event::Durable(done));
                ensure(
                    matches!(after, sc::Effect::Reply(sc::Reply::Committed(o)) if o == c_out),
                    "state committed reply mismatch",
                )?;
                if cut == Cut::AfterStateConsume {
                    tr.write_new(transcript_path)?;
                    std::process::exit(cut.exit_code(mode));
                }
                let ans = query_tip(&store, &mut state)?;
                check_tip_answer(&ans, tip_c)?;
                tr.client = ClientObs::Committed {
                    generation: c_out.generation,
                    tip: c_out.tip,
                };
                tr.write_new(transcript_path)?;
                if cut == Cut::AfterClientResponse {
                    std::process::exit(cut.exit_code(mode));
                }
                return Err("cut not triggered".to_owned());
            }
            other => return Err(format!("unexpected c102 reserve kind: {other:?}")),
        }
    }
}

fn verify_case(
    fixtures: &Fixtures,
    db_dir: &Path,
    tr: &Transcript,
    tip_a: sc::Tip,
    tip_c: sc::Tip,
) -> Result<&'static str> {
    let expected_stages = match (tr.mode, tr.cut) {
        (Mode::Delta, _) => 0,
        (Mode::Rebuild, Cut::MidRebuildStage51) => MID_REBUILD_STAGE,
        (Mode::Rebuild, _) => REBUILD_STAGES,
    };
    ensure(tr.stages == expected_stages, "transcript stage mismatch")?;
    ensure(
        tr.last_req.generation == 103 && tr.last_req.base == tip_a,
        "transcript request base mismatch",
    )?;

    let (store, boot, image) = db::Store::open(db_dir).map_err(err)?;
    if tr.cut == Cut::AfterFinalReserved {
        let pre = store
            .resolve(tr.last_req.sequence, tr.last_req.digest)
            .map_err(err)?;
        ensure(
            pre == sc::Recovery::Revalidate(tr.last_req),
            &format!("expected pending revalidate before cancel, got {pre:?}"),
        )?;
    }

    let (mut state, open_eff) = sc::State::open(&Host, boot, image, NOW).map_err(err)?;
    if tr.cut == Cut::AfterFinalReserved {
        let sc::Effect::Persist(write) = open_eff else {
            return Err(format!("expected cancel permit on open, got {open_eff:?}"));
        };
        ensure(
            matches!(*write, sc::Write::Cancel(_)),
            "expected cancel write",
        )?;
        ensure(
            write.ticket().request == tr.last_req,
            "cancel request mismatch",
        )?;
        let done = store.persist(*write).map_err(err)?;
        let sc::ResultKind::Terminal(out) = &done.result else {
            return Err(format!("cancel expected terminal, got {:?}", done.result));
        };
        let out = **out;
        ensure(
            out.kind == sc::Kind::Cancel
                && out.request == tr.last_req
                && out.generation == 103
                && out.tip == tip_a,
            "cancel outcome mismatch",
        )?;
        let after = state.step(&Host, sc::Event::Durable(done));
        ensure(
            matches!(after, sc::Effect::Idle | sc::Effect::Reply(_)),
            &format!("unexpected effect after cancel: {after:?}"),
        )?;
    } else {
        ensure(
            matches!(open_eff, sc::Effect::Idle),
            &format!("expected idle on open, got {open_eff:?}"),
        )?;
    }

    let b_rec = store.resolve(tr.b_seq, tr.b_digest).map_err(err)?;
    ensure(
        matches!(
            b_rec,
            sc::Recovery::Replay(o)
                if o.kind == sc::Kind::Catalog && o.generation == 103 && o.tip == tip_a
        ),
        &format!("b101 resolve mismatch: {b_rec:?}"),
    )?;

    let initial_tip = if tr.cut.is_new() { tip_c } else { tip_a };
    let initial_ans = query_tip(&store, &mut state)?;
    check_tip_answer(&initial_ans, initial_tip)?;

    let rec = store
        .resolve(tr.last_req.sequence, tr.last_req.digest)
        .map_err(err)?;
    let status = match tr.cut {
        Cut::BeforeFinalReserve => {
            ensure(tr.client == ClientObs::None, "unexpected client obs")?;
            ensure(
                rec == sc::Recovery::Fresh,
                &format!("expected fresh absence, got {rec:?}"),
            )?;
            "old(absent)"
        }
        Cut::AfterFinalReserved => {
            ensure(tr.client == ClientObs::None, "unexpected client obs")?;
            ensure(
                matches!(
                    rec,
                    sc::Recovery::Replay(o)
                        if o.kind == sc::Kind::Cancel
                            && o.request == tr.last_req
                            && o.generation == 103
                            && o.tip == tip_a
                ),
                &format!("expected cancel replay, got {rec:?}"),
            )?;
            "old(cancelled)"
        }
        Cut::MidRebuildStage51 => {
            ensure(tr.client == ClientObs::None, "unexpected client obs")?;
            ensure(
                matches!(
                    rec,
                    sc::Recovery::Replay(o)
                        if o.kind == sc::Kind::Stage
                            && o.request == tr.last_req
                            && o.generation == 103
                            && o.tip == tip_a
                ),
                &format!("expected stage51 replay, got {rec:?}"),
            )?;
            let next_seq = tr
                .last_req
                .sequence
                .checked_add(1)
                .ok_or_else(|| "seq overflow".to_owned())?;
            let next_rec = store.resolve(next_seq, tip_c.hash).map_err(err)?;
            ensure(
                next_rec == sc::Recovery::Fresh,
                &format!("expected fresh after stage51, got {next_rec:?}"),
            )?;
            "old(stage51)"
        }
        Cut::AfterApplyPersist | Cut::PausedAfterApply | Cut::AfterStateConsume => {
            ensure(tr.client == ClientObs::None, "unexpected client obs")?;
            ensure(
                matches!(
                    rec,
                    sc::Recovery::Replay(o)
                        if o.kind == sc::Kind::Apply
                            && o.request == tr.last_req
                            && o.generation == 104
                            && o.tip == tip_c
                ),
                &format!("expected committed apply replay, got {rec:?}"),
            )?;
            "new(replay)"
        }
        Cut::AfterClientResponse => {
            ensure(
                tr.client
                    == ClientObs::Committed {
                        generation: 104,
                        tip: tip_c,
                    },
                "client observation mismatch",
            )?;
            ensure(
                matches!(
                    rec,
                    sc::Recovery::Replay(o)
                        if o.kind == sc::Kind::Apply
                            && o.request == tr.last_req
                            && o.generation == 104
                            && o.tip == tip_c
                ),
                &format!("expected committed apply replay, got {rec:?}"),
            )?;
            "new(client_checked)"
        }
    };

    if !tr.cut.is_new() {
        if tr.mode == Mode::Rebuild {
            state.without_undo().map_err(err)?;
        }
        let (c_out, stages) =
            commit_block(&store, &mut state, fixtures.block("c102")?, sc::Kind::Apply)?;
        ensure(
            stages
                == (if tr.mode == Mode::Rebuild {
                    REBUILD_STAGES
                } else {
                    0
                })
                && c_out.kind == sc::Kind::Apply
                && c_out.generation == 104
                && c_out.tip == tip_c,
            "reexecuted c102 outcome mismatch",
        )?;
        let c_rec = store
            .resolve(c_out.request.sequence, c_out.request.digest)
            .map_err(err)?;
        ensure(
            c_rec == sc::Recovery::Replay(c_out),
            &format!("reexecuted c102 resolve mismatch: {c_rec:?}"),
        )?;
        let final_ans = query_tip(&store, &mut state)?;
        check_tip_answer(&final_ans, tip_c)?;
    }

    Ok(status)
}

fn run_matrix(run_root: &Path, root: &Path, sink: &mut dyn std::io::Write) -> Result<()> {
    let exe = env::current_exe().map_err(err)?;
    let fixtures = Fixtures::load(root)?;
    let tip_a = tip_from_header(&fixtures.block("a101")?, 101)?;
    let tip_c = tip_from_header(&fixtures.block("c102")?, 102)?;

    for &(mode, cut) in MATRIX {
        let case_dir = run_root.join(format!("{}-{}", mode.as_str(), cut.as_str()));
        fs::create_dir(&case_dir).map_err(err)?;
        let db_dir = case_dir.join("db");
        let transcript_path = case_dir.join("transcript.kv");
        let stderr_path = case_dir.join("child.stderr");
        let stderr_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stderr_path)
            .map_err(err)?;

        let mut child = Command::new(&exe)
            .args(["--child", mode.as_str(), cut.as_str()])
            .arg(&db_dir)
            .arg(&transcript_path)
            .arg(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file))
            .spawn()
            .map_err(err)?;

        let start = Instant::now();
        let ready = transcript_path.with_extension("ready");
        let mut interrupted = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("wait failed: {e:?}"));
                }
            }
            if cut == Cut::PausedAfterApply
                && ready
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == 0)
            {
                let busy = matches!(
                    db::Store::open(&db_dir),
                    Err(db::StoreError::Fault(sc::Fault::Busy))
                );
                let killed = child.kill();
                let status = child.wait().map_err(err)?;
                killed.map_err(err)?;
                ensure(busy, "second writer was not refused as busy")?;
                ensure(status.signal() == Some(9), "paused writer was not killed")?;
                interrupted = true;
                break status;
            }
            if start.elapsed() >= CHILD_TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "child timed out for {}/{}",
                    mode.as_str(),
                    cut.as_str(),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        };

        let expected_code = cut.exit_code(mode);
        if !interrupted && (cut == Cut::PausedAfterApply || status.code() != Some(expected_code)) {
            let detail = fs::read_to_string(&stderr_path).unwrap_or_default();
            return Err(format!(
                "child {}/{} exited {:?}, expected {expected_code}: {}",
                mode.as_str(),
                cut.as_str(),
                status.code(),
                detail.trim(),
            ));
        }

        let tr = Transcript::read(&transcript_path)?;
        ensure(
            tr.mode == mode && tr.cut == cut,
            "transcript mode/cut mismatch",
        )?;
        let resolved = verify_case(&fixtures, &db_dir, &tr, tip_a, tip_c)?;
        let client = match tr.client {
            ClientObs::None => "none",
            ClientObs::Committed { .. } => "committed",
        };
        writeln!(
            sink,
            "PASS mode={} cut={} exit={} stages={} resolved={} client={} gen=104 tip={}",
            mode.as_str(),
            cut.as_str(),
            if interrupted {
                "SIGKILL".to_owned()
            } else {
                expected_code.to_string()
            },
            tr.stages,
            resolved,
            client,
            hex(&tip_c.hash),
        )
        .map_err(err)?;
    }

    Ok(())
}

fn run_parent(root: &Path) -> Result<()> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(err)?
        .as_nanos();
    let run_root = env::temp_dir().join(format!("subcoin-fault-{}-{stamp}", std::process::id()));
    fs::create_dir(&run_root).map_err(err)?;
    if let Err(e) = run_matrix(&run_root, root, &mut std::io::stdout().lock()) {
        return Err(format!("{e} (dir: {})", run_root.display()));
    }
    fs::remove_dir_all(&run_root).map_err(err)?;
    Ok(())
}

fn run_kit() -> Result<()> {
    const CASE: &[u8] = include_bytes!("../../../fixtures/crash/B2.toml");
    const FEED_SHA: &str = "b4b2b7a2a7d775dbae97fe80bf0ce7b801694c56a0c82950b147a373136095f6";
    let cwd = env::current_dir().map_err(err)?;
    for dir in ["cases", "fixtures/crash", "results"] {
        let path = cwd.join(dir);
        ensure(
            path.canonicalize().map_err(err)? == path && path.is_dir(),
            "expected a real kit directory",
        )?;
    }
    ensure(
        read_fixture(Path::new("cases/B2.toml"), CASE.len() as u64)? == CASE,
        "unexpected B2 manifest",
    )?;
    let feed = read_fixture(Path::new("fixtures/crash/retirement.bin"), 2 * 1024 * 1024)?;
    ensure(
        hex(&sha256(&feed)) == FEED_SHA,
        "retirement feed sha256 mismatch",
    )?;

    let out = Path::new("results/B2");
    fs::create_dir(out).map_err(err)?;
    let mut matrix = fs::File::create_new(out.join("matrix.log")).map_err(err)?;
    run_matrix(out, &cwd.join("fixtures/regtest/plain"), &mut matrix)?;
    matrix.sync_all().map_err(err)?;

    let mut log = fs::File::create_new(out.join("retirement.log")).map_err(err)?;
    retire::run(&out.join("retired"), feed.as_slice(), &mut log)?;
    log.sync_all().map_err(err)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let res = match args.as_slice() {
        [_, flag, manifest, oflag, out] if flag == "--manifest" && manifest == "cases/B2.toml"
            && oflag == "--out" && out == "results/B2" => run_kit(),
        [_] => run_parent(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("workspace")
                .join("fixtures/regtest/plain")
                .as_path(),
        ),
        [_, flag, root] if flag == "--fixtures" => run_parent(Path::new(root)),
        [_, flag, path] if flag == "--retire" => {
            retire::run(Path::new(path), std::io::stdin().lock(), &mut std::io::stdout().lock())
        }
        [_, flag, mode, cut, db_dir, transcript, root] if flag == "--child" => Mode::parse(mode)
            .and_then(|m| Cut::parse(cut).map(|c| (m, c)))
            .and_then(|(m, c)| {
                run_child(
                    m,
                    c,
                    Path::new(db_dir),
                    Path::new(transcript),
                    Path::new(root),
                )
            }),
        _ => Err("usage: fault-driver [--fixtures ABS_DIR | --retire NEW_DIR | --manifest cases/B2.toml --out results/B2]".to_owned()),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fault-driver error: {e}");
            ExitCode::FAILURE
        }
    }
}
