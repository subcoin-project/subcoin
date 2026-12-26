//! Byte-level Bitcoin Script push decoding, minimal-push classification, push-only checks,
//! and BIP 342 Tapscript `OP_SUCCESSx` scanning (`no_std`, allocation-free, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const OP_0: u8 = 0x00;
pub const OP_PUSHDATA1: u8 = 0x4c;
pub const OP_PUSHDATA2: u8 = 0x4d;
pub const OP_PUSHDATA4: u8 = 0x4e;
pub const OP_1NEGATE: u8 = 0x4f;
pub const OP_RESERVED: u8 = 0x50;
pub const OP_1: u8 = 0x51;
pub const OP_16: u8 = 0x60;
pub const MAX_SCRIPT_ELEMENT_SIZE: usize = 520;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    OffsetOutOfBounds,
    TruncatedLength,
    TruncatedPayload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Op<'a> {
    pub opcode: u8,
    pub data: Option<&'a [u8]>,
    pub next: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

pub struct SpecOp {
    pub opcode: u8,
    pub data: Option<Seq<u8>>,
    pub next: int,
}

pub open spec fn op_view<'a>(op: Op<'a>) -> SpecOp {
    SpecOp {
        opcode: op.opcode,
        data: match op.data {
            Some(d) => Some(d@),
            None => None,
        },
        next: op.next as int,
    }
}

pub open spec fn get_op_view<'a>(
    res: Result<Option<Op<'a>>, PushError>,
) -> Result<Option<SpecOp>, PushError> {
    match res {
        Ok(Some(op)) => Ok(Some(op_view(op))),
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    }
}

pub open spec fn spec_is_data_push_opcode(opcode: u8) -> bool {
    opcode <= 0x4eu8
}

pub open spec fn spec_pushdata_len_width(opcode: u8) -> nat {
    if opcode == 0x4cu8 {
        1
    } else if opcode == 0x4du8 {
        2
    } else if opcode == 0x4eu8 {
        4
    } else {
        0
    }
}

pub open spec fn spec_le_nat(bytes: Seq<u8>) -> nat
    decreases bytes.len(),
{
    if bytes.len() == 0 {
        0
    } else {
        bytes[0] as nat + 256 * spec_le_nat(bytes.subrange(1, bytes.len() as int))
    }
}

pub open spec fn spec_push_payload_len(script: Seq<u8>, offset: int) -> nat
    recommends
        0 <= offset && offset < script.len(),
        spec_is_data_push_opcode(script[offset]),
        offset + 1 + spec_pushdata_len_width(script[offset]) <= script.len(),
{
    let opcode = script[offset];
    let after_op = offset + 1;
    if opcode < 0x4cu8 {
        opcode as nat
    } else if opcode == 0x4cu8 {
        script[after_op] as nat
    } else if opcode == 0x4du8 {
        script[after_op] as nat + 256 * (script[after_op + 1] as nat)
    } else {
        script[after_op] as nat
            + 256 * (script[after_op + 1] as nat)
            + 65_536 * (script[after_op + 2] as nat)
            + 16_777_216 * (script[after_op + 3] as nat)
    }
}

pub open spec fn spec_get_op(script: Seq<u8>, offset: int) -> Result<Option<SpecOp>, PushError> {
    if offset < 0 || offset > script.len() {
        Err(PushError::OffsetOutOfBounds)
    } else if offset == script.len() {
        Ok(None)
    } else {
        let opcode = script[offset];
        let after_op = offset + 1;
        if !spec_is_data_push_opcode(opcode) {
            Ok(Some(SpecOp {
                opcode,
                data: None,
                next: after_op,
            }))
        } else {
            let width = spec_pushdata_len_width(opcode);
            let data_start = after_op + width;
            if data_start > script.len() {
                Err(PushError::TruncatedLength)
            } else {
                let payload_len = spec_push_payload_len(script, offset);
                let data_end = data_start + payload_len;
                if data_end > script.len() {
                    Err(PushError::TruncatedPayload)
                } else {
                    Ok(Some(SpecOp {
                        opcode,
                        data: Some(script.subrange(data_start, data_end)),
                        next: data_end,
                    }))
                }
            }
        }
    }
}

pub open spec fn spec_is_push_only_opcode(opcode: u8) -> bool {
    opcode <= 0x60u8
}

pub open spec fn spec_is_op_success(opcode: u8) -> bool {
    opcode == 80u8
        || opcode == 98u8
        || (126u8 <= opcode && opcode <= 129u8)
        || (131u8 <= opcode && opcode <= 134u8)
        || (137u8 <= opcode && opcode <= 138u8)
        || (141u8 <= opcode && opcode <= 142u8)
        || (149u8 <= opcode && opcode <= 153u8)
        || (187u8 <= opcode && opcode <= 254u8)
}

pub open spec fn spec_is_push_only_from(script: Seq<u8>, offset: int) -> bool
    decreases (if 0 <= offset && offset <= script.len() {
        (script.len() - offset) as nat
    } else {
        0 as nat
    }),
{
    if offset < 0 || offset > script.len() {
        false
    } else if offset == script.len() {
        true
    } else {
        match spec_get_op(script, offset) {
            Ok(Some(op)) =>
                spec_is_push_only_opcode(op.opcode)
                && offset < op.next
                && op.next <= script.len()
                && spec_is_push_only_from(script, op.next),
            _ => false,
        }
    }
}

pub open spec fn spec_is_push_only(script: Seq<u8>) -> bool {
    spec_is_push_only_from(script, 0)
}

