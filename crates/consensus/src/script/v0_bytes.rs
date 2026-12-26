//! BIP143 final preimage. The caller supplies scriptCode and the three transaction digests.
use crate::compact::encode;
#[cfg(verus_keep_ghost)]
use crate::{
    compact::{
        Decoded, decode_spec, encode_spec, encoded_len_spec, le_u64_spec,
        lemma_encode_decode_roundtrip,
    },
    witness_binding::{self, u32_le_seq, u64_le_seq},
};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

const FIXED_LEN: usize = 156;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct Fields {
    pub version: u32,
    pub prevouts: [u8; 32],
    pub sequence_hash: [u8; 32],
    pub txid: [u8; 32],
    pub vout: u32,
    pub amount: u64,
    pub sequence: u32,
    pub outputs: [u8; 32],
    pub lock_time: u32,
    pub hash_type: u32,
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn compact_len_bytes(len: u64) -> Seq<u8> {
    let enc = encode_spec(len);
    enc.bytes@.subrange(0, enc.len as int)
}

pub open spec fn code_off_spec(code_len: int) -> int {
    104 + encoded_len_spec(code_len as u64)
}

pub open spec fn tail_off_spec(code_len: int) -> int {
    104 + encoded_len_spec(code_len as u64) + code_len
}

pub open spec fn preimage_len_spec(code_len: int) -> int {
    156 + encoded_len_spec(code_len as u64) + code_len
}

pub open spec fn preimage_seq(f: Fields, code: Seq<u8>) -> Seq<u8> {
    u32_le_seq(f.version)
        + f.prevouts@
        + f.sequence_hash@
        + f.txid@
        + u32_le_seq(f.vout)
        + compact_len_bytes(code.len() as u64)
        + code
        + u64_le_seq(f.amount)
        + u32_le_seq(f.sequence)
        + f.outputs@
        + u32_le_seq(f.lock_time)
        + u32_le_seq(f.hash_type)
}

pub open spec fn fields_from_p2wpkh(p: witness_binding::P2wpkhSighashAllPreimage) -> Fields {
    Fields {
        version: p.version,
        prevouts: p.hash_prevouts,
        sequence_hash: p.hash_sequence,
        txid: p.outpoint.txid,
        vout: p.outpoint.vout,
        amount: p.amount,
        sequence: p.sequence,
        outputs: p.hash_outputs,
        lock_time: p.locktime,
        hash_type: witness_binding::sighash_all_u32_spec(p.hashtype),
    }
}

pub proof fn lemma_p2wpkh_all_matches_witness_binding(
    p: witness_binding::P2wpkhSighashAllPreimage,
)
    ensures
        preimage_len_spec(witness_binding::p2pkh_script_code_seq(p.script_code).len() as int)
            == 182,
        code_off_spec(witness_binding::p2pkh_script_code_seq(p.script_code).len() as int) == 105,
        tail_off_spec(witness_binding::p2pkh_script_code_seq(p.script_code).len() as int) == 130,
        preimage_seq(
            fields_from_p2wpkh(p),
            witness_binding::p2pkh_script_code_seq(p.script_code),
        ) == witness_binding::preimage_seq(p),
{
    let f = fields_from_p2wpkh(p);
    let code = witness_binding::p2pkh_script_code_seq(p.script_code);
    assert(code.len() == 25);
    assert(compact_len_bytes(25u64) =~= seq![0x19u8]);
    let p4 = u32_le_seq(f.version)
        + f.prevouts@
        + f.sequence_hash@
        + f.txid@
        + u32_le_seq(f.vout);
    assert((p4 + compact_len_bytes(code.len() as u64)) + code
        =~= p4 + witness_binding::p2pkh_script_code_wire_seq(p.script_code));
    assert(preimage_seq(f, code) =~= witness_binding::preimage_seq(p));
}

proof fn lemma_script_suffix(prefix: Seq<u8>, code: Seq<u8>, amount: u64, suffix: Seq<u8>)
    requires prefix.len() == 104, code.len() <= u64::MAX as int, suffix.len() == 44,
    ensures ({
        let buf = prefix + compact_len_bytes(code.len() as u64) + code + u64_le_seq(amount) + suffix;
        let tail = tail_off_spec(code.len() as int);
        &&& buf.len() == preimage_len_spec(code.len() as int)
        &&& buf.subrange(code_off_spec(code.len() as int), tail) == code
        &&& le_u64_spec(buf, tail) == amount as int
        &&& decode_spec(buf.subrange(104, buf.len() as int), code.len() as u64) ==
            Ok(Decoded { value: code.len() as u64, consumed: encode_spec(code.len() as u64).len })
    }),
{
    let buf = prefix + compact_len_bytes(code.len() as u64) + code + u64_le_seq(amount) + suffix;
    let code_off = code_off_spec(code.len() as int);
    let tail = tail_off_spec(code.len() as int);
    assert(buf.subrange(code_off, tail) =~= code);
    assert(buf.subrange(tail, tail + 8) =~= u64_le_seq(amount));
    let after = buf.subrange(code_off, buf.len() as int);
    assert(buf.subrange(104, buf.len() as int) =~= compact_len_bytes(code.len() as u64) + after);
    lemma_encode_decode_roundtrip(code.len() as u64, code.len() as u64, after);
}

/// Recover the script and spent amount at offsets determined by canonical CompactSize.
pub proof fn lemma_preimage_layout(f: Fields, code: Seq<u8>)
    requires code.len() <= u64::MAX as int,
    ensures ({
        let buf = preimage_seq(f, code);
        let tail = tail_off_spec(code.len() as int);
        &&& buf.len() == preimage_len_spec(code.len() as int)
        &&& buf.subrange(code_off_spec(code.len() as int), tail) == code
        &&& le_u64_spec(buf, tail) == f.amount as int
        &&& decode_spec(buf.subrange(104, buf.len() as int), code.len() as u64) ==
            Ok(Decoded { value: code.len() as u64, consumed: encode_spec(code.len() as u64).len })
    }),
{
    let prefix = u32_le_seq(f.version) + f.prevouts@ + f.sequence_hash@ + f.txid@ + u32_le_seq(f.vout);
    let suffix = u32_le_seq(f.sequence) + f.outputs@ + u32_le_seq(f.lock_time) + u32_le_seq(f.hash_type);
    lemma_script_suffix(prefix, code, f.amount, suffix);
    assert(preimage_seq(f, code) =~= prefix + compact_len_bytes(code.len() as u64)
        + code + u64_le_seq(f.amount) + suffix);
}

pub proof fn lemma_amount_changes_preimage(f: Fields, g: Fields, code: Seq<u8>)
    requires f.amount != g.amount, code.len() <= u64::MAX as int,
    ensures preimage_seq(f, code) != preimage_seq(g, code),
{
    lemma_preimage_layout(f, code);
    lemma_preimage_layout(g, code);
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r@ == u32_le_seq(v),
))]
fn le32(v: u32) -> [u8; 4] {
    [
        (v % 256) as u8,
        ((v / 256) % 256) as u8,
        ((v / 65_536) % 256) as u8,
        (v / 16_777_216) as u8,
    ]
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires
        (*out)@.len() <= usize::MAX as int,
        off as int + src@.len() <= (*out)@.len(),
    ensures
        (*final(out))@.len() == (*old(out))@.len(),
        (*final(out))@.subrange(0,off as int + src@.len())
            == (*old(out))@.subrange(0,off as int) + src@,
))]
fn put(out: &mut [u8], off: usize, src: &[u8]) {
    out[off..off + src.len()].copy_from_slice(src);
}

