# Observable Behavior and Conformance Contract for UTXO-001

## Scope and ownership

This document defines the external observation boundary, trusted stream shim contract `BND-U1`, conformance runner contract, Bitcoin Core `v31.0` differential translation boundary, and M0a exit checks for `UTXO-001`. Logical ownership splits across `coin-validator` (pure decision), `stream-shim` (process I/O boundary), `conformance-runner` (harness execution), and `differential-harness` (Core comparison). Traceability links to `spec/protocol.md`, `spec/formats/FMT-U1.md`, `spec/errors.csv`, `spec/obligations.csv`, and `spec/references/pins.csv`. Expected evidence ID is `EV-U1-FRAME`.

## Observable boundary for UTXO-001

A candidate binary implementing `UTXO-001` has exactly four observable channels.

1. Standard input delivers one finite binary file with EOF immediately after its last byte.
2. Standard output receives exactly `65` canonical bytes formatted per `FMT-U1` on every completed decision, including rule rejections `status 1` through `7`.
3. Process exit status is `0` on every completed decision and nonzero on host I/O failure.
4. Standard error may receive human-readable diagnostics only and is non-normative.

No file creation, file modification, network call, IPC, or other host side effect is permitted. The isolated working directory given to each execution must remain empty.

## Stream shim boundary BND-U1

Both implementation verification and harness testing treat the stream shim as the explicit boundary between the host OS and the proved pure total function `decide(Bytes_{0..=45}) -> Bytes_{65}`.

1. The process always receives a finite input file and never an interactive stream.
2. The shim reads from standard input into a 45-byte buffer until EOF or `45` bytes have been read, whichever occurs first.
3. Any short read before EOF must continue reading until either `45` bytes are accumulated or EOF is reached.
4. The shim passes the accumulated prefix of length `0` through `45` unchanged to `decide`.
5. A prefix of exact length `45` always yields status `1` followed by `64` zero bytes, regardless of any unread trailing bytes in the underlying file.
6. Prefix projection preservation requires proving that for every finite byte string `x` with `len(x) >= 45`, `decide(prefix(x, 45))` produces the malformed canonical verdict while inspecting at most `45` bytes.
7. The shim writes all `65` returned bytes to standard output (completing short writes) and exits `0`.
8. Discard all output on a failed run, including a partial write. Any read error or write error fails the run with a nonzero exit code and optional stderr diagnostics. An I/O error must never be converted into a status-1 or status-4 canonical output.

Independent shim verification must exercise split reads, extra bytes (`45` bytes and more than `45` bytes), premature EOF (fewer than `44` bytes), and stdout write failure.

## Runner contract

Conformance execution uses an immutable offline bundle whose files are hashed with SHA-256, sorted by ASCII path, and bound by an authenticated manifest digest. Conformance byte files, `conformance/cases.csv`, and the hash-pinned manifest are separate from the blinded contract.

For every deterministic case such as `UTXO-001`, the runner enforces all of the following rules.

1. Reject any unknown contract version or schema version before dispatch (`ERR-RUNNER-DISPATCH`).
2. Verify the fixture SHA-256 digest against the manifest before execution and reject any mismatch before dispatch.
3. Provide an isolated empty working directory per case.
4. Supply exactly one binary input file on standard input with EOF after its last byte.
5. Fail the case on nonzero exit, signal termination, fewer than `65` stdout bytes, more than `65` stdout bytes, or any unexpected working-directory effect.
6. On every status-0 output, independently decode the emitted `result_view` and `undo_view` bytes and verify that `undo(result_view, undo_view)` reconstructs the exact parent view from the input bytes. This check supplements and never replaces the implementation's internal proof of `U1`.
7. Record per case the expected bytes, actual bytes, exact byte equality result, runner version, execution duration, candidate identity, and raw stderr diagnostics digest.

For future concurrent tasks (pending M0b), the runner contract supplies a finite ordered event tape, explicit nondeterministic choices, and a predicate over permitted histories, failing any extra effect or unlinearizable history. `UTXO-001` has zero nondeterminism and does not use event tapes.

## Core translation boundary

