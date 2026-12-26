# D02 · Regtest fork at height 101

Two fresh pairs of walletless v31.0 nodes produced [the same files](../regtest/fork-102/SHA256SUMS). Each pair used separate data directories and RPC ports, default regtest rules, mock time 1780000000, no assumed state, no listener and disabled networking. Transfer blocks by `getblock <hash> 0` and `submitblock <hex>`. Use `gettxout <txid> 0 false` to exclude mempool state.

All outputs use P2WSH with witness script `51` (OP_TRUE). The scriptPubKey is `0020` followed by SHA-256 of that byte. Encode the witness program with the regtest bcrt prefix. Both spends use version 2, a single input referencing output 0 of the first coinbase, empty scriptSig, final sequence, one output, witness stack `010151` and zero locktime. Fees are 1000 and 2000 satoshis for A and B. Include these raw transactions with `generateblock` independently of relay policy.

1. Mine 99 blocks to that address. Try spend A at height 100. Core rejects the 99-block-old reward and preserves height 99.
2. Mine an empty height 100. Transfer the first 100 blocks to B. Compare the common parent.
3. Generate block A at 101 with spend A and block B at 101 with spend B. The competing tips have equal chainwork and different UTXO summaries. Submit B to A. Core keeps its incumbent. This tie choice is local.
4. Extend B to 102 and submit the child to A. Check the common winner, chainwork, coin count and MuHash. The original reward and output A are absent. Output B is live.

Observation arrays follow [the manifest](../manifest.toml). These observations do not establish whole-record equality. The invalid-child case, same-block dependencies, crash traces and shorter higher-work model require separate evidence.

## Invalid blocks and same-block dependencies

For the [ordered observations](../regtest/order/observations.json), use the corresponding parents listed in the manifest. Submit the serialized blocks with submitblock. Height 100 rejects the immature spend. At 101, reversing a spend and its child fails with a missing input. Putting the spend first succeeds and leaves only the child output of the pair. At 102, a second spend of the original coin on B fails. The valid sibling B-102 still succeeds. Each invalid submission left the previous tip active.
