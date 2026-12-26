# subcoin-primitives

Pure `#![no_std]` (+ `alloc`) Bitcoin Core `v31.0` wire primitives, typed hashes, coins, `CompactSize` codec, activation/network flags, wire transactions, and abstract crypto traits.

## Scope
- **Owns:** `Hash`, `BlockHash`, `Txid`, `Wtxid`, `HexError`, `OutPoint`, `Coin`, `Change`, `Error`, `RulesId`, `Crypto`, `ScriptCrypto`, `Network`, `ScriptFlags`, genesis hash constants, `compact` (`CompactSize`), and `wiretx` (zero-copy transaction/block framing).
- **Out of scope:** Script execution ([subcoin-script](../script/README.md)), block/header consensus rules ([subcoin-consensus](../consensus/README.md)), concrete crypto FFI ([subcoin-crypto](../crypto/README.md)), and all I/O.

## Usage
```rust
use subcoin_primitives::BlockHash;

let genesis = "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f";
let hash = BlockHash::from_display_hex(genesis).unwrap();
assert_eq!(hash.to_string(), genesis);
```

## Safety & Verification
- `#![no_std]` (with `alloc`) · `#![forbid(unsafe_code)]` (workspace lint) · **Dependencies:** none ([boundaries.rs](../../tools/xtask/src/boundaries.rs)).
- **Verified:** Verus leaves + 1-to-1 MIR erasure (`xtask erasure --scope native`) on `compact.rs`, `tx_frame.rs`, and `flags.rs`; unit and doc tests.
- **Trusted boundary:** callers implementing `Crypto` and `ScriptCrypto` (`TR-CRYPTO` in [trusted.csv](../../verification/trusted.csv)).
