# subcoin-script

Pure `#![no_std]` (+ `alloc`) Bitcoin Core `v31.0` Script, SegWit v0 (BIP141/143/147), and Taproot/Tapscript (BIP340/341/342) virtual machine and sighash engine.

## Scope
- **Owns:** Script push/opcode decoding, stack/control-flow/arithmetic execution, `CScriptNum` sign-magnitude encoding, strict DER / low-S / signature opcode dispatch, `FindAndDelete` legacy sighash, BIP143 witness v0 sighash, BIP341/342 Taproot sighash and control-block verification, `SigOpCost` accounting, and BIP65/BIP112 timelock checks.
- **Out of scope:** block/header validation ([subcoin-consensus](../consensus/README.md)), concrete cryptographic FFI ([subcoin-crypto](../crypto/README.md)), UTXO storage, and policy/standardness flags.

## Usage
```rust
use subcoin_script::number::ScriptNum;

let n = ScriptNum::from_bytes(&[0x2a], true).unwrap();
assert_eq!(n.as_i64(), 42);
```

## Safety & Verification
- `#![no_std]` (with `alloc`) · `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** `subcoin-primitives` (`default-features = false`).
- **Verified:** strict Verus proofs + 1-to-1 MIR erasure (`xtask erasure --scope native`) across `27` script leaf modules, Core `v31.0` `script_tests`/`sighash`/`taproot` JSON vectors, and `SCR-*` conformance rules.
- **Trusted boundary:** concrete `ScriptCrypto` implementation supplied by caller (`TR-CRYPTO` in [trusted.csv](../../verification/trusted.csv)).
