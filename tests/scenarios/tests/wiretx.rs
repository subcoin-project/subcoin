use sha2::{Digest, Sha256};
use subcoin_consensus::{
    Crypto, Error, Hash, OutPoint,
    merkle::{check_merkle, check_witness},
    sanity::check_transaction,
    wiretx::{decode_block, read_tx},
};
struct Sha256d;
impl Crypto for Sha256d {
    fn sha256d(&self, msg: &[u8]) -> Hash {
        Sha256::digest(Sha256::digest(msg)).into()
    }
}

fn mainnet_genesis_block() -> Vec<u8> {
    let mut b = Vec::with_capacity(285);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&[0u8; 32]);
    b.extend_from_slice(&[
        0x3b, 0xa3, 0xed, 0xfd, 0x7a, 0x7b, 0x12, 0xb2, 0x7a, 0xc7, 0x2c, 0x3e, 0x67, 0x76, 0x8f,
        0x61, 0x7f, 0xc8, 0x1b, 0xc3, 0x88, 0x8a, 0x51, 0x32, 0x3a, 0x9f, 0xb8, 0xaa, 0x4b, 0x1e,
        0x5e, 0x4a,
    ]);
    b.extend_from_slice(&1_231_006_505u32.to_le_bytes());
    b.extend_from_slice(&0x1d00_ffffu32.to_le_bytes());
    b.extend_from_slice(&2_083_236_893u32.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&[0u8; 32]);
    b.extend_from_slice(&u32::MAX.to_le_bytes());
    b.push(77);
    b.extend_from_slice(&[0x04, 0xff, 0xff, 0x00, 0x1d, 0x01, 0x04, 0x45]);
    b.extend_from_slice(b"The Times 03/Jan/2009 Chancellor on brink of second bailout for banks");
    b.extend_from_slice(&u32::MAX.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&5_000_000_000i64.to_le_bytes());
    b.push(67);
    b.push(65);
    b.extend_from_slice(&[
        0x04, 0x67, 0x8a, 0xfd, 0xb0, 0xfe, 0x55, 0x48, 0x27, 0x19, 0x67, 0xf1, 0xa6, 0x71, 0x30,
        0xb7, 0x10, 0x5c, 0xd6, 0xa8, 0x28, 0xe0, 0x39, 0x09, 0xa6, 0x79, 0x62, 0xe0, 0xea, 0x1f,
        0x61, 0xde, 0xb6, 0x49, 0xf6, 0xbc, 0x3f, 0x4c, 0xef, 0x38, 0xc4, 0xf3, 0x55, 0x04, 0xe5,
        0x1e, 0xc1, 0x12, 0xde, 0x5c, 0x38, 0x4d, 0xf7, 0xba, 0x0b, 0x8d, 0x57, 0x8a, 0x4c, 0x70,
        0x2b, 0x6b, 0xf1, 0x1d, 0x5f,
    ]);
    b.push(0xac);
    b.extend_from_slice(&0u32.to_le_bytes());
    b
}

#[test]
fn decodes_mainnet_genesis_block() {
    let raw = mainnet_genesis_block();
    let (header, txs) = decode_block(&Sha256d, &raw).unwrap();
    let expected_hash: Hash = [
        0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7,
        0x4f, 0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ];
    assert_eq!(Sha256d.sha256d(&header), expected_hash);
    assert_eq!(txs.len(), 1);
    let tx = &txs[0];
    assert_eq!(tx.version, 1);
    assert_eq!(tx.txid, header[36..68]);
    assert_eq!(tx.wtxid, tx.txid);
    assert_eq!((tx.stripped, tx.total), (204, 204));
    assert_eq!(
        tx.inputs[0].prev,
        OutPoint {
            txid: [0; 32],
            vout: u32::MAX
        }
    );
    assert_eq!(tx.outputs[0].value, 5_000_000_000);
    assert_eq!(tx.outputs[0].script.len(), 67);
}

