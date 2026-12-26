//! Fixed witness-v0 P2WPKH SIGHASH_ALL preimage and call binding (Core v31.0).
//! Assumes caller-checked transaction fields, previous output, key hash,
//! signature encoding and the SHA256d and ECDSA primitive contracts.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const PREIMAGE_LEN: usize = 182;
pub const P2PKH_SCRIPT_CODE_LEN: usize = 25;
pub const P2PKH_SCRIPT_CODE_WIRE_LEN: usize = 26;
pub const MAX_SCRIPT_ELEMENT_SIZE: usize = 520;
pub const MAX_MONEY_SATOSHIS: u64 = 2_100_000_000_000_000;

pub const SIGHASH_ALL_BYTE: u8 = 0x01;
pub const SIGHASH_ALL_U32: u32 = 0x0000_0001;

pub const COMPACT_SIZE_25: u8 = 0x19;
pub const OP_DUP: u8 = 0x76;
pub const OP_HASH160: u8 = 0xa9;
pub const OP_PUSHBYTES_20: u8 = 0x14;
pub const OP_EQUALVERIFY: u8 = 0x88;
pub const OP_CHECKSIG: u8 = 0xac;

pub const VERSION_OFF: usize = 0;
pub const HASH_PREVOUTS_OFF: usize = 4;
pub const HASH_SEQUENCE_OFF: usize = 36;
pub const OUTPOINT_TXID_OFF: usize = 68;
pub const OUTPOINT_VOUT_OFF: usize = 100;
pub const SCRIPT_CODE_WIRE_OFF: usize = 104;
pub const PUBKEY_HASH_OFF: usize = 108;
pub const AMOUNT_OFF: usize = 130;
pub const SEQUENCE_OFF: usize = 138;
pub const HASH_OUTPUTS_OFF: usize = 142;
pub const LOCKTIME_OFF: usize = 174;
pub const HASHTYPE_OFF: usize = 178;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct OutPoint {
    pub txid: [u8; 32],
    pub vout: u32,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct P2pkhScriptCode {
    pub pubkey_hash: [u8; 20],
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub enum SighashAll {
    All,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct P2wpkhSighashAllPreimage {
    pub version: u32,
    pub hash_prevouts: [u8; 32],
    pub hash_sequence: [u8; 32],
    pub outpoint: OutPoint,
    pub script_code: P2pkhScriptCode,
    pub amount: u64,
    pub sequence: u32,
    pub hash_outputs: [u8; 32],
    pub locktime: u32,
    pub hashtype: SighashAll,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub enum SigVersion {
    WitnessV0,
}

/// Pre-Tapscript `WITNESS_V0` `OP_CHECKSIG` flags (`SIG-02`, `SIG-04`, `SIG-05`).
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct ScriptVerifyFlags {
    pub dersig: bool,
    pub low_s: bool,
    pub strictenc: bool,
    pub witness_pubkeytype: bool,
    pub nullfail: bool,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub enum ScriptErr {
    SigDer,
    SigHighS,
    SigHashtype,
    PubKeyType,
    WitnessPubKeyType,
    SigNullFail,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub enum ChecksigCallError {
    ElementTooLarge,
    NonSighashAll,
}

/// View of a non-empty `SIGHASH_ALL` witness signature with its trailing `0x01` byte
/// accounted for without slice range indexing.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct DerSigSlice<'a> {
    pub raw_sig: &'a [u8],
    pub der_len: usize,
}

/// Typed call data binding witness `sig`, `pubkey`, spent `amount` (inside `preimage`),
/// `flags`, and BIP 143 `SIGHASH_ALL` preimage fields. Contains no trusted success bit.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct WitnessV0ChecksigCall<'a> {
    pub sig: &'a [u8],
    pub pubkey: &'a [u8],
    pub flags: ScriptVerifyFlags,
    pub preimage: P2wpkhSighashAllPreimage,
    pub sigversion: SigVersion,
}

/// Step 1 (`SIG-04`): `CheckSignatureEncoding(sig, flags)` argument order.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct SigEncodingCall<'a> {
    pub sig: &'a [u8],
    pub flags: ScriptVerifyFlags,
}

/// Step 2 (`SIG-04`): `CheckPubKeyEncoding(pubkey, flags, sigversion)` argument order.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct PubKeyEncodingCall<'a> {
    pub pubkey: &'a [u8],
    pub flags: ScriptVerifyFlags,
    pub sigversion: SigVersion,
}

/// Step 3a (`SIG-01`, `SIG-05`): `CheckECDSASignature(sig, pubkey, scriptCode, sigversion)`.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct CheckEcdsaCallArgs<'a> {
    pub sig: &'a [u8],
    pub pubkey: &'a [u8],
    pub script_code: [u8; 25],
    pub sigversion: SigVersion,
}

/// Step 3b: exact 182-byte BIP 143 digest input paired with bound call metadata.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct DigestAndVerifyCall<'a> {
    pub check_ecdsa: CheckEcdsaCallArgs<'a>,
    pub sig_der: DerSigSlice<'a>,
    pub amount: u64,
    pub flags: ScriptVerifyFlags,
    pub digest_input: [u8; 182],
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub enum ChecksigDispatch<'a> {
    /// Empty witness signature: skips `SHA256d` and ECDSA, yields `false` without `NULLFAIL`.
    EmptySig,
    /// Non-empty `SIGHASH_ALL` signature: hash `digest_input` with `SHA256d`, then verify ECDSA.
    HashAndVerify(DigestAndVerifyCall<'a>),
}

/// Step 4 (`SH-07`): `secp256k1_ecdsa_verify` / `VerifyECDSASignature` argument order
/// `(sig_der, sighash, pubkey)` after `SHA256d(digest_input)`.
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
pub struct EcdsaVerifyCall<'a> {
    pub sig_der: DerSigSlice<'a>,
    pub sighash: [u8; 32],
    pub pubkey: &'a [u8],
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn le_u32_spec(raw: Seq<u8>, off: int) -> int {
    raw[off] as int
        + raw[off + 1] as int * 256
        + raw[off + 2] as int * 65_536
        + raw[off + 3] as int * 16_777_216
}

pub open spec fn le_u64_spec(raw: Seq<u8>, off: int) -> int {
    raw[off] as int
        + raw[off + 1] as int * 256
        + raw[off + 2] as int * 65_536
        + raw[off + 3] as int * 16_777_216
        + raw[off + 4] as int * 4_294_967_296
        + raw[off + 5] as int * 1_099_511_627_776
        + raw[off + 6] as int * 281_474_976_710_656
        + raw[off + 7] as int * 72_057_594_037_927_936
}

pub open spec fn u32_le_at(buf: Seq<u8>, off: int, v: u32) -> bool {
    buf[off] == (v % 256) as u8
        && buf[off + 1] == ((v / 256) % 256) as u8
        && buf[off + 2] == ((v / 65_536) % 256) as u8
        && buf[off + 3] == (v / 16_777_216) as u8
}

pub open spec fn u64_le_at(buf: Seq<u8>, off: int, v: u64) -> bool {
    u32_le_at(buf, off, (v % 4_294_967_296) as u32)
        && u32_le_at(buf, off + 4, (v / 4_294_967_296) as u32)
}

pub open spec fn bytes20_at(buf: Seq<u8>, off: int, src: [u8; 20]) -> bool {
    buf[off] == src@[0] && buf[off + 1] == src@[1]
        && buf[off + 2] == src@[2] && buf[off + 3] == src@[3]
        && buf[off + 4] == src@[4] && buf[off + 5] == src@[5]
        && buf[off + 6] == src@[6] && buf[off + 7] == src@[7]
        && buf[off + 8] == src@[8] && buf[off + 9] == src@[9]
        && buf[off + 10] == src@[10] && buf[off + 11] == src@[11]
        && buf[off + 12] == src@[12] && buf[off + 13] == src@[13]
        && buf[off + 14] == src@[14] && buf[off + 15] == src@[15]
        && buf[off + 16] == src@[16] && buf[off + 17] == src@[17]
        && buf[off + 18] == src@[18] && buf[off + 19] == src@[19]
}

pub open spec fn bytes32_at(buf: Seq<u8>, off: int, src: [u8; 32]) -> bool {
    buf[off] == src@[0] && buf[off + 1] == src@[1]
        && buf[off + 2] == src@[2] && buf[off + 3] == src@[3]
        && buf[off + 4] == src@[4] && buf[off + 5] == src@[5]
        && buf[off + 6] == src@[6] && buf[off + 7] == src@[7]
        && buf[off + 8] == src@[8] && buf[off + 9] == src@[9]
        && buf[off + 10] == src@[10] && buf[off + 11] == src@[11]
        && buf[off + 12] == src@[12] && buf[off + 13] == src@[13]
        && buf[off + 14] == src@[14] && buf[off + 15] == src@[15]
        && buf[off + 16] == src@[16] && buf[off + 17] == src@[17]
        && buf[off + 18] == src@[18] && buf[off + 19] == src@[19]
        && buf[off + 20] == src@[20] && buf[off + 21] == src@[21]
        && buf[off + 22] == src@[22] && buf[off + 23] == src@[23]
        && buf[off + 24] == src@[24] && buf[off + 25] == src@[25]
        && buf[off + 26] == src@[26] && buf[off + 27] == src@[27]
        && buf[off + 28] == src@[28] && buf[off + 29] == src@[29]
        && buf[off + 30] == src@[30] && buf[off + 31] == src@[31]
}

pub open spec fn u32_le_seq(v: u32) -> Seq<u8> {
    seq![
        (v % 256) as u8,
        ((v / 256) % 256) as u8,
        ((v / 65_536) % 256) as u8,
        (v / 16_777_216) as u8,
    ]
}

pub open spec fn u64_le_seq(v: u64) -> Seq<u8> {
    u32_le_seq((v % 4_294_967_296) as u32)
        + u32_le_seq((v / 4_294_967_296) as u32)
}

pub open spec fn sighash_all_u32_spec(h: SighashAll) -> u32 {
    match h {
        SighashAll::All => 1u32,
    }
}

pub open spec fn p2pkh_script_code_seq(sc: P2pkhScriptCode) -> Seq<u8> {
    seq![0x76u8, 0xa9u8, 0x14u8] + sc.pubkey_hash@ + seq![0x88u8, 0xacu8]
}

pub open spec fn p2pkh_script_code_wire_seq(sc: P2pkhScriptCode) -> Seq<u8> {
    seq![0x19u8] + p2pkh_script_code_seq(sc)
}

pub open spec fn preimage_seq(p: P2wpkhSighashAllPreimage) -> Seq<u8> {
    u32_le_seq(p.version)
        + p.hash_prevouts@
        + p.hash_sequence@
        + p.outpoint.txid@
        + u32_le_seq(p.outpoint.vout)
        + p2pkh_script_code_wire_seq(p.script_code)
        + u64_le_seq(p.amount)
        + u32_le_seq(p.sequence)
        + p.hash_outputs@
        + u32_le_seq(p.locktime)
        + u32_le_seq(sighash_all_u32_spec(p.hashtype))
}

pub open spec fn p2pkh_script_code_bytes_match(sc: P2pkhScriptCode, out: [u8; 25]) -> bool {
    out@[0] == 0x76u8
        && out@[1] == 0xa9u8
        && out@[2] == 0x14u8
        && bytes20_at(out@, 3, sc.pubkey_hash)
        && out@[23] == 0x88u8
        && out@[24] == 0xacu8
}

pub open spec fn p2pkh_script_code_wire_match(sc: P2pkhScriptCode, out: [u8; 26]) -> bool {
    out@[0] == 0x19u8
        && out@[1] == 0x76u8
        && out@[2] == 0xa9u8
        && out@[3] == 0x14u8
        && bytes20_at(out@, 4, sc.pubkey_hash)
        && out@[24] == 0x88u8
        && out@[25] == 0xacu8
}

pub open spec fn preimage_bytes_match(p: P2wpkhSighashAllPreimage, out: [u8; 182]) -> bool {
    u32_le_at(out@, 0, p.version)
        && bytes32_at(out@, 4, p.hash_prevouts)
        && bytes32_at(out@, 36, p.hash_sequence)
        && bytes32_at(out@, 68, p.outpoint.txid)
        && u32_le_at(out@, 100, p.outpoint.vout)
        && out@[104] == 0x19u8
        && out@[105] == 0x76u8
        && out@[106] == 0xa9u8
        && out@[107] == 0x14u8
        && bytes20_at(out@, 108, p.script_code.pubkey_hash)
        && out@[128] == 0x88u8
        && out@[129] == 0xacu8
        && u64_le_at(out@, 130, p.amount)
        && u32_le_at(out@, 138, p.sequence)
        && bytes32_at(out@, 142, p.hash_outputs)
        && u32_le_at(out@, 174, p.locktime)
        && u32_le_at(out@, 178, sighash_all_u32_spec(p.hashtype))
}

pub open spec fn with_amount_spec(
    p: P2wpkhSighashAllPreimage,
    new_amount: u64,
) -> P2wpkhSighashAllPreimage {
    P2wpkhSighashAllPreimage {
        version: p.version,
        hash_prevouts: p.hash_prevouts,
        hash_sequence: p.hash_sequence,
        outpoint: p.outpoint,
        script_code: p.script_code,
        amount: new_amount,
        sequence: p.sequence,
        hash_outputs: p.hash_outputs,
        locktime: p.locktime,
        hashtype: p.hashtype,
    }
}

pub open spec fn preimage_fields_eq(
    p1: P2wpkhSighashAllPreimage,
    p2: P2wpkhSighashAllPreimage,
) -> bool {
    p1.version == p2.version
        && p1.hash_prevouts@ == p2.hash_prevouts@
        && p1.hash_sequence@ == p2.hash_sequence@
        && p1.outpoint.txid@ == p2.outpoint.txid@
        && p1.outpoint.vout == p2.outpoint.vout
        && p1.script_code.pubkey_hash@ == p2.script_code.pubkey_hash@
        && p1.amount == p2.amount
        && p1.sequence == p2.sequence
        && p1.hash_outputs@ == p2.hash_outputs@
        && p1.locktime == p2.locktime
        && p1.hashtype == p2.hashtype
}

pub open spec fn is_compressed_pubkey_spec(pk: Seq<u8>) -> bool {
    pk.len() == 33 && (pk[0] == 0x02u8 || pk[0] == 0x03u8)
}

pub open spec fn is_compressed_or_uncompressed_pubkey_spec(pk: Seq<u8>) -> bool {
    is_compressed_pubkey_spec(pk) || (pk.len() == 65 && pk[0] == 0x04u8)
}

pub open spec fn check_pubkey_encoding_witness_v0_spec(
    pk: Seq<u8>,
    flags: ScriptVerifyFlags,
) -> Result<(), ScriptErr> {
    if flags.strictenc && !is_compressed_or_uncompressed_pubkey_spec(pk) {
        Err(ScriptErr::PubKeyType)
    } else if flags.witness_pubkeytype && !is_compressed_pubkey_spec(pk) {
        Err(ScriptErr::WitnessPubKeyType)
    } else {
        Ok(())
    }
}

pub open spec fn der_bytes_spec(d: DerSigSlice<'_>) -> Seq<u8> {
    d.raw_sig@.subrange(0, d.der_len as int)
}

pub open spec fn der_slice_valid(d: DerSigSlice<'_>) -> bool {
    d.der_len as int + 1 == d.raw_sig@.len()
        && d.raw_sig@[d.der_len as int] == 0x01u8
}

/// Abstract external primitive contracts for `WITNESS_V0` P2WPKH `OP_CHECKSIG`.
/// No hash injectivity, collision resistance, or trusted success bit is assumed.
pub struct PrimitiveContracts {
    pub check_sig_encoding: spec_fn(Seq<u8>, ScriptVerifyFlags) -> Result<(), ScriptErr>,
    pub sha256d: spec_fn(Seq<u8>) -> [u8; 32],
    pub verify_ecdsa: spec_fn(Seq<u8>, [u8; 32], Seq<u8>) -> bool,
}

pub open spec fn sig_encoding_contract_empty_ok(c: PrimitiveContracts) -> bool {
    forall|flags: ScriptVerifyFlags| #[trigger] (c.check_sig_encoding)(Seq::empty(), flags) == Ok::<(), ScriptErr>(())
}

pub open spec fn finalize_checksig_spec(
    sig_is_empty: bool,
    flags: ScriptVerifyFlags,
    ecdsa_ok: bool,
) -> Result<bool, ScriptErr> {
    if !ecdsa_ok && flags.nullfail && !sig_is_empty {
        Err(ScriptErr::SigNullFail)
    } else {
        Ok(ecdsa_ok)
    }
}

/// The outer error marks a call outside this fixed-`SIGHASH_ALL` P2WPKH fragment.
/// `CheckSignatureEncoding` -> `CheckPubKeyEncoding` -> empty-sig check -> `SHA256d` ->
/// `VerifyECDSASignature(sig_der, sighash, pubkey)` -> `NULLFAIL`.
pub open spec fn eval_witness_v0_p2wpkh_spec(
    call: WitnessV0ChecksigCall<'_>,
    contracts: PrimitiveContracts,
) -> Result<Result<bool, ScriptErr>, ChecksigCallError> {
    match (contracts.check_sig_encoding)(call.sig@, call.flags) {
        Err(e) => Ok(Err(e)),
        Ok(()) => match check_pubkey_encoding_witness_v0_spec(call.pubkey@, call.flags) {
            Err(e) => Ok(Err(e)),
            Ok(()) => {
                if call.sig@.len() == 0 {
                    Ok(Ok(false))
                } else if call.sig@[call.sig@.len()-1] != 0x01u8 {
                    Err(ChecksigCallError::NonSighashAll)
                } else {
                    let sig_der = call.sig@.subrange(0, call.sig@.len() - 1);
                    let sighash = (contracts.sha256d)(preimage_seq(call.preimage));
                    let ecdsa_ok = (contracts.verify_ecdsa)(sig_der, sighash, call.pubkey@);
                    Ok(finalize_checksig_spec(false, call.flags, ecdsa_ok))
                }
            }
        },
    }
}

pub proof fn lemma_non_all_is_out_of_scope(
    call: WitnessV0ChecksigCall<'_>,
    contracts: PrimitiveContracts,
)
    requires
        ((contracts.check_sig_encoding)(call.sig@, call.flags)) is Ok,
        (check_pubkey_encoding_witness_v0_spec(call.pubkey@, call.flags)) is Ok,
        call.sig@.len() > 0,
        call.sig@[call.sig@.len() - 1] != 0x01u8,
    ensures
        eval_witness_v0_p2wpkh_spec(call, contracts) == Err::<Result<bool, ScriptErr>, ChecksigCallError>(ChecksigCallError::NonSighashAll),
{}

proof fn lemma_bytes20_at_subrange(buf: Seq<u8>, off: int, src: [u8; 20])
    requires
        0 <= off,
        off + 20 <= buf.len(),
        bytes20_at(buf, off, src),
    ensures
        buf.subrange(off, off + 20) == src@,
        forall|i: int| 0 <= i < 20 ==> buf[off + i] == #[trigger] src@[i],
{
    assert forall|i: int| 0 <= i < 20 implies buf[off + i] == #[trigger] src@[i] by {
        assert(
            i == 0 || i == 1 || i == 2 || i == 3 || i == 4
            || i == 5 || i == 6 || i == 7 || i == 8 || i == 9
            || i == 10 || i == 11 || i == 12 || i == 13 || i == 14
            || i == 15 || i == 16 || i == 17 || i == 18 || i == 19
        );
    };
    assert(buf.subrange(off, off + 20) =~= src@);
}

