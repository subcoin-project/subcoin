//! Witness program structural decode and consensus dispatch rules.
//!
//! Pin: Bitcoin Core v31.0 (`6574cb40869b96b9ffc79c19dc8f4e467d60f321`),
//! mainnet and default regtest without overrides.
//!
//! # Scope and Caller Responsibilities
//!
//! This module implements pure, zero-copy structural decoding and witness
//! dispatch without script evaluation, hashing, signature verification, or
//! policy flags:
//! - Before bare dispatch, the caller must evaluate `scriptSig` and
//!   `scriptPubKey` under base script rules and verify the resulting top stack
//!   element is truthy (so false-evaluating bare witness payloads fail before
//!   witness dispatch).
//! - Before P2SH dispatch, the caller must verify `scriptPubKey` is P2SH,
//!   enforce `scriptSig` push-only, restore the post-`scriptSig` stack, pop and
//!   evaluate `redeemScript`, and verify the resulting top stack element is
//!   truthy.
//! - The caller must supply the consensus activation [`WitnessFlags`] for the
//!   block being validated. Policy flags (`DISCOURAGE_UPGRADABLE_*`,
//!   `DISCOURAGE_OP_SUCCESS`, `SIGPUSHONLY`, outer `CLEANSTACK`, annex
//!   standardness) are applied separately by policy callers.
//! - For [`WitnessDispatch::V0ScriptHash`], the caller must verify
//!   `SHA256(witness_script) == script_hash` before running witness script
//!   execution (`WITNESS_V0`).
//! - For [`WitnessDispatch::TaprootScriptPath`], the caller must verify the
//!   BIP341 Taproot commitment (`CheckTapTweak` over `output_key`, `control`,
//!   and `script`) before dispatching `leaf`, including before accepting
//!   [`TaprootLeafKind::Unknown`]. For [`TaprootLeafKind::Tapscript`], the
//!   caller computes validation weight from the full original serialized
//!   witness stack plus 50 and scans for `OP_SUCCESSx` before stack-count and
//!   element-size bounds.
//! - After any `Ok(Some(_))` dispatch succeeds downstream, the caller resizes
//!   the outer evaluation stack to 1.

use core::fmt;

#[path = "witness_route.rs"]
mod witness_route;
pub use witness_route::{Flags as WitnessFlags, Nesting as WitnessNesting, is_p2sh};
use witness_route::{ProgramDispatch, ProgramRoute, ScriptRoute};

/// Minimum byte length of a witness program payload (`CScript::IsWitnessProgram`).
pub const MIN_WITNESS_PROGRAM_LEN: usize = 2;
/// Maximum byte length of a witness program payload (`CScript::IsWitnessProgram`).
pub const MAX_WITNESS_PROGRAM_LEN: usize = 40;
/// Minimum byte length of a witness program script (`<version> <push_len> <program>`).
pub const MIN_WITNESS_SCRIPT_LEN: usize = MIN_WITNESS_PROGRAM_LEN + 2;
/// Maximum byte length of a witness program script (`<version> <push_len> <program>`).
pub const MAX_WITNESS_SCRIPT_LEN: usize = MAX_WITNESS_PROGRAM_LEN + 2;

/// SegWit v0 P2WPKH program length in bytes.
pub const WITNESS_V0_KEYHASH_SIZE: usize = 20;
/// SegWit v0 P2WSH program length in bytes.
pub const WITNESS_V0_SCRIPTHASH_SIZE: usize = 32;
/// SegWit v1 Taproot program length in bytes.
pub const WITNESS_V1_TAPROOT_SIZE: usize = 32;

/// Pay-to-Anchor (P2A) witness v1 program payload (`OP_1 OP_PUSHBYTES_2 0x4e73`).
pub const PAY_TO_ANCHOR_PROGRAM: [u8; 2] = [0x4e, 0x73];

/// Exact byte length of a P2SH `scriptPubKey` (`OP_HASH160 <20> OP_EQUAL`).
pub const P2SH_SCRIPT_LEN: usize = 23;

/// Leading byte tag identifying a Taproot annex when at least two witness items exist.
pub const TAPROOT_ANNEX_TAG: u8 = 0x50;
/// Bitmask extracting the even Taproot leaf version from `control[0]`.
pub const TAPROOT_LEAF_MASK: u8 = 0xfe;
/// Taproot BIP342 Tapscript leaf version.
pub const TAPROOT_LEAF_TAPSCRIPT: u8 = control_plan::TAPSCRIPT_LEAF_VERSION;
/// Minimum Taproot control block size: 1 header byte + 32-byte x-only internal key.
pub const TAPROOT_CONTROL_BASE_SIZE: usize = control_plan::CONTROL_BASE_BYTES;
/// Byte size of each Taproot Merkle branch node in a control block.
pub const TAPROOT_CONTROL_NODE_SIZE: usize = control_plan::CONTROL_NODE_BYTES;
/// Maximum number of Merkle branch nodes permitted in a Taproot control block.
pub const TAPROOT_CONTROL_MAX_NODE_COUNT: usize = control_plan::CONTROL_MAX_DEPTH;
/// Maximum Taproot control block size (`33 + 32 * 128 = 4129`).
pub const TAPROOT_CONTROL_MAX_SIZE: usize =
    TAPROOT_CONTROL_BASE_SIZE + TAPROOT_CONTROL_NODE_SIZE * TAPROOT_CONTROL_MAX_NODE_COUNT;

/// SegWit witness version in `0..=16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WitnessVersion(u8);

impl WitnessVersion {
    /// SegWit version 0 (`OP_0`).
    pub const V0: Self = Self(0);
    /// SegWit version 1 (`OP_1`).
    pub const V1: Self = Self(1);

    /// Decodes a witness version opcode (`OP_0` or `OP_1..=OP_16`).
    pub fn from_opcode(opcode: u8) -> Option<Self> {
        witness_route::decode_version_opcode(opcode).map(Self)
    }

    /// Constructs a witness version from a numeric value in `0..=16`.
    pub const fn from_u8(version: u8) -> Option<Self> {
        if version <= 16 {
            Some(Self(version))
        } else {
            None
        }
    }

    /// Returns the numeric witness version in `0..=16`.
    pub const fn as_u8(self) -> u8 {
        self.0
    }

    /// Encodes this witness version back to its script opcode (`OP_0` or `OP_1..=OP_16`).
    pub fn to_opcode(self) -> u8 {
        witness_route::encode_version_opcode(self.0).expect("witness version is in 0..=16")
    }
}

impl WitnessFlags {
    /// Validates Bitcoin Core's consensus flag preconditions (`WITNESS => P2SH`).
    pub const fn validate(self) -> Result<(), WitnessError> {
        if self.witness && !self.p2sh {
            return Err(WitnessError::WitnessRequiresP2sh);
        }
        Ok(())
    }
}

