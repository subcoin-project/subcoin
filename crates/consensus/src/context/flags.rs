//! Block Script flags for Core v31.0 mainnet and default regtest
//! (6574cb40869b96b9ffc79c19dc8f4e467d60f321).
//! The caller binds the height and raw hash to the same non-genesis candidate.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Mainnet,
    Regtest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptFlags {
    pub p2sh: bool,
    pub dersig: bool,
    pub cltv: bool,
    pub csv: bool,
    pub witness: bool,
    pub nulldummy: bool,
    pub taproot: bool,
}

/// BIP16 exception at 170060, displayed as `00000000000002dc756eebf4f49723ed8d30cc28a5f108eb94b1ba88ac4f9c22`.
const MAINNET_BIP16_EXCEPTION_HASH: [u8; 32] = [
    0x22, 0x9c, 0x4f, 0xac, 0x88, 0xba, 0xb1, 0x94, 0xeb, 0x08, 0xf1, 0xa5, 0x28, 0xcc, 0x30, 0x8d,
    0xed, 0x23, 0x97, 0xf4, 0xf4, 0xeb, 0x6e, 0x75, 0xdc, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Taproot exception at 692261, displayed as `0000000000000000000f14c35b2d841e986ab5441de8c585d5ffe55ea1e395ad`.
const MAINNET_TAPROOT_EXCEPTION_HASH: [u8; 32] = [
    0xad, 0x95, 0xe3, 0xa1, 0x5e, 0xe5, 0xff, 0xd5, 0x85, 0xc5, 0xe8, 0x1d, 0x44, 0xb5, 0x6a, 0x98,
    0x1e, 0x84, 0x2d, 0x5b, 0xc3, 0x14, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn hash_eq_wire(a: [u8; 32], b: [u8; 32]) -> bool {
    forall|i: int| #![auto] 0 <= i < 32 ==> a@[i] == b@[i]
}

// Pin the raw bytes independently to catch changes to either executable constant.
pub open spec fn spec_mainnet_bip16_exception_wire() -> [u8; 32] {
    [
        0x22u8, 0x9c, 0x4f, 0xac, 0x88, 0xba, 0xb1, 0x94, 0xeb, 0x08, 0xf1, 0xa5, 0x28, 0xcc,
        0x30, 0x8d, 0xed, 0x23, 0x97, 0xf4, 0xf4, 0xeb, 0x6e, 0x75, 0xdc, 0x02, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
}

pub open spec fn spec_mainnet_taproot_exception_wire() -> [u8; 32] {
    [
        0xadu8, 0x95, 0xe3, 0xa1, 0x5e, 0xe5, 0xff, 0xd5, 0x85, 0xc5, 0xe8, 0x1d, 0x44, 0xb5,
        0x6a, 0x98, 0x1e, 0x84, 0x2d, 0x5b, 0xc3, 0x14, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
    ]
}

pub open spec fn is_bip16_exception(network: Network, hash: [u8; 32]) -> bool {
    network == Network::Mainnet && hash_eq_wire(hash, spec_mainnet_bip16_exception_wire())
}

pub open spec fn is_taproot_exception(network: Network, hash: [u8; 32]) -> bool {
    network == Network::Mainnet && hash_eq_wire(hash, spec_mainnet_taproot_exception_wire())
}

pub proof fn lemma_single_byte_diff_disqualifies(h: [u8; 32], k: int)
    requires
        0 <= k < 32,
    ensures
        h@[k] != spec_mainnet_bip16_exception_wire()@[k]
            ==> !is_bip16_exception(Network::Mainnet, h),
        h@[k] != spec_mainnet_taproot_exception_wire()@[k]
            ==> !is_taproot_exception(Network::Mainnet, h),
{
}

}

/// Core GetBlockScriptFlags replaces the default mask before adding buried flags.
#[cfg_attr(verus_keep_ghost, verus_spec(flags =>
    ensures
        flags.p2sh == !is_bip16_exception(network, *hash),
        flags.witness == !is_bip16_exception(network, *hash),
        flags.taproot == (!is_bip16_exception(network, *hash) && !is_taproot_exception(network, *hash)),
        flags.dersig == (if network == Network::Mainnet { height >= 363_725u32 } else { height >= 1u32 }),
        flags.cltv == (if network == Network::Mainnet { height >= 388_381u32 } else { height >= 1u32 }),
        flags.csv == (if network == Network::Mainnet { height >= 419_328u32 } else { height >= 1u32 }),
        flags.nulldummy == (network == Network::Regtest || height >= 481_824u32),
))]
pub fn script_flags(network: Network, height: u32, hash: &[u8; 32]) -> ScriptFlags {
    let mut flags = ScriptFlags {
        p2sh: true,
        dersig: false,
        cltv: false,
        csv: false,
        witness: true,
        nulldummy: false,
        taproot: true,
    };

    if matches!(network, Network::Mainnet) {
        if *hash == MAINNET_BIP16_EXCEPTION_HASH {
            flags.p2sh = false;
            flags.witness = false;
            flags.taproot = false;
        } else if *hash == MAINNET_TAPROOT_EXCEPTION_HASH {
            flags.taproot = false;
        }
    }
    let active = crate::buried::active(network, height);
    flags.dersig = active.bip66;
    flags.cltv = active.bip65;
    flags.csv = active.csv;
    flags.nulldummy = active.segwit;
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn flags(
        p2sh: bool,
        dersig: bool,
        cltv: bool,
        csv: bool,
        witness: bool,
        nulldummy: bool,
        taproot: bool,
    ) -> ScriptFlags {
        ScriptFlags {
            p2sh,
            dersig,
            cltv,
            csv,
            witness,
            nulldummy,
            taproot,
        }
    }

    #[test]
    fn mainnet_buried_height_boundaries() {
        let normal = [0u8; 32];
        let cases = [
            (1, flags(true, false, false, false, true, false, true)),
            (363_724, flags(true, false, false, false, true, false, true)),
            (363_725, flags(true, true, false, false, true, false, true)),
            (388_380, flags(true, true, false, false, true, false, true)),
            (388_381, flags(true, true, true, false, true, false, true)),
            (419_327, flags(true, true, true, false, true, false, true)),
            (419_328, flags(true, true, true, true, true, false, true)),
            (481_823, flags(true, true, true, true, true, false, true)),
            (481_824, flags(true, true, true, true, true, true, true)),
            (u32::MAX, flags(true, true, true, true, true, true, true)),
        ];
        for (height, expected) in cases {
            assert_eq!(script_flags(Network::Mainnet, height, &normal), expected);
        }
    }

    #[test]
    fn mainnet_exceptions_and_substitution_precedence() {
        assert_eq!(
            script_flags(Network::Mainnet, 170_060, &MAINNET_BIP16_EXCEPTION_HASH),
            flags(false, false, false, false, false, false, false),
        );
        assert_eq!(
            script_flags(Network::Mainnet, 481_824, &MAINNET_BIP16_EXCEPTION_HASH),
            flags(false, true, true, true, false, true, false),
        );
        assert_eq!(
            script_flags(Network::Mainnet, 1, &MAINNET_TAPROOT_EXCEPTION_HASH),
            flags(true, false, false, false, true, false, false),
        );
        // A hash substitution is independent of the Taproot activation height.
        for height in [692_261, 709_632] {
            assert_eq!(
                script_flags(Network::Mainnet, height, &MAINNET_TAPROOT_EXCEPTION_HASH),
                flags(true, true, true, true, true, true, false),
            );
        }
    }

    #[test]
    fn mainnet_one_byte_siblings_and_display_order_do_not_substitute() {
        for (hash, height) in [
            (MAINNET_BIP16_EXCEPTION_HASH, 170_060),
            (MAINNET_TAPROOT_EXCEPTION_HASH, 692_261),
        ] {
            let expected = script_flags(Network::Mainnet, height, &[0u8; 32]);
            for i in 0..32 {
                let mut sibling = hash;
                sibling[i] ^= 0x01;
                assert_eq!(script_flags(Network::Mainnet, height, &sibling), expected);
            }
            let mut display_order = hash;
            display_order.reverse();
            assert_eq!(
                script_flags(Network::Mainnet, height, &display_order),
                expected
            );
        }
    }

    #[test]
    fn regtest_defaults_and_no_hash_exceptions() {
        let all = flags(true, true, true, true, true, true, true);
        assert_eq!(
            script_flags(Network::Regtest, 0, &[0u8; 32]),
            flags(true, false, false, false, true, true, true),
        );
        assert_eq!(script_flags(Network::Regtest, 1, &[0u8; 32]), all);
        assert_eq!(
            script_flags(Network::Regtest, 1, &MAINNET_BIP16_EXCEPTION_HASH),
            all
        );
        assert_eq!(
            script_flags(Network::Regtest, 1, &MAINNET_TAPROOT_EXCEPTION_HASH),
            all
        );
    }
}
