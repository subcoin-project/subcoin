//! BIP143 selection for supplied digests. Cache identity and coin provenance belong to the caller.

use super::sighash_plan::{
    InputMode, OutputMode, SigVersion, SighashPlan, SighashPlanError, plan_sighash,
};
#[cfg(verus_keep_ghost)]
use super::sighash_plan::{spec_acp, spec_base, spec_plan_sighash};
use crate::v0_bytes::{self, Fields};
#[cfg(verus_keep_ghost)]
use crate::{
    v0_bytes::{fields_from_p2wpkh, preimage_len_spec, preimage_seq},
    witness_binding,
};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct V0Plan {
    plan: SighashPlan,
    input_index: usize,
    input_count: usize,
    output_count: usize,
    hash_type: u32,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct TxHashes<'a> {
    pub prevouts: Option<&'a [u8; 32]>,
    pub sequence: Option<&'a [u8; 32]>,
    pub outputs: Option<&'a [u8; 32]>,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct InputFields<'a> {
    pub version: u32,
    pub txid: &'a [u8; 32],
    pub vout: u32,
    pub sequence: u32,
    pub lock_time: u32,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum BindError {
    MissingPrevouts,
    MissingSequence,
    MissingOutputs,
    MissingSingleOutput,
    UnexpectedSingleOutput,
    BufferLenMismatch,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn zero_hash_spec() -> [u8; 32] {
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}
pub closed spec fn plan_spec(p: V0Plan) -> SighashPlan { p.plan }
pub closed spec fn input_index_spec(p: V0Plan) -> usize { p.input_index }
pub closed spec fn input_count_spec(p: V0Plan) -> usize { p.input_count }
pub closed spec fn output_count_spec(p: V0Plan) -> usize { p.output_count }
pub closed spec fn hash_type_spec(p: V0Plan) -> u32 { p.hash_type }

pub open spec fn v0_plan_valid(p: V0Plan) -> bool {
    spec_plan_sighash(
        SigVersion::WitnessV0, input_index_spec(p), input_count_spec(p), output_count_spec(p), hash_type_spec(p),
    ) == Ok::<SighashPlan, SighashPlanError>(plan_spec(p))
}

pub open spec fn select_input_hash_spec(
    mode: InputMode, hash: Option<&[u8; 32]>, missing: BindError,
) -> Result<[u8; 32], BindError> {
    match mode {
        InputMode::All => match hash { Some(h) => Ok(*h), None => Err(missing) },
        InputMode::CurrentOnly => Ok(zero_hash_spec()),
    }
}

pub open spec fn select_output_hash_spec(
    mode: OutputMode, all_outputs: Option<&[u8; 32]>, single_output: Option<&[u8; 32]>,
) -> Result<[u8; 32], BindError> {
    match mode {
        OutputMode::All => match single_output {
            Some(_) => Err(BindError::UnexpectedSingleOutput),
            None => match all_outputs { Some(h) => Ok(*h), None => Err(BindError::MissingOutputs) },
        },
        OutputMode::Single(_) => match single_output { Some(h) => Ok(*h), None => Err(BindError::MissingSingleOutput) },
        OutputMode::None => match single_output {
            Some(_) => Err(BindError::UnexpectedSingleOutput),
            None => Ok(zero_hash_spec()),
        },
    }
}

pub open spec fn select_fields_spec(
    p: V0Plan, hashes: TxHashes<'_>, single_output: Option<&[u8; 32]>, input: InputFields<'_>, amount: u64,
) -> Result<Fields, BindError> {
    match select_input_hash_spec(plan_spec(p).prevouts, hashes.prevouts, BindError::MissingPrevouts) {
        Err(e) => Err(e),
        Ok(prevouts) => match select_input_hash_spec(plan_spec(p).sequence, hashes.sequence, BindError::MissingSequence) {
            Err(e) => Err(e),
            Ok(sequence_hash) => match select_output_hash_spec(plan_spec(p).outputs, hashes.outputs, single_output) {
                Err(e) => Err(e),
                Ok(outputs) => Ok(Fields {
                    version: input.version, prevouts, sequence_hash, txid: *input.txid, vout: input.vout,
                    amount, sequence: input.sequence, outputs, lock_time: input.lock_time, hash_type: hash_type_spec(p),
                }),
            },
        },
    }
}

pub open spec fn bind_preimage_spec(
    p: V0Plan, hashes: TxHashes<'_>, single_output: Option<&[u8; 32]>,
    input: InputFields<'_>, amount: u64, code: Seq<u8>, out_len: int,
) -> Result<Seq<u8>, BindError> {
    match select_fields_spec(p, hashes, single_output, input, amount) {
        Err(e) => Err(e),
        Ok(f) => if out_len == preimage_len_spec(code.len() as int) {
            Ok(preimage_seq(f, code))
        } else { Err(BindError::BufferLenMismatch) },
    }
}

pub open spec fn p2wpkh_all_inputs_match(
    p: V0Plan, hashes: TxHashes<'_>, input: InputFields<'_>, wb: witness_binding::P2wpkhSighashAllPreimage,
) -> bool {
    v0_plan_valid(p) && hash_type_spec(p) == 1u32
        && match hashes.prevouts { Some(h) => *h == wb.hash_prevouts, None => false }
        && match hashes.sequence { Some(h) => *h == wb.hash_sequence, None => false }
        && match hashes.outputs { Some(h) => *h == wb.hash_outputs, None => false }
        && input.version == wb.version && *input.txid == wb.outpoint.txid
        && input.vout == wb.outpoint.vout && input.sequence == wb.sequence && input.lock_time == wb.locktime
}

pub proof fn lemma_plan_enforcement_and_lazy_equivalence(
    p: V0Plan, hp: &[u8; 32], hs: &[u8; 32], ho: &[u8; 32], any_hashes: TxHashes<'_>,
    single_output: Option<&[u8; 32]>, input: InputFields<'_>, amount: u64, code: Seq<u8>, out_len: int,
)
    requires v0_plan_valid(p),
    ensures ({
        let cached = TxHashes { prevouts: Some(hp), sequence: Some(hs), outputs: Some(ho) };
        let lazy = TxHashes {
            prevouts: match plan_spec(p).prevouts { InputMode::All => Some(hp), InputMode::CurrentOnly => None },
            sequence: match plan_spec(p).sequence { InputMode::All => Some(hs), InputMode::CurrentOnly => None },
            outputs: match plan_spec(p).outputs { OutputMode::All => Some(ho), OutputMode::None | OutputMode::Single(_) => None },
        };
        let is_single = spec_base(hash_type_spec(p)) == 0x03u32 && input_index_spec(p) < output_count_spec(p);
        let is_zero_out = spec_base(hash_type_spec(p)) == 0x02u32
            || (spec_base(hash_type_spec(p)) == 0x03u32 && input_index_spec(p) >= output_count_spec(p));
        &&& bind_preimage_spec(p, cached, single_output, input, amount, code, out_len)
            == bind_preimage_spec(p, lazy, single_output, input, amount, code, out_len)
        &&& (select_fields_spec(p, cached, single_output, input, amount) is Ok <==> (single_output is Some <==> is_single))
        &&& (is_single && single_output is None ==>
            select_fields_spec(p, cached, None, input, amount) == Err::<Fields, BindError>(BindError::MissingSingleOutput))
        &&& (!is_single && single_output is Some ==>
            select_fields_spec(p, cached, single_output, input, amount) == Err::<Fields, BindError>(BindError::UnexpectedSingleOutput))
        &&& (select_fields_spec(p, any_hashes, single_output, input, amount) is Ok ==> (
            (plan_spec(p).prevouts == InputMode::All ==> any_hashes.prevouts is Some)
            && (plan_spec(p).sequence == InputMode::All ==> any_hashes.sequence is Some)
            && (plan_spec(p).outputs == OutputMode::All ==> any_hashes.outputs is Some)
            && (single_output is Some <==> is_single)))
        &&& match select_fields_spec(p, cached, single_output, input, amount) {
            Err(_) => true,
            Ok(f) => f.hash_type == hash_type_spec(p)
                && f.prevouts == (if spec_acp(hash_type_spec(p)) { zero_hash_spec() } else { *hp })
                && f.sequence_hash == (if !spec_acp(hash_type_spec(p)) && !is_single && !is_zero_out { *hs } else { zero_hash_spec() })
                && f.outputs == (if is_single { match single_output { Some(s) => *s, None => zero_hash_spec() } }
                    else if is_zero_out { zero_hash_spec() } else { *ho }),
        }
    }),
{}

pub proof fn lemma_amount_changes_bound_preimage(
    p: V0Plan, hashes: TxHashes<'_>, single_output: Option<&[u8; 32]>, input: InputFields<'_>,
    a1: u64, a2: u64, code: Seq<u8>, out_len: int, out1: Seq<u8>, out2: Seq<u8>,
)
    requires
        v0_plan_valid(p), a1 != a2, code.len() <= u64::MAX as int,
        bind_preimage_spec(p, hashes, single_output, input, a1, code, out_len) == Ok::<Seq<u8>, BindError>(out1),
        bind_preimage_spec(p, hashes, single_output, input, a2, code, out_len) == Ok::<Seq<u8>, BindError>(out2),
    ensures out1 != out2,
{
    match (select_fields_spec(p, hashes, single_output, input, a1), select_fields_spec(p, hashes, single_output, input, a2)) {
        (Ok(f1), Ok(f2)) => v0_bytes::lemma_amount_changes_preimage(f1, f2, code),
        _ => {},
    }
}

pub proof fn lemma_p2wpkh_all_matches_witness_binding(
    p: V0Plan, hashes: TxHashes<'_>, input: InputFields<'_>, wb: witness_binding::P2wpkhSighashAllPreimage,
)
    requires p2wpkh_all_inputs_match(p, hashes, input, wb),
    ensures
        bind_preimage_spec(p, hashes, None, input, wb.amount, witness_binding::p2pkh_script_code_seq(wb.script_code), 182)
            == Ok::<Seq<u8>, BindError>(witness_binding::preimage_seq(wb)),
{
    assert((1u32 & 0x1fu32) == 1u32 && (1u32 & 0x80u32) == 0u32) by (bit_vector);
    match wb.hashtype { witness_binding::SighashAll::All => {} }
    assert(select_fields_spec(p, hashes, None, input, wb.amount) == Ok::<Fields, BindError>(fields_from_p2wpkh(wb)));
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(wb);
}

proof fn lemma_u32_sub(buf: Seq<u8>, off: int, v: u32)
    requires 0 <= off, off + 4 <= buf.len(), buf.subrange(off, off + 4) == witness_binding::u32_le_seq(v),
    ensures witness_binding::u32_le_at(buf, off, v),
{
    let u = witness_binding::u32_le_seq(v);
    assert(buf.subrange(off, off + 4)[0] == u[0] && buf.subrange(off, off + 4)[1] == u[1]
        && buf.subrange(off, off + 4)[2] == u[2] && buf.subrange(off, off + 4)[3] == u[3]);
}
proof fn lemma_b20_sub(buf: Seq<u8>, off: int, src: [u8; 20])
    requires 0 <= off, off + 20 <= buf.len(), buf.subrange(off, off + 20) == src@,
    ensures witness_binding::bytes20_at(buf, off, src),
{ assert forall|i: int| 0 <= i < 20 implies buf[off + i] == #[trigger] src@[i] by { assert(buf.subrange(off, off + 20)[i] == src@[i]); }; }
proof fn lemma_b32_sub(buf: Seq<u8>, off: int, src: [u8; 32])
    requires 0 <= off, off + 32 <= buf.len(), buf.subrange(off, off + 32) == src@,
    ensures witness_binding::bytes32_at(buf, off, src),
{ assert forall|i: int| 0 <= i < 32 implies buf[off + i] == #[trigger] src@[i] by { assert(buf.subrange(off, off + 32)[i] == src@[i]); }; }

proof fn lemma_seq_to_bytes_match(wb: witness_binding::P2wpkhSighashAllPreimage, out: [u8; 182])
    requires out@ == witness_binding::preimage_seq(wb),
    ensures witness_binding::preimage_bytes_match(wb, out),
{
    let lo = (wb.amount % 4_294_967_296) as u32;
    let hi = (wb.amount / 4_294_967_296) as u32;
    let ht = witness_binding::sighash_all_u32_spec(wb.hashtype);
    let w = witness_binding::p2pkh_script_code_wire_seq(wb.script_code);
    assert(out@.subrange(0, 4) =~= witness_binding::u32_le_seq(wb.version));
    assert(out@.subrange(4, 36) =~= wb.hash_prevouts@);
    assert(out@.subrange(36, 68) =~= wb.hash_sequence@);
    assert(out@.subrange(68, 100) =~= wb.outpoint.txid@);
    assert(out@.subrange(100, 104) =~= witness_binding::u32_le_seq(wb.outpoint.vout));
    assert(out@.subrange(104, 130) =~= w);
    assert(out@.subrange(108, 128) =~= wb.script_code.pubkey_hash@);
    assert(out@.subrange(130, 138) =~= witness_binding::u64_le_seq(wb.amount));
    assert(out@.subrange(130, 134) =~= witness_binding::u32_le_seq(lo));
    assert(out@.subrange(134, 138) =~= witness_binding::u32_le_seq(hi));
    assert(out@.subrange(138, 142) =~= witness_binding::u32_le_seq(wb.sequence));
    assert(out@.subrange(142, 174) =~= wb.hash_outputs@);
    assert(out@.subrange(174, 178) =~= witness_binding::u32_le_seq(wb.locktime));
    assert(out@.subrange(178, 182) =~= witness_binding::u32_le_seq(ht));
    assert(out@.subrange(104, 130)[0] == w[0] && out@.subrange(104, 130)[1] == w[1]
        && out@.subrange(104, 130)[2] == w[2] && out@.subrange(104, 130)[3] == w[3]
        && out@.subrange(104, 130)[24] == w[24] && out@.subrange(104, 130)[25] == w[25]);
    lemma_u32_sub(out@, 0, wb.version); lemma_b32_sub(out@, 4, wb.hash_prevouts);
    lemma_b32_sub(out@, 36, wb.hash_sequence); lemma_b32_sub(out@, 68, wb.outpoint.txid);
    lemma_u32_sub(out@, 100, wb.outpoint.vout); lemma_b20_sub(out@, 108, wb.script_code.pubkey_hash);
    lemma_u32_sub(out@, 130, lo); lemma_u32_sub(out@, 134, hi);
    lemma_u32_sub(out@, 138, wb.sequence); lemma_b32_sub(out@, 142, wb.hash_outputs);
    lemma_u32_sub(out@, 174, wb.locktime); lemma_u32_sub(out@, 178, ht);
}

pub proof fn lemma_p2wpkh_all_amount_theorem(
    p: V0Plan, hashes: TxHashes<'_>, input: InputFields<'_>,
    wb: witness_binding::P2wpkhSighashAllPreimage, new_amount: u64, out1: [u8; 182], out2: [u8; 182],
)
    requires
        p2wpkh_all_inputs_match(p, hashes, input, wb), wb.amount != new_amount,
        bind_preimage_spec(p, hashes, None, input, wb.amount, witness_binding::p2pkh_script_code_seq(wb.script_code), 182)
            == Ok::<Seq<u8>, BindError>(out1@),
        bind_preimage_spec(p, hashes, None, input, new_amount, witness_binding::p2pkh_script_code_seq(wb.script_code), 182)
            == Ok::<Seq<u8>, BindError>(out2@),
    ensures
        out1@ == witness_binding::preimage_seq(wb),
        witness_binding::preimage_bytes_match(wb, out1),
        out1 != out2,
        exists|idx: int| 130 <= idx < 138 && #[trigger] out1@[idx] != #[trigger] out2@[idx],
        forall|i: int| (0 <= i < 130 || 138 <= i < 182) ==> #[trigger] out1@[i] == #[trigger] out2@[i],
{
    let wb2 = witness_binding::with_amount_spec(wb, new_amount);
    lemma_p2wpkh_all_matches_witness_binding(p, hashes, input, wb);
    lemma_p2wpkh_all_matches_witness_binding(p, hashes, input, wb2);
    lemma_seq_to_bytes_match(wb, out1);
    lemma_seq_to_bytes_match(wb2, out2);
    witness_binding::lemma_amount_change_changes_preimage(wb, new_amount, out1, out2);
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == zero_hash_spec()))]
fn zero_hash() -> [u8; 32] {
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ]
}

#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    ensures match res {
        Ok(p) => v0_plan_valid(p) && input_index_spec(p) == input_index && input_count_spec(p) == input_count
            && output_count_spec(p) == output_count && hash_type_spec(p) == hash_type,
        Err(e) => spec_plan_sighash(SigVersion::WitnessV0, input_index, input_count, output_count, hash_type)
            == Err::<SighashPlan, SighashPlanError>(e),
    },
))]
pub fn plan(
    input_index: usize,
    input_count: usize,
    output_count: usize,
    hash_type: u32,
) -> Result<V0Plan, SighashPlanError> {
    match plan_sighash(
        SigVersion::WitnessV0,
        input_index,
        input_count,
        output_count,
        hash_type,
    ) {
        Ok(plan) => Ok(V0Plan {
            plan,
            input_index,
            input_count,
            output_count,
            hash_type,
        }),
        Err(e) => Err(e),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == plan_spec(p)))]
