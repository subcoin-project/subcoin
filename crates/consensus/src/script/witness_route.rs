//! Pure witness version, program-length, nesting, and flag routing leaf.
//!
//! Pin: Bitcoin Core v31.0 (`6574cb40869b96b9ffc79c19dc8f4e467d60f321`),
//! mainnet and default regtest. No witness stack inspection or hashing.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Hash))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nesting {
    Bare,
    P2sh,
}

#[cfg_attr(not(verus_keep_ghost), derive(Hash))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub p2sh: bool,
    pub witness: bool,
    pub taproot: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramKind {
    V0KeyHash,
    V0ScriptHash,
    V0WrongLength,
    V1Taproot,
    V1PayToAnchor,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramRoute {
    V0KeyHash,
    V0ScriptHash,
    V0WrongLength,
    TaprootActive,
    TaprootUnactivated,
    PayToAnchor,
    UnknownVersion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramDispatch {
    WitnessRequiresP2sh,
    WitnessDisabled,
    Route(ProgramRoute),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptRoute {
    WitnessRequiresP2sh,
    P2shDisabled,
    UnresolvedP2sh,
    WitnessDisabled,
    NonWitness,
    Witness { version: u8, route: ProgramRoute },
}

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn spec_decode_version_opcode(op: u8) -> Option<u8> {
    if op == 0x00u8 {
        Some(0u8)
    } else if 0x51u8 <= op && op <= 0x60u8 {
        Some((op - 0x50u8) as u8)
    } else {
        None
    }
}

pub open spec fn spec_encode_version_opcode(version: u8) -> Option<u8> {
    if version == 0u8 {
        Some(0x00u8)
    } else if version <= 16u8 {
        Some((version + 0x50u8) as u8)
    } else {
        None
    }
}

pub open spec fn spec_is_p2sh(s: Seq<u8>) -> bool {
    s.len() == 23 && s[0] == 0xa9u8 && s[1] == 0x14u8 && s[22] == 0x87u8
}

pub open spec fn spec_decode_witness_script(s: Seq<u8>) -> Option<u8> {
    if 4 <= s.len() && s.len() <= 42 && (s[1] as int) == s.len() - 2 {
        spec_decode_version_opcode(s[0])
    } else {
        None
    }
}

pub open spec fn spec_classify_at(
    version: u8,
    bytes: Seq<u8>,
    offset: int,
    nesting: Nesting,
) -> ProgramKind {
    if offset < 0 || offset > bytes.len() {
        ProgramKind::Unknown
    } else {
        let len = bytes.len() - offset;
        if version == 0u8 {
            if len == 20 {
                ProgramKind::V0KeyHash
            } else if len == 32 {
                ProgramKind::V0ScriptHash
            } else {
                ProgramKind::V0WrongLength
            }
        } else if version == 1u8 {
            match nesting {
                Nesting::Bare => {
                    if len == 32 {
                        ProgramKind::V1Taproot
                    } else if len == 2 && bytes[offset] == 0x4eu8 && bytes[offset + 1] == 0x73u8 {
                        ProgramKind::V1PayToAnchor
                    } else {
                        ProgramKind::Unknown
                    }
                }
                Nesting::P2sh => ProgramKind::Unknown,
            }
        } else {
            ProgramKind::Unknown
        }
    }
}

pub open spec fn spec_classify_program(version: u8, prog: Seq<u8>, nesting: Nesting) -> ProgramKind {
    spec_classify_at(version, prog, 0, nesting)
}

pub open spec fn spec_dispatch_kind(kind: ProgramKind, taproot: bool) -> ProgramRoute {
    match kind {
        ProgramKind::V0KeyHash => ProgramRoute::V0KeyHash,
        ProgramKind::V0ScriptHash => ProgramRoute::V0ScriptHash,
        ProgramKind::V0WrongLength => ProgramRoute::V0WrongLength,
        ProgramKind::V1Taproot => {
            if taproot { ProgramRoute::TaprootActive } else { ProgramRoute::TaprootUnactivated }
        }
        ProgramKind::V1PayToAnchor => ProgramRoute::PayToAnchor,
        ProgramKind::Unknown => ProgramRoute::UnknownVersion,
    }
}

pub open spec fn spec_route_program(
    version: u8,
    prog: Seq<u8>,
    nesting: Nesting,
    flags: Flags,
) -> ProgramDispatch {
    if flags.witness && !flags.p2sh {
        ProgramDispatch::WitnessRequiresP2sh
    } else if !flags.witness {
        ProgramDispatch::WitnessDisabled
    } else {
        ProgramDispatch::Route(spec_dispatch_kind(
            spec_classify_program(version, prog, nesting),
            flags.taproot,
        ))
    }
}

pub open spec fn spec_route_script(s: Seq<u8>, nesting: Nesting, flags: Flags) -> ScriptRoute {
    if flags.witness && !flags.p2sh {
        ScriptRoute::WitnessRequiresP2sh
    } else if nesting == Nesting::P2sh && !flags.p2sh {
        ScriptRoute::P2shDisabled
    } else if nesting == Nesting::Bare && flags.p2sh && spec_is_p2sh(s) {
        ScriptRoute::UnresolvedP2sh
    } else if !flags.witness {
        ScriptRoute::WitnessDisabled
    } else {
        match spec_decode_witness_script(s) {
            Some(version) => ScriptRoute::Witness {
                version,
                route: spec_dispatch_kind(spec_classify_at(version, s, 2, nesting), flags.taproot),
            },
            None => ScriptRoute::NonWitness,
        }
    }
}

pub proof fn lemma_version_opcode_partition(op: u8, version: u8)
    ensures
        (spec_decode_version_opcode(op) == Some(0u8)) <==> (op == 0x00u8),
        (match spec_decode_version_opcode(op) { Some(v) => 1u8 <= v && v <= 16u8, None => false })
            <==> (0x51u8 <= op && op <= 0x60u8),
        spec_decode_version_opcode(op).is_none() <==> ((0x01u8 <= op && op <= 0x50u8) || op >= 0x61u8),
        match spec_decode_version_opcode(op) {
            Some(v) => spec_encode_version_opcode(v) == Some(op),
            None => true,
        },
        spec_encode_version_opcode(version).is_some() <==> (version <= 16u8),
        match spec_encode_version_opcode(version) {
            Some(encoded) => spec_decode_version_opcode(encoded) == Some(version),
            None => true,
        },
{
}

pub proof fn lemma_decode_script_and_p2sh_disjoint(s: Seq<u8>)
    ensures
        spec_decode_witness_script(s).is_some()
            <==> (4 <= s.len() && s.len() <= 42 && (s[1] as int) == s.len() - 2
                && (s[0] == 0x00u8 || (0x51u8 <= s[0] && s[0] <= 0x60u8))),
        spec_is_p2sh(s) ==> spec_decode_witness_script(s).is_none(),
{
}

pub proof fn lemma_classify_program_partition(version: u8, prog: Seq<u8>, nesting: Nesting)
    requires
        version <= 16u8,
        2 <= prog.len() && prog.len() <= 40,
    ensures
        (spec_classify_program(version, prog, nesting) == ProgramKind::V0KeyHash)
            <==> (version == 0u8 && prog.len() == 20),
        (spec_classify_program(version, prog, nesting) == ProgramKind::V0ScriptHash)
            <==> (version == 0u8 && prog.len() == 32),
        (spec_classify_program(version, prog, nesting) == ProgramKind::V0WrongLength)
            <==> (version == 0u8 && prog.len() != 20 && prog.len() != 32),
        (spec_classify_program(version, prog, nesting) == ProgramKind::V1Taproot)
            <==> (version == 1u8 && nesting == Nesting::Bare && prog.len() == 32),
        (spec_classify_program(version, prog, nesting) == ProgramKind::V1PayToAnchor)
            <==> (version == 1u8 && nesting == Nesting::Bare && prog.len() == 2
                && prog[0] == 0x4eu8 && prog[1] == 0x73u8),
        (spec_classify_program(version, prog, nesting) == ProgramKind::Unknown)
            <==> ((version == 1u8 && nesting == Nesting::P2sh)
                || (version == 1u8 && nesting == Nesting::Bare && prog.len() != 32
                    && !(prog.len() == 2 && prog[0] == 0x4eu8 && prog[1] == 0x73u8))
                || (2u8 <= version && version <= 16u8)),
{
}

pub proof fn lemma_route_program_partition(
    version: u8,
    prog: Seq<u8>,
    nesting: Nesting,
    flags: Flags,
)
    ensures
        (spec_route_program(version, prog, nesting, flags) == ProgramDispatch::WitnessRequiresP2sh)
            <==> (flags.witness && !flags.p2sh),
        (spec_route_program(version, prog, nesting, flags) == ProgramDispatch::WitnessDisabled)
            <==> !flags.witness,
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::V0KeyHash))
            <==> (flags.p2sh && flags.witness
                && spec_classify_program(version, prog, nesting) == ProgramKind::V0KeyHash),
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::V0ScriptHash))
            <==> (flags.p2sh && flags.witness
                && spec_classify_program(version, prog, nesting) == ProgramKind::V0ScriptHash),
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::V0WrongLength))
            <==> (flags.p2sh && flags.witness
                && spec_classify_program(version, prog, nesting) == ProgramKind::V0WrongLength),
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::TaprootActive))
            <==> (flags.p2sh && flags.witness && flags.taproot
                && spec_classify_program(version, prog, nesting) == ProgramKind::V1Taproot),
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::TaprootUnactivated))
            <==> (flags.p2sh && flags.witness && !flags.taproot
                && spec_classify_program(version, prog, nesting) == ProgramKind::V1Taproot),
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::PayToAnchor))
            <==> (flags.p2sh && flags.witness
                && spec_classify_program(version, prog, nesting) == ProgramKind::V1PayToAnchor),
        (spec_route_program(version, prog, nesting, flags)
            == ProgramDispatch::Route(ProgramRoute::UnknownVersion))
            <==> (flags.p2sh && flags.witness
                && spec_classify_program(version, prog, nesting) == ProgramKind::Unknown),
{
}

