//! Relate strict BIP66 syntax to the actual lax DER parser offsets.
//! Integer shape is independent of the primitive verifier's scalar checks.

#[cfg(verus_keep_ghost)]
use crate::der::{
    spec_compact_byte, spec_parse_int, spec_parse_lax_offsets, spec_seq_body_start,
    spec_skip_zeros,
};
#[cfg(verus_keep_ghost)]
use crate::ecdsa_args::{spec_der_body, spec_prepare_offsets, spec_sig_der_error};
#[cfg(verus_keep_ghost)]
use crate::encoding::is_valid_signature_encoding_spec;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

proof fn lemma_strict_int_skip_zeros(input: Seq<u8>, start: int, end: int)
    requires
        0 <= start < end <= input.len(),
        input[start] < 0x80u8,
        !(end - start > 1 && input[start] == 0x00u8 && input[start + 1] < 0x80u8),
    ensures
        ({
            let nz = spec_skip_zeros(input, start, end);
            &&& nz == (if input[start] == 0x00u8 { start + 1 } else { start })
            &&& start <= nz <= end
            &&& 0 <= nz - start <= 1
            &&& (forall|k: int| start <= k < nz ==> #[trigger] input[k] == 0x00u8)
            &&& (nz < end ==> input[nz] != 0x00u8)
            &&& (nz == end <==> (end - start == 1 && input[start] == 0x00u8))
            &&& ((nz == start + 1 && nz < end)
                <==> (end - start > 1 && input[start] == 0x00u8 && input[start + 1] >= 0x80u8))
            &&& (nz == start <==> (0x00u8 < input[start] && input[start] < 0x80u8))
        }),
{
    if input[start] == 0x00u8 {
        assert(spec_skip_zeros(input, start, end) == spec_skip_zeros(input, start + 1, end));
        if end - start == 1 {
            assert(start + 1 == end);
            assert(spec_skip_zeros(input, start + 1, end) == start + 1);
        } else {
            assert(end - start > 1);
            assert(input[start + 1] >= 0x80u8);
            assert(input[start + 1] != 0x00u8);
            assert(spec_skip_zeros(input, start + 1, end) == start + 1);
        }
    } else {
        assert(spec_skip_zeros(input, start, end) == start);
    }
}

/// Strict BIP66 syntax transfers to the 1-byte sighash-stripped DER body and
/// satisfies the short-form SEQUENCE header accepted by `spec_seq_body_start`.
pub proof fn lemma_strict_der_syntax(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            &&& 9 <= sig.len() <= 73
            &&& 8 <= der.len() <= 72
            &&& der.len() == sig.len() - 1
            &&& (forall|i: int| 0 <= i < der.len() ==> #[trigger] der[i] == sig[i])
            &&& der[0] == 0x30u8
            &&& 6 <= der[1] as int <= 70
            &&& der[1] < 0x80u8
            &&& der[1] as int == der.len() - 2
            &&& spec_seq_body_start(der) == Some(2int)
            &&& der[2] == 0x02u8
            &&& 1 <= lr <= 65
            &&& der[3] < 0x80u8
            &&& der[4] < 0x80u8
            &&& !(lr > 1 && der[4] == 0x00u8 && der[5] < 0x80u8)
            &&& der[4 + lr] == 0x02u8
            &&& 1 <= ls <= 65
            &&& der[5 + lr] < 0x80u8
            &&& der[6 + lr] < 0x80u8
            &&& !(ls > 1 && der[6 + lr] == 0x00u8 && der[7 + lr] < 0x80u8)
            &&& 6 + lr + ls == der.len()
        }),
{
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;
    assert(der == sig.subrange(0, sig.len() - 1));
    assert(der.len() == sig.len() - 1);
    assert forall|i: int| 0 <= i < der.len() implies #[trigger] der[i] == sig[i] by {
        assert(der[i] == sig.subrange(0, sig.len() - 1)[i]);
    };
    assert(der[0] == sig[0]);
    assert(der[1] == sig[1]);
    assert(der[2] == sig[2]);
    assert(der[3] == sig[3]);
    assert(der[4] == sig[4]);
    if lr > 1 {
        assert(der[5] == sig[5]);
    }
    assert(der[4 + lr] == sig[lr + 4]);
    assert(der[5 + lr] == sig[5 + lr]);
    assert(der[6 + lr] == sig[lr + 6]);
    if ls > 1 {
        assert(der[7 + lr] == sig[lr + 7]);
    }
    assert(spec_seq_body_start(der) == Some(2int));
}