proof fn lemma_bytes32_at_subrange(buf: Seq<u8>, off: int, src: [u8; 32])
    requires
        0 <= off,
        off + 32 <= buf.len(),
        bytes32_at(buf, off, src),
    ensures
        buf.subrange(off, off + 32) == src@,
        forall|i: int| 0 <= i < 32 ==> buf[off + i] == #[trigger] src@[i],
{
    assert forall|i: int| 0 <= i < 32 implies buf[off + i] == #[trigger] src@[i] by {
        assert(
            i == 0 || i == 1 || i == 2 || i == 3 || i == 4 || i == 5 || i == 6 || i == 7
            || i == 8 || i == 9 || i == 10 || i == 11 || i == 12 || i == 13 || i == 14 || i == 15
            || i == 16 || i == 17 || i == 18 || i == 19 || i == 20 || i == 21 || i == 22 || i == 23
            || i == 24 || i == 25 || i == 26 || i == 27 || i == 28 || i == 29 || i == 30 || i == 31
        );
    };
    assert(buf.subrange(off, off + 32) =~= src@);
}

pub proof fn lemma_u32_le_exact(buf: Seq<u8>, off: int, v: u32)
    requires
        0 <= off,
        off + 4 <= buf.len(),
        u32_le_at(buf, off, v),
    ensures
        le_u32_spec(buf, off) == v as int,
        buf.subrange(off, off + 4) == u32_le_seq(v),
{
    assert(buf.subrange(off, off + 4) =~= u32_le_seq(v));
}

