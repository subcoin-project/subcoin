use crate::coverage::read_under;
use std::collections::BTreeMap;
use std::error::Error;

use sha2::{Digest, Sha256};
use subcoin_consensus::{
    Change, Coin, Context, Crypto, Decision, Hash, Input, OutPoint, ReadReply, RulesId, View,
    ViewId, begin, overlay, resume,
};

const FIXTURE_DIR: &str = "fixtures/regtest/plain";
const MANIFEST_FILE: &str = "manifest.tsv";
const MANIFEST_SHA256: &str = "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2";
const REGTEST_GENESIS_DISPLAY: &str =
    "0f9188f13cb7b2c71f2a335e3a4fc328bf5beb436012afca590b1a11466e2206";
const NOW: u64 = 1_780_000_000;
const BOOT: u64 = 1;
struct Host;

impl Crypto for Host {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        let first: [u8; 32] = Sha256::digest(msg).into();
        Sha256::digest(first).into()
    }
}

struct BranchState {
    context: Context,
    work: u64,
    coins: BTreeMap<OutPoint, Coin>,
    snapshot: u64,
}

type Res<T> = Result<T, Box<dyn Error>>;

fn pinned(name: &str, expected: &str) -> Res<Vec<u8>> {
    let bytes = read_under(
        crate::verify::repo_root()?,
        &format!("{FIXTURE_DIR}/{name}"),
    )?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(format!("sha256 mismatch {name}").into());
    }
    Ok(bytes)
}

fn validate(parent: &BranchState, job: u64, bytes: Vec<u8>) -> Res<Decision> {
    let tip = parent.context.tip();
    let id = ViewId {
        rules: RulesId::RegtestV31Plain,
        generation: parent.snapshot,
        active: tip,
        parent: tip,
        snapshot: parent.snapshot,
    };
    let view = View {
        id,
        context: parent.context.clone(),
        now: NOW,
    };
    let digest = Host.sha256d(&bytes);
    let decision = begin(
        &Host,
        view,
        Input {
            bytes,
            boot: BOOT,
            job,
        },
    );
    let Decision::Need(pending) = decision else {
        return match decision {
            Decision::Reject(_) => Ok(decision),
            _ => Err(format!("wrong initial decision for job {job}: {decision:?}").into()),
        };
    };
    let need = pending.need().clone();
    if need.view != id
        || need.context != parent.context
        || need.boot != BOOT
        || need.job != job
        || need.step != 1
        || need.digest != digest
        || need.now != NOW
        || need.keys.is_empty()
        || !need.keys.is_sorted_by(|a, b| a < b)
    {
        return Err(format!("wrong read request {job}").into());
    }
    let reads: Vec<_> = need
        .keys
        .iter()
        .map(|&k| (k, parent.coins.get(&k).cloned()))
        .collect();
    let result = resume(
        &Host,
        pending,
        ReadReply {
            request: need.clone(),
            coins: Some(reads.clone()),
        },
    );
    if let Decision::Validated(v) = &result
        && (v.need() != &need
            || v.reads() != reads
            || v.work() != [2, 0, 0, 0]
            || v.changes()
                .iter()
                .any(|change| !need.keys.contains(&change.key)))
    {
        return Err(format!("unbound validation {job}").into());
    }
    Ok(result)
}

