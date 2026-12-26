use std::cell::Cell;

use subcoin_consensus::engine::{EvalContext, SignatureChecker};
use subcoin_consensus::{
    Error, eval::eval, flags::ScriptFlags, fragment::ScriptVersion, stack::Stack,
};
use subcoin_node::crypto::ScriptVerifier;

const EXAMPLES_CSV: &str = include_str!("../../../fixtures/script/opcode-examples.csv");
const EXPECTED_CASES: usize = 112;
const MAX_SCRIPT_BYTES: usize = 10_000;

#[derive(Default)]
struct RejectingChecker(Cell<usize>);

impl RejectingChecker {
    fn reject(&self) -> Error {
        self.0.set(self.0.get().saturating_add(1));
        Error::Invalid("UNEXPECTED_SIG_CHECK")
    }
}

impl SignatureChecker for RejectingChecker {
    fn check_ecdsa(&self, _: &[u8], _: &[u8], _: &[u8], _: ScriptVersion) -> Result<bool, Error> {
        Err(self.reject())
    }
    fn check_schnorr(&self, _: &[u8], _: &[u8], _: u32) -> Result<(), Error> {
        Err(self.reject())
    }
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, &'static str> {
    let nibble = |b| match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err("invalid-hex"),
    };
    let (chunks, tail) = hex.as_bytes().as_chunks::<2>();
    if !tail.is_empty() {
        return Err("odd-hex");
    }
    if chunks.len() > MAX_SCRIPT_BYTES {
        return Err("script-too-large");
    }
    chunks
        .iter()
        .map(|&[hi, lo]| Ok((nibble(hi)? << 4) | nibble(lo)?))
        .collect()
}

fn parse_row(line: &str) -> Result<(&str, &str, &str, &str), &'static str> {
    let mut c = line.split(',');
    match (c.next(), c.next(), c.next(), c.next(), c.next()) {
        (Some(id), Some(hex), Some(err), Some(stack), None) => Ok((id, hex, err, stack)),
        _ => Err("malformed-row"),
    }
}

fn format_stack(stack: &[Vec<u8>]) -> String {
    if stack.is_empty() {
        return String::from("-");
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::new();
    for (i, item) in stack.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        if item.is_empty() {
            out.push('_');
            continue;
        }
        for &b in item {
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 0x0f)] as char);
        }
    }
    out
}

fn eval_base(
    script: &[u8],
    crypto: &ScriptVerifier,
    checker: &RejectingChecker,
) -> (Result<(), Error>, Stack) {
    let ctx = EvalContext {
        version: ScriptVersion::Base,
        flags: ScriptFlags {
            p2sh: false,
            dersig: false,
            cltv: false,
            csv: false,
            witness: false,
            nulldummy: false,
            taproot: false,
        },
        tx_version: 0,
        lock_time: 0,
        sequence: 0,
        script,
    };
    let mut stack = Stack::new();
    (eval(&ctx, &mut stack, None, crypto, checker), stack)
}

#[test]
fn base_opcode_examples_csv() {
    let (crypto, checker) = (ScriptVerifier::new(), RejectingChecker::default());
    let mut lines = EXAMPLES_CSV.lines();
    assert_eq!(lines.next(), Some("id,script_hex,error,stack"));
    let mut count = 0usize;
    for line in lines {
        count = count.checked_add(1).expect("row count overflow");
        let (id, hex, exp_err, exp_stack) = parse_row(line).expect("valid csv row");
        assert_eq!(id, format!("X{count:03}"), "ordered unique id");
        let script = decode_hex(hex).expect("valid script hex");
        let (res, stack) = eval_base(&script, &crypto, &checker);
        assert_eq!(checker.0.get(), 0, "{id}: unexpected signature check");
        if exp_err == "OK" {
            assert_eq!(res, Ok(()), "{id}: expected OK");
            assert_eq!(format_stack(&stack), exp_stack, "{id}: stack mismatch");
        } else {
            assert_eq!(exp_stack, "-", "{id}: error stack sentinel");
            assert_eq!(res, Err(Error::Invalid(exp_err)), "{id}: error mismatch");
        }
    }
    assert_eq!(count, EXPECTED_CASES);
}