pub proof fn lemma_u64_le_exact(buf: Seq<u8>, off: int, v: u64)
    requires
        0 <= off,
        off + 8 <= buf.len(),
        u64_le_at(buf, off, v),
    ensures
        le_u64_spec(buf, off) == v as int,
        buf.subrange(off, off + 8) == u64_le_seq(v),
        u32_le_at(buf,off,(v%4294967296) as u32),
        u32_le_at(buf,off+4,(v/4294967296) as u32),
{
    lemma_u32_le_exact(buf,off,(v % 4294967296) as u32);
    lemma_u32_le_exact(buf,off+4,(v / 4294967296) as u32);
    assert(le_u64_spec(buf,off)==le_u32_spec(buf,off)+4294967296*le_u32_spec(buf,off+4));
    assert(buf.subrange(off, off + 8) =~= u64_le_seq(v));
}

pub proof fn lemma_p2pkh_script_code_eq_spec(sc: P2pkhScriptCode, out: [u8; 25])
    requires
        p2pkh_script_code_bytes_match(sc, out),
    ensures
        out@ == p2pkh_script_code_seq(sc),
{
    lemma_bytes20_at_subrange(out@, 3, sc.pubkey_hash);
    assert forall|i: int| 0 <= i < 25 implies out@[i] == p2pkh_script_code_seq(sc)[i] by {
        if i < 3 {
            assert(i == 0 || i == 1 || i == 2);
        } else if i < 23 {
            assert(out@[3 + (i - 3)] == sc.pubkey_hash@[i - 3]);
        } else {
            assert(i == 23 || i == 24);
        }
    };
    assert(out@ =~= p2pkh_script_code_seq(sc));
}

