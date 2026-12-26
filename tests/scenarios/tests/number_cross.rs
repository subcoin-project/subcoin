use subcoin_consensus::number::{ScriptNum, ScriptNumError};

fn oracle(bytes: &[u8]) -> i64 {
    if bytes.is_empty() {
        return 0;
    }
    let neg = bytes[bytes.len() - 1] & 0x80 != 0;
    let mut mag: u64 = 0;
    for (idx, &b) in bytes.iter().enumerate().rev() {
        let masked = if idx == bytes.len() - 1 { b & 0x7f } else { b };
        mag = mag * 256 + u64::from(masked);
    }
    if neg { -(mag as i64) } else { mag as i64 }
}

fn encode(value: i64) -> Vec<u8> {
    if value == 0 {
        return Vec::new();
    }
    let neg = value < 0;
    let mut abs = value.unsigned_abs();
    let mut out = Vec::new();
    while abs != 0 {
        out.push((abs & 0xff) as u8);
        abs >>= 8;
    }
    if out[out.len() - 1] & 0x80 != 0 {
        out.push(if neg { 0x80 } else { 0x00 });
    } else if neg {
        *out.last_mut().unwrap() |= 0x80;
    }
    out
}

fn expected(bytes: &[u8], max: usize, minimal: bool) -> Result<ScriptNum, ScriptNumError> {
    if bytes.len() > max {
        return Err(ScriptNumError::Overflow);
    }
    let value = oracle(bytes);
    if minimal && encode(value).as_slice() != bytes {
        return Err(ScriptNumError::NonMinimal);
    }
    Ok(ScriptNum::new(value))
}

fn check(bytes: &[u8]) {
    for minimal in [false, true] {
        assert_eq!(
            ScriptNum::from_bytes(bytes, minimal),
            expected(bytes, 4, minimal)
        );
        assert_eq!(
            ScriptNum::from_bytes_5(bytes, minimal),
            expected(bytes, 5, minimal)
        );
    }
}

fn prefixes(len: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for b in [0u8, 1, 0x7f, 0x80, 0xff] {
        out.push(vec![b; len - 1]);
    }
    let mut p = vec![0u8; len - 1];
    p[0] = 1;
    out.push(p);
    let mut p = vec![0u8; len - 1];
    p[len - 2] = 0x80;
    out.push(p);
    let mut p = vec![0u8; len - 1];
    p[0] = 0xff;
    p[1] = 0x7f;
    out.push(p);
    out
}

#[test]
fn exhaustive_lengths_0_1_2() {
    check(&[]);
    for a in 0..=255u8 {
        check(&[a]);
        for b in 0..=255u8 {
            check(&[a, b]);
        }
    }
}

#[test]
fn boundary_lengths_3_to_6_every_final_byte() {
    for len in 3..=6usize {
        for prefix in prefixes(len) {
            for last in 0..=255u8 {
                let mut bytes = prefix.clone();
                bytes.push(last);
                check(&bytes);
            }
        }
    }
}
