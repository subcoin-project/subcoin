//! Conditional execution, four-byte Script numbers and the Tapscript signature budget.
//! The caller still has to verify the selected signature and message.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Maximum stack element size in Bitcoin Script (`src/script/script.h`).
pub const MAX_SCRIPT_ELEMENT_SIZE: usize = 520;

/// Sentinel for `ConditionStack::first_false_pos` when no entry is `false`
/// (`ConditionStack::NO_FALSE` in `src/script/interpreter.cpp`).
pub const COND_STACK_NO_FALSE: u32 = u32::MAX;

/// Checked `u32` nesting bound keeping `depth < COND_STACK_NO_FALSE`.
pub const MAX_COND_STACK_DEPTH: u32 = COND_STACK_NO_FALSE - 1;

/// Default maximum byte length of `CScriptNum` (`nDefaultMaxNumSize = 4`).
pub const MAX_SCRIPT_NUM_LEN: usize = 4;

/// Minimum signed integer representable in 4-byte Bitcoin Script sign-magnitude encoding.
pub const MIN_SCRIPT_NUM_4: i64 = -2_147_483_647;

/// Maximum signed integer representable in 4-byte Bitcoin Script sign-magnitude encoding.
pub const MAX_SCRIPT_NUM_4: i64 = 2_147_483_647;

/// Tapscript validation weight debited per non-empty signature (`VALIDATION_WEIGHT_PER_SIGOP_PASSED`).
pub const TAPSCRIPT_VALIDATION_WEIGHT_PER_SIGOP: i64 = 50;

/// BIP340 x-only public key byte length in Tapscript (`SIG-06`).
pub const TAPSCRIPT_XONLY_PUBKEY_LEN: usize = 32;

/// Executable script version (`SIG-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptVersion {
    Base,
    WitnessV0,
    Tapscript,
}

/// Conditional control-flow opcodes (`OP_IF`, `OP_NOTIF`, `OP_ELSE`, `OP_ENDIF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondOp {
    If,
    NotIf,
    Else,
    EndIf,
}

/// Compact conditional execution stack matching Bitcoin Core's `ConditionStack`.
///
/// Well-formed when `depth < COND_STACK_NO_FALSE` and either
/// `first_false_pos == COND_STACK_NO_FALSE` (all entries `true`) or `first_false_pos < depth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConditionStack {
    pub depth: u32,
    pub first_false_pos: u32,
}

/// Successful conditional step outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CondTransition {
    pub next: ConditionStack,
    pub popped_operand: bool,
}

/// Conditional transition error arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondError {
    /// Active `OP_IF`/`OP_NOTIF` with no operand on the main stack (`SCRIPT_ERR_INVALID_STACK_OPERATION`).
    MissingOperand,
    /// `OP_ELSE` or `OP_ENDIF` with an empty conditional stack (`SCRIPT_ERR_UNBALANCED_CONDITIONAL`).
    CondStackUnderflow,
    /// End of script with unclosed conditionals (`SCRIPT_ERR_UNBALANCED_CONDITIONAL`).
    UnclosedConditional,
    /// Active `OP_IF`/`OP_NOTIF` operand violates `SCRIPT_VERIFY_MINIMALIF` in `WITNESS_V0` (`SCRIPT_ERR_MINIMALIF`).
    NonMinimalIf,
    /// Active `OP_IF`/`OP_NOTIF` operand violates consensus Tapscript minimal-IF (`SCRIPT_ERR_TAPSCRIPT_MINIMALIF`).
    TapscriptNonMinimalIf,
    /// Active `OP_IF`/`OP_NOTIF` operand exceeds `MAX_SCRIPT_ELEMENT_SIZE` (`SCRIPT_ERR_PUSH_SIZE`).
    OperandTooLarge,
    /// Conditional depth reached `MAX_COND_STACK_DEPTH` (checked `u32` representation bound).
    CondStackOverflow,
}

/// Error arms for 4-byte minimally encoded `CScriptNum` decoding and encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptNumError {
    /// Required numeric stack operand is missing (`SCRIPT_ERR_INVALID_STACK_OPERATION`).
    MissingOperand,
    /// Byte length exceeds 4 or value lies outside `[MIN_SCRIPT_NUM_4, MAX_SCRIPT_NUM_4]`.
    Overflow,
    /// Encoding is not minimal (including `[0x00]`, negative zero `[0x80]`, or redundant leading zero/sign byte).
    NonMinimal,
}

/// Canonical 0..=4 byte little-endian sign-magnitude representation; bytes `len..4` are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptNumBytes4 {
    pub bytes: [u8; 4],
    pub len: u8,
}

/// Non-error outcomes of Tapscript sigop budget and key dispatch (`SIG-06`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapscriptSigopOutcome {
    /// Empty signature with 32-byte x-only key: 0 budget debited, Schnorr skipped, result `false`.
    EmptySigFalse,
    /// Non-empty signature with 32-byte x-only key: 50 budget debited; delegate to Schnorr verifier (separate owner).
    VerifySchnorr,
    /// Non-empty signature with unknown non-empty, non-32-byte key (policy flag unset): 50 budget debited, result `true`.
    UnknownKeyTrue,
    /// Empty signature with unknown non-empty, non-32-byte key (policy flag unset): 0 budget debited, result `false`.
    UnknownKeyEmptySigFalse,
}

/// Successful Tapscript sigop step result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapscriptSigopTransition {
    pub validation_weight_left: Option<i64>,
    pub outcome: TapscriptSigopOutcome,
}

/// Error arms for Tapscript sigop budget and key dispatch (`SIG-06`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapscriptSigopError {
    /// Missing `sig` or `pubkey` operand on the stack (`SCRIPT_ERR_INVALID_STACK_OPERATION`).
    MissingOperand,
    /// Non-empty signature with uninitialized Tapscript validation weight (`None`).
    MissingValidationWeight,
    /// Non-empty signature with `validation_weight_left < 50` (`SCRIPT_ERR_TAPSCRIPT_VALIDATION_WEIGHT`).
    ValidationWeightExceeded,
    /// Empty public key (`SCRIPT_ERR_TAPSCRIPT_EMPTY_PUBKEY`), checked after budget debit if sig is non-empty.
    EmptyPubkey,
    /// Unknown key length with `SCRIPT_VERIFY_DISCOURAGE_UPGRADABLE_PUBKEYTYPE` set.
    DiscourageUpgradablePubkeyType,
}

/// Combined state for the partial interpreter fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FragmentState {
    pub cond_stack: ConditionStack,
    pub version: ScriptVersion,
    pub require_minimal_if: bool,
    pub validation_weight_left: Option<i64>,
    pub discourage_upgradable_pubkeytype: bool,
}

/// Operations supported by the partial interpreter fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentOp<'a> {
    Cond {
        op: CondOp,
        top_operand: Option<&'a [u8]>,
    },
    DecodeNum4 {
        operand: Option<&'a [u8]>,
    },
    TapscriptCheckSig {
        sig: Option<&'a [u8]>,
        pubkey: Option<&'a [u8]>,
    },
}

/// Non-error outcomes of `step_fragment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentOutcome {
    InactiveSkipped,
    CondApplied { popped_operand: bool },
    Num4Decoded(i64),
    TapscriptSigop(TapscriptSigopOutcome),
}

/// Successful transition of `step_fragment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FragmentStep {
    pub next: FragmentState,
    pub outcome: FragmentOutcome,
}