pub open spec fn spec_is_push_only_rem(rem: Seq<u8>) -> bool
    decreases rem.len(),
{
    if rem.len() == 0 {
        true
    } else {
        match spec_get_op(rem, 0) {
            Ok(Some(op)) =>
                spec_is_push_only_opcode(op.opcode)
                && 0 < op.next
                && op.next <= rem.len()
                && spec_is_push_only_rem(rem.subrange(op.next, rem.len() as int)),
            _ => false,
        }
    }
}

pub open spec fn spec_scan_tapscript_op_success_from(
    script: Seq<u8>,
    offset: int,
) -> Result<Option<u8>, PushError>
    decreases (if 0 <= offset && offset <= script.len() {
        (script.len() - offset) as nat
    } else {
        0 as nat
    }),
{
    if offset < 0 || offset > script.len() {
        Err(PushError::OffsetOutOfBounds)
    } else if offset == script.len() {
        Ok(None)
    } else {
        match spec_get_op(script, offset) {
            Err(e) => Err(e),
            Ok(None) => Ok(None),
            Ok(Some(op)) => {
                if spec_is_op_success(op.opcode) {
                    Ok(Some(op.opcode))
                } else if offset < op.next && op.next <= script.len() {
                    spec_scan_tapscript_op_success_from(script, op.next)
                } else {
                    Err(PushError::OffsetOutOfBounds)
                }
            }
        }
    }
}

pub open spec fn spec_scan_tapscript_op_success(script: Seq<u8>) -> Result<Option<u8>, PushError> {
    spec_scan_tapscript_op_success_from(script, 0)
}

pub open spec fn spec_scan_tapscript_op_success_rem(rem: Seq<u8>) -> Result<Option<u8>, PushError>
    decreases rem.len(),
{
    if rem.len() == 0 {
        Ok(None)
    } else {
        match spec_get_op(rem, 0) {
            Err(e) => Err(e),
            Ok(None) => Ok(None),
            Ok(Some(op)) => {
                if spec_is_op_success(op.opcode) {
                    Ok(Some(op.opcode))
                } else if 0 < op.next && op.next <= rem.len() {
                    spec_scan_tapscript_op_success_rem(rem.subrange(op.next, rem.len() as int))
                } else {
                    Err(PushError::OffsetOutOfBounds)
                }
            }
        }
    }
}

pub open spec fn spec_valid_no_success_prefix(
    script: Seq<u8>,
    start: int,
    target: int,
) -> bool
    decreases (if 0 <= start && start <= target && target <= script.len() {
        (target - start) as nat
    } else {
        0 as nat
    }),
{
    if start < 0 || start > target || target > script.len() {
        false
    } else if start == target {
        true
    } else {
        match spec_get_op(script, start) {
            Ok(Some(op)) =>
                !spec_is_op_success(op.opcode)
                && start < op.next
                && op.next <= target
                && spec_valid_no_success_prefix(script, op.next, target),
            _ => false,
        }
    }
}

proof fn lemma_get_op_bounds(script: Seq<u8>, offset: int)
    ensures
        match spec_get_op(script, offset) {
            Ok(Some(op)) =>
                0 <= offset
                && offset < op.next
                && op.next <= script.len()
                && op.opcode == script[offset]
                && (spec_is_data_push_opcode(op.opcode) ==> match op.data {
                    Some(d) => {
                        let start = offset + 1 + spec_pushdata_len_width(op.opcode);
                        start <= op.next
                            && d == script.subrange(start, op.next)
                            && d.len() == spec_push_payload_len(script, offset)
                    }
                    None => false,
                })
                && (!spec_is_data_push_opcode(op.opcode) ==>
                    op.data == None::<Seq<u8>> && op.next == offset + 1),
            Ok(None) => offset == script.len(),
            Err(_) => true,
        },
{
}

proof fn lemma_push_payload_len_matches_le_nat(script: Seq<u8>, offset: int)
    requires
        0 <= offset && offset < script.len(),
        0x4cu8 <= script[offset] && script[offset] <= 0x4eu8,
        offset + 1 + spec_pushdata_len_width(script[offset]) <= script.len(),
    ensures
        spec_push_payload_len(script, offset)
            == spec_le_nat(
                script.subrange(offset + 1, offset + 1 + spec_pushdata_len_width(script[offset])),
            ),
{
    let after_op = offset + 1;
    let opcode = script[offset];
    let w = spec_pushdata_len_width(opcode);
    let s = script.subrange(after_op, after_op + w);
    if opcode == 0x4cu8 {
        let s1 = s.subrange(1, 1);
        assert(s.len() == 1);
        assert(s[0] == script[after_op]);
        assert(s1.len() == 0);
        assert(spec_le_nat(s1) == 0);
        assert(spec_le_nat(s) == s[0] as nat + 256 * spec_le_nat(s1));
    } else if opcode == 0x4du8 {
        let s1 = s.subrange(1, 2);
        let s2 = s1.subrange(1, 1);
        assert(s.len() == 2);
        assert(s[0] == script[after_op]);
        assert(s[1] == script[after_op + 1]);
        assert(s1.len() == 1);
        assert(s1[0] == s[1]);
        assert(s2.len() == 0);
        assert(spec_le_nat(s2) == 0);
        assert(spec_le_nat(s1) == s1[0] as nat + 256 * spec_le_nat(s2));
        assert(spec_le_nat(s) == s[0] as nat + 256 * spec_le_nat(s1));
    } else {
        let s1 = s.subrange(1, 4);
        let s2 = s1.subrange(1, 3);
        let s3 = s2.subrange(1, 2);
        let s4 = s3.subrange(1, 1);
        assert(opcode == 0x4eu8);
        assert(s.len() == 4);
        assert(s[0] == script[after_op]);
        assert(s[1] == script[after_op + 1]);
        assert(s[2] == script[after_op + 2]);
        assert(s[3] == script[after_op + 3]);
        assert(s1.len() == 3);
        assert(s1[0] == s[1]);
        assert(s1[1] == s[2]);
        assert(s1[2] == s[3]);
        assert(s2.len() == 2);
        assert(s2[0] == s1[1]);
        assert(s2[1] == s1[2]);
        assert(s3.len() == 1);
        assert(s3[0] == s2[1]);
        assert(s4.len() == 0);
        assert(spec_le_nat(s4) == 0);
        assert(spec_le_nat(s3) == s3[0] as nat + 256 * spec_le_nat(s4));
        assert(spec_le_nat(s2) == s2[0] as nat + 256 * spec_le_nat(s3));
        assert(spec_le_nat(s1) == s1[0] as nat + 256 * spec_le_nat(s2));
        assert(spec_le_nat(s) == s[0] as nat + 256 * spec_le_nat(s1));
    }
}

