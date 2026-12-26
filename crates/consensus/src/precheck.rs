use alloc::vec::Vec;

use crate::sigops::{SigOpCost, SigOpError, WITNESS_SCALE_FACTOR as SIGOP_SCALE};
use crate::target::{self, POW_LIMIT_MAINNET, POW_LIMIT_REGTEST};
use crate::wiretx::{Tx, decode_block};
use crate::{Crypto, Error, Hash, compact, merkle, sanity};

pub const MAX_BLOCK_WEIGHT: usize = 4_000_000;
pub const MAX_BLOCK_WIRE_BYTES: usize = 4_000_000;
const HEADER_BYTES: usize = 80;
const WITNESS_SCALE_FACTOR: usize = SIGOP_SCALE as usize;
const MUTATION_TX_SIZE: usize = 64;

use crate::flags::Network;
impl Network {
    pub const fn pow_limit(self) -> &'static [u8; 32] {
        match self {
            Self::Mainnet => &POW_LIMIT_MAINNET,
            Self::Regtest => &POW_LIMIT_REGTEST,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecheckError {
    /// Delivery-level payload mutation; caller must not invalidate the header.
    Mutated(&'static str),
    /// Context-free or contextual consensus/wire invalidity.
    Invalid(&'static str),
    /// Retry after refreshing a local input, such as time or a missing read.
    Deferred(&'static str),
    /// Rule or input feature not supported by this prechecker.
    Unsupported(&'static str),
    /// Input or arithmetic exceeds local resource bounds.
    Resource(&'static str),
}

/// Context-free prechecked Bitcoin block; carries no authority to persist or publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block<'a> {
    header: [u8; HEADER_BYTES],
    hash: Hash,
    txs: Vec<Tx<'a>>,
    stripped_size: usize,
    total_size: usize,
    weight: usize,
    legacy_sigops_cost: u64,
}

pub fn valid_tx_count(count: usize) -> bool {
    (1..=MAX_BLOCK_WEIGHT / WITNESS_SCALE_FACTOR).contains(&count)
}

impl<'a> Block<'a> {
    /// Runs Core v31.0 context-free `CheckBlock` from raw bytes without witness or header context.
    pub fn check(
        crypto: &impl Crypto,
        raw: &'a [u8],
        network: Network,
    ) -> Result<Self, PrecheckError> {
        let (header, txs) = decode_raw(crypto, raw)?;
        let hash = crypto.sha256d(&header);
        let bits = u32::from_le_bytes([header[72], header[73], header[74], header[75]]);
        if target::check_pow(&hash, bits, network.pow_limit()).is_err() {
            return Err(PrecheckError::Invalid("high-hash"));
        }
        merkle::check_merkle(crypto, &header, &txs).map_err(|e| map_error(e, true))?;

        let (stripped_size, total_size, weight) = block_sizes(&txs)?;
        let stripped_ok = stripped_size
            .checked_mul(WITNESS_SCALE_FACTOR)
            .is_some_and(|w| w <= MAX_BLOCK_WEIGHT);
        if !valid_tx_count(txs.len()) || !stripped_ok {
            return Err(PrecheckError::Invalid("bad-blk-length"));
        }
        let first = &txs[0];
        if !sanity::is_coinbase(first) {
            return Err(PrecheckError::Invalid("bad-cb-missing"));
        }
        for tx in txs.iter().skip(1) {
            if sanity::is_coinbase(tx) {
                return Err(PrecheckError::Invalid("bad-cb-multiple"));
            }
        }
        for tx in &txs {
            sanity::check_transaction(tx).map_err(|e| map_error(e, false))?;
        }

        let mut sigops = SigOpCost::new();
        for tx in &txs {
            for inp in &tx.inputs {
                sigops
                    .add_legacy_script(inp.script)
                    .map_err(map_sigop_error)?;
            }
            for out in &tx.outputs {
                sigops
                    .add_legacy_script(out.script)
                    .map_err(map_sigop_error)?;
            }
        }
        Ok(Self {
            header,
            hash,
            txs,
            stripped_size,
            total_size,
            weight,
            legacy_sigops_cost: sigops.cost(),
        })
    }

    /// Contextual SegWit witness check strictly before total block weight check (BO-09).
    /// Caller remains responsible for header chain, time, height, finality, and BIP34 checks.
    pub fn check_witness_and_weight(
        &self,
        crypto: &impl Crypto,
        segwit_active: bool,
    ) -> Result<(), PrecheckError> {
        merkle::check_witness(crypto, &self.txs, segwit_active).map_err(|e| map_error(e, true))?;
        if self.weight > MAX_BLOCK_WEIGHT {
            return Err(PrecheckError::Invalid("bad-blk-weight"));
        }
        Ok(())
    }

    pub fn header(&self) -> &[u8; HEADER_BYTES] {
        &self.header
    }
    pub fn hash(&self) -> Hash {
        self.hash
    }
    pub fn version(&self) -> i32 {
        i32::from_le_bytes([
            self.header[0],
            self.header[1],
            self.header[2],
            self.header[3],
        ])
    }
    pub fn prev_block(&self) -> Hash {
        copy_hash(&self.header[4..36])
    }
    pub fn merkle_root(&self) -> Hash {
        copy_hash(&self.header[36..68])
    }
    pub fn time(&self) -> u32 {
        u32::from_le_bytes([
            self.header[68],
            self.header[69],
            self.header[70],
            self.header[71],
        ])
    }
    pub fn bits(&self) -> u32 {
        u32::from_le_bytes([
            self.header[72],
            self.header[73],
            self.header[74],
            self.header[75],
        ])
    }
    pub fn nonce(&self) -> u32 {
        u32::from_le_bytes([
            self.header[76],
            self.header[77],
            self.header[78],
            self.header[79],
        ])
    }
    pub fn txs(&self) -> &[Tx<'a>] {
        &self.txs
    }
    pub fn stripped_size(&self) -> usize {
        self.stripped_size
    }
    pub fn total_size(&self) -> usize {
        self.total_size
    }
    pub fn weight(&self) -> usize {
        self.weight
    }
    pub fn legacy_sigops_cost(&self) -> u64 {
        self.legacy_sigops_cost
    }
}

/// Core v31.0 `IsBlockMutated` classifier from raw bytes, including the 64-byte coinbaseless rule.
pub fn is_block_mutated(
    crypto: &impl Crypto,
    raw: &[u8],
    segwit_active: bool,
) -> Result<bool, PrecheckError> {
    let (header, txs) = decode_raw(crypto, raw)?;
    match merkle::check_merkle(crypto, &header, &txs) {
        Ok(()) => {}
        Err(Error::Invalid(_)) => return Ok(true),
        Err(e) => return Err(map_error(e, false)),
    }
    if !txs.first().is_some_and(sanity::is_coinbase) {
        return Ok(txs.iter().any(|tx| tx.stripped == MUTATION_TX_SIZE));
    }
    match merkle::check_witness(crypto, &txs, segwit_active) {
        Ok(()) => Ok(false),
        Err(Error::Invalid(_)) => Ok(true),
        Err(e) => Err(map_error(e, false)),
    }
}

fn decode_raw<'a>(
    crypto: &impl Crypto,
    raw: &'a [u8],
) -> Result<([u8; HEADER_BYTES], Vec<Tx<'a>>), PrecheckError> {
    if raw.len() > MAX_BLOCK_WIRE_BYTES {
        return Err(PrecheckError::Resource("block-wire-size-limit"));
    }
    decode_block(crypto, raw).map_err(|e| map_error(e, true))
}

fn block_sizes(txs: &[Tx<'_>]) -> Result<(usize, usize, usize), PrecheckError> {
    let count =
        u64::try_from(txs.len()).map_err(|_| PrecheckError::Resource("block-size-overflow"))?;
    let prefix = HEADER_BYTES
        .checked_add(compact::encoded_len(count))
        .ok_or(PrecheckError::Resource("block-size-overflow"))?;
    let (mut stripped, mut total) = (prefix, prefix);
    for tx in txs {
        stripped = stripped
            .checked_add(tx.stripped)
            .ok_or(PrecheckError::Resource("block-size-overflow"))?;
        total = total
            .checked_add(tx.total)
            .ok_or(PrecheckError::Resource("block-size-overflow"))?;
    }
    let weight = stripped
        .checked_mul(WITNESS_SCALE_FACTOR - 1)
        .and_then(|base| base.checked_add(total))
        .ok_or(PrecheckError::Resource("block-weight-overflow"))?;
    Ok((stripped, total, weight))
}

fn copy_hash(slice: &[u8]) -> Hash {
    let mut out = [0u8; 32];
    if slice.len() == 32 {
        out.copy_from_slice(slice);
    }
    out
}

fn map_error(err: Error, mutated: bool) -> PrecheckError {
    match err {
        Error::Invalid(reason) if mutated => PrecheckError::Mutated(reason),
        Error::Invalid(reason) => PrecheckError::Invalid(reason),
        Error::Unsupported(reason) => PrecheckError::Unsupported(reason),
        Error::Deferred(reason) => PrecheckError::Deferred(reason),
    }
}

fn map_sigop_error(err: SigOpError) -> PrecheckError {
    match err {
        SigOpError::BlockLimitExceeded => PrecheckError::Invalid("bad-blk-sigops"),
        SigOpError::Overflow => PrecheckError::Resource("sigops-overflow"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    struct TestCrypto(Option<([u8; 80], Hash)>);

    impl Crypto for TestCrypto {
        fn sha256d(&self, msg: &[u8]) -> Hash {
            if let Some((hdr, h)) = self.0
                && msg == hdr
            {
                return h;
            }
            let mut out = [0u8; 32];
            for lane in 0..4usize {
                let mut h = 0xcbf2_9ce4_8422_2325u64
                    .wrapping_add((lane as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                    ^ (msg.len() as u64);
                for &b in msg {
                    h = (h ^ u64::from(b))
                        .wrapping_mul(0x100_0000_01b3)
                        .rotate_left(7);
                }
                out[lane * 8..(lane + 1) * 8].copy_from_slice(&h.to_le_bytes());
            }
            out
        }
    }

    fn push_cs(buf: &mut Vec<u8>, v: usize) {
        let enc = compact::encode(v as u64);
        buf.extend_from_slice(&enc.bytes[..enc.len]);
    }

    fn enc_tx(
        prev: Hash,
        vout: u32,
        script_sig: &[u8],
        outs: &[&[u8]],
        witness: &[&[u8]],
    ) -> Vec<u8> {
        let mut b = Vec::from(1u32.to_le_bytes());
        if !witness.is_empty() {
            b.extend_from_slice(&[0x00, 0x01]);
        }
        push_cs(&mut b, 1);
        b.extend_from_slice(&prev);
        b.extend_from_slice(&vout.to_le_bytes());
        push_cs(&mut b, script_sig.len());
        b.extend_from_slice(script_sig);
        b.extend_from_slice(&u32::MAX.to_le_bytes());
        push_cs(&mut b, outs.len());
        for spk in outs {
            b.extend_from_slice(&0i64.to_le_bytes());
            push_cs(&mut b, spk.len());
            b.extend_from_slice(spk);
        }
        if !witness.is_empty() {
            push_cs(&mut b, witness.len());
            for item in witness {
                push_cs(&mut b, item.len());
                b.extend_from_slice(item);
            }
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    fn pair_hash(c: &impl Crypto, a: Hash, b: Hash) -> Hash {
        let mut buf = [0u8; 64];
        buf[..32].copy_from_slice(&a);
        buf[32..].copy_from_slice(&b);
        c.sha256d(&buf)
    }

    fn txid_of(c: &impl Crypto, raw_tx: &[u8]) -> Hash {
        crate::wiretx::read_tx(c, raw_tx).unwrap().0.txid
    }

    fn mk_header(ver: i32, prev: Hash, root: Hash, time: u32, bits: u32, nonce: u32) -> [u8; 80] {
        let mut h = [0u8; 80];
        h[0..4].copy_from_slice(&ver.to_le_bytes());
        h[4..36].copy_from_slice(&prev);
        h[36..68].copy_from_slice(&root);
        h[68..72].copy_from_slice(&time.to_le_bytes());
        h[72..76].copy_from_slice(&bits.to_le_bytes());
        h[76..80].copy_from_slice(&nonce.to_le_bytes());
        h
    }

    fn enc_block(header: [u8; 80], txs: &[&[u8]]) -> Vec<u8> {
        let mut raw = Vec::from(header);
        push_cs(&mut raw, txs.len());
        for tx in txs {
            raw.extend_from_slice(tx);
        }
        raw
    }

    fn regtest_block(c: &impl Crypto, root: Hash, txs: &[&[u8]]) -> Vec<u8> {
        for nonce in 0..1024u32 {
            let h = mk_header(4, [0x11; 32], root, 1_700_000_000, 0x207f_ffff, nonce);
            if target::check_pow(&c.sha256d(&h), 0x207f_ffff, &POW_LIMIT_REGTEST).is_ok() {
                return enc_block(h, txs);
            }
        }
        panic!("regtest nonce not found");
    }

    fn commit_script(c: &impl Crypto, nonce: Hash) -> Vec<u8> {
        let mut s = Vec::from([0x6a, 0x24, 0xaa, 0x21, 0xa9, 0xed]);
        s.extend_from_slice(&pair_hash(c, [0; 32], nonce));
        s
    }

    #[test]
    fn mainnet_regtest_pow_and_accessors() {
        let c = TestCrypto(None);
        let cb = enc_tx([0; 32], u32::MAX, &[0x51, 0x51], &[&[]], &[]);
        let root = txid_of(&c, &cb);
        let target = target::derive_target(0x1d00_ffff, &POW_LIMIT_MAINNET).unwrap();
        let hdr = mk_header(4, [0x22; 32], root, 1_700_000_123, 0x1d00_ffff, 7);
        let raw = enc_block(hdr, &[&cb]);
        let blk = Block::check(&TestCrypto(Some((hdr, target))), &raw, Network::Mainnet).unwrap();
        assert_eq!(
            (
                blk.header(),
                blk.hash(),
                blk.version(),
                blk.prev_block(),
                blk.merkle_root()
            ),
            (&hdr, target, 4, [0x22; 32], root)
        );
        assert_eq!(
            (blk.time(), blk.bits(), blk.nonce(), blk.txs().len()),
            (1_700_000_123, 0x1d00_ffff, 7, 1)
        );
        assert_eq!(
            (
                blk.stripped_size(),
                blk.total_size(),
                blk.weight(),
                blk.legacy_sigops_cost()
            ),
            (raw.len(), raw.len(), raw.len() * 4, 0)
        );
        assert_eq!(blk.check_witness_and_weight(&c, true), Ok(()));

        let mut hi = target;
        hi[0] = 1;
        assert_eq!(
            Block::check(&TestCrypto(Some((hdr, hi))), &raw, Network::Mainnet),
            Err(PrecheckError::Invalid("high-hash"))
        );
        let reg = regtest_block(&c, root, &[&cb]);
        assert_eq!(
            Block::check(&c, &reg, Network::Mainnet),
            Err(PrecheckError::Invalid("high-hash"))
        );
        assert!(Block::check(&c, &reg, Network::Regtest).is_ok());
    }

    #[test]
    fn check_block_precedence_and_legacy_sigops() {
        let c = TestCrypto(None);
        let cb = enc_tx([0; 32], u32::MAX, &[0x51, 0x51], &[&[]], &[]);
        let bad_cb = enc_tx([0; 32], u32::MAX, &[0x51], &[&[]], &[]);
        let non_cb = enc_tx([1; 32], 0, &[0x51, 0x51], &[&[]], &[]);
        let h_bad = txid_of(&c, &bad_cb);
        let bad_hdr = mk_header(4, [0; 32], [0xff; 32], 0, 0x1d00_ffff, 0);
        assert_eq!(
            Block::check(
                &TestCrypto(Some((bad_hdr, [0xff; 32]))),
                &enc_block(bad_hdr, &[]),
                Network::Mainnet
            ),
            Err(PrecheckError::Invalid("high-hash"))
        );
        assert_eq!(
            Block::check(&c, &regtest_block(&c, [0xaa; 32], &[]), Network::Regtest),
            Err(PrecheckError::Mutated("bad-txnmrklroot"))
        );
        assert_eq!(
            Block::check(&c, &regtest_block(&c, [0; 32], &[]), Network::Regtest),
            Err(PrecheckError::Invalid("bad-blk-length"))
        );
        assert_eq!(
            Block::check(
                &c,
                &regtest_block(&c, pair_hash(&c, h_bad, h_bad), &[&bad_cb, &bad_cb]),
                Network::Regtest
            ),
            Err(PrecheckError::Mutated("bad-txns-duplicate"))
        );
        assert_eq!(
            Block::check(
                &c,
                &regtest_block(&c, txid_of(&c, &non_cb), &[&non_cb]),
                Network::Regtest
            ),
            Err(PrecheckError::Invalid("bad-cb-missing"))
        );
        assert_eq!(
            Block::check(
                &c,
                &regtest_block(&c, pair_hash(&c, h_bad, txid_of(&c, &cb)), &[&bad_cb, &cb]),
                Network::Regtest
            ),
            Err(PrecheckError::Invalid("bad-cb-multiple"))
        );
        assert_eq!(
            Block::check(&c, &regtest_block(&c, h_bad, &[&bad_cb]), Network::Regtest),
            Err(PrecheckError::Invalid("bad-cb-length"))
        );

        let sig_ok = enc_tx([0; 32], u32::MAX, &[0x51, 0x51], &[&[0xae; 1000]], &[]);
        let sig_hi = enc_tx([0; 32], u32::MAX, &[0x51, 0x51], &[&[0xae; 1001]], &[]);
        assert_eq!(
            Block::check(
                &c,
                &regtest_block(&c, txid_of(&c, &sig_ok), &[&sig_ok]),
                Network::Regtest
            )
            .unwrap()
            .legacy_sigops_cost(),
            80_000
        );
        assert_eq!(
            Block::check(
                &c,
                &regtest_block(&c, txid_of(&c, &sig_hi), &[&sig_hi]),
                Network::Regtest
            ),
            Err(PrecheckError::Invalid("bad-blk-sigops"))
        );
    }

    #[test]
    fn is_block_mutated_64_byte_and_witness() {
        let c = TestCrypto(None);
        assert_eq!(
            is_block_mutated(&c, &regtest_block(&c, [0; 32], &[]), true),
            Ok(false)
        );
        assert_eq!(
            is_block_mutated(&c, &regtest_block(&c, [1; 32], &[]), true),
            Ok(true)
        );

        let non_cb_64 = enc_tx([1; 32], 0, &[0; 4], &[&[]], &[]);
        let non_cb_64_wit = enc_tx([1; 32], 0, &[0; 4], &[&[]], &[&[1]]);
        let non_cb_63 = enc_tx([1; 32], 0, &[0; 3], &[&[]], &[]);
        let non_cb_tot64 = enc_tx([1; 32], 0, &[], &[&[]], &[&[]]);
        let cb_64 = enc_tx([0; 32], u32::MAX, &[0x51; 4], &[&[]], &[]);
        assert_eq!(
            crate::wiretx::read_tx(&c, &non_cb_64).unwrap().0.stripped,
            64
        );
        assert_eq!(
            (
                crate::wiretx::read_tx(&c, &non_cb_tot64)
                    .unwrap()
                    .0
                    .stripped,
                crate::wiretx::read_tx(&c, &non_cb_tot64).unwrap().0.total
            ),
            (60, 64)
        );

        assert_eq!(
            is_block_mutated(
                &c,
                &regtest_block(&c, txid_of(&c, &non_cb_64), &[&non_cb_64]),
                true
            ),
            Ok(true)
        );
        assert_eq!(
            is_block_mutated(
                &c,
                &regtest_block(&c, txid_of(&c, &non_cb_64_wit), &[&non_cb_64_wit]),
                true
            ),
            Ok(true)
        );
        assert_eq!(
            is_block_mutated(
                &c,
                &regtest_block(&c, txid_of(&c, &non_cb_63), &[&non_cb_63]),
                true
            ),
            Ok(false)
        );
        assert_eq!(
            is_block_mutated(
                &c,
                &regtest_block(&c, txid_of(&c, &non_cb_tot64), &[&non_cb_tot64]),
                false
            ),
            Ok(false)
        );
        assert_eq!(
            is_block_mutated(&c, &regtest_block(&c, txid_of(&c, &cb_64), &[&cb_64]), true),
            Ok(false)
        );
        assert_eq!(
            is_block_mutated(
                &c,
                &regtest_block(
                    &c,
                    pair_hash(&c, txid_of(&c, &cb_64), txid_of(&c, &non_cb_64)),
                    &[&cb_64, &non_cb_64]
                ),
                true
            ),
            Ok(false)
        );

        let nonce = [0x42; 32];
        let mut commit = commit_script(&c, nonce);
        let wit_cb = enc_tx([0; 32], u32::MAX, &[0x51, 0x51], &[&commit], &[&nonce]);
        let wit_raw = regtest_block(&c, txid_of(&c, &wit_cb), &[&wit_cb]);
        assert_eq!(is_block_mutated(&c, &wit_raw, true), Ok(false));
        assert_eq!(is_block_mutated(&c, &wit_raw, false), Ok(true));
        commit[6] ^= 1;
        let bad_wit = enc_tx([0; 32], u32::MAX, &[0x51, 0x51], &[&commit], &[&nonce]);
        assert_eq!(
            is_block_mutated(
                &c,
                &regtest_block(&c, txid_of(&c, &bad_wit), &[&bad_wit]),
                true
            ),
            Ok(true)
        );
    }

    #[test]
    fn contextual_witness_before_weight_and_bounds() {
        let c = TestCrypto(None);
        let nonce = [0x42; 32];
        let commit = commit_script(&c, nonce);
        let tx_ok = enc_tx(
            [0; 32],
            u32::MAX,
            &[0x51, 0x51],
            &[&commit, &vec![0x61; 999_797]],
            &[&nonce],
        );
        let mut raw_ok = regtest_block(&c, txid_of(&c, &tx_ok), &[&tx_ok]);
        let blk_ok = Block::check(&c, &raw_ok, Network::Regtest).unwrap();
        assert_eq!(blk_ok.weight(), MAX_BLOCK_WEIGHT);
        assert_eq!(blk_ok.check_witness_and_weight(&c, true), Ok(()));
        assert_eq!(
            blk_ok.check_witness_and_weight(&c, false),
            Err(PrecheckError::Mutated("unexpected-witness"))
        );

        let pad_hi = vec![0x61; 999_798];
        let tx_hi = enc_tx(
            [0; 32],
            u32::MAX,
            &[0x51, 0x51],
            &[&commit, &pad_hi],
            &[&nonce],
        );
        let raw_blk_hi = regtest_block(&c, txid_of(&c, &tx_hi), &[&tx_hi]);
        let blk_hi = Block::check(&c, &raw_blk_hi, Network::Regtest).unwrap();
        assert_eq!(blk_hi.weight(), MAX_BLOCK_WEIGHT + 4);
        assert_eq!(
            blk_hi.check_witness_and_weight(&c, true),
            Err(PrecheckError::Invalid("bad-blk-weight"))
        );

        let mut bad_c = commit;
        bad_c[6] ^= 1;
        let tx_mut = enc_tx(
            [0; 32],
            u32::MAX,
            &[0x51, 0x51],
            &[&bad_c, &pad_hi],
            &[&nonce],
        );
        let raw_blk_mut = regtest_block(&c, txid_of(&c, &tx_mut), &[&tx_mut]);
        let blk_mut = Block::check(&c, &raw_blk_mut, Network::Regtest).unwrap();
        assert_eq!(
            blk_mut.check_witness_and_weight(&c, true),
            Err(PrecheckError::Mutated("bad-witness-merkle-match"))
        );
        assert_eq!(
            blk_mut.check_witness_and_weight(&c, false),
            Err(PrecheckError::Mutated("unexpected-witness"))
        );

        let tx_strip = enc_tx(
            [0; 32],
            u32::MAX,
            &[0x51, 0x51],
            &[&bad_c, &vec![0x61; 999_807]],
            &[&nonce],
        );
        assert_eq!(
            Block::check(
                &c,
                &regtest_block(&c, txid_of(&c, &tx_strip), &[&tx_strip]),
                Network::Regtest
            ),
            Err(PrecheckError::Invalid("bad-blk-length"))
        );

        let big = vec![0u8; MAX_BLOCK_WIRE_BYTES + 1];
        assert_eq!(
            Block::check(&c, &big, Network::Regtest),
            Err(PrecheckError::Resource("block-wire-size-limit"))
        );
        assert_eq!(
            is_block_mutated(&c, &big, true),
            Err(PrecheckError::Resource("block-wire-size-limit"))
        );
        raw_ok.push(0);
        assert_eq!(
            Block::check(&c, &raw_ok, Network::Regtest),
            Err(PrecheckError::Mutated("trailing bytes after block"))
        );
        assert_eq!(
            map_error(Error::Unsupported("local"), false),
            PrecheckError::Unsupported("local")
        );
    }
}
