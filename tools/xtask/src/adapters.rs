mod blocks;
mod coins;
mod context;
mod header;
mod host;
mod path;
mod publication;
mod read;
mod script;
mod signatures;
mod transactions;

use subcoin_consensus::compact::{self, CompactSizeError};
use subcoin_consensus::locks::{self, LockCutoffError, LockDeployment, LockDomainError};
use subcoin_consensus::{
    Error,
    flags::{self, Network},
    money, timelock,
};

const MAX_HEIGHT: u32 = i32::MAX as u32;
const MAX_TX_FINAL_INPUTS: u32 = 100_000;
const OP_CLTV: u8 = 0xb1;
const OP_CSV: u8 = 0xb2;

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    use subcoin_consensus::deployment::{WireOutcome, eval_frame_wire};
    use subcoin_p2p::serving::{AdvertiseWire, advertise_window_bytes, serve_block_bytes};
    match rule {
        "NET-SYNC" => {
            use subcoin_p2p::reservation::{WireOutcome, eval_frame_wire};
            Ok(match eval_frame_wire(input) {
                WireOutcome::Ok(b) => b.to_vec(),
                WireOutcome::Err(b) => b.to_vec(),
            })
        }
        "NET-130" | "POL-STD" => {
            use subcoin_p2p::options::{FlagWire, announce_headers_bytes, policy_isolation_bytes};
            let flag = if rule == "NET-130" {
                announce_headers_bytes(input)
            } else {
                policy_isolation_bytes(input)
            };
            Ok(match flag {
                FlagWire::Invalid(b) => b.to_vec(),
                FlagWire::Valid(b) => b.to_vec(),
            })
        }
        "NET-144" => {
            use subcoin_p2p::options::{WitnessWire, witness_request_bytes};
            Ok(match witness_request_bytes(input) {
                WitnessWire::Invalid(b) | WitnessWire::Reschedule(b) => b.to_vec(),
                WitnessWire::Valid(b) => b.to_vec(),
            })
        }
        "NET-152" | "NET-155" | "NET-324" => {
            Ok(vec![subcoin_p2p::options::deferred_guard_bytes(input)])
        }

        "HDR-TIME" => {
            use subcoin_consensus::timestamp;
            Ok(match timestamp::eval_frame_wire(input) {
                timestamp::WireOutcome::Ok(b) => b.to_vec(),
                timestamp::WireOutcome::Err(b) => b.to_vec(),
            })
        }
        "SCR-341" => path::run(rule, input),
        "SCR-143" | "SCR-340" | "SCR-BASE" | "SCR-342" => signatures::run(rule, input),
        "COIN-VIEW" | "LOCAL-OVERLAY" => coins::run(rule, input),
        "COIN-30" | "DEP-90" => context::run(rule, input),
        "LOCAL-READ" | "LOCAL-RPC" => read::run(rule, input),
        "LOCAL-HOST" => Ok(vec![host::host(input)]),
        "LOCAL-SPEC" => Ok(vec![host::observed(input)]),
        "LOCAL-AUTH" | "LOCAL-PUB" | "LOCAL-REC" => publication::run(rule, input),
        "LOCAL-SEL" => Ok(selection(input)),
        "LOCAL-PRUNE" => Ok(prune(input)),
        "TX-BASE" | "TX-68" | "TX-MAT" => transactions::run(rule, input),
        "SCR-FLAGS" | "SCR-16" | "SCR-147" | "SCR-66" => script::run(rule, input),
        "HDR-POW" | "HDR-WORK" | "HDR-DIFF" => header::run(rule, input),
        "DEP-09" => Ok(match eval_frame_wire(input) {
            WireOutcome::Ok(b) => b.to_vec(),
            WireOutcome::Err(b) => b.to_vec(),
        }),
        "NET-159" => Ok(match advertise_window_bytes(input) {
            AdvertiseWire::Valid(b) => b.to_vec(),
            AdvertiseWire::Invalid(b) => b.to_vec(),
        }),
        "LOCAL-SERVE" => Ok(vec![serve_block_bytes(input)]),
        "BLK-34" | "BLK-141" | "BLK-BASE" => blocks::run(rule, input),
        "BLK-42" => run_blk_42(input),
        "TX-113" => run_tx_113(input),
        "TX-FINAL" => run_tx_final(input),
        "CODEC-SIZE" => run_codec_size(input),
        "SCR-65" => run_script_lock(OP_CLTV, input),
        "SCR-112" => run_script_lock(OP_CSV, input),
        _ => Err(format!("unknown rule: {rule}")),
    }
}

