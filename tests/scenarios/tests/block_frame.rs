use subcoin_consensus::Crypto;
use subcoin_node::crypto::ScriptVerifier;
use subcoin_p2p::inbound::{
    BLOCK_COMMAND, BlockInfo, CompleteFrame, FeedEvent, InboundError, InboundFramer, Reservation,
};
use subcoin_p2p::session::Network;

const FIXTURE: &[u8] = include_bytes!("../../../fixtures/regtest/plain/c001.bin");

fn frame(crypto: &ScriptVerifier, command: [u8; 12], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + payload.len());
    out.extend_from_slice(&Network::Regtest.magic());
    out.extend_from_slice(&command);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crypto.sha256d(payload)[..4]);
    out.extend_from_slice(payload);
    out
}

#[test]
fn block_frame_header_body_boundary_and_following_verack() {
    let crypto = ScriptVerifier::new();
    let expected = crypto.sha256d(&FIXTURE[..80]);
    let block_wire = frame(&crypto, BLOCK_COMMAND, FIXTURE);
    let verack_wire = frame(&crypto, *b"verack\0\0\0\0\0\0", &[]);
    let mut framer: InboundFramer<u32> = InboundFramer::new(Network::Regtest);

    let r1 = framer
        .feed(FIXTURE.len(), &block_wire[..24], &crypto, |_| {
            panic!("no prefix yet")
        })
        .unwrap();
    assert_eq!((r1.consumed, r1.event), (24, FeedEvent::NeedMore));

    let r2 = framer
        .feed(FIXTURE.len(), &block_wire[24..104], &crypto, |p| {
            assert_eq!(p.hash, expected);
            assert_eq!(&p.header_bytes[..], &FIXTURE[..80]);
            assert_eq!(p.payload_len as usize, FIXTURE.len());
            Some(Reservation {
                reserved_bytes: FIXTURE.len(),
                meta: 0x51,
            })
        })
        .unwrap();
    assert_eq!((r2.consumed, r2.event), (80, FeedEvent::NeedMore));
    assert_eq!(framer.owned_reservation(), FIXTURE.len());

    let mut stream = block_wire[104..].to_vec();
    stream.extend_from_slice(&verack_wire);
    let r3 = framer
        .feed(FIXTURE.len(), &stream, &crypto, |_| {
            panic!("prefix already matched")
        })
        .unwrap();
    assert_eq!(r3.consumed, FIXTURE.len() - 80);
    assert_eq!(
        r3.event,
        FeedEvent::Frame(CompleteFrame {
            command: BLOCK_COMMAND,
            payload: FIXTURE.to_vec(),
            block: Some(BlockInfo {
                hash: expected,
                reservation: Some(Reservation {
                    reserved_bytes: FIXTURE.len(),
                    meta: 0x51
                }),
            }),
        })
    );

    let r4 = framer
        .feed(0, &stream[r3.consumed..], &crypto, |_| {
            panic!("not a block")
        })
        .unwrap();
    assert_eq!(r4.consumed, 24);
    assert_eq!(
        r4.event,
        FeedEvent::Frame(CompleteFrame {
            command: *b"verack\0\0\0\0\0\0",
            payload: Vec::new(),
            block: None,
        })
    );
}

#[test]
fn block_frame_wrong_checksum_rejects() {
    let crypto = ScriptVerifier::new();
    let mut bad = frame(&crypto, BLOCK_COMMAND, FIXTURE);
    bad[20] ^= 0x01;
    let mut framer: InboundFramer<u32> = InboundFramer::new(Network::Regtest);
    assert_eq!(
        framer.feed(FIXTURE.len(), &bad, &crypto, |_| None),
        Err(InboundError::BadChecksum)
    );
    assert!(framer.is_closed());
}
