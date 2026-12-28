//! Transaction-scoped signature precomputation and consensus `SignatureChecker`.

#[cfg(test)]
use crate::der::parse_lax;
use crate::ecdsa_args;
use crate::engine::{ScriptCrypto, SignatureChecker};
use crate::flags::ScriptFlags;
use crate::fragment::ScriptVersion;
use crate::legacy::{Bip143Hashes, legacy_sighash, witness_v0_sighash};
use crate::tapsighash::{TapSighashCache, TapscriptExt, parse_signature};
use crate::wiretx::Tx;
use crate::{Coin, Error, Hash};

/// Per-transaction precomputed sighash caches bound to spent coins and consensus flags.
pub struct SigCache<'a, C: ScriptCrypto> {
    crypto: &'a C,
    tx: &'a Tx<'a>,
    coins: &'a [Coin],
    flags: ScriptFlags,
    bip143: Option<Bip143Hashes<'a>>,
    taproot: Option<TapSighashCache<'a>>,
}

impl<'a, C: ScriptCrypto> SigCache<'a, C> {
    /// Precomputes shared BIP 143 and/or BIP 341 transaction digests when the
    /// corresponding `flags.witness` / `flags.taproot` activation bits are set.
    pub fn new(
        crypto: &'a C,
        tx: &'a Tx<'a>,
        coins: &'a [Coin],
        flags: ScriptFlags,
    ) -> Result<Self, Error> {
        if tx.inputs.len() != coins.len() {
            return Err(Error::Invalid("spent outputs length mismatch"));
        }
        let bip143 = if flags.witness {
            Some(Bip143Hashes::compute(tx, crypto)?)
        } else {
            None
        };
        let taproot = if flags.taproot {
            Some(TapSighashCache::new(tx, coins, &|data| {
                crypto.sha256(data)
            })?)
        } else {
            None
        };
        Ok(Self {
            crypto,
            tx,
            coins,
            flags,
            bip143,
            taproot,
        })
    }

    pub fn tx(&self) -> &'a Tx<'a> {
        self.tx
    }

    pub fn coins(&self) -> &'a [Coin] {
        self.coins
    }

    pub fn flags(&self) -> ScriptFlags {
        self.flags
    }

    pub fn crypto(&self) -> &'a C {
        self.crypto
    }

    /// Creates a `SignatureChecker` bound to input `index`, optional annex, and Tapleaf hash.
    /// `tapleaf == None` selects Taproot key-path spending in `check_schnorr`.
    pub fn input<'b>(
        &'b self,
        index: usize,
        annex: Option<&'b [u8]>,
        tapleaf: Option<Hash>,
    ) -> Result<Checker<'b, 'a, C>, Error> {
        if index >= self.tx.inputs.len() || index >= self.coins.len() {
            return Err(Error::Invalid("input index out of bounds"));
        }
        Ok(Checker {
            cache: self,
            index,
            annex,
            tapleaf,
        })
    }
}

/// Input-scoped consensus `SignatureChecker` backed by a transaction `SigCache`.
pub struct Checker<'b, 'a, C: ScriptCrypto> {
    cache: &'b SigCache<'a, C>,
    index: usize,
    annex: Option<&'b [u8]>,
    tapleaf: Option<Hash>,
}

impl<'b, 'a, C: ScriptCrypto> SignatureChecker for Checker<'b, 'a, C> {
    fn check_ecdsa(
        &self,
        sig: &[u8],
        key: &[u8],
        script_code: &[u8],
        version: ScriptVersion,
    ) -> Result<bool, Error> {
        if version == ScriptVersion::Tapscript {
            return Err(Error::Invalid("ecdsa not allowed in tapscript"));
        }
        let Some(ecdsa_args::Args { rs, key, hash_type }) =
            ecdsa_args::prepare(sig, key, self.cache.flags.dersig)
                .map_err(|_| Error::Invalid("SIG_DER"))?
        else {
            return Ok(false);
        };
        let digest = match version {
            ScriptVersion::Base => legacy_sighash(
                self.cache.tx,
                self.index,
                script_code,
                hash_type,
                self.cache.crypto,
            )?,
            ScriptVersion::WitnessV0 => {
                let coin = self
                    .cache
                    .coins
                    .get(self.index)
                    .ok_or(Error::Invalid("input index out of bounds"))?;
                witness_v0_sighash(
                    self.cache.tx,
                    self.index,
                    script_code,
                    coin.sats,
                    hash_type,
                    self.cache.bip143.as_ref(),
                    self.cache.crypto,
                )?
            }
            ScriptVersion::Tapscript => {
                return Err(Error::Invalid("ecdsa not allowed in tapscript"));
            }
        };
        Ok(self.cache.crypto.verify_ecdsa(digest, &rs, key))
    }

