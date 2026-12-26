# Taproot signature messages

## TD-01 Dispatch

On mainnet and default regtest use the actual block mask from TASK-SCR-FLAGS. Only native witness version 1 with a 32-byte program, WITNESS and TAPROOT enabled and no P2SH wrapper enters this path. Peel an annex only if at least two witness items remain and the last starts with byte 50. Include that byte in the annex. One remaining element selects key-path verification. Otherwise require a nonempty remaining stack and verify the control block and script commitment before dispatching the leaf. See TASK-SCR-341, TASK-SCR-342, BIP341 “Script validation rules” and C/src/script/interpreter.cpp lines 1900–1961.

## TD-02 Primitives

Use raw hash bytes and unsigned little-endian integers unless specified. A vector is a minimal CompactSize length followed by its bytes. An outpoint is the prior transaction ID in wire order followed by a four-byte index. Serialize a spent or new output as its signed eight-byte amount in satoshis followed by its script vector. H is one SHA256. Tag(t,b) is H(H(ASCII(t)) || H(ASCII(t)) || b). C/src/primitives/transaction.h lines 293,361 use a four-byte unsigned version.

## TD-03 Inputs and subhashes

Resolve each input against its actual prior coin in the candidate view, after earlier transactions and before this transaction spends. Unknown material defers validation. Absence in an authoritative view is a missing-input rejection. Never accept peer-supplied amounts, signatures over a different transaction or cached subhashes for stale views. For each of the following take H over a direct concatenation in transaction order, without an outer count.

| Name | Elements |
|---|---|
| P | input outpoints |
| A | spent amounts |
| K | spent script vectors |
| S | input sequences as four bytes each |
| O | serialized transaction outputs |

See C/src/validation.cpp lines 2083–2095 and C/src/script/interpreter.cpp lines 1348–1452. Compute all hashes needed for that input and keep them immutable for the invocation.

## TD-04 Message

A 64-byte signature implies type 00. For 65 bytes take the last byte as the type and forbid explicit 00. Only 01, 02, 03, 81, 82 and 83 are legal explicit types. Let base be 1 for implicit 00 or the low two bits otherwise. ANYONECANPAY means the high bit is set. For base 3 fail if the input index is outside the output vector. Build the following sequence, in order, omitting inapplicable fields entirely.

1. Epoch byte 00, type byte, transaction version and four-byte locktime.
2. Unless ANYONECANPAY, append P, A, K and S.
3. For base 1 append O. Type 00 and 01 have different messages.
4. Append one byte equal to twice the extension flag plus one if the annex is present, or twice the flag otherwise.
5. For ANYONECANPAY append the current outpoint, spent output and sequence. Otherwise append the four-byte input index.
6. For an annex append H(annex vector).
7. For base 3 append H(the corresponding serialized output).

No legacy single-output constant applies. See BIP341 “Common signature message” and C/src/script/interpreter.cpp lines 1483–1556.

## TD-05 Extension

The key path has flag 0 and no extension. For a tapscript signature under a 32-byte key use flag 1. Append Tag("TapLeaf", c0 || script vector), key-version byte 00 and the four-byte unsigned opcode index of the most recent executed CODESEPARATOR, or ffffffff if absent. Count parsed instructions from zero, including skipped instructions. A multi-byte push counts once. The digest is Tag("TapSighash", the bytes from TD-04 followed by this extension). Use BIP342 “Common signature message extension” and C/src/script/interpreter.cpp lines 1466–1468 and 1557–1569.

## TD-06 Signature predicate

Key-path signatures always enter the size check. For tapscript apply stack, numeric and budget checks first. An empty public key fails. A nonempty unknown key length skips this digest and verification, succeeding for a nonempty signature and returning false for an empty one. Under a 32-byte key an empty tapscript signature returns false without hashing. For other signatures validate the first 64 bytes against the digest and the selected 32-byte key by TASK-SCR-340. Invalid nonempty signatures at this step abort execution. CHECKSIGVERIFY consumes the operands and produces no stack item on success. See C/src/script/interpreter.cpp lines 342–386,1042–1128,1717–1741.

## TD-07 Comparison boundary

The digest caller requires a valid input index, matching spent outputs and initialized execution context. Treat a violated internal precondition as a local fault. For a well-formed call enforce size before type, then availability of the SINGLE output, then the signature predicate. Distinguish missing state from a failed signature. An unsupported leaf or policy-only restriction does not add a consensus signature check.

In tap-input.tsv use one non-witness transaction, a CompactSize count and that many spent outputs, decimal index, synthetic signature bytes, annex, script and decimal separator index. A dash means no annex or key path respectively. Raw bytes are lowercase hex. Invoke the digest boundary directly with a 32-byte key, even on synthetic outputs. An example need not be a spendable transaction. Compare tap-output.tsv by identical ID and order. Expect SIZE, HASHTYPE or the raw digest. This comparison ends immediately before the signature predicate. Run the same inputs on both networks with the flags above. The seven TD-key rows use BIP341 wallet-test-vectors.json keyPathSpending[0] public transaction data and the corresponding Core test data. No private signing material is required.
