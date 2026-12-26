# TASK-BLK-141 WitnessCommitment v1

## Metadata

- IDs TASK-BLK-141 v1 (WitnessCommitment, M1b subset / M2 native, B1 S1), FMT-BLK-141, EV-BLK-141 (BIP 141 Deployed, see feature_segwit.py for scenarios).
- Owner block validation. See `B/bip-0141.mediawiki` at `79c931ea252c154f3afee2e2ca2c174f329e97cc`, Commitment structure.
- Core C pinned at Bitcoin Core v31.0 commit 6574cb40869b96b9ffc79c19dc8f4e467d60f321.
- Locations C/src/validation.cpp#L3902-L3948, C/src/validation.cpp#L4198-L4216. See C/src/consensus/validation.h#L18-L18, C/src/consensus/validation.h#L146-L165, C/src/consensus/merkle.cpp#L76-L85, C/src/consensus/tx_verify.cpp#L126-L158.
- Applicability and activation BIP 141 mainnet (00) H 481824 and default regtest (01) H 0, no overrides, valid H in 1..2147483647.

## Scope, Dependencies, and Exclusions

Pure rule projection with no host calls, state changes, or transactions. Passing never proves full historical block validity.

- Caller supplies 32-byte raw witnessRoot (BlockWitnessMerkleRoot, 32-byte zero coinbase wtxid) and ensures coinbase tx with >= 1 input.
- Caller checks block weight <= 4000000 (base * 3 + total) strictly after 00 so witness padding cannot trigger permanent BLOCK_CONSENSUS rejection.
- Caller checks sigop cost (legacy and P2SH sigops times WITNESS_SCALE_FACTOR, value 4 in C/src/consensus/consensus.h#L21-L21, plus witness sigops) and script flags separately.
- Excludes block decoding, transactions, merkle computation, H 0, weight, sigops, and script flags.

## FMT-BLK-141 Input Frame

Contract v1 deterministic frame, unsigned LE integers, raw 32-byte hashes, total <= 4000100 bytes, no trailing bytes.

1. version u8 equal 01.
2. network u8 (00 mainnet, 01 default regtest).
3. H u32 (1..2147483647).
4. anyWitness u8 (00 false, 01 true).
5. coinbaseReservedShape u8 (00 absent, 01 one 32-byte item, 02 other nonempty).
6. reservedValue 32 raw bytes iff coinbaseReservedShape is 01.
7. witnessRoot 32 raw bytes (caller witness merkle root).
8. outputCount u32 (1..111111).
9. outputs repeated outputCount times, each u32 scriptLength (0..1000000) plus raw bytes.

## Normative Clauses

- R-BLK-141-01 Return only 01 on length > 4000100, truncation, trailing bytes, or out-of-domain fields.
- R-BLK-141-02 Return only 01 if coinbaseReservedShape is 01 or 02 with anyWitness 00.
- R-BLK-141-03 Activate enforcement iff network 01 or (network 00 and H >= 481824).
- R-BLK-141-04 When inactive, no output is an applicable commitment.
- R-BLK-141-05 When active, pick highest index with scriptLength >= 38 and prefix 6a24aa21a9ed, ignoring bytes past offset 37.
- R-BLK-141-06 No applicable commitment with anyWitness 01 returns 02.
- R-BLK-141-07 No applicable commitment with anyWitness 00 returns 00 plus ffffffff.
- R-BLK-141-08 Applicable commitment with coinbaseReservedShape != 01 returns 05.
- R-BLK-141-09 Applicable commitment with coinbaseReservedShape 01 compares SHA256(SHA256(witnessRoot || reservedValue)) to the 32 bytes at offset 6 of the selected output, returning 06 on mismatch.
- R-BLK-141-10 On match, return 00 plus selected index as u32 LE.
- R-BLK-141-11 Emit no other bytes, host calls, or state changes.

## Precedence and Failures

Order is framing (01), activation and selection, unexpected witness (02), shape (05), digest (06), success (00). All tags are hex.

- 00 success with u32 LE index or ffffffff. Caller runs contextual consensus next.
- 01 local dispatch failure (envelope, bounds, length, trailing bytes, anyWitness/shape contradiction).
- 02, 05, 06 mutated delivery failures (Core BLOCK_MUTATED unexpected-witness, bad-witness-nonce-size, bad-witness-merkle-match). Reject delivery without banning the block hash.
- 03 missing context and 04 future time are unused Contract v1 operational tags.
- After 00 check final weight and later contextual sigops. The legacy sigop lower bound runs earlier. Cache permanent invalidity only for a fully bound, unmutated candidate after classification by the caller.

## Field Annotation Examples

All examples use version 01.

- Positive match (network 00, H 481824, anyWitness 01, shape 01, reservedValue, matching outputs 0 and 2) returns 00 plus index 2.
- Positive absence (network 00, H 481824, anyWitness 00, shape 00, non-matching output) returns 00 plus ffffffff.
- Negative pre-activation (network 00, H 481823, anyWitness 01, shape 01, matching output) returns 02.
- Negative shape (network 01, H 1, anyWitness 00, shape 00, matching output 0) returns 05.
- Negative mismatch (network 01, H 1, anyWitness 01, shape 01, wrong digest) returns 06.
- Negative framing (network 01, H 1, anyWitness 00, shape 02) returns 01.

## Proof Obligations

- Framing proves length <= 4000100, exact consumption, domains, and anyWitness/shape consistency return 01 first.
- Selection proves highest match wins, trailing bytes past offset 37 pass, and mainnet H < 481824 ignores matches.
- Separation proves 02, 05, 06 stay mutated-delivery rejections while caller weight failure stays post-00 consensus.
