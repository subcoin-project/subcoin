# Replay — `subcoin-replay`

## Purpose
Prove that replay from empty storage rebuilds the same canonical state, and that the cursor is exact.

## Preconditions
- Storage starts empty. No seed, no restore, no earlier run.
- Manifests and feeds are present, ordered, and read-only.
- One host, one storage directory, one run.

## Order
- Manifest order fixes feed order. Do not reorder feeds.
- Run one feed at a time. Do not overlap feeds.
- Consume each feed once, from the first record, to the declared end.

## Checkpoints
Two canonical namespaces carry the state:
- `subcoin/coins/1`
- `subcoin/delta/2`

Compare them lossless. Same records, same order, same fields. No missing record. No extra record. Compare content, not counts. A count match alone is not a pass. Run the comparison after each feed and after the last feed.

## EOF
- Each feed must end with an EOF result.
- EOF must land on the last record of that feed.
- An early EOF means truncated input.
- A late EOF means extra input after the declared end.
- Both cases are failures. Report them before you report a divergence.

## Divergence
A mismatch report names:
- the namespace, `subcoin/coins/1` or `subcoin/delta/2`;
- the first record index that differs;
- the expected record and the found record.

Work at that index. Do not skip ahead and do not re-run the whole feed to hide the fault. Fix, then replay the same feed again and compare both namespaces again.

## Restart cursor
Fresh mainnet archive runs (`subcoin-replay --chain mainnet`) buffer UTXOs in RAM (`meta.coins_synced = 0`) and flush them sorted into SQLite only after EOF (`coins_synced = 1`). An interrupted buffered run intentionally fails closed on reopen and must be restarted from a fresh empty directory.

Restart/resume cursor checks apply to already-flushed or write-through stores (`Replay::open`, `Replay::resume_mainnet`, or regtest fixture runs):
1. Stop the write-through or flushed replay at a known record. Record the cursor value.
2. Keep the same storage directory and the same manifest list.
3. Restart the replay. It must resume at the record after the cursor. It must not resume at the first record.
4. Compare the final state and the EOF result with the uninterrupted run. They must be identical.
5. If restart diverges, the fault is in the cursor write or in the resume read.

## Run A
Run A qualifies only when all of these hold:
- storage was empty at start;
- every feed ran once, in manifest order;
- every feed reached EOF on its last record;
- `subcoin/coins/1` and `subcoin/delta/2` both compared lossless;
- the final flushed store (`coins_synced = 1`) and separate restart-cursor/recovery checks (`B2` / `reopen`) pass.

## Why a seeded run cannot qualify Run A
Seeded storage already holds state. The run never builds state from nothing. It can hide a missing record and it can hide an extra record, because both already exist in the seed.

## Why an interrupted run cannot qualify Run A
An interruption splits the feed and repeats part of it. It can hide a cursor fault, because the repeated records overwrite the gap. It can also end short of the true EOF, so the end of feed stays unproven. Keep the interrupted run as cursor evidence only.

## Record
Keep these with the run: the manifest list and its order, the storage path, each cursor value, each EOF result, both namespace comparisons, and the divergence report if there was one.
