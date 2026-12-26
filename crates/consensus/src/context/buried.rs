//! Buried deployment heights and header version gates for Core v31.0 mainnet and default regtest
//! (6574cb40869b96b9ffc79c19dc8f4e467d60f321); callers enforce framing, height domain, and exceptions.

use crate::flags::Network::{self, Mainnet, Regtest};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buried {
    pub bip34: bool,
    pub bip66: bool,
    pub bip65: bool,
    pub csv: bool,
    pub segwit: bool,
}

#[cfg(verus_keep_ghost)]
verus! {
pub open spec fn spec_active(net: Network, h: u32) -> Buried {
    match net {
        Mainnet => Buried {
            bip34: h >= 227_931u32, bip66: h >= 363_725u32,
            bip65: h >= 388_381u32, csv: h >= 419_328u32, segwit: h >= 481_824u32,
        },
        Regtest => Buried { bip34: h >= 1u32, bip66: h >= 1u32, bip65: h >= 1u32, csv: h >= 1u32, segwit: true },
    }
}

pub open spec fn spec_valid_version(a: Buried, v: i32) -> bool {
    !((v < 2i32 && a.bip34) || (v < 3i32 && a.bip66) || (v < 4i32 && a.bip65))
}

pub open spec fn spec_mask(a: Buried) -> u8 {
    (if a.bip34 { 1u8 } else { 0u8 }) | (if a.bip66 { 2u8 } else { 0u8 })
        | (if a.bip65 { 4u8 } else { 0u8 }) | (if a.csv { 8u8 } else { 0u8 })
        | (if a.segwit { 16u8 } else { 0u8 })
}

proof fn lemma_mask_bits(m: u8, b0: u8, b1: u8, b2: u8, b3: u8, b4: u8)
    requires
        m == (b0 | b1 | b2 | b3 | b4),
        (b0 == 0u8 || b0 == 1u8) && (b1 == 0u8 || b1 == 2u8) && (b2 == 0u8 || b2 == 4u8)
            && (b3 == 0u8 || b3 == 8u8) && (b4 == 0u8 || b4 == 16u8),
    ensures
        ((m & 1u8) != 0u8) == (b0 != 0u8) && ((m & 2u8) != 0u8) == (b1 != 0u8),
        ((m & 4u8) != 0u8) == (b2 != 0u8) && ((m & 8u8) != 0u8) == (b3 != 0u8),
        ((m & 16u8) != 0u8) == (b4 != 0u8) && (m & 0xe0u8) == 0u8 && m < 32u8,
{
    assert(
        ((m & 1u8) != 0u8) == (b0 != 0u8) && ((m & 2u8) != 0u8) == (b1 != 0u8)
            && ((m & 4u8) != 0u8) == (b2 != 0u8) && ((m & 8u8) != 0u8) == (b3 != 0u8)
            && ((m & 16u8) != 0u8) == (b4 != 0u8) && (m & 0xe0u8) == 0u8 && m < 32u8
    ) by (bit_vector)
        requires
            m == (b0 | b1 | b2 | b3 | b4),
            (b0 == 0u8 || b0 == 1u8) && (b1 == 0u8 || b1 == 2u8) && (b2 == 0u8 || b2 == 4u8)
                && (b3 == 0u8 || b3 == 8u8) && (b4 == 0u8 || b4 == 16u8);
}

pub proof fn lemma_version_precedence(h: u32, v: i32, b: Buried, csv: bool, segwit: bool)
    ensures
        h < 227_931u32 ==> spec_valid_version(spec_active(Mainnet, h), v),
        227_931u32 <= h && h < 363_725u32 ==> spec_valid_version(spec_active(Mainnet, h), v) == (v >= 2i32),
        363_725u32 <= h && h < 388_381u32 ==> spec_valid_version(spec_active(Mainnet, h), v) == (v >= 3i32),
        h >= 388_381u32 ==> spec_valid_version(spec_active(Mainnet, h), v) == (v >= 4i32),
        h == 0u32 ==> spec_valid_version(spec_active(Regtest, h), v),
        h >= 1u32 ==> spec_valid_version(spec_active(Regtest, h), v) == (v >= 4i32),
        spec_valid_version(Buried { bip34: b.bip34, bip66: b.bip66, bip65: b.bip65, csv, segwit }, v) == spec_valid_version(b, v),
{}
}

