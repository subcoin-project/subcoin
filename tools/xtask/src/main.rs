mod adapters;
mod boundaries;
mod coverage;
mod differential;
mod erasure;
#[cfg(target_os = "macos")]
mod evidence;
mod full;
mod history;
#[cfg(target_os = "macos")]
mod inventory;
mod mir;
mod model;
mod records;
mod retention;
#[cfg(target_os = "macos")]
mod rows;
mod rule;
mod verify;

use std::{env, error::Error, process::ExitCode};

const COV: &str = "coverage --neutral spec --cases conformance --profile profiles/rust --scope";

fn run() -> Result<(), Box<dyn Error>> {
    let args = env::args_os()
        .skip(1)
        .map(|a| a.into_string().map_err(|_| "non-utf8 argument"))
        .collect::<Result<Vec<_>, _>>()?;
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    #[cfg(target_os = "macos")]
    if let [
        "check-evidence",
        "--root",
        root,
        "--external",
        external,
        "--sha256",
        expected,
    ] = refs.as_slice()
    {
        return evidence::check(root.as_ref(), external.as_ref(), expected);
    }
    #[cfg(target_os = "macos")]
    if let ["inventory", "--root", root] = refs.as_slice() {
        use std::io::Write;
        std::io::stdout()
            .lock()
            .write_all(&inventory::inventory(root.as_ref())?)?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if let ["inventory", "--root", root, "--sha256", expected] = refs.as_slice() {
        return inventory::verify(root.as_ref(), expected);
    }
    if let [
        "compare-history",
        "--manifest",
        index,
        "--sha256",
        digest,
        "--reference",
        a,
        "--candidate",
        b,
        "--height",
        h,
        "--tip",
        tip,
        "--coins",
        coins,
    ] = refs.as_slice()
    {
        return history::compare(
            index.as_ref(),
            a.as_ref(),
            b.as_ref(),
            digest,
            h.parse()?,
            tip,
            coins.parse()?,
        );
    }
    if let [
        "pack-coins",
        "--base",
        base,
        "--base-height",
        bh,
        "--base-tip",
        bt,
        "--new",
        new,
        "--new-height",
        nh,
        "--new-tip",
        nt,
        "--out",
        out,
    ] = refs.as_slice()
    {
        return retention::cli_pack(
            base.as_ref(),
            bh.parse()?,
            bt,
            new.as_ref(),
            nh.parse()?,
            nt,
            out.as_ref(),
        );
    }
    if let [
        "unpack-coins",
        "--base",
        base,
        "--base-height",
        bh,
        "--delta",
        delta,
        "--new-height",
        nh,
        "--new-tip",
        nt,
        "--compare",
        expected,
    ] = refs.as_slice()
    {
        return retention::cli_unpack_compare(
            base.as_ref(),
            bh.parse()?,
            delta.as_ref(),
            nh.parse()?,
            nt,
            expected.as_ref(),
        );
    }
    if refs == ["q02-cuts"] {
        return retention::cli_q02_cuts();
    }
    if let [
        "compare-coins",
        "--reference",
        a,
        "--candidate",
        b,
        "--height",
        h,
        "--tip",
        t,
    ] = refs.as_slice()
    {
        records::check(a, b, h, t)
    } else if refs == ["boundaries"] {
        boundaries::check()
    } else if refs == ["differential", "--suite", "slice"] {
        differential::check()
    } else if refs == ["differential", "--suite", "chainstate"] {
        differential::recording::check()
    } else if refs == ["faults", "--suite", "storage"] {
        differential::recording::cuts::check()
    } else if let ["storage-child", cut] = refs.as_slice() {
        differential::recording::cuts::child(cut)
    } else if refs == ["model", "--suite", "all"] {
        model::check(false)
    } else if refs == ["model", "--suite", "native"] {
        model::check(true)
    } else if refs == ["verify", "--scope", "slice"] {
        verify::check()
    } else if refs == ["verify", "--scope", "selection"] {
        verify::selection()
    } else if refs == ["verify", "--scope", "fragments"] {
        verify::fragments()
    } else if refs == ["erasure", "--scope", "leaf"] {
        erasure::check()
    } else if refs == ["erasure", "--scope", "native"] {
        erasure::check_native()
    } else if refs == ["check-rule", "U1-FRAME"] {
        rule::check()
    } else if let ["check-rule", rules @ ..] = refs.as_slice() {
        coverage::check()?;
        full::check_rules(rules)
    } else if refs == ["cases", "UTXO-001"] {
        rule::cases()
    } else if let Some((scope, args)) = refs.split_last()
        && args.iter().copied().eq(COV.split(' '))
    {
        match *scope {
            "UTXO-001" => coverage::check(),
            "full" => {
                coverage::check()?;
                full::check()
            }
            _ => Err("invalid coverage scope".into()),
        }
    } else {
        Err("invalid arguments".into())
    }
}

fn main() -> ExitCode {
    if let Err(err) = run() {
        eprintln!("xtask error {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