/// Both strict DER INTEGER elements (`r` and `s`) parse cleanly via `spec_parse_int`
/// at exact contiguous offsets ending at `der.len()`.
pub proof fn lemma_strict_der_both_integers(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            &&& spec_seq_body_start(der) == Some(2int)
            &&& spec_parse_int(der, 2) == Some((4int, 4 + lr))
            &&& spec_parse_int(der, 4 + lr) == Some((6 + lr, 6 + lr + ls))
            &&& 4 < 4 + lr
            &&& 6 + lr < 6 + lr + ls
            &&& 6 + lr + ls == der.len()
        }),
{
    lemma_strict_der_syntax(sig);
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;

    assert(der.len() - 2 >= 2);
    assert(der[2] == 0x02u8);
    assert(der[3] < 0x80u8);
    assert((der[3] as int) == lr);
    assert(lr <= der.len() - 4);
    assert(spec_parse_int(der, 2) == Some((4int, 4 + lr)));

    let s_pos = 4 + lr;
    assert(0 <= s_pos <= der.len());
    assert(der.len() - s_pos == ls + 2);
    assert(der[s_pos] == 0x02u8);
    assert(der[s_pos + 1] == sig[5 + lr]);
    assert(der[s_pos + 1] < 0x80u8);
    assert((der[s_pos + 1] as int) == ls);
    assert(ls <= der.len() - (s_pos + 2));
    assert(spec_parse_int(der, s_pos) == Some((6 + lr, 6 + lr + ls)));
}

/// Core composition: any BIP66 strict DER signature strips to a DER body that
/// parses as `Some(...)` under `spec_parse_lax_offsets`.
pub proof fn lemma_strict_der_parses_lax(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& spec_parse_lax_offsets(der) == Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls))
            &&& spec_parse_lax_offsets(der) is Some
            &&& 4 <= r_nz <= 4 + lr
            &&& 6 + lr <= s_nz <= 6 + lr + ls
            &&& 6 + lr + ls == der.len()
            &&& (forall|k: int| 4 <= k < r_nz ==> #[trigger] der[k] == 0x00u8)
            &&& (r_nz < 4 + lr ==> der[r_nz] != 0x00u8)
            &&& (forall|k: int| 6 + lr <= k < s_nz ==> #[trigger] der[k] == 0x00u8)
            &&& (s_nz < 6 + lr + ls ==> der[s_nz] != 0x00u8)
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_both_integers(sig);
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;
    lemma_strict_int_skip_zeros(der, 4, 4 + lr);
    lemma_strict_int_skip_zeros(der, 6 + lr, 6 + lr + ls);
}

/// All accepted BIP66 lengths (`9..=73`, stripped DER `8..=72`, integer lengths
/// `1..=65`, including minimum `9` and maximum `73` / asymmetric `65 + 1` bounds)
/// parse under `spec_parse_lax_offsets`.
pub proof fn lemma_strict_der_accepted_lengths(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& 9 <= sig.len() <= 73
            &&& 8 <= der.len() <= 72
            &&& der.len() == sig.len() - 1
            &&& 1 <= lr <= 65
            &&& 1 <= ls <= 65
            &&& lr + ls + 6 == der.len()
            &&& (sig.len() == 9 ==> (lr == 1 && ls == 1 && der.len() == 8))
            &&& (sig.len() == 73 ==> (lr + ls == 66 && der.len() == 72))
            &&& (lr == 65 ==> (ls == 1 && sig.len() == 73))
            &&& (ls == 65 ==> (lr == 1 && sig.len() == 73))
            &&& spec_parse_lax_offsets(der) == Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls))
            &&& spec_parse_lax_offsets(der) is Some
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_parses_lax(sig);
}

