#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const MIN_DER_SIG_LEN: usize = 9;
pub const MAX_DER_SIG_LEN: usize = 73;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodingError {
    SigDer,
}

#[cfg(verus_keep_ghost)]
verus! {

/// Exact BIP66 strict DER byte layout with trailing 1-byte sighash (`interpreter.cpp` L108-L168).
pub open spec fn is_valid_signature_encoding_spec(sig: Seq<u8>) -> bool {
    sig.len() >= 9 && sig.len() <= 73
        && sig[0] == 0x30u8
        && sig[1] as int == sig.len() - 3
        && ({
            let lr: int = sig[3] as int;
            lr >= 1 && 5 + lr < sig.len() && ({
                let ls: int = sig[5 + lr] as int;
                ls >= 1
                    && lr <= 65
                    && ls <= 65
                    && lr + ls + 7 == sig.len()
                    && sig[2] == 0x02u8
                    && sig[4] < 0x80u8
                    && !(lr > 1 && sig[4] == 0x00u8 && sig[5] < 0x80u8)
                    && sig[lr + 4] == 0x02u8
                    && sig[lr + 6] < 0x80u8
                    && !(ls > 1 && sig[lr + 6] == 0x00u8 && sig[lr + 7] < 0x80u8)
            })
        })
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> (
        tag == 0x02u8 && elem_len > 0usize && first < 0x80u8
        && !(elem_len > 1usize && first == 0x00u8 && second < 0x80u8)
    )
))]
pub fn is_valid_der_int_prefix(tag: u8, elem_len: usize, first: u8, second: u8) -> bool {
    tag == 0x02 && elem_len > 0 && first < 0x80 && !(elem_len > 1 && first == 0x00 && second < 0x80)
}

/// Exact BIP66 strict DER byte layout check including trailing 1-byte sighash (`interpreter.cpp` L108-L168).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> is_valid_signature_encoding_spec(sig@)
))]
pub fn is_valid_signature_encoding(sig: &[u8]) -> bool {
    let len = sig.len();
    if !(9..=73).contains(&len) || sig[0] != 0x30 || (sig[1] as usize) != len - 3 {
        return false;
    }
    let len_r = sig[3] as usize;
    if 5 + len_r >= len {
        return false;
    }
    let len_s = sig[5 + len_r] as usize;
    if len_r + len_s + 7 != len {
        return false;
    }
    let r_second = if len_r > 1 { sig[5] } else { 0 };
    if !is_valid_der_int_prefix(sig[2], len_r, sig[4], r_second) {
        return false;
    }
    let s_second = if len_s > 1 { sig[len_r + 7] } else { 0 };
    is_valid_der_int_prefix(sig[len_r + 4], len_s, sig[len_r + 6], s_second)
}

