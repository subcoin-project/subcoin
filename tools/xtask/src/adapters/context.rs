use super::{parse_header, read_height};
use subcoin_consensus::{native::bip30_enforce, precheck::PrecheckError};

pub(super) fn run(rule: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    let (Some(net), Some(height)) = (parse_header(input), read_height(input, false)) else {
        return Ok(vec![1]);
    };
    if rule == "DEP-90" {
        use subcoin_consensus::buried;
        let Ok(version) = <[u8; 4]>::try_from(&input[6..]) else {
            return Ok(vec![1]);
        };
        let active = buried::active(net, height);
        return Ok(
            if buried::valid_version(active, i32::from_le_bytes(version)) {
                vec![0, buried::mask(active)]
            } else {
                vec![2]
            },
        );
    }
    if rule != "COIN-30" {
        return Err(format!("unknown context rule {rule}"));
    }
    let Ok(frame) = <&[u8; 72]>::try_from(input) else {
        return Ok(vec![1]);
    };
    let hash = frame[6..38].try_into().map_err(|_| "candidate hash")?;
    let ancestor = frame[39..71].try_into().map_err(|_| "ancestor hash")?;
    let ancestor = match frame[38] {
        0 if ancestor == &[0; 32] => None,
        1 => Some(ancestor),
        _ => return Ok(vec![1]),
    };
    if frame[71] > 1 {
        return Ok(vec![1]);
    }
    match bip30_enforce(net, height, hash, ancestor) {
        Ok(true) if frame[71] == 1 => Ok(vec![2]),
        Ok(check) => Ok(vec![0, u8::from(check)]),
        Err(PrecheckError::Unsupported("unexpected-bip34-ancestor")) => Ok(vec![1]),
        Err(PrecheckError::Unsupported("missing-bip34-ancestor")) => Ok(vec![3]),
        Err(e) => Err(format!("unexpected BIP30 decision {e:?}")),
    }
}