/// A size mismatch leaves the caller's buffer untouched.
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures
        ok <==> (*old(out))@.len() == preimage_len_spec(code@.len() as int),
        !ok ==> (*final(out))@ == (*old(out))@,
        ok ==> (*final(out))@ == preimage_seq(f, code@),
))]
pub fn write(out: &mut [u8], f: Fields, code: &[u8]) -> bool {
    let actual = out.len();
    let len = code.len();
    let enc = encode(len as u64);
    let base = FIXED_LEN + enc.len;
    if len > usize::MAX - base {
        return false;
    }
    if actual != base + len {
        return false;
    }
    let code_off = 104 + enc.len;
    let tail = code_off + len;
    put(out, 0, &le32(f.version));
    put(out, 4, &f.prevouts);
    put(out, 36, &f.sequence_hash);
    put(out, 68, &f.txid);
    put(out, 100, &le32(f.vout));
    put(out, 104, &enc.bytes[..enc.len]);
    put(out, code_off, code);
    put(out, tail, &le32((f.amount % 4_294_967_296) as u32));
    put(out, tail + 4, &le32((f.amount / 4_294_967_296) as u32));
    put(out, tail + 8, &le32(f.sequence));
    put(out, tail + 12, &f.outputs);
    put(out, tail + 44, &le32(f.lock_time));
    put(out, tail + 48, &le32(f.hash_type));
    #[cfg(verus_keep_ghost)]
    proof! {
        let prefix = u32_le_seq(f.version) + f.prevouts@ + f.sequence_hash@ + f.txid@ + u32_le_seq(f.vout);
        let front = prefix + compact_len_bytes(code@.len() as u64) + code@;
        assert(out@.subrange(0, out@.len() as int) =~= out@);
        assert(front + u32_le_seq((f.amount % 4_294_967_296) as u32)
            + u32_le_seq((f.amount / 4_294_967_296) as u32)
            =~= front + u64_le_seq(f.amount));
        assert(out@ == preimage_seq(f, code@));
    }
    true
}
#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use super::*;

    fn sample_fields(amount: u64, hash_type: u32) -> Fields {
        Fields {
            version: 0x0102_0304,
            prevouts: [0x11; 32],
            sequence_hash: [0x22; 32],
            txid: [0x33; 32],
            vout: 0x0506_0708,
            amount,
            sequence: 0xfeff_ffff,
            outputs: [0x44; 32],
            lock_time: 0x090a_0b0c,
            hash_type,
        }
    }

    #[test]
    fn exact_layout_p2wpkh_nonstandard_and_size_checks() {
        // P2WPKH SIGHASH_ALL: 156 + 1 + 25 = 182 bytes.
        let mut p2pkh = [0u8; 25];
        p2pkh[0] = 0x76;
        p2pkh[1] = 0xa9;
        p2pkh[2] = 0x14;
        p2pkh[3..23].copy_from_slice(&[0x77; 20]);
        p2pkh[23] = 0x88;
        p2pkh[24] = 0xac;

        let f = sample_fields(600_000_000, 1);
        let mut out = [0u8; 182];
        assert!(write(&mut out, f, &p2pkh));
        assert_eq!(&out[0..4], &[0x04, 0x03, 0x02, 0x01]);
        assert_eq!(&out[4..36], &f.prevouts);
        assert_eq!(&out[36..68], &f.sequence_hash);
        assert_eq!(&out[68..100], &f.txid);
        assert_eq!(&out[100..104], &[0x08, 0x07, 0x06, 0x05]);
        assert_eq!(out[104], 0x19);
        assert_eq!(&out[105..130], &p2pkh);
        assert_eq!(&out[130..138], &600_000_000u64.to_le_bytes());
        assert_eq!(&out[138..142], &0xfeff_ffffu32.to_le_bytes());
        assert_eq!(&out[142..174], &f.outputs);
        assert_eq!(&out[174..178], &[0x0c, 0x0b, 0x0a, 0x09]);
        assert_eq!(&out[178..182], &[0x01, 0x00, 0x00, 0x00]);

        // Empty scriptCode and nonstandard hash_type: 156 + 1 + 0 = 157 bytes.
        let f_empty = sample_fields(0, 0x8000_00e5);
        let mut empty_out = [0u8; 157];
        assert!(write(&mut empty_out, f_empty, &[]));
        assert_eq!(empty_out[104], 0x00);
        assert_eq!(&empty_out[105..113], &0u64.to_le_bytes());
        assert_eq!(&empty_out[153..157], &0x8000_00e5u32.to_le_bytes());

        // 253-byte scriptCode (3-byte CompactSize 0xfd fd 00, preserves OP_CODESEPARATOR 0xab):
        // 156 + 3 + 253 = 412 bytes.
        let mut wide_code = [0x51u8; 253];
        wide_code[0] = 0xab;
        wide_code[252] = 0xac;
        let f_wide = sample_fields(0x0102_0304_0506_0708, 0x0000_00e5);
        let mut wide_out = [0u8; 412];
        assert!(write(&mut wide_out, f_wide, &wide_code));
        assert_eq!(&wide_out[104..107], &[0xfd, 0xfd, 0x00]);
        assert_eq!(&wide_out[107..360], &wide_code);
        assert_eq!(&wide_out[360..368], &0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(&wide_out[408..412], &0x0000_00e5u32.to_le_bytes());

        // Size mismatch leaves destination untouched and returns false.
        let mut short = [0xaa; 181];
        assert!(!write(&mut short, f, &p2pkh));
        assert_eq!(short, [0xaa; 181]);
        let mut long = [0xbb; 183];
        assert!(!write(&mut long, f, &p2pkh));
        assert_eq!(long, [0xbb; 183]);
    }
}
