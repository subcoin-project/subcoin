# Subcoin v1 source index

Static manifest and test inventory at [38e39fb281685d08f67f3cbae1704d1eef5b7f01](https://github.com/subcoin-project/subcoin/tree/38e39fb281685d08f67f3cbae1704d1eef5b7f01). Paths below each crate are relative to that crate. Names are manifest aliases. SDK and fork paths are illustrative shortest declared paths through workspace crates. They include optional edges. Dev and build edges are listed separately. A dash means no path found in this scan. This is not a resolved feature graph. Counts and representative names come from literal test and tokio test attributes in Rust files. Generated tests, helper functions and applicability need manual review. No v1 tests were run. The original full literal-name listing is archived with review round two.

## pallet-bitcoin

- dependencies — bitcoin, codec, frame-system, frame-support, log, scale-info, sp-core, sp-io, sp-runtime, sp-std, subcoin-runtime-primitives
- dev-dependencies — hex, criterion, sp-state-machine, sp-trie
- SDK — frame-system
- Fork — bitcoin
- `src/mock.rs` (1) — test_coins_count
- `src/tests.rs` (2) — test_runtime_txid_type, test_runtime_transaction_type

## pallet-executive

- dependencies — aquamarine, codec, log, scale-info, frame-executive, frame-support, frame-system, frame-try-runtime, sp-core, sp-io, sp-runtime, sp-std, sp-tracing
- dev-dependencies — array-bytes, pallet-balances, pallet-transaction-payment, sp-core, sp-inherents, sp-io, sp-version
- SDK — frame-executive
- Fork — —
- No literal tests found.

## sc-consensus-nakamoto

- dependencies — async-trait, bitcoin, bitcoinconsensus, clap, codec, futures, hex-literal, sc-client-api, sc-consensus, sc-utils, sp-api, sp-blockchain, sp-consensus, sp-core, sp-io, sp-runtime, sp-state-machine, subcoin-primitives, subcoin-script, substrate-prometheus-endpoint, thiserror, tracing
- SDK — sc-client-api
- Fork — bitcoin
- `src/block_preparation.rs` (9) — test_hashmap_provider, test_prepared_block_external_utxos …
- `src/verification/header_verify.rs` (1) — test_calculate_next_work_required
- `src/verification.rs` (1) — test_find_utxo_in_current_block

## subcoin-crypto

- dependencies — chacha20, num-bigint, num-traits, sha2
- dev-dependencies — hex-literal
- SDK — —
- Fork — —
- `src/lib.rs` (1) — test_chacha20
- `src/muhash.rs` (1) — test_muhash

## subcoin-indexer

- dependencies — bitcoin, futures, rayon, sc-client-api, sp-blockchain, sp-runtime, sqlx, subcoin-primitives, thiserror, tokio, tracing
- SDK — sc-client-api
- Fork — bitcoin
- No literal tests found.

## subcoin-informant

- dependencies — bitcoin, console, futures, futures-timer, sc-client-api, sp-blockchain, sp-runtime, subcoin-network, subcoin-primitives, tracing
- SDK — sc-client-api
- Fork — bitcoin
- `src/display.rs` (1) — test_display_block_hash

## subcoin-mempool

- dependencies — bitcoin, sc-client-api, sc-transaction-pool-api, schnellru, slotmap, sp-api, sp-runtime, subcoin-primitives, subcoin-runtime-primitives, subcoin-script, thiserror
- dev-dependencies — sp-blockchain
- SDK — sc-client-api
- Fork — bitcoin
- `src/options.rs` (2) — test_mempool_options_builder, test_mempool_options_defaults
- `src/tests/package_tests.rs` (9) — test_simple_cpfp, test_cpfp_fee_override …
- `src/tests/rbf_tests.rs` (8) — test_basic_rbf_replacement, test_rbf_rule1_must_signal …
- `src/types.rs` (1) — test_fee_rate_from_amount_and_vsize
- `src/validation.rs` (13) — test_topological_sort_chain, test_topological_sort_cpfp, test_time_based_relative_lock, test_not_final_at_current_time …

## subcoin-network

- dependencies — async-trait, bitcoin, chrono, clap, fastrand, futures, indexmap, ip_network, parking_lot, sc-client-api, sc-consensus, sc-consensus-nakamoto, sc-network-sync, sc-service, sc-utils, serde, serde_json, sp-blockchain, sp-consensus, sp-core, sp-runtime, subcoin-primitives, substrate-prometheus-endpoint, thiserror, tokio, tracing
- dev-dependencies — sc-tracing, sp-tracing, subcoin-service, subcoin-test-service
- SDK — sc-client-api
- Fork — bitcoin
- `src/checkpoint.rs` (1) — test_next_checkpoint
- `src/peer_store.rs` (1) — test_peer_store
- `src/sync/block_downloader.rs` (11) — memory_config_defaults_are_reasonable, block_downloader_memory_tracking …
- `src/sync/orphan_blocks_pool.rs` (5) — orphan_block_pool_insert_orphan_block, orphan_block_pool_insert_unknown_block …
- `src/tests.rs` (1) — block_announcement_via_headers_should_work
- `src/tx_relay.rs` (25) — test_on_inv_new_transactions, test_on_inv_already_in_mempool …

## subcoin-node

- dependencies — async-trait, bitcoin, bitcoin-explorer, clap, codec, futures, hex, indicatif, jsonrpsee, pallet-bitcoin, reqwest, sc-cli, sc-client-api, sc-consensus, sc-consensus-nakamoto, sc-executor, sc-informant, sc-network, sc-network-sync, sc-rpc, sc-service, sc-storage-monitor, sc-telemetry, sc-transaction-pool, sc-transaction-pool-api, sc-utils, serde, serde_json, sp-api, sp-blockchain, sp-consensus, sp-core, sp-io, sp-runtime, subcoin-crypto, subcoin-indexer, subcoin-informant, subcoin-mempool, subcoin-network, subcoin-primitives, subcoin-rpc, subcoin-rpc-bitcoind, subcoin-runtime, subcoin-service, subcoin-utxo-snapshot, substrate-frame-rpc-system, substrate-prometheus-endpoint, thiserror, tracing, txoutset
- dev-dependencies — tokio, subcoin-test-service
- build-dependencies — substrate-build-script-utils
- SDK — sc-cli
- Fork — bitcoin
- `src/commands/blockchain/get_txout_set_info.rs` (1) — test_muhash_in_gettxoutsetinfo
- `src/commands/tools.rs` (1) — test_revert_sha256d
- `src/lib.rs` (1) — rocksdb_disabled_in_substrate
- `src/rpc_client.rs` (1) — test_blockstream_client
- `src/substrate_cli.rs` (1) — subcoin_mainnet_chain_is_stable_unless_breaking_changes

## subcoin-primitives

- dependencies — bitcoin, codec, sc-client-api, sp-blockchain, sp-runtime, subcoin-runtime-primitives, thiserror, tracing
- SDK — sc-client-api
- Fork — bitcoin
- `src/tx_pool.rs` (3) — test_noop_pool, test_rejection_reason_penalize, test_rejection_reason_penalty

## subcoin-rpc

- dependencies — async-trait, bitcoin, jsonrpsee, hex, sc-client-api, sc-rpc-api, serde, serde_json, sp-blockchain, sp-rpc, sp-runtime, subcoin-indexer, subcoin-network, subcoin-primitives, subcoin-script, thiserror
- SDK — sc-client-api
- Fork — bitcoin
- `src/blockchain.rs` (1) — test_block_hash_serde

## subcoin-rpc-bitcoind

- dependencies — async-trait, bitcoin, hex, jsonrpsee, sc-client-api, serde, serde_json, sp-blockchain, sp-runtime, subcoin-network, subcoin-primitives, subcoin-script, thiserror, tracing
- SDK — sc-client-api
- Fork — bitcoin
- No literal tests found.

## subcoin-runtime

- dependencies — codec, frame-system, frame-system-rpc-runtime-api, frame-support, log, pallet-bitcoin, pallet-executive, scale-info, sp-api, sp-block-builder, sp-core, sp-genesis-builder, sp-inherents, sp-runtime, sp-std, sp-transaction-pool, sp-version, subcoin-runtime-primitives
- build-dependencies — substrate-wasm-builder
- SDK — frame-system
- Fork — pallet-bitcoin → bitcoin
- No literal tests found.

## subcoin-runtime-primitives

- dependencies — bitcoin, codec, scale-info, sp-api, sp-core, sp-runtime, sp-std, serde
- SDK — sp-api
- Fork — bitcoin
- No literal tests found.

## subcoin-script

- dependencies — bitcoin, bitflags, hex, num-bigint, num-traits, thiserror, tracing
- dev-dependencies — sc-tracing
- SDK — —
- Fork — bitcoin
- `src/interpreter/eval/sig.rs` (3) — test_is_public_key, test_check_pubkey_encoding, test_check_signature_encoding
- `src/num.rs` (3) — test_script_num_arithmetic, test_script_num_to_bytes, test_script_num_from_bytes
- `src/opcode.rs` (1) — test_to_from_opcode
- `src/signature_checker.rs` (1) — test_remove_op_codeseparator
- `src/stack.rs` (13) — test_stack_require, test_stack_last …
- `src/tests/opcode.rs` (78) — test_equal, test_equal_false …
- `src/tests/witness.rs` (75) — witness_invalid_script, witness_script_hash_mismatch …
- `src/tests.rs` (18) — test_ecdsa_signature_normalize_s, test_basic_p2pk, test_transaction_from_124276 …

## subcoin-service

- dependencies — array-bytes, async-channel, async-trait, bitcoin, codec, thiserror, frame-system, futures, jsonrpsee, pallet-bitcoin, parking_lot, sc-client-api, sc-consensus, sc-consensus-nakamoto, sc-executor, sc-informant, sc-network, sc-network-sync, sc-rpc, sc-rpc-api, sc-service, sc-storage-monitor, sc-sysinfo, sc-telemetry, sc-transaction-pool, sc-transaction-pool-api, sc-utils, serde_json, sp-api, sp-blockchain, sp-block-builder, sp-consensus, sp-core, sp-keystore, sp-runtime, sp-state-machine, sp-storage, sp-trie, subcoin-network, subcoin-primitives, subcoin-runtime, substrate-frame-rpc-system, substrate-prometheus-endpoint, tokio, tracing
- dev-dependencies — sp-tracing, subcoin-test-service, tempfile
- SDK — frame-system
- Fork — bitcoin
- `src/lib.rs` (1) — test_bitcoin_block_hash_in_substrate_header

## subcoin-snapcake

- dependencies — bincode, bitcoin, clap, codec, csv, futures, hex, pallet-bitcoin, sc-consensus, sc-cli, sc-client-api, sc-consensus-nakamoto, sc-executor, sc-informant, sc-network, sc-network-common, sc-network-sync, sc-service, sc-transaction-pool, serde, sha2, sp-api, sp-blockchain, sp-consensus, sp-core, sp-runtime, subcoin-crypto, subcoin-primitives, subcoin-runtime, subcoin-runtime-primitives, subcoin-service, subcoin-utxo-snapshot, tracing, tokio, rocksdb
- SDK — sc-consensus
- Fork — bitcoin
- No literal tests found.

## subcoin-test-service

- dependencies — bitcoin, serde_json, sc-consensus-nakamoto, sc-service, sp-consensus, sp-keyring, subcoin-runtime, subcoin-service, tempfile, tokio
- SDK — sc-service
- Fork — bitcoin
- No literal tests found.

## subcoin-utxo-snapshot

- dependencies — bitcoin, serde, subcoin-primitives, txoutset
- dev-dependencies — fastrand, hex
- SDK — subcoin-primitives → sc-client-api
- Fork — bitcoin
- `src/compressor.rs` (1) — test_compress_amount
- `src/script.rs` (1) — test_script_compression
- `src/tests.rs` (3) — test_snapshot_generation, test_snapshot_at_block_6, test_varint
