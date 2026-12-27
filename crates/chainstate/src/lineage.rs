//! Pure `no_std` sequential chainstate lineage for pinned Bitcoin Core v31.0
//! mainnet and default regtest. Reconstructable from validated headers; carries
//! no spendable coins and never grants authorization to persist or publish.

use subcoin_consensus::ancestry::{Context, contextual_header};
use subcoin_consensus::difficulty::block_work;
use subcoin_consensus::flags::Network;
use subcoin_consensus::median::{MAX_MTP_WINDOW as MTP_WINDOW, from_ring};
use subcoin_consensus::precheck::{Block, PrecheckError};
use subcoin_consensus::{Crypto, Error, Hash};

use crate::{Fault, Tip, add_work};

/// Fixed canonical encoding length for persisted [`Lineage`] ancestry context:
/// `bits(4) || times[11](44) || epoch_first_time(4) || bip34_present(1) || bip34_hash(32)`.
pub const CONTEXT_BYTES: usize = 85;

const GENESIS_LEN: usize = 285;

const GENESIS_MERKLE_ROOT: Hash = [
    0x3b, 0xa3, 0xed, 0xfd, 0x7a, 0x7b, 0x12, 0xb2, 0x7a, 0xc7, 0x2c, 0x3e, 0x67, 0x76, 0x8f, 0x61,
    0x7f, 0xc8, 0x1b, 0xc3, 0x88, 0x8a, 0x51, 0x32, 0x3a, 0x9f, 0xb8, 0xaa, 0x4b, 0x1e, 0x5e, 0x4a,
];
const MAINNET_GENESIS_HASH: Hash = [
    0x6f, 0xe2, 0x8c, 0x0a, 0xb6, 0xf1, 0xb3, 0x72, 0xc1, 0xa6, 0xa2, 0x46, 0xae, 0x63, 0xf7, 0x4f,
    0x93, 0x1e, 0x83, 0x65, 0xe1, 0x5a, 0x08, 0x9c, 0x68, 0xd6, 0x19, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const REGTEST_GENESIS_HASH: Hash = [
    0x06, 0x22, 0x6e, 0x46, 0x11, 0x1a, 0x0b, 0x59, 0xca, 0xaf, 0x12, 0x60, 0x43, 0xeb, 0x5b, 0xbf,
    0x28, 0xc3, 0x4f, 0x3a, 0x5e, 0x33, 0x2a, 0x1f, 0xc7, 0xb2, 0xb7, 0x3c, 0xf1, 0x88, 0x91, 0x0f,
];
const MAINNET_TAIL: [u8; 12] = [
    0x29, 0xab, 0x5f, 0x49, 0xff, 0xff, 0x00, 0x1d, 0x1d, 0xac, 0x2b, 0x7c,
];
const REGTEST_TAIL: [u8; 12] = [
    0xda, 0xe5, 0x49, 0x4d, 0xff, 0xff, 0x7f, 0x20, 0x02, 0x00, 0x00, 0x00,
];
const GENESIS_PUBKEY: [u8; 65] = [
    0x04, 0x67, 0x8a, 0xfd, 0xb0, 0xfe, 0x55, 0x48, 0x27, 0x19, 0x67, 0xf1, 0xa6, 0x71, 0x30, 0xb7,
    0x10, 0x5c, 0xd6, 0xa8, 0x28, 0xe0, 0x39, 0x09, 0xa6, 0x79, 0x62, 0xe0, 0xea, 0x1f, 0x61, 0xde,
    0xb6, 0x49, 0xf6, 0xbc, 0x3f, 0x4c, 0xef, 0x38, 0xc4, 0xf3, 0x55, 0x04, 0xe5, 0x1e, 0xc1, 0x12,
    0xde, 0x5c, 0x38, 0x4d, 0xf7, 0xba, 0x0b, 0x8d, 0x57, 0x8a, 0x4c, 0x70, 0x2b, 0x6b, 0xf1, 0x1d,
    0x5f,
];
const MAINNET_GENESIS: [u8; GENESIS_LEN] = build_genesis(&MAINNET_TAIL);
const REGTEST_GENESIS: [u8; GENESIS_LEN] = build_genesis(&REGTEST_TAIL);

struct Params {
    genesis: &'static [u8; GENESIS_LEN],
    hash: Hash,
    epoch_interval: u32,
    bip34_height: u32,
}

const fn params(network: Network) -> Params {
    match network {
        Network::Mainnet => Params {
            genesis: &MAINNET_GENESIS,
            hash: MAINNET_GENESIS_HASH,
            epoch_interval: 2_016,
            bip34_height: 227_931,
        },
        Network::Regtest => Params {
            genesis: &REGTEST_GENESIS,
            hash: REGTEST_GENESIS_HASH,
            epoch_interval: 144,
            bip34_height: 1,
        },
    }
}

const fn put(dst: &mut [u8; GENESIS_LEN], mut at: usize, src: &[u8]) -> usize {
    let mut i = 0;
    while i < src.len() {
        dst[at] = src[i];
        at += 1;
        i += 1;
    }
    at
}

const fn build_genesis(tail: &[u8; 12]) -> [u8; GENESIS_LEN] {
    let mut out = [0u8; GENESIS_LEN];
    let mut at = put(&mut out, 0, &[1, 0, 0, 0]);
    at += 32;
    at = put(&mut out, at, &GENESIS_MERKLE_ROOT);
    at = put(&mut out, at, tail);
    at = put(&mut out, at, &[1, 1, 0, 0, 0, 1]);
    at += 32;
    at = put(
        &mut out,
        at,
        &[
            0xff, 0xff, 0xff, 0xff, 0x4d, 0x04, 0xff, 0xff, 0x00, 0x1d, 0x01, 0x04, 0x45,
        ],
    );
    at = put(
        &mut out,
        at,
        b"The Times 03/Jan/2009 Chancellor on brink of second bailout for banks",
    );
    at = put(
        &mut out,
        at,
        &[
            0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0xf2, 0x05, 0x2a, 0x01, 0x00, 0x00, 0x00, 0x43,
            0x41,
        ],
    );
    at = put(&mut out, at, &GENESIS_PUBKEY);
    let end = put(&mut out, at, &[0xac, 0, 0, 0, 0]);
    assert!(end == GENESIS_LEN);
    out
}

/// Sequential O(1) header-ancestry and work state for mainnet or default regtest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lineage {
    network: Network,
    tip: Tip,
    bits: u32,
    times: [u32; MTP_WINDOW],
    epoch_first_time: u32,
    bip34_hash: Option<Hash>,
}

