# TASK-COIN-30 BIP30 Output-Collision Gate

- **IDs** `TASK-COIN-30`, `COIN-30`, `FMT-COIN-30`, `EV-COIN-30`, `E30` (`E30-repeat`, `E30-alt`), `M2 native`, obligations `NoOverwrite`, `U1`, `B1`.
- **Ownership** Coin validation owns the rule predicate and `FMT-COIN-30`. Caller owns parent ancestry and UTXO projection.
- **Core Pin `C`** Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` at `C/src/validation.cpp#L2395-L2473`, `C/src/validation.cpp#L6208-L6218`, disconnect `C/src/validation.cpp#L2187-L2245`, params `C/src/kernel/chainparams.cpp#L89-L90` and `C/src/kernel/chainparams.cpp#L568-L569`.
- **BIP Pin `B`** `bitcoin/bips` `79c931ea252c154f3afee2e2ca2c174f329e97cc`, `B/bip-0030.mediawiki` Specification, status `Deployed`.

## Scope, Dependencies, and Exclusions

Applies to non-genesis block connection on mainnet (`00`) and default regtest (`01`) without overrides. Pure function with no host calls, state reads, or mutations. Depends on parent `BIP34Height` ancestry and exact parent UTXO `HaveCoin` checks across every candidate output projected into `anyLiveCollision`. Excludes disconnect, genesis height `0`, UTXO writes, timestamp gating, other networks, and custom regtest parameters. Do not infer full historical validity from a valid projected operation or a reconnected child. Context fields may be synthetic. A match on an unreachable tuple says nothing about ancestry validity.

## Deployment Context and Pinned Identities

BIP30 shifted from a post-March 15 2012 timestamp gate to all blocks except two grandfathered mainnet repeats (`C/src/validation.cpp#L2395-L2399`). Frame hashes use raw internal SHA256d order, the exact byte reversal of Core `uint256` display hex below.

- **Mainnet (`00`)** `BIP34Height` `227931`, `BIP34Hash` `000000000000024b89b42a942fe0d9fea3bb44ab7bd1b19115dd6a759c0808b8`.
- **Default regtest (`01`)** `BIP34Height` `1`, null `BIP34Hash` (32 zero bytes).
- **Repeats (`IsBIP30Repeat`)** `91842` `00000000000a4d0a398161ffc163c503763b1f4360639393e0e4c8e300e0caec` and `91880` `00000000000743f190a18c5577a3c2d2a1f610ae9601ac046a38084ccb7cd721`.
- **Originals (`IsBIP30Unspendable`, never exempt)** `91722` `00000000000271a2dc26e7667f8419f2e15416dc6955e5a6c6cdf3f2574dd08e` and `91812` `00000000000af0aed4792b1acee3d966af36cf5def14935db8de83d6f9306f2f`.
- **Re-enable limit** `BIP34_IMPLIES_BIP30_LIMIT` `1983702`.

## Wire Contract `FMT-COIN-30`

Fixed 72-byte little-endian request with no trailing bytes.

- `0..1` `version` (`u8`) `01`.
- `1..2` `network` (`u8`) `00` mainnet or `01` default regtest.
- `2..6` `height` (`u32` LE) in `1..=2147483647`.
- `6..38` `candidateHash` (32 bytes) raw candidate block hash.
- `38..39` `hasAncestor` (`u8`) `00` or `01`.
- `39..71` `bip34AncestorHash` (32 bytes) raw parent `BIP34Height` ancestor hash, all zeros when `hasAncestor=00`.
- `71..72` `anyLiveCollision` (`u8`) `00` or `01`.

Hex response tags with no other effects.

- **Local dispatch (`01`)** bad length, envelope, domain, non-zero hash with `hasAncestor=00`, or `hasAncestor=01` at `height <= BIP34Height`.
- **Operational (`03`)** `height > BIP34Height` with `hasAncestor=00`.
- **Consensus (`02`)** `enforce=01` with `anyLiveCollision=01` (`bad-txns-BIP30`).
- **Success (`00`)** `00` plus `u8` `enforce` (`00` skip, `01` enforce). Tag `04` unused.

## Normative Clauses and Precedence

- `R-COIN-30-01` Enforce precedence `01` dispatch before `03` missing context before `02` or `00` consensus.
- `R-COIN-30-02` Reject non-72-byte frames, invalid `version` or `network`, out-of-range `height`, non-boolean flags, or a nonzero ancestor hash paired with `hasAncestor=00`. Return `01`.
- `R-COIN-30-03` Require `hasAncestor=00` and all-zero `bip34AncestorHash` for `height <= BIP34Height`, else return `01`.
- `R-COIN-30-04` Require `hasAncestor=01` for `height > BIP34Height`, including `height >= 1983702`, else return `03`.
- `R-COIN-30-05` Set `isRepeat` true iff `(height, candidateHash)` matches either pinned repeat (`C/src/validation.cpp#L6208-L6212`), granting no height-only or original-block skip.
- `R-COIN-30-06` Set `bip34Match` true iff `hasAncestor=01` and `bip34AncestorHash == BIP34Hash` (`C/src/validation.cpp#L2459`), so non-zero regtest height-1 hashes never match null `BIP34Hash` and cause no accidental skip.
- `R-COIN-30-07` Compute `enforce` as `(!isRepeat && !bip34Match) || (height >= 1983702)` (`C/src/validation.cpp#L2399-L2464`), forcing checks from `1983702` upward.
- `R-COIN-30-08` Return `02` if `enforce=01` and `anyLiveCollision=01`, else return `00` plus `enforce`.
- `R-COIN-30-09` Keep forward replay authoritative and accept a reverse-path difference only for mainnet repeat disconnects `91842` (drops `91812` vout 0, 63,394 to 63,393) and `91880` (drops `91722` vout 0, 63,188 to 63,187), each 5,000,000,000 satoshis, since spend undo cannot restore overwritten live outputs.

## Proof obligation
Show the collision projection equals the disjunction of all live parent outpoints corresponding to candidate outputs. Validate both hashes from the candidate branch before using the shortcut. Prove the gate matches the pinned predicate for that input. Treat missing context as unavailable evidence. For a reverse crossing, reconstruct the exact clean parent by forward replay from an intact earlier state or leave the active generation unchanged and report unavailable.

## Field Annotation Examples

- **Positive skip** `network=00`, `height=91842`, `candidateHash=repeat-91842-raw`, `hasAncestor=00`, `bip34AncestorHash=zeros`, `anyLiveCollision=01` (grandfathered repeat accepts collision).
- **Positive post-limit** `network=00`, `height=1983702`, `candidateHash=any-raw`, `hasAncestor=01`, `bip34AncestorHash=mainnet-bip34-raw`, `anyLiveCollision=00` (forced enforcement despite `BIP34Hash` match).
- **Negative collision** `network=01`, `height=2`, `candidateHash=any-raw`, `hasAncestor=01`, `bip34AncestorHash=nonzero-regtest-h1-raw`, `anyLiveCollision=01` (regtest enforces against null `BIP34Hash`).
- **Negative framing** `network=00`, `height=227931`, `hasAncestor=01`, `bip34AncestorHash=mainnet-bip34-raw`, `anyLiveCollision=00` (ancestor forbidden at `height <= BIP34Height`).
