use std::env;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: subcoin-replay --manifest <FILE> (--chain <main|mainnet> | --fixture <fork|order>) --datadir <DIR> --trace <FILE>

Options:
  --manifest <FILE>           Ancestry CSV or regtest manifest file
  --chain <main|mainnet>      Run full mainnet archive replay from stdin
  --fixture <fork|order>      Run local regtest fixture replay
  --case <mainnet|fork|order> Legacy alias for --chain / --fixture
  --datadir <DIR>             Chainstate storage directory
  --trace <FILE>              Output trace file path
  --validation-time <TS|now>  Validation time (unix ts or `now`); default pinned
  -h, --help                  Print this help text and exit
  -V, --version               Print version and exit
";

const VERSION: &str = concat!("subcoin-replay ", env!("CARGO_PKG_VERSION"));

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Mainnet,
    Fixture(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    manifest: PathBuf,
    mode: Mode,
    datadir: PathBuf,
    trace: PathBuf,
    validation_time: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Run(Args),
    Help,
    Version,
}

fn split_os_flag(arg: OsString) -> (OsString, Option<OsString>) {
    let bytes = arg.as_encoded_bytes();
    if bytes.starts_with(b"--")
        && let Some(eq) = bytes.iter().position(|&b| b == b'=')
    {
        // SAFETY-free: split UTF-8 flag prefix before `=` and preserve trailing OsString bytes.
        let flag = OsString::from(String::from_utf8_lossy(&bytes[..eq]).into_owned());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let val = OsString::from_vec(bytes[eq + 1..].to_vec());
            return (flag, Some(val));
        }
        #[cfg(not(unix))]
        {
            if let Some(s) = arg.to_str()
                && let Some((f, v)) = s.split_once('=')
            {
                return (OsString::from(f), Some(OsString::from(v)));
            }
        }
    }
    (arg, None)
}

fn take_once(
    slot: &mut Option<OsString>,
    inline: Option<OsString>,
    args: &mut impl Iterator<Item = OsString>,
    flag: &str,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate argument: {flag}"));
    }
    let Some(value) = inline.or_else(|| args.next()) else {
        return Err(format!("missing value for {flag}"));
    };
    if value.is_empty() {
        return Err(format!("empty value for {flag}"));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_cli(args: impl IntoIterator<Item = OsString>) -> Result<CliAction, String> {
    let raw: Vec<OsString> = args.into_iter().collect();
    if raw.len() == 1 {
        match raw[0].to_str() {
            Some("-h" | "--help") => return Ok(CliAction::Help),
            Some("-V" | "--version") => return Ok(CliAction::Version),
            _ => {}
        }
    }
    parse_args(raw).map(CliAction::Run)
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Args, String> {
    let mut iter = args.into_iter();
    let mut manifest = None;
    let mut chain = None;
    let mut fixture = None;
    let mut case = None;
    let mut datadir = None;
    let mut trace = None;
    let mut validation_time = None;

    while let Some(arg) = iter.next() {
        let (flag, inline) = split_os_flag(arg);
        match flag.to_str() {
            Some("--manifest") => take_once(&mut manifest, inline, &mut iter, "--manifest")?,
            Some("--chain") => take_once(&mut chain, inline, &mut iter, "--chain")?,
            Some("--fixture") => take_once(&mut fixture, inline, &mut iter, "--fixture")?,
            Some("--case") => take_once(&mut case, inline, &mut iter, "--case")?,
            Some("--datadir") => take_once(&mut datadir, inline, &mut iter, "--datadir")?,
            Some("--trace") => take_once(&mut trace, inline, &mut iter, "--trace")?,
            Some("--validation-time") => {
                take_once(&mut validation_time, inline, &mut iter, "--validation-time")?;
            }
            _ => return Err(format!("unknown argument: {}", flag.to_string_lossy())),
        }
    }

    let validation_time = match validation_time.as_deref().and_then(OsStr::to_str) {
        None => None,
        Some("now") => Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| "system clock before epoch".to_string())?
                .as_secs(),
        ),
        Some(ts) => Some(
            ts.parse()
                .map_err(|_| "invalid --validation-time".to_string())?,
        ),
    };
    let manifest = manifest.ok_or_else(|| "missing --manifest".to_string())?;
    let mode = resolve_mode(chain.as_deref(), fixture.as_deref(), case.as_deref())?;
    let datadir = datadir.ok_or_else(|| "missing --datadir".to_string())?;
    let trace = trace.ok_or_else(|| "missing --trace".to_string())?;

    Ok(Args {
        manifest: PathBuf::from(manifest),
        mode,
        datadir: PathBuf::from(datadir),
        trace: PathBuf::from(trace),
        validation_time,
    })
}