/// Verified script location passed to [`dispatch_script_witness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WitnessTarget<'a> {
    /// Native output script (must not be P2SH when `flags.p2sh` is enabled).
    Bare { script_pub_key: &'a [u8] },
    /// Verified P2SH `redeemScript` popped after push-only `scriptSig` and
    /// truthy base evaluation.
    P2sh { redeem_script: &'a [u8] },
}

/// Decoded zero-copy witness program (`version` in `0..=16`, `program` length in `2..=40`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WitnessProgram<'a> {
    version: WitnessVersion,
    program: &'a [u8],
}

impl<'a> WitnessProgram<'a> {
    /// Decodes a witness program using Bitcoin Core's exact `IsWitnessProgram` rules:
    /// total length `4..=42`, leading `OP_0` or `OP_1..=OP_16`, and direct push
    /// byte `script[1]` equal to `script.len() - 2` with no trailing bytes.
    pub fn decode(script: &'a [u8]) -> Option<Self> {
        let version = WitnessVersion(witness_route::decode_witness_script(script)?);
        Some(Self {
            version,
            program: script.get(2..)?,
        })
    }

    /// Returns the decoded witness version (`0..=16`).
    pub const fn version(&self) -> WitnessVersion {
        self.version
    }

    /// Returns the borrowed witness program payload (`2..=40` bytes).
    pub const fn program(&self) -> &'a [u8] {
        self.program
    }

    /// Returns true iff this program matches `CScript::IsPayToAnchor(version, program)`
    /// (`version == 1` and payload `[0x4e, 0x73]`).
    ///
    /// Note: only *bare* P2A receives the unconditional P2A bypass; P2SH-wrapped
    /// P2A classifies as [`WitnessProgramKind::Unknown`].
    pub fn is_pay_to_anchor(&self) -> bool {
        witness_route::classify_program(self.version.as_u8(), self.program, WitnessNesting::Bare)
            == witness_route::ProgramKind::V1PayToAnchor
    }
}

#[path = "control_plan.rs"]
mod control_plan;
pub use control_plan::LeafRoute as TaprootLeafKind;

/// Zero-copy structurally validated Taproot script-path control block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaprootControlBlock<'a> {
    leaf_kind: TaprootLeafKind,
    output_key_parity: u8,
    internal_key: &'a [u8; TAPROOT_CONTROL_NODE_SIZE],
    merkle_path: &'a [[u8; TAPROOT_CONTROL_NODE_SIZE]],
}

impl<'a> TaprootControlBlock<'a> {
    /// Validates and borrows a Taproot control block (`33..=4129` bytes,
    /// `(len - 33) % 32 == 0`, at most 128 Merkle nodes).
    pub fn parse(bytes: &'a [u8]) -> Result<Self, WitnessError> {
        let plan = control_plan::plan_control_block(bytes)
            .map_err(|_| WitnessError::TaprootWrongControlSize)?;
        let rest = bytes
            .get(1..)
            .ok_or(WitnessError::TaprootWrongControlSize)?;
        let Some((internal_key, path_bytes)) =
            rest.split_first_chunk::<TAPROOT_CONTROL_NODE_SIZE>()
        else {
            return Err(WitnessError::TaprootWrongControlSize);
        };
        let (merkle_path, trailing) = path_bytes.as_chunks::<TAPROOT_CONTROL_NODE_SIZE>();
        if !trailing.is_empty() || merkle_path.len() != plan.path_depth {
            return Err(WitnessError::TaprootWrongControlSize);
        }
        Ok(Self {
            leaf_kind: plan.leaf_route,
            output_key_parity: plan.key_parity,
            internal_key,
            merkle_path,
        })
    }

    /// Returns the masked even leaf version (`control[0] & 0xfe`).
    pub const fn leaf_version(&self) -> u8 {
        match self.leaf_kind {
            TaprootLeafKind::Tapscript => TAPROOT_LEAF_TAPSCRIPT,
            TaprootLeafKind::Unknown(v) => v,
        }
    }

    /// Returns the tweaked output key y-parity bit (`0` or `1`, `control[0] & 1`).
    pub const fn output_key_parity(&self) -> u8 {
        self.output_key_parity
    }

    /// Returns the 32-byte x-only internal public key (`control[1..33]`).
    pub const fn internal_key(&self) -> &'a [u8; TAPROOT_CONTROL_NODE_SIZE] {
        self.internal_key
    }

    /// Returns the `0..=128` 32-byte Merkle branch sibling hashes (`control[33..]`).
    pub const fn merkle_path(&self) -> &'a [[u8; TAPROOT_CONTROL_NODE_SIZE]] {
        self.merkle_path
    }

    /// Classifies the leaf version as Tapscript (`0xc0`) or unknown.
    pub const fn leaf_kind(&self) -> TaprootLeafKind {
        self.leaf_kind
    }
}

/// Zero-copy witness dispatch outcome for a decoded witness program.
#[derive(Debug, PartialEq, Eq)]
pub enum WitnessDispatch<'a, W> {
    /// SegWit v0 P2WPKH: caller executes `OP_DUP OP_HASH160 <key_hash> OP_EQUALVERIFY OP_CHECKSIG`
    /// with `[signature, pubkey]` under `SigVersion::WITNESS_V0`.
    V0KeyHash {
        key_hash: &'a [u8; WITNESS_V0_KEYHASH_SIZE],
        signature: &'a [u8],
        pubkey: &'a [u8],
    },
    /// SegWit v0 P2WSH: caller verifies `SHA256(witness_script) == script_hash`,
    /// then executes `witness_script` with `stack` under `SigVersion::WITNESS_V0`.
    V0ScriptHash {
        script_hash: &'a [u8; WITNESS_V0_SCRIPTHASH_SIZE],
        witness_script: &'a [u8],
        stack: &'a [W],
    },
    /// SegWit v1 Taproot key path: caller runs BIP340/BIP341 key-path Schnorr
    /// verification against `output_key` (no signature length check occurs here).
    TaprootKeyPath {
        output_key: &'a [u8; WITNESS_V1_TAPROOT_SIZE],
        signature: &'a [u8],
        annex: Option<&'a [u8]>,
    },
    /// SegWit v1 Taproot script path: caller MUST verify the Taproot commitment
    /// over `(output_key, control, script)` BEFORE acting on `leaf` (including
    /// before accepting [`TaprootLeafKind::Unknown`]).
    TaprootScriptPath {
        output_key: &'a [u8; WITNESS_V1_TAPROOT_SIZE],
        control: TaprootControlBlock<'a>,
        script: &'a [u8],
        stack: &'a [W],
        annex: Option<&'a [u8]>,
        leaf: TaprootLeafKind,
    },
    /// Bare SegWit v1 32-byte program while `SCRIPT_VERIFY_TAPROOT` is unset.
    /// Succeeds immediately without inspecting witness items and bypasses
    /// `DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM`.
    TaprootUnactivated {
        output_key: &'a [u8; WITNESS_V1_TAPROOT_SIZE],
    },
    /// Bare Pay-to-Anchor (`0x51 0x02 0x4e 0x73`). Succeeds unconditionally
    /// without inspecting witness items and bypasses
    /// `DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM`.
    PayToAnchor,
    /// Upgradable / unknown witness program. Succeeds under consensus rules
    /// without inspecting witness items; policy callers may reject under
    /// `DISCOURAGE_UPGRADABLE_WITNESS_PROGRAM`.
    UnknownVersion {
        program: WitnessProgram<'a>,
        nesting: WitnessNesting,
    },
}