/// Error arms of `step_fragment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentError {
    Cond(CondError),
    Num4(ScriptNumError),
    TapscriptSigop(TapscriptSigopError),
    /// Active `TapscriptCheckSig` under `Base` or `WitnessV0` (pre-Tapscript `CHECKSIG` is outside this fragment).
    OutsideFragmentVersion,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn spec_opt_bytes(operand: Option<&[u8]>) -> Option<Seq<u8>> {
        match operand {
            None => None,
            Some(b) => Some(b@),
        }
    }

    pub open spec fn spec_cond_stack_wf(cs: ConditionStack) -> bool {
        &&& cs.depth < COND_STACK_NO_FALSE
        &&& (cs.first_false_pos == COND_STACK_NO_FALSE || cs.first_false_pos < cs.depth)
    }

    pub open spec fn spec_cond_stack_executing(cs: ConditionStack) -> bool {
        cs.first_false_pos == COND_STACK_NO_FALSE
    }

    /// Refinement relation tying `ConditionStack` to an explicit boolean stack `bits`.
    pub open spec fn spec_cond_stack_models(cs: ConditionStack, bits: Seq<bool>) -> bool {
        &&& bits.len() < COND_STACK_NO_FALSE as int
        &&& cs.depth as int == bits.len()
        &&& if cs.first_false_pos == COND_STACK_NO_FALSE {
            forall |i: int| 0 <= i < bits.len() ==> bits[i]
        } else {
            &&& (cs.first_false_pos as int) < bits.len()
            &&& !bits[cs.first_false_pos as int]
            &&& forall |i: int| 0 <= i < cs.first_false_pos as int ==> bits[i]
        }
    }

    pub open spec fn spec_cast_to_bool_from(bytes: Seq<u8>, idx: int) -> bool {
        exists |i: int|
            idx <= i < bytes.len()
                && (#[trigger] bytes[i]) != 0
                && !(i + 1 == bytes.len() && bytes[i] == 0x80)
    }

    pub open spec fn spec_cast_to_bool(bytes: Seq<u8>) -> bool {
        spec_cast_to_bool_from(bytes, 0)
    }

    pub open spec fn spec_cast_to_bool_bounded(bytes: Seq<u8>) -> Result<bool, CondError> {
        if bytes.len() > MAX_SCRIPT_ELEMENT_SIZE as int {
            Err(CondError::OperandTooLarge)
        } else {
            Ok(spec_cast_to_bool(bytes))
        }
    }

    pub open spec fn spec_is_minimal_if_operand(bytes: Seq<u8>) -> bool {
        bytes.len() == 0 || (bytes.len() == 1 && bytes[0] == 1)
    }

    pub open spec fn spec_cond_push(cs: ConditionStack, branch_val: bool) -> ConditionStack {
        ConditionStack {
            depth: (cs.depth + 1) as u32,
            first_false_pos: if cs.first_false_pos == COND_STACK_NO_FALSE && !branch_val {
                cs.depth
            } else {
                cs.first_false_pos
            },
        }
    }

    pub open spec fn spec_cond_toggle(cs: ConditionStack) -> ConditionStack {
        let top_idx = (cs.depth - 1) as u32;
        ConditionStack {
            depth: cs.depth,
            first_false_pos: if cs.first_false_pos == COND_STACK_NO_FALSE {
                top_idx
            } else if cs.first_false_pos == top_idx {
                COND_STACK_NO_FALSE
            } else {
                cs.first_false_pos
            },
        }
    }

    pub open spec fn spec_cond_pop(cs: ConditionStack) -> ConditionStack {
        let next_depth = (cs.depth - 1) as u32;
        ConditionStack {
            depth: next_depth,
            first_false_pos: if cs.first_false_pos == next_depth {
                COND_STACK_NO_FALSE
            } else {
                cs.first_false_pos
            },
        }
    }

    pub open spec fn spec_step_conditional(
        cs: ConditionStack,
        version: ScriptVersion,
        require_minimal_if: bool,
        op: CondOp,
        top_operand: Option<Seq<u8>>,
    ) -> Result<CondTransition, CondError> {
        match op {
            CondOp::Else => {
                if cs.depth == 0 {
                    Err(CondError::CondStackUnderflow)
                } else {
                    Ok(CondTransition {
                        next: spec_cond_toggle(cs),
                        popped_operand: false,
                    })
                }
            }
            CondOp::EndIf => {
                if cs.depth == 0 {
                    Err(CondError::CondStackUnderflow)
                } else {
                    Ok(CondTransition {
                        next: spec_cond_pop(cs),
                        popped_operand: false,
                    })
                }
            }
            CondOp::If | CondOp::NotIf => {
                if spec_cond_stack_executing(cs) {
                    match top_operand {
                        None => Err(CondError::MissingOperand),
                        Some(bytes) => {
                            if version == ScriptVersion::Tapscript
                                && !spec_is_minimal_if_operand(bytes)
                            {
                                Err(CondError::TapscriptNonMinimalIf)
                            } else if version == ScriptVersion::WitnessV0
                                && require_minimal_if
                                && !spec_is_minimal_if_operand(bytes)
                            {
                                Err(CondError::NonMinimalIf)
                            } else if bytes.len() > MAX_SCRIPT_ELEMENT_SIZE as int {
                                Err(CondError::OperandTooLarge)
                            } else if cs.depth >= MAX_COND_STACK_DEPTH {
                                Err(CondError::CondStackOverflow)
                            } else {
                                let raw = spec_cast_to_bool(bytes);
                                let branch_val = match op {
                                    CondOp::NotIf => !raw,
                                    _ => raw,
                                };
                                Ok(CondTransition {
                                    next: spec_cond_push(cs, branch_val),
                                    popped_operand: true,
                                })
                            }
                        }
                    }
                } else if cs.depth >= MAX_COND_STACK_DEPTH {
                    Err(CondError::CondStackOverflow)
                } else {
                    Ok(CondTransition {
                        next: spec_cond_push(cs, false),
                        popped_operand: false,
                    })
                }
            }
        }
    }

    pub open spec fn spec_byte_sign_neg(b: u8) -> bool {
        b >= 0x80
    }

    pub open spec fn spec_byte_mag7(b: u8) -> int {
        if b >= 0x80 {
            (b as int) - 0x80
        } else {
            b as int
        }
    }

    pub open spec fn spec_is_minimal_script_num_4(bytes: Seq<u8>) -> bool {
        &&& bytes.len() <= MAX_SCRIPT_NUM_LEN as int
        &&& if bytes.len() == 0 {
            true
        } else if bytes.len() == 1 {
            spec_byte_mag7(bytes[0]) != 0
        } else {
            let last = bytes[bytes.len() - 1];
            let prev = bytes[bytes.len() - 2];
            !(spec_byte_mag7(last) == 0 && !spec_byte_sign_neg(prev))
        }
    }

    pub open spec fn spec_script_num_4_value(bytes: Seq<u8>) -> int {
        if bytes.len() == 0 {
            0
        } else if bytes.len() == 1 {
            let mag = spec_byte_mag7(bytes[0]);
            if spec_byte_sign_neg(bytes[0]) { -mag } else { mag }
        } else if bytes.len() == 2 {
            let mag = (bytes[0] as int) + spec_byte_mag7(bytes[1]) * 256;
            if spec_byte_sign_neg(bytes[1]) { -mag } else { mag }
        } else if bytes.len() == 3 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + spec_byte_mag7(bytes[2]) * 65_536;
            if spec_byte_sign_neg(bytes[2]) { -mag } else { mag }
        } else if bytes.len() == 4 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + (bytes[2] as int) * 65_536
                + spec_byte_mag7(bytes[3]) * 16_777_216;
            if spec_byte_sign_neg(bytes[3]) { -mag } else { mag }
        } else {
            0
        }
    }

    pub open spec fn spec_decode_script_num_4(operand: Option<Seq<u8>>) -> Result<int, ScriptNumError> {
        match operand {
            None => Err(ScriptNumError::MissingOperand),
            Some(bytes) => {
                if bytes.len() > MAX_SCRIPT_NUM_LEN as int {
                    Err(ScriptNumError::Overflow)
                } else if !spec_is_minimal_script_num_4(bytes) {
                    Err(ScriptNumError::NonMinimal)
                } else {
                    Ok(spec_script_num_4_value(bytes))
                }
            }
        }
    }

    pub open spec fn spec_decode_script_num_4_i64(
        operand: Option<Seq<u8>>,
    ) -> Result<i64, ScriptNumError> {
        match spec_decode_script_num_4(operand) {
            Ok(v) => Ok(v as i64),
            Err(e) => Err(e),
        }
    }

    pub open spec fn spec_res_i64_to_int(
        r: Result<i64, ScriptNumError>,
    ) -> Result<int, ScriptNumError> {
        match r {
            Ok(v) => Ok(v as int),
            Err(e) => Err(e),
        }
    }

    pub open spec fn spec_script_num_bytes_wf(enc: ScriptNumBytes4) -> bool {
        &&& enc.len <= MAX_SCRIPT_NUM_LEN as u8
        &&& forall |i: int| enc.len as int <= i < 4 ==> enc.bytes[i] == 0
    }

    pub open spec fn spec_script_num_bytes_seq(enc: ScriptNumBytes4) -> Seq<u8> {
        enc.bytes@.subrange(0, enc.len as int)
    }

    pub open spec fn spec_encode_script_num_4(v: int) -> Seq<u8> {
        if v == 0 {
            Seq::empty()
        } else {
            let neg = v < 0;
            let sign: int = if neg { 128 } else { 0 };
            let mag: int = if neg { -v } else { v };
            if mag <= 0x7f {
                seq![(mag + sign) as u8]
            } else if mag <= 0x7fff {
                seq![
                    (mag % 256) as u8,
                    ((mag / 256) + sign) as u8,
                ]
            } else if mag <= 0x7f_ffff {
                seq![
                    (mag % 256) as u8,
                    ((mag / 256) % 256) as u8,
                    ((mag / 65_536) + sign) as u8,
                ]
            } else {
                seq![
                    (mag % 256) as u8,
                    ((mag / 256) % 256) as u8,
                    ((mag / 65_536) % 256) as u8,
                    ((mag / 16_777_216) + sign) as u8,
                ]
            }
        }
    }

    pub open spec fn spec_step_tapscript_sigop(
        sig: Option<Seq<u8>>,
        pubkey: Option<Seq<u8>>,
        validation_weight_left: Option<i64>,
        discourage_upgradable_pubkeytype: bool,
    ) -> Result<TapscriptSigopTransition, TapscriptSigopError> {
        match (sig, pubkey) {
            (None, _) | (_, None) => Err(TapscriptSigopError::MissingOperand),
            (Some(s), Some(pk)) => {
                let sig_non_empty = s.len() > 0;
                if sig_non_empty {
                    match validation_weight_left {
                        None => Err(TapscriptSigopError::MissingValidationWeight),
                        Some(w) => {
                            if (w as int) < TAPSCRIPT_VALIDATION_WEIGHT_PER_SIGOP as int {
                                Err(TapscriptSigopError::ValidationWeightExceeded)
                            } else {
                                let next_weight = Some((w - TAPSCRIPT_VALIDATION_WEIGHT_PER_SIGOP) as i64);
                                if pk.len() == 0 {
                                    Err(TapscriptSigopError::EmptyPubkey)
                                } else if pk.len() == TAPSCRIPT_XONLY_PUBKEY_LEN as int {
                                    Ok(TapscriptSigopTransition {
                                        validation_weight_left: next_weight,
                                        outcome: TapscriptSigopOutcome::VerifySchnorr,
                                    })
                                } else if discourage_upgradable_pubkeytype {
                                    Err(TapscriptSigopError::DiscourageUpgradablePubkeyType)
                                } else {
                                    Ok(TapscriptSigopTransition {
                                        validation_weight_left: next_weight,
                                        outcome: TapscriptSigopOutcome::UnknownKeyTrue,
                                    })
                                }
                            }
                        }
                    }
                } else if pk.len() == 0 {
                    Err(TapscriptSigopError::EmptyPubkey)
                } else if pk.len() == TAPSCRIPT_XONLY_PUBKEY_LEN as int {
                    Ok(TapscriptSigopTransition {
                        validation_weight_left,
                        outcome: TapscriptSigopOutcome::EmptySigFalse,
                    })
                } else if discourage_upgradable_pubkeytype {
                    Err(TapscriptSigopError::DiscourageUpgradablePubkeyType)
                } else {
                    Ok(TapscriptSigopTransition {
                        validation_weight_left,
                        outcome: TapscriptSigopOutcome::UnknownKeyEmptySigFalse,
                    })
                }
            }
        }
    }

    pub open spec fn spec_step_fragment<'a>(
        state: FragmentState,
        op: FragmentOp<'a>,
    ) -> Result<FragmentStep, FragmentError> {
        match op {
            FragmentOp::Cond { op: cond_op, top_operand } => {
                match spec_step_conditional(
                    state.cond_stack,
                    state.version,
                    state.require_minimal_if,
                    cond_op,
                    spec_opt_bytes(top_operand),
                ) {
                    Ok(t) => Ok(FragmentStep {
                        next: FragmentState {
                            cond_stack: t.next,
                            version: state.version,
                            require_minimal_if: state.require_minimal_if,
                            validation_weight_left: state.validation_weight_left,
                            discourage_upgradable_pubkeytype: state.discourage_upgradable_pubkeytype,
                        },
                        outcome: FragmentOutcome::CondApplied {
                            popped_operand: t.popped_operand,
                        },
                    }),
                    Err(e) => Err(FragmentError::Cond(e)),
                }
            }
            FragmentOp::DecodeNum4 { operand } => {
                if !spec_cond_stack_executing(state.cond_stack) {
                    Ok(FragmentStep {
                        next: state,
                        outcome: FragmentOutcome::InactiveSkipped,
                    })
                } else {
                    match spec_decode_script_num_4_i64(spec_opt_bytes(operand)) {
                        Ok(v) => Ok(FragmentStep {
                            next: state,
                            outcome: FragmentOutcome::Num4Decoded(v),
                        }),
                        Err(e) => Err(FragmentError::Num4(e)),
                    }
                }
            }
            FragmentOp::TapscriptCheckSig { sig, pubkey } => {
                if !spec_cond_stack_executing(state.cond_stack) {
                    Ok(FragmentStep {
                        next: state,
                        outcome: FragmentOutcome::InactiveSkipped,
                    })
                } else if state.version != ScriptVersion::Tapscript {
                    Err(FragmentError::OutsideFragmentVersion)
                } else {
                    match spec_step_tapscript_sigop(
                        spec_opt_bytes(sig),
                        spec_opt_bytes(pubkey),
                        state.validation_weight_left,
                        state.discourage_upgradable_pubkeytype,
                    ) {
                        Ok(t) => Ok(FragmentStep {
                            next: FragmentState {
                                cond_stack: state.cond_stack,
                                version: state.version,
                                require_minimal_if: state.require_minimal_if,
                                validation_weight_left: t.validation_weight_left,
                                discourage_upgradable_pubkeytype: state.discourage_upgradable_pubkeytype,
                            },
                            outcome: FragmentOutcome::TapscriptSigop(t.outcome),
                        }),
                        Err(e) => Err(FragmentError::TapscriptSigop(e)),
                    }
                }
            }
        }
    }

    /// Empty `ConditionStack` models the empty boolean stack.
    pub proof fn lemma_cond_stack_empty_models()
        ensures
            spec_cond_stack_models(
                ConditionStack { depth: 0, first_false_pos: COND_STACK_NO_FALSE },
                Seq::empty(),
            ),
    {
    }

    /// `ConditionStack` push, toggle (`OP_ELSE`), and pop (`OP_ENDIF`) faithfully
    /// refine the corresponding operations on an explicit `Seq<bool>`.
    pub proof fn lemma_cond_stack_refines_bool_seq(
        cs: ConditionStack,
        bits: Seq<bool>,
        branch_val: bool,
    )
        requires
            spec_cond_stack_models(cs, bits),
        ensures
            spec_cond_stack_wf(cs),
            spec_cond_stack_executing(cs) <==> (forall |i: int| 0 <= i < bits.len() ==> bits[i]),
            cs.depth < MAX_COND_STACK_DEPTH ==>
                spec_cond_stack_models(spec_cond_push(cs, branch_val), bits.push(branch_val)),
            cs.depth > 0 ==>
                spec_cond_stack_models(
                    spec_cond_toggle(cs),
                    bits.update(bits.len() - 1, !bits[bits.len() - 1]),
                ),
            cs.depth > 0 ==>
                spec_cond_stack_models(
                    spec_cond_pop(cs),
                    bits.subrange(0, bits.len() - 1),
                ),
    {
        if cs.depth < MAX_COND_STACK_DEPTH {
            let pushed = bits.push(branch_val);
            assert(pushed.len() == bits.len() + 1);
            assert(pushed[bits.len() as int] == branch_val);
        }
        if cs.depth > 0 {
            let toggled = bits.update(bits.len() - 1, !bits[bits.len() - 1]);
            assert(toggled.len() == bits.len());
            assert(toggled[bits.len() - 1] == !bits[bits.len() - 1]);

            let popped = bits.subrange(0, bits.len() - 1);
            assert(popped.len() == bits.len() - 1);
        }
    }

    /// Every minimal 0..=4 byte script number decodes into `[MIN_SCRIPT_NUM_4, MAX_SCRIPT_NUM_4]`
    /// and re-encodes to the exact original byte sequence.
    pub proof fn lemma_script_num_4_roundtrip(bytes: Seq<u8>)
        requires
            spec_is_minimal_script_num_4(bytes),
        ensures
            MIN_SCRIPT_NUM_4 as int <= spec_script_num_4_value(bytes) <= MAX_SCRIPT_NUM_4 as int,
            spec_encode_script_num_4(spec_script_num_4_value(bytes)) =~= bytes,
    {
        if bytes.len() == 2 {
            let mag = (bytes[0] as int) + spec_byte_mag7(bytes[1]) * 256;
            assert(mag % 256 == bytes[0] as int);
            assert(mag / 256 == spec_byte_mag7(bytes[1]));
        } else if bytes.len() == 3 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + spec_byte_mag7(bytes[2]) * 65_536;
            assert(mag % 256 == bytes[0] as int);
            assert(mag / 256 == (bytes[1] as int) + spec_byte_mag7(bytes[2]) * 256);
            assert((mag / 256) % 256 == bytes[1] as int);
            assert(mag / 65_536 == spec_byte_mag7(bytes[2]));
        } else if bytes.len() == 4 {
            let mag = (bytes[0] as int)
                + (bytes[1] as int) * 256
                + (bytes[2] as int) * 65_536
                + spec_byte_mag7(bytes[3]) * 16_777_216;
            assert(mag % 256 == bytes[0] as int);
            assert(
                mag / 256
                    == (bytes[1] as int)
                        + (bytes[2] as int) * 256
                        + spec_byte_mag7(bytes[3]) * 65_536
            );
            assert((mag / 256) % 256 == bytes[1] as int);
            assert(mag / 65_536 == (bytes[2] as int) + spec_byte_mag7(bytes[3]) * 256);
            assert((mag / 65_536) % 256 == bytes[2] as int);
            assert(mag / 16_777_216 == spec_byte_mag7(bytes[3]));
        }
    }

    /// Minimal 0..=4 byte encodings are canonical (unique per integer value).
    pub proof fn lemma_script_num_4_canonical_unique(b1: Seq<u8>, b2: Seq<u8>)
        requires
            spec_is_minimal_script_num_4(b1),
            spec_is_minimal_script_num_4(b2),
            spec_script_num_4_value(b1) == spec_script_num_4_value(b2),
        ensures
            b1 =~= b2,
    {
        lemma_script_num_4_roundtrip(b1);
        lemma_script_num_4_roundtrip(b2);
    }

    /// High-level security invariants of Tapscript sigop budget debit and key dispatch.
    pub proof fn lemma_tapscript_sigop_invariants(
        sig: Seq<u8>,
        pk: Seq<u8>,
        weight: Option<i64>,
        discourage: bool,
    )
        ensures
            // Empty signatures consume zero budget and never request Schnorr verification.
            (sig.len() == 0 && pk.len() > 0 && !(pk.len() != 32 && discourage)) ==> (
                match spec_step_tapscript_sigop(Some(sig), Some(pk), weight, discourage) {
                    Ok(t) => t.validation_weight_left == weight
                        && t.outcome != TapscriptSigopOutcome::VerifySchnorr,
                    Err(_) => false,
                }
            ),
            // Non-empty signatures always debit exactly 50 before key inspection.
            (sig.len() > 0 && match weight { Some(w) => w < 50, None => false }) ==>
                spec_step_tapscript_sigop(Some(sig), Some(pk), weight, discourage)
                    == Err(TapscriptSigopError::ValidationWeightExceeded),
            // Successful non-empty signatures leave non-negative weight decremented by 50.
            (sig.len() > 0) ==> (
                match spec_step_tapscript_sigop(Some(sig), Some(pk), weight, discourage) {
                    Ok(t) => match (weight, t.validation_weight_left) {
                        (Some(w0), Some(w1)) => w0 >= 50 && w1 as int == w0 as int - 50 && w1 >= 0,
                        _ => false,
                    },
                    Err(_) => true,
                }
            ),
    {
    }
}

