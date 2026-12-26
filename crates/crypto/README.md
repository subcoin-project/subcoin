# subcoin-crypto

Trusted cryptographic adapter implementing `subcoin-consensus` `Crypto` and `ScriptCrypto` over pinned `secp256k1`, `sha2`, `sha1`, and `ripemd`.

## Scope
- **Owns:** `ScriptVerifier` (ECDSA with high-S normalization, BIP340 Schnorr, Taproot tweak check, bounded parallel `verify_batch`), `Sha256d` (`Crypto`-only hasher without `Secp256k1` context), `StreamChecksum` (streaming SHA256d for P2P framing), `Sha256Hasher`, and `sha256`/`sha256d` helpers.
- **Out of scope:** consensus validation logic, storage, networking, and key generation/signing (`secp256k1` runs in `VerifyOnly` mode with `default-features = false, features = ["alloc"]`).

## Usage
```rust,ignore
use subcoin_consensus::{Crypto, engine::ScriptCrypto};
use subcoin_crypto::ScriptVerifier;

let verifier = ScriptVerifier::new();
let digest = verifier.sha256d(b"hello");
```

## Safety & Verification
- `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** `subcoin-primitives` (`default-features = false`), `secp256k1 = "=0.31.1"` (`default-features = false, features = ["alloc"]`), `sha2 = "=0.10.9"`, `sha1 = "=0.10.7"`, `ripemd = "=0.1.3"`.
- **Verified:** unit vectors (SHA-256, SHA-1, RIPEMD-160, ECDSA low/high-S/hybrid keys, BIP340 Schnorr, Taproot tweaks, parallel earliest-error determinism) and historical mainnet block `935000` binding cross-check (`tests/scenarios/examples/binding.rs`).
- **Trusted boundary:** sole production crate holding cryptographic FFI dependencies (`TR-CRYPTO` in [trusted.csv](../../verification/trusted.csv)).
