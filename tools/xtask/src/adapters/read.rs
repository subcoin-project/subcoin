use subcoin_chainstate::lease::{self, LeaseCheck};
use subcoin_rpc::codec::{self, EncodeError, MethodKind, PostPin, PostPinStatus, Reply};

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    match (rule, input) {
        ("LOCAL-READ", [1, 0 | 1, payload @ ..]) => read(payload),
        ("LOCAL-RPC", [1, 0 | 1, method, payload @ ..]) => rpc(*method, payload),
        ("LOCAL-READ" | "LOCAL-RPC", _) => Ok(vec![1]),
        _ => Err(format!("unknown rule: {rule}")),
    }
}

fn read(payload: &[u8]) -> Result<Vec<u8>, String> {
    let ([pin, observed, latest], [a, b, c, d, identity @ (0 | 1), kind @ 0..=2]) =
        payload.as_chunks::<8>()
    else {
        return Ok(vec![1]);
    };
    // The frame rejects zero observed generation even on an expired lease.
    let reply_generation = u64::from_le_bytes(*observed);
    if reply_generation == 0 {
        return Ok(vec![1]);
    }
    // The projection collapses all identity comparisons into one bit. Only
    // equality matters for the omitted boot and job IDs, and age starts at zero.
    let decision = lease::authorize(LeaseCheck {
        boot: 1,
        plan_id: 1,
        pin_generation: u64::from_le_bytes(*pin),
        current_generation: u64::from_le_bytes(*latest),
        reply_boot: 1,
        reply_id: 1,
        reply_generation,
        lease_start_ms: 0,
        now_ms: u32::from_le_bytes([*a, *b, *c, *d]).into(),
        query_matches: *identity == 1,
        rules_match: true,
        tip_matches: true,
    });
    match decision {
        lease::CORRUPT => Ok(vec![1]),
        lease::EXPIRED => Ok(vec![5]),
        lease::CONFLICT | lease::UNSUPPORTED | lease::STALE => Ok(vec![2]),
        lease::OK if *kind == 0 => Ok(vec![3]),
        lease::OK => {
            let mut out = vec![0];
            out.extend_from_slice(pin);
            out.push(*kind);
            Ok(out)
        }
        _ => Err(format!("unknown lease decision: {decision}")),
    }
}

fn rpc(method: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    let ([id, generation], [outcome, identity @ (0 | 1)]) = payload.as_chunks::<8>() else {
        return Ok(vec![1]);
    };
    let method = match method {
        0 => MethodKind::Tip,
        1 => MethodKind::Header,
        2 => MethodKind::Coin,
        _ => return Ok(vec![1]),
    };
    let status = match outcome {
        0 => PostPinStatus::Absent,
        1 => PostPinStatus::Unavailable,
        2 => PostPinStatus::Expired,
        3 => PostPinStatus::Busy,
        _ => return Ok(vec![1]),
    };
    let reply = Reply::PostPin {
        id: u64::from_le_bytes(*id),
        generation: u64::from_le_bytes(*generation),
        body: PostPin::Status { method, status },
    };
    match codec::encode(&reply) {
        Err(EncodeError::ZeroId | EncodeError::ZeroGeneration | EncodeError::AbsentTip) => {
            Ok(vec![1])
        }
        Err(e) => Err(e.to_string()),
        Ok(_) if *identity == 0 => Ok(vec![2]),
        Ok(bytes) => super::ok_payload(&bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::run;

    #[test]
    fn read_domain_precedes_expiry_and_unavailable() {
        let mut frame = [0xff; 32];
        frame[..2].copy_from_slice(&[1, 1]);
        frame[26..30].copy_from_slice(&4999u32.to_le_bytes());
        frame[30..].copy_from_slice(&[1, 1]);
        let check = |raw: &[u8]| run("LOCAL-READ", raw).unwrap();
        assert_eq!(
            check(&frame),
            [0, 255, 255, 255, 255, 255, 255, 255, 255, 1]
        );
        assert_eq!(check(&frame[..31]), [1]);
        assert_eq!(check(&[&frame[..], &[0]].concat()), [1]);
        frame[30..].fill(0);
        assert_eq!(check(&frame), [2]);
        frame[26..30].copy_from_slice(&5000u32.to_le_bytes());
        assert_eq!(check(&frame), [5]);
        for start in [2, 10, 18] {
            let mut bad = frame;
            bad[start..start + 8].fill(0);
            assert_eq!(check(&bad), [1]);
        }
        for (index, byte) in [(0, 2), (1, 2), (30, 2), (31, 3)] {
            let mut bad = frame;
            bad[index] = byte;
            assert_eq!(check(&bad), [1]);
        }
    }

    #[test]
    fn projection_contract_v1_examples_and_precedence() {
        let mut frame = [0; 21];
        frame[..3].copy_from_slice(&[1, 0, 2]);
        frame[3..11].copy_from_slice(&7u64.to_le_bytes());
        frame[11..19].copy_from_slice(&42u64.to_le_bytes());
        frame[20] = 1;
        let check = |raw: &[u8]| run("LOCAL-RPC", raw).unwrap();
        assert_eq!(
            check(&frame),
            b"\0{\"id\":\"7\",\"generation\":\"42\",\"status\":\"absent\"}\n"
        );
        assert_eq!(check(&frame[..20]), [1]);
        assert_eq!(check(&[&frame[..], &[0]].concat()), [1]);
        frame[20] = 0;
        assert_eq!(check(&frame), [2]);
        for (index, byte) in [
            (0, 2),
            (1, 2),
            (2, 3),
            (2, 0),
            (3, 0),
            (11, 0),
            (19, 4),
            (20, 2),
        ] {
            let mut bad = frame;
            bad[index] = byte;
            assert_eq!(check(&bad), [1]);
        }
        frame[3..19].fill(0xff);
        frame[19..].copy_from_slice(&[3, 1]);
        assert_eq!(check(&frame), b"\0{\"id\":\"18446744073709551615\",\"generation\":\"18446744073709551615\",\"status\":\"busy\"}\n");
    }
}
