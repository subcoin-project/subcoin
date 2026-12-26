# ConnectBlock UTXO Validation and State Transition Order

Neutral UTXO validation and transition obligations of `Chainstate::ConnectBlock` for mainnet and default regtest without overrides, pinned to Bitcoin Core v31.0 commit `6574cb40869b96b9ffc79c19dc8f4e467d60f321`.

### CO-01 Preconditions and Caller Boundary

`ConnectBlock` accepts a decoded block, non-null `pindex`, working UTXO `view`, and dry-run flag `fJustCheck` (`src/validation.cpp:2292-2299`). The 32-byte `uint256` `block.GetHash()` must equal `*pindex->phashBlock`, and `view.GetBestBlock()` must equal `hashPrevBlock`, which is 32 zero bytes (`uint256()`) when `pindex->pprev` is null and otherwise `pindex->pprev->GetBlockHash()` (`src/validation.cpp:2329-2330`).

`CheckBlock(block, state, consensus, !fJustCheck, !fJustCheck)` runs first (`src/validation.cpp:2317-2326`), where `BlockValidationResult::BLOCK_MUTATED` during a recheck of previously admitted data signals possible host corruption. Abort connection and escalate locally. Incoming malformed bodies follow BO-10. `ContextualCheckBlock` and `ContextualCheckBlockHeader` are not called (`src/validation.cpp:2305-2316`). Callers establish full block reading, context rules, script flags, and script verifier semantics elsewhere.

### CO-02 Genesis Block Exclusion

When 32-byte `block_hash` equals `hashGenesisBlock`, `ConnectBlock` skips UTXO processing, BIP30, BIP68, contextual sigops, fees, subsidy, scripts, undo writing, and `BLOCK_VALID_SCRIPTS` (`src/validation.cpp:2336-2340`). The genesis coinbase never enters the UTXO set. If `!fJustCheck`, `view.SetBestBlock(block_hash)` updates the tip and returns valid. Non-genesis blocks require non-null `pindex->pprev` (`src/validation.cpp:2456`).

### CO-03 Mandatory Script Verification

Core can skip scripts under an assumed-valid ancestor when chainwork and two-week equivalent-time guards pass (`src/validation.cpp:2342-2380`, `src/validation.cpp:2491-2502`). Assumevalid and script or signature caches (`src/validation.cpp:2573`) are host policy optimizations, not consensus. This protocol forbids assumed state (`assumevalid=0` equivalent), enforcing `fScriptChecks = true` and verifying every non-coinbase input script on every non-genesis block.

### CO-04 BIP30 Duplicate Check and BIP34 Limiter

Before transaction processing, `ConnectBlock` checks BIP30 against the unmodified parent `view` (`src/validation.cpp:2399-2473`). `fEnforceBIP30` starts as `!IsBIP30Repeat(*pindex)` (`src/validation.cpp:2399`), exempting only exact height and hash pairs 91842 and 91880 in TASK-COIN-30 (L6208-L6212). With `pindexBIP34height = pindex->pprev->GetAncestor(BIP34Height)` (`src/validation.cpp:2457`), keep the initial boolean AND the negation of the following condition. Disable the scan if `pindexBIP34height` exists with 32-byte hash matching `BIP34Hash` (`src/validation.cpp:2459`). Height `>= 1983702` (`BIP34_IMPLIES_BIP30_LIMIT`) unconditionally enforces BIP30 (`src/validation.cpp:2427`, `src/validation.cpp:2464`).

When active, every `tx` in `block.vtx` (including coinbase) and output index `o` in `0..tx.vout.size()-1` queries `view.HaveCoin(COutPoint(tx.GetHash(), o))`, pairing 32-byte legacy non-witness `txid` with unsigned output index `o` (`src/validation.cpp:2465-2472`). Any unspent match sets `bad-txns-BIP30` (`BlockValidationResult::BLOCK_CONSENSUS`) and halts before tx `0` (`src/validation.cpp:2523`).

### CO-05 Canonical Check Order

Non-genesis blocks execute in this order.

