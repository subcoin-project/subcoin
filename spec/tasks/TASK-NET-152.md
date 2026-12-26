# TASK-NET-152 v1

Normative language-independent rule-level function for deferred compact block isolation, not production Rust or a full Bitcoin message.

## Metadata

- Owner `CompactRelay`, evidence `EV-NET-152`, tier `N1`, status `deferred (isolation required)`
- Role local outbound v1 P2P isolation, fallback ordinary full witness blocks over `version`/`verack`, `getheaders`/`headers`, `inv`, and `getdata`
- Applicability `mainnet` and default `regtest`, no overrides, dependencies none identified in seed
- BIP `B/bip-0152.mediawiki` (`Specification for version 1`), status `Deployed`
- Core `C/src/net_processing.cpp#L3907-L3923` (`C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- Deployment context BIP-152 is deployed on mainnet and default regtest while local outbound v1 defers compact reconstruction

## Format FMT-NET-152

Test-only deterministic Contract v1 frame, little-endian fixed-width integers, raw hash bytes when present, exact length 4 bytes, no trailing bytes.

- `version` `u8` (`1`)
- `network` `u8` (`0` mainnet, `1` default regtest)
- `compactOfferReceived` `u8` (`0` or `1`)
- `compactPathSelected` `u8` (`0` or `1`)

## Rules and Precedence

- `R-NET-152-01` Pure function with no host calls, state changes, or other effects.
- `R-NET-152-02` Check envelope, length, and value domains before predicates, returning hex `01` on any violation.
- `R-NET-152-03` If `compactPathSelected == 1`, return hex `02`.
- `R-NET-152-04` Otherwise return hex `00` alone, ignoring compact offers and using ordinary full witness blocks after `version`/`verack`.
- `R-NET-152-05` Hex `03` (missing context) and `04` (future time) are unused here.
- `R-NET-152-06` Separate `01` (local dispatch/format) and `02` (operational isolation) from consensus failures, with no policy-to-consensus edge.

## Field Annotations

- Positive `compactOfferReceived=1, compactPathSelected=0` ignores peer offer on ordinary full blocks.
- Negative `compactOfferReceived=1, compactPathSelected=1` selects deferred compact relay.

## Exclusions and Proof Obligations

- Excludes `sendcmpct`, `cmpctblock`, `getblocktxn`, `blocktxn`, reconstruction, and wire framing.
- Proof obligations (`N1`) check format precedence, invariants, and fallback, and do not infer full historical validity from a valid projected operation.
- Compare the upstream path at C/src/net_processing.cpp#L3874-L3877. This exclusion requires local fallback tests. No upstream feature-test coverage is claimed.
