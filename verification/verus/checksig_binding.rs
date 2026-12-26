//! Witness v0 P2WPKH with strict DER and SIGHASH_ALL.
//! Assumes the supplied input fields and primitive replies match the caller.

#[cfg(verus_keep_ghost)]
use crate::{
    der::{spec_compact_byte, spec_parse_lax_offsets},
    ecdsa_args::{Args, spec_der_body, spec_prepare_offsets, spec_sig_der_error},
    encoding::{EncodingError, is_valid_signature_encoding_spec},
    v0_bytes::{self, Fields, fields_from_p2wpkh},
    witness_binding::{
        self, ChecksigCallError, DigestAndVerifyCall, EcdsaVerifyCall, P2wpkhSighashAllPreimage,
        PrimitiveContracts, ScriptErr, ScriptVerifyFlags, SighashAll, WitnessV0ChecksigCall,
        check_pubkey_encoding_witness_v0_spec, der_bytes_spec, der_slice_valid,
        eval_witness_v0_p2wpkh_spec, p2pkh_script_code_bytes_match, p2pkh_script_code_seq,
        p2pkh_script_code_wire_seq, preimage_bytes_match, preimage_fields_eq, sighash_all_u32_spec,
        u32_le_seq, u64_le_seq, with_amount_spec,
    },
};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

pub type LaxOffsets = (int, int, int, int, int, int);

/// Explicit external primitive assumptions: no collision resistance or trusted success bit.
pub struct CryptoAssumptions {
    pub sha256d: spec_fn(Seq<u8>) -> [u8; 32],
    pub verify_ecdsa_rs: spec_fn([u8; 32], Seq<u8>, Seq<u8>) -> bool,
}

/// Live `WitnessV0` ECDSA decision (`checker.rs`): distinguishes calling from succeeding.
pub enum EcdsaCallDecision {
    SigDerError,
    SkippedToFalse,
    Called {
        rs: Seq<u8>,
        key: Seq<u8>,
        hash_type: u32,
        preimage: Seq<u8>,
        digest: [u8; 32],
        succeeded: bool,
    },
}

pub open spec fn consensus_dersig_flags() -> ScriptVerifyFlags {
    ScriptVerifyFlags {
        dersig: true,
        low_s: false,
        strictenc: false,
        witness_pubkeytype: false,
        nullfail: false,
    }
}

pub open spec fn consensus_sig_encoding_spec(
    sig: Seq<u8>,
    flags: ScriptVerifyFlags,
) -> Result<(), ScriptErr> {
    if spec_sig_der_error(sig, flags.dersig) { Err(ScriptErr::SigDer) } else { Ok(()) }
}

pub open spec fn is_strict_der_sighash_all(sig: Seq<u8>) -> bool {
    sig.len() > 0 && is_valid_signature_encoding_spec(sig) && sig[sig.len() - 1] == 0x01u8
}

pub open spec fn compact_rs_seq(der: Seq<u8>, offsets: LaxOffsets) -> Seq<u8> {
    let (_, r_nz, r_end, _, s_nz, s_end) = offsets;
    Seq::new(64nat, |j: int| spec_compact_byte(der, r_nz, r_end, s_nz, s_end, j))
}

pub open spec fn prepare_rs_matches(sig: Seq<u8>, offsets: LaxOffsets, rs: [u8; 64]) -> bool {
    let der = spec_der_body(sig);
    let (_, r_nz, r_end, _, s_nz, s_end) = offsets;
    forall|j: int| 0 <= j < 64
        ==> #[trigger] rs@[j] == spec_compact_byte(der, r_nz, r_end, s_nz, s_end, j)
}

pub open spec fn fields_with_hash_type(f: Fields, hash_type: u32) -> Fields {
    Fields {
        version: f.version, prevouts: f.prevouts, sequence_hash: f.sequence_hash,
        txid: f.txid, vout: f.vout, amount: f.amount, sequence: f.sequence,
        outputs: f.outputs, lock_time: f.lock_time, hash_type,
    }
}

pub open spec fn decision_called(d: EcdsaCallDecision) -> bool {
    match d { EcdsaCallDecision::Called { .. } => true, _ => false }
}

pub open spec fn decision_result(d: EcdsaCallDecision) -> Result<bool, EncodingError> {
    match d {
        EcdsaCallDecision::SigDerError => Err(EncodingError::SigDer),
        EcdsaCallDecision::SkippedToFalse => Ok(false),
        EcdsaCallDecision::Called { succeeded, .. } => Ok(succeeded),
    }
}