#[cfg_attr(verus_keep_ghost, verus_spec(b =>
    ensures
        b == spec_active(network, height),
        b.bip34 == (if network == Mainnet { height >= 227_931u32 } else { height >= 1u32 }),
        b.bip66 == (if network == Mainnet { height >= 363_725u32 } else { height >= 1u32 }),
        b.bip65 == (if network == Mainnet { height >= 388_381u32 } else { height >= 1u32 }),
        b.csv == (if network == Mainnet { height >= 419_328u32 } else { height >= 1u32 }),
        b.segwit == (network == Regtest || height >= 481_824u32),
))]
pub fn active(network: Network, height: u32) -> Buried {
    match network {
        Mainnet => Buried {
            bip34: height >= 227_931,
            bip66: height >= 363_725,
            bip65: height >= 388_381,
            csv: height >= 419_328,
            segwit: height >= 481_824,
        },
        Regtest => Buried {
            bip34: height >= 1,
            bip66: height >= 1,
            bip65: height >= 1,
            csv: height >= 1,
            segwit: true,
        },
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
    ensures
        ok == spec_valid_version(active, version),
        ok == ((!active.bip34 || version >= 2i32) && (!active.bip66 || version >= 3i32)
            && (!active.bip65 || version >= 4i32)),
        version < 0i32 && (active.bip34 || active.bip66 || active.bip65) ==> !ok,
))]
pub fn valid_version(active: Buried, version: i32) -> bool {
    !((version < 2 && active.bip34)
        || (version < 3 && active.bip66)
        || (version < 4 && active.bip65))
}

#[cfg_attr(verus_keep_ghost, verus_spec(m =>
    ensures
        m == spec_mask(active),
        ((m & 1u8) != 0u8) == active.bip34 && ((m & 2u8) != 0u8) == active.bip66,
        ((m & 4u8) != 0u8) == active.bip65 && ((m & 8u8) != 0u8) == active.csv,
        ((m & 16u8) != 0u8) == active.segwit && (m & 0xe0u8) == 0u8 && m < 32u8,
))]
pub fn mask(active: Buried) -> u8 {
    let b0 = if active.bip34 { 1u8 } else { 0u8 };
    let b1 = if active.bip66 { 2u8 } else { 0u8 };
    let b2 = if active.bip65 { 4u8 } else { 0u8 };
    let b3 = if active.csv { 8u8 } else { 0u8 };
    let b4 = if active.segwit { 16u8 } else { 0u8 };
    let m = b0 | b1 | b2 | b3 | b4;
    #[cfg(verus_keep_ghost)]
    proof! { lemma_mask_bits(m, b0, b1, b2, b3, b4); }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn heights_masks_and_signed_versions() {
        for (net, h, exp_mask, floor) in [
            (Mainnet, 0, 0x00u8, i32::MIN),
            (Mainnet, 1, 0x00, i32::MIN),
            (Mainnet, 227_930, 0x00, i32::MIN),
            (Mainnet, 227_931, 0x01, 2),
            (Mainnet, 363_724, 0x01, 2),
            (Mainnet, 363_725, 0x03, 3),
            (Mainnet, 388_380, 0x03, 3),
            (Mainnet, 388_381, 0x07, 4),
            (Mainnet, 419_327, 0x07, 4),
            (Mainnet, 419_328, 0x0f, 4),
            (Mainnet, 481_823, 0x0f, 4),
            (Mainnet, 481_824, 0x1f, 4),
            (Mainnet, i32::MAX as u32, 0x1f, 4),
            (Mainnet, u32::MAX, 0x1f, 4),
            (Regtest, 0, 0x10, i32::MIN),
            (Regtest, 1, 0x1f, 4),
            (Regtest, u32::MAX, 0x1f, 4),
        ] {
            let b = active(net, h);
            assert_eq!((mask(b), mask(b) & 0xe0), (exp_mask, 0));
            for v in [i32::MIN, -1, 0, 1, 2, 3, 4, i32::MAX] {
                assert_eq!(valid_version(b, v), v >= floor);
            }
        }
        for exp in 0u8..32 {
            let b = Buried {
                bip34: exp & 1 != 0,
                bip66: exp & 2 != 0,
                bip65: exp & 4 != 0,
                csv: exp & 8 != 0,
                segwit: exp & 16 != 0,
            };
            assert_eq!(mask(b), exp);
            let no_gate = (exp & 7) == 0;
            assert!(valid_version(b, i32::MIN) == no_gate && valid_version(b, -1) == no_gate);
        }
    }
}