impl<W> Copy for WitnessDispatch<'_, W> {}

impl<W> Clone for WitnessDispatch<'_, W> {
    fn clone(&self) -> Self {
        *self
    }
}

/// Errors produced by witness flag validation, wrapping checks, and dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WitnessError {
    /// `SCRIPT_VERIFY_WITNESS` was set without `SCRIPT_VERIFY_P2SH`.
    WitnessRequiresP2sh,
    /// `dispatch_witness_program` was called while `SCRIPT_VERIFY_WITNESS` is unset.
    WitnessDisabled,
    /// `WitnessTarget::P2sh` was supplied while `SCRIPT_VERIFY_P2SH` is unset.
    P2shDisabled,
    /// `WitnessTarget::Bare` received a P2SH `scriptPubKey` while `SCRIPT_VERIFY_P2SH` is set.
    UnresolvedP2sh,
    /// Bare witness spend had a non-empty `scriptSig` (`SCRIPT_ERR_WITNESS_MALLEATED`).
    WitnessMalleated,
    /// P2SH-wrapped witness spend `scriptSig` was not a minimal single push of
    /// `redeemScript` (`SCRIPT_ERR_WITNESS_MALLEATED_P2SH`).
    WitnessMalleatedP2sh,
    /// Non-witness spend supplied a non-empty witness stack (`SCRIPT_ERR_WITNESS_UNEXPECTED`).
    WitnessUnexpected,
    /// Witness stack was empty for P2WSH or active Taproot (`SCRIPT_ERR_WITNESS_PROGRAM_WITNESS_EMPTY`).
    EmptyWitness,
    /// SegWit v0 witness program had length neither 20 nor 32 (`SCRIPT_ERR_WITNESS_PROGRAM_WRONG_LENGTH`).
    ProgramWrongLength,
    /// SegWit v0 P2WPKH witness stack did not contain exactly 2 items (`SCRIPT_ERR_WITNESS_PROGRAM_MISMATCH`).
    ProgramMismatch,
    /// Taproot script-path control block failed length or 32-byte stride bounds
    /// (`SCRIPT_ERR_TAPROOT_WRONG_CONTROL_SIZE`).
    TaprootWrongControlSize,
}

impl fmt::Display for WitnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::WitnessRequiresP2sh => "witness verification requires P2SH",
            Self::WitnessDisabled => "witness verification is disabled",
            Self::P2shDisabled => "P2SH target provided while P2SH is disabled",
            Self::UnresolvedP2sh => "P2SH scriptPubKey passed to bare witness dispatch",
            Self::WitnessMalleated => "bare witness program requires empty scriptSig",
            Self::WitnessMalleatedP2sh => {
                "P2SH witness program requires minimal single-push scriptSig"
            }
            Self::WitnessUnexpected => "unexpected witness data for non-witness script",
            Self::EmptyWitness => "witness program was passed an empty witness",
            Self::ProgramWrongLength => "SegWit v0 witness program has wrong length",
            Self::ProgramMismatch => "SegWit v0 witness program stack mismatch",
            Self::TaprootWrongControlSize => "Taproot control block has invalid size",
        };
        f.write_str(msg)
    }
}

impl core::error::Error for WitnessError {}

/// A nested witness scriptSig must be exactly one minimal push of the redeem script.
pub fn is_minimal_p2sh_witness_script_sig(script_sig: &[u8], redeem_script: &[u8]) -> bool {
    if !(MIN_WITNESS_SCRIPT_LEN..=MAX_WITNESS_SCRIPT_LEN).contains(&redeem_script.len()) {
        return false;
    }
    let Some((&push_len, pushed)) = script_sig.split_first() else {
        return false;
    };
    usize::from(push_len) == redeem_script.len() && pushed == redeem_script
}

/// Extracts an optional Taproot annex from a witness stack without copying.
///
/// An annex is peeled iff `witness.len() >= 2` and the last item is non-empty
/// with leading byte `0x50` (`TAPROOT_ANNEX_TAG`). The returned annex slice
/// includes that leading `0x50` byte.
pub fn extract_taproot_annex<W: AsRef<[u8]>>(witness: &[W]) -> (&[W], Option<&[u8]>) {
    if let Some((last, rest)) = witness.split_last()
        && !rest.is_empty()
    {
        let last_bytes = last.as_ref();
        if last_bytes.first() == Some(&TAPROOT_ANNEX_TAG) {
            return (rest, Some(last_bytes));
        }
    }
    (witness, None)
}

/// Dispatches a decoded [`WitnessProgram`] directly (`VerifyWitnessProgram` rules).
///
/// Requires `flags.witness` and `flags.p2sh` to be enabled. Borrows all stack
/// subslices and items directly from `witness` with zero copying.
pub fn dispatch_witness_program<'a, W: AsRef<[u8]>>(
    program: WitnessProgram<'a>,
    nesting: WitnessNesting,
    witness: &'a [W],
    flags: WitnessFlags,
) -> Result<WitnessDispatch<'a, W>, WitnessError> {
    match witness_route::route_program(program.version.as_u8(), program.program, nesting, flags) {
        ProgramDispatch::WitnessRequiresP2sh => Err(WitnessError::WitnessRequiresP2sh),
        ProgramDispatch::WitnessDisabled => Err(WitnessError::WitnessDisabled),
        ProgramDispatch::Route(route) => dispatch(route, program, nesting, witness),
    }
}

