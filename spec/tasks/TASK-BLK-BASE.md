# TASK-BLK-BASE Context-Free Block Checks and Txid Root

## Metadata

- **IDs** TASK-BLK-BASE, FMT-BLK-BASE, EV-BLK-BASE
- **Owner and status** BlockChecks, consensus, M1b subset / M2 native
- **Core pin** C at Bitcoin Core v31.0 commit 6574cb40869b96b9ffc79c19dc8f4e467d60f321
- **Core locations** C/src/validation.cpp#L3869-L3890, C/src/validation.cpp#L3950-L4015, C/src/consensus/consensus.h#L13-L21, C/src/consensus/merkle.cpp#L46-L74, C/src/consensus/tx_verify.cpp#L112-L124
- **Inputs** Full rule takes block, consensusParams, fCheckPOW, fCheckMerkleRoot. Projection takes FMT-BLK-BASE bytes.
- **Dependencies** CheckBlockHeader, CheckTransaction, GetLegacySigOpCount, SHA256d
- **Activation** Always active on mainnet (0) and default regtest (1), no overrides or BIP9 gate, using MAX_BLOCK_WEIGHT 4000000, MAX_BLOCK_SIGOPS_COST 80000, WITNESS_SCALE_FACTOR 4
- **Applicability** All blocks except genesis initialization
- **Exclusions** Signet solution (C/src/validation.cpp#L3963-L3965), witness commitment, witness weight, P2SH and witness sigops, contextual and UTXO checks

## Clauses

- R-BLK-BASE-01 Require CheckBlockHeader before body checks (C/src/validation.cpp#L3959-L3960, C/src/validation.cpp#L3860-L3867).
- R-BLK-BASE-02 Compute iterative SHA256d over block-order raw 32-byte txids, duplicating odd trailing hashes per level, and reject headerRoot mismatch as BLOCK_MUTATED bad-txnmrklroot (C/src/validation.cpp#L3873-L3880, C/src/consensus/merkle.cpp#L46-L74).
- R-BLK-BASE-03 Flag mutation when paired siblings (2k, 2k+1) match before odd duplication at any level, rejecting as BLOCK_MUTATED bad-txns-duplicate only after R-BLK-BASE-02 passes (C/src/validation.cpp#L3885-L3890, C/src/consensus/merkle.cpp#L46-L63).
- R-BLK-BASE-04 Require vtx non-empty and vtx.size()*4 <= 4000000, else BLOCK_CONSENSUS bad-blk-length (C/src/validation.cpp#L3979-L3980, C/src/consensus/consensus.h#L15-L21).
- R-BLK-BASE-05 Require non-witness serialized size GetSerializeSize(TX_NO_WITNESS(block))*4 <= 4000000, separate from R-BLK-BASE-04, else BLOCK_CONSENSUS bad-blk-length (C/src/validation.cpp#L3979-L3980).
- R-BLK-BASE-06 Require vtx[0] coinbase (bad-cb-missing) and vtx[1..] non-coinbase (bad-cb-multiple), both BLOCK_CONSENSUS (C/src/validation.cpp#L3983-L3987).
- R-BLK-BASE-07 Require CheckTransaction on every tx including duplicate inputs CVE-2018-17144, else BLOCK_CONSENSUS (C/src/validation.cpp#L3991-L4000, C/src/consensus/tx_check.cpp#L11-L60).
- R-BLK-BASE-08 Require sum(GetLegacySigOpCount(tx))*4 <= 80000 over scriptSig and scriptPubKey GetSigOpCount(false), separate from weight, else BLOCK_CONSENSUS bad-blk-sigops (C/src/validation.cpp#L4003-L4009, C/src/consensus/tx_verify.cpp#L112-L124, C/src/script/script.cpp#L159-L181).
- R-BLK-BASE-09 Project FMT-BLK-BASE purely for leafCount bounds, txid root equality, and CVE-2012-2459 mutation, with no host calls or state effects.

## Format FMT-BLK-BASE

Fixed-width little endian numbers, raw 32-byte internal-order hashes, exact length 38 + 32*leafCount, no trailing bytes.

- Byte 0 u8 version = 1
- Byte 1 u8 network = 0 (mainnet) or 1 (default regtest)
- Bytes 2..34 bytes32 headerRoot (raw hashMerkleRoot)
- Bytes 34..38 u32 leafCount in 0..1000000
- Bytes 38.. bytes32[leafCount] txids in block order

Output is one hex byte, empty payload, no side effects, strict precedence. Single leaf yields txids[0] with mutated false. Reserved 03 (missing context) and 04 (future time) never emit.

- 01 local dispatch (bad version, network, length, trailing bytes, or leafCount > 1000000)
- 02 consensus predicate (leafCount == 0)
- 05 delivery mutation (computed root != headerRoot, precedes 06)
- 06 delivery mutation (root matches headerRoot and paired-sibling mutation detected)
- 00 success (leafCount 1..1000000, matching root, no mutation)

## Semantics, Ambiguity, and Obligations

- **Failure classes** Consensus failures (02, R-BLK-BASE-04..08) invalidate blocks. Delivery mutations (05, 06, R-BLK-BASE-02..03) map to BLOCK_MUTATED and must not invalidate headers. Local dispatch (01) signals framing errors. Operational flags fChecked, m_checked_merkle_root, fCheckPOW, fCheckMerkleRoot (C/src/validation.cpp#L3871-L3871, C/src/validation.cpp#L3954-L3955, C/src/validation.cpp#L4011-L4012, C/src/validation.cpp#L3892-L3892) are local controls, not consensus rules.
- **Ambiguity** Core CheckMerkleRoot precedes vtx.empty() and returns zero hash for empty leaves, emitting bad-txnmrklroot for non-zero headerRoot and bad-blk-length for zero headerRoot. FMT-BLK-BASE always returns 02 for leafCount == 0 before root checks.
- **Caller obligations** A 00 projection result never implies full CheckBlock or historical chain validity. Full-rule callers must run CheckBlockHeader, hash non-witness tx serializations into txids, enforce R-BLK-BASE-05..08, keep headers valid on 05 or 06, and later run ContextualCheckBlock and ConnectBlock (C/src/validation.cpp#L4161-L4218, C/src/validation.cpp#L2292-L2310).

## Field Annotations

- Single leaf -> 00 (version 1, network 0, leafCount 1, headerRoot == txids[0])
- Odd count -> 00 (version 1, network 1, leafCount 3, distinct leaves, odd duplicate)
- Bad frame -> 01 (version 2, network 2, leafCount 1000001, or trailing byte)
- Zero leaves -> 02 (version 1, network 0, leafCount 0, any headerRoot)
- Mismatch beats mutation -> 05 (leafCount 2, [A,A], headerRoot != SHA256d(A||A))
- Mutated delivery -> 06 (leafCount 2, [A,A], headerRoot == SHA256d(A||A))

## Proof Obligations

- **Totality** Every input yields one status byte. A well-formed frame uses exactly 38 + 32*leafCount bytes.
- **Precedence** Strict order 01, 02, 05, 06, 00 with sibling checks before odd duplication.
- **Delivery isolation** Callers never mark headers invalid on 05 or 06 alone.

For the tree, hash each left child concatenated with its right child twice with SHA-256. A single remaining leaf is already the root. A bad empty-body delivery with a mismatching root must never poison header validity. The projected 02 alone cannot authorize that decision. Count each CHECKSIG or CHECKSIGVERIFY as one and each CHECKMULTISIG or CHECKMULTISIGVERIFY as 20 for legacy counting. Stop scanning each script at a malformed opcode or truncated push.