/// Minimal leading-zero padding: `spec_skip_zeros` advances by at most 1 byte on
/// each strict DER integer (`0` when first byte is `0x01..=0x7f`, `1` when `0x00`).
pub proof fn lemma_strict_der_minimal_pads(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& spec_parse_lax_offsets(der) == Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls))
            &&& r_nz == (if der[4] == 0x00u8 { 5int } else { 4int })
            &&& s_nz == (if der[6 + lr] == 0x00u8 { 7 + lr } else { 6 + lr })
            &&& 0 <= r_nz - 4 <= 1
            &&& 0 <= s_nz - (6 + lr) <= 1
            &&& (r_nz == 4 <==> (0x00u8 < der[4] && der[4] < 0x80u8))
            &&& (s_nz == 6 + lr <==> (0x00u8 < der[6 + lr] && der[6 + lr] < 0x80u8))
            &&& (r_nz == 5 <==> der[4] == 0x00u8)
            &&& (s_nz == 7 + lr <==> der[6 + lr] == 0x00u8)
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_parses_lax(sig);
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;
    lemma_strict_int_skip_zeros(der, 4, 4 + lr);
    lemma_strict_int_skip_zeros(der, 6 + lr, 6 + lr + ls);
}

/// Canonical zero integers (`02 01 00`) strip to empty halves (`end - nz == 0`),
/// are the only strict encodings that strip to empty, parse as `Some(...)`, and
/// yield zero bytes in their corresponding 32-byte compact half.
pub proof fn lemma_strict_der_zero_values(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& spec_parse_lax_offsets(der) == Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls))
            &&& ((4 + lr) - r_nz == 0 <==> (lr == 1 && der[4] == 0x00u8))
            &&& ((6 + lr + ls) - s_nz == 0 <==> (ls == 1 && der[6 + lr] == 0x00u8))
            &&& ((lr == 1 && der[4] == 0x00u8) ==> (
                forall|idx: int| 0 <= idx < 32
                    ==> #[trigger] spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8
            ))
            &&& ((ls == 1 && der[6 + lr] == 0x00u8) ==> (
                forall|idx: int| 32 <= idx < 64
                    ==> #[trigger] spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8
            ))
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_parses_lax(sig);
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;
    let r_nz = spec_skip_zeros(der, 4, 4 + lr);
    let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
    lemma_strict_int_skip_zeros(der, 4, 4 + lr);
    lemma_strict_int_skip_zeros(der, 6 + lr, 6 + lr + ls);

    if lr == 1 && der[4] == 0x00u8 {
        assert((4 + lr) - r_nz == 0);
        assert forall|idx: int| 0 <= idx < 32
            implies #[trigger] spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8
        by {
            let r_len = (4 + lr) - r_nz;
            let s_len = (6 + lr + ls) - s_nz;
            assert(r_len == 0);
            if r_len > 32 || s_len > 32 {
                assert(spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8);
            } else {
                assert(32 - r_len == 32);
                assert(idx < 32 - r_len);
                assert(spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8);
            }
        };
    }

    if ls == 1 && der[6 + lr] == 0x00u8 {
        assert((6 + lr + ls) - s_nz == 0);
        assert forall|idx: int| 32 <= idx < 64
            implies #[trigger] spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8
        by {
            let r_len = (4 + lr) - r_nz;
            let s_len = (6 + lr + ls) - s_nz;
            assert(s_len == 0);
            if r_len > 32 || s_len > 32 {
                assert(spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8);
            } else {
                assert(64 - s_len == 64);
                assert(idx < 64 - s_len);
                assert(spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8);
            }
        };
    }
}

/// Leading sign padding (`0x00` followed by a byte `>= 0x80` in a multi-byte
/// integer): `spec_skip_zeros` strips that single sign pad so the stripped length
/// is `len - 1 >= 1` (in particular, a 33-byte sign-padded scalar strips to 32).
pub proof fn lemma_strict_der_leading_sign_padding(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& spec_parse_lax_offsets(der) == Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls))
            &&& ((lr > 1 && der[4] == 0x00u8)
                ==> (r_nz == 5 && der[5] >= 0x80u8 && (4 + lr) - r_nz == lr - 1))
            &&& ((r_nz == 5 && r_nz < 4 + lr)
                <==> (lr > 1 && der[4] == 0x00u8 && der[5] >= 0x80u8))
            &&& ((lr == 33 && der[4] == 0x00u8) ==> (4 + lr) - r_nz == 32)
            &&& ((ls > 1 && der[6 + lr] == 0x00u8)
                ==> (s_nz == 7 + lr && der[7 + lr] >= 0x80u8 && (6 + lr + ls) - s_nz == ls - 1))
            &&& ((s_nz == 7 + lr && s_nz < 6 + lr + ls)
                <==> (ls > 1 && der[6 + lr] == 0x00u8 && der[7 + lr] >= 0x80u8))
            &&& ((ls == 33 && der[6 + lr] == 0x00u8) ==> (6 + lr + ls) - s_nz == 32)
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_parses_lax(sig);
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;
    lemma_strict_int_skip_zeros(der, 4, 4 + lr);
    lemma_strict_int_skip_zeros(der, 6 + lr, 6 + lr + ls);
}

