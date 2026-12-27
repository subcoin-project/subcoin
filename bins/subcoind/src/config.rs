use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use subcoin_p2p::session::Network;

const FORBIDDEN_PORTS: [u16; 4] = [8332, 8333, 18443, 18444];
const PRUNE_RETAIN: &str = "288";
const MAX_PROFILE_BYTES: usize = 4096;

pub(crate) const USAGE: &str = "\
Usage: subcoind --datadir <DIR> [OPTIONS]
       subcoind --config <FILE>

Options:
  --datadir <DIR>             Exclusive absolute data directory (required)
  --chain <regtest|mainnet>   Chain selection (default: regtest)
  --connect <ADDR>            Outbound peer (repeatable, max 8; alias: --peer)
                              Loopback only on regtest; any nonzero port on mainnet
  --history-peer <ADDR>       Loopback history peer for pruned recovery
  --serve-peer <ADDR>         Loopback peer for serving retained blocks (requires --rpc-bind)
  --rpc-bind <ADDR>           Loopback NDJSON LOCAL-RPC bind address (port 0 allowed)
                              Passing --rpc-bind keeps subcoind running continuously after
                              startup sync (serving RPC and refreshing peers); without it,
                              subcoind exits after startup sync.
  --prune-retain <288>        Enable pruning with 288-block retention floor
  --no-dns-seeds              Disable mainnet DNS seed discovery (mainnet only)
  --ibd-cache                 Buffered IBD: checkpoint dirty UTXOs periodically
  --config <FILE>             Read key=value configuration file (must be used alone)
  -h, --help                  Print this help text and exit
  -V, --version               Print version and exit
";

pub(crate) const VERSION: &str = concat!("subcoind ", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub datadir: PathBuf,
    pub network: Network,
    pub peers: Vec<SocketAddr>,
    pub serve_peer: Option<SocketAddr>,
    pub history: Option<SocketAddr>,
    pub rpc: Option<SocketAddr>,
    pub prune: bool,
    pub dns_seeds: bool,
    pub ibd_cache: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliAction {
    Run(Config),
    Help,
    Version,
}

fn split_flag(raw: &str) -> (&str, Option<&str>) {
    if raw.starts_with("--")
        && let Some((flag, val)) = raw.split_once('=')
    {
        return (flag, Some(val));
    }
    (raw, None)
}

pub(crate) fn parse_cli(args: impl Iterator<Item = String>) -> Result<CliAction, String> {
    let raw: Vec<String> = args.collect();
    if raw.len() == 1 {
        match raw[0].as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            _ => {}
        }
    }
    parse(raw.into_iter()).map(CliAction::Run)
}

