//! Verified BIP341 Taproot control block size, depth, header, and leaf routing (`no_std`, Core v31.0).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub const CONTROL_BASE_BYTES: usize = 33;
pub const CONTROL_NODE_BYTES: usize = 32;
pub const CONTROL_MAX_DEPTH: usize = 128;
pub const CONTROL_MAX_BYTES: usize = CONTROL_BASE_BYTES + CONTROL_NODE_BYTES * CONTROL_MAX_DEPTH;
pub const TAPSCRIPT_LEAF_VERSION: u8 = 0xc0;

/// Failure validating a BIP341 Taproot control block byte length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPlanError {
    WrongControlSize,
}

/// Consensus leaf routing derived from an even Taproot leaf version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(verus_keep_ghost), derive(Hash))]
pub enum LeafRoute {
    Tapscript,
    Unknown(u8),
}

/// Verified structural decode of a BIP341 Taproot script-path control block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlPlan {
    pub leaf_version: u8,
    pub key_parity: u8,
    pub path_depth: usize,
    pub leaf_route: LeafRoute,
}

/// Validates a BIP341 control block byte length and returns its Merkle path depth (`0..=128`).
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        ({
            let len: int = byte_len as int;
            let valid = 33 <= len && len <= 4_129 && (len - 33) % 32 == 0;
            match result {
                Ok(depth) => valid
                    && depth as int <= 128
                    && depth as int == (len - 33) / 32
                    && 33 + 32 * (depth as int) == len,
                Err(ControlPlanError::WrongControlSize) => !valid,
            }
        }),
))]
pub fn path_depth_for_len(byte_len: usize) -> Result<usize, ControlPlanError> {
    if !matches!(byte_len, CONTROL_BASE_BYTES..=CONTROL_MAX_BYTES) {
        return Err(ControlPlanError::WrongControlSize);
    }
    let path_bytes = byte_len - CONTROL_BASE_BYTES;
    if !path_bytes.is_multiple_of(CONTROL_NODE_BYTES) {
        return Err(ControlPlanError::WrongControlSize);
    }
    Ok(path_bytes / CONTROL_NODE_BYTES)
}

/// Extracts the tweaked output key y-parity bit (`0` or `1`) from `control[0]`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == (header as int) % 2,
        result <= 1u8,
))]
pub fn header_key_parity(header: u8) -> u8 {
    header % 2
}

/// Extracts the masked even BIP341 leaf version (`control[0] & 0xfe`) from `control[0]`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result as int == (header as int) - (header as int) % 2,
        (result as int) % 2 == 0,
        result as int + (header as int) % 2 == header as int,
        result <= 0xfeu8,
))]
pub fn header_leaf_version(header: u8) -> u8 {
    header - (header % 2)
}

/// Routes a leaf version byte to BIP342 Tapscript (`0xc0`) or an unknown leaf version.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            LeafRoute::Tapscript => leaf_version == 0xc0u8,
            LeafRoute::Unknown(v) => leaf_version != 0xc0u8 && v == leaf_version,
        },
))]
pub fn route_leaf_version(leaf_version: u8) -> LeafRoute {
    if leaf_version == TAPSCRIPT_LEAF_VERSION {
        LeafRoute::Tapscript
    } else {
        LeafRoute::Unknown(leaf_version)
    }
}

