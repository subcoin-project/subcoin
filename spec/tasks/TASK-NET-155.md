# TASK-NET-155 v1

Normative language-independent rule-level function for deferred `sendaddrv2` and address discovery isolation, not production Rust or a full Bitcoin message.

## Metadata

- Owner `AddressRelay`, evidence `EV-NET-155`, tier `N1`, status `deferred (isolation required)`
- Role local outbound v1 P2P isolation, fallback configured peers only over standard `version`/`verack` without unsolicited address dialing
- Applicability `mainnet` and default `regtest`, no overrides, dependencies none identified in seed
- BIP `B/bip-0155.mediawiki` (`Specification`), status `Deployed`
- Core `C/src/net_processing.cpp#L3723-L3726` and `C/src/net_processing.cpp#L3948-L3958` (`C` fixed at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`)
- Deployment context BIP-155 is deployed on mainnet and default regtest while local outbound v1 defers address discovery

## Format FMT-NET-155

Test-only deterministic Contract v1 frame, little-endian fixed-width integers, raw hash bytes when present, exact length 4 bytes, no trailing bytes.

- `version` `u8` (`1`)
- `network` `u8` (`0` mainnet, `1` default regtest)
- `sendaddrv2Received` `u8` (`0` or `1`)
- `addressUsedForDial` `u8` (`0` or `1`)

## Rules and Precedence

- `R-NET-155-01` Pure function with no host calls, state changes, or other effects.
- `R-NET-155-02` Check envelope, length, and value domains before predicates, returning hex `01` on any violation.
- `R-NET-155-03` If `addressUsedForDial == 1`, return hex `02`.
- `R-NET-155-04` Otherwise return hex `00` alone, ignoring `sendaddrv2` offers and keeping configured peers after standard `version`/`verack`.
- `R-NET-155-05` Hex `03` (missing context) and `04` (future time) are unused here.
- `R-NET-155-06` Separate `01` (local dispatch/format) and `02` (operational isolation) from consensus failures, with no policy-to-consensus edge.

## Field Annotations

- Positive `sendaddrv2Received=1, addressUsedForDial=0` ignores unsolicited addresses and dials only configured peers.
- Negative `sendaddrv2Received=1, addressUsedForDial=1` dials an unsolicited peer address while deferred.

## Exclusions and Proof Obligations

- Excludes `sendaddrv2` emission, `addrv2` parsing or relay, peer discovery, address-book dialing, and wire framing.
- Proof obligations (`N1`) check format precedence, invariants, and fallback, and do not infer full historical validity from a valid projected operation.
- Compare the upstream path at C/src/net_processing.cpp#L4028-L4036. This exclusion requires local fallback tests. No upstream feature-test coverage is claimed.
