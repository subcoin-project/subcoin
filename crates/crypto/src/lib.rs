//! Trusted cryptographic adapter for `subcoin-primitives`.
//!
//! ```
//! use subcoin_crypto::ScriptVerifier;
//! use subcoin_primitives::Crypto;
//!
//! let verifier = ScriptVerifier::new();
//! let empty_dhash = verifier.sha256d(b"");
//! assert_eq!(empty_dhash[0], 0x5d);
//! ```

use ripemd::Ripemd160;
use secp256k1::{
    Message, Parity, PublicKey, Scalar, Secp256k1, VerifyOnly, XOnlyPublicKey, ecdsa, schnorr,
};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use subcoin_primitives::{Crypto, Error, Hash, ScriptCrypto};

/// Computes a single SHA-256 digest.
pub fn sha256(data: &[u8]) -> Hash {
    Sha256::digest(data).into()
}

/// Computes Bitcoin double-SHA-256 (`SHA256(SHA256(data))`).
pub fn sha256d(data: &[u8]) -> Hash {
    sha256(&sha256(data))
}

/// Incremental SHA-256 hasher for bounded streaming verification.
#[derive(Default)]
pub struct Sha256Hasher(Sha256);

impl Sha256Hasher {
    pub fn new() -> Self {
        Self(Sha256::new())
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finalize(self) -> Hash {
        self.0.finalize().into()
    }
}

/// Lightweight `Crypto` implementation without a `Secp256k1` verification context.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sha256d;

impl Crypto for Sha256d {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        sha256d(msg)
    }
}

/// One v1 payload per stream. The final chunk returns SHA256d and resets the state.
#[derive(Default)]
pub struct StreamChecksum(Sha256);

impl StreamChecksum {
    pub fn update(&mut self, chunk: &[u8], last: bool) -> Hash {
        self.0.update(chunk);
        if last {
            Sha256::digest(self.0.finalize_reset()).into()
        } else {
            [0; 32]
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScriptVerifier {
    secp: Secp256k1<VerifyOnly>,
}

impl ScriptVerifier {
    pub fn new() -> Self {
        Self {
            secp: Secp256k1::verification_only(),
        }
    }
}

impl Default for ScriptVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl Crypto for ScriptVerifier {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        self.sha256(&self.sha256(msg))
    }
}

impl ScriptCrypto for ScriptVerifier {
    fn sha256(&self, data: &[u8]) -> Hash {
        Sha256::digest(data).into()
    }

    fn sha1(&self, data: &[u8]) -> [u8; 20] {
        Sha1::digest(data).into()
    }

    fn ripemd160(&self, data: &[u8]) -> [u8; 20] {
        Ripemd160::digest(data).into()
    }

    fn verify_ecdsa(&self, digest: Hash, rs: &[u8; 64], pubkey: &[u8]) -> bool {
        let Ok(pk) = PublicKey::from_slice(pubkey) else {
            return false;
        };
        let Ok(mut sig) = ecdsa::Signature::from_compact(rs) else {
            return false;
        };
        // Consensus accepts high-S ECDSA signatures; libsecp256k1 requires low-S.
        sig.normalize_s();
        self.secp
            .verify_ecdsa(Message::from_digest(digest), &sig, &pk)
            .is_ok()
    }

    fn verify_schnorr(&self, digest: Hash, sig: &[u8; 64], key: &Hash) -> bool {
        let Ok(pk) = XOnlyPublicKey::from_byte_array(*key) else {
            return false;
        };
        let sig = schnorr::Signature::from_byte_array(*sig);
        self.secp.verify_schnorr(&sig, &digest, &pk).is_ok()
    }

    fn check_tweak(&self, internal: &Hash, tweak: Hash, output: &Hash, odd: bool) -> bool {
        let Ok(internal) = XOnlyPublicKey::from_byte_array(*internal) else {
            return false;
        };
        let Ok(output) = XOnlyPublicKey::from_byte_array(*output) else {
            return false;
        };
        let Ok(tweak) = Scalar::from_be_bytes(tweak) else {
            return false;
        };
        let Ok(parity) = Parity::from_u8(u8::from(odd)) else {
            return false;
        };
        internal.tweak_add_check(&self.secp, &output, parity, tweak)
    }

    fn verify_batch(
        &self,
        count: usize,
        check: &(dyn Fn(usize) -> Result<(), Error> + Sync),
    ) -> Result<(), Error> {
        const MIN_PARALLEL_JOBS: usize = 2;
        let max_workers = script_worker_limit();
        if count < MIN_PARALLEL_JOBS || max_workers <= 1 {
            for i in 0..count {
                check(i)?;
            }
            return Ok(());
        }
        let workers = count.min(max_workers);
        // Chunk size 4 amortizes atomic counter contention on high-core-count CPUs
        // when batches are large; fall back to chunk 1 for small counts so every
        // worker stays busy.
        let chunk = if count >= workers.saturating_mul(8) {
            4
        } else {
            1
        };
        let next = AtomicUsize::new(0);
        let first_err = AtomicUsize::new(usize::MAX);
        let err_slot: Mutex<Option<(usize, Error)>> = Mutex::new(None);
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    loop {
                        let start = next.fetch_add(chunk, Ordering::Relaxed);
                        if start >= count || start >= first_err.load(Ordering::Acquire) {
                            break;
                        }
                        let end = start.saturating_add(chunk).min(count);
                        for i in start..end {
                            if i >= first_err.load(Ordering::Acquire) {
                                return;
                            }
                            if let Err(err) = check(i) {
                                first_err.fetch_min(i, Ordering::AcqRel);
                                let mut guard = err_slot.lock().unwrap_or_else(|p| p.into_inner());
                                if guard.as_ref().is_none_or(|(prev, _)| i < *prev) {
                                    *guard = Some((i, err));
                                }
                                return;
                            }
                        }
                    }
                });
            }
        });
        match err_slot.into_inner().unwrap_or_else(|p| p.into_inner()) {
            Some((_, err)) => Err(err),
            None => Ok(()),
        }
    }
}

