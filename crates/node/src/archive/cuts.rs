//! Mainnet archive reporting checkpoint schedule (Core v31.0 heights).
//! Independent of consensus validation; separates historical exceptions from activations.

const PERIODIC_STEP: u32 = 100_000;
const HALVING_INTERVAL: u32 = 210_000;

/// Historical mainnet exceptions: BIP30 originals/repeats, BIP16 and Taproot flag exceptions.
const HISTORICAL_EXCEPTIONS: [u32; 6] = [
    91_722,  // BIP30 unspendable original
    91_812,  // BIP30 unspendable original
    91_842,  // BIP30 repeat
    91_880,  // BIP30 repeat
    170_060, // BIP16 script-flag exception
    692_261, // Taproot script-flag exception
];

/// Mainnet consensus activation heights (buried deployments and Taproot).
const ACTIVATIONS: [u32; 6] = [
    227_931, // BIP34
    363_725, // BIP66 (DERSIG)
    388_381, // BIP65 (CLTV)
    419_328, // CSV
    481_824, // SegWit
    709_632, // Taproot
];

fn near_any(height: u32, cuts: &[u32]) -> bool {
    cuts.iter().any(|&cut| height.abs_diff(cut) <= 1)
}

fn near_halving(height: u32) -> bool {
    match (
        HALVING_INTERVAL.checked_sub(1),
        height.checked_rem(HALVING_INTERVAL),
    ) {
        (Some(edge), Some(rem)) => height >= edge && (rem <= 1 || rem == edge),
        _ => false,
    }
}

pub(super) fn checkpoint(height: u32, last: u32) -> bool {
    if height > last {
        return false;
    }
    height <= 1
        || height == last
        || height.checked_rem(PERIODIC_STEP) == Some(0)
        || near_any(height, &HISTORICAL_EXCEPTIONS)
        || near_any(height, &ACTIVATIONS)
        || near_halving(height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: u32 = 935_000;
    const EXPECTED_TO_TARGET: [u32; 60] = [
        0, 1, 91_721, 91_722, 91_723, 91_811, 91_812, 91_813, 91_841, 91_842, 91_843, 91_879,
        91_880, 91_881, 100_000, 170_059, 170_060, 170_061, 200_000, 209_999, 210_000, 210_001,
        227_930, 227_931, 227_932, 300_000, 363_724, 363_725, 363_726, 388_380, 388_381, 388_382,
        400_000, 419_327, 419_328, 419_329, 419_999, 420_000, 420_001, 481_823, 481_824, 481_825,
        500_000, 600_000, 629_999, 630_000, 630_001, 692_260, 692_261, 692_262, 700_000, 709_631,
        709_632, 709_633, 800_000, 839_999, 840_000, 840_001, 900_000, 935_000,
    ];

    #[test]
    fn prefix_target_and_uniqueness() {
        assert!(HISTORICAL_EXCEPTIONS.windows(2).all(|w| w[0] < w[1]));
        assert!(ACTIVATIONS.windows(2).all(|w| w[0] < w[1]));
        assert!(
            HISTORICAL_EXCEPTIONS
                .iter()
                .all(|h| !ACTIVATIONS.contains(h))
        );
        assert!(EXPECTED_TO_TARGET.windows(2).all(|w| w[0] < w[1]));

        let prefix: Vec<u32> = (0..=91_881).filter(|&h| checkpoint(h, 91_881)).collect();
        assert_eq!(prefix.as_slice(), &EXPECTED_TO_TARGET[..14]);
        let small: Vec<u32> = (0..=10).filter(|&h| checkpoint(h, 10)).collect();
        assert_eq!(small, [0, 1, 10]);

        let actual: Vec<u32> = (0..=TARGET).filter(|&h| checkpoint(h, TARGET)).collect();
        assert_eq!(actual.len(), 60);
        assert_eq!(actual, EXPECTED_TO_TARGET);
    }

    #[test]
    fn invalid_and_max_bounds() {
        let oob = [
            (1, 0),
            (91_881, 91_880),
            (100_000, 99_999),
            (935_001, TARGET),
            (u32::MAX, TARGET),
            (u32::MAX, u32::MAX - 1),
        ];
        assert!(oob.into_iter().all(|(h, last)| !checkpoint(h, last)));
        assert!(checkpoint(0, 0));
        assert!(checkpoint(u32::MAX, u32::MAX));
        assert!(!checkpoint(u32::MAX - 1, u32::MAX));
    }
}
