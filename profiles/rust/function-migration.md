# M0-INV · Function migration checklist

Every entry is **OPEN**. A decision is a proposed disposition. No source, tests, compatibility or proof has passed. The table names candidates under [crates/ at 38e39fb281685d08f67f3cbae1704d1eef5b7f01](https://github.com/subcoin-project/subcoin/tree/38e39fb281685d08f67f3cbae1704d1eef5b7f01/crates). Each heading fixes its source path, removals, destination and comparison for all rows beneath it unless a row overrides them. Line ranges are inclusive. Short destinations stand for `crates/<owner>/src/<module>.rs`. Apply the [dependency register](v1-reuse.md) to every row.

**How to close a row.** Record the old blob, ranges, license chain, upstream sources and digest of each transferred unit. Derive expected bytes independently before changing code. Name each new check `MIG-<ID>` and suffix variants by case. Save exact input, stdout, state, errors, proof and differential logs, build pins and independent review in `evidence/migration/<ID>/`. Require the linked neutral rule and all applicable obligation methods, zero unexplained differences and no prohibited dependency. Fixtures only permits test data after clearance. Replace or defer requires evidence that the old path and dependencies cannot enter the release. A dash means no direct test identified in the literal scan. Indirect examples are marked. No port work belongs in the M1a UTXO-001 probe.

Core paths below are relative to [6574cb40869b96b9ffc79c19dc8f4e467d60f321](https://github.com/bitcoin/bitcoin/tree/6574cb40869b96b9ffc79c19dc8f4e467d60f321). Supplementary local rule IDs beginning MIG are migration checks, never extra Bitcoin validity rules. [Shared rules](../../spec/rules.csv) own the underlying behavior. Final evidence must include full test identity and result. Do not promote a passing example into a proof.

## Consensus · M1b and M2

Remove forked bitcoin types, SDK client, SCALE, runtime parameters, unchecked platform-size arithmetic, SystemTime and storage access. Use consensus inputs and candidate ancestors only. Compare against Core src/consensus/tx_check.cpp, src/consensus/tx_verify.cpp, src/pow.cpp and src/validation.cpp. N means `sc-consensus-nakamoto/src`. M means subcoin-mempool/src/validation.rs. Mempool tests suggest inputs only. Policy acceptance supplies no block verdict.

| ID and v1 path | Symbol and range | Decision → destination · rule / obligation | Existing test → new acceptance check |
|---|---|---|---|
| C01 subcoin-primitives/src/consensus.rs | check_transaction_sanity 38–90 | Adapt individual checks after decoding, consensus/tx M1b subset then M2 · TX-BASE / T1 | — → Core CheckTransaction, empty vectors, repeated outpoints, coinbase length, oversize and aggregate overflow. |
| C02 N/verification/tx_verify.rs | is_final_tx 5–29 | Extract pure predicate, consensus/tx M2. Caller selects candidate height and cutoff in consensus/context · TX-FINAL TX-113 / T1 H1 | Indirect M test_not_final_at_current_height 1579–1602 and test_not_final_at_current_time 1605–1630 → Core IsFinalTx, zero, threshold ±1, equality, all final and one nonfinal across CSV. |
| C03 N/verification/tx_verify.rs | get_legacy_sig_op_count 32–41 | Reimplement checked legacy count, consensus/script M2. Exclude witness and P2SH from this subcount · BLK-BASE SCR-BASE / B1 S1 | — → Core GetLegacySigOpCount and separately GetTransactionSigOpCost, malformed pushes, CHECKMULTISIG and exact weighted limit. |
| C04 N/verification/header_verify.rs | calculate_next_work_required 221–253 | Adapt clamp and multiply then divide only after proving bounds, consensus/header M2 · HDR-DIFF / H1 | C05 → Core CalculateNextWorkRequired, compact rounding, reversed times, clamps ±1, pow limit, overflow bounds and regtest bypass. |
| C05 N/verification/header_verify.rs | test_calculate_next_work_required 261–286 | Fixtures only, fixtures/mainnet M0 · HDR-DIFF / H1 | Named test → re-source headers 352800, 354815 and 354816. Require Core expected nBits and one mismatched ancestor. |
| C06 N/verification/header_verify.rs | verify 82–153, get_next_work_required 174–218 | Replace host lookups with explicit time and header path, consensus/header and context M1b/M2 · HDR-TIME HDR-DIFF HDR-POW DEP-90 TX-113 / H1 T1 | C05 tests arithmetic only → sibling retarget ancestor, pre-CSV MTP equality, invalid PoW, obsolete version, CSV cutoff and future retry. |
| C07 subcoin-runtime-primitives/src/lib.rs | block_subsidy 125–139, bitcoin_block_subsidy 120–122 | Adapt helper, replace wrapper, consensus/context M2. Require nonzero configured interval · BLK-42 / B1 T1 | — → Core GetBlockSubsidy at intervals 150 and 210000, first boundary ±1, halvings 63 and 64, reward with fees. |
| C08 M | test_height_based_relative_lock 1437–1464, test_time_based_relative_lock 1467–1495, test_disabled_sequence_lock 1498–1524 | Fixtures only, fixtures/invalid M2 · TX-68 / T1 | Named tests → reconstruct candidate parent and coin ancestry, compare Core CalculateSequenceLocks and EvaluateSequenceLocks. Test different sibling MTP. |

## Script · subcoin-script/src · consensus/script M2

Remove fork types, unbounded bigint operations, tracing and sc-tracing. Bound lengths before indexing. Compare with Core src/script/script.h CScriptNum, src/script/interpreter.cpp and src/test/data/script_tests.json. Select actual flags and script version per input. Stack and number rows all implement **SCR-BASE / S1**. Use valid and underflow inputs for every operation, check exact order, stack size, failure mapping and no unchecked panic. Interpret indexes relative to the top. Cover combined main and alternate stack limits.

| ID and file | Symbol and range | Decision and reason | Existing test → new check |
|---|---|---|---|
| S01 num.rs | from_bytes 33–72 | Adapt signed magnitude with explicit length, avoid wrapping shifts | test_script_num_from_bytes 246–360 → zero, negative zero, four-byte and permitted five-byte limits. |
| S02 num.rs | as_bytes 75–100 | Adapt only over proven representable values, guard absolute value | test_script_num_to_bytes 190–240 → sign extension at ±127/128 and ±255/256. |
| S03 num.rs | is_minimally_encoded 103–116 | Extract predicate separately from the decision to require it | Indirect test_script_num_from_bytes → redundant sign and zero accepted only where allowed. |
| S04 interpreter.rs and interpreter/eval.rs | verify_script 26–186 and eval_script 23–561 | Reimplement dispatch and execution. Preserve no old engine mode · SCR-BASE SCR-16 SCR-65 SCR-66 SCR-112 SCR-147 SCR-341 SCR-342 / S1 | tests.rs test_transaction_from_124276 and test_transaction_bip65 → DER, CLTV, CSV, dummy element and Taproot flag transitions, stack errors, disabled opcode and witness cases. |
| S05 signature_checker.rs | check_ecdsa_signature 306–378 and check_schnorr_signature 380–416 | Reimplement message and prevout plumbing. Use reviewed primitives · SCR-143 SCR-340 SCR-341 / S1 | Indirect test_remove_op_codeseparator and tests.rs test_signature_from_der_lax → Core vectors, changed amount, annex, input index and key-path versus script-path messages. At line 408 the old call always supplies leaf context. Require none on key-path spends. |

### stack.rs · individual operations

| ID | Symbol and range | Decision and rationale | Existing test → new check |
|---|---|---|---|
| S06 | require 113–118 | Extract threshold | test_stack_require → n equals depth and depth+1. |
| S07 | last 122–124 | Adapt borrowed access | test_stack_last → empty and singleton. |
| S08 | pop 128–130 | Adapt ownership | test_stack_pop → consume only once. |
| S09 | pop_num 134–140 | Reimplement through S01 | — → oversize and nonminimal. |
| S10 | push 144–147 | Adapt with caller size checks | test_stack_push → last permitted element. |
| S11 | top 153–157 | Adapt with checked index | test_stack_top → zero and largest valid. |
| S12 | peek_bool 161–166 | Adapt through cast_to_bool | — → no pop. |
| S13 | pop_bool 170–175 | Adapt through cast_to_bool | — → one pop. |
| S14 | remove 179–184 | Adapt with checked position | test_stack_remove → middle and bottom. |
| S15 | drop 188–194 | Adapt length subtraction | test_stack_drop → one and two. |
| S16 | dup 201–210 | Adapt bounded copies | test_stack_dup → two and three items. |
| S17 | over 217–230 | Adapt checked double depth | test_stack_over → two pairs. |
| S18 | rot 237–251 | Adapt checked triple depth | test_stack_rot → two triples. |
| S19 | swap 259–267 | Adapt checked double depth | test_stack_swap → two pairs. |
| S20 | nip 273–278 | Extract second-item removal | test_stack_nip → exactly two. |
| S21 | tuck 285–294 | Adapt bounded insertion | test_stack_tuck → two items with distinct bytes. |
| S22 | push_num 299–302 | Reimplement via S02 | — → negative sign encoding. |
| S23 | push_bool 305–312 | Extract canonical boolean | — → empty versus 01. |
| S24 | cast_to_bool 316–321 | Extract byte predicate | — → 80, 0080 and 0180. |

## Native P2P · subcoin-network/src · M3

Remove SDK client, import queue, peer store side effects, fork codec, runtime timers and implicit randomness. The host supplies monotonic samples, local tip metadata, nonces and capacity. Pure scheduling returns actions. It cannot grant block validity. **NET-130 / N1** covers announcement behavior, **NET-144 / N1 B1** covers witness transport. **NET-SYNC LOCAL-HOST / N1 X1** governs local resource and session decisions in every row. Compare public behavior with two pinned Core peers using test/functional/p2p_handshake.py, p2p_ping.py, p2p_invalid_messages.py, p2p_sendheaders.py and p2p_unrequested_blocks.py. Core has no normative eviction policy or timer transcript. Require bounded resources, recovery and identical eventual validated tip under the same available blocks.

### sync/orphan_blocks_pool.rs · OrphanBlocksPool → p2p/sync

Cache only requested out-of-order transport bytes. Never promote a cached body directly. Drop unsolicited bodies. Chainstate alone tracks missing parents and eligibility. Adapt Bitcoin parent and child indexing with standard collections. Replace duplicate assertions. Check all three indexes after every mutation. Proposed M3 limits are 128 entries, 16 per peer and 16 MiB total charged to the 64 MiB receive budget. Reject an oversized body before insertion. On pressure evict oldest admitted subtrees, break ties by block hash. No duplicate charge or age refresh. Release bytes exactly once.

| ID | Symbol and range | Decision | Existing test → new check |
|---|---|---|---|
| P01 | insert_orphan_block 65–72 | Adapt parent map | orphan_block_pool_insert_orphan_block → same block twice and siblings at capacity. |
| P02 | insert_unknown_block 75–81 | Reimplement idempotent classification | orphan_block_pool_insert_unknown_block → duplicate and known-to-unknown without panic. |
| P03 | remove_blocks_for_parent 97–118 | Adapt iterative descendant walk | orphan_block_pool_remove_blocks_for_parent → deep tree, sibling cleanup and stale membership. |
| P04 | remove_blocks 121–148 | Adapt deletion with common accounting | orphan_block_pool_remove_blocks → overlapping roots and repeated removal. Also retain orphan_block_pool_remove_known_blocks for remove_known_blocks 84–94. |

### Session and framing

| ID and file | Symbol and range | Decision → destination | Existing test → new check |
|---|---|---|---|
| P05 peer_manager.rs | on_version 624–705 | Extract direction and capability transitions into p2p/session. Replace send, wall time, RNG and client reads. NET-159 service claims and NET-144 witness negotiation. | — → inbound/outbound order, repeat, self nonce, version and service limits. |
| P06 peer_manager.rs | on_verack 708–752 | Adapt state check to p2p/session. Replace implicit address fetch with configured policy. | — → early or duplicate verack and expired handshake. |
| P07 peer_manager.rs | on_pong 782–816 | Extract nonce check, p2p/session. Separate latency observation from peer actions. | — → wrong nonce, stale session and out-of-order response. |
| P08 peer_manager.rs | PingState 178–188, should_ping 194–199 and has_timeout 201–206 | Adapt elapsed-time predicates with injected samples, p2p/session | — → timeout ±1 tick, no pending ping and nonmonotonic sample. |
| P09 peer_connection.rs | NetworkMessageDecoder::input 112–114 | Reimplement bounded append, p2p/wire | — → header fragments, maximum frame, cap+1, many sessions sharing budget. |
| P10 peer_connection.rs | NetworkMessageDecoder::decode_next 119–132 | Adapt partial consumption semantics, p2p/wire. Pin reviewed upstream decoder and check declared length before allocating. | — → combined frames, split checksum, wrong magic, malformed command, partial EOF and leftover bytes. |
| P11 tests.rs | block_announcement_via_headers_should_work 313–373 | Fixtures only, tests/scenarios/tests/peer.rs · NET-130 | Named integration case → Core sends headers, body delayed then retrieved. This gives no direct decoder test. |

### sync/block_downloader.rs → p2p/sync unless marked

| ID | Symbol and range | Decision and rationale | Existing test → new check |
|---|---|---|---|
| P12 | should_pipeline 252–271 | Adapt capacity rule. Replace floor half with explicit completion threshold and enforce request caps. | — → batches of zero, one, odd and even size, empty backlog, 16 outstanding per peer. |
| P13 | on_block_response 273–276 | Reimplement. Refresh only a matching outstanding hash, peer and session after admissible delivery. | — → unexpected or repeated response cannot postpone a timeout. |
| P14 | has_stalled 303–319 | Replace height buckets and peer penalties with explicit progress deadlines and reschedule action. | — → timeout edges, withheld bodies and another peer completing work. |
| P15 | downloaded_blocks_memory_usage 232–234, exceeds_memory_limits 237–240 and calculate_block_memory_usage 620–646 | The first accessor is test-only. Replace serialized-size heuristic with checked reservations for buffers, decoded objects and indexes. | block_downloader_memory_tracking, memory_constraint_detection, memory_usage_calculation_accuracy → exact limit, allocation failure, duplicate transfer and release. |
| P16 | evaluate_queue_status 326–372 and schedule_next_download_batch 389–456 | Adapt pressure signals only. Replace client height and batch policy. | queue_status_evaluation_with_memory_pressure, adaptive_batch_sizing_under_memory_pressure, adaptive_batch_sizing_disabled → request pause, resume and fairness under a slow peer. |
| P17 | sync/strategy/headers_first.rs next_header_request_at 196–237, header_request_action 452–462 and schedule_block_download 836–913 | Extract request ordering ideas, reimplement against chainstate requests. Drop SDK import and checkpoint authority. | — → header-only lead, invalid leader, stalled request, fallback peer and withheld parent. |
| P18 | sync/strategy/headers_first.rs try_initiate_header_prefetch_for_next_checkpoint 976–1019 | Defer prefetch. No checkpoint-based acceptance. | — → baseline reaches the same tip with prefetch absent. |

Also retain the downloader inputs memory_config_defaults_are_reasonable, memory_cleanup_on_block_processing, memory_pressure_affects_queue_status_logging, queued_blocks_tracks_memory_usage and memory_cleanup_uses_cached_values for P15/P16. Re-derive limits independently. Require resident allocation evidence as well as logical counters.

## Compatibility and replacement

For A01–A05 remove SDK Coin, txoutset, forked bitcoin, global filesystem ordering and production bigint dependencies. M0 records provenance only. M1b compatibility tests in tests/scenarios own A01, A02, A04 and A05. A03 belongs in consensus/codec.rs at M2. Never import v1 code into the Core oracle. **COIN-VIEW / U1 X1** applies to record correspondence. A digest is never sufficient to authorize state. Core comparisons use src/compressor.cpp, src/serialize.h and src/crypto/muhash.cpp. Exact record checks remain mandatory. A different encoding is an explicit conversion, never an accepted consensus variant.

| ID and file | Symbol and range | Decision | Existing test → new check |
|---|---|---|---|
| A01 subcoin-utxo-snapshot/src/compressor.rs | compress_amount 18–38, decompress_amount 41–59 | Adapt only for compatibility. Replace assertion with checked domain. | test_compress_amount 244–247 samples one random value → deterministic zero, powers of ten, MAX_MONEY, invalid compressed values and overflow. |
| A02 subcoin-utxo-snapshot/src/compressor.rs | compress_script 121–153, decompress_script 156–218 and ScriptCompression::serialize 225–236 | Fixtures only until formats match. Do not infer decoder coverage. | Indirect script.rs test_script_compression 116–130 → each special form, unknown form, truncation and round trips against Core. |
| A03 subcoin-utxo-snapshot/src/serialize.rs | write_compact_size 4–18 | Adapt checked writer · CODEC-SIZE / H1 X1 | No direct test. tests.rs test_varint is distinct. Compare CompactSize cutoffs and short write. Compare test_snapshot_generation and test_snapshot_at_block_6 as format examples only. |
| A04 subcoin-crypto/src/muhash.rs | data_to_num3072 10–16, new 36–43, insert 46–51, remove 54–59, digest 62–70 and txoutset_muhash 73–80 | Fixtures only initially. Defer direct algorithm port pending independent comparison. | test_muhash 89–114 → Core MuHash3072::Finalize, reversed update order, insert/remove and display endianness. |
| A05 subcoin-crypto/src/lib.rs | chacha20_block 9–19 | Fixtures only. Use a reviewed implementation for any adapter. | test_chacha20 29–142 → compare the exact counter, nonce and byte conventions before accepting A04. |
| R01 sc-consensus-nakamoto/src/block_import.rs | execute_block_at 193–242, BitcoinBlockImporter::import_block 461–523 | Replace SDK block import with chainstate/machine and storage/commit M1b · LOCAL-AUTH LOCAL-PUB / F1 C1 C2 | — → independent Core fork replay plus interrupted publication and retry. |
| R02 subcoin-runtime/src/lib.rs | execute_block 155–157 and execute_block_without_state_root_check 233–235 | Replace runtime dispatch with consensus/decision M1b/M2 · BLK-BASE / B1 | — → Core byte admission and invalid body recovery. No alternate validation path. |
| R03 pallet-bitcoin/src/lib.rs | get_utxos 121–131 and process_bitcoin_transaction 133–208 | Replace pallet storage with consensus/coins, storage/read and storage/commit M1b/M2 · COIN-VIEW COIN-30 LOCAL-PUB / U1 B1 C2 | Indirect mock.rs test_coins_count and tests.rs test_runtime_transaction_type → compare complete records, same-block spend, undo and reorganization. Reject the height-only shortcut at lines 139–143. Test exact hashes and alternate blocks. |

For R01–R03 reject Substrate import, runtime, storage keys, state roots and implicit finality in every dependency closure. Compare the independently replayed coin view with Core, then qualify local publication through the fault matrix. No direct mapping of a Substrate state root to a Bitcoin observation.