Pinned differential reference is Bitcoin Core `refs/tags/v31.0` (tag object `84b62e1e8dbc9bbb393d0cb50c863b161b378f35`, commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`). Source hashes and ABI bounds are recorded in `spec/references/pins.csv` and `spec/assumptions.csv`.

### Eligibility preconditions

Before constructing a Core comparison case from a `FMT-U1` input, all four preconditions must hold.

1. The input frame is well-formed under `FMT-U1` (`status != 1`).
2. `spend_height <= 2147483647` (Core `CheckTxInputs` signed `int` spend height on the reference target, `src/consensus/tx_verify.cpp` line 164).
3. Every present coin in the parent view satisfies `creation_height <= 2147483647` (Core 31-bit birth height, `src/coins.h` line 44).
4. `total_output_amount <= 9223372036854775807` (Core signed 64-bit `CAmount`, `src/consensus/amount.h` line 12).

Malformed frames and inputs exceeding any Core representability bound are local-only. Never narrow, clamp, cast, or reinterpret an ineligible input to force a Core comparison.

### Translation construction

For an eligible input, build an isolated Core test coin view and one non-coinbase transaction.

1. Populate the isolated coin view with each present parent slot without applying spends. Slot `0` maps to outpoint `(txid = 0x11*32, vout = 0)` and slot `1` maps to `(txid = 0x22*32, vout = 0)` in consensus byte order, each with `scriptPubKey = 0x51` (`OP_TRUE`), `nValue = amount`, `nHeight = creation_height`, and `fCoinBase = (coinbase == 1)`.
2. Construct a version `1` transaction with `nLockTime = 0`.
3. Add `input_count` inputs in exact `keys` spend order referencing the mapped outpoints, each with empty `scriptSig`, empty witness, and final sequence `0xffffffff`.
4. Add exactly one output with `nValue = total_output_amount` and `scriptPubKey = 0x51` (`OP_TRUE`).

### Execution order and comparison rules

1. Run `CheckTransaction` (`src/consensus/tx_check.cpp` lines 10-60) first.
2. Run `CheckTxInputs` (`src/consensus/tx_verify.cpp` lines 164-214) only if `CheckTransaction` succeeds.
3. On status `0`, compare both Core acceptance and exact fee equality. Do not compare the projected post-spend two-slot view against a complete post-transaction UTXO set because `UTXO-001` does not insert the newly created output (for example, spending both slots leaves two empty projected slots).
4. On single-error eligible rejections (`status 2` through `7`), compare rejection at the corresponding Core boundary (`CheckTransaction` for `2` and `3`, `CheckTxInputs` for `4`, `5`, `6`, and `7`).
5. On mixed-error eligible rejections (such as repeated keys combined with `total_output_amount > MAX_MONEY`), compare overall rejection only. Core does not define `FMT-U1`, local status codes, local undo encoding, or `DEC-U1` mixed-error priority, and Core checks output range before duplicate inputs.
6. Separate block-level fixtures are required for reachable coinbase maturity coverage under `TX-MAT` (pending M0b). Never infer general consensus compatibility from the local `UTXO-001` runner alone.

## Conformance coverage requirements

Expected vector answers and binary fixture files are intentionally omitted from this neutral spec slice and delivered in the separate conformance freeze. The M0a conformance suite for `UTXO-001` must cover all categories below across `mainnet` and `default regtest`, plus at least one withheld blind-check boundary case whose answer is never distributed with the neutral bundle.

1. Positive valid spends of one slot and two slots, including zero fee, positive fee, `amount = 0`, `output = 0`, `amount = MAX_MONEY`, `spend_height = 0`, `creation_height = 0`, and key orders `[0, 1]` and `[1, 0]`.
2. Coinbase maturity boundaries at exact delta `99` (reject `status 5`), exact delta `100` (accept `status 0`), and reversed key order where the second key is an immature coinbase.
3. Single-error negative cases for every status `1` through `7`, including truncations (`0`, `1`, `43` bytes), excess lengths (`45` and `> 45` bytes), wrong version byte, invalid `input_count` (`0`, `3`), invalid key bytes, invalid `key_1` padding when `input_count = 1`, invalid `presence` or `coinbase` flags, non-zero bytes in an absent slot, present `amount = MAX_MONEY + 1`, present `creation_height > spend_height`, repeated keys `[0, 0]` and `[1, 1]`, `total_output_amount = MAX_MONEY + 1`, missing requested slot, input sum exceeding `MAX_MONEY`, and output exceeding input sum.
4. Maximum integer width and Core-ineligible local-only boundary cases (`spend_height > 2147483647`, `creation_height > 2147483647`, `spend_height = 4294967295`, `total_output_amount > 9223372036854775807`, `total_output_amount = 18446744073709551615`).
5. Mixed-error precedence cases verifying strict ordering across adjacent and non-adjacent checks (such as malformed plus repeated keys, repeated keys plus `output > MAX_MONEY`, repeated keys plus missing slot, `output > MAX_MONEY` plus missing slot, missing slot plus immature coinbase, immature coinbase plus input sum over limit, sum and output both above the limit, which must return status 3).
6. Trusted stream shim verification cases covering split reads, extra trailing bytes, premature EOF, and write failure.

## Exit criteria for M0a and M0b

M0a applies steps 1 through 3 below to the closed `UTXO-001` domain only and unlocks M1a and M0b together. Full behavioral coverage through M4 requires M0b before M1b may start.

1. Completeness audit counts zero missing cases, zero orphan IDs, zero circular task dependencies, zero unclassified reference branches in required scope, zero incomplete rows, and zero unresolved semantic differences. Remaining task families outside `UTXO-001` are explicitly recorded as pending M0b.
2. Fixture integrity and mutation checks verify every file SHA-256 hash and verify that removing one rule edge, altering one byte, and omitting one failure effect in separate copies causes the checks to fail all three copies.
3. Blind neutral-bundle reconstruction gives a fresh implementer only the neutral contract bundle and requires exact reconstruction of the seed cases and one withheld boundary case per task family with zero unresolved questions. Any contract clarification requires amending the contract and repeating the check with fresh withheld cases.