pub proof fn lemma_preimage_eq_spec(p: P2wpkhSighashAllPreimage, out: [u8; 182])
    requires
        preimage_bytes_match(p, out),
    ensures
        out@ == preimage_seq(p),
{
    lemma_bytes32_at_subrange(out@, 4, p.hash_prevouts);
    lemma_bytes32_at_subrange(out@, 36, p.hash_sequence);
    lemma_bytes32_at_subrange(out@, 68, p.outpoint.txid);
    lemma_bytes20_at_subrange(out@, 108, p.script_code.pubkey_hash);
    lemma_bytes32_at_subrange(out@, 142, p.hash_outputs);
    assert forall|i: int| 0 <= i < 182 implies out@[i] == preimage_seq(p)[i] by {
        if i < 4 {
            assert(i == 0 || i == 1 || i == 2 || i == 3);
        } else if i < 36 {
            assert(out@[4 + (i - 4)] == p.hash_prevouts@[i - 4]);
        } else if i < 68 {
            assert(out@[36 + (i - 36)] == p.hash_sequence@[i - 36]);
        } else if i < 100 {
            assert(out@[68 + (i - 68)] == p.outpoint.txid@[i - 68]);
        } else if i < 104 {
            assert(i == 100 || i == 101 || i == 102 || i == 103);
        } else if i < 108 {
            assert(i == 104 || i == 105 || i == 106 || i == 107);
        } else if i < 128 {
            assert(out@[108 + (i - 108)] == p.script_code.pubkey_hash@[i - 108]);
        } else if i < 130 {
            assert(i == 128 || i == 129);
        } else if i < 138 {
            assert(
                i == 130 || i == 131 || i == 132 || i == 133
                || i == 134 || i == 135 || i == 136 || i == 137
            );
        } else if i < 142 {
            assert(i == 138 || i == 139 || i == 140 || i == 141);
        } else if i < 174 {
            assert(out@[142 + (i - 142)] == p.hash_outputs@[i - 142]);
        } else if i < 178 {
            assert(i == 174 || i == 175 || i == 176 || i == 177);
        } else {
            assert(i == 178 || i == 179 || i == 180 || i == 181);
        }
    };
    assert(out@ =~= preimage_seq(p));
}

/// Proves exact byte-range placement of every BIP 143 P2WPKH `SIGHASH_ALL` field.
pub proof fn lemma_field_placements_exact(p: P2wpkhSighashAllPreimage, out: [u8; 182])
    requires
        preimage_bytes_match(p, out),
    ensures
        out@.len() == 182,
        out@.subrange(0, 4) == u32_le_seq(p.version),
        le_u32_spec(out@, 0) == p.version as int,
        out@.subrange(4, 36) == p.hash_prevouts@,
        out@.subrange(36, 68) == p.hash_sequence@,
        out@.subrange(68, 100) == p.outpoint.txid@,
        out@.subrange(100, 104) == u32_le_seq(p.outpoint.vout),
        le_u32_spec(out@, 100) == p.outpoint.vout as int,
        out@.subrange(104, 130) == p2pkh_script_code_wire_seq(p.script_code),
        out@.subrange(104, 108) == seq![0x19u8, 0x76u8, 0xa9u8, 0x14u8],
        out@.subrange(108, 128) == p.script_code.pubkey_hash@,
        out@.subrange(128, 130) == seq![0x88u8, 0xacu8],
        out@.subrange(130, 138) == u64_le_seq(p.amount),
        le_u64_spec(out@, 130) == p.amount as int,
        out@.subrange(138, 142) == u32_le_seq(p.sequence),
        le_u32_spec(out@, 138) == p.sequence as int,
        out@.subrange(142, 174) == p.hash_outputs@,
        out@.subrange(174, 178) == u32_le_seq(p.locktime),
        le_u32_spec(out@, 174) == p.locktime as int,
        out@.subrange(178, 182) == seq![0x01u8, 0x00u8, 0x00u8, 0x00u8],
        le_u32_spec(out@, 178) == 1,
{
    lemma_preimage_eq_spec(p, out);
    lemma_u32_le_exact(out@, 0, p.version);
    lemma_bytes32_at_subrange(out@, 4, p.hash_prevouts);
    lemma_bytes32_at_subrange(out@, 36, p.hash_sequence);
    lemma_bytes32_at_subrange(out@, 68, p.outpoint.txid);
    lemma_u32_le_exact(out@, 100, p.outpoint.vout);
    lemma_bytes20_at_subrange(out@, 108, p.script_code.pubkey_hash);
    lemma_u64_le_exact(out@, 130, p.amount);
    lemma_u32_le_exact(out@, 138, p.sequence);
    lemma_bytes32_at_subrange(out@, 142, p.hash_outputs);
    lemma_u32_le_exact(out@, 174, p.locktime);
    lemma_u32_le_exact(out@, 178, sighash_all_u32_spec(p.hashtype));
    assert(out@.subrange(104, 108) =~= seq![0x19u8, 0x76u8, 0xa9u8, 0x14u8]);
    assert(out@.subrange(128, 130) =~= seq![0x88u8, 0xacu8]);
    assert(out@.subrange(104, 130) =~= p2pkh_script_code_wire_seq(p.script_code));
    assert(out@.subrange(178, 182) =~= seq![0x01u8, 0x00u8, 0x00u8, 0x00u8]);
}

/// Proves that changing only `amount` (for any two distinct `u64` values, including
/// zeroes, interior zero bytes, sign-bit transitions, and high bytes) changes the
/// encoded preimage strictly within bytes `130..138` and leaves all other bytes equal.
pub proof fn lemma_amount_change_changes_preimage(
    p: P2wpkhSighashAllPreimage,
    new_amount: u64,
    out1: [u8; 182],
    out2: [u8; 182],
)
    requires
        p.amount != new_amount,
        preimage_bytes_match(p, out1),
        preimage_bytes_match(with_amount_spec(p, new_amount), out2),
    ensures
        out1 != out2,
        out1@ != out2@,
        exists|idx: int| 130 <= idx < 138 && #[trigger] out1@[idx] != #[trigger] out2@[idx],
        forall|i: int| (0 <= i < 130 || 138 <= i < 182) ==> #[trigger] out1@[i] == #[trigger] out2@[i],
{
    let p2 = with_amount_spec(p, new_amount);
    lemma_preimage_eq_spec(p, out1);
    lemma_preimage_eq_spec(p2, out2);
    lemma_u64_le_exact(out1@, 130, p.amount);
    lemma_u64_le_exact(out2@, 130, new_amount);
    if !(exists|idx: int| 130 <= idx < 138 && out1@[idx] != out2@[idx]) {
        assert(out1@[130] == out2@[130]);
        assert(out1@[131] == out2@[131]);
        assert(out1@[132] == out2@[132]);
        assert(out1@[133] == out2@[133]);
        assert(out1@[134] == out2@[134]);
        assert(out1@[135] == out2@[135]);
        assert(out1@[136] == out2@[136]);
        assert(out1@[137] == out2@[137]);
        assert(le_u64_spec(out1@, 130) == le_u64_spec(out2@, 130));
        assert(false);
    }
    let idx = choose|idx: int| 130 <= idx < 138 && out1@[idx] != out2@[idx];
    assert(out1@[idx] != out2@[idx]);
    assert(out1@ != out2@);
    assert(out1 != out2);
    lemma_bytes32_at_subrange(out1@, 4, p.hash_prevouts);
    lemma_bytes32_at_subrange(out2@, 4, p.hash_prevouts);
    lemma_bytes32_at_subrange(out1@, 36, p.hash_sequence);
    lemma_bytes32_at_subrange(out2@, 36, p.hash_sequence);
    lemma_bytes32_at_subrange(out1@, 68, p.outpoint.txid);
    lemma_bytes32_at_subrange(out2@, 68, p.outpoint.txid);
    lemma_bytes20_at_subrange(out1@, 108, p.script_code.pubkey_hash);
    lemma_bytes20_at_subrange(out2@, 108, p.script_code.pubkey_hash);
    lemma_bytes32_at_subrange(out1@, 142, p.hash_outputs);
    lemma_bytes32_at_subrange(out2@, 142, p.hash_outputs);
    assert forall|i: int| (0 <= i < 130 || 138 <= i < 182)
        implies #[trigger] out1@[i] == #[trigger] out2@[i]
    by {
        if i < 4 {
            assert(i == 0 || i == 1 || i == 2 || i == 3);
        } else if i < 36 {
            assert(out1@[4 + (i - 4)] == p.hash_prevouts@[i - 4]);
            assert(out2@[4 + (i - 4)] == p.hash_prevouts@[i - 4]);
        } else if i < 68 {
            assert(out1@[36 + (i - 36)] == p.hash_sequence@[i - 36]);
            assert(out2@[36 + (i - 36)] == p.hash_sequence@[i - 36]);
        } else if i < 100 {
            assert(out1@[68 + (i - 68)] == p.outpoint.txid@[i - 68]);
            assert(out2@[68 + (i - 68)] == p.outpoint.txid@[i - 68]);
        } else if i < 108 {
            assert(
                i == 100 || i == 101 || i == 102 || i == 103
                || i == 104 || i == 105 || i == 106 || i == 107
            );
        } else if i < 128 {
            assert(out1@[108 + (i - 108)] == p.script_code.pubkey_hash@[i - 108]);
            assert(out2@[108 + (i - 108)] == p.script_code.pubkey_hash@[i - 108]);
        } else if i < 130 {
            assert(i == 128 || i == 129);
        } else if i < 142 {
            assert(i == 138 || i == 139 || i == 140 || i == 141);
        } else if i < 174 {
            assert(out1@[142 + (i - 142)] == p.hash_outputs@[i - 142]);
            assert(out2@[142 + (i - 142)] == p.hash_outputs@[i - 142]);
        } else {
            assert(
                i == 174 || i == 175 || i == 176 || i == 177
                || i == 178 || i == 179 || i == 180 || i == 181
            );
        }
    };
}