/// Returns an empty, executing `ConditionStack`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == (ConditionStack { depth: 0, first_false_pos: COND_STACK_NO_FALSE }),
        spec_cond_stack_wf(result),
        spec_cond_stack_executing(result),
))]
pub fn cond_stack_empty() -> ConditionStack {
    ConditionStack {
        depth: 0,
        first_false_pos: COND_STACK_NO_FALSE,
    }
}

/// Returns whether the interpreter is currently in an active execution branch.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> spec_cond_stack_executing(cond_stack),
))]
pub fn cond_stack_is_executing(cond_stack: ConditionStack) -> bool {
    cond_stack.first_false_pos == COND_STACK_NO_FALSE
}

/// Enforces that all opened `OP_IF`/`OP_NOTIF` blocks are closed at end of script.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == Ok(()) <==> cond_stack.depth == 0,
        result == Err(CondError::UnclosedConditional) <==> cond_stack.depth != 0,
))]
pub fn finish_conditionals(cond_stack: ConditionStack) -> Result<(), CondError> {
    if cond_stack.depth == 0 {
        Ok(())
    } else {
        Err(CondError::UnclosedConditional)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        idx <= bytes.len(),
    ensures
        result <==> spec_cast_to_bool_from(bytes@, idx as int),
    decreases
        bytes.len() - idx,
))]
fn cast_to_bool_from(bytes: &[u8], idx: usize) -> bool {
    if idx == bytes.len() {
        false
    } else if bytes[idx] != 0 {
        !(idx + 1 == bytes.len() && bytes[idx] == 0x80)
    } else {
        cast_to_bool_from(bytes, idx + 1)
    }
}

