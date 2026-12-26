//! Pure `no_std` mainnet BIP30 duplicate-output check classification.
//!
//! Pinned to Bitcoin Core v31.0 (`6574cb40869b96b9ffc79c19dc8f4e467d60f321`) and
//! `bitcoin/bips` (`79c931ea252c154f3afee2e2ca2c174f329e97cc`, `bip-0030.mediawiki`).
//! All 32-byte hashes use raw internal SHA256d byte order (reverse of Core display hex).
//! Callers supply the candidate branch's own BIP34 ancestor hash, never an active-tip lookup.
//! Skipping BIP30 exempts only the BIP30 output-collision scan, never other contextual checks
//! or undo obligations.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Maximum non-genesis block height (`i32::MAX`, matching Core `CBlockIndex::nHeight`).
pub const MAX_BLOCK_HEIGHT: u32 = 2_147_483_647;
/// Core `src/kernel/chainparams.cpp#L89` (`consensus.BIP34Height`).
pub const MAINNET_BIP34_HEIGHT: u32 = 227_931;
/// Core `src/validation.cpp#L2427` (`BIP34_IMPLIES_BIP30_LIMIT`).
pub const BIP34_IMPLIES_BIP30_LIMIT: u32 = 1_983_702;
/// Core `src/validation.cpp#L6208-L6212` (`IsBIP30Repeat`).
pub const MAINNET_REPEAT_91842_HEIGHT: u32 = 91_842;
pub const MAINNET_REPEAT_91880_HEIGHT: u32 = 91_880;
/// Core `src/validation.cpp#L6214-L6218` (`IsBIP30Unspendable`, never exempt from BIP30).
pub const MAINNET_UNSPENDABLE_91722_HEIGHT: u32 = 91_722;
pub const MAINNET_UNSPENDABLE_91812_HEIGHT: u32 = 91_812;