/// Oversized stripped scalars (`> 32` bytes, up to `65` bytes) still parse as
/// `Some(...)` under `spec_parse_lax_offsets` and compact to all-zero bytes under
/// `spec_compact_byte`.
pub proof fn lemma_strict_der_oversized_scalar_parses(sig: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            let r_len = (4 + lr) - r_nz;
            let s_len = (6 + lr + ls) - s_nz;
            &&& spec_parse_lax_offsets(der) == Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls))
            &&& spec_parse_lax_offsets(der) is Some
            &&& r_len <= 65
            &&& s_len <= 65
            &&& (r_len > 32 <==> (lr >= 34 || (lr == 33 && der[4] != 0x00u8)))
            &&& (s_len > 32 <==> (ls >= 34 || (ls == 33 && der[6 + lr] != 0x00u8)))
            &&& ((r_len > 32 || s_len > 32) ==> (
                forall|idx: int| 0 <= idx < 64
                    ==> #[trigger] spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8
            ))
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_minimal_pads(sig);
    let der = spec_der_body(sig);
    let lr = sig[3] as int;
    let ls = sig[5 + lr] as int;
    let r_nz = spec_skip_zeros(der, 4, 4 + lr);
    let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
    let r_len = (4 + lr) - r_nz;
    let s_len = (6 + lr + ls) - s_nz;

    if r_len > 32 || s_len > 32 {
        assert forall|idx: int| 0 <= idx < 64
            implies #[trigger] spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8
        by {
            assert(spec_compact_byte(der, r_nz, 4 + lr, s_nz, 6 + lr + ls, idx) == 0u8);
        };
    }
}

/// Consensus ECDSA argument preparation (`spec_prepare_offsets`) succeeds with
/// `Ok(Some(...))` for any strict DER signature and nonempty pubkey regardless
/// of `dersig`.
pub proof fn lemma_strict_der_prepare_offsets(sig: Seq<u8>, key: Seq<u8>, dersig: bool)
    requires
        is_valid_signature_encoding_spec(sig),
        key.len() > 0,
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& !spec_sig_der_error(sig, dersig)
            &&& spec_prepare_offsets(sig, key, dersig)
                == Ok(Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls)))
        }),
{
    lemma_strict_der_parses_lax(sig);
    assert(!spec_sig_der_error(sig, dersig));
    assert(sig.len() >= 9);
}

/// Strict DER + trailing sighash byte `0x01`, nonempty pubkey, and active `dersig`
/// (`true`) makes `spec_prepare_offsets` return `Ok(Some(...))`.
pub proof fn lemma_strict_der_sighash_all_prepare_offsets(sig: Seq<u8>, key: Seq<u8>)
    requires
        is_valid_signature_encoding_spec(sig),
        sig[sig.len() - 1] == 0x01u8,
        key.len() > 0,
    ensures
        ({
            let der = spec_der_body(sig);
            let lr = sig[3] as int;
            let ls = sig[5 + lr] as int;
            let r_nz = spec_skip_zeros(der, 4, 4 + lr);
            let s_nz = spec_skip_zeros(der, 6 + lr, 6 + lr + ls);
            &&& !spec_sig_der_error(sig, true)
            &&& der.push(0x01u8) == sig
            &&& (sig[sig.len() - 1] as u32) == 1u32
            &&& spec_prepare_offsets(sig, key, true)
                == Ok(Some((4int, r_nz, 4 + lr, 6 + lr, s_nz, 6 + lr + ls)))
        }),
{
    lemma_strict_der_syntax(sig);
    lemma_strict_der_prepare_offsets(sig, key, true);
    let der = spec_der_body(sig);
    assert(der.push(0x01u8) =~= sig);
}

}
