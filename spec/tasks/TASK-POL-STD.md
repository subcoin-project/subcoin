# TASK-POL-STD v1

Normative language-independent rule-level function for relay policy isolation, not production Rust or a full Bitcoin message.

## Metadata

- Owner `PolicyIsolation`, evidence `EV-POL-STD`, tiers `B1 N1`, status `deferred (isolation required)`
- Role relay policy isolation with no policy-to-consensus edge, fallback consensus verdict governs block acceptance over standard `version`/`verack` v1 P2P
- Applicability `mainnet` and default `regtest`, no overrides, dependencies none identified in seed
- BIP no complete BIP used (relay-only policy)
- Core `C/src/policy/policy.cpp#L99-L123` (`C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- Deployment context relay-only standardness policy without consensus activation while local outbound v1 has no relay engine

## Format FMT-POL-STD

Test-only deterministic Contract v1 frame, little-endian fixed-width integers, raw hash bytes when present, exact length 4 bytes, no trailing bytes.

- `version` `u8` (`1`)
- `network` `u8` (`0` mainnet, `1` default regtest)
- `consensusValid` `u8` (`0` or `1`)
- `relayPolicyAccepts` `u8` (`0` or `1`)

## Rules and Precedence

- `R-POL-STD-01` Pure function with no host calls, state changes, or other effects.
- `R-POL-STD-02` Check envelope, length, and value domains before predicates, returning hex `01` on any violation.
- `R-POL-STD-03` Return hex `00` followed by `u8` `consensusValid` (2 bytes total) regardless of `relayPolicyAccepts`.
- `R-POL-STD-04` Invariant `relayPolicyAccepts` never flips `consensusValid`, preserving no policy-to-consensus edge.
- `R-POL-STD-05` Hex `02` (predicate failure), `03` (missing context), and `04` (future time) are unused here.
- `R-POL-STD-06` Separate `01` (local dispatch/format), relay policy objection (operational), and `consensusValid == 0` (consensus failure).

## Field Annotations

- Positive `consensusValid=1, relayPolicyAccepts=0` keeps consensus validity `1` despite a policy-only objection.
- Negative `consensusValid=0, relayPolicyAccepts=1` keeps consensus validity `0` despite policy acceptance.

## Exclusions and Proof Obligations

- Excludes mempool admission, `IsStandardTx` checks, fee or dust limits, datacarrier limits, and transaction relay.
- Proof obligations (`B1 N1`) check format precedence, policy invariance, and fallback, and do not infer full historical validity from a valid projected operation.
- Compare the upstream path at C/src/policy/policy.cpp#L99-L164. This exclusion requires local fallback tests. No upstream feature-test coverage is claimed.
