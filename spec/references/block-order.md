# Block Admission Order Supplement

Reference Core v31.0 pin `6574cb40869b96b9ffc79c19dc8f4e467d60f321`, `src/validation.cpp`. Supplements `BLK-BASE`, `BLK-141`, `COIN-VIEW`, and `TX-*` for mainnet and default regtest without overrides.

## BO-01 Admission Pipeline and Pre-UTXO Boundary

For a new full block, `ProcessNewBlock` (L4430-L4460) runs BO-04 before header lookup. On failure stop without marking the header invalid. If successful, enter `AcceptBlock`. Header-only admission starts at BO-02. An indexed header never establishes validity of newly received body bytes.

Inside `AcceptBlock` (L4330-L4425) the order is as follows. First, `AcceptBlockHeader` resolves or admits header entry `pindex` (L4340-L4344). Second, duplicate-data and unsolicited-block policy gates decide whether body checks run (L4350-L4378). Third, `CheckBlock` runs before `ContextualCheckBlock` against `pindex.pprev` with short-circuit failure (L4382-L4389). Fourth, accepted blocks trigger relay signaling and persistence (`ReceivedBlockTransactions`, L4393-L4423). Scope ends strictly before `ConnectBlock` UTXO work.

## BO-02 Header Prior Checks and Duplicate Lookup

In `AcceptBlockHeader` (L4218-L4250), non-genesis headers check the block index first (L4223-L4237). An indexed header carrying `BLOCK_FAILED_VALID` fails with `BLOCK_CACHED_INVALID` (`duplicate-invalid`). Other indexed headers succeed. Unknown headers run `CheckBlockHeader` before `hashPrevBlock` lookup (L4239-L4250), where a missing parent fails with `BLOCK_MISSING_PREV` (`prev-blk-not-found`). An indexed failed parent gives `BLOCK_INVALID_PREV` (`bad-prevblk`, L4251-L4255) before contextual checks. For an otherwise admissible new header, missing minimum-work admission evidence gives `BLOCK_HEADER_LOW_WORK` (`too-little-chainwork`, L4261-L4264) before indexing. Keep that local gate separate from the consensus PoW check.

`ContextualCheckBlockHeader` (L4112-L4153) requires non-null `pindexPrev` (`nHeight = pindexPrev.nHeight + 1`) and checks in exact order.

1. `nBits == GetNextWorkRequired(pindexPrev, block, consensusParams)`, else `BLOCK_INVALID_HEADER` (`bad-diffbits`, L4120-L4121).
2. `GetBlockTime() > pindexPrev.GetMedianTimePast()`, else `BLOCK_INVALID_HEADER` (`time-too-old`, L4124-L4125).
3. When `enforce_BIP94` holds (disabled on both target networks, see TASK-HDR-TIME) and `nHeight % DifficultyAdjustmentInterval() == 0`, `GetBlockTime() >= pindexPrev.GetBlockTime() - MAX_TIMEWARP`, else `BLOCK_INVALID_HEADER` (`time-timewarp-attack`, L4129-L4137).
4. `Time() <= NodeClock.now() + MAX_FUTURE_BLOCK_TIME`, else `BLOCK_TIME_FUTURE` (`time-too-new`, L4140-L4142).
5. `nVersion >= 2` from activation of `DEPLOYMENT_HEIGHTINCB`, `>= 3` from activation of `DEPLOYMENT_DERSIG`, `>= 4` from activation of `DEPLOYMENT_CLTV`, else `BLOCK_INVALID_HEADER` (`bad-version(0x%08x)`, L4145-L4150).

## BO-03 Duplicate Data and Unsolicited Policy Gate

After header admission, `AcceptBlock` (L4350-L4378) returns true without body checks if `BLOCK_HAVE_DATA` is set on `pindex.nStatus` (L4350, L4367). When `fRequested` is false, Core skips body checks and returns true if `pindex.nTx != 0` (pruned), `pindex.nChainWork < ActiveTip.nChainWork`, `pindex.nHeight > ActiveHeight + MIN_BLOCKS_TO_KEEP`, or `pindex.nChainWork < MinimumChainWork` (L4368-L4378). These anti-DoS skips are policy, not consensus. Local test conventions must mark candidate blocks requested so policy cannot hide consensus failures.

## BO-04 Context-Independent Body Precedence

`CheckBlock` (L3950-L4009) evaluates context-free checks in strict order and never inspects witness data (L3975-L3976).