fn selection(input: &[u8]) -> Vec<u8> {
    use subcoin_chainstate::candidates::{Candidate, choose};
    let [1, 0 | 1, count @ 1..=64, data @ ..] = input else {
        return vec![1];
    };
    let (rows, tail) = data.as_chunks::<65>();
    if rows.len() != usize::from(*count) || !tail.is_empty() {
        return vec![1];
    }
    let records: Vec<_> = rows
        .iter()
        .map(|row| {
            let (fields, _) = row.as_chunks::<32>();
            let (limbs, _) = fields[1].as_chunks::<8>();
            Candidate {
                hash: fields[0],
                work: std::array::from_fn(|i| u64::from_le_bytes(limbs[i])),
                state: row[64],
            }
        })
        .collect();
    match choose(&records) {
        Some(choice) => vec![0, choice.winner, u8::from(choice.lag)],
        None => vec![1],
    }
}

fn prune(input: &[u8]) -> Vec<u8> {
    use subcoin_chainstate::retention::{PruneError, may_prune};
    let [1, 0 | 1, a, b, c, d, e, f, g, h, mask, permitted @ (0 | 1)] = *input else {
        return vec![1];
    };
    match may_prune(
        u32::from_le_bytes([a, b, c, d]),
        u32::from_le_bytes([e, f, g, h]),
        mask,
        permitted == 1,
    ) {
        Ok(delete) => vec![0, u8::from(delete)],
        Err(PruneError::InvalidMask | PruneError::InvalidHeight) => vec![1],
        Err(PruneError::MissingPermit) => vec![2],
    }
}

fn ok_payload(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(1usize.saturating_add(bytes.len()));
    out.push(0);
    out.extend_from_slice(bytes);
    Ok(out)
}

fn parse_header(input: &[u8]) -> Option<Network> {
    match (*input.first()?, *input.get(1)?) {
        (1, 0) => Some(Network::Mainnet),
        (1, 1) => Some(Network::Regtest),
        _ => None,
    }
}

fn read_u32(input: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = input.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_height(input: &[u8], allow_zero: bool) -> Option<u32> {
    let h = read_u32(input, 2)?;
    ((allow_zero || h > 0) && h <= MAX_HEIGHT).then_some(h)
}

fn run_blk_42(input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(net), Some(h)) = (
        (input.len() == 6).then(|| parse_header(input)).flatten(),
        read_height(input, true),
    ) else {
        return Ok(vec![1]);
    };
    match money::block_subsidy(
        match net {
            Network::Mainnet => 0,
            Network::Regtest => 1,
        },
        h,
    ) {
        Some(v) => ok_payload(&v.to_le_bytes()),
        None => Ok(vec![1]),
    }
}

fn run_tx_113(input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(net), Some(h), Some(time), Some(raw_mtp), Some(&has_mtp)) = (
        (input.len() == 15).then(|| parse_header(input)).flatten(),
        read_height(input, false),
        read_u32(input, 6),
        read_u32(input, 10),
        input.get(14),
    ) else {
        return Ok(vec![1]);
    };
    let mtp = match has_mtp {
        0 if raw_mtp == 0 => None,
        1 => Some(raw_mtp),
        _ => return Ok(vec![1]),
    };
    let dep = match net {
        Network::Mainnet => LockDeployment::Mainnet,
        Network::Regtest => LockDeployment::Regtest,
    };
    match locks::select_locktime_cutoff(dep, h, time, mtp) {
        Ok(cutoff) => ok_payload(&cutoff.to_le_bytes()),
        Err(LockCutoffError::MissingParentMtp) => Ok(vec![3]),
        Err(LockCutoffError::InvalidHeight) => Ok(vec![1]),
    }
}

fn run_tx_final(input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(_), Some(h), Some(cutoff), Some(lock), Some(count)) = (
        parse_header(input),
        read_height(input, false),
        read_u32(input, 6),
        read_u32(input, 10),
        read_u32(input, 14).filter(|&c| (1..=MAX_TX_FINAL_INPUTS).contains(&c)),
    ) else {
        return Ok(vec![1]);
    };
    let Ok(n) = usize::try_from(count) else {
        return Ok(vec![1]);
    };
    let expected = n.checked_mul(4).and_then(|b| b.checked_add(18));
    let Some(tail) = (expected == Some(input.len()))
        .then(|| input.get(18..))
        .flatten()
    else {
        return Ok(vec![1]);
    };
    let (chunks, rem) = tail.as_chunks::<4>();
    if !rem.is_empty() {
        return Ok(vec![1]);
    }
    let seqs: Vec<u32> = chunks.iter().copied().map(u32::from_le_bytes).collect();
    match locks::is_final_tx(lock, h, cutoff, &seqs) {
        Ok(true) => Ok(vec![0]),
        Ok(false) => Ok(vec![2]),
        Err(LockDomainError::InvalidHeight | LockDomainError::InvalidInputCount) => Ok(vec![1]),
        Err(e) => Err(format!("unmapped TX-FINAL error: {e:?}")),
    }
}