fn dispatch<'a, W: AsRef<[u8]>>(
    route: ProgramRoute,
    program: WitnessProgram<'a>,
    nesting: WitnessNesting,
    witness: &'a [W],
) -> Result<WitnessDispatch<'a, W>, WitnessError> {
    match route {
        ProgramRoute::V0KeyHash => {
            let key_hash = program
                .program
                .try_into()
                .map_err(|_| WitnessError::ProgramWrongLength)?;
            let [signature, pubkey] = witness else {
                return Err(WitnessError::ProgramMismatch);
            };
            Ok(WitnessDispatch::V0KeyHash {
                key_hash,
                signature: signature.as_ref(),
                pubkey: pubkey.as_ref(),
            })
        }
        ProgramRoute::V0ScriptHash => {
            let script_hash = program
                .program
                .try_into()
                .map_err(|_| WitnessError::ProgramWrongLength)?;
            let Some((witness_script, stack)) = witness.split_last() else {
                return Err(WitnessError::EmptyWitness);
            };
            Ok(WitnessDispatch::V0ScriptHash {
                script_hash,
                witness_script: witness_script.as_ref(),
                stack,
            })
        }
        ProgramRoute::V0WrongLength => Err(WitnessError::ProgramWrongLength),
        ProgramRoute::TaprootActive | ProgramRoute::TaprootUnactivated => {
            let output_key = program
                .program
                .try_into()
                .map_err(|_| WitnessError::ProgramWrongLength)?;
            if route == ProgramRoute::TaprootUnactivated {
                return Ok(WitnessDispatch::TaprootUnactivated { output_key });
            }
            if witness.is_empty() {
                return Err(WitnessError::EmptyWitness);
            }
            let (remaining, annex) = extract_taproot_annex(witness);
            match remaining {
                [] => Err(WitnessError::EmptyWitness),
                [signature] => Ok(WitnessDispatch::TaprootKeyPath {
                    output_key,
                    signature: signature.as_ref(),
                    annex,
                }),
                [stack @ .., script, control] => {
                    let control = TaprootControlBlock::parse(control.as_ref())?;
                    let leaf = control.leaf_kind();
                    Ok(WitnessDispatch::TaprootScriptPath {
                        output_key,
                        control,
                        script: script.as_ref(),
                        stack,
                        annex,
                        leaf,
                    })
                }
            }
        }
        ProgramRoute::PayToAnchor => Ok(WitnessDispatch::PayToAnchor),
        ProgramRoute::UnknownVersion => Ok(WitnessDispatch::UnknownVersion { program, nesting }),
    }
}