1. `CheckBlockHeader` (L3959-L3960).
2. Signet solution (`bad-signet-blksig`, L3963-L3965), if `signet_blocks` and `fCheckPOW` hold (inactive on mainnet, default regtest).
3. `CheckMerkleRoot` if `fCheckMerkleRoot` holds (L3968-L3970).
4. Non-witness size and transaction count bounds (L3979-L3980).
5. Coinbase placement and uniqueness (L3983-L3987).
6. Per-transaction `CheckTransaction` in `vtx` order (L3991-L4000).
7. Legacy sigop lower bound (L4003-L4009).

## BO-05 Merkle Root and Mutation Precedence

`CheckMerkleRoot` precedes transaction and size checks (L3968-L3976) so corrupted or duplicate-subtree payloads fail as mutation rather than permanently invalidating the header. Compare the header root first (`bad-txnmrklroot`), then reject mutation (`bad-txns-duplicate`, L3869-L3892). Compare equal sibling hashes before padding an odd level. An implicit copied last hash alone is harmless.

The separate `IsBlockMutated` classifier (L4060-L4088) returns true if `CheckMerkleRoot` fails (L4062-L4065), or if the first transaction is absent or non-coinbase and a transaction has stripped size `GetSerializeSize(TX_NO_WITNESS(tx)) == 64` bytes (L4067-L4075). In the absent or non-coinbase branch return that existential test directly, including false for an empty list. Otherwise return whether `CheckWitnessMalleation` fails (L4082-L4085). That 64-byte check is non-consensus (coinbaseless blocks already fail), and 64-byte coinbase mutation is neglected (L4072-L4079).

## BO-06 Non-Witness Bounds, Coinbase, TX Checks and Legacy Sigops

Each failure below in `CheckBlock` (L3979-L4009) emits `BLOCK_CONSENSUS`.

- Empty `vtx`, `vtx.size() * WITNESS_SCALE_FACTOR > MAX_BLOCK_WEIGHT`, or stripped block size `GetSerializeSize(TX_NO_WITNESS(block)) * WITNESS_SCALE_FACTOR > MAX_BLOCK_WEIGHT` fails with `bad-blk-length` (L3979-L3980).
- After the length checks, `!vtx[0].IsCoinBase()` fails with `bad-cb-missing` (L3983-L3984). Any `i >= 1` with `vtx[i].IsCoinBase()` fails with `bad-cb-multiple` (L3985-L3987).
- `CheckTransaction` runs in ascending `vtx` order, enforcing duplicate-input rejection (L3990-L4000) and forwarding the first `TX_CONSENSUS` reason as `BLOCK_CONSENSUS`.
- Summing `GetLegacySigOpCount` over `vtx` fails with `bad-blk-sigops` if `nSigOps * WITNESS_SCALE_FACTOR > MAX_BLOCK_SIGOPS_COST` (L4003-L4009). P2SH and witness sigops defer to `ConnectBlock`.

## BO-07 Candidate Context and Contextual Body Precedence

`ContextualCheckBlock` (L4161-L4216) uses only the ancestor header chain at `pindexPrev`, never UTXOs or active tip (L4100-L4101). Height is `0` if `pindexPrev` is null, else `pindexPrev.nHeight + 1` (L4163).

1. `IsFinalTx(tx, nHeight, nLockTimeCutoff)` across `vtx`, with `nLockTimeCutoff` set to `pindexPrev.GetMedianTimePast()` when `DEPLOYMENT_CSV` is active after `pindexPrev` and `block.GetBlockTime()` otherwise, else `BLOCK_CONSENSUS` (`bad-txns-nonfinal`, L4166-L4181).
2. BIP34 coinbase height when `DEPLOYMENT_HEIGHTINCB` is active after `pindexPrev`, requiring `vtx[0].vin[0].scriptSig` to begin with minimal script-number push bytes `CScript() << nHeight`, else `BLOCK_CONSENSUS` (`bad-cb-height`, L4184-L4191).
3. `CheckWitnessMalleation` with `expect_witness_commitment = DeploymentActiveAfter(pindexPrev, chainman, DEPLOYMENT_SEGWIT)` (L4201-L4203).
4. `GetBlockWeight(block) <= MAX_BLOCK_WEIGHT`, else `BLOCK_CONSENSUS` (`bad-blk-weight`, L4211-L4213).

## BO-08 Witness Commitment Bytes, Duplicates and Witness Absence