pub fn check() -> Res<()> {
    let manifest = pinned(MANIFEST_FILE, MANIFEST_SHA256)?;
    let genesis = Context::genesis();
    if genesis.height() != 0 || raw_hash_to_display_hex(&genesis.tip()) != REGTEST_GENESIS_DISPLAY {
        return Err("genesis".into());
    }
    let mut branches = BTreeMap::from([(
        "genesis",
        BranchState {
            context: genesis,
            work: 2,
            coins: BTreeMap::new(),
            snapshot: 0,
        },
    )]);
    let (mut valid, mut rejected, mut snapshots) = (0, 0, 0);
    for (idx, line) in std::str::from_utf8(&manifest)?.lines().enumerate() {
        let job = idx as u64 + 1;
        let fields: Vec<_> = line.split('\t').collect();
        let &[id, base, sha, expected, height, tip, work, file, pin] = fields.as_slice() else {
            return Err("manifest row".into());
        };
        let parent = branches.get(base).ok_or("missing parent")?;
        let decision = validate(parent, job, pinned(&format!("{id}.bin"), sha)?)?;
        let state = match decision {
            Decision::Validated(v) if expected == "ok" => {
                let mut coins = parent.coins.clone();
                apply_changes(id, &mut coins, v.changes())?;
                let mut reversed = coins.clone();
                if overlay::undo(&mut reversed, v.changes()).is_err() || reversed != parent.coins {
                    return Err(format!("{id} undo failed").into());
                }
                let child = BranchState {
                    context: v.context().clone(),
                    work: parent
                        .work
                        .checked_add(v.work()[0])
                        .ok_or("work overflow")?,
                    coins,
                    snapshot: job,
                };
                valid += 1;
                branches.entry(id).or_insert(child)
            }
            Decision::Reject(reason) if expected == reason => {
                rejected += 1;
                parent
            }
            got => return Err(format!("{id} expected {expected}, got {got:?}").into()),
        };
        let head = state.context.tip();
        if state.context.height() != height.parse::<u32>()?
            || raw_hash_to_display_hex(&head) != tip
            || format!("{:064x}", state.work) != work
        {
            return Err(format!("{id} state mismatch").into());
        }
        if file != "-" {
            if pinned(file, pin)? != encode_coins(Context::genesis().tip(), head, &state.coins)? {
                return Err(format!("{id} canonical coins mismatch").into());
            }
            snapshots += 1;
        }
    }
    if (valid, rejected, snapshots, branches.len()) != (104, 8, 14, 105) {
        return Err("unexpected coverage".into());
    }
    println!(
        "regtest consensus only: {valid} accepted and reversed, {rejected} exact rejections, {snapshots} full coin comparisons"
    );
    Ok(())
}

fn apply_changes(
    id: &str,
    coins: &mut BTreeMap<OutPoint, Coin>,
    changes: &[Change],
) -> Result<(), String> {
    for (idx, change) in changes.iter().enumerate() {
        if coins.get(&change.key) != change.before.as_ref() {
            return Err(format!(
                "{id}: change[{idx}] before-image mismatch for {}:{}",
                raw_hash_to_display_hex(&change.key.txid),
                change.key.vout
            ));
        }
        match &change.after {
            Some(coin) => {
                coins.insert(change.key, coin.clone());
            }
            None => {
                coins.remove(&change.key);
            }
        }
    }
    Ok(())
}

fn encode_coins(
    genesis_raw: Hash,
    tip_raw: Hash,
    coins: &BTreeMap<OutPoint, Coin>,
) -> Result<Vec<u8>, String> {
    let count = u64::try_from(coins.len()).map_err(|_| "coin count overflow".to_string())?;
    let mut out = Vec::with_capacity(16 + 32 + 32 + 8 + coins.len() * 64);
    out.extend_from_slice(b"subcoin/coins/1\0");
    out.extend_from_slice(&genesis_raw);
    out.extend_from_slice(&tip_raw);
    out.extend_from_slice(&count.to_le_bytes());

    let mut prev: Option<OutPoint> = None;
    for (&outpoint, coin) in coins {
        if prev.is_some_and(|p| (p.txid, p.vout) >= (outpoint.txid, outpoint.vout)) {
            return Err("coin map order does not match raw OutPoint order".into());
        }
        prev = Some(outpoint);

        let script_len = u32::try_from(coin.script.len())
            .map_err(|_| "coin script length exceeds u32".to_string())?;
        out.extend_from_slice(&outpoint.txid);
        out.extend_from_slice(&outpoint.vout.to_le_bytes());
        out.extend_from_slice(&coin.sats.to_le_bytes());
        out.extend_from_slice(&coin.height.to_le_bytes());
        out.push(u8::from(coin.coinbase));
        out.extend_from_slice(&script_len.to_le_bytes());
        out.extend_from_slice(&coin.script);
    }

    Ok(out)
}

fn raw_hash_to_display_hex(hash: &Hash) -> String {
    let mut display = *hash;
    display.reverse();
    encode_hex(&display)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

#[cfg(test)]
mod tests;

pub mod recording;