fn resolve_mode(
    chain: Option<&OsStr>,
    fixture: Option<&OsStr>,
    case: Option<&OsStr>,
) -> Result<Mode, String> {
    let count =
        usize::from(chain.is_some()) + usize::from(fixture.is_some()) + usize::from(case.is_some());
    if count == 0 {
        return Err("missing --chain, --fixture, or --case".to_string());
    }
    if count > 1 {
        return Err("specify only one of --chain, --fixture, or --case".to_string());
    }
    if let Some(c) = chain {
        return match c.to_str() {
            Some("main" | "mainnet") => Ok(Mode::Mainnet),
            _ => Err("invalid --chain value: expected main or mainnet".to_string()),
        };
    }
    if let Some(f) = fixture {
        return match f.to_str() {
            Some("fork") => Ok(Mode::Fixture("fork")),
            Some("order") => Ok(Mode::Fixture("order")),
            _ => Err("invalid --fixture value: expected fork or order".to_string()),
        };
    }
    match case.and_then(OsStr::to_str) {
        Some("mainnet") => Ok(Mode::Mainnet),
        Some("fork") => Ok(Mode::Fixture("fork")),
        Some("order") => Ok(Mode::Fixture("order")),
        _ => Err("invalid --case value: expected mainnet, fork or order".to_string()),
    }
}

fn run(args: impl IntoIterator<Item = OsString>) -> subcoin_node::Result<()> {
    let args = match parse_cli(args)? {
        CliAction::Help => {
            print!("{USAGE}");
            return Ok(());
        }
        CliAction::Version => {
            println!("{VERSION}");
            return Ok(());
        }
        CliAction::Run(args) => args,
    };
    match args.mode {
        Mode::Mainnet => match args.validation_time {
            Some(now) => subcoin_node::archive::replay_with_time(
                &args.manifest,
                &args.datadir,
                &args.trace,
                std::io::BufReader::with_capacity(4 << 20, std::io::stdin()),
                now,
            ),
            None => subcoin_node::archive::replay(
                &args.manifest,
                &args.datadir,
                &args.trace,
                std::io::BufReader::with_capacity(4 << 20, std::io::stdin()),
            ),
        },
        Mode::Fixture(case) => {
            subcoin_node::regtest_fixture::replay(&args.manifest, case, &args.datadir, &args.trace)
        }
    }
}