| Step | Scope | Obligation | Pin |
| --- | --- | --- | --- |
| 1 | Pre-loop | Preconditions, `CheckBlock` | `src/validation.cpp:2296-2330` |
| 2 | Pre-loop | BIP30 unspent-coin scan | `src/validation.cpp:2399-2473` |
| 3 | Pre-loop | CSV lock-time and script flags | `src/validation.cpp:2476-2482` |
| 4a | `i > 0` | `CheckTxInputs`, `nFees`, BIP68 | `src/validation.cpp:2528-2559` |
| 4b | All `i` | `nSigOpsCost <= MAX_BLOCK_SIGOPS_COST` | `src/validation.cpp:2565-2569` |
| 4c | `i > 0` | Run or enqueue `CheckInputScripts` | `src/validation.cpp:2571-2591` |
| 4d | All `i` | `UpdateCoins` and `CTxUndo` | `src/validation.cpp:2593-2597` |
| 5 | Post-loop | Coinbase `<= nFees + subsidy` | `src/validation.cpp:2607-2611` |
| 6 | Post-loop | Drain `control->Complete()` | `src/validation.cpp:2612-2617` |
| 7 | Commit | Validity gate, undo, tip | `src/validation.cpp:2618-2669` |

### CO-06 Inputs, Maturity, and Sequence Locks

Transactions execute in block order `i = 0..block.vtx.size()-1`, stopping immediately if `state` is invalid (`src/validation.cpp:2521-2523`). For non-coinbase tx (`i > 0`), `Consensus::CheckTxInputs` requires all `prevout` entries unspent in current `view` (`bad-txns-inputs-missingorspent`, `src/consensus/tx_verify.cpp:167-170`), then iterates `tx.vin` in order `0..vin.size()-1` to enforce coinbase maturity `nSpendHeight - coin.nHeight >= 100` (`bad-txns-premature-spend-of-coinbase`) and `MoneyRange` (`0 <= v <= 2100000000000000`) on each signed 64-bit `coin.out.nValue` and cumulative `nValueIn` (`bad-txns-inputvalues-outofrange`, `src/consensus/tx_verify.cpp:173-189`). `nValueIn < tx.GetValueOut()` fails with `bad-txns-in-belowout` (`src/consensus/tx_verify.cpp:195-199`).

`ConnectBlock` then gathers input creation heights `prevheights` from `view` and checks `SequenceLocks` with `LOCKTIME_VERIFY_SEQUENCE` when `DEPLOYMENT_CSV` is active (`bad-txns-nonfinal`, `src/validation.cpp:2476-2479`, `src/validation.cpp:2549-2558`). Any transaction failure becomes `BlockValidationResult::BLOCK_CONSENSUS` (`src/validation.cpp:2534-2536`).

### CO-07 Fees, Subsidy, and SigOps Bounds

Non-coinbase `txfee = nValueIn - value_out` must satisfy `MoneyRange` (`bad-txns-fee-outofrange`, `src/consensus/tx_verify.cpp:202-212`). Cumulative `nFees += txfee` must satisfy `MoneyRange(nFees)` (`bad-txns-accumulated-fee-outofrange`, `src/validation.cpp:2539-2544`).

Every tx (including coinbase) adds `GetTransactionSigOpCost(tx, view, flags)` to 64-bit `nSigOpsCost` before `UpdateCoins`, rejecting costs above 80000 (`bad-blk-sigops`, `src/validation.cpp:2565-2569`). Post-loop, `blockReward = nFees + GetBlockSubsidy(pindex->nHeight, consensus)`, and `block.vtx[0]->GetValueOut() > blockReward` fails with `bad-cb-amount` (`src/validation.cpp:2607-2611`). Underpaying `blockReward` is valid.

### CO-08 Spend Before Insertion and Intra-Block Visibility

Each iteration ends with `UpdateCoins(tx, view, undo, nHeight)` (`src/validation.cpp:2593-2597`, `src/validation.cpp:1996-2009`). For non-coinbase tx, it first spends each `tx.vin[j].prevout` in ascending input order via `SpendCoin`, recording each spent `Coin` into `txundo.vprevout[j]` and asserting success (`src/validation.cpp:1999-2006`). For all tx, `AddCoins` inserts new outputs only after all spends complete (`src/validation.cpp:2008`).

Tx `k > i` therefore sees outputs created by tx `i` and cannot re-spend outputs spent by tx `i`. All reads for tx `i` (`CheckTxInputs`, `prevheights`, `GetTransactionSigOpCost`, `CheckInputScripts`) complete before `UpdateCoins` mutates `view`.

