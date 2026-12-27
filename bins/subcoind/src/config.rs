use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use subcoin_p2p::session::Network;

const FORBIDDEN_PORTS: [u16; 4] = [8332, 8333, 18443, 18444];
const MIN_PRUNE_RETAIN: u32 = 288;
const MIN_PRUNE_TARGET_MIB: u64 = 550;
const MIN_FREE_MIB_FLOOR: u64 = 64;
const DEFAULT_MIN_FREE_MIB: u64 = 512;
const MIN_DBCACHE_MIB: u64 = 32;
const DEFAULT_DBCACHE_MIB: u64 = 1024;
const DEFAULT_RPC_WORKERS: usize = 2;
const MAX_RPC_WORKERS: usize = 16;
const DEFAULT_JOBS: usize = 3;
const MAX_JOBS: usize = 64;
const MAX_PROFILE_BYTES: usize = 16_384;

pub(crate) const USAGE: &str = "\
Usage: subcoind --datadir <DIR> [OPTIONS]
       subcoind --config <FILE> [OVERRIDE OPTIONS]

Options:
  --config <FILE>             Read key=value configuration file (CLI flags override)
  --datadir <DIR>             Exclusive absolute data directory (required)
  --chain <regtest|mainnet>   Chain selection (default: regtest)
  --connect <ADDR>            Outbound peer (repeatable, max 8; alias: --peer)
                              Loopback only on regtest; any nonzero port on mainnet
  --history-peer <ADDR>       Explicit history peer for deep reorgs below prune floor
  --serve-peer <ADDR>         Loopback peer for serving retained blocks (regtest, requires --rpc-bind)
  --rpc-bind <ADDR>           Loopback NDJSON LOCAL-RPC bind address (port 0 allowed)
  --prune-retain <N>          Enable pruning keeping at least N recent blocks (N >= 288)
  --prune-target-mib <N>      Enable pruning targeting at most N MiB of block storage (N >= 550)
  --min-free-mib <N>          Low-disk safety watermark in MiB (default: 512, min: 64)
  --dbcache <MiB>             UTXO cache memory budget in MiB (default: 1024, min: 32)
  --no-dns-seeds              Disable mainnet DNS seed discovery (mainnet only)
  --ibd-cache                 Buffered IBD: checkpoint dirty UTXOs periodically
  --oneshot                   Exit cleanly after initial sync instead of running continuously
  --reindex                   Run full PRAGMA integrity_check and active chain verification on open
  --rpc-workers <N>           Loopback RPC worker threads (default: 2, range: 1..=16)
  --jobs <N>                  Validation worker concurrency hint (default: 3, range: 1..=64)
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
    pub prune_retain: u32,
    pub prune_target_mib: Option<u64>,
    pub min_free_mib: u64,
    pub dbcache_mib: u64,
    pub dns_seeds: bool,
    pub ibd_cache: bool,
    pub oneshot: bool,
    pub reindex: bool,
    pub rpc_workers: usize,
    pub jobs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliAction {
    Run(Box<Config>),
    Help,
    Version,
}

#[derive(Default)]
struct RawConfig {
    datadir: Option<PathBuf>,
    network: Option<Network>,
    peers: Vec<SocketAddr>,
    peers_set: bool,
    serve_peer: Option<SocketAddr>,
    history: Option<SocketAddr>,
    rpc: Option<SocketAddr>,
    prune: Option<bool>,
    prune_retain: Option<u32>,
    prune_target_mib: Option<u64>,
    min_free_mib: Option<u64>,
    dbcache_mib: Option<u64>,
    dns_seeds: Option<bool>,
    ibd_cache: Option<bool>,
    oneshot: Option<bool>,
    reindex: Option<bool>,
    rpc_workers: Option<usize>,
    jobs: Option<usize>,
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
    parse(raw.into_iter()).map(|c| CliAction::Run(Box::new(c)))
}