const MAX_SCRIPT_WORKERS: usize = 30;
const DEFAULT_MAX_SCRIPT_WORKERS: usize = 28;

fn parse_script_workers(raw: Option<&str>, default: usize) -> usize {
    raw.and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| (1..=MAX_SCRIPT_WORKERS).contains(&n))
        .unwrap_or(default)
}

fn script_worker_limit() -> usize {
    let default = std::thread::available_parallelism()
        .map_or(16, |n| n.get().saturating_sub(2).max(1))
        .clamp(1, DEFAULT_MAX_SCRIPT_WORKERS);
    let raw = std::env::var("SUBCOIN_SCRIPT_THREADS").ok();
    parse_script_workers(raw.as_deref(), default)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GX: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    const GY: &str = "483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8";
    const ORDER_N: &str = "fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141";
    const BIP340_V0_PK: &str = "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";

    fn hex<const N: usize>(s: &str) -> [u8; N] {
        let b = s.as_bytes();
        assert_eq!(b.len(), N * 2);
        let nib = |c: u8| match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => panic!("invalid hex"),
        };
        let mut out = [0u8; N];
        for i in 0..N {
            out[i] = (nib(b[i * 2]) << 4) | nib(b[i * 2 + 1]);
        }
        out
    }

    #[test]
    fn stream_checksum_preserves_chunk_order_and_resets_after_each_frame() {
        let mut stream = StreamChecksum::default();
        let crypto = ScriptVerifier::new();
        let data: Vec<u8> = (0..=255).cycle().take(8193).collect();
        for split in [0, 1, 63, 64, 80, 8192, data.len()] {
            assert_eq!(stream.update(&data[..split], false), [0; 32]);
            assert_eq!(stream.update(&data[split..], true), crypto.sha256d(&data));
            assert_eq!(stream.update(&[], true), crypto.sha256d(&[]));
        }
    }

    #[test]
    fn digests_match_known_vectors() {
        let v = ScriptVerifier::new();
        assert_eq!(
            v.sha256(b""),
            hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert_eq!(
            v.sha256(b"abc"),
            hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(
            v.sha256d(b""),
            hex("5df6e0e2761359d30a8275058e299fcc0381534545f55cf43e41983f5d4c9456")
        );
        assert_eq!(v.sha1(b""), hex("da39a3ee5e6b4b0d3255bfef95601890afd80709"));
        assert_eq!(
            v.sha1(b"abc"),
            hex("a9993e364706816aba3e25717850c26c9cd0d89d")
        );
        assert_eq!(
            v.ripemd160(b""),
            hex("9c1185a5c5e9fc54612808977ee8f548b2258d31")
        );
        assert_eq!(
            v.ripemd160(b"abc"),
            hex("8eb208f7e05d987a9b044a8e98c6b087f15a0bfc")
        );
    }

    #[test]
    fn ecdsa_accepts_key_encodings_and_high_s_and_rejects_invalid() {
        let v = ScriptVerifier::new();
        let gx: Hash = hex(GX);
        let gy: Hash = hex(GY);
        let order_n: Hash = hex(ORDER_N);
        let mut compressed = [0u8; 33];
        compressed[0] = 0x02;
        compressed[1..].copy_from_slice(&gx);
        let mut uncompressed = [0u8; 65];
        uncompressed[0] = 0x04;
        uncompressed[1..33].copy_from_slice(&gx);
        uncompressed[33..].copy_from_slice(&gy);
        let mut hybrid = uncompressed;
        hybrid[0] = 0x06;
        let mut bad_hybrid = uncompressed;
        bad_hybrid[0] = 0x07;
        // For Q = G, z = 1, r = Gx, s = Gx + 1: (z + r) / s == 1 mod n so u1*G + u2*Q = G.
        let mut sig_low = [0u8; 64];
        sig_low[..32].copy_from_slice(&gx);
        sig_low[32..].copy_from_slice(&hex::<32>(
            "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81799",
        ));
        let mut sig_high = sig_low;
        sig_high[32..].copy_from_slice(&hex::<32>(
            "8641998106234453aa5f9d6a3178f4f7b812e00b817a776265dfdd31b93e29a8",
        ));
        let mut digest = [0u8; 32];
        digest[31] = 1;
        let mut bad_digest = digest;
        bad_digest[31] = 2;
        let mut zero_s = sig_low;
        zero_s[32..].fill(0);
        let mut overflow_r = sig_low;
        overflow_r[..32].copy_from_slice(&order_n);
        assert!(v.verify_ecdsa(digest, &sig_low, &compressed));
        assert!(v.verify_ecdsa(digest, &sig_low, &uncompressed));
        assert!(v.verify_ecdsa(digest, &sig_low, &hybrid));
        assert!(v.verify_ecdsa(digest, &sig_high, &compressed));
        assert!(!v.verify_ecdsa(digest, &sig_low, &bad_hybrid));
        assert!(!v.verify_ecdsa(digest, &sig_low, &[]));
        assert!(!v.verify_ecdsa(bad_digest, &sig_low, &compressed));
        assert!(!v.verify_ecdsa(digest, &zero_s, &compressed));
        assert!(!v.verify_ecdsa(digest, &overflow_r, &compressed));
    }

    #[test]
    fn schnorr_matches_bip340_vector_0() {
        let v = ScriptVerifier::new();
        let pk: Hash = hex(BIP340_V0_PK);
        let sig: [u8; 64] = hex(concat!(
            "e907831f80848d1069a5371b402410364bdf1c5f8307b0084c55f1ce2dca8215",
            "25f66a4a85ea8b71e482a74f382d2ce5ebeee8fdb2172f477df4900d310536c0",
        ));
        let digest = [0u8; 32];
        let mut bad_digest = digest;
        bad_digest[0] = 1;
        let mut bad_sig = sig;
        bad_sig[63] ^= 1;
        assert!(v.verify_schnorr(digest, &sig, &pk));
        assert!(!v.verify_schnorr(bad_digest, &sig, &pk));
        assert!(!v.verify_schnorr(digest, &bad_sig, &pk));
        assert!(!v.verify_schnorr(digest, &sig, &[0xff; 32]));
    }

    #[test]
    fn check_tweak_validates_parity_direction_and_bounds() {
        let v = ScriptVerifier::new();
        let gx: Hash = hex(GX);
        let pk3: Hash = hex(BIP340_V0_PK);
        let order_n: Hash = hex(ORDER_N);
        let mut two = [0u8; 32];
        two[31] = 2;
        let mut n_minus_2 = order_n;
        n_minus_2[31] = 0x3f;
        let mut n_minus_1 = order_n;
        n_minus_1[31] = 0x40;
        assert!(v.check_tweak(&gx, two, &pk3, false));
        assert!(!v.check_tweak(&gx, two, &pk3, true));
        assert!(!v.check_tweak(&pk3, two, &gx, false));
        assert!(v.check_tweak(&gx, n_minus_2, &gx, true));
        assert!(!v.check_tweak(&gx, n_minus_2, &gx, false));
        assert!(!v.check_tweak(&gx, n_minus_1, &gx, false));
        assert!(!v.check_tweak(&gx, order_n, &gx, false));
        assert!(!v.check_tweak(&[0xff; 32], two, &pk3, false));
        assert!(!v.check_tweak(&gx, two, &[0xff; 32], false));
    }

    #[test]
    fn verify_batch_runs_parallel_and_preserves_earliest_error() {
        let v = ScriptVerifier::new();
        let visited = AtomicUsize::new(0);
        v.verify_batch(32, &|_| {
            visited.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .unwrap();
        assert_eq!(visited.load(Ordering::Relaxed), 32);

        // Index 2 fails slowly, index 15 fails immediately; must return index 2's error!
        let err = v
            .verify_batch(24, &|i| {
                if i == 2 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    return Err(Error::Invalid("ERR_2"));
                }
                if i == 15 {
                    return Err(Error::Invalid("ERR_15"));
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err, Error::Invalid("ERR_2"));
    }

    #[test]
    fn verify_batch_parallel_for_two_jobs_and_returns_lowest_error() {
        let v = ScriptVerifier::new();
        // Both jobs must run concurrently, not sequentially.
        let active = AtomicUsize::new(0);
        let max_seen = AtomicUsize::new(0);
        v.verify_batch(2, &|_| {
            let cur = active.fetch_add(1, Ordering::Relaxed) + 1;
            max_seen.fetch_max(cur, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(20));
            active.fetch_sub(1, Ordering::Relaxed);
            Ok(())
        })
        .unwrap();
        assert_eq!(max_seen.load(Ordering::Relaxed), 2);

        // Index 0 fails slowly, index 1 immediately; must return index 0's error.
        let err = v
            .verify_batch(2, &|i| {
                if i == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    return Err(Error::Invalid("ERR_0"));
                }
                if i == 1 {
                    return Err(Error::Invalid("ERR_1"));
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err, Error::Invalid("ERR_0"));
    }

    #[test]
    fn script_worker_limit_bounds_and_fallback() {
        assert_eq!(parse_script_workers(None, 24), 24);
        assert_eq!(parse_script_workers(Some("0"), 24), 24);
        assert_eq!(parse_script_workers(Some("1"), 24), 1);
        assert_eq!(parse_script_workers(Some("15"), 24), 15);
        assert_eq!(parse_script_workers(Some("30"), 24), 30);
        assert_eq!(parse_script_workers(Some("31"), 24), 24);
        assert_eq!(parse_script_workers(Some("bad"), 24), 24);
    }
}