/// Composed spec of `ecdsa_args::prepare` + `v0_bytes::write` + assumed `sha256d`/`verify_ecdsa`.
pub open spec fn production_witness_v0_decision(
    sig: Seq<u8>, key: Seq<u8>, dersig: bool,
    fields_base: Fields, code: Seq<u8>, crypto: CryptoAssumptions,
) -> EcdsaCallDecision {
    match spec_prepare_offsets(sig, key, dersig) {
        Err(_) => EcdsaCallDecision::SigDerError,
        Ok(None) => EcdsaCallDecision::SkippedToFalse,
        Ok(Some(offsets)) => {
            let rs = compact_rs_seq(spec_der_body(sig), offsets);
            let hash_type = sig[sig.len() - 1] as u32;
            let preimage = v0_bytes::preimage_seq(fields_with_hash_type(fields_base, hash_type), code);
            let digest = (crypto.sha256d)(preimage);
            let succeeded = (crypto.verify_ecdsa_rs)(digest, rs, key);
            EcdsaCallDecision::Called { rs, key, hash_type, preimage, digest, succeeded }
        }
    }
}

/// Instantiates `witness_binding::PrimitiveContracts` with the live consensus encoding
/// check and compact-`rs` ECDSA verifier assumptions.
pub open spec fn contracts_from_production(crypto: CryptoAssumptions) -> PrimitiveContracts {
    PrimitiveContracts {
        check_sig_encoding: |sig: Seq<u8>, flags: ScriptVerifyFlags|
            consensus_sig_encoding_spec(sig, flags),
        sha256d: crypto.sha256d,
        verify_ecdsa: |sig_der: Seq<u8>, sighash: [u8; 32], pk: Seq<u8>|
            if pk.len() == 0 {
                false
            } else {
                match spec_parse_lax_offsets(sig_der) {
                    None => false,
                    Some(offsets) => (crypto.verify_ecdsa_rs)(
                        sighash, compact_rs_seq(sig_der, offsets), pk,
                    ),
                }
            },
    }
}

/// Binds non-empty strict-DER `SIGHASH_ALL` signature and key through `ecdsa_args::prepare`,
/// `v0_bytes::write`, and `witness_binding` under explicit digest and ECDSA-reply assumptions.
pub proof fn lemma_p2wpkh_strict_all_binds_call_and_preimage(
    call: WitnessV0ChecksigCall<'_>, args: Args<'_>, offsets: LaxOffsets,
    code_bytes: [u8; 25], preimage_bytes: [u8; 182],
    dv: DigestAndVerifyCall<'_>, vc: EcdsaVerifyCall<'_>,
    supplied_digest: [u8; 32], ecdsa_reply: bool, crypto: CryptoAssumptions,
)
    requires
        call.flags == consensus_dersig_flags(),
        is_strict_der_sighash_all(call.sig@),
        call.pubkey@.len() > 0,
        spec_prepare_offsets(call.sig@, call.pubkey@, true)
            == Ok::<Option<LaxOffsets>, EncodingError>(Some(offsets)),
        prepare_rs_matches(call.sig@, offsets, args.rs),
        args.key@ == call.pubkey@,
        args.hash_type == (call.sig@[call.sig@.len() - 1] as u32),
        p2pkh_script_code_bytes_match(call.preimage.script_code, code_bytes),
        preimage_bytes@ == v0_bytes::preimage_seq(fields_from_p2wpkh(call.preimage), code_bytes@),
        der_slice_valid(dv.sig_der),
        dv.sig_der.raw_sig@ == call.sig@,
        preimage_bytes_match(call.preimage, dv.digest_input),
        vc.sig_der == dv.sig_der,
        vc.sighash == supplied_digest,
        vc.pubkey@ == call.pubkey@,
        supplied_digest == (crypto.sha256d)(preimage_bytes@),
        ecdsa_reply == (crypto.verify_ecdsa_rs)(supplied_digest, args.rs@, args.key@),
    ensures
        der_bytes_spec(vc.sig_der) == spec_der_body(call.sig@),
        args.rs@ == compact_rs_seq(der_bytes_spec(vc.sig_der), offsets),
        args.hash_type == 1u32,
        v0_bytes::preimage_len_spec(code_bytes@.len() as int) == 182,
        preimage_bytes@ == witness_binding::preimage_seq(call.preimage),
        preimage_bytes@ == dv.digest_input@,
        preimage_bytes@.subrange(130, 138) == u64_le_seq(call.preimage.amount),
        witness_binding::le_u64_spec(preimage_bytes@, 130) == call.preimage.amount as int,
        preimage_bytes@.subrange(178, 182) == seq![0x01u8, 0x00u8, 0x00u8, 0x00u8],
        ({
            let f = fields_from_p2wpkh(call.preimage);
            let d = production_witness_v0_decision(
                call.sig@, call.pubkey@, true, f, code_bytes@, crypto,
            );
            &&& decision_called(d)
            &&& d == EcdsaCallDecision::Called {
                rs: args.rs@, key: args.key@, hash_type: 1u32,
                preimage: preimage_bytes@, digest: supplied_digest, succeeded: ecdsa_reply,
            }
            &&& decision_result(d) == Ok::<bool, EncodingError>(ecdsa_reply)
        }),
        eval_witness_v0_p2wpkh_spec(call, contracts_from_production(crypto))
            == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Ok(ecdsa_reply)),
{
    let sig = call.sig@;
    let p = call.preimage;
    let f = fields_from_p2wpkh(p);
    let der = spec_der_body(sig);
    let contracts = contracts_from_production(crypto);
    match p.hashtype { SighashAll::All => {} }
    witness_binding::lemma_p2pkh_script_code_eq_spec(p.script_code, code_bytes);
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(p);
    witness_binding::lemma_preimage_eq_spec(p, dv.digest_input);
    witness_binding::lemma_field_placements_exact(p, dv.digest_input);
    assert(der_bytes_spec(vc.sig_der) =~= der);
    assert(args.rs@ =~= compact_rs_seq(der, offsets));
    assert(fields_with_hash_type(f, 1u32) == f);
    assert(spec_parse_lax_offsets(der) == Some(offsets));
    assert((contracts.check_sig_encoding)(sig, call.flags) == Ok::<(), ScriptErr>(()));
    assert((contracts.verify_ecdsa)(der, supplied_digest, call.pubkey@) == ecdsa_reply);
}