/// Evaluates Bitcoin Script `CastToBool` on a stack item bounded to `MAX_SCRIPT_ELEMENT_SIZE`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_cast_to_bool_bounded(bytes@),
))]
pub fn cast_to_bool(bytes: &[u8]) -> Result<bool, CondError> {
    if bytes.len() > MAX_SCRIPT_ELEMENT_SIZE {
        Err(CondError::OperandTooLarge)
    } else {
        Ok(cast_to_bool_from(bytes, 0))
    }
}

/// Executes one conditional opcode (`OP_IF`, `OP_NOTIF`, `OP_ELSE`, `OP_ENDIF`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        spec_cond_stack_wf(cond_stack),
    ensures
        result == spec_step_conditional(
            cond_stack,
            version,
            require_minimal_if,
            op,
            spec_opt_bytes(top_operand),
        ),
        match result {
            Ok(t) => spec_cond_stack_wf(t.next),
            Err(_) => true,
        },
))]
pub fn step_conditional(
    cond_stack: ConditionStack,
    version: ScriptVersion,
    require_minimal_if: bool,
    op: CondOp,
    top_operand: Option<&[u8]>,
) -> Result<CondTransition, CondError> {
    match op {
        CondOp::Else => {
            if cond_stack.depth == 0 {
                return Err(CondError::CondStackUnderflow);
            }
            let top_idx = cond_stack.depth - 1;
            let next_first_false = if cond_stack.first_false_pos == COND_STACK_NO_FALSE {
                top_idx
            } else if cond_stack.first_false_pos == top_idx {
                COND_STACK_NO_FALSE
            } else {
                cond_stack.first_false_pos
            };
            Ok(CondTransition {
                next: ConditionStack {
                    depth: cond_stack.depth,
                    first_false_pos: next_first_false,
                },
                popped_operand: false,
            })
        }
        CondOp::EndIf => {
            if cond_stack.depth == 0 {
                return Err(CondError::CondStackUnderflow);
            }
            let next_depth = cond_stack.depth - 1;
            let next_first_false = if cond_stack.first_false_pos == next_depth {
                COND_STACK_NO_FALSE
            } else {
                cond_stack.first_false_pos
            };
            Ok(CondTransition {
                next: ConditionStack {
                    depth: next_depth,
                    first_false_pos: next_first_false,
                },
                popped_operand: false,
            })
        }
        CondOp::If | CondOp::NotIf => {
            if cond_stack.first_false_pos == COND_STACK_NO_FALSE {
                let operand = match top_operand {
                    Some(bytes) => bytes,
                    None => return Err(CondError::MissingOperand),
                };
                match version {
                    ScriptVersion::Tapscript => {
                        if operand.len() > 1 || (operand.len() == 1 && operand[0] != 1) {
                            return Err(CondError::TapscriptNonMinimalIf);
                        }
                    }
                    ScriptVersion::WitnessV0 => {
                        if require_minimal_if
                            && (operand.len() > 1 || (operand.len() == 1 && operand[0] != 1))
                        {
                            return Err(CondError::NonMinimalIf);
                        }
                    }
                    ScriptVersion::Base => {}
                }
                let raw_bool = cast_to_bool(operand)?;
                if cond_stack.depth >= MAX_COND_STACK_DEPTH {
                    return Err(CondError::CondStackOverflow);
                }
                let branch_val = match op {
                    CondOp::NotIf => !raw_bool,
                    _ => raw_bool,
                };
                let next_first_false = if !branch_val {
                    cond_stack.depth
                } else {
                    COND_STACK_NO_FALSE
                };
                Ok(CondTransition {
                    next: ConditionStack {
                        depth: cond_stack.depth + 1,
                        first_false_pos: next_first_false,
                    },
                    popped_operand: true,
                })
            } else {
                if cond_stack.depth >= MAX_COND_STACK_DEPTH {
                    return Err(CondError::CondStackOverflow);
                }
                Ok(CondTransition {
                    next: ConditionStack {
                        depth: cond_stack.depth + 1,
                        first_false_pos: cond_stack.first_false_pos,
                    },
                    popped_operand: false,
                })
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == spec_byte_mag7(b),
))]
fn byte_mag7(b: u8) -> u8 {
    if b >= 0x80 { b - 0x80 } else { b }
}

/// Decodes a minimally encoded signed little-endian Bitcoin Script integer bounded to 4 bytes.
///
/// Distinguishes missing stack operand (`None` -> `MissingOperand`), empty zero (`Some(&[])` -> `Ok(0)`),
/// length overflow (`len > 4` -> `Overflow`), and non-minimal encodings (`NonMinimal`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        spec_res_i64_to_int(result) == spec_decode_script_num_4(spec_opt_bytes(operand)),
        result == spec_decode_script_num_4_i64(spec_opt_bytes(operand)),
        match result {
            Ok(v) => MIN_SCRIPT_NUM_4 <= v && v <= MAX_SCRIPT_NUM_4,
            Err(_) => true,
        },
))]
pub fn decode_script_num_4(operand: Option<&[u8]>) -> Result<i64, ScriptNumError> {
    let bytes = match operand {
        Some(b) => b,
        None => return Err(ScriptNumError::MissingOperand),
    };
    let len = bytes.len();
    if len > MAX_SCRIPT_NUM_LEN {
        return Err(ScriptNumError::Overflow);
    }
    if len == 0 {
        return Ok(0);
    }
    if len == 1 {
        let b0 = bytes[0];
        let top = byte_mag7(b0);
        if top == 0 {
            return Err(ScriptNumError::NonMinimal);
        }
        let mag = top as i64;
        if b0 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else if len == 2 {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let top = byte_mag7(b1);
        if top == 0 && b0 < 0x80 {
            return Err(ScriptNumError::NonMinimal);
        }
        let mag = (b0 as i64) + (top as i64) * 256;
        if b1 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else if len == 3 {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let top = byte_mag7(b2);
        if top == 0 && b1 < 0x80 {
            return Err(ScriptNumError::NonMinimal);
        }
        let mag = (b0 as i64) + (b1 as i64) * 256 + (top as i64) * 65_536;
        if b2 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    } else {
        let b0 = bytes[0];
        let b1 = bytes[1];
        let b2 = bytes[2];
        let b3 = bytes[3];
        let top = byte_mag7(b3);
        if top == 0 && b2 < 0x80 {
            return Err(ScriptNumError::NonMinimal);
        }
        let mag =
            (b0 as i64) + (b1 as i64) * 256 + (b2 as i64) * 65_536 + (top as i64) * 16_777_216;
        if b3 >= 0x80 { Ok(-mag) } else { Ok(mag) }
    }
}

/// Encodes a signed integer in `[MIN_SCRIPT_NUM_4, MAX_SCRIPT_NUM_4]` into its canonical
/// minimal 0..=4 byte little-endian sign-magnitude representation.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == Err(ScriptNumError::Overflow)
            <==> (value < MIN_SCRIPT_NUM_4 || value > MAX_SCRIPT_NUM_4),
        match result {
            Ok(enc) => {
                &&& value >= MIN_SCRIPT_NUM_4
                &&& value <= MAX_SCRIPT_NUM_4
                &&& spec_script_num_bytes_wf(enc)
                &&& spec_script_num_bytes_seq(enc) =~= spec_encode_script_num_4(value as int)
                &&& spec_is_minimal_script_num_4(spec_script_num_bytes_seq(enc))
                &&& spec_script_num_4_value(spec_script_num_bytes_seq(enc)) == value as int
            }
            Err(e) => e == ScriptNumError::Overflow,
        },
))]
pub fn encode_script_num_4(value: i64) -> Result<ScriptNumBytes4, ScriptNumError> {
    if !(MIN_SCRIPT_NUM_4..=MAX_SCRIPT_NUM_4).contains(&value) {
        return Err(ScriptNumError::Overflow);
    }
    if value == 0 {
        return Ok(ScriptNumBytes4 {
            bytes: [0, 0, 0, 0],
            len: 0,
        });
    }
    let neg = value < 0;
    let sign: u8 = if neg { 0x80 } else { 0 };
    let mag: u32 = if neg { (-value) as u32 } else { value as u32 };
    if mag <= 0x7f {
        let b0 = (mag as u8) + sign;
        Ok(ScriptNumBytes4 {
            bytes: [b0, 0, 0, 0],
            len: 1,
        })
    } else if mag <= 0x7fff {
        let b0 = (mag % 256) as u8;
        let b1 = ((mag / 256) as u8) + sign;
        Ok(ScriptNumBytes4 {
            bytes: [b0, b1, 0, 0],
            len: 2,
        })
    } else if mag <= 0x7f_ffff {
        let b0 = (mag % 256) as u8;
        let b1 = ((mag / 256) % 256) as u8;
        let b2 = ((mag / 65_536) as u8) + sign;
        Ok(ScriptNumBytes4 {
            bytes: [b0, b1, b2, 0],
            len: 3,
        })
    } else {
        let b0 = (mag % 256) as u8;
        let b1 = ((mag / 256) % 256) as u8;
        let b2 = ((mag / 65_536) % 256) as u8;
        let b3 = ((mag / 16_777_216) as u8) + sign;
        Ok(ScriptNumBytes4 {
            bytes: [b0, b1, b2, b3],
            len: 4,
        })
    }
}