pub fn checked_plan(p: V0Plan) -> SighashPlan {
    p.plan
}

/// Selects BIP 143 digests from `plan` and writes the preimage into `out`. Errors leave `out` untouched.
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    requires v0_plan_valid(plan),
    ensures match res {
        Ok(()) => select_fields_spec(plan, hashes, single_output, input, amount) is Ok
            && (*old(out))@.len() == preimage_len_spec(script_code@.len() as int)
            && bind_preimage_spec(plan, hashes, single_output, input, amount, script_code@, (*old(out))@.len() as int)
                == Ok::<Seq<u8>, BindError>((*final(out))@),
        Err(e) => (*final(out))@ == (*old(out))@
            && bind_preimage_spec(plan, hashes, single_output, input, amount, script_code@, (*old(out))@.len() as int)
                == Err::<Seq<u8>, BindError>(e),
    },
))]
pub fn write_preimage(
    out: &mut [u8],
    plan: V0Plan,
    hashes: TxHashes<'_>,
    single_output: Option<&[u8; 32]>,
    input: InputFields<'_>,
    amount: u64,
    script_code: &[u8],
) -> Result<(), BindError> {
    let prevouts = match plan.plan.prevouts {
        InputMode::All => match hashes.prevouts {
            Some(h) => *h,
            None => return Err(BindError::MissingPrevouts),
        },
        InputMode::CurrentOnly => zero_hash(),
    };
    let sequence_hash = match plan.plan.sequence {
        InputMode::All => match hashes.sequence {
            Some(h) => *h,
            None => return Err(BindError::MissingSequence),
        },
        InputMode::CurrentOnly => zero_hash(),
    };
    let outputs = match plan.plan.outputs {
        OutputMode::All => match single_output {
            Some(_) => return Err(BindError::UnexpectedSingleOutput),
            None => match hashes.outputs {
                Some(h) => *h,
                None => return Err(BindError::MissingOutputs),
            },
        },
        OutputMode::Single(_) => match single_output {
            Some(h) => *h,
            None => return Err(BindError::MissingSingleOutput),
        },
        OutputMode::None => match single_output {
            Some(_) => return Err(BindError::UnexpectedSingleOutput),
            None => zero_hash(),
        },
    };
    let fields = Fields {
        version: input.version,
        prevouts,
        sequence_hash,
        txid: *input.txid,
        vout: input.vout,
        amount,
        sequence: input.sequence,
        outputs,
        lock_time: input.lock_time,
        hash_type: plan.hash_type,
    };
    if v0_bytes::write(out, fields, script_code) {
        Ok(())
    } else {
        Err(BindError::BufferLenMismatch)
    }
}

