//! Consensus ECDSA argument preparation for Base and WitnessV0 scripts, matching
//! Bitcoin Core v31.0 `EvalChecksigPreTapscript` / `CheckECDSASignature`.
//! Caller rejects Tapscript first; policy (`LOW_S`, `STRICTENC`), sighash, and
//! ECDSA verification remain outside this module.

use crate::der::parse_lax;
#[cfg(verus_keep_ghost)]
use crate::der::{spec_compact_byte, spec_parse_lax_offsets};
#[cfg(verus_keep_ghost)]
use crate::encoding::is_valid_signature_encoding_spec;
use crate::encoding::{EncodingError, check_signature_encoding_consensus};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Prepared ECDSA inputs borrowing the caller's key slice with compact `r || s`.
#[cfg_attr(not(verus_keep_ghost), derive(Clone, Copy, Debug, PartialEq, Eq))]
pub struct Args<'a> {
    pub rs: [u8; 64],
    pub key: &'a [u8],
    pub hash_type: u32,
}

#[cfg(verus_keep_ghost)]
verus! {

/// Whether consensus BIP66 DER validation rejects `sig` under `dersig`.
pub open spec fn spec_sig_der_error(sig: Seq<u8>, dersig: bool) -> bool {
    sig.len() > 0 && dersig && !is_valid_signature_encoding_spec(sig)
}

/// DER prefix obtained by stripping the trailing 1-byte sighash suffix.
pub open spec fn spec_der_body(sig: Seq<u8>) -> Seq<u8>
    recommends sig.len() > 0,
{
    sig.subrange(0, sig.len() - 1)
}

/// Exact consensus preparation outcome before expanding compact `r || s` bytes.
pub open spec fn spec_prepare_offsets(
    sig: Seq<u8>,
    key: Seq<u8>,
    dersig: bool,
) -> Result<Option<(int, int, int, int, int, int)>, EncodingError> {
    if spec_sig_der_error(sig, dersig) {
        Err(EncodingError::SigDer)
    } else if sig.len() == 0 || key.len() == 0 {
        Ok(None)
    } else {
        Ok(spec_parse_lax_offsets(spec_der_body(sig)))
    }
}

}