/// Core `src/kernel/chainparams.cpp#L90` (`000000000000024b...9c0808b8`).
pub const MAINNET_BIP34_HASH: [u8; 32] = [
    0xb8, 0x08, 0x08, 0x9c, 0x75, 0x6a, 0xdd, 0x15, 0x91, 0xb1, 0xd1, 0x7b, 0xab, 0x44, 0xbb, 0xa3,
    0xfe, 0xd9, 0xe0, 0x2f, 0x94, 0x2a, 0xb4, 0x89, 0x4b, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// Core `src/validation.cpp#L6208-L6212` (`00000000000a4d0a...00e0caec`).
pub const MAINNET_REPEAT_91842_HASH: [u8; 32] = [
    0xec, 0xca, 0xe0, 0x00, 0xe3, 0xc8, 0xe4, 0xe0, 0x93, 0x93, 0x63, 0x60, 0x43, 0x1f, 0x3b, 0x76,
    0x03, 0xc5, 0x63, 0xc1, 0xff, 0x61, 0x81, 0x39, 0x0a, 0x4d, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// Core `src/validation.cpp#L6208-L6212` (`00000000000743f1...cb7cd721`).
pub const MAINNET_REPEAT_91880_HASH: [u8; 32] = [
    0x21, 0xd7, 0x7c, 0xcb, 0x4c, 0x08, 0x38, 0x6a, 0x04, 0xac, 0x01, 0x96, 0xae, 0x10, 0xf6, 0xa1,
    0xd2, 0xc2, 0xa3, 0x77, 0x55, 0x8c, 0xa1, 0x90, 0xf1, 0x43, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// Core `src/validation.cpp#L6214-L6218` (`00000000000271a2...574dd08e`).
pub const MAINNET_UNSPENDABLE_91722_HASH: [u8; 32] = [
    0x8e, 0xd0, 0x4d, 0x57, 0xf2, 0xf3, 0xcd, 0xc6, 0xa6, 0xe5, 0x55, 0x69, 0xdc, 0x16, 0x54, 0xe1,
    0xf2, 0x19, 0x84, 0x7f, 0x66, 0xe7, 0x26, 0xdc, 0xa2, 0x71, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
];
/// Core `src/validation.cpp#L6214-L6218` (`00000000000af0ae...f9306f2f`).
pub const MAINNET_UNSPENDABLE_91812_HASH: [u8; 32] = [
    0x2f, 0x6f, 0x30, 0xf9, 0xd6, 0x83, 0xde, 0xb8, 0x5d, 0x93, 0x14, 0xef, 0x5d, 0xcf, 0x36, 0xaf,
    0x66, 0xd9, 0xe3, 0xce, 0x1a, 0x2b, 0x79, 0xd4, 0xae, 0xf0, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Grandfathered mainnet blocks that overwrote an existing unspent coinbase output.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum Bip30RepeatBlock {
    Height91842,
    Height91880,
}

/// Exact mainnet BIP30 connect classification.
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum Bip30ConnectClass {
    /// Genesis (`0`) or height exceeding `MAX_BLOCK_HEIGHT`.
    InvalidHeight,
    /// Candidate BIP34 ancestor hash was supplied at `height <= MAINNET_BIP34_HEIGHT`.
    UnexpectedBip34Ancestor,
    /// Candidate BIP34 ancestor hash is missing at `height > MAINNET_BIP34_HEIGHT`.
    MissingRequiredBip34Ancestor,
    /// Grandfathered mainnet repeat (`91842` or `91880`): skips BIP30 scan only.
    SkipGrandfatheredRepeat(Bip30RepeatBlock),
    /// `227_931 < height < 1_983_702` with exact `MAINNET_BIP34_HASH` ancestor: skips BIP30 scan only.
    SkipBip34ImpliesBip30,
    /// `1 <= height <= 227_931` (parent below BIP34 activation) and not a repeat: enforce BIP30.
    EnforceBeforeBip34Activation,
    /// `227_931 < height < 1_983_702` with non-matching BIP34 ancestor: enforce BIP30.
    EnforceBip34AncestorMismatch,
    /// `height >= 1_983_702` with required ancestor supplied: BIP30 unconditionally resumed.
    EnforceResumedAtLimit,
}

impl Bip30ConnectClass {
    /// Returns `Some(true)` to enforce BIP30, `Some(false)` to skip only the BIP30 scan,
    /// or `None` when context is invalid or incomplete.
    pub fn enforces_bip30(self) -> Option<bool> {
        match self {
            Self::InvalidHeight
            | Self::UnexpectedBip34Ancestor
            | Self::MissingRequiredBip34Ancestor => None,
            Self::SkipGrandfatheredRepeat(_) | Self::SkipBip34ImpliesBip30 => Some(false),
            Self::EnforceBeforeBip34Activation
            | Self::EnforceBip34AncestorMismatch
            | Self::EnforceResumedAtLimit => Some(true),
        }
    }
}

/// Mainnet BIP30 disconnect classification (`src/validation.cpp#L2187-L2245`).
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
pub enum Bip30DisconnectClass {
    InvalidHeight,
    /// Standard authenticated undo path; never authorizes skipping undo checks.
    StandardUndo,
    /// Only Core's coinbase output mismatch check is exempt at these originals.
    OriginalCoinbaseMismatchExempt,
    /// Mainnet repeat (`91842` or `91880`): ordinary spend undo cannot restore the displaced
    /// output (`91812` or `91722` vout 0); rebuild by forward replay or report unavailable.
    HistoricalOverwriteRequiresRebuild(Bip30RepeatBlock),
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (1 <= height as int && height as int <= 2_147_483_647)
))]
pub fn is_valid_non_genesis_height(height: u32) -> bool {
    (1..=2_147_483_647).contains(&height)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (height as int > 227_931)
))]
pub fn requires_bip34_ancestor(height: u32) -> bool {
    height > 227_931
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (height as int >= 1_983_702)
))]
pub fn is_resumed_enforcement_height(height: u32) -> bool {
    height >= 1_983_702
}