`CheckWitnessMalleation` (L3896-L3948, notes L4193-L4203) emits `BLOCK_MUTATED` on every failure. When `expect_witness_commitment` holds, prior `CheckBlock` guarantees non-empty `vtx` and `vtx[0].vin` (L3899-L3901, L3909). `GetWitnessCommitmentIndex` selects the last matching coinbase output whose `scriptPubKey` has at least 38 bytes, prefix `6a24aa21a9ed` and 32 commitment bytes at offset 6. Ignore trailing bytes (`src/consensus/validation.h` L147-L164, validation.cpp L3907, L3925, L4198-L4200). Last matching index wins on duplicates.

If `expect_witness_commitment` holds and `commitpos != NO_WITNESS_COMMITMENT`, `vtx[0].vin[0].scriptWitness.stack` must contain 1 item of 32 bytes, else `bad-witness-nonce-size` (L3910-L3917). Witness merkle leaf 0 is 32 zero bytes (`0x00` repeated 32 times) and remaining leaves are each transaction's witness hash in block order (L3922, L4194-L4197). Double SHA-256 of 64-byte `hash_witness || witness_stack[0]` must equal those 32 bytes at offset 6, else `bad-witness-merkle-match` (L3924-L3930). Otherwise (SegWit inactive or `commitpos == NO_WITNESS_COMMITMENT`), every transaction must satisfy `!HasWitness()`, else `unexpected-witness` (L3938-L3945).

## BO-09 Weight Bound After Witness Commitment

`GetBlockWeight(block) > MAX_BLOCK_WEIGHT` MUST run after `CheckWitnessMalleation` (L4201-L4213). Earlier weight checks let coinbase witness padding exceed weight without changing header hash, misclassifying mutation as permanent `BLOCK_CONSENSUS` (`bad-blk-weight`) instead of `BLOCK_MUTATED`.

## BO-10 Failure Classes, State Effects and Active-Chain Independence

| Result | Kind | State Effect |
|---|---|---|
| `BLOCK_INVALID_HEADER`, `BLOCK_INVALID_PREV` | Invalid header or parent | Refuse admission. No new valid index entry. |
| `BLOCK_HEADER_LOW_WORK` | Local policy | Defer indexing. No permanent consensus verdict. |
| `BLOCK_CONSENSUS` | Body invalid | Only after header admission, on a body check failure inside `AcceptBlock`, Core calls `InvalidBlockFound(pindex, state)` (L4384-L4386), stores no data. `BLOCK_FAILED_VALID` triggers later `BLOCK_CACHED_INVALID` (`duplicate-invalid`, L4231-L4235). |
| `BLOCK_MUTATED` | Payload mutation | Must not invalidate header (L3972-L3976, L4205-L4210). Unmutated payload stays admissible. |
| `BLOCK_TIME_FUTURE` | Clock deferred | Not permanently invalid (`time-too-new`, L4140-L4142). Admissible once clock advances. |
| `BLOCK_MISSING_PREV` | Parent deferred | Not indexed (`prev-blk-not-found`, L4247-L4249). Admissible once parent arrives. |

Context-free and header-contextual validity use the block, its `pindexPrev` chain, network parameters and sampled clock, never on active-tip selection or UTXOs (L3952, L4100-L4101).

## BO-11 No Proof Shortcuts or Cache Bypasses

Core cache flags (`block.fChecked` L3954, `m_checked_merkle_root` L3892, `m_checked_witness_commitment` L3905, L3932), skip flags (`fCheckPOW`, `fCheckMerkleRoot`), and `-reindex-chainstate` skips (L4106, L4159) are internal optimizations. Neutral verifiers MUST run all header, merkle, witness-commitment, and contextual checks from serialized bytes without cache skips or proof shortcuts.

## BO-12 Exclusions and Target Networks

Targets mainnet and default regtest without overrides (`signet_blocks` false on both, `enforce_BIP94` false on both, `src/kernel/chainparams.h` L154 and `src/kernel/chainparams.cpp` L100 and L579). Excludes `ConnectBlock` UTXO work (`COIN-VIEW`, BIP30, BIP68, P2SH and witness sigops, script execution, coinbase maturity and subsidy, reorgs), relay signals (`NewPoWValidBlock`, L4393-L4395), disk writes and pruning (`WriteBlock`, `FlushStateToDisk`, L4399-L4423), unshown `InvalidBlockFound` internals, testnet, signet, and non-default regtest overrides.