/// Validates consensus DER encoding and parses a non-Tapscript ECDSA signature/key pair.
/// Returns `Err(SigDer)` on non-empty BIP66 failure when `dersig` is set, `Ok(None)` on
/// empty `sig`/`key` or lax DER failure, and `Ok(Some(Args))` otherwise.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match (result, spec_prepare_offsets(sig@, key@, dersig)) {
            (Err(err), Err(spec_err)) => {
                &&& err == EncodingError::SigDer
                &&& err == spec_err
                &&& sig@.len() > 0 && dersig && !is_valid_signature_encoding_spec(sig@)
            }
            (Ok(None), Ok(None)) => {
                &&& !spec_sig_der_error(sig@, dersig)
                &&& (sig@.len() == 0 || key@.len() == 0
                    || match spec_parse_lax_offsets(spec_der_body(sig@)) {
                        None => true,
                        Some(_) => false,
                    })
            }
            (Ok(Some(args)), Ok(Some((r_start, r_nz, r_end, s_start, s_nz, s_end)))) => {
                let der = spec_der_body(sig@);
                &&& !spec_sig_der_error(sig@, dersig)
                &&& sig@.len() >= 7 && key@.len() > 0
                &&& der.len() == sig@.len() - 1
                &&& 4 <= r_start <= r_nz <= r_end
                &&& r_end + 2 <= s_start <= s_nz <= s_end <= der.len()
                &&& (forall|i: int| 0 <= i < der.len() ==> #[trigger] der[i] == sig@[i])
                &&& args.key@ == key@
                &&& args.hash_type == (sig@[sig@.len() - 1] as u32)
                &&& args.hash_type as int == sig@[sig@.len() - 1] as int
                &&& args.hash_type <= 0xffu32
                &&& (forall|j: int| 0 <= j < 64
                    ==> #[trigger] args.rs@[j]
                        == spec_compact_byte(der, r_nz, r_end, s_nz, s_end, j))
                &&& ((r_end - r_nz > 32 || s_end - s_nz > 32)
                    ==> (forall|j: int| 0 <= j < 64 ==> #[trigger] args.rs@[j] == 0u8))
                &&& ((r_end - r_nz <= 32 && s_end - s_nz <= 32) ==> (
                    (forall|j: int| 0 <= j < 32 - (r_end - r_nz) ==> #[trigger] args.rs@[j] == 0u8)
                    && (forall|j: int| 32 - (r_end - r_nz) <= j < 32
                        ==> #[trigger] args.rs@[j] == sig@[r_nz + (j - (32 - (r_end - r_nz)))])
                    && (forall|j: int| 32 <= j < 64 - (s_end - s_nz) ==> #[trigger] args.rs@[j] == 0u8)
                    && (forall|j: int| 64 - (s_end - s_nz) <= j < 64
                        ==> #[trigger] args.rs@[j] == sig@[s_nz + (j - (64 - (s_end - s_nz)))])
                ))
            }
            _ => false,
        },
))]
pub fn prepare<'a>(
    sig: &[u8],
    key: &'a [u8],
    dersig: bool,
) -> Result<Option<Args<'a>>, EncodingError> {
    match check_signature_encoding_consensus(sig, dersig) {
        Ok(()) => {}
        Err(EncodingError::SigDer) => return Err(EncodingError::SigDer),
    }
    if sig.is_empty() || key.is_empty() {
        return Ok(None);
    }
    let der_len = sig.len() - 1;
    let (der, _) = sig.split_at(der_len);
    let rs = match parse_lax(der) {
        Some(rs) => rs,
        None => return Ok(None),
    };
    Ok(Some(Args {
        rs,
        key,
        hash_type: sig[der_len] as u32,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compact(r: &[u8], s: &[u8]) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[32 - r.len()..32].copy_from_slice(r);
        out[64 - s.len()..64].copy_from_slice(s);
        out
    }

    #[test]
    fn empty_and_failure_order() {
        let key = [0x02u8; 33];
        let valid = [0x30u8, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02, 0x01];
        let non_canon = [0x30u8, 0x07, 0x02, 0x02, 0x00, 0x01, 0x02, 0x01, 0x02, 0x01];

        for dersig in [false, true] {
            assert_eq!(prepare(&[], &key, dersig), Ok(None));
            assert_eq!(prepare(&[], &[], dersig), Ok(None));
            assert_eq!(prepare(&valid, &[], dersig), Ok(None));
        }
        for bad in [&non_canon[..], &[0x01], &[0x31, 0x01]] {
            assert_eq!(prepare(bad, &[], true), Err(EncodingError::SigDer));
            assert_eq!(prepare(bad, &key, true), Err(EncodingError::SigDer));
        }
        assert_eq!(prepare(&non_canon, &[], false), Ok(None));
        assert_eq!(prepare(&[0x01], &key, false), Ok(None));
        assert_eq!(prepare(&[0x31, 0x01], &key, false), Ok(None));

        let args = prepare(&non_canon, &key, false).unwrap().unwrap();
        assert_eq!(args.rs, compact(&[0x01], &[0x02]));
        assert_eq!(args.hash_type, 1);
        assert!(core::ptr::eq(args.key, &key[..]));
    }

    #[test]
    fn high_s_arbitrary_hash_type_and_lax_boundaries() {
        let key = [0x03u8; 33];
        let mut high_s = [0u8; 73];
        high_s[..5].copy_from_slice(&[0x30, 70, 0x02, 33, 0x00]);
        high_s[5..37].fill(0x80);
        high_s[37..40].copy_from_slice(&[0x02, 33, 0x00]);
        high_s[40..72].fill(0xff);
        let expected_high_s = compact(&[0x80; 32], &[0xff; 32]);
        for ht in [0x00u8, 0x01, 0x80, 0x81, 0xfe, 0xff] {
            high_s[72] = ht;
            for dersig in [false, true] {
                let args = prepare(&high_s, &key, dersig).unwrap().unwrap();
                assert_eq!(args.rs, expected_high_s);
                assert_eq!(args.hash_type, u32::from(ht));
                assert!(core::ptr::eq(args.key, &key[..]));
            }
        }

        let mut asym = [0x11u8; 73];
        asym[..4].copy_from_slice(&[0x30, 70, 0x02, 65]);
        asym[69..73].copy_from_slice(&[0x02, 1, 0x7f, 0x83]);
        let asym_ok = Args {
            rs: [0u8; 64],
            key: &key,
            hash_type: 0x83,
        };
        assert_eq!(prepare(&asym, &key, true), Ok(Some(asym_ok)));

        let lax_junk = [0x30u8, 0x00, 0x02, 0x01, 0x80, 0x02, 0x01, 0x7f, 0xde, 0xff];
        assert_eq!(prepare(&lax_junk, &key, true), Err(EncodingError::SigDer));
        let junk_ok = Args {
            rs: compact(&[0x80], &[0x7f]),
            key: &key,
            hash_type: 0xff,
        };
        assert_eq!(prepare(&lax_junk, &key, false), Ok(Some(junk_ok)));
    }
}