/// Core `src/validation.cpp#L2399-L2464` scalar BIP30 enforcement predicate.
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        result <==> (
            (!is_repeat
                && !(has_bip34_ancestor
                    && height as int > 227_931
                    && bip34_ancestor_matches))
            || height as int >= 1_983_702
        )
))]
pub fn should_enforce_bip30(
    height: u32,
    is_repeat: bool,
    has_bip34_ancestor: bool,
    bip34_ancestor_matches: bool,
) -> bool {
    let bip34_match =
        has_bip34_ancestor && requires_bip34_ancestor(height) && bip34_ancestor_matches;
    (!is_repeat && !bip34_match) || is_resumed_enforcement_height(height)
}

fn hashes_equal(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a[0] == b[0]
        && a[1] == b[1]
        && a[2] == b[2]
        && a[3] == b[3]
        && a[4] == b[4]
        && a[5] == b[5]
        && a[6] == b[6]
        && a[7] == b[7]
        && a[8] == b[8]
        && a[9] == b[9]
        && a[10] == b[10]
        && a[11] == b[11]
        && a[12] == b[12]
        && a[13] == b[13]
        && a[14] == b[14]
        && a[15] == b[15]
        && a[16] == b[16]
        && a[17] == b[17]
        && a[18] == b[18]
        && a[19] == b[19]
        && a[20] == b[20]
        && a[21] == b[21]
        && a[22] == b[22]
        && a[23] == b[23]
        && a[24] == b[24]
        && a[25] == b[25]
        && a[26] == b[26]
        && a[27] == b[27]
        && a[28] == b[28]
        && a[29] == b[29]
        && a[30] == b[30]
        && a[31] == b[31]
}

pub fn mainnet_repeat_block(height: u32, block_hash: &[u8; 32]) -> Option<Bip30RepeatBlock> {
    if height == MAINNET_REPEAT_91842_HEIGHT && hashes_equal(block_hash, &MAINNET_REPEAT_91842_HASH)
    {
        Some(Bip30RepeatBlock::Height91842)
    } else if height == MAINNET_REPEAT_91880_HEIGHT
        && hashes_equal(block_hash, &MAINNET_REPEAT_91880_HASH)
    {
        Some(Bip30RepeatBlock::Height91880)
    } else {
        None
    }
}

pub fn is_mainnet_bip30_unspendable(height: u32, block_hash: &[u8; 32]) -> bool {
    (height == MAINNET_UNSPENDABLE_91722_HEIGHT
        && hashes_equal(block_hash, &MAINNET_UNSPENDABLE_91722_HASH))
        || (height == MAINNET_UNSPENDABLE_91812_HEIGHT
            && hashes_equal(block_hash, &MAINNET_UNSPENDABLE_91812_HASH))
}

pub fn classify_mainnet_connect(
    height: u32,
    block_hash: &[u8; 32],
    bip34_ancestor_hash: Option<&[u8; 32]>,
) -> Bip30ConnectClass {
    if !is_valid_non_genesis_height(height) {
        return Bip30ConnectClass::InvalidHeight;
    }
    if !requires_bip34_ancestor(height) {
        return match bip34_ancestor_hash {
            Some(_) => Bip30ConnectClass::UnexpectedBip34Ancestor,
            None => match mainnet_repeat_block(height, block_hash) {
                Some(repeat) => Bip30ConnectClass::SkipGrandfatheredRepeat(repeat),
                None => Bip30ConnectClass::EnforceBeforeBip34Activation,
            },
        };
    }
    let ancestor = match bip34_ancestor_hash {
        Some(hash) => hash,
        None => return Bip30ConnectClass::MissingRequiredBip34Ancestor,
    };
    let ancestor_matches = hashes_equal(ancestor, &MAINNET_BIP34_HASH);
    if is_resumed_enforcement_height(height) {
        Bip30ConnectClass::EnforceResumedAtLimit
    } else if !should_enforce_bip30(height, false, true, ancestor_matches) {
        Bip30ConnectClass::SkipBip34ImpliesBip30
    } else {
        Bip30ConnectClass::EnforceBip34AncestorMismatch
    }
}

