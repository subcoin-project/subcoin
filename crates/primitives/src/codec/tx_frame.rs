#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use crate::compact::{self, CompactSizeError};

// Bitcoin Core v31.0 MAX_BLOCK_SERIALIZED_SIZE bounds both transactions and blocks.
pub const MAX_WIRE_BYTES: usize = 4_000_000;
// Skip the version, marker and flags when hashing the stripped transaction body.
pub const EXTENDED_BODY_START: usize = 6;

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum TxFrameError {
    Oversized,
    Truncated,
    Compact(CompactSizeError),
    SuperfluousWitness,
    UnknownFlags,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum TxFrameKind {
    Legacy { in_count: u64 },
    EmptyLegacy,
    Extended { flags: u8, in_count: u64 },
}

#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub struct TxPrefix {
    pub version: u32,
    pub kind: TxFrameKind,
    pub next_offset: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

// DEC-04. A zero input count is a marker only in witness-aware mode.
pub open spec fn decode_prefix_spec(raw: Seq<u8>, allow_witness: bool) -> Result<TxPrefix, TxFrameError> {
    if raw.len() > 4_000_000 {
        Err(TxFrameError::Oversized)
    } else if raw.len() < 4 {
        Err(TxFrameError::Truncated)
    } else {
        let version = compact::le_u32_spec(raw, 0) as u32;
        match compact::decode_spec(raw.subrange(4, raw.len() as int), compact::MAX_SIZE) {
            Err(e) => Err(TxFrameError::Compact(e)),
            Ok(d) => if !allow_witness || d.value != 0 {
                Ok(TxPrefix {
                    version,
                    kind: TxFrameKind::Legacy { in_count: d.value },
                    next_offset: (4 + d.consumed as int) as usize,
                })
            } else if raw.len() < 6 {
                Err(TxFrameError::Truncated)
            } else if raw[5] == 0 {
                Ok(TxPrefix { version, kind: TxFrameKind::EmptyLegacy, next_offset: 6 })
            } else {
                match compact::decode_spec(raw.subrange(6, raw.len() as int), compact::MAX_SIZE) {
                    Err(e) => Err(TxFrameError::Compact(e)),
                    Ok(n) => Ok(TxPrefix {
                        version,
                        kind: TxFrameKind::Extended { flags: raw[5], in_count: n.value },
                        next_offset: (6 + n.consumed as int) as usize,
                    }),
                }
            },
        }
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result == decode_prefix_spec(raw@, allow_witness),
        match result {
            Ok(p) => p.next_offset <= raw@.len() && p.version as int == compact::le_u32_spec(raw@, 0)
                && match p.kind {
                    TxFrameKind::Legacy { in_count } => in_count <= compact::MAX_SIZE
                        && p.next_offset as int == 4 + compact::encoded_len_spec(in_count)
                        && (!allow_witness || in_count > 0),
                    TxFrameKind::EmptyLegacy => allow_witness && raw@[4] == 0 && raw@[5] == 0
                        && p.next_offset == 6,
                    TxFrameKind::Extended { flags, in_count } => allow_witness && flags != 0
                        && in_count <= compact::MAX_SIZE && raw@[4] == 0 && raw@[5] == flags
                        && p.next_offset as int == 6 + compact::encoded_len_spec(in_count),
                },
            Err(_) => true,
        },
))]
pub fn decode_prefix(raw: &[u8], allow_witness: bool) -> Result<TxPrefix, TxFrameError> {
    if raw.len() > MAX_WIRE_BYTES {
        return Err(TxFrameError::Oversized);
    }
    if raw.len() < 4 {
        return Err(TxFrameError::Truncated);
    }
    let version = (raw[0] as u32)
        + (raw[1] as u32) * 256
        + (raw[2] as u32) * 65_536
        + (raw[3] as u32) * 16_777_216;
    let first_in = match compact::decode(raw.split_at(4).1, compact::MAX_SIZE) {
        Ok(d) => d,
        Err(e) => return Err(TxFrameError::Compact(e)),
    };
    if allow_witness && first_in.value == 0 {
        if raw.len() < 6 {
            return Err(TxFrameError::Truncated);
        }
        let flags = raw[5];
        if flags == 0 {
            Ok(TxPrefix {
                version,
                kind: TxFrameKind::EmptyLegacy,
                next_offset: 6,
            })
        } else {
            let in_dec =
                match compact::decode(raw.split_at(EXTENDED_BODY_START).1, compact::MAX_SIZE) {
                    Ok(d) => d,
                    Err(e) => return Err(TxFrameError::Compact(e)),
                };
            Ok(TxPrefix {
                version,
                kind: TxFrameKind::Extended {
                    flags,
                    in_count: in_dec.value,
                },
                next_offset: EXTENDED_BODY_START + in_dec.consumed,
            })
        }
    } else {
        Ok(TxPrefix {
            version,
            kind: TxFrameKind::Legacy {
                in_count: first_in.value,
            },
            next_offset: 4 + first_in.consumed,
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result <==> flags % 2u8 != 0,
))]
pub fn expects_witness(flags: u8) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! { assert(((flags & 1u8) != 0u8) <==> (flags % 2u8 != 0u8)) by (bit_vector); }
    flags & 1 != 0
}

// DEC-05. Read the body and any requested stacks before checking unknown bits.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        (result == Ok(())) <==> (flags == 0 || (flags == 1 && has_witness)),
        (result == Err(TxFrameError::SuperfluousWitness)) <==> (flags % 2u8 != 0 && !has_witness),
        (result == Err(TxFrameError::UnknownFlags)) <==> (flags > 1 && (flags % 2u8 == 0 || has_witness)),
))]
pub fn validate_flags(flags: u8, has_witness: bool) -> Result<(), TxFrameError> {
    if expects_witness(flags) && !has_witness {
        Err(TxFrameError::SuperfluousWitness)
    } else if flags > 1 {
        Err(TxFrameError::UnknownFlags)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_depends_on_mode_and_extended_count_precedes_flag_errors() {
        let raw = [2, 0, 0, 0, 0, 3, 0xfd, 0xfd, 0];
        let stripped = decode_prefix(&raw, false).unwrap();
        assert_eq!(stripped.kind, TxFrameKind::Legacy { in_count: 0 });
        assert_eq!(stripped.next_offset, 5);
        let ext = decode_prefix(&raw, true).unwrap();
        assert_eq!(
            ext.kind,
            TxFrameKind::Extended {
                flags: 3,
                in_count: 253
            }
        );
        assert_eq!(ext.next_offset, 9);
        assert_eq!(
            decode_prefix(&raw[..8], true),
            Err(TxFrameError::Compact(CompactSizeError::Truncated))
        );
    }

    #[test]
    fn witness_stack_and_unknown_flag_order() {
        for flags in 0u8..=255 {
            let expects = flags & 1 != 0;
            assert_eq!(expects_witness(flags), expects);
            for present in [false, true] {
                let expected = if expects && !present {
                    Err(TxFrameError::SuperfluousWitness)
                } else if flags & 0xfe != 0 {
                    Err(TxFrameError::UnknownFlags)
                } else {
                    Ok(())
                };
                assert_eq!(validate_flags(flags, present), expected);
            }
        }
    }
}