#[test]
fn decodes_witness_tx_stripped_hash_and_multitx_block() {
    let mut body = Vec::new();
    body.push(2); // 2 inputs
    for vout in 0u32..2 {
        body.extend_from_slice(&[vout as u8 + 1; 32]);
        body.extend_from_slice(&vout.to_le_bytes());
        body.push(0); // empty scriptSig
        body.extend_from_slice(&0xffff_fffdu32.to_le_bytes());
    }
    body.push(1); // 1 output with negative value (semantic checks deferred)
    body.extend_from_slice(&(-1i64).to_le_bytes());
    body.extend_from_slice(&[0x02, 0x00, 0x14]);

    let mut stripped_wire = Vec::new();
    stripped_wire.extend_from_slice(&2u32.to_le_bytes());
    stripped_wire.extend_from_slice(&body);
    stripped_wire.extend_from_slice(&42u32.to_le_bytes());

    let mut wit_wire = Vec::new();
    wit_wire.extend_from_slice(&2u32.to_le_bytes());
    wit_wire.extend_from_slice(&[0x00, 0x01]);
    wit_wire.extend_from_slice(&body);
    wit_wire.extend_from_slice(&[0x00, 0x02, 0x00, 0x02, 0xaa, 0xbb]);
    wit_wire.extend_from_slice(&42u32.to_le_bytes());

    let mut with_tail = wit_wire.clone();
    with_tail.extend_from_slice(&[0xde, 0xad]);
    let (tx, consumed) = read_tx(&Sha256d, &with_tail).unwrap();
    assert_eq!(consumed, wit_wire.len());
    assert_eq!(tx.txid, Sha256d.sha256d(&stripped_wire));
    assert_eq!(tx.wtxid, Sha256d.sha256d(&wit_wire));
    assert_ne!(tx.txid, tx.wtxid);
    assert_eq!(
        (tx.stripped, tx.total),
        (stripped_wire.len(), wit_wire.len())
    );
    assert!(tx.inputs[0].witness.is_empty());
    assert_eq!(tx.inputs[1].witness, vec![&[][..], &[0xaa, 0xbb][..]]);

    // Empty 10-byte tx + witness tx in a block; trailing byte must fail.
    let empty_tx = [1, 0, 0, 0, 0, 0, 7, 0, 0, 0];
    let mut blk = vec![0u8; 80];
    blk.push(2);
    blk.extend_from_slice(&wit_wire);
    blk.extend_from_slice(&empty_tx);
    let (_, txs) = decode_block(&Sha256d, &blk).unwrap();
    assert_eq!(txs.len(), 2);
    assert!(txs[1].inputs.is_empty() && txs[1].outputs.is_empty() && txs[1].lock_time == 7);
    blk.push(0x00);
    assert_eq!(
        decode_block(&Sha256d, &blk),
        Err(Error::Invalid("trailing bytes after block"))
    );

    // Single empty witness element (0x01 0x00) counts as HasWitness.
    let mut one_empty_elem = vec![2, 0, 0, 0, 0, 1, 1];
    one_empty_elem.extend_from_slice(&[0; 36]);
    one_empty_elem.extend_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0, 1, 0, 0, 0, 0, 0]);
    let (tx, _) = read_tx(&Sha256d, &one_empty_elem).unwrap();
    assert_eq!(tx.inputs[0].witness, vec![&[][..]]);
}