pub fn classify_mainnet_disconnect(height: u32, block_hash: &[u8; 32]) -> Bip30DisconnectClass {
    if !is_valid_non_genesis_height(height) {
        return Bip30DisconnectClass::InvalidHeight;
    }
    match mainnet_repeat_block(height, block_hash) {
        Some(repeat) => Bip30DisconnectClass::HistoricalOverwriteRequiresRebuild(repeat),
        None if is_mainnet_bip30_unspendable(height, block_hash) => {
            Bip30DisconnectClass::OriginalCoinbaseMismatchExempt
        }
        None => Bip30DisconnectClass::StandardUndo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANY: [u8; 32] = [0x42; 32];

    #[test]
    fn height_and_context_boundaries() {
        assert_eq!(
            classify_mainnet_connect(0, &ANY, None),
            Bip30ConnectClass::InvalidHeight
        );
        assert_eq!(
            classify_mainnet_disconnect(0, &ANY),
            Bip30DisconnectClass::InvalidHeight
        );
        let over_max = MAX_BLOCK_HEIGHT.checked_add(1).unwrap();
        assert_eq!(
            classify_mainnet_connect(over_max, &ANY, None),
            Bip30ConnectClass::InvalidHeight
        );
        assert_eq!(
            classify_mainnet_disconnect(over_max, &ANY),
            Bip30DisconnectClass::InvalidHeight
        );
        assert_eq!(
            classify_mainnet_connect(MAINNET_BIP34_HEIGHT, &ANY, None),
            Bip30ConnectClass::EnforceBeforeBip34Activation
        );
        assert_eq!(
            classify_mainnet_connect(MAINNET_BIP34_HEIGHT, &ANY, Some(&MAINNET_BIP34_HASH)),
            Bip30ConnectClass::UnexpectedBip34Ancestor
        );
        let after_bip34 = MAINNET_BIP34_HEIGHT.checked_add(1).unwrap();
        assert_eq!(
            classify_mainnet_connect(after_bip34, &ANY, None),
            Bip30ConnectClass::MissingRequiredBip34Ancestor
        );
        assert_eq!(
            classify_mainnet_connect(after_bip34, &ANY, Some(&MAINNET_BIP34_HASH)),
            Bip30ConnectClass::SkipBip34ImpliesBip30
        );
        let before_limit = BIP34_IMPLIES_BIP30_LIMIT.checked_sub(1).unwrap();
        assert_eq!(
            classify_mainnet_connect(before_limit, &ANY, Some(&MAINNET_BIP34_HASH)),
            Bip30ConnectClass::SkipBip34ImpliesBip30
        );
        assert_eq!(
            classify_mainnet_connect(BIP34_IMPLIES_BIP30_LIMIT, &ANY, None),
            Bip30ConnectClass::MissingRequiredBip34Ancestor
        );
        assert_eq!(
            classify_mainnet_connect(BIP34_IMPLIES_BIP30_LIMIT, &ANY, Some(&MAINNET_BIP34_HASH)),
            Bip30ConnectClass::EnforceResumedAtLimit
        );
        assert_eq!(
            classify_mainnet_connect(MAX_BLOCK_HEIGHT, &ANY, Some(&ANY)),
            Bip30ConnectClass::EnforceResumedAtLimit
        );
    }

    #[test]
    fn exact_repeats_originals_and_disconnects() {
        for (h, hash, repeat) in [
            (
                MAINNET_REPEAT_91842_HEIGHT,
                MAINNET_REPEAT_91842_HASH,
                Bip30RepeatBlock::Height91842,
            ),
            (
                MAINNET_REPEAT_91880_HEIGHT,
                MAINNET_REPEAT_91880_HASH,
                Bip30RepeatBlock::Height91880,
            ),
        ] {
            let class = classify_mainnet_connect(h, &hash, None);
            assert_eq!(class, Bip30ConnectClass::SkipGrandfatheredRepeat(repeat));
            assert_eq!(
                class.enforces_bip30(),
                Some(should_enforce_bip30(h, true, false, false))
            );
            assert_eq!(
                classify_mainnet_connect(h, &hash, Some(&MAINNET_BIP34_HASH)),
                Bip30ConnectClass::UnexpectedBip34Ancestor
            );
            assert_eq!(
                classify_mainnet_disconnect(h, &hash),
                Bip30DisconnectClass::HistoricalOverwriteRequiresRebuild(repeat)
            );
            let mut display_order = hash;
            display_order.reverse();
            assert_eq!(
                classify_mainnet_connect(h, &display_order, None),
                Bip30ConnectClass::EnforceBeforeBip34Activation
            );
            assert_eq!(
                classify_mainnet_disconnect(h, &display_order),
                Bip30DisconnectClass::StandardUndo
            );
        }
        assert_eq!(
            classify_mainnet_connect(
                MAINNET_REPEAT_91842_HEIGHT,
                &MAINNET_REPEAT_91880_HASH,
                None
            ),
            Bip30ConnectClass::EnforceBeforeBip34Activation
        );
        for (h, hash) in [
            (
                MAINNET_UNSPENDABLE_91722_HEIGHT,
                MAINNET_UNSPENDABLE_91722_HASH,
            ),
            (
                MAINNET_UNSPENDABLE_91812_HEIGHT,
                MAINNET_UNSPENDABLE_91812_HASH,
            ),
        ] {
            assert!(is_mainnet_bip30_unspendable(h, &hash));
            assert_eq!(
                classify_mainnet_connect(h, &hash, None),
                Bip30ConnectClass::EnforceBeforeBip34Activation
            );
            assert_eq!(
                classify_mainnet_disconnect(h, &hash),
                Bip30DisconnectClass::OriginalCoinbaseMismatchExempt
            );
        }
    }

    #[test]
    fn single_byte_wrong_siblings_rejected() {
        let after_bip34 = MAINNET_BIP34_HEIGHT.checked_add(1).unwrap();
        let mut bip34_display = MAINNET_BIP34_HASH;
        bip34_display.reverse();
        assert_eq!(
            classify_mainnet_connect(after_bip34, &ANY, Some(&bip34_display)),
            Bip30ConnectClass::EnforceBip34AncestorMismatch
        );
        for i in 0..32 {
            let mut r1 = MAINNET_REPEAT_91842_HASH;
            r1[i] ^= 0x01;
            assert_eq!(
                classify_mainnet_connect(MAINNET_REPEAT_91842_HEIGHT, &r1, None),
                Bip30ConnectClass::EnforceBeforeBip34Activation
            );
            assert_eq!(
                classify_mainnet_disconnect(MAINNET_REPEAT_91842_HEIGHT, &r1),
                Bip30DisconnectClass::StandardUndo
            );
            let mut r2 = MAINNET_REPEAT_91880_HASH;
            r2[i] ^= 0x01;
            assert_eq!(
                classify_mainnet_connect(MAINNET_REPEAT_91880_HEIGHT, &r2, None),
                Bip30ConnectClass::EnforceBeforeBip34Activation
            );
            assert_eq!(
                classify_mainnet_disconnect(MAINNET_REPEAT_91880_HEIGHT, &r2),
                Bip30DisconnectClass::StandardUndo
            );
            let mut b34 = MAINNET_BIP34_HASH;
            b34[i] ^= 0x01;
            assert_eq!(
                classify_mainnet_connect(after_bip34, &ANY, Some(&b34)),
                Bip30ConnectClass::EnforceBip34AncestorMismatch
            );
            let mut u1 = MAINNET_UNSPENDABLE_91722_HASH;
            u1[i] ^= 0x01;
            assert!(!is_mainnet_bip30_unspendable(
                MAINNET_UNSPENDABLE_91722_HEIGHT,
                &u1
            ));
            let mut u2 = MAINNET_UNSPENDABLE_91812_HASH;
            u2[i] ^= 0x01;
            assert!(!is_mainnet_bip30_unspendable(
                MAINNET_UNSPENDABLE_91812_HEIGHT,
                &u2
            ));
        }
    }
}