pub proof fn lemma_route_script_partition(s: Seq<u8>, nesting: Nesting, flags: Flags)
    ensures
        (spec_route_script(s, nesting, flags) == ScriptRoute::WitnessRequiresP2sh)
            <==> (flags.witness && !flags.p2sh),
        (spec_route_script(s, nesting, flags) == ScriptRoute::P2shDisabled)
            <==> (!flags.p2sh && !flags.witness && nesting == Nesting::P2sh),
        (spec_route_script(s, nesting, flags) == ScriptRoute::UnresolvedP2sh)
            <==> (flags.p2sh && nesting == Nesting::Bare && spec_is_p2sh(s)),
        (spec_route_script(s, nesting, flags) == ScriptRoute::WitnessDisabled)
            <==> (!flags.witness
                && ((nesting == Nesting::Bare && !(flags.p2sh && spec_is_p2sh(s)))
                    || (nesting == Nesting::P2sh && flags.p2sh))),
        (spec_route_script(s, nesting, flags) == ScriptRoute::NonWitness)
            <==> (flags.p2sh && flags.witness && !(nesting == Nesting::Bare && spec_is_p2sh(s))
                && spec_decode_witness_script(s).is_none()),
        match spec_decode_witness_script(s) {
            Some(v) => (flags.p2sh && flags.witness) ==> (
                spec_route_script(s, nesting, flags) == ScriptRoute::Witness {
                    version: v,
                    route: spec_dispatch_kind(
                        spec_classify_program(v, s.subrange(2, s.len() as int), nesting),
                        flags.taproot,
                    ),
                }
            ),
            None => true,
        },
        match spec_route_script(s, nesting, flags) {
            ScriptRoute::Witness { version, route } =>
                flags.p2sh && flags.witness
                    && spec_decode_witness_script(s) == Some(version)
                    && version <= 16u8
                    && route == spec_dispatch_kind(
                        spec_classify_program(version, s.subrange(2, s.len() as int), nesting),
                        flags.taproot,
                    ),
            _ => true,
        },
{
    if 4 <= s.len() {
        let prog = s.subrange(2, s.len() as int);
        assert(prog.len() == s.len() - 2);
        if s.len() == 4 {
            assert(prog[0] == s[2] && prog[1] == s[3]);
        }
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_decode_version_opcode(opcode),
        match result { Some(v) => v <= 16u8, None => true },
))]
pub fn decode_version_opcode(opcode: u8) -> Option<u8> {
    match opcode {
        0x00 => Some(0),
        0x51..=0x60 => Some(opcode - 0x50),
        _ => None,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_encode_version_opcode(version),
))]
pub fn encode_version_opcode(version: u8) -> Option<u8> {
    if version == 0 {
        Some(0x00)
    } else if version <= 16 {
        Some(version + 0x50)
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_is_p2sh(script@),
))]
pub fn is_p2sh(script: &[u8]) -> bool {
    script.len() == 23 && script[0] == 0xa9 && script[1] == 0x14 && script[22] == 0x87
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_decode_witness_script(script@),
        match result { Some(v) => v <= 16u8, None => true },
))]
pub fn decode_witness_script(script: &[u8]) -> Option<u8> {
    let len = script.len();
    if !matches!(len, 4..=42) {
        return None;
    }
    if (script[1] as usize) != len - 2 {
        return None;
    }
    decode_version_opcode(script[0])
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_classify_at(version, bytes@, offset as int, nesting),
))]
fn classify_at(version: u8, bytes: &[u8], offset: usize, nesting: Nesting) -> ProgramKind {
    if offset > bytes.len() {
        return ProgramKind::Unknown;
    }
    let len = bytes.len() - offset;
    match version {
        0 => match len {
            20 => ProgramKind::V0KeyHash,
            32 => ProgramKind::V0ScriptHash,
            _ => ProgramKind::V0WrongLength,
        },
        1 => match nesting {
            Nesting::Bare => {
                if len == 32 {
                    ProgramKind::V1Taproot
                } else if len == 2 && bytes[offset] == 0x4e && bytes[offset + 1] == 0x73 {
                    ProgramKind::V1PayToAnchor
                } else {
                    ProgramKind::Unknown
                }
            }
            Nesting::P2sh => ProgramKind::Unknown,
        },
        _ => ProgramKind::Unknown,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_classify_program(version, program@, nesting),
))]
pub fn classify_program(version: u8, program: &[u8], nesting: Nesting) -> ProgramKind {
    classify_at(version, program, 0, nesting)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_dispatch_kind(kind, taproot),
))]
fn dispatch_kind(kind: ProgramKind, taproot: bool) -> ProgramRoute {
    match kind {
        ProgramKind::V0KeyHash => ProgramRoute::V0KeyHash,
        ProgramKind::V0ScriptHash => ProgramRoute::V0ScriptHash,
        ProgramKind::V0WrongLength => ProgramRoute::V0WrongLength,
        ProgramKind::V1Taproot => {
            if taproot {
                ProgramRoute::TaprootActive
            } else {
                ProgramRoute::TaprootUnactivated
            }
        }
        ProgramKind::V1PayToAnchor => ProgramRoute::PayToAnchor,
        ProgramKind::Unknown => ProgramRoute::UnknownVersion,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_route_program(version, program@, nesting, flags),
))]
pub fn route_program(
    version: u8,
    program: &[u8],
    nesting: Nesting,
    flags: Flags,
) -> ProgramDispatch {
    if flags.witness && !flags.p2sh {
        return ProgramDispatch::WitnessRequiresP2sh;
    }
    if !flags.witness {
        return ProgramDispatch::WitnessDisabled;
    }
    ProgramDispatch::Route(dispatch_kind(
        classify_at(version, program, 0, nesting),
        flags.taproot,
    ))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == spec_route_script(script@, nesting, flags),
))]
pub fn route_script(script: &[u8], nesting: Nesting, flags: Flags) -> ScriptRoute {
    if flags.witness && !flags.p2sh {
        return ScriptRoute::WitnessRequiresP2sh;
    }
    match nesting {
        Nesting::P2sh => {
            if !flags.p2sh {
                return ScriptRoute::P2shDisabled;
            }
        }
        Nesting::Bare => {
            if flags.p2sh && is_p2sh(script) {
                return ScriptRoute::UnresolvedP2sh;
            }
        }
    }
    if !flags.witness {
        return ScriptRoute::WitnessDisabled;
    }
    let version = match decode_witness_script(script) {
        Some(v) => v,
        None => return ScriptRoute::NonWitness,
    };
    let route = dispatch_kind(classify_at(version, script, 2, nesting), flags.taproot);
    ScriptRoute::Witness { version, route }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_script(op: u8, payload: &[u8]) -> ([u8; 42], usize) {
        let mut buf = [0u8; 42];
        buf[0] = op;
        buf[1] = payload.len() as u8;
        buf[2..2 + payload.len()].copy_from_slice(payload);
        (buf, 2 + payload.len())
    }

    #[test]
    fn version_opcodes_and_decode_boundaries() {
        for op in 0u8..=255 {
            let expected = match op {
                0x00 => Some(0),
                0x51..=0x60 => Some(op - 0x50),
                _ => None,
            };
            assert_eq!(decode_version_opcode(op), expected);
            if let Some(v) = expected {
                assert_eq!(encode_version_opcode(v), Some(op));
            }
        }
        for v in 17u8..=255 {
            assert_eq!(encode_version_opcode(v), None);
        }

        assert_eq!(decode_witness_script(&[]), None);
        assert_eq!(decode_witness_script(&[0x00, 0x01, 0xaa]), None);
        assert_eq!(decode_witness_script(&[0x00, 0x02, 0xaa, 0xbb]), Some(0));
        let mut max = [0x42u8; 42];
        max[0] = 0x60;
        max[1] = 40;
        assert_eq!(decode_witness_script(&max), Some(16));
        let mut over = [0x42u8; 43];
        over[0] = 0x00;
        over[1] = 41;
        assert_eq!(decode_witness_script(&over), None);
        assert_eq!(decode_witness_script(&[0x00, 0x4c, 0x02, 0xaa, 0xbb]), None);
        assert_eq!(decode_witness_script(&[0x00, 0x02, 0xaa, 0xbb, 0x61]), None);
        assert_eq!(decode_witness_script(&[0x00, 0xff, 0xaa, 0xbb]), None);

        let mut p2sh = [0u8; 23];
        p2sh[0] = 0xa9;
        p2sh[1] = 0x14;
        p2sh[22] = 0x87;
        assert!(is_p2sh(&p2sh));
        assert_eq!(decode_witness_script(&p2sh), None);
        assert!(!is_p2sh(&p2sh[..22]));
        let mut bad_p2sh = p2sh;
        bad_p2sh[22] = 0x88;
        assert!(!is_p2sh(&bad_p2sh));
    }

    #[test]
    fn classify_and_flag_dispatch_matrix() {
        let active = Flags {
            p2sh: true,
            witness: true,
            taproot: true,
        };
        let no_tap = Flags {
            p2sh: true,
            witness: true,
            taproot: false,
        };
        let mut p2sh = [0u8; 23];
        p2sh[0] = 0xa9;
        p2sh[1] = 0x14;
        p2sh[22] = 0x87;

        for len in 2usize..=40 {
            let payload = [0x11u8; 40];
            let (buf, n) = make_script(0x00, &payload[..len]);
            let want = match len {
                20 => ProgramRoute::V0KeyHash,
                32 => ProgramRoute::V0ScriptHash,
                _ => ProgramRoute::V0WrongLength,
            };
            for nesting in [Nesting::Bare, Nesting::P2sh] {
                assert_eq!(
                    route_script(&buf[..n], nesting, active),
                    ScriptRoute::Witness {
                        version: 0,
                        route: want
                    }
                );
                assert_eq!(
                    route_program(0, &payload[..len], nesting, active),
                    ProgramDispatch::Route(want)
                );
            }
        }

        let (p2tr, p2tr_n) = make_script(0x51, &[0x55; 32]);
        assert_eq!(
            route_script(&p2tr[..p2tr_n], Nesting::Bare, active),
            ScriptRoute::Witness {
                version: 1,
                route: ProgramRoute::TaprootActive
            }
        );
        assert_eq!(
            route_script(&p2tr[..p2tr_n], Nesting::Bare, no_tap),
            ScriptRoute::Witness {
                version: 1,
                route: ProgramRoute::TaprootUnactivated
            }
        );
        for flags in [active, no_tap] {
            assert_eq!(
                route_script(&p2tr[..p2tr_n], Nesting::P2sh, flags),
                ScriptRoute::Witness {
                    version: 1,
                    route: ProgramRoute::UnknownVersion
                }
            );
        }

        let p2a = [0x51u8, 0x02, 0x4e, 0x73];
        for flags in [active, no_tap] {
            assert_eq!(
                route_script(&p2a, Nesting::Bare, flags),
                ScriptRoute::Witness {
                    version: 1,
                    route: ProgramRoute::PayToAnchor
                }
            );
            assert_eq!(
                route_script(&p2a, Nesting::P2sh, flags),
                ScriptRoute::Witness {
                    version: 1,
                    route: ProgramRoute::UnknownVersion
                }
            );
        }
        assert_eq!(
            classify_program(0, &[0x4e, 0x73], Nesting::Bare),
            ProgramKind::V0WrongLength
        );
        assert_eq!(
            classify_program(1, &[0x4e, 0x74], Nesting::Bare),
            ProgramKind::Unknown
        );
        assert_eq!(
            classify_program(2, &[0x4e, 0x73], Nesting::Bare),
            ProgramKind::Unknown
        );

        for p2sh_f in [false, true] {
            for witness_f in [false, true] {
                for taproot_f in [false, true] {
                    let f = Flags {
                        p2sh: p2sh_f,
                        witness: witness_f,
                        taproot: taproot_f,
                    };
                    let expect_bare_p2sh = if witness_f && !p2sh_f {
                        ScriptRoute::WitnessRequiresP2sh
                    } else if p2sh_f {
                        ScriptRoute::UnresolvedP2sh
                    } else {
                        ScriptRoute::WitnessDisabled
                    };
                    assert_eq!(route_script(&p2sh, Nesting::Bare, f), expect_bare_p2sh);

                    let expect_p2sh_legacy = if witness_f && !p2sh_f {
                        ScriptRoute::WitnessRequiresP2sh
                    } else if !p2sh_f {
                        ScriptRoute::P2shDisabled
                    } else if !witness_f {
                        ScriptRoute::WitnessDisabled
                    } else {
                        ScriptRoute::NonWitness
                    };
                    assert_eq!(route_script(&[0x51], Nesting::P2sh, f), expect_p2sh_legacy);

                    let expect_prog = if witness_f && !p2sh_f {
                        ProgramDispatch::WitnessRequiresP2sh
                    } else if !witness_f {
                        ProgramDispatch::WitnessDisabled
                    } else {
                        ProgramDispatch::Route(ProgramRoute::PayToAnchor)
                    };
                    assert_eq!(
                        route_program(1, &[0x4e, 0x73], Nesting::Bare, f),
                        expect_prog
                    );
                }
            }
        }
    }
}
