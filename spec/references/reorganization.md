# Local reorganization and publication

Subcoin guarantee for mainnet and default regtest. Chainstate chooses and authorizes. Storage pins views and implements durable effects. No peer, fixture field or worker result grants authority. The local tie rule differs from Core v31.0 at `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, src/node/blockstorage.cpp L174–192 and src/validation.cpp L3145–3186. Core uses sequence then pointer to break equal work. Use the frame encodings in TASK-LOCAL-SEL, AUTH, OVERLAY, PUB and REC only for testing their respective projections.

## RG-01 · Open and reconcile

Before accepting new work, fence writers and verify network, schema, base, ancestry, active state, undo coverage and request journal. On inconsistent durable data return unavailable. Resolve outstanding requests under RG-10 before lifting the fence. Bind every job and callback to this boot, request, digest, rules, generation and parent. Discard late or unrelated callbacks. Never clear pending based on a timeout.

## RG-02 · Select

Derive the eligible set from fully validated chains under one RulesId. Require verified ancestry and checked cumulative header work. A better header chain awaiting bodies remains pending. Exclude invalid ancestry. Never trust advertised work, eligibility or height. Select maximum work, keep the incumbent on equal work, otherwise use the smallest raw tip hash lexicographically. The test frame has 1–64 tips including the incumbent. Never truncate the real candidate set to fit it. Set lag when an incomplete valid header chain strictly beats the selected work. Request missing bodies in descending work order with per-peer fairness, including when keeping the incumbent. A bad delivery alone cannot invalidate a header.

## RG-03 · Find the fork

Pin the active tip A, selected tip B and generation. Walk the taller branch back, then both parents together until hashes agree at P. Require exact decrement, validated parent hashes and common genesis. If A equals B, keep A. Otherwise freeze disconnects from A through the child of P and connects from the other child of P through B. Either list can be empty. No operation includes P.

## RG-04 · Choose a reconstruction path

Use Delta with retained bodies and exact undo. For pruning, missing undo or a historical overwrite crossing use Rebuild in a private namespace from a verified intact earlier state or genesis. Mainnet repeat 91842 displaced the output at 91812. Repeat 91880 displaced the output at 91722. Require the exact block hashes in TASK-COIN-30. Ordinary spend undo cannot reconstruct either overwrite. Bind the BIP34 ancestor to the candidate branch. For missing bodies or context request the exact missing data in sorted order and wait. Report unavailable if no reconstruction path exists. Keep A visible throughout.

## RG-05 · Disconnect

In Delta undo each block tip first. Process transactions in reverse. Check each created spendable output against its after-image before removing it. Restore each spent coin in reverse input order from authenticated block undo. Check exact absence before restoration. A mismatch quarantines this operation. For each read, staged changes and tombstones take precedence over the pinned base. Only an unmapped key may fall through. A missing base response suspends the job. Never substitute another branch.

## RG-06 · Connect

For Delta start from the reconstructed state at P. Rebuild replays the full required prefix before the candidate suffix. Follow BO and CO in order for every connected block. Spend before inserting, skip unspendable outputs, and retain exact undo including overwritten preimages. Check all signatures. A permanent consensus failure discards the candidate transition and excludes the invalid branch. Missing data, mutable payload errors, future time, resource exhaustion and storage faults never permanently invalidate a chain. Keep the last committed state.

## RG-07 · Stage privately

Switch to cursor staging if either suffix exceeds 16 blocks or the projected charge reaches 134217728 bytes. Bind each batch to base, fork, target, ordered hashes and cursor. Use a distinct authorized reserve and stage pair per batch. Stage advances only the private cursor. It never changes the active generation. Read earlier staged writes before base data. Rebase on a generation change. Stop safely on resource exhaustion. Discard or reconcile interrupted stages before resuming.

Use an inclusive 134217728-byte staging threshold. The planning charge starts at zero. For each disconnected or connected block count its 80-byte header and 32-byte cumulative work once. For each coin change, before coalescing, count the 36-byte outpoint and two presence bytes. Add 17 bytes plus script length for each present before-image and after-image (value 8, height 4, coinbase 1, length 4). For a new undo record also count its 36-byte key, one presence byte and the same size for its present previous coin. Accumulate with checked arithmetic before allocating. Overflow forces staging. This deterministic charge is the bytes field of HE-08. The harness may inject a charge to exercise a boundary. It cannot authorize a real plan. Independently enforce the physical overlay limit including allocation overhead, scratch and indexes. On exhaustion, discard private work and report local unavailability. Never weaken validity or publish a partial result.

## RG-08 · Authorize

Before every new reservation, and after asynchronous work, recheck tip, eligibility, leadership, generation, rules, context, ancestor and before-images. Freeze competing admissions while a request is outstanding. Reject a stale generation even if A recurs. Quarantine inconsistent before-images. Never wrap generation or request sequence. Only chainstate can issue one-use permits. Reserve the next checked sequence, request digest and expected base atomically. A failed reserve cannot authorize a write. Issue the corresponding operation permit only for the matching durable reservation. On uncertain completion enter RG-10.

## RG-09 · Commit

Under the publication barrier, storage rechecks the pending ID, digest, rules, base, generation and before-images inside its single write transaction. Apply merges Delta or swaps the complete Rebuild namespace. Commit active index, tip, context, coins, undo and terminal outcome together, clear pending and increase generation once. Stage and cancellation each record their own terminal outcome and clear pending without publishing. Never expose a partial chain. Pin a read transaction and metadata under the same barrier. Earlier readers retain their old view until release. Never retire a referenced namespace.

## RG-10 · Retry

After a crash or lost reply, fence admissions and reconcile trusted durable records before retrying. A matching terminal request returns its stored outcome even if the active base moved. A different digest for the same retained ID conflicts. Reject retired IDs. Revalidate a matching pending request only with the same base and reconstructible inputs. Otherwise durably cancel it. A fresh request derived from an old plan still fails RG-08. Reply and announce active acceptance only after durable apply.

## Test traces

Use synthetic work and generations. These examples exercise decisions, not actual proof of work.

| Inputs | Ordered observations |
|---|---|
| A and B work 256, incomplete C work 272 | Keep A, report lag, request C |
| Generation 12, A20 work 42, B21 work 44, fork 18 | Undo A20 then A19, connect B19 through B21. Lose the apply reply. Replay the recorded B21 outcome at generation 13 exactly once without incrementing again |
| A at generation 40 recurs at generation 42 | Reject the generation 40 plan, even with identical tip bytes |
| Disconnect mainnet 91842 without an intact reconstruction source | Return unavailable, preserve A and the published coin set |