/// Ties every production decision (`SigDerError`, `SkippedToFalse`, `Called`) to
/// `witness_binding::eval_witness_v0_p2wpkh_spec`, separating calling from succeeding.
pub proof fn lemma_production_decision_matches_witness_binding(
    call: WitnessV0ChecksigCall<'_>,
    crypto: CryptoAssumptions,
)
    requires
        call.flags == consensus_dersig_flags(),
        spec_sig_der_error(call.sig@, true)
            || call.sig@.len() == 0
            || call.sig@[call.sig@.len() - 1] == 0x01u8,
    ensures
        ({
            let f = fields_from_p2wpkh(call.preimage);
            let code = p2pkh_script_code_seq(call.preimage.script_code);
            let d = production_witness_v0_decision(call.sig@, call.pubkey@, true, f, code, crypto);
            let wb = eval_witness_v0_p2wpkh_spec(call, contracts_from_production(crypto));
            &&& witness_binding::sig_encoding_contract_empty_ok(contracts_from_production(crypto))
            &&& (is_strict_der_sighash_all(call.sig@) && call.pubkey@.len() > 0 ==> decision_called(d))
            &&& match d {
                EcdsaCallDecision::SigDerError => !decision_called(d)
                    && decision_result(d) == Err::<bool, EncodingError>(EncodingError::SigDer)
                    && wb == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Err(ScriptErr::SigDer)),
                EcdsaCallDecision::SkippedToFalse => !decision_called(d)
                    && decision_result(d) == Ok::<bool, EncodingError>(false)
                    && wb == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Ok(false)),
                EcdsaCallDecision::Called { rs, key, hash_type, preimage, digest, succeeded } =>
                    decision_called(d) && is_strict_der_sighash_all(call.sig@)
                    && key == call.pubkey@ && hash_type == 1u32
                    && preimage == witness_binding::preimage_seq(call.preimage)
                    && digest == (crypto.sha256d)(preimage)
                    && succeeded == (crypto.verify_ecdsa_rs)(digest, rs, key)
                    && decision_result(d) == Ok::<bool, EncodingError>(succeeded)
                    && wb == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Ok(succeeded)),
            }
            &&& (wb == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Ok(true))
                ==> (decision_called(d) && decision_result(d) == Ok::<bool, EncodingError>(true)))
        }),
{
    let sig = call.sig@;
    let key = call.pubkey@;
    let p = call.preimage;
    let f = fields_from_p2wpkh(p);
    if is_strict_der_sighash_all(sig) && key.len() > 0 {
        crate::strict_der::lemma_strict_der_sighash_all_prepare_offsets(sig, key);
    }
    let contracts = contracts_from_production(crypto);
    match p.hashtype { SighashAll::All => {} }
    assert forall|fl: ScriptVerifyFlags|
        #[trigger] (contracts.check_sig_encoding)(Seq::empty(), fl) == Ok::<(), ScriptErr>(())
    by { assert(!spec_sig_der_error(Seq::empty(), fl.dersig)); };
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(p);
    assert(check_pubkey_encoding_witness_v0_spec(key, call.flags) == Ok::<(), ScriptErr>(()));
    if spec_sig_der_error(sig, true) {
        assert((contracts.check_sig_encoding)(sig, call.flags)
            == Err::<(), ScriptErr>(ScriptErr::SigDer));
    } else {
        assert((contracts.check_sig_encoding)(sig, call.flags) == Ok::<(), ScriptErr>(()));
        if sig.len() > 0 {
            let der = spec_der_body(sig);
            let digest = (crypto.sha256d)(witness_binding::preimage_seq(p));
            assert(sig.subrange(0, sig.len() - 1) == der);
            if key.len() == 0 {
                assert((contracts.verify_ecdsa)(der, digest, key) == false);
            } else {
                match spec_parse_lax_offsets(der) {
                    None => assert((contracts.verify_ecdsa)(der, digest, key) == false),
                    Some(offsets) => {
                        assert(fields_with_hash_type(f, 1u32) == f);
                        assert((contracts.verify_ecdsa)(der, digest, key)
                            == (crypto.verify_ecdsa_rs)(digest, compact_rs_seq(der, offsets), key));
                    }
                }
            }
        }
    }
    if eval_witness_v0_p2wpkh_spec(call, contracts)
        == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Ok(true))
    {
        witness_binding::lemma_no_trusted_success_bit(call, contracts);
    }
}

