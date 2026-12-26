use crate::{Crypto, Error, Hash, flags::ScriptFlags, fragment::ScriptVersion};

// Consensus calls only deterministic digest and verification operations.
pub trait ScriptCrypto: Crypto {
    fn sha256(&self, data: &[u8]) -> Hash;
    fn sha1(&self, data: &[u8]) -> [u8; 20];
    fn ripemd160(&self, data: &[u8]) -> [u8; 20];
    fn verify_ecdsa(&self, digest: Hash, rs: &[u8; 64], pubkey: &[u8]) -> bool;
    fn verify_schnorr(&self, digest: Hash, sig: &[u8; 64], key: &Hash) -> bool;
    fn check_tweak(&self, internal: &Hash, tweak: Hash, output: &Hash, odd: bool) -> bool;

    /// Executes `count` independent verification jobs and returns the earliest
    /// index's error if any fails. Default is sequential; `std` hosts may run
    /// jobs in parallel while preserving earliest-index error precedence.
    fn verify_batch(
        &self,
        count: usize,
        check: &(dyn Fn(usize) -> Result<(), Error> + Sync),
    ) -> Result<(), Error> {
        for i in 0..count {
            check(i)?;
        }
        Ok(())
    }
}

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
