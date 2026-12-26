# TASK-COIN-VIEW UTXO View Spend, Create, and Undo

- **IDs** `TASK-COIN-VIEW`, `COIN-VIEW`, `FMT-COIN-VIEW`, `EV-COIN-VIEW`, `M1b subset / M2 native`, obligations `SpendUndo`, `U1`, `T1`.
- **Ownership** Coin view owns the insertion predicate, `FMT-COIN-VIEW`, and spend/undo semantics. Caller owns private overlay, tx order, `TASK-COIN-30` hash checks, and projection.
- **Core Pin `C`** Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321` at `C/src/validation.cpp#L1996-L2009`, `C/src/validation.cpp#L2146-L2172`, `C/src/validation.cpp#L2176-L2242`, `C/src/coins.cpp#L89-L170`, `C/src/script/script.h#L563-L566`. See `C/src/script/script.h#L40-L40`, `C/src/script/script.h#L111-L111`, `C/src/validation.cpp#L2334-L2339`.
- **Activation** No complete BIP used. Active from height `1` on mainnet (`00`) and default regtest (`01`) without overrides across all outputs except genesis reward and unspendables.

## Scope, Dependencies, and Exclusions

Pure rule with no host calls, reads, or mutations. Depends on `TASK-COIN-30` overwrite authority and caller-verified UTXO views. Excludes genesis `0`, script, value, maturity, persistence, mempool, other networks, and custom regtest params. Do not infer full historical validity from a valid projected operation.

## Conceptual Spend, Create, and Undo Semantics

Connect and disconnect run atomically in a private overlay over parent state, discarding changes on failure without changing the active generation.

Connect processes txs in block order (`C/src/validation.cpp#L1996-L2009`). Non-coinbase inputs spend first via `SpendCoin` (`C/src/coins.cpp#L153-L170`) into `txundo.vprevout`, then spendable outputs insert via `AddCoins` (`C/src/coins.cpp#L89-L151`), skipping unspendables (`C/src/script/script.h#L563-L566`). Immediate overlay writes enable same-block spends. Spending a `FRESH` coin erases it, while re-adding over `DIRTY` spent clears `FRESH` so spentness flushes (`C/src/coins.cpp#L95-L114`). Missing backing state means unavailable, never absent. Live overwrite requires `TASK-COIN-30` at mainnet `91842` or `91880`.

Disconnect reverses tx order (`C/src/validation.cpp#L2176-L2242`), removing spendable outputs while verifying `CTxOut`, height, and coinbase flag (mismatches clear `fClean` unless BIP30 coinbase exception), then restoring non-coinbase inputs in reverse via `ApplyTxInUndo` (`C/src/validation.cpp#L2146-L2172`). Legacy height `0` copies sibling metadata or returns `DISCONNECT_FAILED`. Live-outpoint restore marks `DISCONNECT_UNCLEAN` and overwrites. Reversing `91842` or `91880` requires forward reconstruction from an intact snapshot or aborting unchanged.

## Wire Contract `FMT-COIN-VIEW` and Caller Mapping

Little-endian frame projecting one insertion after spends, exact length `11+scriptLen` bytes, no trailing bytes.

- `0..1` `version` (`u8`) `01`.
- `1..2` `network` (`u8`) `00` mainnet or `01` default regtest.
- `2..6` `height` (`u32` LE) `1..=2147483647`.
- `6..7` `coinbase` (`u8`) `00` or `01`.
- `7..8` `occupied` (`u8`) `00` or `01`.
- `8..9` `overwriteAuthorized` (`u8`) `00` or `01`.
- `9..11` `scriptLen` (`u16` LE) `0..=10001`.
- `11..11+scriptLen` `scriptPubKey` raw bytes.

Caller mapping. Apply prior txs and current spends in the private view first. Set `occupied` from authoritative lookup (missing aborts operationally). Set `overwriteAuthorized=01` only for coinbase after `TASK-COIN-30` confirms an exact pinned mainnet repeat hash at `91842` or `91880`, never height alone or `BIP34Hash` skip.

Hex responses with no other effects.

- **Local dispatch (`01`)** bad length, envelope, or domain.
- **Collision (`02`)** spendable occupied without authorization. Only the separate parent-view BIP30 check establishes a consensus rejection. An unexpected collision under a skipped check stops activation for reconciliation. Never infer block invalidity from a local insertion failure.
- **Operational (`03`)** spendable occupied authorized with invalid caller context.
- **Success (`00`)** `00 00` skip, `00 01` insert, `00 02` replace. Tag `04` unused.

## Normative Clauses and Precedence

- `R-COIN-VIEW-01` Enforce precedence `01`, `00 00`, `02`, `03`, `00 02`, `00 01`.
- `R-COIN-VIEW-02` Return `01` if `length<11`, `version!=01`, `network` outside `{00,01}`, `height` outside `1..=2147483647`, non-boolean flag, `scriptLen>10001`, or `length!=11+scriptLen`.
- `R-COIN-VIEW-03` Return `00 00` iff unspendable (`(scriptLen>0 && scriptPubKey[0]==0x6a) || scriptLen>10000`).
- `R-COIN-VIEW-04` Return `02` if spendable, `occupied=01`, and `overwriteAuthorized=00`.
- `R-COIN-VIEW-05` Return `03` if spendable, `occupied=01`, `overwriteAuthorized=01`, and any of (`coinbase=00`, `network!=00`, `height` outside `{91842,91880}`).
- `R-COIN-VIEW-06` Return `00 02` if spendable mainnet coinbase, `occupied=01`, `overwriteAuthorized=01`, and `height` in `{91842,91880}`.
- `R-COIN-VIEW-07` Return `00 01` if spendable and `occupied=00`.
- `R-COIN-VIEW-08` Keep connect/disconnect atomic in a private overlay, treat missing state as unavailable, and recover `91842`/`91880` disconnects via forward reconstruction.

## Proof Obligations

Prove `SpendUndo`, `U1`, and `T1`. Show clean connect-disconnect identity, `FRESH`/`DIRTY` flush equivalence for same-block spends, authoritative post-spend `occupied` projection, and `overwriteAuthorized=01` gated solely on exact pinned mainnet repeat hashes in `TASK-COIN-30`.

## Field Annotation Examples

- **Positive insert** `network=00`, `height=100`, `coinbase=00`, `occupied=00`, `overwriteAuthorized=00`, `scriptLen=0` (empty script inserts).
- **Positive skip** `network=01`, `height=1`, `coinbase=01`, `occupied=01`, `overwriteAuthorized=00`, `scriptLen=1`, `scriptPubKey=6a` (`OP_RETURN` skipped).
- **Positive replace** `network=00`, `height=91842`, `coinbase=01`, `occupied=01`, `overwriteAuthorized=01`, `scriptLen=1`, `scriptPubKey=51` (authorized repeat).
- **Negative collision** `network=00`, `height=500000`, `coinbase=00`, `occupied=01`, `overwriteAuthorized=00`, `scriptLen=1`, `scriptPubKey=51` (unauthorized overwrite).
- **Negative context** `network=01`, `height=91842`, `coinbase=01`, `occupied=01`, `overwriteAuthorized=01`, `scriptLen=1`, `scriptPubKey=51` (regtest context invalid).

For longer scripts the caller can skip insertion directly. The 10,001-byte limit is a test boundary. The Core AddCoin comparison uses the supplied cache overwrite parameter only. Core AddCoins permits coinbase replacement at the cache layer. Enforce BIP30 before the block, even for an output skipped by AddCoin. The stricter local overwrite guard assumes no unrelated post-BIP34 collision. Demonstrate reachability equivalence or retain the operational stop.