/// Consensus-only BIP66 check: empty slice passes; excludes policy and low-S.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result == Ok(()) <==> (sig@.len() == 0 || !dersig || is_valid_signature_encoding_spec(sig@)),
            result == Err(EncodingError::SigDer) <==> (sig@.len() > 0 && dersig && !is_valid_signature_encoding_spec(sig@)),
))]
pub fn check_signature_encoding_consensus(sig: &[u8], dersig: bool) -> Result<(), EncodingError> {
    if sig.is_empty() || !dersig || is_valid_signature_encoding(sig) {
        Ok(())
    } else {
        Err(EncodingError::SigDer)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures ok == (!active || dummy@.len() == 0),
))]
pub fn valid_multisig_dummy(active: bool, dummy: &[u8]) -> bool {
    !active || dummy.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bip66_der_edge_cases() {
        const SIGHASH_ALL: u8 = 1;
        let valid: &[&[u8]] = &[
            &[0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00, 0x00],
            &[0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00, 0xff],
            &[
                0x30, 0x08, 0x02, 0x02, 0x00, 0x80, 0x02, 0x02, 0x00, 0x80, 0x01,
            ],
            &[
                0x30, 0x08, 0x02, 0x02, 0x01, 0x00, 0x02, 0x02, 0x01, 0x00, 0x01,
            ],
        ];
        for sig in valid {
            assert!(is_valid_signature_encoding(sig));
        }
        let mut max_sym = [0x11u8; MAX_DER_SIG_LEN];
        max_sym[0] = 0x30;
        max_sym[1] = 70;
        max_sym[2] = 0x02;
        max_sym[3] = 33;
        max_sym[4] = 0x00;
        max_sym[5] = 0x80;
        max_sym[37] = 0x02;
        max_sym[38] = 33;
        max_sym[39] = 0x00;
        max_sym[40] = 0x80;
        max_sym[72] = SIGHASH_ALL;
        assert!(is_valid_signature_encoding(&max_sym));

        let mut max_asym = [0x11u8; MAX_DER_SIG_LEN];
        max_asym[0] = 0x30;
        max_asym[1] = 70;
        max_asym[2] = 0x02;
        max_asym[3] = 65;
        max_asym[69] = 0x02;
        max_asym[70] = 1;
        max_asym[71] = 0x7f;
        max_asym[72] = SIGHASH_ALL;
        assert!(is_valid_signature_encoding(&max_asym));

        let mut over = [0x11u8; MAX_DER_SIG_LEN + 1];
        over[0] = 0x30;
        over[1] = 71;
        over[2] = 0x02;
        over[3] = 66;
        over[70] = 0x02;
        over[71] = 1;
        over[72] = 0x7f;
        over[73] = SIGHASH_ALL;
        assert!(!is_valid_signature_encoding(&over));

        let invalid: &[&[u8]] = &[
            &[],
            &[0x30, 0x05, 0x02, 0x01, 0x01, 0x02, 0x00, 0x01],
            &[0x31, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x07, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x05, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x06, 0x02, 0x04, 0x01, 0x01, 0x01, 0x01, 0x01],
            &[0x30, 0x06, 0x02, 0xff, 0x01, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x07, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01, 0x00, 0x01],
            &[0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x02, 0x01, 0x01],
            &[0x30, 0x06, 0x03, 0x01, 0x01, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x06, 0x02, 0x00, 0x02, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x07, 0x02, 0x02, 0x00, 0x7f, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x07, 0x02, 0x02, 0x00, 0x00, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x06, 0x02, 0x01, 0x01, 0x03, 0x01, 0x01, 0x01],
            &[0x30, 0x06, 0x02, 0x02, 0x01, 0x01, 0x02, 0x00, 0x01],
            &[0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x80, 0x01],
            &[0x30, 0x07, 0x02, 0x01, 0x01, 0x02, 0x02, 0x00, 0x7f, 0x01],
            &[0x30, 0x07, 0x02, 0x01, 0x01, 0x02, 0x02, 0x00, 0x00, 0x01],
        ];
        for sig in invalid {
            assert!(!is_valid_signature_encoding(sig));
        }
        assert_eq!(MIN_DER_SIG_LEN, 9);
    }

    #[test]
    fn check_signature_encoding_consensus_iff() {
        assert_eq!(check_signature_encoding_consensus(&[], false), Ok(()));
        assert_eq!(check_signature_encoding_consensus(&[], true), Ok(()));

        let min_valid = [0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00, 0x01];
        assert_eq!(
            check_signature_encoding_consensus(&min_valid, false),
            Ok(())
        );
        assert_eq!(check_signature_encoding_consensus(&min_valid, true), Ok(()));

        let mut s_max_asym = [0x11u8; MAX_DER_SIG_LEN];
        s_max_asym[0] = 0x30;
        s_max_asym[1] = 70;
        s_max_asym[2] = 0x02;
        s_max_asym[3] = 1;
        s_max_asym[4] = 0x7f;
        s_max_asym[5] = 0x02;
        s_max_asym[6] = 65;
        s_max_asym[72] = 0x01;
        assert!(is_valid_signature_encoding(&s_max_asym));
        assert_eq!(
            check_signature_encoding_consensus(&s_max_asym, true),
            Ok(())
        );

        let mut s_over = [0x11u8; MAX_DER_SIG_LEN + 1];
        s_over[0] = 0x30;
        s_over[1] = 71;
        s_over[2] = 0x02;
        s_over[3] = 1;
        s_over[4] = 0x7f;
        s_over[5] = 0x02;
        s_over[6] = 66;
        s_over[73] = 0x01;

        let invalid_non_empty: &[&[u8]] = &[
            &[0x30],
            &[0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x01, 0x01],
            &[0x30, 0x07, 0x02, 0x01, 0x01, 0x02, 0x02, 0x00, 0x7f, 0x01],
            &s_over,
        ];
        for sig in invalid_non_empty {
            assert!(!is_valid_signature_encoding(sig));
            assert_eq!(check_signature_encoding_consensus(sig, false), Ok(()));
            assert_eq!(
                check_signature_encoding_consensus(sig, true),
                Err(EncodingError::SigDer)
            );
        }
    }
}
