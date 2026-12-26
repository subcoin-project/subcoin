use crate::{Error, flags::ScriptFlags, fragment::ScriptVersion};
pub use subcoin_primitives::ScriptCrypto;

pub struct EvalContext<'a> {
    pub version: ScriptVersion,
    pub flags: ScriptFlags,
    pub tx_version: u32,
    pub lock_time: u32,
    pub sequence: u32,
    pub script: &'a [u8],
}

// script_code is the suffix after the last executed separator. Legacy callers
// remove complete signature pushes before invoking check_ecdsa.
pub trait SignatureChecker {
    fn check_ecdsa(
        &self,
        sig: &[u8],
        key: &[u8],
        script_code: &[u8],
        version: ScriptVersion,
    ) -> Result<bool, Error>;
    fn check_schnorr(&self, sig: &[u8], key: &[u8], separator_pos: u32) -> Result<(), Error>;
}

pub struct Execution {
    pub op_count: u32,
    pub separator_end: usize,
    pub separator_pos: u32,
    pub budget: Option<i64>,
}
