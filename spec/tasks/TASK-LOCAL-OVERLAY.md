# TASK-LOCAL-OVERLAY

Normative v1 rule function for parent-bound side-branch UTXO lookup and overlay rules. Pure, language-independent, not production Rust or a Bitcoin message, no host calls or mutations.

## Identity and Scope

- **Owner** `BranchView` (candidate coin view, `spec/protocol.md`, Subcoin guarantee, M1b-M3)
- **Status** Proposed (lookup projection, not authority)
- **Inputs** 22-byte `FMT-LOCAL-OVERLAY` v1 frame
- **Dependencies** None in seed (`consensus/codec`, validated `View` ancestry)
- **Evidence ID** `EV-LOCAL-OVERLAY`
- **Applicability** Mainnet (`00`), default regtest (`01`), no overrides
- **Core Pin** `C` Bitcoin Core v31.0 `6574cb40869b96b9ffc79c19dc8f4e467d60f321`
- **Core Locations** `C/src/validation.cpp#L2180-L2240`, `C/src/coins.cpp#L153-L180`, `C/src/validation.cpp#L2399-L2474`, `C/src/consensus/tx_verify.cpp#L74-L74`, `C/src/consensus/consensus.h#L19-L19`, `C/src/kernel/chainparams.cpp#L559-L600`, `coins_tests.cpp`
- **Activation** Mainnet and default regtest under `RulesId`. BIP68 side locks use ancestor MTP at `max(coin_height-1,0)`, or parent for same-block spends. Mainnet BIP30 skips exact `91842`/`91880` or matching BIP34 ancestor, resumes at `1983702`, with overwritten originals at `91722` and `91812`.
- **Exclusions** Valid lookup never implies historical or Script validity, mempool policy, or durability. Excludes regtest overrides, persistent speculative tables, cross-restart linearity, and BIP30 reverse compatibility before M4.

## Format FMT-LOCAL-OVERLAY

Deterministic v1 test frame, little-endian fixed widths, raw hashes, satoshi values, exact 22 bytes, no trailing bytes, hex tags.

- `0` `u8` `version` (`1`)
- `1` `u8` `network` (`0` mainnet, `1` default regtest)
- `2` `u8` `pinnedGenerationMatches` (`0`/`1`)
- `3` `u8` `overlay` (`0` unmapped, `1` tombstone, `2` present)
- `4` `u8` `base` (`0` unavailable, `1` absent, `2` present)
- `5` `u8` `ancestorMatches` (`0`/`1`)
- `6..14` `u64` `overlayValue` (`<=2100000000000000`, `0` if `overlay!=2`)
- `14..22` `u64` `baseValue` (`<=2100000000000000`, `0` if `base!=2`)

## Predicate and Effects

Pure mapping, zero side effects, separating dispatch (`01`), stale local view (`02`), and operational context (`03`) failures. Tag `04` (future time) is unused.

1. Length `!=22`, invalid envelope/bool/enum, value `>2100000000000000`, or nonzero value for kind `!=2` returns `01`.
2. `pinnedGenerationMatches==0` or `ancestorMatches==0` returns `02` (discard).
3. `overlay==1` returns `00 00` (tombstone).
4. `overlay==2` returns `00 01` + LE `u64` `overlayValue`.
5. `overlay==0`, `base==0` returns `03` (unavailable).
6. `overlay==0`, `base==1` returns `00 00`.
7. `overlay==0`, `base==2` returns `00 01` + LE `u64` `baseValue`.

## Normative Clauses

- `R-LOCAL-OVERLAY-01` Return `01` on malformed length, envelope, or domain before semantic checks.
- `R-LOCAL-OVERLAY-02` Return `02` on stale generation or ancestor mismatch, discarding speculative state.
- `R-LOCAL-OVERLAY-03` Derive branch view by before-image undo `A` to `P`, then forward replay `P` to `B`.
- `R-LOCAL-OVERLAY-04` Undo transactions and inputs in reverse checking after-images for exact inverse and atomic `Delta` `CommitPermit`.
- `R-LOCAL-OVERLAY-05` Treat overlay `Absent` as tombstone blocking base reads on positive, negative, and duplicate checks.
- `R-LOCAL-OVERLAY-06` Fall through to pinned base only for unmapped overlay keys.
- `R-LOCAL-OVERLAY-07` Apply same-block spends in order, reject reversed or duplicate spends, and never resurrect intermediate coins.
- `R-LOCAL-OVERLAY-08` Enforce coinbase maturity `>=100` and exclude unspendable outputs and genesis coinbase.
- `R-LOCAL-OVERLAY-09` Return `03` only on a required missing base lookup. For full reconstruction, ask for required missing undo or side bodies via sorted `Need` requests, never active fallback or fabricated invalidity.
- `R-LOCAL-OVERLAY-10` Use private cursor staging if either suffix exceeds 16 blocks or the RG-07 charge reaches 134217728 bytes. Rebase on a generation change.
- `R-LOCAL-OVERLAY-11` Use namespace `Rebuild` on missing undo, pruning, or when a suffix crosses an exact mainnet BIP30 repeat from TASK-COIN-30. Repeat 91842 replaces the output from 91812 and repeat 91880 replaces the output from 91722. Record those before-images. Never infer them from spend undo or treat the original heights alone as the repeat trigger.
- `R-LOCAL-OVERLAY-12` Isolate two validation handles from 32 query leases so readers see one committed generation, never staged or stale state.

## Field Examples

Examples assume `version=1` and `network=0` unless noted.

- Positive overlay `network=1, pinnedGenerationMatches=1, overlay=2, base=0, ancestorMatches=1, overlayValue=5000000000, baseValue=0` -> `00 01` + LE `u64(5000000000)`
- Positive tombstone `pinnedGenerationMatches=1, overlay=1, base=2, ancestorMatches=1, overlayValue=0, baseValue=5000000000` -> `00 00`
- Positive base `pinnedGenerationMatches=1, overlay=0, base=2, ancestorMatches=1, overlayValue=0, baseValue=1000` -> `00 01` + LE `u64(1000)`
- Negative dispatch `overlay=1, overlayValue=1` or length `23` -> `01`
- Negative stale `pinnedGenerationMatches=0, overlay=2, base=0, ancestorMatches=1, overlayValue=1000, baseValue=0` -> `02`
- Negative missing `pinnedGenerationMatches=1, overlay=0, base=0, ancestorMatches=1, overlayValue=0, baseValue=0` -> `03`

## Proof Obligations

- `EV-LOCAL-OVERLAY` (`U1`, `T1`) proves prefix lookup equals forward replay from `P` across undo, tombstones, same-block spends, and maturity `100`.
- Mutation checks fail on active-only reads, tombstone fall-through, or dropped generation guards.
- Time-lock tests check side vs active MTP across `A1`, `B1`, `B2`, `B3` against isolated `B` replay.
- Interruption and pruning tests check `Delta`/`Rebuild` parity, reader isolation, and one visit per block at 100 and 200 blocks.
