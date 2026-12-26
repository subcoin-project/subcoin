use subcoin_chainstate::{Fault, Outcome, Recovery};
use subcoin_node::direct::Replay;

use super::NOW;

pub(super) fn run(
    path: &std::path::Path,
    mut blocks: impl std::io::Read,
    sink: &mut dyn std::io::Write,
) -> Result<(), String> {
    let network = subcoin_consensus::flags::Network::Regtest;
    let genesis = subcoin_chainstate::lineage::Lineage::genesis_bytes(network);
    let mut replay = Replay::create(path, network, genesis).map_err(|e| e.to_string())?;
    let mut samples = Vec::with_capacity(7);
    for h in 1..=4098u64 {
        let mut header = [0u8; 4];
        blocks
            .read_exact(&mut header)
            .map_err(|e| format!("header h={h}: {e}"))?;
        let len = u32::from_le_bytes(header);
        if !(81..=4_000_000).contains(&len) {
            return Err(format!("length h={h}: {len}"));
        }
        let mut raw = vec![0u8; len as usize];
        blocks
            .read_exact(&mut raw)
            .map_err(|e| format!("block h={h}: {e}"))?;
        let outcome = if h == 1 {
            check_expiry(&mut replay, raw)?
        } else {
            replay.admit(raw, NOW).map_err(|e| e.to_string())?
        };
        if u64::from(outcome.tip.height) != h
            || outcome.request.sequence != h
            || outcome.generation != h + 1
        {
            return Err(format!("h={h} outcome sequence/generation mismatch"));
        }
        if replay.position().map_err(|e| e.to_string())? != (outcome.tip, outcome.generation) {
            return Err(format!("h={h} position mismatch"));
        }
        if h <= 4 || h >= 4096 {
            samples.push(outcome);
        }
        if h == 4 || h >= 4096 {
            let mut hash = outcome.tip.hash;
            hash.reverse();
            writeln!(sink, "{h} {} {}", outcome.generation, super::hex(&hash))
                .map_err(super::err)?;
            verify(&mut replay, &samples, h)?;
            drop(replay);
            replay = Replay::open(path, network, genesis, NOW).map_err(|e| e.to_string())?;
            if replay.position().map_err(|e| e.to_string())? != (outcome.tip, outcome.generation) {
                return Err(format!("h={h} reopen mismatch"));
            }
            verify(&mut replay, &samples, h)?;
        }
    }
    let mut extra = [0u8; 1];
    match blocks.read(&mut extra) {
        Ok(0) => Ok(()),
        Ok(_) => Err("trailing bytes".into()),
        Err(e) => Err(format!("trailing: {e}")),
    }
}

fn verify(replay: &mut Replay, samples: &[Outcome], h: u64) -> Result<(), String> {
    let before = replay.position().map_err(|e| e.to_string())?;
    let retired = h.saturating_sub(4096);
    for expected in samples {
        let seq = expected.request.sequence;
        let digest = expected.request.digest;
        let mut bad = digest;
        bad[0] ^= 1;
        for (key, result) in [
            (digest, Ok(Recovery::Replay(*expected))),
            (bad, Err(Fault::Conflict)),
        ] {
            let want = if seq <= retired {
                Err(Fault::Retired)
            } else {
                result
            };
            let got = replay.resolve(seq, key);
            if got != want || replay.position().map_err(|e| e.to_string())? != before {
                return Err(format!("h={h} seq={seq} expected {want:?}, got {got:?}"));
            }
        }
    }
    Ok(())
}

fn check_expiry(replay: &mut Replay, raw: Vec<u8>) -> Result<Outcome, String> {
    use subcoin_node::direct::{Query, ReadFailure, Value};
    let (old_tip, old_generation) = replay.position().map_err(|e| e.to_string())?;
    let snapshot = replay
        .begin_query(Query::Tip)
        .map_err(|e| format!("begin: {e:?}"))?;
    let live = replay
        .begin_query(Query::Tip)
        .map_err(|e| format!("live: {e:?}"))?;
    let outcome = replay.admit(raw, NOW).map_err(|e| e.to_string())?;
    let (answer, _) = replay
        .complete_query(live.read())
        .map_err(|e| format!("overlap: {e:?}"))?;
    if (answer.tip, answer.generation) != (old_tip, old_generation)
        || !matches!(answer.value, Value::Tip)
    {
        return Err("overlapping reader saw another generation".into());
    }
    std::thread::sleep(std::time::Duration::from_millis(5100));
    match replay.complete_query(snapshot.read()) {
        Err(ReadFailure::Pinned {
            tip,
            generation,
            fault: Fault::Expired,
        }) if tip == old_tip && generation == old_generation => {}
        other => return Err(format!("old snapshot: {other:?}")),
    }
    let (answer, _) = replay
        .query(Query::Tip)
        .map_err(|e| format!("fresh: {e:?}"))?;
    if answer.generation != outcome.generation
        || answer.tip != outcome.tip
        || !matches!(answer.value, Value::Tip)
    {
        return Err("fresh tip mismatch".into());
    }
    Ok(outcome)
}