pub(crate) fn parse(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut args = args.peekable();
    let mut config_path: Option<PathBuf> = None;
    let mut cli = RawConfig::default();
    let mut no_dns_seeds = false;

    while let Some(raw_flag) = args.next() {
        let (flag_name, inline) = split_flag(&raw_flag);
        let flag = flag_name.to_owned();
        let inline = inline.map(str::to_owned);
        let mut val = || match inline.clone() {
            Some(v) => Ok(v),
            None => args
                .next()
                .ok_or_else(|| format!("missing value for {flag}")),
        };
        match flag.as_str() {
            "--config" => set_once(&mut config_path, &flag, parse_path(&flag, &val()?)?)?,
            "--datadir" => set_once(&mut cli.datadir, &flag, parse_path(&flag, &val()?)?)?,
            "--chain" => set_once(&mut cli.network, &flag, parse_network(&val()?)?)?,
            "--connect" | "--peer" | "--regtest-peer" => {
                let addr = parse_addr_raw(&flag, &val()?)?;
                if cli.peers.len() == 8 || cli.peers.contains(&addr) {
                    return Err("expected at most eight distinct peers".into());
                }
                cli.peers.push(addr);
                cli.peers_set = true;
            }
            "--serve-peer" | "--regtest-serve-peer" => {
                set_once(&mut cli.serve_peer, &flag, parse_addr_raw(&flag, &val()?)?)?
            }
            "--history-peer" | "--regtest-history-peer" => {
                set_once(&mut cli.history, &flag, parse_addr_raw(&flag, &val()?)?)?
            }
            "--rpc-bind" => set_once(&mut cli.rpc, &flag, parse_addr_raw(&flag, &val()?)?)?,
            "--prune-retain" => {
                let depth = parse_prune_retain(&val()?)?;
                set_once(&mut cli.prune_retain, &flag, depth)?;
                cli.prune = Some(true);
            }
            "--prune-target-mib" => {
                let target = parse_u64_min(&flag, &val()?, MIN_PRUNE_TARGET_MIB)?;
                set_once(&mut cli.prune_target_mib, &flag, target)?;
                cli.prune = Some(true);
            }
            "--min-free-mib" => {
                let mib = parse_u64_min(&flag, &val()?, MIN_FREE_MIB_FLOOR)?;
                set_once(&mut cli.min_free_mib, &flag, mib)?;
            }
            "--dbcache" => {
                let mib = parse_u64_min(&flag, &val()?, MIN_DBCACHE_MIB)?;
                set_once(&mut cli.dbcache_mib, &flag, mib)?;
            }
            "--no-dns-seeds" => {
                if inline.is_some() {
                    return Err("--no-dns-seeds takes no value".into());
                }
                no_dns_seeds = true;
                cli.dns_seeds = Some(false);
            }
            "--ibd-cache" => {
                if inline.is_some() {
                    return Err("--ibd-cache takes no value".into());
                }
                cli.ibd_cache = Some(true);
            }
            "--oneshot" => {
                if inline.is_some() {
                    return Err("--oneshot takes no value".into());
                }
                cli.oneshot = Some(true);
            }
            "--reindex" => {
                if inline.is_some() {
                    return Err("--reindex takes no value".into());
                }
                cli.reindex = Some(true);
            }
            "--rpc-workers" => {
                let n = parse_usize_range(&flag, &val()?, 1, MAX_RPC_WORKERS)?;
                set_once(&mut cli.rpc_workers, &flag, n)?;
            }
            "--jobs" => {
                let n = parse_usize_range(&flag, &val()?, 1, MAX_JOBS)?;
                set_once(&mut cli.jobs, &flag, n)?;
            }
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }

    let base = if let Some(path) = config_path {
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.len() > MAX_PROFILE_BYTES as u64 {
            return Err(format!(
                "expected a regular config file of at most {MAX_PROFILE_BYTES} bytes"
            ));
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut text = String::new();
        file.take(MAX_PROFILE_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() as u64 != meta.len() {
            return Err("config length changed".into());
        }
        parse_profile_raw(&text)?
    } else {
        RawConfig::default()
    };

    let network = cli.network.or(base.network).unwrap_or(Network::Regtest);
    if no_dns_seeds && network == Network::Regtest {
        return Err("--no-dns-seeds is only supported on mainnet".into());
    }
    let peers = if cli.peers_set { cli.peers } else { base.peers };
    let dns_seeds = match cli.dns_seeds.or(base.dns_seeds) {
        Some(true) if network == Network::Regtest => {
            return Err("dns_seeds is only supported on mainnet".into());
        }
        Some(v) => v,
        None => network == Network::Mainnet && peers.is_empty(),
    };
    let prune_retain = cli
        .prune_retain
        .or(base.prune_retain)
        .unwrap_or(MIN_PRUNE_RETAIN);
    let prune_target_mib = cli.prune_target_mib.or(base.prune_target_mib);
    let prune = cli
        .prune
        .or(base.prune)
        .unwrap_or(prune_target_mib.is_some());

    finish(Config {
        datadir: cli
            .datadir
            .or(base.datadir)
            .ok_or("missing required --datadir")?,
        network,
        peers,
        serve_peer: cli.serve_peer.or(base.serve_peer),
        history: cli.history.or(base.history),
        rpc: cli.rpc.or(base.rpc),
        prune,
        prune_retain,
        prune_target_mib,
        min_free_mib: cli
            .min_free_mib
            .or(base.min_free_mib)
            .unwrap_or(DEFAULT_MIN_FREE_MIB),
        dbcache_mib: cli
            .dbcache_mib
            .or(base.dbcache_mib)
            .unwrap_or(DEFAULT_DBCACHE_MIB),
        dns_seeds,
        ibd_cache: cli.ibd_cache.or(base.ibd_cache).unwrap_or(false),
        oneshot: cli.oneshot.or(base.oneshot).unwrap_or(false),
        reindex: cli.reindex.or(base.reindex).unwrap_or(false),
        rpc_workers: cli
            .rpc_workers
            .or(base.rpc_workers)
            .unwrap_or(DEFAULT_RPC_WORKERS),
        jobs: cli.jobs.or(base.jobs).unwrap_or(DEFAULT_JOBS),
    })
}

fn parse_profile_raw(text: &str) -> Result<RawConfig, String> {
    if text.contains('\r') || (!text.is_empty() && !text.ends_with('\n')) {
        return Err("config must use LF line endings".into());
    }
    let mut map: BTreeMap<&str, &str> = BTreeMap::new();
    let mut peers: Vec<SocketAddr> = Vec::new();
    let mut saw_peer_key = false;
    let mut saw_peer_off = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("malformed config line: {line}"))?;
        if matches!(k, "peer" | "connect") {
            if v == "off" {
                if saw_peer_key {
                    return Err(format!("duplicate config key: {k}"));
                }
                saw_peer_key = true;
                saw_peer_off = true;
            } else {
                if saw_peer_off {
                    return Err(format!("duplicate config key: {k}"));
                }
                saw_peer_key = true;
                for part in v.split(',') {
                    let addr = parse_addr_raw(k, part.trim())?;
                    if peers.len() == 8 || peers.contains(&addr) {
                        return Err("expected at most eight distinct peers".into());
                    }
                    peers.push(addr);
                }
            }
            continue;
        }
        if map.insert(k, v).is_some() {
            return Err(format!("duplicate config key: {k}"));
        }
    }

    let mut raw = RawConfig::default();
    if let Some(v) = map.remove("version")
        && v != "1"
    {
        return Err("unsupported config version".into());
    }
    if let Some(v) = map.remove("clock")
        && v != "system"
    {
        return Err("unsupported config clock".into());
    }
    if let Some(v) = map.remove("transport")
        && v != "v1"
    {
        return Err("unsupported config transport".into());
    }

    let network = match (map.remove("network"), map.remove("chain")) {
        (Some(_), Some(_)) => return Err("specify at most one of network or chain".into()),
        (Some(n), None) | (None, Some(n)) => Some(parse_network(n)?),
        (None, None) => None,
    };
    if let Some(rules) = map.remove("rules") {
        let want = match network.unwrap_or(Network::Regtest) {
            Network::Regtest => "regtest-v31",
            Network::Mainnet => "mainnet-v31",
        };
        if rules != want {
            return Err("unsupported local profile".into());
        }
    }
    raw.network = network;

    if let Some(v) = map.remove("datadir") {
        raw.datadir = Some(parse_path("datadir", v)?);
    }
    if saw_peer_key {
        raw.peers = peers;
        raw.peers_set = true;
    }
    if let Some(v) = map.remove("history_peer") {
        raw.history = parse_opt_addr_raw("history_peer", v)?;
    }
    if let Some(v) = map.remove("serve_peer") {
        raw.serve_peer = parse_opt_addr_raw("serve_peer", v)?;
    }
    if let Some(v) = map.remove("rpc_bind") {
        raw.rpc = parse_opt_addr_raw("rpc_bind", v)?;
    }
    if let Some(v) = map.remove("prune_retain") {
        if v == "off" {
            raw.prune = Some(false);
        } else {
            raw.prune_retain = Some(parse_prune_retain(v)?);
            raw.prune = Some(true);
        }
    }
    if let Some(v) = map.remove("prune_target_mib")
        && v != "off"
    {
        raw.prune_target_mib = Some(parse_u64_min("prune_target_mib", v, MIN_PRUNE_TARGET_MIB)?);
        raw.prune = Some(true);
    }
    if let Some(v) = map.remove("min_free_mib") {
        raw.min_free_mib = Some(parse_u64_min("min_free_mib", v, MIN_FREE_MIB_FLOOR)?);
    }
    if let Some(v) = map.remove("dbcache_mib") {
        raw.dbcache_mib = Some(parse_u64_min("dbcache_mib", v, MIN_DBCACHE_MIB)?);
    }
    if let Some(v) = map.remove("dns_seeds") {
        raw.dns_seeds = Some(parse_bool("dns_seeds", v)?);
    } else if raw.network == Some(Network::Mainnet) && raw.peers.is_empty() && saw_peer_off {
        // Fixture profile with explicit peer=off disables implicit DNS seeding unless requested.
        raw.dns_seeds = Some(false);
    }
    if let Some(v) = map.remove("ibd_cache") {
        raw.ibd_cache = Some(parse_bool("ibd_cache", v)?);
    }
    if let Some(v) = map.remove("oneshot") {
        raw.oneshot = Some(parse_bool("oneshot", v)?);
    }
    if let Some(v) = map.remove("reindex") {
        raw.reindex = Some(parse_bool("reindex", v)?);
    }
    if let Some(v) = map.remove("rpc_workers") {
        raw.rpc_workers = Some(parse_usize_range("rpc_workers", v, 1, MAX_RPC_WORKERS)?);
    }
    if let Some(v) = map.remove("jobs") {
        raw.jobs = Some(parse_usize_range("jobs", v, 1, MAX_JOBS)?);
    }
    if !map.is_empty() {
        return Err("extra config lines".into());
    }
    Ok(raw)
}

#[cfg(test)]
fn profile(text: &str) -> Result<Config, String> {
    let raw = parse_profile_raw(text)?;
    let network = raw.network.unwrap_or(Network::Regtest);
    let dns_seeds = raw
        .dns_seeds
        .unwrap_or(network == Network::Mainnet && raw.peers.is_empty());
    let prune_retain = raw.prune_retain.unwrap_or(MIN_PRUNE_RETAIN);
    let prune = raw.prune.unwrap_or(raw.prune_target_mib.is_some());
    finish(Config {
        datadir: raw.datadir.ok_or("missing config key: datadir")?,
        network,
        peers: raw.peers,
        serve_peer: raw.serve_peer,
        history: raw.history,
        rpc: raw.rpc,
        prune,
        prune_retain,
        prune_target_mib: raw.prune_target_mib,
        min_free_mib: raw.min_free_mib.unwrap_or(DEFAULT_MIN_FREE_MIB),
        dbcache_mib: raw.dbcache_mib.unwrap_or(DEFAULT_DBCACHE_MIB),
        dns_seeds,
        ibd_cache: raw.ibd_cache.unwrap_or(false),
        oneshot: raw.oneshot.unwrap_or(false),
        reindex: raw.reindex.unwrap_or(false),
        rpc_workers: raw.rpc_workers.unwrap_or(DEFAULT_RPC_WORKERS),
        jobs: raw.jobs.unwrap_or(DEFAULT_JOBS),
    })
}

fn finish(cfg: Config) -> Result<Config, String> {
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
        validate_connect_addr(cfg.network, addr)?;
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

fn parse_network(raw: &str) -> Result<Network, String> {
    match raw {
        "regtest" => Ok(Network::Regtest),
        "mainnet" => Ok(Network::Mainnet),
        _ => Err(format!(
            "unsupported --chain: {raw} (expected regtest or mainnet)"
        )),
    }
}

fn parse_bool(label: &str, raw: &str) -> Result<bool, String> {
    match raw {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => Err(format!("invalid {label}: {raw} (expected on/off)")),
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

fn parse_prune_retain(raw: &str) -> Result<u32, String> {
    let depth: u32 = raw
        .parse()
        .map_err(|_| format!("invalid --prune-retain: {raw} (expected >= {MIN_PRUNE_RETAIN})"))?;
    (depth >= MIN_PRUNE_RETAIN)
        .then_some(depth)
        .ok_or_else(|| format!("invalid --prune-retain: {raw} (expected >= {MIN_PRUNE_RETAIN})"))
}

fn parse_u64_min(label: &str, raw: &str, min: u64) -> Result<u64, String> {
    let v: u64 = raw.parse().map_err(|_| format!("invalid {label}: {raw}"))?;
    (v >= min)
        .then_some(v)
        .ok_or_else(|| format!("invalid {label}: {raw} (expected >= {min})"))
}

fn parse_usize_range(label: &str, raw: &str, min: usize, max: usize) -> Result<usize, String> {
    let v: usize = raw.parse().map_err(|_| format!("invalid {label}: {raw}"))?;
    (min..=max)
        .contains(&v)
        .then_some(v)
        .ok_or_else(|| format!("invalid {label}: {raw} (expected {min}..={max})"))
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
            "--chain=mainnet",
            "--datadir=/tmp/sc",
            "--ibd-cache",
            "--prune-retain=288",
            "--dbcache=512",
            "--rpc-bind=127.0.0.1:18332",
            "--oneshot",
            "--reindex",
        ])
        .unwrap();
        assert_eq!(cfg.datadir, PathBuf::from("/tmp/sc"));
        assert_eq!(cfg.network, Network::Mainnet);
        assert!(cfg.prune);
        assert_eq!(cfg.prune_retain, 288);
        assert!(cfg.history.is_none());
        assert_eq!(cfg.dbcache_mib, 512);
        assert!(cfg.ibd_cache);
        assert!(cfg.oneshot);
        assert!(cfg.reindex);
        assert!(cfg.dns_seeds);

        assert!(run(&["--datadir", "/tmp/sc", "--chain", "main"]).is_err());
    }

    #[test]
    fn standalone_pruning_works_without_history_peer_and_with_ibd_cache() {
        let cfg = run(&[
            "--chain",
            "mainnet",
            "--datadir",
            "/tmp/sc",
            "--ibd-cache",
            "--prune-retain",
            "500",
        ])
        .unwrap();
        assert!(cfg.prune);
        assert_eq!(cfg.prune_retain, 500);
        assert!(cfg.ibd_cache);
        assert!(cfg.history.is_none());

        let target = run(&[
            "--datadir",
            "/tmp/sc",
            "--prune-target-mib",
            "1024",
            "--min-free-mib",
            "256",
        ])
        .unwrap();
        assert!(target.prune);
        assert_eq!(target.prune_target_mib, Some(1024));
        assert_eq!(target.min_free_mib, 256);

        assert!(run(&["--datadir", "/tmp/sc", "--prune-retain", "287"]).is_err());
        assert!(run(&["--datadir", "/tmp/sc", "--prune-target-mib", "549"]).is_err());
        assert!(run(&["--datadir", "/tmp/sc", "--dbcache", "16"]).is_err());
    }

    #[test]
    fn config_file_supports_cli_overrides_and_multiple_peers() {
        let path = std::env::temp_dir().join(format!(
            "subcoind-cfg-override-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(
            &path,
            "network=mainnet\ndatadir=/tmp/from-file\npeer=1.2.3.4:8333\npeer=5.6.7.8:8333\nprune_retain=288\ndbcache_mib=256\n",
        )
        .unwrap();
        let path_str = path.to_str().unwrap();
        let cfg = run(&[
            "--config",
            path_str,
            "--prune-retain",
            "1000",
            "--dbcache",
            "512",
            "--oneshot",
        ])
        .unwrap();
        assert_eq!(cfg.datadir, PathBuf::from("/tmp/from-file"));
        assert_eq!(cfg.peers.len(), 2);
        assert_eq!(cfg.prune_retain, 1000);
        assert_eq!(cfg.dbcache_mib, 512);
        assert!(cfg.oneshot);
        let _ = std::fs::remove_file(path);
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
    }

    #[test]
    fn valid_cases() {
        let cfg = run(&[
            "--datadir",
            "/tmp/sc",
            "--connect",
            "[::1]:19444",
            "--rpc-bind",
            "[::1]:19445",
        ])
        .unwrap();
        assert_eq!(cfg.datadir, PathBuf::from("/tmp/sc"));
        assert_eq!(cfg.network, Network::Regtest);
        assert_eq!(cfg.peers, vec!["[::1]:19444".parse().unwrap()]);
        assert_eq!(cfg.rpc, Some("[::1]:19445".parse().unwrap()));
        assert!(!cfg.prune);
        assert!(!cfg.oneshot);
        assert_eq!(cfg.dbcache_mib, DEFAULT_DBCACHE_MIB);
    }

    #[test]
    fn rejected_cases() {
        for args in [
            &[][..],
            &["--rpc-bind", "127.0.0.1:19445"][..],
            &["--datadir", "rel/dir"][..],
            &["--datadir", "/tmp/../a"][..],
            &["--datadir", "/tmp/sc", "--connect", "192.168.1.1:19444"][..],
            &["--datadir", "/tmp/sc", "--rpc-bind", "0.0.0.0:19445"][..],
            &["--datadir", "/tmp/sc", "--connect", "127.0.0.1:8333"][..],
            &["--datadir", "/tmp/sc", "--rpc-bind", "127.0.0.1:8332"][..],
        ] {
            assert!(run(args).is_err(), "{args:?}");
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
        // Standalone pruning in profile without history_peer now succeeds.
        assert!(profile(&cfg.replace("history_peer=127.0.0.1:19444", "history_peer=off")).is_ok());
        // Larger jobs count is now accepted (within 1..=64).
        assert_eq!(profile(&cfg.replace("jobs=3", "jobs=8")).unwrap().jobs, 8);
        for bad in [
            cfg.replace("jobs=3", "jobs=0"),
            cfg.replace("network=regtest", "network=mainnet"),
            cfg.replace("=288", "=287"),
            cfg.replace("127.0.0.1", "192.0.2.4"),
            cfg.replace("rpc_bind=off", "rpc_bind=127.0.0.1:19444"),
            cfg.replace('\n', "\r\n"),
            format!("{cfg}peer=off\n"),
            format!("{cfg}unknown=1\n"),
        ] {
            assert!(profile(&bad).is_err(), "{bad:?}");
        }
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
}
