# TASK-LOCAL-SEL v1

## Metadata

- **Rule ID** `LOCAL-SEL` (Subcoin guarantee v1, proposed, M1b–M3, `spec/protocol.md` `ChooseActivate`)
- **Owner** Chainstate. Storage rechecks authorization before writing.
- **Inputs** Pure deterministic `FMT-LOCAL-SEL` frame of candidate tips under one `RulesId`
- **Dependencies** Checked `u256` chainwork (`C/src/chain.cpp#L121-L134`, never advertised work), validated ancestry, parent state identity, generation checks, atomic commit
- **Evidence ID** `EV-LOCAL-SEL`
- **Proof obligations** `F1`, `C1` (maximal eligible chainwork, deterministic tie policy, valid ancestry, strict lead lag, stale plan rejection, atomic reorg, no height-only selection)
- **Applicability and activation** Mainnet (`00`) and default regtest (`01`), no overrides, active from genesis under one `RulesId` (network, genesis, deployments, exceptions, validation version) with per-parent deployment state derived beforehand
- **Exclusions** Valid projection never implies full historical validity. Consensus, storage, P2P, and RPC never choose branches. BIP30 reverse-crossing compatibility withheld before M4.
- **Core reference** `C` pinned at Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`. `FindMostWorkChain` at `C/src/validation.cpp#L3145-L3186`. `CBlockIndexWorkComparator` at `C/src/node/blockstorage.cpp#L174-L192`. Tests `C/src/test/validation_block_tests.cpp#L157-L162` (signals ordering, not a tie-policy oracle). Status proposed, intentional tie-order policy difference (Core uses `nSequenceId` then pointer address, Subcoin keeps incumbent then lowest raw hash).

## FMT-LOCAL-SEL

Contract v1 test-only deterministic frame, little-endian fixed-width numbers, raw consensus-order hashes, pure, no host calls, no state mutations, no trailing bytes.

- **Input** `version` (`u8`, `01`), `network` (`u8`, `00` mainnet or `01` default regtest), `count` (`u8`, `1..64`), then `count` 65-byte records (exact length `3 + 65 * count`).
- **Record** `hash` (32 raw bytes, unique), `chainwork` (`u256` LE, `> 0`), `state` (`u8`, `0` eligible, `1` same rules valid header missing material, `2` excluded). Record 0 is incumbent and must be `state 0`.
- **Output** Hex tag first. Success `00`, zero-based `winner_index` (`u8`), `lag` (`u8`, `01` if any `state 1` has strictly greater `chainwork` than winner, else `00`). Frame error returns only `01`.
- **Precedence and boundaries** Check envelope and domains (`01`) first, then filter `state 0`, maximize `u256` `chainwork`, keep record 0 on ties, pick lexicographically lowest 32-byte hash in consensus byte order, then compute `lag`. `count 1` yields `00 00 00`. Equal `state 1` or any `state 2` never sets `lag`.
- **Failure effects** `01` local dispatch or frame error (bad version, network, count, length, trailing bytes, zero work, `state > 2`, non-eligible record 0, duplicate hash). `02` consensus rejection (unemitted here since eligible record 0 guarantees a winner, excludes branch under `RulesId` in chainstate). `03` operational missing context (unemitted here, represented by `state 1`). `04` operational future time (unemitted here, deferred in chainstate).

## Normative Clauses

- `R-LOCAL-SEL-01` Reject any invalid version, network, `count` outside `1..64`, bad length, zero `chainwork`, `state > 2`, non-eligible record 0, or duplicate hash with `01` only.
- `R-LOCAL-SEL-02` Choose the `state 0` record with maximum `u256` `chainwork`, keeping record 0 on ties and otherwise choosing the lexicographically lowest 32-byte raw hash.
- `R-LOCAL-SEL-03` Set `lag` to `01` iff a `state 1` record has strictly more `chainwork` than the winner, ignoring equal work and `state 2`.
- `R-LOCAL-SEL-04` Never mark `state 1` missing-material chains permanently invalid, schedule missing bodies in descending chainwork with a fair per-peer limit, and retry bad deliveries from another peer.
- `R-LOCAL-SEL-05` Return `Keep`, `Switch` (common ancestor, ordered disconnects and connects), or `Wait` from the selector, and allow only the serialized chainstate driver to issue serialized commit permits for a still-current `Switch`.
- `R-LOCAL-SEL-06` Recheck eligibility, expected generation, and proposed ancestor after every async step, queue competing bodies during pending publication, reject stale plans even if an old tip recurs, and commit one atomic generation with no intermediate announced tip.

## Field Examples

- **Positive** `01` (v1) `00` (mainnet) `02` (count) rec0 `hash0` `work0` `00` (eligible incumbent) rec1 `hash1` `work1` `01` (missing material) yields `00` (ok) `winner_index` `lag`.
- **Negative** `01` (v1) `00` (mainnet) `01` (count) rec0 `hash0` `work0` `01` (non-eligible incumbent) yields `01` (frame dispatch error).