/// Executes Tapscript sigop validation-weight debit (50 per non-empty signature) and key dispatch (`SIG-06`).
///
/// BIP340 Schnorr signature verification and sighash preimage construction belong to a separate owner
/// and are signaled via `TapscriptSigopOutcome::VerifySchnorr`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_step_tapscript_sigop(
            spec_opt_bytes(sig),
            spec_opt_bytes(pubkey),
            validation_weight_left,
            discourage_upgradable_pubkeytype,
        ),
))]
pub fn step_tapscript_sigop(
    sig: Option<&[u8]>,
    pubkey: Option<&[u8]>,
    validation_weight_left: Option<i64>,
    discourage_upgradable_pubkeytype: bool,
) -> Result<TapscriptSigopTransition, TapscriptSigopError> {
    let sig_bytes = match sig {
        Some(s) => s,
        None => return Err(TapscriptSigopError::MissingOperand),
    };
    let pubkey_bytes = match pubkey {
        Some(pk) => pk,
        None => return Err(TapscriptSigopError::MissingOperand),
    };

    let sig_non_empty = !sig_bytes.is_empty();
    let next_weight = if sig_non_empty {
        match validation_weight_left {
            None => return Err(TapscriptSigopError::MissingValidationWeight),
            Some(weight) => {
                if weight < TAPSCRIPT_VALIDATION_WEIGHT_PER_SIGOP {
                    return Err(TapscriptSigopError::ValidationWeightExceeded);
                }
                Some(weight - TAPSCRIPT_VALIDATION_WEIGHT_PER_SIGOP)
            }
        }
    } else {
        validation_weight_left
    };

    if pubkey_bytes.is_empty() {
        Err(TapscriptSigopError::EmptyPubkey)
    } else if pubkey_bytes.len() == TAPSCRIPT_XONLY_PUBKEY_LEN {
        if sig_non_empty {
            Ok(TapscriptSigopTransition {
                validation_weight_left: next_weight,
                outcome: TapscriptSigopOutcome::VerifySchnorr,
            })
        } else {
            Ok(TapscriptSigopTransition {
                validation_weight_left: next_weight,
                outcome: TapscriptSigopOutcome::EmptySigFalse,
            })
        }
    } else if discourage_upgradable_pubkeytype {
        Err(TapscriptSigopError::DiscourageUpgradablePubkeyType)
    } else if sig_non_empty {
        Ok(TapscriptSigopTransition {
            validation_weight_left: next_weight,
            outcome: TapscriptSigopOutcome::UnknownKeyTrue,
        })
    } else {
        Ok(TapscriptSigopTransition {
            validation_weight_left: next_weight,
            outcome: TapscriptSigopOutcome::UnknownKeyEmptySigFalse,
        })
    }
}

