use std::fs::{self, File};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};

const FORBIDDEN_PORTS: [u16; 4] = [8332, 8333, 18443, 18444];
const PRUNE_RETAIN: &str = "288";
const MAX_PROFILE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub datadir: PathBuf,
    pub peers: Vec<SocketAddr>,
    pub serve_peer: Option<SocketAddr>,
    pub history: Option<SocketAddr>,
    pub rpc: Option<SocketAddr>,
    pub prune: bool,
}

pub(crate) fn parse(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut args = args.peekable();
    if args.peek().is_some_and(|s| s == "--config") {
        args.next();
        let path = args.next().ok_or("missing --config path")?;
        if args.next().is_some() {
            return Err("--config must be used alone".into());
        }
        let path = parse_path("--config", &path)?;
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > MAX_PROFILE_BYTES as u64 {
            return Err("expected a regular config file of at most 4096 bytes".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut text = String::new();
        file.take(MAX_PROFILE_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() as u64 != meta.len() {
            return Err("config length changed".into());
        }
        return profile(&text);
    }
    let (mut datadir, mut history, mut rpc, mut prune) = (None, None, None, None);
    let mut peers = Vec::new();
    let mut serve_peer = None;
    while let Some(flag) = args.next() {
        let mut val = || {
            args.next()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag.as_str() {
            "--datadir" => set_once(&mut datadir, &flag, parse_path(&flag, &val()?)?)?,
            "--regtest-peer" => {
                let addr = parse_addr(&flag, &val()?, false)?;
                if peers.len() == 8 || peers.contains(&addr) {
                    return Err("expected at most eight distinct regtest peers".into());
                }
                peers.push(addr);
            }
            "--regtest-serve-peer" => {
                set_once(&mut serve_peer, &flag, parse_addr(&flag, &val()?, false)?)?
            }
            "--regtest-history-peer" => {
                set_once(&mut history, &flag, parse_addr(&flag, &val()?, false)?)?
            }
            "--rpc-bind" => set_once(&mut rpc, &flag, parse_addr(&flag, &val()?, true)?)?,
            "--prune-retain" => set_once(&mut prune, &flag, parse_prune_cli(&val()?)?)?,
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }
    finish(
        datadir.ok_or("missing required --datadir")?,
        peers,
        serve_peer,
        history,
        rpc,
        prune.unwrap_or(false),
    )
}

// The local kit has one network, transport, clock and set of queue bounds.
const LOCAL: &str = "version=1\nnetwork=regtest\nrules=regtest-v31\nclock=system\ntransport=v1\nrpc_workers=2\njobs=3\n";

fn profile(text: &str) -> Result<Config, String> {
    let mut rest = text
        .strip_prefix(LOCAL)
        .ok_or("unsupported local profile")?;
    let mut value = |field: &str| {
        let (line, tail) = rest.split_once('\n').ok_or("missing config line")?;
        rest = tail;
        line.strip_prefix(field)
            .ok_or_else(|| format!("expected {field}"))
    };
    let dir = parse_path("datadir", value("datadir=")?)?;
    let peer = parse_opt_addr("peer", value("peer=")?, false)?;
    let history = parse_opt_addr("history_peer", value("history_peer=")?, false)?;
    let rpc = parse_opt_addr("rpc_bind", value("rpc_bind=")?, true)?;
    let depth = value("prune_retain=")?;
    let prune = depth != "off" && parse_prune_cli(depth)?;
    if !rest.is_empty() {
        return Err("extra config lines".into());
    }
    finish(dir, peer.into_iter().collect(), None, history, rpc, prune)
}

fn finish(
    datadir: PathBuf,
    peers: Vec<SocketAddr>,
    serve_peer: Option<SocketAddr>,
    history: Option<SocketAddr>,
    rpc: Option<SocketAddr>,
    prune: bool,
) -> Result<Config, String> {
    if peers.len() + usize::from(history.is_some()) + usize::from(serve_peer.is_some()) > 8 {
        return Err("at most eight private peer sessions".into());
    }
    if let Some(addr) = serve_peer
        && (rpc.is_none() || rpc == Some(addr) || history == Some(addr) || peers.contains(&addr))
    {
        return Err("serving requires RPC and a distinct private peer".into());
    }
    if prune && history.is_none() {
        return Err("pruning requires --regtest-history-peer for restart recovery".into());
    }
    if rpc.is_some_and(|addr| peers.contains(&addr)) {
        return Err("peer and rpc addresses must differ".to_owned());
    }
    if rpc.is_some() && rpc == history {
        return Err("history peer and rpc addresses must differ".to_owned());
    }
    Ok(Config {
        datadir,
        peers,
        serve_peer,
        history,
        rpc,
        prune,
    })
}

fn set_once<T>(slot: &mut Option<T>, label: &str, value: T) -> Result<(), String> {
    if slot.replace(value).is_some() {
        Err(format!("duplicate {label}"))
    } else {
        Ok(())
    }
}

fn parse_path(label: &str, raw: &str) -> Result<PathBuf, String> {
    let p = Path::new(raw);
    let ok = !raw.contains(['\0', '\r', '\n'])
        && p.is_absolute()
        && p.components().any(|c| matches!(c, Component::Normal(_)))
        && !p.components().any(|c| matches!(c, Component::ParentDir));
    ok.then(|| p.to_path_buf())
        .ok_or_else(|| format!("invalid {label} path: {raw}"))
}

fn parse_addr(label: &str, raw: &str, allow_zero: bool) -> Result<SocketAddr, String> {
    let addr: SocketAddr = raw.parse().map_err(|_| format!("invalid {label}: {raw}"))?;
    if !addr.ip().is_loopback() {
        return Err(format!("{label} must be loopback: {raw}"));
    }
    if (!allow_zero && addr.port() == 0) || FORBIDDEN_PORTS.contains(&addr.port()) {
        return Err(format!("forbidden {label} port: {}", addr.port()));
    }
    Ok(addr)
}

fn parse_opt_addr(label: &str, raw: &str, allow_zero: bool) -> Result<Option<SocketAddr>, String> {
    if raw == "off" {
        Ok(None)
    } else {
        parse_addr(label, raw, allow_zero).map(Some)
    }
}

fn parse_prune_cli(raw: &str) -> Result<bool, String> {
    (raw == PRUNE_RETAIN)
        .then_some(true)
        .ok_or_else(|| format!("invalid --prune-retain: {raw} (expected {PRUNE_RETAIN})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(args: &[&str]) -> Result<Config, String> {
        parse(args.iter().map(|s| (*s).to_owned()))
    }
    #[test]
    fn serve_only_on_explicit_distinct_loopback_session() {
        let base = [
            "--datadir",
            "/tmp/sc",
            "--regtest-serve-peer",
            "127.0.0.1:22000",
        ];
        assert!(run(&base).is_err());
        let args = [base.as_slice(), &["--rpc-bind", "127.0.0.1:0"]].concat();
        assert_eq!(
            run(&args).unwrap().serve_peer,
            Some("127.0.0.1:22000".parse().unwrap())
        );
        for flag in [
            "--regtest-serve-peer",
            "--regtest-peer",
            "--regtest-history-peer",
        ] {
            assert!(run(&[args.as_slice(), &[flag, "127.0.0.1:22000"]].concat()).is_err());
        }
        for bad in [
            "127.0.0.1:0",
            "127.0.0.1:8333",
            "[::]:22000",
            "10.1.1.1:22000",
        ] {
            let mut attempt = args.clone();
            attempt[3] = bad;
            assert!(run(&attempt).is_err());
        }
        let addrs: Vec<_> = (1..=8).map(|i| format!("127.0.0.1:2210{i}")).collect();
        let mut many = args;
        for a in &addrs {
            many.extend(["--regtest-peer", a]);
        }
        assert!(run(&many).is_err());
        assert!(run(&many[..many.len() - 2]).is_ok());
    }
    #[test]
    fn valid_cases() {
        type Case<'a> = (&'a [&'a str], &'a str, Option<&'a str>, Option<&'a str>);
        let cases: &[Case<'_>] = &[
            (&["--datadir", "/tmp/sc"], "/tmp/sc", None, None),
            (
                &[
                    "--rpc-bind",
                    "127.0.0.1:0",
                    "--datadir",
                    "/tmp/sc",
                    "--regtest-peer",
                    "127.0.0.1:19444",
                ],
                "/tmp/sc",
                Some("127.0.0.1:19444"),
                Some("127.0.0.1:0"),
            ),
            (
                &[
                    "--datadir",
                    "/tmp/sc",
                    "--regtest-peer",
                    "[::1]:19444",
                    "--rpc-bind",
                    "[::1]:19445",
                ],
                "/tmp/sc",
                Some("[::1]:19444"),
                Some("[::1]:19445"),
            ),
            (
                &["--datadir", "/tmp/sc", "--rpc-bind", "[::1]:0"],
                "/tmp/sc",
                None,
                Some("[::1]:0"),
            ),
        ];
        for &(args, dir, peer, rpc) in cases {
            assert_eq!(
                run(args),
                Ok(Config {
                    datadir: dir.into(),
                    serve_peer: None,
                    history: None,
                    prune: false,
                    peers: peer.into_iter().map(|s| s.parse().unwrap()).collect(),
                    rpc: rpc.map(|s| s.parse().unwrap())
                })
            );
        }
    }
    #[test]
    fn configured_peers_are_ordered_distinct_and_bounded() {
        let mut args = vec!["--datadir".to_owned(), "/tmp/sc".to_owned()];
        for i in 1..=8 {
            args.extend([
                "--regtest-peer".to_owned(),
                format!("127.0.0.1:{}", 19400 + i),
            ]);
        }
        let cfg = parse(args.clone().into_iter()).unwrap();
        assert_eq!(
            cfg.peers.iter().map(SocketAddr::port).collect::<Vec<_>>(),
            (19401..=19408).collect::<Vec<_>>()
        );
        for (flag, addr) in [
            ("--regtest-peer", "127.0.0.1:19409"),
            ("--rpc-bind", "127.0.0.1:19408"),
        ] {
            assert!(
                parse(
                    args.clone()
                        .into_iter()
                        .chain([flag.to_owned(), addr.to_owned()])
                )
                .is_err()
            );
        }
    }

    #[test]
    fn rejected_cases() {
        let raw: &[&[&str]] = &[
            &[],
            &["--rpc-bind", "127.0.0.1:19445"],
            &["--datadir"],
            &["--datadir=/tmp/sc"],
            &["--datadir", ""],
            &["--datadir", "rel/dir"],
            &["--datadir", "/"],
            &["--datadir", "/tmp/../a"],
            &["--datadir", "/tmp/a\0b"],
            &["--datadir", "/tmp/a", "--datadir", "/tmp/b"],
        ];
        let tail: &[&[&str]] = &[
            &["--regtest-peer"],
            &["--rpc-bind"],
            &["--mainnet"],
            &["extra"],
            &[
                "--regtest-peer",
                "127.0.0.1:19444",
                "--regtest-peer",
                "127.0.0.1:19444",
            ],
            &[
                "--rpc-bind",
                "127.0.0.1:19444",
                "--rpc-bind",
                "127.0.0.1:19445",
            ],
            &["--regtest-peer", "localhost:19444"],
            &["--rpc-bind", "localhost:19445"],
            &["--regtest-peer", "192.168.1.1:19444"],
            &["--rpc-bind", "0.0.0.0:19445"],
            &["--rpc-bind", "[::]:19445"],
            &["--rpc-bind", "[::ffff:127.0.0.1]:19445"],
            &["--regtest-peer", "127.0.0.1:0"],
            &["--regtest-peer", "[::1]:0"],
            &[
                "--regtest-peer",
                "127.0.0.1:19444",
                "--rpc-bind",
                "127.0.0.1:19444",
            ],
            &["--regtest-peer", "[::1]:19444", "--rpc-bind", "[::1]:19444"],
        ];
        for args in raw {
            assert!(run(args).is_err(), "{args:?}");
        }
        for extra in tail {
            assert!(
                run(&[&["--datadir", "/tmp/sc"][..], *extra].concat()).is_err(),
                "{extra:?}"
            );
        }
        for flag in ["--regtest-peer", "--regtest-history-peer", "--rpc-bind"] {
            for port in FORBIDDEN_PORTS {
                for host in ["127.0.0.1", "[::1]"] {
                    assert!(
                        run(&["--datadir", "/tmp/sc", flag, &format!("{host}:{port}")]).is_err()
                    );
                }
            }
        }
    }

    #[test]
    fn profile_matches_cli_and_rejects_drift() {
        let cfg = format!(
            "{LOCAL}datadir=/tmp/sc\npeer=off\nhistory_peer=127.0.0.1:19444\nrpc_bind=off\nprune_retain=288\n"
        );
        let got = profile(&cfg).unwrap();
        assert_eq!(
            got,
            run(&[
                "--datadir",
                "/tmp/sc",
                "--regtest-history-peer",
                "127.0.0.1:19444",
                "--prune-retain",
                "288"
            ])
            .unwrap()
        );
        assert!(got.prune && got.history.is_some() && got.peers.is_empty());
        for bad in [
            cfg.replace("jobs=3", "jobs=4"),
            cfg.replace("regtest", "mainnet"),
            cfg.replace("=288", "=287"),
            cfg.replace("history_peer=127.0.0.1:19444", "history_peer=off"),
            cfg.replace("127.0.0.1", "192.0.2.4"),
            cfg.replace("rpc_bind=off", "rpc_bind=127.0.0.1:19444"),
            cfg.replace("peer=off\n", ""),
            cfg.replace('\n', "\r\n"),
            format!("{cfg}peer=off\n"),
        ] {
            assert!(profile(&bad).is_err());
        }
        assert!(run(&["--config", "/tmp/profile", "--prune-retain", "288"]).is_err());
        assert!(run(&["--datadir", "/tmp/sc", "--prune-retain", "288"]).is_err());
    }
}
