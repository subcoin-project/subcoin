//! Bitcoin Core v31.0 stateless transaction limit predicates (`no_std`).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// Bitcoin Core v31.0 consensus/tx_check.cpp, in rejection order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeError {
    NoInputs,
    NoOutputs,
    Oversize,
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == if inputs == 0 { Err(SizeError::NoInputs) }
            else if outputs == 0 { Err(SizeError::NoOutputs) }
            else if stripped as int * 4 > 4_000_000 { Err(SizeError::Oversize) }
            else { Ok(()) },
))]
pub fn check_size(inputs: usize, outputs: usize, stripped: usize) -> Result<(), SizeError> {
    if inputs == 0 {
        Err(SizeError::NoInputs)
    } else if outputs == 0 {
        Err(SizeError::NoOutputs)
    } else if stripped > 4_000_000 / 4 {
        Err(SizeError::Oversize)
    } else {
        Ok(())
    }
}

/// Returns `true` iff a coinbase `scriptSig` length is in `2..=100` (`bad-cb-length`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (2 <= script_len && script_len <= 100),
))]
pub fn coinbase_script_len_ok(script_len: usize) -> bool {
    matches!(script_len, 2..=100)
}
