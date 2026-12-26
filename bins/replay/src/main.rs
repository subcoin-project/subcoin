use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, PartialEq, Eq)]
struct Args {
    manifest: PathBuf,
    case: &'static str,
    datadir: PathBuf,
    trace: PathBuf,
}

fn take_once(
    slot: &mut Option<OsString>,
    args: &mut impl Iterator<Item = OsString>,
    flag: &str,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate argument: {flag}"));
    }
    let Some(value) = args.next() else {
        return Err(format!("missing value for {flag}"));
    };
    if value.is_empty() {
        return Err(format!("empty value for {flag}"));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Args, String> {
    let mut iter = args.into_iter();
    let mut manifest = None;
    let mut case = None;
    let mut datadir = None;
    let mut trace = None;

    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--manifest") => take_once(&mut manifest, &mut iter, "--manifest")?,
            Some("--case") => take_once(&mut case, &mut iter, "--case")?,
            Some("--datadir") => take_once(&mut datadir, &mut iter, "--datadir")?,
            Some("--trace") => take_once(&mut trace, &mut iter, "--trace")?,
            _ => return Err(format!("unknown argument: {}", arg.to_string_lossy())),
        }
    }

    let manifest = manifest.ok_or_else(|| "missing --manifest".to_string())?;
    let case_raw = case.ok_or_else(|| "missing --case".to_string())?;
    let case = match case_raw.to_str() {
        Some("mainnet") => "mainnet",
        Some("fork") => "fork",
        Some("order") => "order",
        _ => return Err("invalid --case value: expected mainnet, fork or order".to_string()),
    };
    let datadir = datadir.ok_or_else(|| "missing --datadir".to_string())?;
    let trace = trace.ok_or_else(|| "missing --trace".to_string())?;

    Ok(Args {
        manifest: PathBuf::from(manifest),
        case,
        datadir: PathBuf::from(datadir),
        trace: PathBuf::from(trace),
    })
}

fn run(args: impl IntoIterator<Item = OsString>) -> subcoin_node::Result<()> {
    let args = parse_args(args)?;
    if args.case == "mainnet" {
        return subcoin_node::archive::replay(
            &args.manifest,
            &args.datadir,
            &args.trace,
            std::io::stdin().lock(),
        );
    }
    subcoin_node::regtest_fixture::replay(&args.manifest, args.case, &args.datadir, &args.trace)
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
    fn parses_valid_cases() {
        let input = valid_args("manifest.tsv", "fork", "data", "trace.tsv");
        let args = parse_args(input).expect("valid fork args");
        let expected = Args {
            manifest: PathBuf::from("manifest.tsv"),
            case: "fork",
            datadir: PathBuf::from("data"),
            trace: PathBuf::from("trace.tsv"),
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
        assert_eq!(args.case, "order");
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

        let mut unknown = valid_args("m", "fork", "d", "t");
        unknown.push(OsString::from("--extra"));
        assert!(parse_args(unknown).is_err());

        let mut combined = valid_args("m", "fork", "d", "t");
        combined[0] = OsString::from("--manifest=m");
        assert!(parse_args(combined).is_err());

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

        let mut bad_case = valid_args("m", "fork", "d", "t");
        bad_case[3] = OsString::from_vec(vec![b'f', 0xff]);
        assert!(parse_args(bad_case).is_err());

        let mut bad_flag = valid_args("m", "fork", "d", "t");
        bad_flag.push(OsString::from_vec(vec![b'-', 0xff]));
        assert!(parse_args(bad_flag).is_err());
    }
}
