# subcoin-consensus

Pure `#![no_std]` (+ `alloc`) Bitcoin Core `v31.0` consensus validation library: wire codecs, header/PoW/retarget checks, transaction/BIP30 rules, Script/Tapscript VM, and the allocation-free `UTXO-001` leaf slice.

## Scope
- **Owns:** bounded decoding (`CompactSize`, headers, transactions, blocks), context-free and contextual consensus checks (`mainnet-v31`, `regtest-v31`), BIP16/30/34/65/66/68/112/113, SegWit (BIP141/143/147), Taproot (BIP340/341/342), Script/Tapscript execution with exact error precedence, and the `UTXO-001` slice (`decide`, `undo`).
- **Out of scope:** concrete cryptographic FFI (`secp256k1`, `sha2`, `sha1`, `ripemd` live behind `Crypto`/`ScriptCrypto` traits), disk/network I/O, clocks, mempool/relay policy, and branch selection.

## Usage
Callers supply an authenticated `UtxoView` and `Crypto`/`ScriptCrypto` implementation ([spec/mainnet.md](../../spec/mainnet.md)):

```rust,ignore
use subcoin_consensus::{Crypto, engine::ScriptCrypto, flags::Network};

// Core consensus traits implemented by `subcoin_crypto::ScriptVerifier`:
// - `Crypto::sha256d`
// - `ScriptCrypto::{sha256, sha1, ripemd160, verify_ecdsa, verify_schnorr, check_tweak, verify_batch}`
// Native block validation entry points live under `subcoin_consensus::native`, `precheck`, and `readset`.
```

All validation functions are pure and deterministic, returning `Result<_, Error>` without panicking on untrusted bytes.

## Safety & Verification
- `#![no_std]` (`alloc` when `not(subcoin_leaf)`) · `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** `subcoin-primitives`, `subcoin-script` (`default-features = false`; zero external deps, [boundaries.rs](../../tools/xtask/src/boundaries.rs)).
- **Verified:** strict Verus proofs across the `UTXO-001` slice and `42` native consensus leaf modules, 1-to-1 MIR erasure (`xtask erasure --scope leaf|native`), `48`-rule conformance suite, and Core `v31.0` mainnet differential replay.
- **Trusted boundary:** concrete hash/signature primitives (`TR-CRYPTO` in [trusted.csv](../../verification/trusted.csv)) and caller view authentication ([subcoin-chainstate](../chainstate/README.md), [subcoin-storage](../storage/README.md)).
