# TASK-SCR-340 BIP340 Schnorr Verification

Normative rule function for individual BIP340 verification of a 32-byte Bitcoin sighash using an established `secp256k1` verification library call as a trusted executable primitive. Language-independent, not production Rust or a full Bitcoin message.

## Metadata

| Field | Value |
| --- | --- |
| Task / Evidence | `TASK-SCR-340` / `SCR-340` (`consensus`, `M2 native`, `S1`, `SchnorrInput`) / `EV-SCR-340` (`primitive trusted`) |
| Spec / Status | `B/bip-0340.mediawiki` `Verification` / `Deployed` on `mainnet` and default `regtest` (no overrides) |
| Core Pin / Ref | `C` Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` / `C/src/pubkey.cpp#L236-L242` (`VerifySchnorr`) |
| Caller Refs | `C/src/script/interpreter.cpp#L1686-L1689`, `C/src/script/interpreter.cpp#L1717-L1742`, `C/src/script/interpreter.cpp#L1960-L1965` |
| Scope / Deps | Trusted verification primitive. SCR-341 and SCR-342 callers must establish applicable flags, reachability and digest. |
| Ownership | Task owns rule contract. Callers own flags and sighash prep. |

## FMT-SCR-340 Contract v1 Frame

Test-only deterministic v1 frame (little endian fixed-width integers, raw hashes, no trailing bytes, exact 130 bytes).

| Offset | Width | Field | Domain |
| --- | --- | --- | --- |
| 0 | 1 | `version` | `u8` `0x01` only |
| 1 | 1 | `network` | `u8` `0x00` `mainnet` or `0x01` default `regtest` |
| 2 | 32 | `pk` | X-only public key bytes |
| 34 | 32 | `msg` | raw digest as passed to Core `msg.begin()`, no reversal |
| 66 | 64 | `sig` | signature bytes (`r` in `0..32`, `s` in `32..64`) |

Output is one hex status byte with no payload. `00` valid, `01` invalid envelope/length/domain, `02` invalid `pk` or signature, `03` reserved missing context (unused), `04` reserved future time (unused).

## Normative Clauses and Precedence

Evaluate in order. First failure stops with no other effects.

- `R-SCR-340-01` Return `01` before calling `secp256k1` if length != 130, `version != 0x01`, or `network` not in `{0x00, 0x01}`.
- `R-SCR-340-02` Pass raw `pk`, 32-byte `msg` (no reversal), and 64-byte `sig` to trusted `secp256k1`.
- `R-SCR-340-03` Parse `P = lift_x(int(pk))` via `secp256k1_xonly_pubkey_parse`, returning `02` on failure.
- `R-SCR-340-04` Require `r = int(sig[0..32]) < p` and `s = int(sig[32..64]) < n`, else `02`.
- `R-SCR-340-05` Compute `e = int(hash_BIP0340/challenge(bytes(r) || bytes(P) || msg)) mod n` and `R = s*G - e*P` via `secp256k1_schnorrsig_verify`.
- `R-SCR-340-06` Return `00` iff `R` is not infinite, `y(R)` is even, and `x(R) == r`, else `02`.
- `R-SCR-340-07` Treat `network` `0x00` and `0x01` identically.
- `R-SCR-340-08` Pure deterministic rule with no host calls, state changes, or secret material.

## Boundaries, Invariants, and Failures

- Scope covers only the reached `XOnlyPubKey` `VerifySchnorr` call.
- Exclusions cover 65th sighash byte, empty Tapscript signature handling, sighash calculation, key tweaking, caller flags (`F16` and `FTR` deferred to `SCR-FLAGS`), batching, signing, keys, private material, and production code.
- Activation assumes Taproot deployed on `mainnet` or default `regtest` (no overrides). Output `00` never implies full historical script, transaction, or chain validity.
- Invariants guarantee determinism, no panics on malformed bytes, and raw digest order.
- Failures separate local dispatch (`01`), consensus predicate (`02`), and operational faults (broken `secp256k1` context outside this contract must abort, never emit `00` or `02`).

## Field Annotation Examples

- Positive sets `version=0x01`, `network=0x00`, valid 32-byte `pk`, signed raw 32-byte `msg`, matching 64-byte `sig` -> `00`.
- Negative toggles bit 0 of `msg[0]` in public vector 1 -> `02`.
- Dispatch failure passes 65 signature bytes (131 total) or `network=0x02` -> `01`.

## Proof Obligations

- Envelope checks return `01` on bad version, bad network, short input, or trailing bytes before invoking `secp256k1`.
- Require parity of `00`/`02` with Core `VerifySchnorr` and BIP340 public cases 0–14 from `B/bip-0340/test-vectors.csv` across bad `pk`, `r >= p`, `s >= n`, odd `y(R)`, infinite `R`, and altered `msg`.
- Reversing only the 32 message bytes leaves BIP340 vector 0 unchanged (`00`). For public vector 1 the same operation gives a different message and the reference returns `02`. Apply both checks under each network tag. Other inputs require independent verification.