/// Proves full injectivity of preimage encoding across all 10 typed fields.
pub proof fn lemma_preimage_encoding_injective(
    p1: P2wpkhSighashAllPreimage,
    p2: P2wpkhSighashAllPreimage,
    out1: [u8; 182],
    out2: [u8; 182],
)
    requires
        preimage_bytes_match(p1, out1),
        preimage_bytes_match(p2, out2),
        out1@ == out2@,
    ensures
        preimage_fields_eq(p1, p2),
{
    lemma_field_placements_exact(p1, out1);
    lemma_field_placements_exact(p2, out2);
    assert(p1.version as int == p2.version as int);
    assert(p1.outpoint.vout as int == p2.outpoint.vout as int);
    assert(p1.amount as int == p2.amount as int);
    assert(p1.sequence as int == p2.sequence as int);
    assert(p1.locktime as int == p2.locktime as int);
    match (p1.hashtype, p2.hashtype) {
        (SighashAll::All, SighashAll::All) => {}
    }
}

/// Proves no trusted success bit can bypass encoding checks or `verify_ecdsa`:
/// `eval_witness_v0_p2wpkh_spec` returns `Ok(Ok(true))` only when both encoding checks pass,
/// `sig` has an ALL suffix, and `verify_ecdsa` accepts `(sig_der, sha256d(preimage_seq), pubkey)`.
pub proof fn lemma_no_trusted_success_bit(
    call: WitnessV0ChecksigCall<'_>,
    contracts: PrimitiveContracts,
)
    requires
        eval_witness_v0_p2wpkh_spec(call, contracts) == Ok::<Result<bool, ScriptErr>, ChecksigCallError>(Ok(true)),
    ensures
        ((contracts.check_sig_encoding)(call.sig@, call.flags)) is Ok,
        (check_pubkey_encoding_witness_v0_spec(call.pubkey@, call.flags)) is Ok,
        call.sig@.len() > 0,
        call.sig@[call.sig@.len() - 1] == 0x01u8,
        (contracts.verify_ecdsa)(
            call.sig@.subrange(0, call.sig@.len() - 1),
            (contracts.sha256d)(preimage_seq(call.preimage)),
            call.pubkey@,
        ),
{
   match (contracts.check_sig_encoding)(call.sig@, call.flags) {
       Err(_) => {assert(false);},
       Ok(()) => {}
   }
   match check_pubkey_encoding_witness_v0_spec(call.pubkey@, call.flags) {
       Err(_) => {assert(false);},
       Ok(()) => {}
   }
   assert(call.sig@.len()>0);
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == sighash_all_u32_spec(h),
        result == 1u32,
))]
pub fn sighash_all_u32(h: SighashAll) -> u32 {
    match h {
        SighashAll::All => 1u32,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        u32_le_at(result@, 0, v),
        le_u32_spec(result@, 0) == v as int,
))]
pub fn encode_u32_le(v: u32) -> [u8; 4] {
    let b0 = (v % 256) as u8;
    let b1 = ((v / 256) % 256) as u8;
    let b2 = ((v / 65_536) % 256) as u8;
    let b3 = (v / 16_777_216) as u8;
    [b0, b1, b2, b3]
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        u64_le_at(result@, 0, v),
        le_u64_spec(result@, 0) == v as int,
))]
pub fn encode_u64_le(v: u64) -> [u8; 8] {
    let lo = encode_u32_le((v % 4_294_967_296) as u32);
    let hi = encode_u32_le((v / 4_294_967_296) as u32);
    [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1], hi[2], hi[3]]
}

/// Constructs the 25-byte P2PKH `scriptCode` (`76 a9 14 <20B-hash> 88 ac`) from a pubkey hash.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        p2pkh_script_code_bytes_match(sc, result),
))]
pub fn encode_p2pkh_script_code(sc: P2pkhScriptCode) -> [u8; 25] {
    let h = sc.pubkey_hash;
    [
        0x76, 0xa9, 0x14, h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8], h[9], h[10], h[11],
        h[12], h[13], h[14], h[15], h[16], h[17], h[18], h[19], 0x88, 0xac,
    ]
}

/// Constructs `CompactSize(25) || scriptCode` (`19 76 a9 14 <20B-hash> 88 ac`, 26 bytes).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        p2pkh_script_code_wire_match(sc, result),
))]
pub fn encode_p2pkh_script_code_wire(sc: P2pkhScriptCode) -> [u8; 26] {
    let b = encode_p2pkh_script_code(sc);
    [
        0x19, b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12],
        b[13], b[14], b[15], b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23], b[24],
    ]
}