impl Lineage {
    pub const fn genesis_bytes(network: Network) -> &'static [u8] {
        params(network).genesis
    }

    /// Verifies pinned genesis bytes, PoW, merkle root, and initial work.
    /// Installs no spendable coins and never grants persistence authority.
    pub fn genesis(
        crypto: &impl Crypto,
        network: Network,
        bytes: &[u8],
    ) -> Result<Self, PrecheckError> {
        let p = params(network);
        if bytes != p.genesis {
            return Err(PrecheckError::Invalid("wrong-network"));
        }
        let block = Block::check(crypto, bytes, network)?;
        if block.version() != 1
            || block.prev_block() != [0u8; 32]
            || block.merkle_root() != GENESIS_MERKLE_ROOT
            || block.txs().len() != 1
        {
            return Err(PrecheckError::Invalid("bad-genesis"));
        }
        let hash = block.hash();
        if hash != p.hash {
            return Err(PrecheckError::Invalid("bad-genesis-hash"));
        }
        let bits = block.bits();
        let work = block_work(network, bits).map_err(map_error)?;
        let time = block.time();
        let mut times = [0u32; MTP_WINDOW];
        times[0] = time;
        Ok(Self {
            network,
            tip: Tip {
                hash,
                height: 0,
                work,
            },
            bits,
            times,
            epoch_first_time: time,
            bip34_hash: None,
        })
    }

    pub fn tip(&self) -> Tip {
        self.tip
    }

    pub fn context(&self, now: u64) -> Context {
        Context {
            network: self.network,
            parent_hash: self.tip.hash,
            parent_height: self.tip.height,
            parent_bits: self.bits,
            parent_time: self.times[(self.tip.height % MTP_WINDOW as u32) as usize],
            parent_mtp: self.mtp(),
            epoch_first_time: Some(self.epoch_first_time),
            bip34_ancestor: self.bip34_hash,
            now,
        }
    }

    pub fn advance(
        &self,
        crypto: &impl Crypto,
        header: &[u8; 80],
        now: u64,
    ) -> Result<Self, PrecheckError> {
        let ctx = self.context(now);
        let gain = contextual_header(crypto, header, &ctx).map_err(map_error)?;
        let height = self
            .tip
            .height
            .checked_add(1)
            .ok_or(PrecheckError::Resource("height-overflow"))?;
        let work =
            add_work(self.tip.work, gain).ok_or(PrecheckError::Resource("chainwork-overflow"))?;
        let hash = crypto.sha256d(header);
        let time = u32::from_le_bytes([header[68], header[69], header[70], header[71]]);
        let bits = u32::from_le_bytes([header[72], header[73], header[74], header[75]]);
        let p = params(self.network);
        let mut times = self.times;
        times[(height % MTP_WINDOW as u32) as usize] = time;
        let epoch_first_time = if height % p.epoch_interval == 0 {
            time
        } else {
            self.epoch_first_time
        };
        let bip34_hash = if height == p.bip34_height {
            Some(hash)
        } else {
            self.bip34_hash
        };
        Ok(Self {
            network: self.network,
            tip: Tip { hash, height, work },
            bits,
            times,
            epoch_first_time,
            bip34_hash,
        })
    }

    fn mtp(&self) -> u32 {
        from_ring(&self.times, self.tip.height)
    }

    /// Encodes the non-tip ancestry state needed to resume or branch at this block in O(1).
    pub fn encode_context(&self) -> [u8; CONTEXT_BYTES] {
        let mut out = [0u8; CONTEXT_BYTES];
        out[0..4].copy_from_slice(&self.bits.to_le_bytes());
        for (i, t) in self.times.iter().enumerate() {
            let start = 4 + i * 4;
            out[start..start + 4].copy_from_slice(&t.to_le_bytes());
        }
        out[48..52].copy_from_slice(&self.epoch_first_time.to_le_bytes());
        if let Some(h) = self.bip34_hash {
            out[52] = 1;
            out[53..85].copy_from_slice(&h);
        }
        out
    }

    /// Reconstructs a validated [`Lineage`] directly from persisted `(tip, context)` bytes.
    pub fn from_persisted(
        network: Network,
        tip: Tip,
        bytes: &[u8; CONTEXT_BYTES],
    ) -> Result<Self, Fault> {
        if tip.height == 0 || tip.work == [0; 4] {
            return Err(Fault::Corrupt);
        }
        let bits = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if bits == 0 {
            return Err(Fault::Corrupt);
        }
        let mut times = [0u32; MTP_WINDOW];
        for (i, slot) in times.iter_mut().enumerate() {
            let s = 4 + i * 4;
            *slot = u32::from_le_bytes([bytes[s], bytes[s + 1], bytes[s + 2], bytes[s + 3]]);
        }
        let epoch_first_time = u32::from_le_bytes([bytes[48], bytes[49], bytes[50], bytes[51]]);
        let p = params(network);
        let expect_bip34 = tip.height >= p.bip34_height;
        let bip34_hash = match bytes[52] {
            0 if !expect_bip34 => {
                if bytes[53..85].iter().any(|&b| b != 0) {
                    return Err(Fault::Corrupt);
                }
                None
            }
            1 if expect_bip34 => {
                let h: Hash = bytes[53..85].try_into().map_err(|_| Fault::Corrupt)?;
                Some(h)
            }
            _ => return Err(Fault::Corrupt),
        };
        Ok(Self {
            network,
            tip,
            bits,
            times,
            epoch_first_time,
            bip34_hash,
        })
    }
}

