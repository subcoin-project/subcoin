# TASK-NET-324 v1

Normative language-independent rule-level function for deferred BIP-324 v2 transport isolation, not production Rust or a full Bitcoin message.

## Metadata

- Owner `TransportV2`, evidence `EV-NET-324`, tier `N1`, status `deferred (isolation required)`
- Role local outbound v1 P2P isolation, fallback interoperable v1 transport with network magic and standard `version`/`verack`
- Applicability `mainnet` and default `regtest`, no overrides, dependencies none identified in seed
- BIP `B/bip-0324.mediawiki` (`Specification`), status `Deployed`
- Core `C/src/net.cpp#L996-L1003` (`C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- Deployment context BIP-324 is deployed on mainnet and default regtest while local outbound v1 defers v2 qualification before advertising it

## Format FMT-NET-324

Test-only deterministic Contract v1 frame, little-endian fixed-width integers, raw hash bytes when present, exact length 4 bytes, no trailing bytes.

- `version` `u8` (`1`)
- `network` `u8` (`0` mainnet, `1` default regtest)
- `peerSupportsV2` `u8` (`0` or `1`)
- `localAdvertisedOrSelectedV2` `u8` (`0` or `1`)

## Rules and Precedence

- `R-NET-324-01` Pure function with no host calls, state changes, or other effects.
- `R-NET-324-02` Check envelope, length, and value domains before predicates, returning hex `01` on any violation.
- `R-NET-324-03` If `localAdvertisedOrSelectedV2 == 1`, return hex `02`.
- `R-NET-324-04` Otherwise return hex `00` alone, keeping v1 transport and standard `version`/`verack` even when the peer supports v2.
- `R-NET-324-05` Hex `03` (missing context) and `04` (future time) are unused here.
- `R-NET-324-06` Separate `01` (local dispatch/format) and `02` (operational isolation) from consensus failures, with no policy-to-consensus edge.

## Field Annotations

- Positive `peerSupportsV2=1, localAdvertisedOrSelectedV2=0` uses v1 transport with a v2-capable peer.
- Negative `peerSupportsV2=1, localAdvertisedOrSelectedV2=1` advertises or selects deferred v2 transport.

## Exclusions and Proof Obligations

- Excludes `NODE_P2P_V2` service advertisement, ElligatorSwift handshake, encrypted packet framing, v2-to-v1 probing, and wire framing.
- Proof obligations (`N1`) check format precedence, invariants, and fallback, and do not infer full historical validity from a valid projected operation.
- Compare the upstream path at C/src/protocol.h#L329-L330. This exclusion requires local fallback tests. No upstream feature-test coverage is claimed.
