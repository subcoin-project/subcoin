use sha2::{Digest, Sha256};
use subcoin_consensus::Error;
use subcoin_consensus::control::verify_control_commitment;
use subcoin_consensus::witness::{
    TaprootLeafKind, WITNESS_V1_TAPROOT_SIZE, WitnessDispatch, WitnessError, WitnessFlags,
    WitnessNesting, WitnessProgram, dispatch_witness_program,
};

const MAX_FRAME_BYTES: usize = 8_000_009;
const MAX_ITEM_COUNT: usize = 1_000_000;
const MAX_ITEM_BYTES: usize = 4_000_000;

fn parse_bool(b: u8) -> Option<bool> {
    (b <= 1).then_some(b == 1)
}

fn parse_frame(input: &[u8]) -> Option<(bool, bool, bool, Vec<&[u8]>)> {
    (input.len() <= MAX_FRAME_BYTES).then_some(())?;
    super::parse_header(input)?;
    let (h, mut rest) = input.split_first_chunk::<9>()?;
    let (tap, p2sh, ok) = (parse_bool(h[2])?, parse_bool(h[3])?, parse_bool(h[4])?);
    let count = usize::try_from(u32::from_le_bytes([h[5], h[6], h[7], h[8]])).ok()?;
    (count <= MAX_ITEM_COUNT && count <= rest.len() / 4).then_some(())?;
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let (len_b, after) = rest.split_first_chunk::<4>()?;
        let len = usize::try_from(u32::from_le_bytes(*len_b)).ok()?;
        (len <= MAX_ITEM_BYTES).then_some(())?;
        let (item, tail) = after.split_at_checked(len)?;
        items.push(item);
        rest = tail;
    }
    rest.is_empty().then_some((tap, p2sh, ok, items))
}

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    if rule != "SCR-341" {
        return Err(format!("unsupported rule: {rule}"));
    }
    let Some((taproot, p2sh, commitment_ok, items)) = parse_frame(input) else {
        return Ok(vec![0x01]);
    };
    let mut v1 = [0u8; 34];
    (v1[0], v1[1]) = (0x51, WITNESS_V1_TAPROOT_SIZE as u8);
    let program = WitnessProgram::decode(&v1)
        .ok_or_else(|| "failed to decode native v1 program".to_string())?;
    let nesting = if p2sh {
        WitnessNesting::P2sh
    } else {
        WitnessNesting::Bare
    };
    let flags = WitnessFlags {
        p2sh: true,
        witness: true,
        taproot,
    };
    match dispatch_witness_program(program, nesting, &items, flags) {
        Ok(WitnessDispatch::TaprootUnactivated { .. } | WitnessDispatch::UnknownVersion { .. }) => {
            Ok(vec![0x00, 0x00, 0x00])
        }
        Ok(WitnessDispatch::TaprootKeyPath { annex, .. }) => {
            Ok(vec![0x00, 0x01, u8::from(annex.is_some())])
        }
        Ok(WitnessDispatch::TaprootScriptPath {
            output_key,
            control,
            script,
            annex,
            ..
        }) => {
            // Only the projection supplies the commitment result.
            match verify_control_commitment(
                &control,
                script,
                output_key,
                false,
                &|b| Sha256::digest(b).into(),
                &|_, _, _, _| commitment_ok,
            ) {
                Ok(v) => Ok(vec![
                    0x00,
                    match v.leaf_kind {
                        TaprootLeafKind::Tapscript => 0x02,
                        TaprootLeafKind::Unknown(_) => 0x03,
                    },
                    u8::from(annex.is_some()),
                ]),
                Err(Error::Invalid("WITNESS_PROGRAM_MISMATCH")) => Ok(vec![0x06]),
                Err(e) => Err(format!("unexpected control error: {e:?}")),
            }
        }
        Err(WitnessError::EmptyWitness) => Ok(vec![0x02]),
        Err(WitnessError::TaprootWrongControlSize) => Ok(vec![0x05]),
        Ok(other) => Err(format!("unexpected witness dispatch: {other:?}")),
        Err(e) => Err(format!("unexpected witness error: {e}")),
    }
}

#[test]
fn empty_witness_distinguishes_native_taproot_from_wrapped_v1() {
    for net in 0..=1 {
        for (enabled, wrapped, expected) in [
            (0, 0, &[0, 0, 0][..]),
            (0, 1, &[0, 0, 0]),
            (1, 0, &[2]),
            (1, 1, &[0, 0, 0]),
        ] {
            for commitment in 0..=1 {
                let input = [1, net, enabled, wrapped, commitment, 0, 0, 0, 0];
                assert_eq!(run("SCR-341", &input).unwrap(), expected, "{input:?}");
            }
        }
    }
}