proof fn lemma_get_op_subrange(script: Seq<u8>, offset: int)
    requires
        0 <= offset && offset <= script.len(),
    ensures
        match spec_get_op(script, offset) {
            Ok(Some(op)) => spec_get_op(script.subrange(offset, script.len() as int), 0)
                == Ok(Some(SpecOp {
                    opcode: op.opcode,
                    data: op.data,
                    next: op.next - offset,
                })),
            Ok(None) => spec_get_op(script.subrange(offset, script.len() as int), 0) == Ok(None),
            Err(e) => spec_get_op(script.subrange(offset, script.len() as int), 0) == Err(e),
        },
{
    let rem = script.subrange(offset, script.len() as int);
    if offset < script.len() {
        assert(rem[0] == script[offset]);
        let opcode = script[offset];
        if spec_is_data_push_opcode(opcode) {
            let width = spec_pushdata_len_width(opcode);
            if offset + 1 + width <= script.len() {
                if opcode == 0x4cu8 {
                    assert(rem[1] == script[offset + 1]);
                } else if opcode == 0x4du8 {
                    assert(rem[1] == script[offset + 1]);
                    assert(rem[2] == script[offset + 2]);
                } else if opcode == 0x4eu8 {
                    assert(rem[1] == script[offset + 1]);
                    assert(rem[2] == script[offset + 2]);
                    assert(rem[3] == script[offset + 3]);
                    assert(rem[4] == script[offset + 4]);
                }
                let payload_len = spec_push_payload_len(script, offset);
                assert(spec_push_payload_len(rem, 0) == payload_len);
                let data_start = offset + 1 + width;
                let data_end = data_start + payload_len;
                if data_end <= script.len() {
                    assert(script.subrange(data_start, data_end)
                        =~= rem.subrange((1 + width) as int, (1 + width + payload_len) as int));
                }
            }
        }
    }
}

proof fn lemma_is_push_only_from_eq_rem(script: Seq<u8>, offset: int)
    requires
        0 <= offset && offset <= script.len(),
    ensures
        spec_is_push_only_from(script, offset)
            == spec_is_push_only_rem(script.subrange(offset, script.len() as int)),
    decreases (script.len() - offset) as nat,
{
    let rem = script.subrange(offset, script.len() as int);
    lemma_get_op_subrange(script, offset);
    if offset < script.len() {
        match spec_get_op(script, offset) {
            Ok(Some(op)) => {
                lemma_get_op_bounds(script, offset);
                if spec_is_push_only_opcode(op.opcode) {
                    lemma_is_push_only_from_eq_rem(script, op.next);
                    assert(rem.subrange(op.next - offset, rem.len() as int)
                        =~= script.subrange(op.next, script.len() as int));
                }
            }
            _ => {}
        }
    }
}

proof fn lemma_is_push_only_eq_rem(script: Seq<u8>)
    ensures
        spec_is_push_only(script) == spec_is_push_only_rem(script),
{
    lemma_is_push_only_from_eq_rem(script, 0);
    assert(script.subrange(0, script.len() as int) =~= script);
}

proof fn lemma_scan_tapscript_from_eq_rem(script: Seq<u8>, offset: int)
    requires
        0 <= offset && offset <= script.len(),
    ensures
        spec_scan_tapscript_op_success_from(script, offset)
            == spec_scan_tapscript_op_success_rem(script.subrange(offset, script.len() as int)),
    decreases (script.len() - offset) as nat,
{
    let rem = script.subrange(offset, script.len() as int);
    lemma_get_op_subrange(script, offset);
    if offset < script.len() {
        match spec_get_op(script, offset) {
            Ok(Some(op)) => {
                lemma_get_op_bounds(script, offset);
                if !spec_is_op_success(op.opcode) {
                    lemma_scan_tapscript_from_eq_rem(script, op.next);
                    assert(rem.subrange(op.next - offset, rem.len() as int)
                        =~= script.subrange(op.next, script.len() as int));
                }
            }
            _ => {}
        }
    }
}

proof fn lemma_scan_tapscript_op_success_eq_rem(script: Seq<u8>)
    ensures
        spec_scan_tapscript_op_success(script) == spec_scan_tapscript_op_success_rem(script),
{
    lemma_scan_tapscript_from_eq_rem(script, 0);
    assert(script.subrange(0, script.len() as int) =~= script);
}