    fn check_schnorr(&self, sig: &[u8], key: &[u8], separator_pos: u32) -> Result<(), Error> {
        let key32: &Hash = key
            .try_into()
            .map_err(|_| Error::Invalid("invalid schnorr public key size"))?;
        let (sig64, hash_type) = parse_signature(sig)?;
        let ext = self.tapleaf.map(|tapleaf_hash| TapscriptExt {
            tapleaf_hash,
            codesep_pos: separator_pos,
        });
        let digest = if let Some(ref taproot) = self.cache.taproot {
            taproot.sighash(self.index, hash_type, self.annex, ext, &|data| {
                self.cache.crypto.sha256(data)
            })?
        } else {
            let taproot = TapSighashCache::new(self.cache.tx, self.cache.coins, &|data| {
                self.cache.crypto.sha256(data)
            })?;
            taproot.sighash(self.index, hash_type, self.annex, ext, &|data| {
                self.cache.crypto.sha256(data)
            })?
        };
        if self.cache.crypto.verify_schnorr(digest, sig64, key32) {
            Ok(())
        } else {
            Err(Error::Invalid("SCHNORR_SIG"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tapsighash::{NO_CODESEPARATOR, SIGHASH_ALL, SIGHASH_DEFAULT, SIGHASH_SINGLE};
    use crate::wiretx::{TxIn, TxOut};
    use crate::{Crypto, OutPoint};
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::{Cell, RefCell};

    struct MockCrypto {
        sha256d_calls: Cell<usize>,
        sha256_calls: Cell<usize>,
        ecdsa_calls: Cell<usize>,
        schnorr_calls: Cell<usize>,
        ecdsa_ok: Cell<bool>,
        schnorr_ok: Cell<bool>,
        last_ecdsa: RefCell<Option<(Hash, [u8; 64])>>,
        last_schnorr: RefCell<Option<(Hash, [u8; 64], Hash)>>,
    }

    impl MockCrypto {
        fn new() -> Self {
            Self {
                sha256d_calls: Cell::new(0),
                sha256_calls: Cell::new(0),
                ecdsa_calls: Cell::new(0),
                schnorr_calls: Cell::new(0),
                ecdsa_ok: Cell::new(true),
                schnorr_ok: Cell::new(true),
                last_ecdsa: RefCell::new(None),
                last_schnorr: RefCell::new(None),
            }
        }
    }

    fn fold_hash(seed: u8, data: &[u8]) -> Hash {
        let mut out = [seed; 32];
        let len = (data.len() as u64).to_le_bytes();
        for (i, &b) in len.iter().chain(data.iter()).enumerate() {
            let slot = i % 32;
            out[slot] = out[slot]
                .wrapping_mul(31)
                .wrapping_add(b)
                .wrapping_add((i as u8).wrapping_mul(17));
            out[(slot + 1) % 32] ^= out[slot].rotate_left(3);
        }
        out
    }

    impl Crypto for MockCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            self.sha256d_calls.set(self.sha256d_calls.get() + 1);
            fold_hash(0x2d, msg)
        }
    }

    impl ScriptCrypto for MockCrypto {
        fn sha256(&self, data: &[u8]) -> Hash {
            self.sha256_calls.set(self.sha256_calls.get() + 1);
            fold_hash(0x16, data)
        }
        fn sha1(&self, _: &[u8]) -> [u8; 20] {
            [0u8; 20]
        }
        fn ripemd160(&self, _: &[u8]) -> [u8; 20] {
            [0u8; 20]
        }
        fn verify_ecdsa(&self, digest: Hash, rs: &[u8; 64], _: &[u8]) -> bool {
            self.ecdsa_calls.set(self.ecdsa_calls.get() + 1);
            *self.last_ecdsa.borrow_mut() = Some((digest, *rs));
            self.ecdsa_ok.get()
        }
        fn verify_schnorr(&self, digest: Hash, sig: &[u8; 64], key: &Hash) -> bool {
            self.schnorr_calls.set(self.schnorr_calls.get() + 1);
            *self.last_schnorr.borrow_mut() = Some((digest, *sig, *key));
            self.schnorr_ok.get()
        }
        fn check_tweak(&self, _: &Hash, _: Hash, _: &Hash, _: bool) -> bool {
            false
        }
    }

    fn flags(dersig: bool) -> ScriptFlags {
        ScriptFlags {
            p2sh: true,
            dersig,
            cltv: true,
            csv: true,
            witness: true,
            nulldummy: true,
            taproot: true,
        }
    }

    fn sample_tx() -> (Tx<'static>, Vec<Coin>) {
        let tx = Tx {
            version: 2,
            inputs: vec![
                TxIn {
                    prev: OutPoint {
                        txid: [1u8; 32],
                        vout: 0,
                    },
                    script: &[],
                    sequence: 0xffff_fffe,
                    witness: Vec::new(),
                },
                TxIn {
                    prev: OutPoint {
                        txid: [2u8; 32],
                        vout: 1,
                    },
                    script: &[],
                    sequence: 0xffff_ffff,
                    witness: Vec::new(),
                },
            ],
            outputs: vec![TxOut {
                value: 50_000,
                script: &[0x51],
            }],
            lock_time: 7,
            txid: [0u8; 32],
            wtxid: [0u8; 32],
            stripped: 0,
            total: 0,
        };
        let coins = vec![
            Coin {
                sats: 60_000,
                height: 100,
                coinbase: false,
                script: vec![0x00, 0x14, 0xaa],
            },
            Coin {
                sats: 20_000,
                height: 101,
                coinbase: false,
                script: vec![0x51, 0x20, 0xbb],
            },
        ];
        (tx, coins)
    }

    #[test]
    fn rejects_prevout_mismatch_and_bad_indices() {
        let (tx, coins) = sample_tx();
        let crypto = MockCrypto::new();
        assert!(SigCache::new(&crypto, &tx, &coins[..1], flags(true)).is_err());
        let mut extra = coins.clone();
        extra.push(coins[0].clone());
        assert!(SigCache::new(&crypto, &tx, &extra, flags(true)).is_err());
        assert_eq!(
            (crypto.sha256d_calls.get(), crypto.sha256_calls.get()),
            (0, 0)
        );

        let cache = SigCache::new(&crypto, &tx, &coins, flags(true)).unwrap();
        assert!(core::ptr::eq(cache.tx(), &tx));
        assert!(core::ptr::eq(cache.coins(), coins.as_slice()));
        assert!(core::ptr::eq(cache.crypto(), &crypto));
        assert_eq!(cache.flags(), flags(true));
        assert!(cache.input(2, None, None).is_err());
        assert!(cache.input(usize::MAX, None, None).is_err());
    }

    #[test]
    fn ecdsa_dersig_lax_skip_and_versions() {
        let (tx, coins) = sample_tx();
        let strict_crypto = MockCrypto::new();
        let lax_crypto = MockCrypto::new();
        let strict = SigCache::new(&strict_crypto, &tx, &coins, flags(true)).unwrap();
        let lax = SigCache::new(&lax_crypto, &tx, &coins, flags(false)).unwrap();
        let sc = strict.input(0, None, None).unwrap();
        let lc = lax.input(0, None, None).unwrap();
        let key = [0x02u8; 33];
        let code = [0x76u8, 0xa9, 0xac];
        let valid_der = [0x30u8, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02, 0x01];
        let non_canon = [0x30u8, 0x07, 0x02, 0x02, 0x00, 0x01, 0x02, 0x01, 0x02, 0x01];

        assert!(
            sc.check_ecdsa(&[], &key, &code, ScriptVersion::Tapscript)
                .is_err()
        );
        assert_eq!(
            sc.check_ecdsa(&[], &key, &code, ScriptVersion::Base),
            Ok(false)
        );
        assert_eq!(
            lc.check_ecdsa(&[], &key, &code, ScriptVersion::WitnessV0),
            Ok(false)
        );
        assert_eq!(
            sc.check_ecdsa(&valid_der, &[], &code, ScriptVersion::Base),
            Ok(false)
        );
        assert!(
            sc.check_ecdsa(&non_canon, &[], &code, ScriptVersion::Base)
                .is_err()
        );
        assert!(
            sc.check_ecdsa(&[0x31, 0x01], &key, &code, ScriptVersion::Base)
                .is_err()
        );
        assert_eq!(
            lc.check_ecdsa(&[0x01], &key, &code, ScriptVersion::Base),
            Ok(false)
        );
        assert_eq!(
            lc.check_ecdsa(&[0x31, 0x01], &key, &code, ScriptVersion::Base),
            Ok(false)
        );
        assert_eq!(
            (
                strict_crypto.ecdsa_calls.get(),
                lax_crypto.ecdsa_calls.get()
            ),
            (0, 0)
        );

        assert_eq!(
            lc.check_ecdsa(&non_canon, &key, &code, ScriptVersion::Base),
            Ok(true)
        );
        let expected_rs = parse_lax(&non_canon[..9]).unwrap();
        let expected_base = legacy_sighash(&tx, 0, &code, 1, &MockCrypto::new()).unwrap();
        assert_eq!(
            *lax_crypto.last_ecdsa.borrow(),
            Some((expected_base, expected_rs))
        );

        let before = strict_crypto.sha256d_calls.get();
        assert_eq!(
            sc.check_ecdsa(&valid_der, &key, &code, ScriptVersion::WitnessV0),
            Ok(true)
        );
        assert_eq!(strict_crypto.sha256d_calls.get(), before + 1);
        let expected_v0 =
            witness_v0_sighash(&tx, 0, &code, coins[0].sats, 1, None, &MockCrypto::new()).unwrap();
        assert_eq!(
            *strict_crypto.last_ecdsa.borrow(),
            Some((expected_v0, parse_lax(&valid_der[..8]).unwrap()))
        );

        strict_crypto.ecdsa_ok.set(false);
        assert_eq!(
            sc.check_ecdsa(&valid_der, &key, &code, ScriptVersion::Base),
            Ok(false)
        );
    }

    #[test]
    fn schnorr_validation_errors_and_paths() {
        let (tx, coins) = sample_tx();
        let crypto = MockCrypto::new();
        let cache = SigCache::new(&crypto, &tx, &coins, flags(true)).unwrap();
        let key = [0x33u8; 32];
        let sig64 = [0x44u8; 64];
        let mut sig65_zero = [0x44u8; 65];
        sig65_zero[64] = SIGHASH_DEFAULT;
        let mut sig65_all = [0x44u8; 65];
        sig65_all[64] = SIGHASH_ALL;
        let mut sig65_single = [0x44u8; 65];
        sig65_single[64] = SIGHASH_SINGLE;

        let kp = cache.input(0, None, None).unwrap();
        assert!(kp.check_schnorr(&sig64, &[], NO_CODESEPARATOR).is_err());
        assert!(
            kp.check_schnorr(&sig64, &[0u8; 33], NO_CODESEPARATOR)
                .is_err()
        );
        assert!(kp.check_schnorr(&[], &key, NO_CODESEPARATOR).is_err());
        assert!(
            kp.check_schnorr(&[0u8; 63], &key, NO_CODESEPARATOR)
                .is_err()
        );
        assert!(
            kp.check_schnorr(&sig65_zero, &key, NO_CODESEPARATOR)
                .is_err()
        );
        assert!(
            cache
                .input(1, None, None)
                .unwrap()
                .check_schnorr(&sig65_single, &key, NO_CODESEPARATOR)
                .is_err()
        );
        assert_eq!(crypto.schnorr_calls.get(), 0);

        let ref_crypto = MockCrypto::new();
        let ref_tap = TapSighashCache::new(&tx, &coins, &|d| ref_crypto.sha256(d)).unwrap();
        kp.check_schnorr(&sig64, &key, NO_CODESEPARATOR).unwrap();
        let d_kp0 = crypto.last_schnorr.borrow().unwrap().0;
        kp.check_schnorr(&sig64, &key, 9).unwrap();
        assert_eq!(crypto.last_schnorr.borrow().unwrap().0, d_kp0);
        assert_eq!(
            d_kp0,
            ref_tap
                .sighash(0, SIGHASH_DEFAULT, None, None, &|d| ref_crypto.sha256(d))
                .unwrap()
        );

        kp.check_schnorr(&sig65_all, &key, NO_CODESEPARATOR)
            .unwrap();
        assert_ne!(crypto.last_schnorr.borrow().unwrap().0, d_kp0);

        let annex = [0x50u8, 0x2a];
        let leaf = [0x77u8; 32];
        let sp = cache.input(0, Some(&annex), Some(leaf)).unwrap();
        sp.check_schnorr(&sig64, &key, 5).unwrap();
        let d_sp5 = crypto.last_schnorr.borrow().unwrap().0;
        let ext5 = Some(TapscriptExt {
            tapleaf_hash: leaf,
            codesep_pos: 5,
        });
        assert_eq!(
            d_sp5,
            ref_tap
                .sighash(0, SIGHASH_DEFAULT, Some(&annex), ext5, &|d| ref_crypto
                    .sha256(d))
                .unwrap()
        );
        sp.check_schnorr(&sig64, &key, NO_CODESEPARATOR).unwrap();
        assert_ne!(crypto.last_schnorr.borrow().unwrap().0, d_sp5);
        cache
            .input(0, None, Some(leaf))
            .unwrap()
            .check_schnorr(&sig64, &key, 5)
            .unwrap();
        assert_ne!(crypto.last_schnorr.borrow().unwrap().0, d_sp5);

        crypto.schnorr_ok.set(false);
        assert!(sp.check_schnorr(&sig64, &key, 5).is_err());
    }
}