fn map_error(err: Error) -> PrecheckError {
    match err {
        Error::Invalid(reason) => PrecheckError::Invalid(reason),
        Error::Deferred(reason) => PrecheckError::Deferred(reason),
        Error::Unsupported(reason) => PrecheckError::Unsupported(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    // Scenario tests run both pinned genesis records with the real crypto adapter.
    struct GenesisHashes;
    impl Crypto for GenesisHashes {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            if msg == &MAINNET_GENESIS[..80] {
                MAINNET_GENESIS_HASH
            } else if msg == &REGTEST_GENESIS[..80] {
                REGTEST_GENESIS_HASH
            } else if msg == &MAINNET_GENESIS[81..] {
                GENESIS_MERKLE_ROOT
            } else {
                panic!("unexpected fixture bytes")
            }
        }
    }

    struct ToyCrypto(Option<Hash>);
    impl Crypto for ToyCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            if let Some(h) = self.0 {
                return h;
            }
            let mut out = [0u8; 32];
            let mut s = 0xcbf2_9ce4_8422_2325u64;
            for &b in msg {
                s = (s ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
            out[..8].copy_from_slice(&s.to_le_bytes());
            out
        }
    }

    struct ZeroHeaderCrypto;
    impl Crypto for ZeroHeaderCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            if msg.len() == 80 {
                [0u8; 32]
            } else {
                GenesisHashes.sha256d(msg)
            }
        }
    }

    fn hdr(ver: i32, prev: Hash, time: u32, bits: u32, nonce: u32) -> [u8; 80] {
        let mut out = [0u8; 80];
        out[0..4].copy_from_slice(&ver.to_le_bytes());
        out[4..36].copy_from_slice(&prev);
        out[68..72].copy_from_slice(&time.to_le_bytes());
        out[72..76].copy_from_slice(&bits.to_le_bytes());
        out[76..80].copy_from_slice(&nonce.to_le_bytes());
        out
    }

    #[test]
    fn persisted_context_round_trip_and_rejections() {
        let g = Lineage::genesis(&GenesisHashes, Network::Regtest, &REGTEST_GENESIS).unwrap();
        let h1 = hdr(4, g.tip().hash, 1_296_688_612, 0x207f_ffff, 1);
        let l1 = g.advance(&ToyCrypto(None), &h1, 1_296_688_612).unwrap();
        let enc = l1.encode_context();
        let dec = Lineage::from_persisted(Network::Regtest, l1.tip(), &enc).unwrap();
        assert_eq!(dec, l1);

        // Height 0 must use genesis(), not from_persisted().
        assert_eq!(
            Lineage::from_persisted(Network::Regtest, g.tip(), &enc),
            Err(Fault::Corrupt)
        );
        // Missing BIP34 hash at regtest height >= 1 must fail closed.
        let mut bad = enc;
        bad[52] = 0;
        bad[53..85].fill(0);
        assert_eq!(
            Lineage::from_persisted(Network::Regtest, l1.tip(), &bad),
            Err(Fault::Corrupt)
        );
        // Zero bits must fail closed.
        let mut bad_bits = enc;
        bad_bits[0..4].fill(0);
        assert_eq!(
            Lineage::from_persisted(Network::Regtest, l1.tip(), &bad_bits),
            Err(Fault::Corrupt)
        );
    }

    #[test]
    fn genesis_pinned_vectors_and_crypto_checks() {
        let m = Lineage::genesis(&GenesisHashes, Network::Mainnet, &MAINNET_GENESIS).unwrap();
        assert_eq!(
            m.tip(),
            Tip {
                hash: MAINNET_GENESIS_HASH,
                height: 0,
                work: [4_295_032_833, 0, 0, 0]
            }
        );
        assert_eq!(
            m.context(1_231_006_505),
            Context {
                network: Network::Mainnet,
                parent_hash: MAINNET_GENESIS_HASH,
                parent_height: 0,
                parent_bits: 0x1d00_ffff,
                parent_time: 1_231_006_505,
                parent_mtp: 1_231_006_505,
                epoch_first_time: Some(1_231_006_505),
                bip34_ancestor: None,
                now: 1_231_006_505,
            }
        );
        let r = Lineage::genesis(&GenesisHashes, Network::Regtest, &REGTEST_GENESIS).unwrap();
        assert_eq!(
            r.tip(),
            Tip {
                hash: REGTEST_GENESIS_HASH,
                height: 0,
                work: [2, 0, 0, 0]
            }
        );
        assert_eq!(r.context(0).bip34_ancestor, None);
        assert_eq!(r.context(0).epoch_first_time, Some(1_296_688_602));
        assert_eq!(
            Lineage::genesis(&GenesisHashes, Network::Regtest, &MAINNET_GENESIS),
            Err(PrecheckError::Invalid("wrong-network"))
        );
        assert_eq!(
            Lineage::genesis(&GenesisHashes, Network::Mainnet, &REGTEST_GENESIS),
            Err(PrecheckError::Invalid("wrong-network"))
        );
        let mut flipped = MAINNET_GENESIS;
        flipped[GENESIS_LEN - 1] ^= 1;
        assert_eq!(
            Lineage::genesis(&GenesisHashes, Network::Mainnet, &flipped),
            Err(PrecheckError::Invalid("wrong-network"))
        );
        assert_eq!(
            Lineage::genesis(&GenesisHashes, Network::Mainnet, &MAINNET_GENESIS[..80]),
            Err(PrecheckError::Invalid("wrong-network"))
        );
        assert_eq!(
            Lineage::genesis(
                &ToyCrypto(Some([0xff; 32])),
                Network::Mainnet,
                &MAINNET_GENESIS
            ),
            Err(PrecheckError::Invalid("high-hash"))
        );
        assert_eq!(
            Lineage::genesis(
                &ToyCrypto(Some([0; 32])),
                Network::Mainnet,
                &MAINNET_GENESIS
            ),
            Err(PrecheckError::Mutated("bad-txnmrklroot"))
        );
        assert_eq!(
            Lineage::genesis(&ZeroHeaderCrypto, Network::Mainnet, &MAINNET_GENESIS),
            Err(PrecheckError::Invalid("bad-genesis-hash"))
        );
    }

    #[test]
    fn regtest_transitions_mtp_bip34_and_epoch() {
        let c = ToyCrypto(None);
        let g = Lineage::genesis(&GenesisHashes, Network::Regtest, &REGTEST_GENESIS).unwrap();
        let t0 = 1_296_688_602u32;
        let bits = 0x207f_ffff;
        assert_eq!(
            g.advance(&c, &hdr(3, g.tip().hash, t0 + 1, bits, 0), u64::from(t0)),
            Err(PrecheckError::Invalid("bad-version"))
        );
        assert_eq!(
            g.advance(&c, &hdr(4, g.tip().hash, t0, bits, 0), u64::from(t0)),
            Err(PrecheckError::Invalid("time-too-old"))
        );
        assert_eq!(
            g.advance(
                &c,
                &hdr(4, g.tip().hash, t0 + 7_201, bits, 0),
                u64::from(t0)
            ),
            Err(PrecheckError::Deferred("time-too-new"))
        );
        assert_eq!(
            g.advance(&c, &hdr(4, [0x11; 32], t0 + 1, bits, 0), u64::from(t0)),
            Err(PrecheckError::Invalid("bad-prevblk"))
        );
        assert_eq!(
            g.advance(
                &ToyCrypto(Some([0xff; 32])),
                &hdr(4, g.tip().hash, t0 + 1, bits, 0),
                u64::from(t0)
            ),
            Err(PrecheckError::Invalid("high-hash"))
        );

        let l1 = g
            .advance(
                &c,
                &hdr(4, g.tip().hash, t0 + 50, bits, 1),
                u64::from(t0 + 50),
            )
            .unwrap();
        assert_eq!(
            (
                l1.tip().height,
                l1.tip().work,
                l1.context(0).bip34_ancestor,
                l1.context(0).parent_mtp
            ),
            (1, [4, 0, 0, 0], Some(l1.tip().hash), t0 + 50)
        );
        let l2 = l1
            .advance(
                &c,
                &hdr(4, l1.tip().hash, t0 + 60, bits, 2),
                u64::from(t0 + 60),
            )
            .unwrap();
        assert_eq!(
            (l2.context(0).parent_mtp, l2.context(0).bip34_ancestor),
            (t0 + 50, Some(l1.tip().hash))
        );
        let mut cur = l2
            .advance(
                &c,
                &hdr(4, l2.tip().hash, t0 + 51, bits, 3),
                u64::from(t0 + 60),
            )
            .unwrap();
        assert_eq!(cur.context(0).parent_mtp, t0 + 51);
        for h in 4..=10u32 {
            cur = cur
                .advance(
                    &c,
                    &hdr(4, cur.tip().hash, t0 + 100 + h, bits, h),
                    u64::from(t0 + 100 + h),
                )
                .unwrap();
        }
        assert_eq!(cur.context(0).parent_mtp, t0 + 105);
        cur = cur
            .advance(
                &c,
                &hdr(4, cur.tip().hash, t0 + 200, bits, 11),
                u64::from(t0 + 200),
            )
            .unwrap();
        assert_eq!(cur.context(0).parent_mtp, t0 + 106);
        assert_eq!(
            cur.advance(
                &c,
                &hdr(4, cur.tip().hash, t0 + 106, bits, 12),
                u64::from(t0 + 200)
            ),
            Err(PrecheckError::Invalid("time-too-old"))
        );
        for h in 12..=143u32 {
            let t = t0 + 200 + (h - 11);
            cur = cur
                .advance(&c, &hdr(4, cur.tip().hash, t, bits, h), u64::from(t))
                .unwrap();
        }
        assert_eq!(cur.context(0).epoch_first_time, Some(t0));
        assert_eq!(
            cur.advance(
                &c,
                &hdr(4, cur.tip().hash, t0 + 333, 0x1d00_ffff, 144),
                u64::from(t0 + 333)
            ),
            Err(PrecheckError::Invalid("bad-diffbits"))
        );
        cur = cur
            .advance(
                &c,
                &hdr(4, cur.tip().hash, t0 + 333, bits, 144),
                u64::from(t0 + 333),
            )
            .unwrap();
        assert_eq!(cur.context(0).epoch_first_time, Some(t0 + 333));
        cur = cur
            .advance(
                &c,
                &hdr(4, cur.tip().hash, t0 + 334, bits, 145),
                u64::from(t0 + 334),
            )
            .unwrap();
        assert_eq!(
            (
                cur.context(0).epoch_first_time,
                cur.context(0).bip34_ancestor,
                cur.tip().work
            ),
            (Some(t0 + 333), Some(l1.tip().hash), [292, 0, 0, 0])
        );
    }

    #[test]
    fn mainnet_epoch_retarget_and_reconstruction() {
        let c = ToyCrypto(None);
        let base = Lineage::genesis(&GenesisHashes, Network::Mainnet, &MAINNET_GENESIS).unwrap();
        let t0 = 1_231_006_505u32;
        let mut cur = base.clone();
        let mut headers = Vec::with_capacity(2_017);
        for h in 1..=2_015u32 {
            let t = if h == 2_015 {
                t0 + 604_800
            } else {
                t0 + h * 300
            };
            let raw = hdr(1, cur.tip().hash, t, 0x1d00_ffff, h);
            cur = cur.advance(&c, &raw, u64::from(t)).unwrap();
            headers.push((raw, u64::from(t)));
        }
        assert_eq!(
            (
                cur.context(0).epoch_first_time,
                cur.context(0).parent_bits,
                cur.context(0).bip34_ancestor
            ),
            (Some(t0), 0x1d00_ffff, None)
        );
        let t2016 = t0 + 605_100;
        assert_eq!(
            cur.advance(
                &c,
                &hdr(1, cur.tip().hash, t2016, 0x1d00_ffff, 2_016),
                u64::from(t2016)
            ),
            Err(PrecheckError::Invalid("bad-diffbits"))
        );
        let raw2016 = hdr(1, cur.tip().hash, t2016, 0x1c7f_ff80, 2_016);
        cur = cur.advance(&c, &raw2016, u64::from(t2016)).unwrap();
        headers.push((raw2016, u64::from(t2016)));
        assert_eq!(
            (
                cur.tip().height,
                cur.context(0).parent_bits,
                cur.context(0).epoch_first_time
            ),
            (2_016, 0x1c7f_ff80, Some(t2016))
        );
        assert_eq!(
            cur.advance(
                &c,
                &hdr(1, cur.tip().hash, t2016 + 300, 0x1d00_ffff, 2_017),
                u64::from(t2016 + 300)
            ),
            Err(PrecheckError::Invalid("bad-diffbits"))
        );
        let raw2017 = hdr(1, cur.tip().hash, t2016 + 300, 0x1c7f_ff80, 2_017);
        cur = cur.advance(&c, &raw2017, u64::from(t2016 + 300)).unwrap();
        headers.push((raw2017, u64::from(t2016 + 300)));
        assert_eq!(cur.context(0).epoch_first_time, Some(t2016));
        let rebuilt = headers
            .iter()
            .try_fold(base, |acc, (raw, now)| acc.advance(&c, raw, *now))
            .unwrap();
        assert_eq!(rebuilt, cur);
    }

    #[test]
    fn mainnet_bip34_and_overflow_bounds() {
        let c = ToyCrypto(None);
        let l227929 = Lineage {
            network: Network::Mainnet,
            tip: Tip {
                hash: [0x22; 32],
                height: 227_929,
                work: [10, 0, 0, 0],
            },
            bits: 0x1d00_ffff,
            times: [2_000_000; MTP_WINDOW],
            epoch_first_time: 1_900_000,
            bip34_hash: None,
        };
        let l227930 = l227929
            .advance(
                &c,
                &hdr(1, l227929.tip().hash, 2_000_001, 0x1d00_ffff, 0),
                2_000_001,
            )
            .unwrap();
        assert_eq!(l227930.context(0).bip34_ancestor, None);
        assert_eq!(
            l227930.advance(
                &c,
                &hdr(1, l227930.tip().hash, 2_000_002, 0x1d00_ffff, 1),
                2_000_002
            ),
            Err(PrecheckError::Invalid("bad-version"))
        );
        let l227931 = l227930
            .advance(
                &c,
                &hdr(2, l227930.tip().hash, 2_000_002, 0x1d00_ffff, 2),
                2_000_002,
            )
            .unwrap();
        assert_eq!(l227931.context(0).bip34_ancestor, Some(l227931.tip().hash));
        let l227932 = l227931
            .advance(
                &c,
                &hdr(2, l227931.tip().hash, 2_000_003, 0x1d00_ffff, 3),
                2_000_003,
            )
            .unwrap();
        assert_eq!(l227932.context(0).bip34_ancestor, Some(l227931.tip().hash));

        let near_max = Lineage {
            network: Network::Regtest,
            tip: Tip {
                hash: [0x33; 32],
                height: 10,
                work: [u64::MAX - 2, u64::MAX, u64::MAX, u64::MAX],
            },
            bits: 0x207f_ffff,
            times: [2_000_000; MTP_WINDOW],
            epoch_first_time: 2_000_000,
            bip34_hash: Some([0x44; 32]),
        };
        let maxed = near_max
            .advance(
                &c,
                &hdr(4, near_max.tip().hash, 2_000_001, 0x207f_ffff, 0),
                2_000_002,
            )
            .unwrap();
        assert_eq!(maxed.tip().work, [u64::MAX; 4]);
        assert_eq!(
            maxed.advance(
                &c,
                &hdr(4, maxed.tip().hash, 2_000_002, 0x207f_ffff, 1),
                2_000_002
            ),
            Err(PrecheckError::Resource("chainwork-overflow"))
        );
        let max_h = Lineage {
            tip: Tip {
                height: i32::MAX as u32,
                ..near_max.tip
            },
            ..near_max
        };
        assert_eq!(
            max_h.advance(
                &c,
                &hdr(4, max_h.tip().hash, 2_000_001, 0x207f_ffff, 0),
                2_000_002
            ),
            Err(PrecheckError::Unsupported("height-overflow"))
        );
    }
}