proof fn lemma_get_op_append_ok(prefix: Seq<u8>, tail: Seq<u8>, offset: int, op: SpecOp)
    requires
        0 <= offset && offset < prefix.len(),
        spec_get_op(prefix, offset) == Ok(Some(op)),
    ensures
        spec_get_op(prefix + tail, offset) == Ok(Some(op)),
{
    let full = prefix + tail;
    assert(full[offset] == prefix[offset]);
    let opcode = prefix[offset];
    if spec_is_data_push_opcode(opcode) {
        let width = spec_pushdata_len_width(opcode);
        if opcode == 0x4cu8 {
            assert(full[offset + 1] == prefix[offset + 1]);
        } else if opcode == 0x4du8 {
            assert(full[offset + 1] == prefix[offset + 1]);
            assert(full[offset + 2] == prefix[offset + 2]);
        } else if opcode == 0x4eu8 {
            assert(full[offset + 1] == prefix[offset + 1]);
            assert(full[offset + 2] == prefix[offset + 2]);
            assert(full[offset + 3] == prefix[offset + 3]);
            assert(full[offset + 4] == prefix[offset + 4]);
        }
        let payload_len = spec_push_payload_len(prefix, offset);
        assert(spec_push_payload_len(full, offset) == payload_len);
        let data_start = offset + 1 + width;
        let data_end = data_start + payload_len;
        assert(full.subrange(data_start, data_end) =~= prefix.subrange(data_start, data_end));
    }
}

proof fn lemma_scan_tapscript_tail_immaterial(
    prefix: Seq<u8>,
    tail: Seq<u8>,
    offset: int,
    code: u8,
)
    requires
        0 <= offset && offset <= prefix.len(),
        spec_scan_tapscript_op_success_from(prefix, offset) == Ok(Some(code)),
    ensures
        spec_scan_tapscript_op_success_from(prefix + tail, offset) == Ok(Some(code)),
    decreases (prefix.len() - offset) as nat,
{
    if offset < prefix.len() {
        match spec_get_op(prefix, offset) {
            Ok(Some(op)) => {
                lemma_get_op_bounds(prefix, offset);
                lemma_get_op_append_ok(prefix, tail, offset, op);
                if !spec_is_op_success(op.opcode) {
                    lemma_scan_tapscript_tail_immaterial(prefix, tail, op.next, code);
                }
            }
            _ => {}
        }
    }
}

proof fn lemma_scan_tapscript_skips_push_payload(script: Seq<u8>, offset: int, op: SpecOp)
    requires
        0 <= offset && offset < script.len(),
        spec_get_op(script, offset) == Ok(Some(op)),
        spec_is_data_push_opcode(op.opcode),
    ensures
        !spec_is_op_success(op.opcode),
        spec_scan_tapscript_op_success_from(script, offset)
            == spec_scan_tapscript_op_success_from(script, op.next),
{
    lemma_get_op_bounds(script, offset);
}

proof fn lemma_scan_tapscript_valid_prefix_continues(script: Seq<u8>, start: int, target: int)
    requires
        spec_valid_no_success_prefix(script, start, target),
    ensures
        spec_scan_tapscript_op_success_from(script, start)
            == spec_scan_tapscript_op_success_from(script, target),
    decreases (if 0 <= start && start <= target {
        (target - start) as nat
    } else {
        0 as nat
    }),
{
    if start < target {
        match spec_get_op(script, start) {
            Ok(Some(op)) => {
                lemma_scan_tapscript_valid_prefix_continues(script, op.next, target);
            }
            _ => {}
        }
    }
}

proof fn lemma_scan_tapscript_first_success(script: Seq<u8>, target: int, op: SpecOp)
    requires
        spec_valid_no_success_prefix(script, 0, target),
        spec_get_op(script, target) == Ok(Some(op)),
        spec_is_op_success(op.opcode),
    ensures
        spec_scan_tapscript_op_success(script) == Ok(Some(op.opcode)),
{
    lemma_get_op_bounds(script, target);
    lemma_scan_tapscript_valid_prefix_continues(script, 0, target);
}

proof fn lemma_scan_tapscript_malformed_prefix_errors(
    script: Seq<u8>,
    target: int,
    err: PushError,
)
    requires
        spec_valid_no_success_prefix(script, 0, target),
        0 <= target && target < script.len(),
        spec_get_op(script, target) == Err(err),
    ensures
        spec_scan_tapscript_op_success(script) == Err(err),
{
    lemma_scan_tapscript_valid_prefix_continues(script, 0, target);
}