/// Encodes the fixed 182-byte BIP 143 P2WPKH `SIGHASH_ALL` preimage (`R-SCR-143-09`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        preimage_bytes_match(p, result),
        le_u32_spec(result@, 0) == p.version as int,
        le_u32_spec(result@, 100) == p.outpoint.vout as int,
        le_u64_spec(result@, 130) == p.amount as int,
        le_u32_spec(result@, 138) == p.sequence as int,
        le_u32_spec(result@, 174) == p.locktime as int,
        le_u32_spec(result@, 178) == 1,
))]
pub fn encode_preimage(p: P2wpkhSighashAllPreimage) -> [u8; 182] {
    let ver = encode_u32_le(p.version);
    let hp = p.hash_prevouts;
    let hs = p.hash_sequence;
    let txid = p.outpoint.txid;
    let vout = encode_u32_le(p.outpoint.vout);
    let sc = encode_p2pkh_script_code_wire(p.script_code);
    let amt = encode_u64_le(p.amount);
    let seq = encode_u32_le(p.sequence);
    let ho = p.hash_outputs;
    let lt = encode_u32_le(p.locktime);
    let ht = encode_u32_le(sighash_all_u32(p.hashtype));
    [
        ver[0], ver[1], ver[2], ver[3], hp[0], hp[1], hp[2], hp[3], hp[4], hp[5], hp[6], hp[7],
        hp[8], hp[9], hp[10], hp[11], hp[12], hp[13], hp[14], hp[15], hp[16], hp[17], hp[18],
        hp[19], hp[20], hp[21], hp[22], hp[23], hp[24], hp[25], hp[26], hp[27], hp[28], hp[29],
        hp[30], hp[31], hs[0], hs[1], hs[2], hs[3], hs[4], hs[5], hs[6], hs[7], hs[8], hs[9],
        hs[10], hs[11], hs[12], hs[13], hs[14], hs[15], hs[16], hs[17], hs[18], hs[19], hs[20],
        hs[21], hs[22], hs[23], hs[24], hs[25], hs[26], hs[27], hs[28], hs[29], hs[30], hs[31],
        txid[0], txid[1], txid[2], txid[3], txid[4], txid[5], txid[6], txid[7], txid[8], txid[9],
        txid[10], txid[11], txid[12], txid[13], txid[14], txid[15], txid[16], txid[17], txid[18],
        txid[19], txid[20], txid[21], txid[22], txid[23], txid[24], txid[25], txid[26], txid[27],
        txid[28], txid[29], txid[30], txid[31], vout[0], vout[1], vout[2], vout[3], sc[0], sc[1],
        sc[2], sc[3], sc[4], sc[5], sc[6], sc[7], sc[8], sc[9], sc[10], sc[11], sc[12], sc[13],
        sc[14], sc[15], sc[16], sc[17], sc[18], sc[19], sc[20], sc[21], sc[22], sc[23], sc[24],
        sc[25], amt[0], amt[1], amt[2], amt[3], amt[4], amt[5], amt[6], amt[7], seq[0], seq[1],
        seq[2], seq[3], ho[0], ho[1], ho[2], ho[3], ho[4], ho[5], ho[6], ho[7], ho[8], ho[9],
        ho[10], ho[11], ho[12], ho[13], ho[14], ho[15], ho[16], ho[17], ho[18], ho[19], ho[20],
        ho[21], ho[22], ho[23], ho[24], ho[25], ho[26], ho[27], ho[28], ho[29], ho[30], ho[31],
        lt[0], lt[1], lt[2], lt[3], ht[0], ht[1], ht[2], ht[3],
    ]
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == with_amount_spec(p, new_amount),
))]
pub fn with_amount(p: P2wpkhSighashAllPreimage, new_amount: u64) -> P2wpkhSighashAllPreimage {
    P2wpkhSighashAllPreimage {
        version: p.version,
        hash_prevouts: p.hash_prevouts,
        hash_sequence: p.hash_sequence,
        outpoint: p.outpoint,
        script_code: p.script_code,
        amount: new_amount,
        sequence: p.sequence,
        hash_outputs: p.hash_outputs,
        locktime: p.locktime,
        hashtype: p.hashtype,
    }
}

/// Safe indexed read into the DER payload of a `DerSigSlice` without panicking.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(b) => (idx as int) < (d.der_len as int)
                && (d.der_len as int) <= d.raw_sig@.len()
                && b == d.raw_sig@[idx as int],
            None => (idx as int) >= (d.der_len as int)
                || (d.der_len as int) > d.raw_sig@.len(),
        },
))]
pub fn der_sig_byte(d: DerSigSlice<'_>, idx: usize) -> Option<u8> {
    if d.der_len <= d.raw_sig.len() && idx < d.der_len {
        Some(d.raw_sig[idx])
    } else {
        None
    }
}

/// Builds bounded witness v0 `OP_CHECKSIG` call data from `(sig, pubkey, amount, flags, preimage)`.
/// Enforces `MAX_SCRIPT_ELEMENT_SIZE = 520` and binds `amount` directly into `preimage.amount`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Ok(call) => call.sig@ == sig@
                && call.pubkey@ == pubkey@
                && call.flags == flags
                && call.preimage == with_amount_spec(preimage, amount)
                && call.preimage.amount == amount
                && call.sigversion == SigVersion::WitnessV0
                && call.sig@.len() <= 520
                && call.pubkey@.len() <= 520,
            Err(ChecksigCallError::ElementTooLarge) => sig@.len() > 520 || pubkey@.len() > 520,
            Err(ChecksigCallError::NonSighashAll) => false,
        },
))]
pub fn build_witness_v0_checksig_call<'a>(
    sig: &'a [u8],
    pubkey: &'a [u8],
    amount: u64,
    flags: ScriptVerifyFlags,
    preimage: P2wpkhSighashAllPreimage,
) -> Result<WitnessV0ChecksigCall<'a>, ChecksigCallError> {
    if sig.len() > 520 || pubkey.len() > 520 {
        return Err(ChecksigCallError::ElementTooLarge);
    }
    Ok(WitnessV0ChecksigCall {
        sig,
        pubkey,
        flags,
        preimage: with_amount(preimage, amount),
        sigversion: SigVersion::WitnessV0,
    })
}

/// Step 1 (`SIG-04`): extracts `CheckSignatureEncoding(sig, flags)` arguments before pubkey checks.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.sig@ == call.sig@,
        result.flags == call.flags,
))]
pub fn sig_encoding_call<'a>(call: WitnessV0ChecksigCall<'a>) -> SigEncodingCall<'a> {
    SigEncodingCall {
        sig: call.sig,
        flags: call.flags,
    }
}

/// Step 2 (`SIG-04`): extracts `CheckPubKeyEncoding(pubkey, flags, sigversion)` arguments.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.pubkey@ == call.pubkey@,
        result.flags == call.flags,
        result.sigversion == call.sigversion,
))]
pub fn pubkey_encoding_call<'a>(call: WitnessV0ChecksigCall<'a>) -> PubKeyEncodingCall<'a> {
    PubKeyEncodingCall {
        pubkey: call.pubkey,
        flags: call.flags,
        sigversion: call.sigversion,
    }
}

/// Evaluates `CheckPubKeyEncoding(pubkey, flags, WITNESS_V0)` (`SIG-04`, `SH-07`):
/// `STRICTENC` (`PubKeyType`) is checked strictly before `WITNESS_PUBKEYTYPE`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == check_pubkey_encoding_witness_v0_spec(call.pubkey@, call.flags),
))]
pub fn check_pubkey_encoding_witness_v0(call: PubKeyEncodingCall<'_>) -> Result<(), ScriptErr> {
    let pk = call.pubkey;
    let is_compressed = pk.len() == 33 && (pk[0] == 0x02 || pk[0] == 0x03);
    let is_uncompressed = pk.len() == 65 && pk[0] == 0x04;
    if call.flags.strictenc && !(is_compressed || is_uncompressed) {
        return Err(ScriptErr::PubKeyType);
    }
    if call.flags.witness_pubkeytype && !is_compressed {
        return Err(ScriptErr::WitnessPubKeyType);
    }
    Ok(())
}