#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use super::*;
    #[test]
    fn exhaustive_modes_cached_lazy_and_strict_enforcement() {
        let (hp, hs, ho, h1, txid) = ([0x11; 32], [0x22; 32], [0x33; 32], [0x44; 32], [0x55; 32]);
        let input = InputFields {
            version: 2,
            txid: &txid,
            vout: 7,
            sequence: 0x0102_0304,
            lock_time: 9,
        };
        let cached = TxHashes {
            prevouts: Some(&hp),
            sequence: Some(&hs),
            outputs: Some(&ho),
        };
        for ht in (0u32..=255).chain([0x8000_0001u32, 0x8000_00e5, 0x1234_0003]) {
            for outs in [1usize, 2] {
                let p = plan(1, 3, outs, ht).unwrap();
                let cp = checked_plan(p);
                let single = matches!(cp.outputs, OutputMode::Single(_)).then_some(&h1);
                let lazy = TxHashes {
                    prevouts: (cp.prevouts == InputMode::All).then_some(&hp),
                    sequence: (cp.sequence == InputMode::All).then_some(&hs),
                    outputs: (cp.outputs == OutputMode::All).then_some(&ho),
                };
                let (mut a, mut b) = ([0u8; 158], [0u8; 158]);
                assert_eq!(
                    write_preimage(&mut a, p, cached, single, input, 50_000, &[0x51]),
                    Ok(())
                );
                assert_eq!(
                    write_preimage(&mut b, p, lazy, single, input, 50_000, &[0x51]),
                    Ok(())
                );
                assert_eq!(a, b);
                assert_eq!(&a[154..158], &ht.to_le_bytes());
                assert_eq!(
                    &a[118..150],
                    match cp.outputs {
                        OutputMode::All => &ho,
                        OutputMode::Single(_) => &h1,
                        OutputMode::None => &[0u8; 32],
                    }
                );
            }
        }
        assert_eq!(
            plan(2, 2, 5, 1),
            Err(SighashPlanError::InputIndexOutOfBounds)
        );
        let p_all = plan(1, 2, 2, 1).unwrap();
        let p_single = plan(1, 2, 2, 3).unwrap();
        let p_oor = plan(1, 2, 1, 3).unwrap();
        let mut buf = [0xaa; 158];
        for (p, h, s, err) in [
            (
                p_all,
                TxHashes {
                    prevouts: None,
                    sequence: Some(&hs),
                    outputs: Some(&ho),
                },
                None,
                BindError::MissingPrevouts,
            ),
            (
                p_all,
                TxHashes {
                    prevouts: Some(&hp),
                    sequence: None,
                    outputs: Some(&ho),
                },
                None,
                BindError::MissingSequence,
            ),
            (
                p_all,
                TxHashes {
                    prevouts: Some(&hp),
                    sequence: Some(&hs),
                    outputs: None,
                },
                None,
                BindError::MissingOutputs,
            ),
            (p_single, cached, None, BindError::MissingSingleOutput),
            (p_all, cached, Some(&h1), BindError::UnexpectedSingleOutput),
            (p_oor, cached, Some(&h1), BindError::UnexpectedSingleOutput),
        ] {
            assert_eq!(
                write_preimage(&mut buf, p, h, s, input, 1, &[0x51]),
                Err(err)
            );
            assert_eq!(buf, [0xaa; 158]);
        }
        let mut short = [0xbb; 157];
        assert_eq!(
            write_preimage(&mut short, p_all, cached, None, input, 1, &[0x51]),
            Err(BindError::BufferLenMismatch)
        );
        assert_eq!(short, [0xbb; 157]);
    }

    #[test]
    fn p2wpkh_amount_and_wide_script_code() {
        let (hp, hs, ho, txid) = ([0x11; 32], [0x22; 32], [0x44; 32], [0x33; 32]);
        let input = InputFields {
            version: 0x0102_0304,
            txid: &txid,
            vout: 0x0506_0708,
            sequence: 0xfeff_ffff,
            lock_time: 0x090a_0b0c,
        };
        let hashes = TxHashes {
            prevouts: Some(&hp),
            sequence: Some(&hs),
            outputs: Some(&ho),
        };
        let p = plan(0, 1, 1, 1).unwrap();
        let mut sc = [0x77u8; 25];
        sc[0] = 0x76;
        sc[1] = 0xa9;
        sc[2] = 0x14;
        sc[23] = 0x88;
        sc[24] = 0xac;
        let (mut out1, mut out2) = ([0u8; 182], [0u8; 182]);
        assert_eq!(
            write_preimage(&mut out1, p, hashes, None, input, 600_000_000, &sc),
            Ok(())
        );
        assert_eq!(
            write_preimage(&mut out2, p, hashes, None, input, 600_000_001, &sc),
            Ok(())
        );
        assert_eq!(&out1[130..138], &600_000_000u64.to_le_bytes());
        assert_eq!(&out2[130..138], &600_000_001u64.to_le_bytes());
        assert_eq!(&out1[..130], &out2[..130]);
        assert_eq!(&out1[138..], &out2[138..]);
        let mut wide = [0x51u8; 253];
        wide[0] = 0xab;
        let mut wide_out = [0u8; 412];
        assert_eq!(
            write_preimage(&mut wide_out, p, hashes, None, input, 42, &wide),
            Ok(())
        );
        assert_eq!(
            (&wide_out[104..107], wide_out[107]),
            (&[0xfd, 0xfd, 0x00][..], 0xab)
        );
    }
}