### CO-09 Overwrites and Unspendable Outputs

`CCoinsViewCache::AddCoin` omits any output where `scriptPubKey.IsUnspendable()` is true (first byte 6a or length above 10000, `src/coins.cpp:91`, `src/script/script.h`). With `possible_overwrite = false`, overwriting an unspent coin throws `std::logic_error` (`src/coins.cpp:96-99`). Do not add a second unconditional BIP30 check during insertion. Core permits coinbase replacement at insertion. Use CO-04 for the scan and TASK-COIN-30 for the two historical overwrites. Preserve the displaced coin separately for exact inverse state. Re-adding a completely spent outpoint is permitted. Overlay caches tracking `FRESH` and `DIRTY` flags must not mark a re-added coin `FRESH` over a `DIRTY` spent entry, preserving parent spentness if re-spent before flush (`src/coins.cpp:100-122`).

### CO-10 Script Scheduling and Semantic Precedence

`CheckInputScripts` snapshots spent `CTxOut` data and preallocated `txsdata[i]` before `UpdateCoins` mutates `view` (`src/validation.cpp:2506-2514`, `src/validation.cpp:2578-2584`). Synchronous mode runs scripts in-loop and halts on the first failing tx (`src/validation.cpp:2583-2590`). Queued mode appends `CScriptCheck` tasks (`src/validation.cpp:2011-2015`, `src/validation.cpp:2578-2581`) and drains `control->Complete()` after `bad-cb-amount` (`src/validation.cpp:2608-2617`).

For deterministic local diagnostics, use serial transaction and input order. A queued failure must prevent publication. Drain outstanding work even if an earlier check failed and never replace an earlier non-script failure with a later queue error. Consensus validity is invariant across synchronous and queued modes. A block is valid if and only if every non-script check and every input script succeeds. Implementers must not assume completion order among queued checks. Reject-reason precedence between `bad-cb-amount` and script failures, or across multiple failing scripts, is diagnostic, not consensus.

### CO-11 Speculative Isolation, Parent State, and Host Undo

`ConnectBlock` mutates `view` in place during the loop (`src/validation.cpp:2597`), before later tx checks, `bad-cb-amount`, and `control->Complete()`. Any later failure leaves `view` partially mutated. Callers must therefore execute `ConnectBlock` on an isolated speculative overlay or copy backed by immutable parent state, discarding `view` and `blockundo` on failure or `fJustCheck` (`src/validation.cpp:2618-2632`).

Only after all consensus checks pass and `!fJustCheck` holds may the host persist `blockundo` (`block.vtx.size() - 1` `CTxUndo` entries for `i = 1..N-1`, omitting coinbase, `src/validation.cpp:2520`, `src/validation.cpp:2593-2597`, `src/validation.cpp:2634-2636`), raise `BLOCK_VALID_SCRIPTS` (`src/validation.cpp:2645-2648`), set `view.SetBestBlock(block_hash)` (`src/validation.cpp:2651`), and return the private result to the caller. Only chainstate may authorize publication. Undo write failures (`src/validation.cpp:2634-2636`) and block-index invalidation (`Chainstate::InvalidBlockFound`, setting `BLOCK_FAILED_VALID` unless `BLOCK_MUTATED`, `src/validation.cpp:1985-1994`) are host state obligations separate from the UTXO transition.

### CO-12 Classification and Exclusions

| Class | Scope |
| --- | --- |
| Consensus | Genesis skip, BIP30 and `1983702` limiter, `CheckTxInputs`, maturity, `MoneyRange`, BIP68, `MAX_BLOCK_SIGOPS_COST`, scripts, spend-before-insert, unspendable omission, `bad-cb-amount` |
| Policy or host | `assumevalid`, script caches, `CCheckQueueControl`, `fJustCheck`, `WriteBlockUndo`, `BLOCK_VALID_SCRIPTS`, `InvalidBlockFound`, diagnostic reject strings |
| Local test convention | `assumevalid=0` unconditional scripts, default regtest without overrides, differential fixtures |

Excluded are wire decoding, PoW, merkle and `CheckBlock` internals, `ContextualCheckBlock`, `ContextualCheckBlockHeader`, script flag derivation, script opcode semantics, mempool, P2P, disk storage, chain selection, regtest overrides, SDK or Rust or guest work, and differential fixtures.