/// Non-`0x01` sighash modes are out of `witness_binding`'s fixed-`SIGHASH_ALL` scope while
/// consensus `ecdsa_args::prepare` and `v0_bytes::write` remain unchanged for them.
pub proof fn lemma_non_all_mode_out_of_scope_consensus_unchanged(
    call: WitnessV0ChecksigCall<'_>, offsets: LaxOffsets,
    fields_base: Fields, code: Seq<u8>, crypto: CryptoAssumptions,
)
    requires
        call.flags == consensus_dersig_flags(),
        call.sig@.len() > 0,
        is_valid_signature_encoding_spec(call.sig@),
        call.sig@[call.sig@.len() - 1] != 0x01u8,
        call.pubkey@.len() > 0,
        spec_parse_lax_offsets(spec_der_body(call.sig@)) == Some(offsets),
    ensures
        eval_witness_v0_p2wpkh_spec(call, contracts_from_production(crypto))
            == Err::<Result<bool, ScriptErr>, ChecksigCallError>(ChecksigCallError::NonSighashAll),
        spec_prepare_offsets(call.sig@, call.pubkey@, true)
            == Ok::<Option<LaxOffsets>, EncodingError>(Some(offsets)),
        ({
            let ht = call.sig@[call.sig@.len() - 1] as u32;
            let preimage = v0_bytes::preimage_seq(fields_with_hash_type(fields_base, ht), code);
            let rs = compact_rs_seq(spec_der_body(call.sig@), offsets);
            let d = production_witness_v0_decision(
                call.sig@, call.pubkey@, true, fields_base, code, crypto,
            );
            &&& ht != 1u32 && ht <= 0xffu32 && decision_called(d)
            &&& d == EcdsaCallDecision::Called {
                rs, key: call.pubkey@, hash_type: ht, preimage,
                digest: (crypto.sha256d)(preimage),
                succeeded: (crypto.verify_ecdsa_rs)((crypto.sha256d)(preimage), rs, call.pubkey@),
            }
        }),
{
    let contracts = contracts_from_production(crypto);
    assert((contracts.check_sig_encoding)(call.sig@, call.flags) == Ok::<(), ScriptErr>(()));
    assert(check_pubkey_encoding_witness_v0_spec(call.pubkey@, call.flags)
        == Ok::<(), ScriptErr>(()));
    witness_binding::lemma_non_all_is_out_of_scope(call, contracts);
}