proof fn lemma_scan_tapscript_converse(script: Seq<u8>, start: int)
    requires
        0 <= start && start <= script.len(),
    ensures
        match spec_scan_tapscript_op_success_from(script, start) {
            Ok(None) => spec_valid_no_success_prefix(script, start, script.len() as int),
            Ok(Some(code)) => exists|pos: int|
                #[trigger] spec_valid_no_success_prefix(script, start, pos)
                && start <= pos && pos < script.len()
                && match spec_get_op(script, pos) {
                    Ok(Some(op)) => spec_is_op_success(op.opcode) && op.opcode == code,
                    _ => false,
                },
            Err(err) => exists|pos: int|
                #[trigger] spec_valid_no_success_prefix(script, start, pos)
                && start <= pos && pos < script.len()
                && spec_get_op(script, pos) == Err(err),
        },
    decreases (script.len() - start) as nat,
{
    if start < script.len() {
        match spec_get_op(script, start) {
            Err(err) => {
                assert(spec_valid_no_success_prefix(script, start, start));
            }
            Ok(None) => {
                lemma_get_op_bounds(script, start);
            }
            Ok(Some(op)) => {
                lemma_get_op_bounds(script, start);
                if spec_is_op_success(op.opcode) {
                    assert(spec_valid_no_success_prefix(script, start, start));
                } else {
                    lemma_scan_tapscript_converse(script, op.next);
                    match spec_scan_tapscript_op_success_from(script, op.next) {
                        Ok(None) => {}
                        Ok(Some(code)) => {
                            let pos = choose|pos: int|
                                spec_valid_no_success_prefix(script, op.next, pos)
                                && op.next <= pos && pos < script.len()
                                && match spec_get_op(script, pos) {
                                    Ok(Some(op2)) =>
                                        spec_is_op_success(op2.opcode) && op2.opcode == code,
                                    _ => false,
                                };
                            assert(spec_valid_no_success_prefix(script, start, pos));
                        }
                        Err(err) => {
                            let pos = choose|pos: int|
                                spec_valid_no_success_prefix(script, op.next, pos)
                                && op.next <= pos && pos < script.len()
                                && spec_get_op(script, pos) == Err(err);
                            assert(spec_valid_no_success_prefix(script, start, pos));
                        }
                    }
                }
            }
        }
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> opcode <= 0x4eu8
))]
pub fn is_data_push_opcode(opcode: u8) -> bool {
    opcode <= 0x4e
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (opcode == 0x4cu8 ==> result == 1u8)
        && (opcode == 0x4du8 ==> result == 2u8)
        && (opcode == 0x4eu8 ==> result == 4u8)
        && ((opcode < 0x4cu8 || opcode > 0x4eu8) ==> result == 0u8)
))]
pub fn pushdata_len_width(opcode: u8) -> u8 {
    if opcode == 0x4c {
        1
    } else if opcode == 0x4d {
        2
    } else if opcode == 0x4e {
        4
    } else {
        0
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(bounds) =>
                bounds.0 as int == offset as int + 1 + len_width as int
                && bounds.1 as int == bounds.0 as int + payload_len as int
                && offset < bounds.0
                && bounds.0 <= bounds.1
                && bounds.1 <= script_len,
            None =>
                offset as int + 1 + len_width as int + payload_len as int > script_len as int,
        }
))]
pub fn payload_bounds(
    script_len: usize,
    offset: usize,
    len_width: u8,
    payload_len: usize,
) -> Option<(usize, usize)> {
    if offset >= script_len {
        return None;
    }
    let rem_after_op = script_len - offset - 1;
    let width = len_width as usize;
    if rem_after_op < width {
        return None;
    }
    let start = offset + 1 + width;
    let rem_after_len = script_len - start;
    if rem_after_len < payload_len {
        return None;
    }
    Some((start, start + payload_len))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (len == 0 ==> result == Some(0x00u8))
        && (len == 1 && first_byte == 0x81u8 ==> result == Some(0x4fu8))
        && (len == 1 && 1u8 <= first_byte && first_byte <= 16u8
            ==> result == Some((0x50u8 + first_byte) as u8))
        && (((len == 1 && first_byte != 0x81u8 && (first_byte == 0u8 || first_byte > 16u8))
            || (2 <= len && len <= 75)) ==> result == Some(len as u8))
        && (76 <= len && len <= 255 ==> result == Some(0x4cu8))
        && (256 <= len && len <= 65_535 ==> result == Some(0x4du8))
        && (65_536 <= len && len as int <= u32::MAX as int ==> result == Some(0x4eu8))
        && (len as int > u32::MAX as int ==> result == None)
))]
pub fn minimal_push_opcode(len: usize, first_byte: u8) -> Option<u8> {
    if len == 0 {
        Some(0x00)
    } else if len == 1 && first_byte == 0x81 {
        Some(0x4f)
    } else if len == 1 && (1..=16).contains(&first_byte) {
        Some(0x50 + first_byte)
    } else if len <= 75 {
        Some(len as u8)
    } else if len <= 255 {
        Some(0x4c)
    } else if len <= 65_535 {
        Some(0x4d)
    } else if len <= u32::MAX as usize {
        Some(0x4e)
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            opcode <= 0x4eu8
            && len as int <= u32::MAX as int
            && (len == 0 ==> opcode == 0x00u8)
            && !(len == 1 && (first_byte == 0x81u8 || (1u8 <= first_byte && first_byte <= 16u8)))
            && ((1 <= len && len <= 75) ==> opcode as usize == len)
            && ((76 <= len && len <= 255) ==> opcode == 0x4cu8)
            && ((256 <= len && len <= 65_535) ==> opcode == 0x4du8)
            && ((65_536 <= len && len as int <= u32::MAX as int) ==> opcode == 0x4eu8)
        )
))]
pub fn is_minimal_push_parts(opcode: u8, len: usize, first_byte: u8) -> bool {
    if opcode > 0x4e {
        return false;
    }
    match minimal_push_opcode(len, first_byte) {
        Some(min_op) => opcode == min_op,
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> len <= 520usize
))]
pub fn is_eval_push_size_ok(len: usize) -> bool {
    len <= 520
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> opcode <= 0x60u8
))]
pub fn is_push_only_opcode(opcode: u8) -> bool {
    opcode <= 0x60
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            opcode == 80u8
            || opcode == 98u8
            || (126u8 <= opcode && opcode <= 129u8)
            || (131u8 <= opcode && opcode <= 134u8)
            || (137u8 <= opcode && opcode <= 138u8)
            || (141u8 <= opcode && opcode <= 142u8)
            || (149u8 <= opcode && opcode <= 153u8)
            || (187u8 <= opcode && opcode <= 254u8)
        )
))]
pub fn is_op_success(opcode: u8) -> bool {
    opcode == 80
        || opcode == 98
        || (126..=129).contains(&opcode)
        || (131..=134).contains(&opcode)
        || (137..=138).contains(&opcode)
        || (141..=142).contains(&opcode)
        || (149..=153).contains(&opcode)
        || (187..=254).contains(&opcode)
}