/// Step 3 (`SIG-05`, `R-SCR-143-09`, `SH-06`): prepares the fixed `SIGHASH_ALL` digest input
/// and `CheckECDSASignature(sig, pubkey, scriptCode, WITNESS_V0)` call data.
/// No `FindAndDelete` runs in `WITNESS_V0` (`SIG-03`, `R-SCR-143-10`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Ok(ChecksigDispatch::EmptySig) => call.sig@.len() == 0,
            Ok(ChecksigDispatch::HashAndVerify(dv)) =>
                call.sig@.len() > 0
                && call.sig@[call.sig@.len() - 1] == 0x01u8
                && dv.check_ecdsa.sig@ == call.sig@
                && dv.check_ecdsa.pubkey@ == call.pubkey@
                && dv.check_ecdsa.sigversion == SigVersion::WitnessV0
                && p2pkh_script_code_bytes_match(call.preimage.script_code, dv.check_ecdsa.script_code)
                && der_slice_valid(dv.sig_der)
                && dv.sig_der.raw_sig@ == call.sig@
                && dv.amount == call.preimage.amount
                && dv.flags == call.flags
                && preimage_bytes_match(call.preimage, dv.digest_input)
                && le_u64_spec(dv.digest_input@, 130) == dv.amount as int,
            Err(ChecksigCallError::NonSighashAll) =>
                call.sig@.len() > 0 && call.sig@[call.sig@.len() - 1] != 0x01u8,
            Err(ChecksigCallError::ElementTooLarge) => false,
        },
))]
pub fn prepare_digest_and_ecdsa<'a>(
    call: WitnessV0ChecksigCall<'a>,
) -> Result<ChecksigDispatch<'a>, ChecksigCallError> {
    if call.sig.is_empty() {
        return Ok(ChecksigDispatch::EmptySig);
    }
    let der_len = call.sig.len() - 1;
    if call.sig[der_len] != 0x01 {
        return Err(ChecksigCallError::NonSighashAll);
    }
    let script_code = encode_p2pkh_script_code(call.preimage.script_code);
    let digest_input = encode_preimage(call.preimage);
    Ok(ChecksigDispatch::HashAndVerify(DigestAndVerifyCall {
        check_ecdsa: CheckEcdsaCallArgs {
            sig: call.sig,
            pubkey: call.pubkey,
            script_code,
            sigversion: SigVersion::WitnessV0,
        },
        sig_der: DerSigSlice {
            raw_sig: call.sig,
            der_len,
        },
        amount: call.preimage.amount,
        flags: call.flags,
        digest_input,
    }))
}

/// Step 4 (`SH-07`): binds `(sig_der, sighash, pubkey)` in `VerifyECDSASignature` argument order
/// after the external `SHA256d` primitive hashes `prepared.digest_input`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result.sig_der == prepared.sig_der,
        result.sighash == sighash,
        result.pubkey@ == prepared.check_ecdsa.pubkey@,
))]
pub fn bind_ecdsa_verify_call<'a>(
    prepared: DigestAndVerifyCall<'a>,
    sighash: [u8; 32],
) -> EcdsaVerifyCall<'a> {
    EcdsaVerifyCall {
        sig_der: prepared.sig_der,
        sighash,
        pubkey: prepared.check_ecdsa.pubkey,
    }
}

/// Step 5 (`SIG-05`): applies `SCRIPT_VERIFY_NULLFAIL` to the external ECDSA verification
/// return value. Empty signatures never trigger `NULLFAIL`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == finalize_checksig_spec(sig_is_empty, flags, ecdsa_ok),
))]
pub fn finalize_witness_v0_checksig(
    sig_is_empty: bool,
    flags: ScriptVerifyFlags,
    ecdsa_ok: bool,
) -> Result<bool, ScriptErr> {
    if !ecdsa_ok && flags.nullfail && !sig_is_empty {
        Err(ScriptErr::SigNullFail)
    } else {
        Ok(ecdsa_ok)
    }
}

#[cfg(all(test, not(verus_keep_ghost)))]
mod tests {
    use super::*;

    fn sample_preimage(amount: u64) -> P2wpkhSighashAllPreimage {
        let mut hp = [0u8; 32];
        let mut hs = [0u8; 32];
        let mut txid = [0u8; 32];
        let mut ho = [0u8; 32];
        let mut pkh = [0u8; 20];
        let mut i = 0;
        while i < 32 {
            hp[i] = 0x10 + (i as u8);
            hs[i] = 0x30 + (i as u8);
            txid[i] = 0x50 + (i as u8);
            ho[i] = 0x90 + (i as u8);
            i += 1;
        }
        let mut j = 0;
        while j < 20 {
            pkh[j] = 0x70 + (j as u8);
            j += 1;
        }
        P2wpkhSighashAllPreimage {
            version: 0x0102_0304,
            hash_prevouts: hp,
            hash_sequence: hs,
            outpoint: OutPoint {
                txid,
                vout: 0x0506_0708,
            },
            script_code: P2pkhScriptCode { pubkey_hash: pkh },
            amount,
            sequence: 0xfeff_ffff,
            hash_outputs: ho,
            locktime: 0x090a_0b0c,
            hashtype: SighashAll::All,
        }
    }