/// Performs witness program detection, `scriptSig` wrapping checks, unexpected
/// witness checks, and witness program dispatch for a bare or verified-P2SH spend.
///
/// Returns `Ok(None)` when no witness program applies (either `flags.witness` is
/// unset, or the target script is not a witness program and `witness` is empty).
pub fn dispatch_script_witness<'a, W: AsRef<[u8]>>(
    script_sig: &[u8],
    target: WitnessTarget<'a>,
    witness: &'a [W],
    flags: WitnessFlags,
) -> Result<Option<WitnessDispatch<'a, W>>, WitnessError> {
    let (script, nesting) = match target {
        WitnessTarget::Bare { script_pub_key } => (script_pub_key, WitnessNesting::Bare),
        WitnessTarget::P2sh { redeem_script } => (redeem_script, WitnessNesting::P2sh),
    };
    match witness_route::route_script(script, nesting, flags) {
        ScriptRoute::WitnessRequiresP2sh => Err(WitnessError::WitnessRequiresP2sh),
        ScriptRoute::P2shDisabled => Err(WitnessError::P2shDisabled),
        ScriptRoute::UnresolvedP2sh => Err(WitnessError::UnresolvedP2sh),
        ScriptRoute::WitnessDisabled => Ok(None),
        ScriptRoute::NonWitness if !witness.is_empty() => Err(WitnessError::WitnessUnexpected),
        ScriptRoute::NonWitness => Ok(None),
        ScriptRoute::Witness { version, route } => {
            match nesting {
                WitnessNesting::Bare if !script_sig.is_empty() => {
                    return Err(WitnessError::WitnessMalleated);
                }
                WitnessNesting::P2sh if !is_minimal_p2sh_witness_script_sig(script_sig, script) => {
                    return Err(WitnessError::WitnessMalleatedP2sh);
                }
                _ => {}
            }
            let program = WitnessProgram {
                version: WitnessVersion(version),
                program: script.get(2..).ok_or(WitnessError::ProgramWrongLength)?,
            };
            dispatch(route, program, nesting, witness).map(Some)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OP_0: u8 = 0;
    const OP_1: u8 = 0x51;
    const OP_EQUAL: u8 = 0x87;
    const OP_HASH160: u8 = 0xa9;
    const EMPTY_WITNESS: &[&[u8]] = &[];
    const ALL_FLAGS: WitnessFlags = WitnessFlags {
        p2sh: true,
        witness: true,
        taproot: true,
    };
    const WITNESS_NO_TAPROOT: WitnessFlags = WitnessFlags {
        p2sh: true,
        witness: true,
        taproot: false,
    };

    fn minimal_p2sh_sig(redeem: &[u8]) -> ([u8; MAX_WITNESS_SCRIPT_LEN + 1], usize) {
        let mut buf = [0u8; MAX_WITNESS_SCRIPT_LEN + 1];
        buf[0] = redeem.len() as u8;
        buf[1..1 + redeem.len()].copy_from_slice(redeem);
        (buf, 1 + redeem.len())
    }

    fn make_witness_script(
        version_op: u8,
        payload: &[u8],
    ) -> ([u8; MAX_WITNESS_SCRIPT_LEN], usize) {
        let mut buf = [0u8; MAX_WITNESS_SCRIPT_LEN];
        buf[0] = version_op;
        buf[1] = payload.len() as u8;
        buf[2..2 + payload.len()].copy_from_slice(payload);
        (buf, 2 + payload.len())
    }

    #[test]
    fn decode_length_and_version_boundaries() {
        // Below minimum length (0..=3 bytes)
        assert_eq!(WitnessProgram::decode(&[]), None);
        assert_eq!(WitnessProgram::decode(&[0x00]), None);
        assert_eq!(WitnessProgram::decode(&[0x00, 0x00]), None);
        assert_eq!(WitnessProgram::decode(&[0x00, 0x01, 0xaa]), None);

        // Exact minimum length (4 bytes, 2-byte program)
        let min_p = WitnessProgram::decode(&[0x00, 0x02, 0xaa, 0xbb]).unwrap();
        assert_eq!(min_p.version(), WitnessVersion::V0);
        assert_eq!(min_p.program(), &[0xaa, 0xbb]);

        // Exact maximum length (42 bytes, 40-byte program)
        let mut max_script = [0x42u8; 42];
        max_script[0] = 0x60; // OP_16
        max_script[1] = 40;
        let max_p = WitnessProgram::decode(&max_script).unwrap();
        assert_eq!(max_p.version().as_u8(), 16);
        assert_eq!(max_p.program().len(), 40);

        // Above maximum length (43 bytes, 41-byte program)
        let mut too_long = [0x42u8; 43];
        too_long[0] = 0x00;
        too_long[1] = 41;
        assert_eq!(WitnessProgram::decode(&too_long), None);

        // All valid version opcodes round-trip
        for v in 0u8..=16 {
            let ver = WitnessVersion::from_u8(v).unwrap();
            let op = ver.to_opcode();
            assert_eq!(WitnessVersion::from_opcode(op), Some(ver));
            let script = [op, 0x02, 0x11, 0x22];
            let decoded = WitnessProgram::decode(&script).unwrap();
            assert_eq!(decoded.version(), ver);
        }
        assert_eq!(WitnessVersion::from_u8(17), None);

        // Invalid version opcodes around boundaries
        for bad_op in [0x01u8, 0x4e, 0x4f, 0x50, 0x61, 0xa9, 0xff] {
            assert_eq!(WitnessVersion::from_opcode(bad_op), None);
            assert_eq!(WitnessProgram::decode(&[bad_op, 0x02, 0x11, 0x22]), None);
        }
    }

    #[test]
    fn decode_rejects_non_direct_push_and_length_mismatch() {
        // OP_PUSHDATA1 (0x4c), OP_PUSHDATA2 (0x4d), OP_PUSHDATA4 (0x4e)
        assert_eq!(
            WitnessProgram::decode(&[0x00, 0x4c, 0x02, 0xaa, 0xbb]),
            None
        );
        let mut pushdata1_20 = [0u8; 23];
        pushdata1_20[0] = 0x00;
        pushdata1_20[1] = 0x4c;
        pushdata1_20[2] = 0x14;
        assert_eq!(WitnessProgram::decode(&pushdata1_20), None);
        assert_eq!(
            WitnessProgram::decode(&[0x00, 0x4d, 0x02, 0x00, 0xaa, 0xbb]),
            None
        );
        assert_eq!(
            WitnessProgram::decode(&[0x00, 0x4e, 0x02, 0x00, 0x00, 0x00, 0xaa, 0xbb]),
            None
        );

        // Trailing byte after push
        assert_eq!(
            WitnessProgram::decode(&[0x00, 0x02, 0xaa, 0xbb, 0x61]),
            None
        );
        // Declared push longer than remaining bytes
        assert_eq!(WitnessProgram::decode(&[0x00, 0x03, 0xaa, 0xbb]), None);
        // 0xff push byte must not overflow u8 addition
        assert_eq!(WitnessProgram::decode(&[0x00, 0xff, 0xaa, 0xbb]), None);
    }

    #[test]
    fn p2sh_and_p2a_pattern_recognition() {
        let mut p2sh = [0u8; 23];
        p2sh[0] = OP_HASH160;
        p2sh[1] = 0x14;
        p2sh[22] = OP_EQUAL;
        assert!(is_p2sh(&p2sh));
        assert_eq!(WitnessProgram::decode(&p2sh), None);

        assert!(!is_p2sh(&p2sh[..22]));
        let mut p2sh_24 = [0u8; 24];
        p2sh_24[..23].copy_from_slice(&p2sh);
        assert!(!is_p2sh(&p2sh_24));

        let mut bad_end = p2sh;
        bad_end[22] = 0x88;
        assert!(!is_p2sh(&bad_end));

        let p2a = WitnessProgram::decode(&[0x51, 0x02, 0x4e, 0x73]).unwrap();
        assert!(p2a.is_pay_to_anchor());
        assert!(
            !WitnessProgram::decode(&[0x00, 0x02, 0x4e, 0x73])
                .unwrap()
                .is_pay_to_anchor()
        );
        assert!(
            !WitnessProgram::decode(&[0x52, 0x02, 0x4e, 0x73])
                .unwrap()
                .is_pay_to_anchor()
        );
        assert!(
            !WitnessProgram::decode(&[0x51, 0x02, 0x4e, 0x74])
                .unwrap()
                .is_pay_to_anchor()
        );
        assert!(
            !WitnessProgram::decode(&[0x51, 0x03, 0x4e, 0x73, 0x00])
                .unwrap()
                .is_pay_to_anchor()
        );
    }

    #[test]
    fn flags_wrapping_and_unexpected_witness_rules() {
        let (p2wpkh, p2wpkh_len) = make_witness_script(OP_0, &[0x11; 20]);
        let p2wpkh = &p2wpkh[..p2wpkh_len];
        let witness_2: &[&[u8]] = &[b"sig", b"pk"];

        // WITNESS requires P2SH
        let invalid_flags = WitnessFlags {
            p2sh: false,
            witness: true,
            taproot: false,
        };
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::Bare {
                    script_pub_key: p2wpkh
                },
                witness_2,
                invalid_flags
            ),
            Err(WitnessError::WitnessRequiresP2sh)
        );

        // P2sh target while P2SH disabled
        let no_flags = WitnessFlags {
            p2sh: false,
            witness: false,
            taproot: false,
        };
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::P2sh {
                    redeem_script: p2wpkh
                },
                witness_2,
                no_flags
            ),
            Err(WitnessError::P2shDisabled)
        );

        // P2SH scriptPubKey passed as Bare while P2SH enabled
        let mut p2sh_spk = [0u8; 23];
        p2sh_spk[0] = OP_HASH160;
        p2sh_spk[1] = 0x14;
        p2sh_spk[22] = OP_EQUAL;
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::Bare {
                    script_pub_key: &p2sh_spk
                },
                EMPTY_WITNESS,
                ALL_FLAGS
            ),
            Err(WitnessError::UnresolvedP2sh)
        );
        // Allowed as bare when P2SH flag is disabled
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::Bare {
                    script_pub_key: &p2sh_spk
                },
                witness_2,
                no_flags
            ),
            Ok(None)
        );

        // Witness disabled ignores malleated scriptSig and non-empty witness
        let p2sh_only = WitnessFlags {
            p2sh: true,
            witness: false,
            taproot: true,
        };
        assert_eq!(
            dispatch_script_witness(
                &[0x00],
                WitnessTarget::Bare {
                    script_pub_key: p2wpkh
                },
                witness_2,
                p2sh_only
            ),
            Ok(None)
        );
        assert_eq!(
            dispatch_script_witness(
                &[0x00],
                WitnessTarget::P2sh {
                    redeem_script: p2wpkh
                },
                witness_2,
                p2sh_only
            ),
            Ok(None)
        );
        assert_eq!(
            dispatch_witness_program(
                WitnessProgram::decode(p2wpkh).unwrap(),
                WitnessNesting::Bare,
                witness_2,
                p2sh_only
            ),
            Err(WitnessError::WitnessDisabled)
        );

        // Bare malleation
        assert_eq!(
            dispatch_script_witness(
                &[0x00],
                WitnessTarget::Bare {
                    script_pub_key: p2wpkh
                },
                witness_2,
                ALL_FLAGS
            ),
            Err(WitnessError::WitnessMalleated)
        );

        // P2SH minimal wrapping: valid vs non-minimal / extra-push / empty
        let (sig_buf, sig_len) = minimal_p2sh_sig(p2wpkh);
        assert!(matches!(
            dispatch_script_witness(
                &sig_buf[..sig_len],
                WitnessTarget::P2sh {
                    redeem_script: p2wpkh
                },
                witness_2,
                ALL_FLAGS
            ),
            Ok(Some(WitnessDispatch::V0KeyHash { .. }))
        ));

        // OP_PUSHDATA1 non-minimal push rejected
        let mut non_minimal = [0u8; 24];
        non_minimal[0] = 0x4c;
        non_minimal[1] = p2wpkh.len() as u8;
        non_minimal[2..].copy_from_slice(p2wpkh);
        assert_eq!(
            dispatch_script_witness(
                &non_minimal,
                WitnessTarget::P2sh {
                    redeem_script: p2wpkh
                },
                witness_2,
                ALL_FLAGS
            ),
            Err(WitnessError::WitnessMalleatedP2sh)
        );
        // Empty scriptSig or extra leading push rejected
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::P2sh {
                    redeem_script: p2wpkh
                },
                witness_2,
                ALL_FLAGS
            ),
            Err(WitnessError::WitnessMalleatedP2sh)
        );
        let mut extra_push = [0u8; 24];
        extra_push[0] = 0x00;
        extra_push[1..].copy_from_slice(&sig_buf[..sig_len]);
        assert_eq!(
            dispatch_script_witness(
                &extra_push,
                WitnessTarget::P2sh {
                    redeem_script: p2wpkh
                },
                witness_2,
                ALL_FLAGS
            ),
            Err(WitnessError::WitnessMalleatedP2sh)
        );

        // Non-witness scripts (bare and P2SH): empty witness OK, non-empty unexpected
        let legacy_script = &[0x51u8];
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::Bare {
                    script_pub_key: legacy_script
                },
                EMPTY_WITNESS,
                ALL_FLAGS
            ),
            Ok(None)
        );
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::Bare {
                    script_pub_key: legacy_script
                },
                witness_2,
                ALL_FLAGS
            ),
            Err(WitnessError::WitnessUnexpected)
        );
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::P2sh {
                    redeem_script: legacy_script
                },
                EMPTY_WITNESS,
                ALL_FLAGS
            ),
            Ok(None)
        );
        assert_eq!(
            dispatch_script_witness(
                &[],
                WitnessTarget::P2sh {
                    redeem_script: legacy_script
                },
                witness_2,
                ALL_FLAGS
            ),
            Err(WitnessError::WitnessUnexpected)
        );
    }

    #[test]
    fn witness_v0_dispatch_bare_and_p2sh() {
        let (p2wpkh_buf, p2wpkh_len) = make_witness_script(OP_0, &[0x22; 20]);
        let p2wpkh = WitnessProgram::decode(&p2wpkh_buf[..p2wpkh_len]).unwrap();

        for nesting in [WitnessNesting::Bare, WitnessNesting::P2sh] {
            // P2WPKH: 0, 1, or 3 items all yield ProgramMismatch (not EmptyWitness)
            assert_eq!(
                dispatch_witness_program(p2wpkh, nesting, EMPTY_WITNESS, ALL_FLAGS),
                Err(WitnessError::ProgramMismatch)
            );
            assert_eq!(
                dispatch_witness_program(p2wpkh, nesting, &[&b"only"[..]], ALL_FLAGS),
                Err(WitnessError::ProgramMismatch)
            );
            assert_eq!(
                dispatch_witness_program(
                    p2wpkh,
                    nesting,
                    &[&b"a"[..], &b"b"[..], &b"c"[..]],
                    ALL_FLAGS
                ),
                Err(WitnessError::ProgramMismatch)
            );
            assert_eq!(
                dispatch_witness_program(p2wpkh, nesting, &[&b"sig"[..], &b"pk"[..]], ALL_FLAGS),
                Ok(WitnessDispatch::V0KeyHash {
                    key_hash: &[0x22; 20],
                    signature: b"sig",
                    pubkey: b"pk",
                })
            );
        }

        // P2WSH (32 bytes)
        let (p2wsh_buf, p2wsh_len) = make_witness_script(OP_0, &[0x33; 32]);
        let p2wsh = WitnessProgram::decode(&p2wsh_buf[..p2wsh_len]).unwrap();
        for nesting in [WitnessNesting::Bare, WitnessNesting::P2sh] {
            assert_eq!(
                dispatch_witness_program(p2wsh, nesting, EMPTY_WITNESS, ALL_FLAGS),
                Err(WitnessError::EmptyWitness)
            );
            let single: &[&[u8]] = &[b"\x51"];
            assert_eq!(
                dispatch_witness_program(p2wsh, nesting, single, ALL_FLAGS),
                Ok(WitnessDispatch::V0ScriptHash {
                    script_hash: &[0x33; 32],
                    witness_script: b"\x51",
                    stack: &[],
                })
            );
            let multi: &[&[u8]] = &[b"arg0", b"arg1", b"script"];
            assert_eq!(
                dispatch_witness_program(p2wsh, nesting, multi, ALL_FLAGS),
                Ok(WitnessDispatch::V0ScriptHash {
                    script_hash: &[0x33; 32],
                    witness_script: b"script",
                    stack: &multi[..2],
                })
            );
        }

        // Wrong v0 lengths fail before inspecting witness
        for bad_len in [2usize, 19, 21, 31, 33, 40] {
            let payload = [0x44u8; 40];
            let (buf, len) = make_witness_script(OP_0, &payload[..bad_len]);
            let prog = WitnessProgram::decode(&buf[..len]).unwrap();
            for nesting in [WitnessNesting::Bare, WitnessNesting::P2sh] {
                assert_eq!(
                    dispatch_witness_program(prog, nesting, EMPTY_WITNESS, ALL_FLAGS),
                    Err(WitnessError::ProgramWrongLength)
                );
                assert_eq!(
                    dispatch_witness_program(prog, nesting, &[&b"a"[..], &b"b"[..]], ALL_FLAGS),
                    Err(WitnessError::ProgramWrongLength)
                );
            }
        }
    }

    #[test]
    fn taproot_v1_activation_p2sh_and_annex_boundaries() {
        let (p2tr_buf, p2tr_len) = make_witness_script(OP_1, &[0x55; 32]);
        let p2tr = WitnessProgram::decode(&p2tr_buf[..p2tr_len]).unwrap();

        // Taproot disabled: bare 32-byte v1 succeeds immediately regardless of witness
        assert_eq!(
            dispatch_witness_program(
                p2tr,
                WitnessNesting::Bare,
                EMPTY_WITNESS,
                WITNESS_NO_TAPROOT
            ),
            Ok(WitnessDispatch::TaprootUnactivated {
                output_key: &[0x55; 32],
            })
        );
        assert_eq!(
            dispatch_witness_program(
                p2tr,
                WitnessNesting::Bare,
                &[&b"script"[..], &b"badctrl"[..]],
                WITNESS_NO_TAPROOT
            ),
            Ok(WitnessDispatch::TaprootUnactivated {
                output_key: &[0x55; 32],
            })
        );

        // P2SH-wrapped 32-byte v1 is ALWAYS UnknownVersion, never Taproot
        for flags in [ALL_FLAGS, WITNESS_NO_TAPROOT] {
            assert_eq!(
                dispatch_witness_program(p2tr, WitnessNesting::P2sh, EMPTY_WITNESS, flags),
                Ok(WitnessDispatch::UnknownVersion {
                    program: p2tr,
                    nesting: WitnessNesting::P2sh,
                })
            );
        }

        // Active bare Taproot: empty witness fails
        assert_eq!(
            dispatch_witness_program(p2tr, WitnessNesting::Bare, EMPTY_WITNESS, ALL_FLAGS),
            Err(WitnessError::EmptyWitness)
        );

        // Single 0x50-prefixed item is NOT an annex -> key path
        let single_0x50: &[&[u8]] = &[&[0x50, 0xaa, 0xbb]];
        assert_eq!(extract_taproot_annex(single_0x50), (single_0x50, None));
        assert_eq!(
            dispatch_witness_program(p2tr, WitnessNesting::Bare, single_0x50, ALL_FLAGS),
            Ok(WitnessDispatch::TaprootKeyPath {
                output_key: &[0x55; 32],
                signature: &[0x50, 0xaa, 0xbb],
                annex: None,
            })
        );

        // Single empty item -> key path (no signature length check at dispatch)
        let single_empty: &[&[u8]] = &[&[]];
        assert_eq!(
            dispatch_witness_program(p2tr, WitnessNesting::Bare, single_empty, ALL_FLAGS),
            Ok(WitnessDispatch::TaprootKeyPath {
                output_key: &[0x55; 32],
                signature: &[],
                annex: None,
            })
        );

        // Two items where last starts with 0x50 -> annex stripped, leaving key path
        let key_with_annex: &[&[u8]] = &[b"sig64", &[0x50]];
        assert_eq!(
            dispatch_witness_program(p2tr, WitnessNesting::Bare, key_with_annex, ALL_FLAGS),
            Ok(WitnessDispatch::TaprootKeyPath {
                output_key: &[0x55; 32],
                signature: b"sig64",
                annex: Some(&[0x50]),
            })
        );

        // Two items where last is empty -> NOT annex -> script path -> bad control size
        let two_last_empty: &[&[u8]] = &[b"script", &[]];
        assert_eq!(
            extract_taproot_annex(two_last_empty),
            (two_last_empty, None)
        );
        assert_eq!(
            dispatch_witness_program(p2tr, WitnessNesting::Bare, two_last_empty, ALL_FLAGS),
            Err(WitnessError::TaprootWrongControlSize)
        );

        // Double 0x50: only the final item is stripped as annex; the prior 0x50 item is control
        let mut ctrl_0x50 = [0x77u8; 33];
        ctrl_0x50[0] = 0x50;
        let double_0x50: &[&[u8]] = &[b"script", &ctrl_0x50, &[0x50, 0x01]];
        match dispatch_witness_program(p2tr, WitnessNesting::Bare, double_0x50, ALL_FLAGS) {
            Ok(WitnessDispatch::TaprootScriptPath {
                control,
                script,
                stack,
                annex,
                leaf,
                ..
            }) => {
                assert_eq!(script, b"script");
                assert!(stack.is_empty());
                assert_eq!(annex, Some(&[0x50, 0x01][..]));
                assert_eq!(control.leaf_version(), 0x50);
                assert_eq!(control.output_key_parity(), 0);
                assert_eq!(leaf, TaprootLeafKind::Unknown(0x50));
            }
            other => panic!("unexpected dispatch: {other:?}"),
        }
    }

    #[test]
    fn taproot_control_block_bounds_and_leaf_classification() {
        let (p2tr_buf, p2tr_len) = make_witness_script(OP_1, &[0x66; 32]);
        let p2tr = WitnessProgram::decode(&p2tr_buf[..p2tr_len]).unwrap();

        // Invalid control lengths
        assert_eq!(
            TaprootControlBlock::parse(&[]),
            Err(WitnessError::TaprootWrongControlSize)
        );
        assert_eq!(
            TaprootControlBlock::parse(&[0xc0; 32]),
            Err(WitnessError::TaprootWrongControlSize)
        );
        assert_eq!(
            TaprootControlBlock::parse(&[0xc0; 34]),
            Err(WitnessError::TaprootWrongControlSize)
        );
        assert_eq!(
            TaprootControlBlock::parse(&[0xc0; 64]),
            Err(WitnessError::TaprootWrongControlSize)
        );
        assert_eq!(
            TaprootControlBlock::parse(&[0xc0; 4128]),
            Err(WitnessError::TaprootWrongControlSize)
        );
        assert_eq!(
            TaprootControlBlock::parse(&[0xc0; 4130]),
            Err(WitnessError::TaprootWrongControlSize)
        );
        assert_eq!(
            TaprootControlBlock::parse(&[0xc0; 4161]),
            Err(WitnessError::TaprootWrongControlSize)
        );

        // Valid control lengths: 0, 1, and 128 Merkle nodes
        let mut ctrl_min = [0x11u8; 33];
        ctrl_min[0] = 0xc1; // Tapscript, odd parity
        let parsed_min = TaprootControlBlock::parse(&ctrl_min).unwrap();
        assert_eq!(parsed_min.leaf_version(), 0xc0);
        assert_eq!(parsed_min.output_key_parity(), 1);
        assert_eq!(parsed_min.internal_key(), &[0x11; 32]);
        assert_eq!(parsed_min.merkle_path().len(), 0);
        assert_eq!(parsed_min.leaf_kind(), TaprootLeafKind::Tapscript);

        let mut ctrl_one = [0x22u8; 65];
        ctrl_one[0] = 0xc2; // Unknown leaf, even parity
        ctrl_one[1..33].copy_from_slice(&[0xaa; 32]);
        ctrl_one[33..65].copy_from_slice(&[0xbb; 32]);
        let parsed_one = TaprootControlBlock::parse(&ctrl_one).unwrap();
        assert_eq!(parsed_one.leaf_version(), 0xc2);
        assert_eq!(parsed_one.output_key_parity(), 0);
        assert_eq!(parsed_one.internal_key(), &[0xaa; 32]);
        assert_eq!(parsed_one.merkle_path(), &[[0xbb; 32]]);
        assert_eq!(parsed_one.leaf_kind(), TaprootLeafKind::Unknown(0xc2));

        let mut ctrl_max = [0x33u8; TAPROOT_CONTROL_MAX_SIZE];
        ctrl_max[0] = 0xff; // Unknown leaf 0xfe, odd parity
        let parsed_max = TaprootControlBlock::parse(&ctrl_max).unwrap();
        assert_eq!(parsed_max.leaf_version(), 0xfe);
        assert_eq!(parsed_max.output_key_parity(), 1);
        assert_eq!(
            parsed_max.merkle_path().len(),
            TAPROOT_CONTROL_MAX_NODE_COUNT
        );
        assert_eq!(parsed_max.leaf_kind(), TaprootLeafKind::Unknown(0xfe));

        // Script-path dispatch with initial stack, script, control, and annex
        let witness: &[&[u8]] = &[b"arg0", b"arg1", b"\x51", &ctrl_min, &[0x50, 0x99]];
        match dispatch_witness_program(p2tr, WitnessNesting::Bare, witness, ALL_FLAGS) {
            Ok(WitnessDispatch::TaprootScriptPath {
                output_key,
                control,
                script,
                stack,
                annex,
                leaf,
            }) => {
                assert_eq!(output_key, &[0x66; 32]);
                assert_eq!(control, parsed_min);
                assert_eq!(script, b"\x51");
                assert_eq!(stack, &witness[..2]);
                assert_eq!(annex, Some(&[0x50, 0x99][..]));
                assert_eq!(leaf, TaprootLeafKind::Tapscript);
            }
            other => panic!("unexpected dispatch: {other:?}"),
        }
    }

    #[test]
    fn pay_to_anchor_and_unknown_versions() {
        let p2a_script = [0x51u8, 0x02, 0x4e, 0x73];
        let p2a = WitnessProgram::decode(&p2a_script).unwrap();

        // Bare P2A succeeds regardless of taproot flag or witness emptiness
        for flags in [ALL_FLAGS, WITNESS_NO_TAPROOT] {
            assert_eq!(
                dispatch_witness_program(p2a, WitnessNesting::Bare, EMPTY_WITNESS, flags),
                Ok(WitnessDispatch::PayToAnchor)
            );
            assert_eq!(
                dispatch_witness_program(p2a, WitnessNesting::Bare, &[&b"extra"[..]], flags),
                Ok(WitnessDispatch::PayToAnchor)
            );
        }

        // P2SH-wrapped P2A is UnknownVersion, NOT PayToAnchor
        let (p2a_sig, p2a_sig_len) = minimal_p2sh_sig(&p2a_script);
        assert_eq!(
            dispatch_script_witness(
                &p2a_sig[..p2a_sig_len],
                WitnessTarget::P2sh {
                    redeem_script: &p2a_script,
                },
                EMPTY_WITNESS,
                ALL_FLAGS
            ),
            Ok(Some(WitnessDispatch::UnknownVersion {
                program: p2a,
                nesting: WitnessNesting::P2sh,
            }))
        );

        // Bare v1 non-32-byte non-P2A is UnknownVersion
        let v1_other = WitnessProgram::decode(&[0x51, 0x02, 0x4e, 0x74]).unwrap();
        assert_eq!(
            dispatch_witness_program(v1_other, WitnessNesting::Bare, EMPTY_WITNESS, ALL_FLAGS),
            Ok(WitnessDispatch::UnknownVersion {
                program: v1_other,
                nesting: WitnessNesting::Bare,
            })
        );

        // Versions 2..=16 (bare and P2SH, min and max lengths) are UnknownVersion
        let payload_max = [0x99u8; 40];
        for v in 2u8..=16 {
            let op = WitnessVersion::from_u8(v).unwrap().to_opcode();
            for len in [MIN_WITNESS_PROGRAM_LEN, MAX_WITNESS_PROGRAM_LEN] {
                let (buf, script_len) = make_witness_script(op, &payload_max[..len]);
                let prog = WitnessProgram::decode(&buf[..script_len]).unwrap();
                for nesting in [WitnessNesting::Bare, WitnessNesting::P2sh] {
                    assert_eq!(
                        dispatch_witness_program(prog, nesting, EMPTY_WITNESS, ALL_FLAGS),
                        Ok(WitnessDispatch::UnknownVersion {
                            program: prog,
                            nesting
                        })
                    );
                }
            }
        }
    }

    #[test]
    fn zero_copy_borrow_for_non_copy_witness_items() {
        // Non-Copy wrapper mirroring heap-backed witness items (e.g. Vec<u8>).
        #[derive(Debug, PartialEq, Eq)]
        struct NonCopyItem<'a>(&'a [u8]);
        impl AsRef<[u8]> for NonCopyItem<'_> {
            fn as_ref(&self) -> &[u8] {
                self.0
            }
        }

        let (p2tr_buf, p2tr_len) = make_witness_script(OP_1, &[0x88; 32]);
        let p2tr = WitnessProgram::decode(&p2tr_buf[..p2tr_len]).unwrap();
        let arg = [0x01u8; 4];
        let script_bytes = [0x51u8; 3];
        let mut ctrl = [0x22u8; 33];
        ctrl[0] = 0xc0;
        let annex_bytes = [0x50u8, 0xaa];

        let witness = [
            NonCopyItem(&arg),
            NonCopyItem(&script_bytes),
            NonCopyItem(&ctrl),
            NonCopyItem(&annex_bytes),
        ];

        let dispatched =
            dispatch_witness_program(p2tr, WitnessNesting::Bare, &witness, ALL_FLAGS).unwrap();
        // WitnessDispatch remains Copy even when W is not Copy.
        let copied = dispatched;
        assert_eq!(dispatched, copied);

        match dispatched {
            WitnessDispatch::TaprootScriptPath {
                control,
                script,
                stack,
                annex,
                ..
            } => {
                assert!(core::ptr::eq(stack.as_ptr(), witness.as_ptr()));
                assert_eq!(stack.len(), 1);
                assert!(core::ptr::eq(script.as_ptr(), script_bytes.as_ptr()));
                assert!(core::ptr::eq(
                    control.internal_key().as_ptr(),
                    ctrl[1..33].as_ptr()
                ));
                assert!(core::ptr::eq(annex.unwrap().as_ptr(), annex_bytes.as_ptr()));
            }
            other => panic!("unexpected dispatch: {other:?}"),
        }
    }
}