/// Consumes one instruction at `offset` without enforcing `MAX_SCRIPT_ELEMENT_SIZE`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        get_op_view(result) == spec_get_op(script@, offset as int),
        match result {
            Ok(Some(op)) =>
                offset < op.next
                && op.next <= script@.len()
                && op.opcode == script@[offset as int],
            Ok(None) => offset == script@.len(),
            Err(_) => true,
        },
))]
pub fn get_op<'a>(script: &'a [u8], offset: usize) -> Result<Option<Op<'a>>, PushError> {
    if offset > script.len() {
        return Err(PushError::OffsetOutOfBounds);
    }
    if offset == script.len() {
        return Ok(None);
    }
    let after_op = offset + 1;
    let opcode = script[offset];
    if !is_data_push_opcode(opcode) {
        return Ok(Some(Op {
            opcode,
            data: None,
            next: after_op,
        }));
    }
    let len_width = pushdata_len_width(opcode);
    let rem_after_op = script.len() - after_op;
    let width = len_width as usize;
    if rem_after_op < width {
        return Err(PushError::TruncatedLength);
    }
    let payload_len_u32: u32 = if opcode < 0x4c {
        opcode as u32
    } else if opcode == 0x4c {
        script[after_op] as u32
    } else if opcode == 0x4d {
        (script[after_op] as u32) + 256u32 * (script[after_op + 1] as u32)
    } else {
        (script[after_op] as u32)
            + 256u32 * (script[after_op + 1] as u32)
            + 65_536u32 * (script[after_op + 2] as u32)
            + 16_777_216u32 * (script[after_op + 3] as u32)
    };
    if (payload_len_u32 as u64) > (usize::MAX as u64) {
        return Err(PushError::TruncatedPayload);
    }
    let payload_len = payload_len_u32 as usize;
    let Some((start, end)) = payload_bounds(script.len(), offset, len_width, payload_len) else {
        return Err(PushError::TruncatedPayload);
    };
    Ok(Some(Op {
        opcode,
        data: Some(&script[start..end]),
        next: end,
    }))
}

/// Checks Core's `CheckMinimalPush` for `opcode <= OP_PUSHDATA4`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            opcode <= 0x4eu8
            && data@.len() <= u32::MAX as int
            && (data@.len() == 0 ==> opcode == 0x00u8)
            && !(data@.len() == 1
                && (data@[0] == 0x81u8 || (1u8 <= data@[0] && data@[0] <= 16u8)))
            && ((1 <= data@.len() && data@.len() <= 75) ==> opcode as int == data@.len())
            && ((76 <= data@.len() && data@.len() <= 255) ==> opcode == 0x4cu8)
            && ((256 <= data@.len() && data@.len() <= 65_535) ==> opcode == 0x4du8)
            && ((65_536 <= data@.len() && data@.len() <= u32::MAX as int) ==> opcode == 0x4eu8)
        )
))]
pub fn is_minimal_push(opcode: u8, data: &[u8]) -> bool {
    let first = if data.is_empty() { 0 } else { data[0] };
    is_minimal_push_parts(opcode, data.len(), first)
}

/// Scans `script` with `get_op` and rejects decode errors or opcodes above `OP_16`.
/// `OP_RESERVED` (`0x50`) passes here and fails later during evaluation.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_is_push_only(script@),
))]
pub fn is_push_only(script: &[u8]) -> bool {
    let mut offset = 0usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            offset <= script@.len(),
            spec_is_push_only(script@) <==> spec_is_push_only_from(script@, offset as int),
        decreases script@.len() - offset,
    ))]
    while offset < script.len() {
        match get_op(script, offset) {
            Ok(Some(op)) => {
                if !is_push_only_opcode(op.opcode) {
                    return false;
                }
                offset = op.next;
            }
            Ok(None) => return false,
            Err(_) => return false,
        }
    }
    true
}

