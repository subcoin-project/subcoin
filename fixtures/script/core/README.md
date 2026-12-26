Bitcoin Core v31.0 at `6574cb40869b96b9ffc79c19dc8f4e467d60f321` supplies these vectors under the accompanying MIT license. The source hashes are in `spec/references/upstream.tsv`.

- `sighash.json` is the exact file from `src/test/data/`.
- `taproot-digests.json` retains only `keyPathSpending[0].given` from `src/test/data/bip341_wallet_vectors.json` and the seven input indices, hash types and expected signature hashes in source order. No signing material is needed.