/// Distinct P2WPKH `amount` values produce distinct 182-byte preimages strictly within
/// bytes `130..138` while keeping `(rs, key, hash_type)` fixed; no hash collision claim.
pub proof fn lemma_amount_change_changes_bound_preimage(
    sig: Seq<u8>, key: Seq<u8>, offsets: LaxOffsets,
    p: P2wpkhSighashAllPreimage, new_amount: u64, crypto: CryptoAssumptions,
)
    requires
        is_strict_der_sighash_all(sig),
        key.len() > 0,
        spec_parse_lax_offsets(spec_der_body(sig)) == Some(offsets),
        p.amount != new_amount,
    ensures
        ({
            let p2 = with_amount_spec(p, new_amount);
            let code = p2pkh_script_code_seq(p.script_code);
            let pre1 = v0_bytes::preimage_seq(fields_from_p2wpkh(p), code);
            let pre2 = v0_bytes::preimage_seq(fields_from_p2wpkh(p2), code);
            let rs = compact_rs_seq(spec_der_body(sig), offsets);
            &&& pre1.len() == 182 && pre2.len() == 182 && pre1 != pre2
            &&& exists|idx: int| 130 <= idx < 138 && #[trigger] pre1[idx] != #[trigger] pre2[idx]
            &&& forall|i: int| (0 <= i < 130 || 138 <= i < 182)
                ==> #[trigger] pre1[i] == #[trigger] pre2[i]
            &&& production_witness_v0_decision(sig, key, true, fields_from_p2wpkh(p), code, crypto)
                == EcdsaCallDecision::Called {
                    rs, key, hash_type: 1u32, preimage: pre1, digest: (crypto.sha256d)(pre1),
                    succeeded: (crypto.verify_ecdsa_rs)((crypto.sha256d)(pre1), rs, key),
                }
            &&& production_witness_v0_decision(sig, key, true, fields_from_p2wpkh(p2), code, crypto)
                == EcdsaCallDecision::Called {
                    rs, key, hash_type: 1u32, preimage: pre2, digest: (crypto.sha256d)(pre2),
                    succeeded: (crypto.verify_ecdsa_rs)((crypto.sha256d)(pre2), rs, key),
                }
        }),
{
    let p2 = with_amount_spec(p, new_amount);
    let code = p2pkh_script_code_seq(p.script_code);
    let f1 = fields_from_p2wpkh(p);
    let f2 = fields_from_p2wpkh(p2);
    let pre1 = v0_bytes::preimage_seq(f1, code);
    let pre2 = v0_bytes::preimage_seq(f2, code);
    match p.hashtype { SighashAll::All => {} }
    assert(code.len() == 25);
    assert(fields_with_hash_type(f1, 1u32) == f1 && fields_with_hash_type(f2, 1u32) == f2);
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(p);
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(p2);
    v0_bytes::lemma_amount_changes_preimage(f1, f2, code);
    let prefix = u32_le_seq(p.version) + p.hash_prevouts@ + p.hash_sequence@ + p.outpoint.txid@
        + u32_le_seq(p.outpoint.vout) + p2pkh_script_code_wire_seq(p.script_code);
    let suffix = u32_le_seq(p.sequence) + p.hash_outputs@ + u32_le_seq(p.locktime)
        + u32_le_seq(sighash_all_u32_spec(p.hashtype));
    assert(prefix.len() == 130 && suffix.len() == 44);
    assert(u64_le_seq(p.amount).len() == 8 && u64_le_seq(new_amount).len() == 8);
    assert(pre1 =~= (prefix + u64_le_seq(p.amount)) + suffix);
    assert(pre2 =~= (prefix + u64_le_seq(new_amount)) + suffix);
    if !(exists|idx: int| 130 <= idx < 138 && pre1[idx] != pre2[idx]) {
        assert forall|i: int| 0 <= i < 182 implies pre1[i] == pre2[i] by {
            if 130 <= i < 138 { assert(!(pre1[i] != pre2[i])); }
        };
        assert(pre1 =~= pre2);
        assert(false);
    }
}

/// Equal P2WPKH `SIGHASH_ALL` preimages from `v0_bytes` determine all 10 typed fields uniquely.
pub proof fn lemma_v0_p2wpkh_preimage_injective(
    p1: P2wpkhSighashAllPreimage, p2: P2wpkhSighashAllPreimage,
    out1: [u8; 182], out2: [u8; 182],
)
    requires
        preimage_bytes_match(p1, out1),
        preimage_bytes_match(p2, out2),
        v0_bytes::preimage_seq(fields_from_p2wpkh(p1), p2pkh_script_code_seq(p1.script_code))
            == v0_bytes::preimage_seq(fields_from_p2wpkh(p2), p2pkh_script_code_seq(p2.script_code)),
    ensures
        preimage_fields_eq(p1, p2),
{
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(p1);
    v0_bytes::lemma_p2wpkh_all_matches_witness_binding(p2);
    witness_binding::lemma_preimage_eq_spec(p1, out1);
    witness_binding::lemma_preimage_eq_spec(p2, out2);
    witness_binding::lemma_preimage_encoding_injective(p1, p2, out1, out2);
}

}
