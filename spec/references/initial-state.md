# Chain initialization

## IN-01 Network identity

Select mainnet or default regtest before reading state. Reject parameter overrides and an existing store for a different network or rule set. Pin the exact genesis bytes in genesis.tsv, indexed by network 0 or 1. Rows are independent. Compare bytes before indexing, recompute the double-SHA256 of the 80-byte header, validate target and proof, and verify the sole stripped transaction ID against the header root. These hashes use display order.

| Network | Block hash | Bits | Time | Nonce | Initial chainwork |
|---|---|---|---|---|---|
| 0 | 000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f | 1d00ffff | 1231006505 | 2083236893 | 4295032833 |
| 1 | 0f9188f13cb7b2c71f2a335e3a4fc328bf5beb436012afca590b1a11466e2206 | 207fffff | 1296688602 | 2 | 2 |

Both roots are 4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b. Version is 1. The parent is zero. See C/src/kernel/chainparams.cpp lines 134–137 and 634–637. Store and compare internal hashes in raw order.

## IN-02 Bootstrap

An empty directory under exclusive ownership permits a single atomic bootstrap. Install height 0, the exact active pointer and index, context, verified chainwork, no spendable outputs, no undo, generation 1, namespace 1, zero operation sequence and watermark, no pending operation and no service claim. Genesis bypasses positive-height rules per CO-02. Return install-empty. A mismatched fixture returns wrong-network without installing anything. Any nonempty directory without a complete consistent bootstrap requires recovery or quarantine. Never overwrite it as an empty directory. No reply or service is allowed before the durable initial generation.

## IN-03 Context-free boundary vectors

For block-bounds.tsv expand prefix_hex, count copies of octet, then suffix_hex, in that order. Limit the result to 1000001 bytes and check the SHA256. Compare default-regtest CheckBlock with PoW and Merkle checks on. These isolated candidates supply no contextual ancestry. A successful response does not create coins. At output lengths 10000, 10001 and 10002 the context-free transaction is permitted. Run the parent-view BIP30 scan before insertion. Only the first of these three scripts is eligible for insertion. For longer scripts bypass FMT-COIN-VIEW as specified. Archive checks and a direct disconnect have separate scopes. Require forward reconstruction for a repeat crossing and preserve the original before-image as an additional consistency check.
