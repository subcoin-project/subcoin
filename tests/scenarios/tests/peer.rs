use sha2::{Digest, Sha256};
use subcoin_consensus::{Crypto, Hash};
use subcoin_p2p::{session::Network::*, wire::*};

struct Hashes;

impl Crypto for Hashes {
    fn sha256d(&self, bytes: &[u8]) -> Hash {
        Sha256::digest(Sha256::digest(bytes)).into()
    }
}

fn bytes(id: &str, column: usize) -> Vec<u8> {
    let row = include_str!("../../../conformance/dispatch/peers.tsv")
        .lines()
        .find(|line| line.split('\t').next() == Some(id))
        .unwrap();
    let field = row.split('\t').nth(column).unwrap();
    let hex = field
        .strip_suffix(')')
        .unwrap()
        .split(['(', ':'])
        .next_back()
        .unwrap();
    assert!(hex.len().is_multiple_of(2));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn split_verack_and_coalesced_messages() {
    let mut raw = bytes("T05", 3);
    assert_eq!(decode(Mainnet, &raw, &Hashes), Ok(None));
    raw.extend(bytes("T06", 3));
    let frame = decode(Mainnet, &raw, &Hashes).unwrap().unwrap();
    assert_eq!(&frame.command[..6], b"verack");
    assert!(frame.payload.is_empty() && frame.rest.is_empty());
    let raw = bytes("T17", 3);
    let version = decode(Regtest, &raw, &Hashes).unwrap().unwrap();
    assert_eq!(&version.command[..7], b"version");
    let ack = decode(Regtest, version.rest, &Hashes).unwrap().unwrap();
    assert_eq!(ack.command, frame.command);
    assert!(ack.rest.is_empty());
}

#[test]
fn wire_checks_before_accepting_payload() {
    let mut raw = bytes("T29", 3);
    for len in 0..raw.len() {
        assert_eq!(decode(Regtest, &raw[..len], &Hashes), Ok(None))
    }
    let frame = decode(Regtest, &raw, &Hashes).unwrap().unwrap();
    assert_eq!(frame.payload, 0x1122334455667788u64.to_le_bytes());
    let mut cmd = [0; 12];
    cmd[..4].copy_from_slice(b"pong");
    assert_eq!(
        encode_frame(Regtest, cmd, frame.payload, &Hashes).unwrap(),
        bytes("T29", 5)
    );
    assert_eq!(
        decode(Mainnet, &bytes("T10", 3), &Hashes),
        Err(WireError::BadChecksum)
    );
    raw.truncate(24);
    raw[16..20].copy_from_slice(&4_000_001u32.to_le_bytes());
    assert_eq!(decode(Regtest, &raw, &Hashes), Err(WireError::Oversize));
    raw[14] = 1;
    assert_eq!(decode(Regtest, &raw, &Hashes), Err(WireError::BadCommand));
    assert_eq!(decode(Mainnet, &raw, &Hashes), Err(WireError::BadMagic));
}

#[test]
fn shared_budget_backpressures_before_read() {
    assert!(can_read(532_000_000, 4_000_000, 2_000_000, 2_000_000));
    assert!(can_read(536_870_908, 0, 3, 1));
    assert!(!can_read(536_870_908, 0, 3, 2));
    assert!(!can_read(536_870_908, 5, 0, 1));
    assert!(!can_read(usize::MAX, 0, 0, 1));
    assert!(!can_read(0, 0, usize::MAX, 1));
}