pub(crate) fn parse(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut args = args.peekable();
    if let Some(first) = args.peek() {
        let (flag, inline) = split_flag(first);
        if flag == "--config" {
            let inline = inline.map(str::to_owned);
            args.next();
            let path = match inline {
                Some(v) => v,
                None => args.next().ok_or("missing --config path")?,
            };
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
    }
    let (mut datadir, mut chain, mut history, mut rpc, mut prune) = (None, None, None, None, None);
    let mut no_dns_seeds = false;
    let mut ibd_cache = false;
    let mut peers = Vec::new();
    let mut serve_peer = None;
    while let Some(raw_flag) = args.next() {
        let (flag_name, inline) = split_flag(&raw_flag);
        let flag = flag_name.to_owned();
        let inline = inline.map(str::to_owned);
        let val = || match inline {
            Some(v) => Ok(v),
            None => args
                .next()
                .ok_or_else(|| format!("missing value for {flag}")),
        };
        match flag.as_str() {
            "--datadir" => set_once(&mut datadir, &flag, parse_path(&flag, &val()?)?)?,
            "--chain" => {
                let c = val()?;
                let network = match c.as_str() {
                    "regtest" => Network::Regtest,
                    "mainnet" => Network::Mainnet,
                    _ => {
                        return Err(format!(
                            "unsupported --chain: {c} (expected regtest or mainnet)"
                        ));
                    }
                };
                set_once(&mut chain, &flag, network)?;
            }
            "--connect" | "--peer" | "--regtest-peer" => {
                let addr = parse_addr_raw(&flag, &val()?)?;
                if peers.len() == 8 || peers.contains(&addr) {
                    return Err("expected at most eight distinct peers".into());
                }
                peers.push(addr);
            }
            "--serve-peer" | "--regtest-serve-peer" => {
                set_once(&mut serve_peer, &flag, parse_addr_raw(&flag, &val()?)?)?
            }
            "--history-peer" | "--regtest-history-peer" => {
                set_once(&mut history, &flag, parse_addr_raw(&flag, &val()?)?)?
            }
            "--rpc-bind" => set_once(&mut rpc, &flag, parse_addr_raw(&flag, &val()?)?)?,
            "--prune-retain" => set_once(&mut prune, &flag, parse_prune_cli(&val()?)?)?,
            "--no-dns-seeds" => no_dns_seeds = true,
            "--ibd-cache" => ibd_cache = true,
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }
    let network = chain.unwrap_or(Network::Regtest);
    if no_dns_seeds && network == Network::Regtest {
        return Err("--no-dns-seeds is only supported on mainnet".into());
    }
    let dns_seeds = network == Network::Mainnet && peers.is_empty() && !no_dns_seeds;
    finish(Config {
        datadir: datadir.ok_or("missing required --datadir")?,
        network,
        peers,
        serve_peer,
        history,
        rpc,
        prune: prune.unwrap_or(false),
        dns_seeds,
        ibd_cache,
    })
}

const REQUIRED_FIXED: [(&str, &str); 5] = [
    ("version", "1"),
    ("clock", "system"),
    ("transport", "v1"),
    ("rpc_workers", "2"),
    ("jobs", "3"),
];

fn profile(text: &str) -> Result<Config, String> {
    if text.contains('\r') || (!text.is_empty() && !text.ends_with('\n')) {
        return Err("config must use LF line endings".into());
    }
    let mut map: BTreeMap<&str, &str> = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("malformed config line: {line}"))?;
        if map.insert(k, v).is_some() {
            return Err(format!("duplicate config key: {k}"));
        }
    }
    for (k, want) in REQUIRED_FIXED {
        match map.remove(k) {
            Some(v) if v == want => {}
            _ => return Err("unsupported local profile".into()),
        }
    }
    let mut take = |key: &str| {
        map.remove(key)
            .ok_or_else(|| format!("missing config key: {key}"))
    };
    let network = match (take("network")?, take("rules")?) {
        ("regtest", "regtest-v31") => Network::Regtest,
        ("mainnet", "mainnet-v31") => Network::Mainnet,
        _ => return Err("unsupported local profile".into()),
    };
    let dir = parse_path("datadir", take("datadir")?)?;
    let peer = parse_opt_addr_raw("peer", take("peer")?)?;
    let history = parse_opt_addr_raw("history_peer", take("history_peer")?)?;
    let rpc = parse_opt_addr_raw("rpc_bind", take("rpc_bind")?)?;
    let depth = take("prune_retain")?;
    let prune = depth != "off" && parse_prune_cli(depth)?;
    if !map.is_empty() {
        return Err("extra config lines".into());
    }
    finish(Config {
        datadir: dir,
        network,
        peers: peer.into_iter().collect(),
        serve_peer: None,
        history,
        rpc,
        prune,
        dns_seeds: false,
        ibd_cache: false,
    })
}