fn run_codec_size(input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(_), Some(max), Some(&prefix)) = (
        parse_header(input),
        read_u32(input, 2).filter(|&m| u64::from(m) <= compact::MAX_SIZE),
        input.get(6),
    ) else {
        return Ok(vec![1]);
    };
    let expected = match prefix {
        0x00..=0xfc => 7,
        0xfd => 9,
        0xfe => 11,
        0xff => 15,
    };
    let Some(enc) = (input.len() == expected).then(|| input.get(6..)).flatten() else {
        return Ok(vec![1]);
    };
    match compact::decode(enc, u64::from(max)) {
        Ok(v) if v.consumed == enc.len() => ok_payload(&v.value.to_le_bytes()),
        Ok(_) => Err("incomplete CompactSize consumption".into()),
        Err(CompactSizeError::Truncated) => Ok(vec![1]),
        Err(CompactSizeError::NonCanonical) => Ok(vec![2]),
        Err(CompactSizeError::LimitExceeded) => Ok(vec![5]),
    }
}

fn run_script_lock(op: u8, input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(net), Some(h), Some(arg), Some(seq), Some(&size)) = (
        parse_header(input),
        read_height(input, false),
        read_u32(input, 6),
        read_u32(input, 10),
        input.get(14),
    ) else {
        return Ok(vec![1]);
    };
    let top = match size {
        255 if input.len() == 15 => None,
        0..=6 if 15usize.checked_add(usize::from(size)) == Some(input.len()) => {
            let Some(bytes) = input.get(15..) else {
                return Ok(vec![1]);
            };
            Some(bytes)
        }
        _ => return Ok(vec![1]),
    };
    let (ver, lock) = if op == OP_CLTV { (0, arg) } else { (arg, 0) };
    let f = flags::script_flags(net, h, &[0; 32]);
    match timelock::check_lock(op, top, ver, lock, seq, f.cltv, f.csv) {
        Ok(()) => Ok(vec![0]),
        Err(Error::Invalid("INVALID_STACK_OPERATION")) => Ok(vec![2]),
        Err(Error::Invalid("SCRIPTNUM")) => Ok(vec![5]),
        Err(Error::Invalid("NEGATIVE_LOCKTIME")) => Ok(vec![6]),
        Err(Error::Invalid("UNSATISFIED_LOCKTIME")) => Ok(vec![7]),
        Err(e) => Err(format!("unmapped timelock error: {e:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::run;

    fn frame(net: u8, words: &[u32], tail: &[u8]) -> Vec<u8> {
        let mut out = vec![1, net];
        for w in words {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(tail);
        out
    }

    #[test]
    fn selection_reads_chainwork_low_limb_first() {
        for i in 1..4 {
            let mut frame = vec![1, 1, 2];
            let mut low = [0; 4];
            let mut high = [0; 4];
            low[..i].fill(u64::MAX);
            high[i] = 1;
            for (id, work) in [(1, low), (2, high)] {
                frame.extend([id; 32]);
                frame.extend(work.into_iter().flat_map(u64::to_le_bytes));
                frame.push(0);
            }
            assert_eq!(run("LOCAL-SEL", &frame).unwrap(), [0, 1, 0]);
        }
    }

    #[test]
    fn selection_rejects_invalid_envelopes() {
        let mut frame = [0; 68];
        frame[..3].copy_from_slice(&[1, 0, 1]);
        frame[35] = 1;
        assert_eq!(run("LOCAL-SEL", &frame).unwrap(), [0, 0, 0]);
        for index in 0..3 {
            let mut bad = frame;
            bad[index] = 2;
            assert_eq!(run("LOCAL-SEL", &bad).unwrap(), [1]);
        }
        assert_eq!(run("LOCAL-SEL", &[&frame[..], &[0]].concat()).unwrap(), [1]);
    }

    #[test]
    fn unknown_rule_and_blk42_bounds() {
        assert!(run("NO-SUCH", &[]).is_err());
        assert_eq!(run("BLK-42", &frame(0, &[0], &[])).unwrap(), {
            let mut v = vec![0];
            v.extend_from_slice(&5_000_000_000u64.to_le_bytes());
            v
        });
        assert_eq!(run("BLK-42", &frame(1, &[9_600], &[])).unwrap(), vec![0; 9]);
        assert_eq!(
            run("BLK-42", &frame(0, &[0x8000_0000], &[])).unwrap(),
            vec![1]
        );
        assert_eq!(run("BLK-42", &frame(0, &[0], &[0])).unwrap(), vec![1]);
    }

    #[test]
    fn tx113_and_tx_final_precedence() {
        assert_eq!(
            run("TX-113", &frame(0, &[419_327, 42, 0], &[0])).unwrap(),
            [0, 42, 0, 0, 0]
        );
        assert_eq!(
            run("TX-113", &frame(1, &[1, 42, 0], &[0])).unwrap(),
            vec![3]
        );
        assert_eq!(
            run("TX-113", &frame(0, &[419_328, 42, 1], &[0])).unwrap(),
            vec![1]
        );
        assert_eq!(
            run("TX-113", &frame(1, &[1, 42, 0], &[1])).unwrap(),
            vec![0; 5]
        );

        assert_eq!(
            run("TX-FINAL", &frame(0, &[1, 0, 0, 0], &[])).unwrap(),
            vec![1]
        );
        assert_eq!(
            run("TX-FINAL", &frame(0, &[1, 0, 0, 100_001], &[])).unwrap(),
            vec![1]
        );
        let eq_nonfinal = frame(
            0,
            &[1, 500_000_000, 500_000_000, 2, u32::MAX, u32::MAX - 1],
            &[],
        );
        assert_eq!(run("TX-FINAL", &eq_nonfinal).unwrap(), vec![2]);
        let all_final = frame(0, &[1, 500_000_000, 500_000_000, 1, u32::MAX], &[]);
        assert_eq!(run("TX-FINAL", &all_final).unwrap(), vec![0]);
    }

    #[test]
    fn codec_size_and_script_timelocks() {
        assert_eq!(
            run("CODEC-SIZE", &frame(0, &[0], &[0xfd, 1, 0, 0])).unwrap(),
            vec![1]
        );
        assert_eq!(
            run("CODEC-SIZE", &frame(0, &[0], &[0xfd, 1, 0])).unwrap(),
            vec![2]
        );
        assert_eq!(
            run(
                "CODEC-SIZE",
                &frame(0, &[33_554_432], &[0xff, 0, 0, 0, 0, 1, 0, 0, 0])
            )
            .unwrap(),
            vec![5]
        );
        assert_eq!(
            run("CODEC-SIZE", &frame(0, &[33_554_433], &[0])).unwrap(),
            vec![1]
        );
        assert_eq!(
            run("CODEC-SIZE", &frame(0, &[253], &[0xfd, 253, 0])).unwrap(),
            [0, 253, 0, 0, 0, 0, 0, 0, 0]
        );

        assert_eq!(
            run("SCR-65", &frame(0, &[388_380, 0, u32::MAX], &[255])).unwrap(),
            vec![0]
        );
        assert_eq!(
            run(
                "SCR-65",
                &frame(0, &[388_380, 0, u32::MAX], &[6, 0, 0, 0, 0, 0, 0])
            )
            .unwrap(),
            vec![0]
        );
        assert_eq!(
            run("SCR-65", &frame(1, &[1, 0, 0], &[255])).unwrap(),
            vec![2]
        );
        assert_eq!(
            run("SCR-65", &frame(1, &[1, 0, 0], &[6, 0, 0, 0, 0, 0, 0])).unwrap(),
            vec![5]
        );
        assert_eq!(
            run("SCR-65", &frame(1, &[1, 0, 0], &[1, 0x81])).unwrap(),
            vec![6]
        );
        assert_eq!(
            run("SCR-65", &frame(1, &[1, 0, u32::MAX], &[0])).unwrap(),
            vec![7]
        );
        assert_eq!(
            run(
                "SCR-112",
                &frame(0, &[419_327, 1, u32::MAX], &[6, 0, 0, 0, 0, 0, 0])
            )
            .unwrap(),
            vec![0]
        );
        assert_eq!(
            run("SCR-112", &frame(1, &[1, 0x8000_0000, 10], &[1, 10])).unwrap(),
            vec![0]
        );
        assert_eq!(
            run("SCR-112", &frame(1, &[1, 2, 10], &[7])).unwrap(),
            vec![1]
        );
    }
}