/// BIP 342 Tapscript pre-scan: stops at the first `OP_SUCCESSx` opcode before decoding later
/// instructions, while skipping pushdata payloads and allowing pushes above 520 bytes.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_scan_tapscript_op_success(script@),
))]
pub fn scan_tapscript_op_success(script: &[u8]) -> Result<Option<u8>, PushError> {
    let mut offset = 0usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            offset <= script@.len(),
            spec_scan_tapscript_op_success(script@)
                == spec_scan_tapscript_op_success_from(script@, offset as int),
        decreases script@.len() - offset,
    ))]
    while offset < script.len() {
        match get_op(script, offset) {
            Ok(Some(op)) => {
                if is_op_success(op.opcode) {
                    return Ok(Some(op.opcode));
                }
                offset = op.next;
            }
            Ok(None) => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_op_pushes_large_and_truncation() {
        assert_eq!(get_op(&[], 0), Ok(None));
        assert_eq!(get_op(&[0x51], 2), Err(PushError::OffsetOutOfBounds));
        assert_eq!(
            get_op(&[OP_0], 0),
            Ok(Some(Op {
                opcode: OP_0,
                data: Some(&[]),
                next: 1
            }))
        );
        assert_eq!(
            get_op(&[0x01, 0xaa], 0),
            Ok(Some(Op {
                opcode: 1,
                data: Some(&[0xaa]),
                next: 2
            }))
        );
        assert_eq!(
            get_op(&[OP_1], 0),
            Ok(Some(Op {
                opcode: OP_1,
                data: None,
                next: 1
            }))
        );
        assert_eq!(get_op(&[0x01], 0), Err(PushError::TruncatedPayload));
        assert_eq!(get_op(&[0x02, 0xaa], 0), Err(PushError::TruncatedPayload));
        assert_eq!(get_op(&[OP_PUSHDATA1], 0), Err(PushError::TruncatedLength));
        assert_eq!(
            get_op(&[OP_PUSHDATA1, 2, 0xaa], 0),
            Err(PushError::TruncatedPayload)
        );
        assert_eq!(
            get_op(&[OP_PUSHDATA2, 1], 0),
            Err(PushError::TruncatedLength)
        );
        assert_eq!(
            get_op(&[OP_PUSHDATA2, 1, 0], 0),
            Err(PushError::TruncatedPayload)
        );
        assert_eq!(
            get_op(&[OP_PUSHDATA4, 1, 0, 0], 0),
            Err(PushError::TruncatedLength)
        );
        assert_eq!(
            get_op(&[OP_PUSHDATA4, 0xff, 0xff, 0xff, 0xff], 0),
            Err(PushError::TruncatedPayload)
        );

        let mut large = [0x22u8; 605];
        large[0] = OP_PUSHDATA4;
        large[1..5].copy_from_slice(&600u32.to_le_bytes());
        let op = get_op(&large, 0).expect("parse allows >520").expect("op");
        assert_eq!((op.opcode, op.next), (OP_PUSHDATA4, 605));
        assert_eq!(op.data.map(|d| d.len()), Some(600));
        assert!(is_eval_push_size_ok(MAX_SCRIPT_ELEMENT_SIZE));
        assert!(!is_eval_push_size_ok(600));
    }

    #[test]
    fn get_op_exact_le_lengths_and_cursor_chaining() {
        assert_eq!(
            get_op(&[OP_PUSHDATA1, 0], 0),
            Ok(Some(Op {
                opcode: OP_PUSHDATA1,
                data: Some(&[]),
                next: 2,
            }))
        );

        // OP_PUSHDATA2 little-endian 0x0102 = 258 bytes (not big-endian 513).
        let mut pd2 = [0x33u8; 3 + 258];
        pd2[0] = OP_PUSHDATA2;
        pd2[1] = 0x02;
        pd2[2] = 0x01;
        pd2[3] = 0xaa;
        pd2[260] = 0xbb;
        let op2 = get_op(&pd2, 0).expect("pd2 ok").expect("pd2 some");
        assert_eq!((op2.opcode, op2.next), (OP_PUSHDATA2, 261));
        assert_eq!(op2.data, Some(&pd2[3..261]));
        assert_eq!(get_op(&pd2[..260], 0), Err(PushError::TruncatedPayload));
        assert_eq!(get_op(&pd2[..2], 0), Err(PushError::TruncatedLength));

        // OP_PUSHDATA4 little-endian 0x00000103 = 259 bytes and high-byte lengths.
        let mut pd4 = [0x44u8; 5 + 259];
        pd4[0] = OP_PUSHDATA4;
        pd4[1..5].copy_from_slice(&[0x03, 0x01, 0x00, 0x00]);
        pd4[5] = 0x11;
        pd4[263] = 0x22;
        let op4 = get_op(&pd4, 0).expect("pd4 ok").expect("pd4 some");
        assert_eq!((op4.opcode, op4.next), (OP_PUSHDATA4, 264));
        assert_eq!(op4.data, Some(&pd4[5..264]));
        assert_eq!(get_op(&pd4[..263], 0), Err(PushError::TruncatedPayload));
        assert_eq!(
            get_op(&[OP_PUSHDATA4, 0x00, 0x00, 0x01, 0x00, 0xaa], 0),
            Err(PushError::TruncatedPayload)
        );
        assert_eq!(
            get_op(&[OP_PUSHDATA4, 0x00, 0x00, 0x00, 0x01, 0xaa], 0),
            Err(PushError::TruncatedPayload)
        );

        // Chaining offsets across instructions up to EOF and past EOF.
        let chain = [OP_1, 0x02, 0xde, 0xad, OP_16];
        assert_eq!(
            get_op(&chain, 0),
            Ok(Some(Op {
                opcode: OP_1,
                data: None,
                next: 1,
            }))
        );
        assert_eq!(
            get_op(&chain, 1),
            Ok(Some(Op {
                opcode: 2,
                data: Some(&[0xde, 0xad]),
                next: 4,
            }))
        );
        assert_eq!(
            get_op(&chain, 4),
            Ok(Some(Op {
                opcode: OP_16,
                data: None,
                next: 5,
            }))
        );
        assert_eq!(get_op(&chain, 5), Ok(None));
        assert_eq!(get_op(&chain, 6), Err(PushError::OffsetOutOfBounds));
    }

    #[test]
    fn minimal_push_and_nonminimal_classification() {
        assert!(is_minimal_push(OP_0, &[]));
        assert!(!is_minimal_push(OP_PUSHDATA1, &[]));
        assert!(!is_minimal_push(OP_PUSHDATA2, &[]));
        assert!(!is_minimal_push(OP_PUSHDATA4, &[]));
        for b in 1u8..=16 {
            assert_eq!(minimal_push_opcode(1, b), Some(0x50 + b));
            assert!(!is_minimal_push(1, &[b]));
        }
        assert_eq!(minimal_push_opcode(1, 0x81), Some(OP_1NEGATE));
        assert!(!is_minimal_push(1, &[0x81]));
        assert!(is_minimal_push(1, &[0x00]));
        assert!(is_minimal_push(1, &[0x80]));
        assert!(is_minimal_push(1, &[0x11]));
        assert!(!is_minimal_push(OP_PUSHDATA1, &[0x00]));
        assert!(!is_minimal_push(OP_1NEGATE, &[0x81]));
        assert!(is_minimal_push_parts(75, 75, 0));
        assert!(!is_minimal_push_parts(OP_PUSHDATA1, 75, 0));
        assert!(is_minimal_push_parts(OP_PUSHDATA1, 76, 0));
        assert!(is_minimal_push_parts(OP_PUSHDATA1, 255, 0));
        assert!(!is_minimal_push_parts(OP_PUSHDATA2, 255, 0));
        assert!(is_minimal_push_parts(OP_PUSHDATA2, 256, 0));
        assert!(is_minimal_push_parts(OP_PUSHDATA2, 65_535, 0));
        assert!(!is_minimal_push_parts(OP_PUSHDATA4, 65_535, 0));
        assert!(is_minimal_push_parts(OP_PUSHDATA4, 65_536, 0));
        assert!(!is_minimal_push_parts(OP_PUSHDATA2, 65_536, 0));
    }

    #[test]
    fn push_only_and_tapscript_op_success_scan() {
        assert!(is_push_only(&[]));
        assert!(is_push_only(&[
            OP_0,
            0x01,
            0x61,
            OP_1NEGATE,
            OP_RESERVED,
            OP_1,
            OP_16
        ]));
        assert!(!is_push_only(&[0x61]));
        assert!(!is_push_only(&[OP_PUSHDATA1, 2, 0x00]));

        let count = (0u8..=255).filter(|&op| is_op_success(op)).count();
        assert_eq!(count, 87);
        assert!(is_op_success(80) && is_op_success(98) && is_op_success(187) && is_op_success(254));
        assert!(!is_op_success(130) && !is_op_success(186) && !is_op_success(255));

        // OP_SUCCESSx before malformed push succeeds early; malformed push before OP_SUCCESSx fails.
        assert_eq!(
            scan_tapscript_op_success(&[OP_RESERVED, 0x02, 0xaa]),
            Ok(Some(OP_RESERVED))
        );
        assert_eq!(
            scan_tapscript_op_success(&[0xbb, OP_PUSHDATA1]),
            Ok(Some(0xbb))
        );
        assert_eq!(
            scan_tapscript_op_success(&[0x02, OP_RESERVED]),
            Err(PushError::TruncatedPayload)
        );
        assert_eq!(
            scan_tapscript_op_success(&[OP_PUSHDATA1]),
            Err(PushError::TruncatedLength)
        );

        // OP_SUCCESSx bytes inside pushdata payload are data, not opcodes.
        assert_eq!(scan_tapscript_op_success(&[0x01, OP_RESERVED]), Ok(None));
        assert_eq!(
            scan_tapscript_op_success(&[OP_PUSHDATA1, 2, 0xbb, 0xfe]),
            Ok(None)
        );
        assert_eq!(scan_tapscript_op_success(&[0xff]), Ok(None));
        assert_eq!(
            scan_tapscript_op_success(&[0xff, OP_RESERVED]),
            Ok(Some(OP_RESERVED))
        );

        // Oversized (>520) push filled with 0x50 is skipped cleanly; trailing 0x50 is detected.
        let mut oversized = [OP_RESERVED; 524];
        oversized[0] = OP_PUSHDATA2;
        oversized[1..3].copy_from_slice(&521u16.to_le_bytes());
        assert_eq!(scan_tapscript_op_success(&oversized), Ok(None));
        let mut oversized_then_success = [OP_RESERVED; 525];
        oversized_then_success[0] = OP_PUSHDATA2;
        oversized_then_success[1..3].copy_from_slice(&521u16.to_le_bytes());
        assert_eq!(
            scan_tapscript_op_success(&oversized_then_success),
            Ok(Some(OP_RESERVED))
        );
    }

    #[test]
    fn push_only_and_tapscript_regression_edges() {
        // Push-only accepts >520 pushes and non-push bytes hidden inside pushdata payloads.
        let mut big_push = [0xffu8; 524];
        big_push[0] = OP_PUSHDATA2;
        big_push[1..3].copy_from_slice(&521u16.to_le_bytes());
        assert!(is_push_only(&big_push));
        assert!(!is_push_only(&[OP_PUSHDATA2, 0x01]));
        assert!(!is_push_only(&[OP_PUSHDATA4, 0x01, 0x00, 0x00]));
        assert!(!is_push_only(&[OP_1, 0x61]));

        // First reached OP_SUCCESSx wins and ignores any malformed tail.
        assert_eq!(
            scan_tapscript_op_success(&[OP_1, 98, OP_RESERVED]),
            Ok(Some(98))
        );
        assert_eq!(
            scan_tapscript_op_success(&[OP_1, 98, OP_PUSHDATA4, 0x01]),
            Ok(Some(98))
        );

        // Malformed prefix before OP_SUCCESSx bytes returns exact parse error.
        assert_eq!(
            scan_tapscript_op_success(&[OP_PUSHDATA2, OP_RESERVED]),
            Err(PushError::TruncatedLength)
        );
        assert_eq!(
            scan_tapscript_op_success(&[OP_PUSHDATA4, OP_RESERVED, 0xbb, 0xfe]),
            Err(PushError::TruncatedLength)
        );
        assert_eq!(
            scan_tapscript_op_success(&[OP_1, OP_PUSHDATA1, 2, OP_RESERVED]),
            Err(PushError::TruncatedPayload)
        );

        // OP_SUCCESSx byte used as OP_PUSHDATA1 length (0x50 = 80) and payload cannot trigger.
        let mut hidden_len_and_body = [0xbbu8; 82];
        hidden_len_and_body[0] = OP_PUSHDATA1;
        hidden_len_and_body[1] = OP_RESERVED;
        assert_eq!(scan_tapscript_op_success(&hidden_len_and_body), Ok(None));

        let mut hidden_then_real = [0xbbu8; 83];
        hidden_then_real[0] = OP_PUSHDATA1;
        hidden_then_real[1] = OP_RESERVED;
        hidden_then_real[82] = 98;
        assert_eq!(scan_tapscript_op_success(&hidden_then_real), Ok(Some(98)));
    }
}