#[test]
fn rejects_malformed_flags_compact_truncation_and_cap() {
    // Superfluous witness precedes lock_time and unknown flags (0x03).
    let sup_empty_vin = [1, 0, 0, 0, 0, 1, 0, 0];
    assert_eq!(
        read_tx(&Sha256d, &sup_empty_vin),
        Err(Error::Invalid("superfluous witness record"))
    );
    let sup_flag3 = [1, 0, 0, 0, 0, 3, 0, 0];
    assert_eq!(
        read_tx(&Sha256d, &sup_flag3),
        Err(Error::Invalid("superfluous witness record"))
    );
    // Unknown flag 0x02 decodes vin/vout first, then rejects before lock_time.
    let unk_flag2 = [1, 0, 0, 0, 0, 2, 0, 0];
    assert_eq!(
        read_tx(&Sha256d, &unk_flag2),
        Err(Error::Invalid("unknown transaction flags"))
    );
    let unk_flag2_bad_vout = [1, 0, 0, 0, 0, 2, 0, 0xfd, 0x00, 0x00];
    assert_eq!(
        read_tx(&Sha256d, &unk_flag2_bad_vout),
        Err(Error::Invalid("non-canonical compact size"))
    );
    // Inflated vin count bounded by remaining width; inner non-canonical error fires before EOF.
    let mut inflated = vec![1, 0, 0, 0, 0xfe, 0x00, 0x00, 0x00, 0x02];
    inflated.extend_from_slice(&[0; 36]);
    inflated.extend_from_slice(&[0xfd, 0x01, 0x00]);
    assert_eq!(
        read_tx(&Sha256d, &inflated),
        Err(Error::Invalid("non-canonical compact size"))
    );
    // CompactSize > MAX_SIZE and empty block / truncated header / 4M cap.
    let over_max = [1, 0, 0, 0, 0xfe, 0x01, 0x00, 0x00, 0x02];
    assert_eq!(
        read_tx(&Sha256d, &over_max),
        Err(Error::Invalid("compact size exceeds MAX_SIZE"))
    );
    assert_eq!(
        decode_block(&Sha256d, &[0u8; 79]),
        Err(Error::Invalid("truncated input"))
    );
    assert_eq!(decode_block(&Sha256d, &[0u8; 81]).unwrap().1.len(), 0);
    let over_cap = vec![0u8; 4_000_000 + 1];
    assert_eq!(
        read_tx(&Sha256d, &over_cap),
        Err(Error::Unsupported("transaction exceeds 4M byte cap"))
    );
    assert_eq!(
        decode_block(&Sha256d, &over_cap),
        Err(Error::Unsupported("block exceeds 4M byte cap"))
    );
}

#[test]
fn witness_changes_do_not_change_txid() {
    let raw = include_bytes!("../../../fixtures/regtest/fork-102/a-101.bin");
    let (header, txs) = decode_block(&Sha256d, raw).unwrap();
    assert_eq!(txs.len(), 2);
    assert_eq!((txs[0].stripped, txs[1].stripped), (144, 94));
    for tx in &txs {
        check_transaction(tx).unwrap()
    }
    check_merkle(&Sha256d, &header, &txs).unwrap();
    check_witness(&Sha256d, &txs, true).unwrap();
    assert_eq!(
        check_witness(&Sha256d, &txs, false),
        Err(Error::Invalid("unexpected-witness"))
    );
    for (i, pos) in [(0, 225), (1, 355)] {
        let mut changed = *raw;
        changed[pos] ^= 1;
        let (h, mutated) = decode_block(&Sha256d, &changed).unwrap();
        assert_eq!(h, header);
        assert_eq!(mutated[i].txid, txs[i].txid);
        assert_ne!(mutated[i].wtxid, txs[i].wtxid);
        check_merkle(&Sha256d, &h, &mutated).unwrap();
        assert_eq!(
            check_witness(&Sha256d, &mutated, true),
            Err(Error::Invalid("bad-witness-merkle-match"))
        );
    }
    let (h, odd) = decode_block(
        &Sha256d,
        include_bytes!("../../../fixtures/regtest/order/ordered-101.bin"),
    )
    .unwrap();
    assert_eq!(odd.len(), 3);
    check_merkle(&Sha256d, &h, &odd).unwrap();
    check_witness(&Sha256d, &odd, true).unwrap();
}