fn finish(cfg: Config) -> Result<Config, String> {
    if cfg.ibd_cache && cfg.history.is_some() {
        return Err("--ibd-cache cannot be combined with --history-peer".into());
    }
    if cfg.serve_peer.is_some() && cfg.network == Network::Mainnet {
        return Err("--serve-peer is only supported on regtest".into());
    }
    for addr in &cfg.peers {
        validate_connect_addr(cfg.network, *addr)?;
    }
    if let Some(addr) = cfg.serve_peer {
        validate_strict_addr("serve peer", addr, false)?;
    }
    if let Some(addr) = cfg.history {
        validate_strict_addr("history peer", addr, false)?;
    }
    if let Some(addr) = cfg.rpc {
        validate_strict_addr("rpc bind", addr, true)?;
    }
    if cfg.peers.len() + usize::from(cfg.history.is_some()) + usize::from(cfg.serve_peer.is_some())
        > 8
    {
        return Err("at most eight private peer sessions".into());
    }
    if let Some(addr) = cfg.serve_peer
        && (cfg.rpc.is_none()
            || cfg.rpc == Some(addr)
            || cfg.history == Some(addr)
            || cfg.peers.contains(&addr))
    {
        return Err("serving requires RPC and a distinct private peer".into());
    }
    if cfg.prune && cfg.history.is_none() {
        return Err("pruning requires --history-peer for restart recovery".into());
    }
    if cfg.rpc.is_some_and(|addr| cfg.peers.contains(&addr)) {
        return Err("peer and rpc addresses must differ".to_owned());
    }
    if cfg.rpc.is_some() && cfg.rpc == cfg.history {
        return Err("history peer and rpc addresses must differ".to_owned());
    }
    Ok(cfg)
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

fn parse_addr_raw(label: &str, raw: &str) -> Result<SocketAddr, String> {
    raw.parse().map_err(|_| format!("invalid {label}: {raw}"))
}

fn parse_opt_addr_raw(label: &str, raw: &str) -> Result<Option<SocketAddr>, String> {
    if raw == "off" {
        Ok(None)
    } else {
        parse_addr_raw(label, raw).map(Some)
    }
}

fn validate_connect_addr(network: Network, addr: SocketAddr) -> Result<(), String> {
    if addr.port() == 0 {
        return Err("forbidden connect port: 0".into());
    }
    if network == Network::Regtest {
        validate_strict_addr("connect", addr, false)?;
    }
    Ok(())
}

fn validate_strict_addr(label: &str, addr: SocketAddr, allow_zero: bool) -> Result<(), String> {
    if !addr.ip().is_loopback() {
        return Err(format!("{label} must be loopback"));
    }
    if (!allow_zero && addr.port() == 0) || FORBIDDEN_PORTS.contains(&addr.port()) {
        return Err(format!("forbidden {label} port: {}", addr.port()));
    }
    Ok(())
}

fn parse_prune_cli(raw: &str) -> Result<bool, String> {
    (raw == PRUNE_RETAIN)
        .then_some(true)
        .ok_or_else(|| format!("invalid --prune-retain: {raw} (expected {PRUNE_RETAIN})"))
}

#[cfg(test)]
mod tests {
    use super::*;
    const LOCAL: &str = "version=1\nnetwork=regtest\nrules=regtest-v31\nclock=system\ntransport=v1\nrpc_workers=2\njobs=3\n";

    fn run(args: &[&str]) -> Result<Config, String> {
        parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn help_version_and_idiomatic_flags() {
        assert_eq!(
            parse_cli(["--help".to_owned()].into_iter()),
            Ok(CliAction::Help)
        );
        assert_eq!(
            parse_cli(["-h".to_owned()].into_iter()),
            Ok(CliAction::Help)
        );
        assert_eq!(
            parse_cli(["--version".to_owned()].into_iter()),
            Ok(CliAction::Version)
        );
        assert_eq!(
            parse_cli(["-V".to_owned()].into_iter()),
            Ok(CliAction::Version)
        );

        let cfg = run(&[
            "--chain=regtest",
            "--datadir=/tmp/sc",
            "--connect=127.0.0.1:19444",
            "--history-peer=127.0.0.1:19445",
            "--rpc-bind=127.0.0.1:19332",
            "--prune-retain=288",
        ])
        .unwrap();
        assert_eq!(cfg.datadir, PathBuf::from("/tmp/sc"));
        assert_eq!(cfg.peers, vec!["127.0.0.1:19444".parse().unwrap()]);
        assert_eq!(cfg.history, Some("127.0.0.1:19445".parse().unwrap()));
        assert_eq!(cfg.rpc, Some("127.0.0.1:19332".parse().unwrap()));
        assert!(cfg.prune);

        assert!(run(&["--datadir", "/tmp/sc", "--chain", "main"]).is_err());
    }

    #[test]
    fn serve_only_on_explicit_distinct_loopback_session() {
        let base = ["--datadir", "/tmp/sc", "--serve-peer", "127.0.0.1:22000"];
        assert!(run(&base).is_err());
        let args = [base.as_slice(), &["--rpc-bind", "127.0.0.1:0"]].concat();
        assert_eq!(
            run(&args).unwrap().serve_peer,
            Some("127.0.0.1:22000".parse().unwrap())
        );
        for flag in [
            "--serve-peer",
            "--regtest-serve-peer",
            "--connect",
            "--regtest-peer",
            "--history-peer",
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
            many.extend(["--connect", a]);
        }
        assert!(run(&many).is_err());
        assert!(run(&many[..many.len() - 2]).is_ok());
    }

    #[test]
    fn valid_cases() {
        type Case<'a> = (&'a [&'a str], &'a str, Option<&'a str>, Option<&'a str>);
        let cases: &[Case<'_>] = &[
            (&["--datadir", "/tmp/sc"], "/tmp/sc", None, None),
            (&["--datadir=/tmp/sc"], "/tmp/sc", None, None),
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
                    "--connect",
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
                    network: Network::Regtest,
                    serve_peer: None,
                    history: None,
                    prune: false,
                    dns_seeds: false,
                    ibd_cache: false,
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
            args.extend(["--connect".to_owned(), format!("127.0.0.1:{}", 19400 + i)]);
        }
        let cfg = parse(args.clone().into_iter()).unwrap();
        assert_eq!(
            cfg.peers.iter().map(SocketAddr::port).collect::<Vec<_>>(),
            (19401..=19408).collect::<Vec<_>>()
        );
        for (flag, addr) in [
            ("--connect", "127.0.0.1:19409"),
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
            &["--datadir="],
            &["--datadir", ""],
            &["--datadir", "rel/dir"],
            &["--datadir", "/"],
            &["--datadir", "/tmp/../a"],
            &["--datadir", "/tmp/a\0b"],
            &["--datadir", "/tmp/a", "--datadir", "/tmp/b"],
        ];
        let tail: &[&[&str]] = &[
            &["--connect"],
            &["--rpc-bind"],
            &["--mainnet"],
            &["extra"],
            &[
                "--connect",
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
            &["--connect", "localhost:19444"],
            &["--rpc-bind", "localhost:19445"],
            &["--connect", "192.168.1.1:19444"],
            &["--rpc-bind", "0.0.0.0:19445"],
            &["--rpc-bind", "[::]:19445"],
            &["--rpc-bind", "[::ffff:127.0.0.1]:19445"],
            &["--connect", "127.0.0.1:0"],
            &["--connect", "[::1]:0"],
            &[
                "--connect",
                "127.0.0.1:19444",
                "--rpc-bind",
                "127.0.0.1:19444",
            ],
            &["--connect", "[::1]:19444", "--rpc-bind", "[::1]:19444"],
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
        for flag in [
            "--connect",
            "--history-peer",
            "--regtest-peer",
            "--regtest-history-peer",
            "--rpc-bind",
        ] {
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
    fn profile_matches_cli_allows_reordering_and_rejects_drift() {
        let cfg = format!(
            "{LOCAL}datadir=/tmp/sc\npeer=off\nhistory_peer=127.0.0.1:19444\nrpc_bind=off\nprune_retain=288\n"
        );
        let got = profile(&cfg).unwrap();
        assert_eq!(
            got,
            run(&[
                "--datadir",
                "/tmp/sc",
                "--history-peer",
                "127.0.0.1:19444",
                "--prune-retain",
                "288"
            ])
            .unwrap()
        );
        // Reordered keys with comments and blank lines produce the same Config.
        let reordered = "\
# local regtest config
prune_retain=288
datadir=/tmp/sc

jobs=3
rpc_workers=2
transport=v1
clock=system
rules=regtest-v31
network=regtest
version=1
rpc_bind=off
history_peer=127.0.0.1:19444
peer=off
";
        assert_eq!(profile(reordered).unwrap(), got);
        assert!(got.prune && got.history.is_some() && got.peers.is_empty());
        for bad in [
            cfg.replace("jobs=3", "jobs=4"),
            cfg.replace("network=regtest", "network=mainnet"),
            cfg.replace("=288", "=287"),
            cfg.replace("history_peer=127.0.0.1:19444", "history_peer=off"),
            cfg.replace("127.0.0.1", "192.0.2.4"),
            cfg.replace("rpc_bind=off", "rpc_bind=127.0.0.1:19444"),
            cfg.replace("peer=off\n", ""),
            cfg.replace('\n', "\r\n"),
            format!("{cfg}peer=off\n"),
            format!("{cfg}unknown=1\n"),
        ] {
            assert!(profile(&bad).is_err(), "{bad:?}");
        }
        assert!(run(&["--config", "/tmp/profile", "--prune-retain", "288"]).is_err());
        assert!(run(&["--datadir", "/tmp/sc", "--prune-retain", "288"]).is_err());
    }

    #[test]
    fn mainnet_dns_seeds_default_and_overrides() {
        assert!(
            run(&["--chain", "mainnet", "--datadir", "/tmp/sc"])
                .unwrap()
                .dns_seeds
        );
        assert!(
            !run(&[
                "--chain",
                "mainnet",
                "--datadir",
                "/tmp/sc",
                "--connect",
                "1.2.3.4:8333",
            ])
            .unwrap()
            .dns_seeds
        );
        assert!(
            !run(&[
                "--chain",
                "mainnet",
                "--datadir",
                "/tmp/sc",
                "--no-dns-seeds",
            ])
            .unwrap()
            .dns_seeds
        );
        assert!(!run(&["--datadir", "/tmp/sc"]).unwrap().dns_seeds);
        assert!(run(&["--datadir", "/tmp/sc", "--no-dns-seeds"]).is_err());
    }

    #[test]
    fn ibd_cache_flag_rejects_history_peer() {
        assert!(
            run(&["--chain", "mainnet", "--datadir", "/tmp/sc", "--ibd-cache"])
                .unwrap()
                .ibd_cache
        );
        assert!(
            run(&["--datadir", "/tmp/sc", "--ibd-cache"])
                .unwrap()
                .ibd_cache
        );
        assert!(!run(&["--datadir", "/tmp/sc"]).unwrap().ibd_cache);
        assert!(
            run(&[
                "--datadir",
                "/tmp/sc",
                "--ibd-cache",
                "--history-peer",
                "127.0.0.1:19444",
            ])
            .is_err()
        );
    }

    #[test]
    fn mainnet_rejects_serve_peer() {
        assert_eq!(
            run(&[
                "--chain",
                "mainnet",
                "--datadir",
                "/tmp/sc",
                "--serve-peer",
                "127.0.0.1:22000",
                "--rpc-bind",
                "127.0.0.1:0",
            ]),
            Err("--serve-peer is only supported on regtest".into())
        );
    }

    #[test]
    fn mainnet_chain_allows_remote_connect_and_keeps_rpc_loopback() {
        let cfg = run(&[
            "--chain",
            "mainnet",
            "--datadir",
            "/tmp/sc",
            "--connect",
            "127.0.0.1:8333",
            "--connect",
            "192.0.2.4:8333",
        ])
        .unwrap();
        assert_eq!(cfg.network, Network::Mainnet);
        assert_eq!(cfg.peers.len(), 2);
        assert!(
            run(&[
                "--chain",
                "mainnet",
                "--datadir",
                "/tmp/sc",
                "--connect",
                "127.0.0.1:0"
            ])
            .is_err()
        );
        assert!(
            run(&[
                "--chain",
                "mainnet",
                "--datadir",
                "/tmp/sc",
                "--rpc-bind",
                "0.0.0.0:9999",
            ])
            .is_err()
        );
        assert!(
            run(&[
                "--chain",
                "mainnet",
                "--datadir",
                "/tmp/sc",
                "--rpc-bind",
                "127.0.0.1:8333",
            ])
            .is_err()
        );
        assert!(
            run(&[
                "--chain",
                "regtest",
                "--datadir",
                "/tmp/sc",
                "--connect",
                "127.0.0.1:8333"
            ])
            .is_err()
        );
        assert!(
            run(&[
                "--chain",
                "regtest",
                "--datadir",
                "/tmp/sc",
                "--connect",
                "192.0.2.4:8333"
            ])
            .is_err()
        );
    }

    #[test]
    fn mainnet_profile_requires_matching_rules() {
        let mainnet = "version=1\nnetwork=mainnet\nrules=mainnet-v31\nclock=system\ntransport=v1\nrpc_workers=2\njobs=3\ndatadir=/tmp/sc\npeer=192.0.2.4:8333\nhistory_peer=off\nrpc_bind=off\nprune_retain=off\n";
        assert_eq!(profile(mainnet).unwrap().network, Network::Mainnet);
        assert!(profile(&mainnet.replace("rules=mainnet-v31", "rules=regtest-v31")).is_err());
        assert!(profile(&mainnet.replace("network=mainnet", "network=regtest")).is_err());
    }
}