/// Executes one step of the partial interpreter fragment, gating non-conditional operations
/// behind active conditional execution.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        spec_cond_stack_wf(state.cond_stack),
    ensures
        result == spec_step_fragment(state, op),
        match result {
            Ok(step) => spec_cond_stack_wf(step.next.cond_stack),
            Err(_) => true,
        },
))]
pub fn step_fragment<'a>(
    state: FragmentState,
    op: FragmentOp<'a>,
) -> Result<FragmentStep, FragmentError> {
    match op {
        FragmentOp::Cond {
            op: cond_op,
            top_operand,
        } => {
            match step_conditional(
                state.cond_stack,
                state.version,
                state.require_minimal_if,
                cond_op,
                top_operand,
            ) {
                Ok(t) => Ok(FragmentStep {
                    next: FragmentState {
                        cond_stack: t.next,
                        version: state.version,
                        require_minimal_if: state.require_minimal_if,
                        validation_weight_left: state.validation_weight_left,
                        discourage_upgradable_pubkeytype: state.discourage_upgradable_pubkeytype,
                    },
                    outcome: FragmentOutcome::CondApplied {
                        popped_operand: t.popped_operand,
                    },
                }),
                Err(e) => Err(FragmentError::Cond(e)),
            }
        }
        FragmentOp::DecodeNum4 { operand } => {
            if !cond_stack_is_executing(state.cond_stack) {
                Ok(FragmentStep {
                    next: state,
                    outcome: FragmentOutcome::InactiveSkipped,
                })
            } else {
                match decode_script_num_4(operand) {
                    Ok(v) => Ok(FragmentStep {
                        next: state,
                        outcome: FragmentOutcome::Num4Decoded(v),
                    }),
                    Err(e) => Err(FragmentError::Num4(e)),
                }
            }
        }
        FragmentOp::TapscriptCheckSig { sig, pubkey } => {
            if !cond_stack_is_executing(state.cond_stack) {
                Ok(FragmentStep {
                    next: state,
                    outcome: FragmentOutcome::InactiveSkipped,
                })
            } else {
                match state.version {
                    ScriptVersion::Tapscript => match step_tapscript_sigop(
                        sig,
                        pubkey,
                        state.validation_weight_left,
                        state.discourage_upgradable_pubkeytype,
                    ) {
                        Ok(t) => Ok(FragmentStep {
                            next: FragmentState {
                                cond_stack: state.cond_stack,
                                version: state.version,
                                require_minimal_if: state.require_minimal_if,
                                validation_weight_left: t.validation_weight_left,
                                discourage_upgradable_pubkeytype: state
                                    .discourage_upgradable_pubkeytype,
                            },
                            outcome: FragmentOutcome::TapscriptSigop(t.outcome),
                        }),
                        Err(e) => Err(FragmentError::TapscriptSigop(e)),
                    },
                    ScriptVersion::Base | ScriptVersion::WitnessV0 => {
                        Err(FragmentError::OutsideFragmentVersion)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_nested_if_else_endif_and_underflow() {
        let cs = cond_stack_empty();
        assert_eq!(finish_conditionals(cs), Ok(()));
        assert_eq!(
            step_conditional(cs, ScriptVersion::Tapscript, false, CondOp::Else, None),
            Err(CondError::CondStackUnderflow)
        );
        assert_eq!(
            step_conditional(cs, ScriptVersion::Tapscript, false, CondOp::EndIf, None),
            Err(CondError::CondStackUnderflow)
        );
        assert_eq!(
            step_conditional(cs, ScriptVersion::Tapscript, false, CondOp::If, None),
            Err(CondError::MissingOperand)
        );

        // Outer IF(false) -> inactive
        let t1 = step_conditional(cs, ScriptVersion::Tapscript, false, CondOp::If, Some(&[]))
            .expect("active IF with empty false operand");
        assert!(t1.popped_operand);
        assert!(!cond_stack_is_executing(t1.next));
        assert_eq!(
            finish_conditionals(t1.next),
            Err(CondError::UnclosedConditional)
        );

        // Nested IF inside inactive branch ignores missing/non-minimal operand and does not pop
        let t2 = step_conditional(t1.next, ScriptVersion::Tapscript, false, CondOp::If, None)
            .expect("inactive nested IF");
        assert!(!t2.popped_operand);
        assert!(!cond_stack_is_executing(t2.next));

        // Nested ELSE inside inactive outer branch must remain inactive
        let t3 = step_conditional(t2.next, ScriptVersion::Tapscript, false, CondOp::Else, None)
            .expect("inactive nested ELSE");
        assert!(!cond_stack_is_executing(t3.next));

        // Close nested IF, then outer ELSE activates execution; second ELSE toggles back inactive
        let t4 = step_conditional(
            t3.next,
            ScriptVersion::Tapscript,
            false,
            CondOp::EndIf,
            None,
        )
        .expect("close nested IF");
        assert!(!cond_stack_is_executing(t4.next));

        let t5 = step_conditional(t4.next, ScriptVersion::Tapscript, false, CondOp::Else, None)
            .expect("outer ELSE activates");
        assert!(cond_stack_is_executing(t5.next));

        let t6 = step_conditional(t5.next, ScriptVersion::Tapscript, false, CondOp::Else, None)
            .expect("second ELSE allowed in Bitcoin Script");
        assert!(!cond_stack_is_executing(t6.next));

        let t7 = step_conditional(
            t6.next,
            ScriptVersion::Tapscript,
            false,
            CondOp::EndIf,
            None,
        )
        .expect("outer ENDIF");
        assert!(cond_stack_is_executing(t7.next));
        assert_eq!(finish_conditionals(t7.next), Ok(()));

        // Extra ENDIF underflows
        assert_eq!(
            step_conditional(
                t7.next,
                ScriptVersion::Tapscript,
                false,
                CondOp::EndIf,
                None
            ),
            Err(CondError::CondStackUnderflow)
        );
    }

    #[test]
    fn conditional_minimal_if_version_rules_and_cast_to_bool() {
        let cs = cond_stack_empty();

        // Non-minimal true [0x02] and negative zero [0x80]
        assert_eq!(
            step_conditional(
                cs,
                ScriptVersion::Tapscript,
                false,
                CondOp::If,
                Some(&[0x02])
            ),
            Err(CondError::TapscriptNonMinimalIf)
        );
        assert_eq!(
            step_conditional(
                cs,
                ScriptVersion::WitnessV0,
                true,
                CondOp::If,
                Some(&[0x02])
            ),
            Err(CondError::NonMinimalIf)
        );
        // WITNESS_V0 without flag accepts [0x02] as true and [0x80] as false
        let w0_true = step_conditional(
            cs,
            ScriptVersion::WitnessV0,
            false,
            CondOp::If,
            Some(&[0x02]),
        )
        .expect("WITNESS_V0 without MINIMALIF");
        assert!(cond_stack_is_executing(w0_true.next));

        // BASE ignores require_minimal_if even when set
        let base_neg_zero = step_conditional(
            cs,
            ScriptVersion::Base,
            true,
            CondOp::NotIf,
            Some(&[0x00, 0x80]),
        )
        .expect("BASE ignores MINIMALIF");
        assert!(cond_stack_is_executing(base_neg_zero.next));

        // CastToBool vectors including negative zero vs +128/-128 and element size bound
        assert_eq!(cast_to_bool(&[]), Ok(false));
        assert_eq!(cast_to_bool(&[0x00, 0x00]), Ok(false));
        assert_eq!(cast_to_bool(&[0x80]), Ok(false));
        assert_eq!(cast_to_bool(&[0x00, 0x80]), Ok(false));
        assert_eq!(cast_to_bool(&[0x80, 0x00]), Ok(true));
        assert_eq!(cast_to_bool(&[0x80, 0x80]), Ok(true));
        assert_eq!(cast_to_bool(&[0x01, 0x80]), Ok(true));
        let oversized = [0u8; MAX_SCRIPT_ELEMENT_SIZE + 1];
        assert_eq!(cast_to_bool(&oversized), Err(CondError::OperandTooLarge));

        // Checked depth overflow guard
        let full = ConditionStack {
            depth: MAX_COND_STACK_DEPTH,
            first_false_pos: COND_STACK_NO_FALSE,
        };
        assert_eq!(
            step_conditional(
                full,
                ScriptVersion::Tapscript,
                false,
                CondOp::If,
                Some(&[0x01])
            ),
            Err(CondError::CondStackOverflow)
        );
    }

    #[test]
    fn script_num_4_minimal_positive_negative_and_errors() {
        assert_eq!(
            decode_script_num_4(None),
            Err(ScriptNumError::MissingOperand)
        );

        let valid_vectors: &[(&[u8], i64)] = &[
            (&[], 0),
            (&[0x01], 1),
            (&[0x81], -1),
            (&[0x7f], 127),
            (&[0xff], -127),
            (&[0x80, 0x00], 128),
            (&[0x80, 0x80], -128),
            (&[0xff, 0x00], 255),
            (&[0xff, 0x80], -255),
            (&[0x00, 0x01], 256),
            (&[0x00, 0x81], -256),
            (&[0xff, 0x7f], 32_767),
            (&[0xff, 0xff], -32_767),
            (&[0x00, 0x80, 0x00], 32_768),
            (&[0x00, 0x80, 0x80], -32_768),
            (&[0xff, 0xff, 0x7f], 8_388_607),
            (&[0xff, 0xff, 0xff], -8_388_607),
            (&[0x00, 0x00, 0x80, 0x00], 8_388_608),
            (&[0x00, 0x00, 0x80, 0x80], -8_388_608),
            (&[0xff, 0xff, 0xff, 0x7f], MAX_SCRIPT_NUM_4),
            (&[0xff, 0xff, 0xff, 0xff], MIN_SCRIPT_NUM_4),
        ];
        for &(bytes, expected) in valid_vectors {
            assert_eq!(decode_script_num_4(Some(bytes)), Ok(expected));
            let enc = encode_script_num_4(expected).expect("in-range encode");
            assert_eq!(&enc.bytes[..enc.len as usize], bytes);
            for &pad in &enc.bytes[enc.len as usize..] {
                assert_eq!(pad, 0);
            }
        }

        // Non-minimal encodings (length <= 4)
        let non_minimal_vectors: &[&[u8]] = &[
            &[0x00],
            &[0x80],
            &[0x00, 0x00],
            &[0x00, 0x80],
            &[0x01, 0x00],
            &[0x7f, 0x00],
            &[0x7f, 0x80],
            &[0xff, 0x7f, 0x00],
            &[0xff, 0xff, 0x7f, 0x80],
        ];
        for &bytes in non_minimal_vectors {
            assert_eq!(
                decode_script_num_4(Some(bytes)),
                Err(ScriptNumError::NonMinimal)
            );
        }

        // 5-byte encodings fail Overflow (checked before minimality)
        assert_eq!(
            decode_script_num_4(Some(&[0x00, 0x00, 0x00, 0x80, 0x80])),
            Err(ScriptNumError::Overflow)
        );
        assert_eq!(
            decode_script_num_4(Some(&[0x00, 0x00, 0x00, 0x00, 0x00])),
            Err(ScriptNumError::Overflow)
        );
        assert_eq!(
            encode_script_num_4(MAX_SCRIPT_NUM_4 + 1),
            Err(ScriptNumError::Overflow)
        );
        assert_eq!(
            encode_script_num_4(MIN_SCRIPT_NUM_4 - 1),
            Err(ScriptNumError::Overflow)
        );
        assert_eq!(encode_script_num_4(i64::MIN), Err(ScriptNumError::Overflow));
    }

    #[test]
    fn tapscript_sigop_budget_50_and_key_sig_distinctions() {
        let pk32 = [0x11u8; 32];
        let pk33 = [0x22u8; 33];
        let sig64 = [0xaa; 64];

        // Missing stack operands
        assert_eq!(
            step_tapscript_sigop(None, Some(&pk32), Some(50), false),
            Err(TapscriptSigopError::MissingOperand)
        );
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), None, Some(50), false),
            Err(TapscriptSigopError::MissingOperand)
        );

        // Missing validation weight: fails for non-empty sig, allowed for empty sig
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk32), None, false),
            Err(TapscriptSigopError::MissingValidationWeight)
        );
        assert_eq!(
            step_tapscript_sigop(Some(&[]), Some(&pk32), None, false),
            Ok(TapscriptSigopTransition {
                validation_weight_left: None,
                outcome: TapscriptSigopOutcome::EmptySigFalse,
            })
        );

        // Exact budget boundary at 50 vs 49 (regression vector for the selected `<` -> `<=` mutation)
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk32), Some(50), false),
            Ok(TapscriptSigopTransition {
                validation_weight_left: Some(0),
                outcome: TapscriptSigopOutcome::VerifySchnorr,
            })
        );
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk32), Some(49), false),
            Err(TapscriptSigopError::ValidationWeightExceeded)
        );
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk32), Some(i64::MIN), false),
            Err(TapscriptSigopError::ValidationWeightExceeded)
        );

        // Budget is charged BEFORE empty-key or unknown-key inspection
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&[]), Some(49), false),
            Err(TapscriptSigopError::ValidationWeightExceeded)
        );
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk33), Some(49), true),
            Err(TapscriptSigopError::ValidationWeightExceeded)
        );

        // Empty pubkey fails even with empty signature (and with sufficient budget on non-empty sig)
        assert_eq!(
            step_tapscript_sigop(Some(&[]), Some(&[]), Some(0), false),
            Err(TapscriptSigopError::EmptyPubkey)
        );
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&[]), Some(50), false),
            Err(TapscriptSigopError::EmptyPubkey)
        );

        // Empty signature with 32-byte key consumes zero budget
        assert_eq!(
            step_tapscript_sigop(Some(&[]), Some(&pk32), Some(0), false),
            Ok(TapscriptSigopTransition {
                validation_weight_left: Some(0),
                outcome: TapscriptSigopOutcome::EmptySigFalse,
            })
        );

        // Unknown upgradable key: consensus accepts (debiting 50 iff non-empty sig); policy discourages
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk33), Some(50), false),
            Ok(TapscriptSigopTransition {
                validation_weight_left: Some(0),
                outcome: TapscriptSigopOutcome::UnknownKeyTrue,
            })
        );
        assert_eq!(
            step_tapscript_sigop(Some(&sig64), Some(&pk33), Some(50), true),
            Err(TapscriptSigopError::DiscourageUpgradablePubkeyType)
        );
        assert_eq!(
            step_tapscript_sigop(Some(&[]), Some(&pk33), Some(10), false),
            Ok(TapscriptSigopTransition {
                validation_weight_left: Some(10),
                outcome: TapscriptSigopOutcome::UnknownKeyEmptySigFalse,
            })
        );
        assert_eq!(
            step_tapscript_sigop(Some(&[]), Some(&pk33), Some(10), true),
            Err(TapscriptSigopError::DiscourageUpgradablePubkeyType)
        );
    }

    #[test]
    fn partial_interpreter_fragment_gates_inactive_branch() {
        let pk32 = [0x33u8; 32];
        let sig64 = [0xbb; 64];
        let s0 = FragmentState {
            cond_stack: cond_stack_empty(),
            version: ScriptVersion::Tapscript,
            require_minimal_if: false,
            validation_weight_left: Some(50),
            discourage_upgradable_pubkeytype: false,
        };

        // Enter false branch: inactive sigop & non-minimal num decode are skipped without debit/error
        let s1 = step_fragment(
            s0,
            FragmentOp::Cond {
                op: CondOp::If,
                top_operand: Some(&[]),
            },
        )
        .expect("enter false branch");
        assert_eq!(
            s1.outcome,
            FragmentOutcome::CondApplied {
                popped_operand: true
            }
        );

        let s2 = step_fragment(
            s1.next,
            FragmentOp::TapscriptCheckSig {
                sig: Some(&sig64),
                pubkey: Some(&[]),
            },
        )
        .expect("inactive sigop skipped");
        assert_eq!(s2.outcome, FragmentOutcome::InactiveSkipped);
        assert_eq!(s2.next.validation_weight_left, Some(50));

        let s3 = step_fragment(
            s2.next,
            FragmentOp::DecodeNum4 {
                operand: Some(&[0x80]),
            },
        )
        .expect("inactive non-minimal num skipped");
        assert_eq!(s3.outcome, FragmentOutcome::InactiveSkipped);

        // ELSE activates branch: decode -128, debit 50 for Schnorr verify, close ENDIF
        let s4 = step_fragment(
            s3.next,
            FragmentOp::Cond {
                op: CondOp::Else,
                top_operand: None,
            },
        )
        .expect("ELSE activates");

        let s5 = step_fragment(
            s4.next,
            FragmentOp::DecodeNum4 {
                operand: Some(&[0x80, 0x80]),
            },
        )
        .expect("active decode -128");
        assert_eq!(s5.outcome, FragmentOutcome::Num4Decoded(-128));

        let s6 = step_fragment(
            s5.next,
            FragmentOp::TapscriptCheckSig {
                sig: Some(&sig64),
                pubkey: Some(&pk32),
            },
        )
        .expect("active Tapscript sigop debits 50");
        assert_eq!(
            s6.outcome,
            FragmentOutcome::TapscriptSigop(TapscriptSigopOutcome::VerifySchnorr)
        );
        assert_eq!(s6.next.validation_weight_left, Some(0));

        let s7 = step_fragment(
            s6.next,
            FragmentOp::Cond {
                op: CondOp::EndIf,
                top_operand: None,
            },
        )
        .expect("ENDIF closes");
        assert_eq!(finish_conditionals(s7.next.cond_stack), Ok(()));

        // Active TapscriptCheckSig outside Tapscript version is outside this fragment
        let base_state = FragmentState {
            version: ScriptVersion::Base,
            ..s0
        };
        assert_eq!(
            step_fragment(
                base_state,
                FragmentOp::TapscriptCheckSig {
                    sig: Some(&sig64),
                    pubkey: Some(&pk32),
                },
            ),
            Err(FragmentError::OutsideFragmentVersion)
        );
    }
}