fn main() -> ExitCode {
    if let Err(err) = run(env::args_os().skip(1)) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_args(m: &str, c: &str, d: &str, t: &str) -> Vec<OsString> {
        let pairs = [
            ("--manifest", m),
            ("--case", c),
            ("--datadir", d),
            ("--trace", t),
        ];
        let mut out = Vec::with_capacity(8);
        for (flag, val) in pairs {
            out.push(OsString::from(flag));
            out.push(OsString::from(val));
        }
        out
    }

    #[test]
    fn parses_help_version_chain_and_fixture_flags() {
        assert_eq!(parse_cli([OsString::from("--help")]), Ok(CliAction::Help));
        assert_eq!(parse_cli([OsString::from("-h")]), Ok(CliAction::Help));
        assert_eq!(
            parse_cli([OsString::from("--version")]),
            Ok(CliAction::Version)
        );
        assert_eq!(parse_cli([OsString::from("-V")]), Ok(CliAction::Version));

        let args = parse_args([
            OsString::from("--manifest=ancestry.csv"),
            OsString::from("--chain=main"),
            OsString::from("--datadir=/tmp/state"),
            OsString::from("--trace=/tmp/out.trace"),
        ])
        .unwrap();
        assert_eq!(args.mode, Mode::Mainnet);
        assert_eq!(args.manifest, PathBuf::from("ancestry.csv"));

        let args = parse_args([
            OsString::from("--manifest"),
            OsString::from("manifest.tsv"),
            OsString::from("--fixture=fork"),
            OsString::from("--datadir"),
            OsString::from("data"),
            OsString::from("--trace"),
            OsString::from("trace.tsv"),
        ])
        .unwrap();
        assert_eq!(args.mode, Mode::Fixture("fork"));
    }

    #[test]
    fn parses_validation_time() {
        let args = parse_args([
            OsString::from("--manifest=m"),
            OsString::from("--chain=main"),
            OsString::from("--datadir=d"),
            OsString::from("--trace=t"),
            OsString::from("--validation-time=1780000000"),
        ])
        .unwrap();
        assert_eq!(args.validation_time, Some(1_780_000_000));
        let args = parse_args([
            OsString::from("--manifest=m"),
            OsString::from("--chain=main"),
            OsString::from("--datadir=d"),
            OsString::from("--trace=t"),
            OsString::from("--validation-time=now"),
        ])
        .unwrap();
        assert!(args.validation_time.is_some());
        assert!(
            parse_args([
                OsString::from("--manifest=m"),
                OsString::from("--chain=main"),
                OsString::from("--datadir=d"),
                OsString::from("--trace=t"),
                OsString::from("--validation-time=tomorrow"),
            ])
            .is_err()
        );
    }

    #[test]
    fn parses_valid_cases() {
        let input = valid_args("manifest.tsv", "fork", "data", "trace.tsv");
        let args = parse_args(input).expect("valid fork args");
        let expected = Args {
            manifest: PathBuf::from("manifest.tsv"),
            mode: Mode::Fixture("fork"),
            datadir: PathBuf::from("data"),
            trace: PathBuf::from("trace.tsv"),
            validation_time: None,
        };
        assert_eq!(args, expected);

        let reordered_pairs = [
            ("--trace", "t"),
            ("--datadir", "d"),
            ("--case", "order"),
            ("--manifest", "m"),
        ];
        let mut reordered = Vec::with_capacity(8);
        for (flag, val) in reordered_pairs {
            reordered.push(OsString::from(flag));
            reordered.push(OsString::from(val));
        }
        let args = parse_args(reordered).expect("valid order args");
        assert_eq!(args.mode, Mode::Fixture("order"));
    }

    #[test]
    fn rejects_invalid_args() {
        assert!(parse_args(Vec::new()).is_err());

        let mut missing = valid_args("m", "fork", "d", "t");
        missing.truncate(6);
        assert!(parse_args(missing).is_err());

        let mut missing_val = valid_args("m", "fork", "d", "t");
        missing_val.truncate(7);
        assert!(parse_args(missing_val).is_err());

        let mut duplicate = valid_args("m", "fork", "d", "t");
        duplicate.push(OsString::from("--case"));
        duplicate.push(OsString::from("fork"));
        assert!(parse_args(duplicate).is_err());

        let mut conflict = valid_args("m", "fork", "d", "t");
        conflict.push(OsString::from("--chain"));
        conflict.push(OsString::from("main"));
        assert!(parse_args(conflict).is_err());

        let mut unknown = valid_args("m", "fork", "d", "t");
        unknown.push(OsString::from("--extra"));
        assert!(parse_args(unknown).is_err());

        assert!(parse_args(valid_args("m", "other", "d", "t")).is_err());
        assert!(parse_args(valid_args("m", "FORK", "d", "t")).is_err());
        assert!(parse_args(valid_args("", "fork", "d", "t")).is_err());
        assert!(parse_args(valid_args("m", "", "d", "t")).is_err());
        assert!(parse_args(valid_args("m", "fork", "", "t")).is_err());
        assert!(parse_args(valid_args("m", "fork", "d", "")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn preserves_non_utf8_os_paths() {
        use std::os::unix::ffi::OsStringExt;

        let raw = OsString::from_vec(vec![b'p', 0xff]);
        let mut input = valid_args("m", "fork", "d", "t");
        input[1] = raw.clone();
        let args = parse_args(input).expect("non-utf8 path");
        assert_eq!(args.manifest, PathBuf::from(raw));

        let combined = OsString::from_vec(b"--manifest=p\xff".to_vec());
        let args = parse_args([
            combined,
            OsString::from("--chain=main"),
            OsString::from("--datadir=d"),
            OsString::from("--trace=t"),
        ])
        .expect("non-utf8 --flag=value path");
        assert_eq!(
            args.manifest,
            PathBuf::from(OsString::from_vec(vec![b'p', 0xff]))
        );

        let mut bad_case = valid_args("m", "fork", "d", "t");
        bad_case[3] = OsString::from_vec(vec![b'f', 0xff]);
        assert!(parse_args(bad_case).is_err());

        let mut bad_flag = valid_args("m", "fork", "d", "t");
        bad_flag.push(OsString::from_vec(vec![b'-', 0xff]));
        assert!(parse_args(bad_flag).is_err());
    }
}