    #[test]
    fn exact_field_placement_all_offsets() {
        let p = sample_preimage(600_000_000);
        let raw = encode_preimage(p);
        assert_eq!(raw.len(), PREIMAGE_LEN);
        assert_eq!(
            &raw[VERSION_OFF..VERSION_OFF + 4],
            &[0x04, 0x03, 0x02, 0x01]
        );
        assert_eq!(
            &raw[HASH_PREVOUTS_OFF..HASH_PREVOUTS_OFF + 32],
            &p.hash_prevouts
        );
        assert_eq!(
            &raw[HASH_SEQUENCE_OFF..HASH_SEQUENCE_OFF + 32],
            &p.hash_sequence
        );
        assert_eq!(
            &raw[OUTPOINT_TXID_OFF..OUTPOINT_TXID_OFF + 32],
            &p.outpoint.txid
        );
        assert_eq!(
            &raw[OUTPOINT_VOUT_OFF..OUTPOINT_VOUT_OFF + 4],
            &[0x08, 0x07, 0x06, 0x05]
        );
        assert_eq!(
            &raw[SCRIPT_CODE_WIRE_OFF..SCRIPT_CODE_WIRE_OFF + 4],
            &[COMPACT_SIZE_25, OP_DUP, OP_HASH160, OP_PUSHBYTES_20]
        );
        assert_eq!(
            &raw[PUBKEY_HASH_OFF..PUBKEY_HASH_OFF + 20],
            &p.script_code.pubkey_hash
        );
        assert_eq!(&raw[128..130], &[OP_EQUALVERIFY, OP_CHECKSIG]);
        assert_eq!(
            &raw[AMOUNT_OFF..AMOUNT_OFF + 8],
            &[0x00, 0x46, 0xc3, 0x23, 0x00, 0x00, 0x00, 0x00]
        );
        assert_eq!(
            &raw[SEQUENCE_OFF..SEQUENCE_OFF + 4],
            &[0xff, 0xff, 0xff, 0xfe]
        );
        assert_eq!(
            &raw[HASH_OUTPUTS_OFF..HASH_OUTPUTS_OFF + 32],
            &p.hash_outputs
        );
        assert_eq!(
            &raw[LOCKTIME_OFF..LOCKTIME_OFF + 4],
            &[0x0c, 0x0b, 0x0a, 0x09]
        );
        assert_eq!(
            &raw[HASHTYPE_OFF..HASHTYPE_OFF + 4],
            &[SIGHASH_ALL_BYTE, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn p2pkh_script_code_and_wire_prefix() {
        let p = sample_preimage(0);
        let sc = encode_p2pkh_script_code(p.script_code);
        let wire = encode_p2pkh_script_code_wire(p.script_code);
        assert_eq!(sc.len(), P2PKH_SCRIPT_CODE_LEN);
        assert_eq!(wire.len(), P2PKH_SCRIPT_CODE_WIRE_LEN);
        assert_eq!(wire[0], COMPACT_SIZE_25);
        assert_eq!(&wire[1..26], &sc[0..25]);
        assert_eq!(&sc[0..3], &[OP_DUP, OP_HASH160, OP_PUSHBYTES_20]);
        assert_eq!(&sc[3..23], &p.script_code.pubkey_hash);
        assert_eq!(&sc[23..25], &[OP_EQUALVERIFY, OP_CHECKSIG]);
    }

    #[test]
    fn amount_sensitivity_zeroes_and_high_bytes() {
        let pairs: [(u64, u64); 9] = [
            (0, 1),
            (0, 0x0000_0000_0000_0100),
            (0, 0x0000_0001_0000_0000),
            (0, 0x0100_0000_0000_0000),
            (0, 0x8000_0000_0000_0000),
            (0x7fff_ffff_ffff_ffff, 0x8000_0000_0000_0000),
            (MAX_MONEY_SATOSHIS, MAX_MONEY_SATOSHIS + 1),
            (0x00ff_00ff_00ff_00ff, 0x00ff_00ff_00ff_0000),
            (u64::MAX - 1, u64::MAX),
        ];
        for (a, b) in pairs {
            let b1 = encode_preimage(sample_preimage(a));
            let b2 = encode_preimage(sample_preimage(b));
            assert_ne!(b1, b2);
            assert_eq!(&b1[..AMOUNT_OFF], &b2[..AMOUNT_OFF]);
            assert_eq!(&b1[AMOUNT_OFF + 8..], &b2[AMOUNT_OFF + 8..]);
            assert_eq!(&b1[AMOUNT_OFF..AMOUNT_OFF + 8], &a.to_le_bytes());
            assert_eq!(&b2[AMOUNT_OFF..AMOUNT_OFF + 8], &b.to_le_bytes());
        }

        let base = encode_preimage(sample_preimage(0));
        for k in 0..8usize {
            let flipped = encode_preimage(sample_preimage(1u64 << (8 * k)));
            for idx in 0..PREIMAGE_LEN {
                if idx == AMOUNT_OFF + k {
                    assert_eq!(flipped[idx], 1);
                    assert_ne!(flipped[idx], base[idx]);
                } else {
                    assert_eq!(flipped[idx], base[idx]);
                }
            }
        }
    }

    #[test]
    fn call_data_binding_and_verification_order() {
        let sig: [u8; 9] = [
            0x30,
            0x06,
            0x02,
            0x01,
            0x01,
            0x02,
            0x01,
            0x01,
            SIGHASH_ALL_BYTE,
        ];
        let mut compressed_pk = [0x22u8; 33];
        compressed_pk[0] = 0x02;
        let mut uncompressed_pk = [0x33u8; 65];
        uncompressed_pk[0] = 0x04;
        let mut hybrid_pk = [0x44u8; 65];
        hybrid_pk[0] = 0x06;

        let strict_flags = ScriptVerifyFlags {
            dersig: true,
            low_s: true,
            strictenc: true,
            witness_pubkeytype: true,
            nullfail: true,
        };
        let consensus_only_flags = ScriptVerifyFlags {
            dersig: true,
            low_s: false,
            strictenc: false,
            witness_pubkeytype: false,
            nullfail: false,
        };

        let p = sample_preimage(123_456);
        let call =
            build_witness_v0_checksig_call(&sig, &compressed_pk, 600_000_000, strict_flags, p)
                .expect("valid bounded call");
        assert_eq!(call.preimage.amount, 600_000_000);
        assert_eq!(call.sigversion, SigVersion::WitnessV0);

        let se = sig_encoding_call(call);
        assert_eq!(se.sig, &sig);
        assert_eq!(se.flags, strict_flags);

        let pe = pubkey_encoding_call(call);
        assert_eq!(check_pubkey_encoding_witness_v0(pe), Ok(()));

        // Precedence (`SIG-04`): STRICTENC PubKeyType precedes WITNESS_PUBKEYTYPE on hybrid keys.
        let hybrid_call =
            build_witness_v0_checksig_call(&sig, &hybrid_pk, 600_000_000, strict_flags, p)
                .expect("bounded");
        assert_eq!(
            check_pubkey_encoding_witness_v0(pubkey_encoding_call(hybrid_call)),
            Err(ScriptErr::PubKeyType)
        );
        // Uncompressed key passes STRICTENC but fails WITNESS_PUBKEYTYPE.
        let uncomp_call =
            build_witness_v0_checksig_call(&sig, &uncompressed_pk, 600_000_000, strict_flags, p)
                .expect("bounded");
        assert_eq!(
            check_pubkey_encoding_witness_v0(pubkey_encoding_call(uncomp_call)),
            Err(ScriptErr::WitnessPubKeyType)
        );
        // Without policy flags, hybrid and uncompressed keys pass CheckPubKeyEncoding (`SH-07`).
        let hybrid_consensus =
            build_witness_v0_checksig_call(&sig, &hybrid_pk, 600_000_000, consensus_only_flags, p)
                .expect("bounded");
        assert_eq!(
            check_pubkey_encoding_witness_v0(pubkey_encoding_call(hybrid_consensus)),
            Ok(())
        );

        let prepared = match prepare_digest_and_ecdsa(call) {
            Ok(ChecksigDispatch::HashAndVerify(dv)) => dv,
            _ => panic!("expected HashAndVerify"),
        };
        assert_eq!(prepared.amount, 600_000_000);
        assert_eq!(
            &prepared.digest_input[AMOUNT_OFF..AMOUNT_OFF + 8],
            &600_000_000u64.to_le_bytes()
        );
        assert_eq!(
            prepared.check_ecdsa.script_code,
            encode_p2pkh_script_code(p.script_code)
        );
        assert_eq!(
            &prepared.digest_input[105..130],
            &prepared.check_ecdsa.script_code
        );
        assert_eq!(prepared.sig_der.der_len, 8);
        assert_eq!(der_sig_byte(prepared.sig_der, 0), Some(0x30));
        assert_eq!(der_sig_byte(prepared.sig_der, 7), Some(0x01));
        assert_eq!(der_sig_byte(prepared.sig_der, 8), None);

        let dummy_sighash = [0xaau8; 32];
        let verify_args = bind_ecdsa_verify_call(prepared, dummy_sighash);
        assert_eq!(verify_args.sig_der, prepared.sig_der);
        assert_eq!(verify_args.sighash, dummy_sighash);
        assert_eq!(verify_args.pubkey, &compressed_pk);

        assert_eq!(
            finalize_witness_v0_checksig(false, strict_flags, true),
            Ok(true)
        );
        assert_eq!(
            finalize_witness_v0_checksig(false, strict_flags, false),
            Err(ScriptErr::SigNullFail)
        );
        assert_eq!(
            finalize_witness_v0_checksig(false, consensus_only_flags, false),
            Ok(false)
        );
    }

    #[test]
    fn empty_sig_non_sighash_all_and_element_bounds() {
        let mut pk = [0x11u8; 33];
        pk[0] = 0x03;
        let flags = ScriptVerifyFlags {
            dersig: true,
            low_s: true,
            strictenc: true,
            witness_pubkeytype: true,
            nullfail: true,
        };
        let p = sample_preimage(1);

        let empty_call = build_witness_v0_checksig_call(&[], &pk, 1, flags, p).expect("bounded");
        assert_eq!(
            prepare_digest_and_ecdsa(empty_call),
            Ok(ChecksigDispatch::EmptySig)
        );
        assert_eq!(finalize_witness_v0_checksig(true, flags, false), Ok(false));

        for bad_ht in [0x00u8, 0x02, 0x03, 0x81, 0xe5] {
            let bad_sig = [0x30u8, 0x00, bad_ht];
            let c = build_witness_v0_checksig_call(&bad_sig, &pk, 1, flags, p).expect("bounded");
            assert_eq!(
                prepare_digest_and_ecdsa(c),
                Err(ChecksigCallError::NonSighashAll)
            );
        }

        let oversized = [0u8; MAX_SCRIPT_ELEMENT_SIZE + 1];
        assert_eq!(
            build_witness_v0_checksig_call(&oversized, &pk, 1, flags, p),
            Err(ChecksigCallError::ElementTooLarge)
        );
        assert_eq!(
            build_witness_v0_checksig_call(&[], &oversized, 1, flags, p),
            Err(ChecksigCallError::ElementTooLarge)
        );
    }
}