/// Validates and decodes the size, Merkle path depth, header fields, and leaf route of `bytes`.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        ({
            let len: int = bytes@.len() as int;
            let valid = 33 <= len && len <= 4_129 && (len - 33) % 32 == 0;
            match result {
                Ok(plan) => valid
                    && plan.path_depth as int <= 128
                    && plan.path_depth as int == (len - 33) / 32
                    && 33 + 32 * (plan.path_depth as int) == len
                    && plan.key_parity as int == (bytes@[0] as int) % 2 && plan.key_parity <= 1u8
                    && plan.leaf_version as int == (bytes@[0] as int) - (bytes@[0] as int) % 2
                    && (plan.leaf_version as int) % 2 == 0
                    && plan.leaf_version as int + plan.key_parity as int == bytes@[0] as int
                    && match plan.leaf_route {
                        LeafRoute::Tapscript => plan.leaf_version == 0xc0u8
                            && (bytes@[0] == 0xc0u8 || bytes@[0] == 0xc1u8),
                        LeafRoute::Unknown(v) => plan.leaf_version != 0xc0u8
                            && v == plan.leaf_version
                            && bytes@[0] != 0xc0u8 && bytes@[0] != 0xc1u8,
                    },
                Err(ControlPlanError::WrongControlSize) => !valid,
            }
        }),
))]
pub fn plan_control_block(bytes: &[u8]) -> Result<ControlPlan, ControlPlanError> {
    let path_depth = path_depth_for_len(bytes.len())?;
    let header = bytes[0];
    let key_parity = header_key_parity(header);
    let leaf_version = header_leaf_version(header);
    let leaf_route = route_leaf_version(leaf_version);
    Ok(ControlPlan {
        leaf_version,
        key_parity,
        path_depth,
        leaf_route,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_equivalence_and_bounds() {
        assert_eq!(
            CONTROL_MAX_BYTES,
            CONTROL_BASE_BYTES + CONTROL_NODE_BYTES * CONTROL_MAX_DEPTH
        );
        for len in 0..=(CONTROL_MAX_BYTES + 64) {
            let ok = (33..=4_129).contains(&len) && (len - 33) % 32 == 0;
            let exp = if ok {
                Ok((len - 33) / 32)
            } else {
                Err(ControlPlanError::WrongControlSize)
            };
            assert_eq!(path_depth_for_len(len), exp);
            if let Ok(d) = exp {
                assert!(d <= CONTROL_MAX_DEPTH && 33 + 32 * d == len);
            }
        }
        assert_eq!(
            path_depth_for_len(usize::MAX),
            Err(ControlPlanError::WrongControlSize)
        );
    }

    #[test]
    fn header_and_route_exhaustive() {
        for h in 0u8..=u8::MAX {
            let (p, v) = (header_key_parity(h), header_leaf_version(h));
            assert_eq!((p, v, v + p), (h & 1, h & 0xfe, h));
            let exp = if h == 0xc0 || h == 0xc1 {
                LeafRoute::Tapscript
            } else {
                LeafRoute::Unknown(v)
            };
            assert_eq!(route_leaf_version(v), exp);
        }
        assert_eq!(route_leaf_version(0xc1), LeafRoute::Unknown(0xc1));
    }

    #[test]
    fn control_block_boundaries() {
        let mut buf = [0x11u8; CONTROL_MAX_BYTES + CONTROL_NODE_BYTES];
        for bad in [0, 1, 32, 34, 64, 66, 4_128, 4_130, 4_161] {
            assert_eq!(
                plan_control_block(&buf[..bad]),
                Err(ControlPlanError::WrongControlSize)
            );
        }
        for (len, hdr, leaf_version, key_parity, path_depth, leaf_route) in [
            (33, 0xc0, 0xc0, 0, 0, LeafRoute::Tapscript),
            (33, 0xc1, 0xc0, 1, 0, LeafRoute::Tapscript),
            (33, 0x50, 0x50, 0, 0, LeafRoute::Unknown(0x50)),
            (65, 0xc2, 0xc2, 0, 1, LeafRoute::Unknown(0xc2)),
            (65, 0xc3, 0xc2, 1, 1, LeafRoute::Unknown(0xc2)),
            (4_129, 0xfe, 0xfe, 0, 128, LeafRoute::Unknown(0xfe)),
            (4_129, 0xff, 0xfe, 1, 128, LeafRoute::Unknown(0xfe)),
        ] {
            buf[0] = hdr;
            assert_eq!(
                plan_control_block(&buf[..len]),
                Ok(ControlPlan {
                    leaf_version,
                    key_parity,
                    path_depth,
                    leaf_route
                })
            );
        }
    }
}
