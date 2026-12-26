//! Proof-of-work difficulty work calculation and retargeting for pinned
//! Bitcoin Core v31.0 mainnet and default regtest.

use core::cmp::Ordering;

use crate::Error;
use crate::flags::Network;
use crate::target::{POW_LIMIT_MAINNET, POW_LIMIT_REGTEST, TargetError, derive_target};

#[path = "retarget.rs"]
mod retarget;
#[cfg(test)]
use retarget::REGTEST_POW_LIMIT_BITS;
use retarget::{POW_TARGET_TIMESPAN, RetargetPlan};

fn pow_limit(network: Network) -> &'static [u8; 32] {
    match network {
        Network::Mainnet => &POW_LIMIT_MAINNET,
        Network::Regtest => &POW_LIMIT_REGTEST,
    }
}

fn map_target_err(err: TargetError) -> Error {
    match err {
        TargetError::Negative => Error::Invalid("negative compact target"),
        TargetError::Overflow => Error::Invalid("compact target overflow"),
        TargetError::Zero => Error::Invalid("zero compact target"),
        TargetError::ExceedsPowLimit => Error::Invalid("target exceeds pow limit"),
        TargetError::HighHash => Error::Invalid("hash exceeds target"),
    }
}

fn u256_from_le_bytes(bytes: &[u8; 32]) -> [u64; 4] {
    let mut out = [0u64; 4];
    for (i, slot) in out.iter_mut().enumerate() {
        let mut chunk = [0u8; 8];
        chunk.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
        *slot = u64::from_le_bytes(chunk);
    }
    out
}

fn u256_to_le_bytes(limbs: [u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, limb) in limbs.into_iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&limb.to_le_bytes());
    }
    out
}

fn cmp_u256(a: &[u64; 4], b: &[u64; 4]) -> Ordering {
    for i in (0..4).rev() {
        match a[i].cmp(&b[i]) {
            Ordering::Equal => {}
            ord => return ord,
        }
    }
    Ordering::Equal
}

fn add_u256_u64(mut a: [u64; 4], rhs: u64) -> Option<[u64; 4]> {
    let mut carry = rhs;
    for limb in &mut a {
        let (sum, overflow) = limb.overflowing_add(carry);
        *limb = sum;
        carry = u64::from(overflow);
    }
    if carry == 0 { Some(a) } else { None }
}

fn sub_u256_wrapping(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut borrow = false;
    for i in 0..4 {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(u64::from(borrow));
        out[i] = d2;
        borrow = b1 || b2;
    }
    out
}

fn mul_u256_u64(a: [u64; 4], b: u64) -> Option<[u64; 4]> {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    let factor = u128::from(b);
    for i in 0..4 {
        let prod = u128::from(a[i]) * factor + carry;
        out[i] = prod as u64;
        carry = prod >> 64;
    }
    if carry == 0 { Some(out) } else { None }
}

fn shl1_with_lsb(a: [u64; 4], lsb: u64) -> ([u64; 4], bool) {
    let hi = (a[3] >> 63) != 0;
    let out = [
        (a[0] << 1) | lsb,
        (a[1] << 1) | (a[0] >> 63),
        (a[2] << 1) | (a[1] >> 63),
        (a[3] << 1) | (a[2] >> 63),
    ];
    (out, hi)
}

fn div_u256(num: [u64; 4], den: [u64; 4]) -> Option<[u64; 4]> {
    if den == [0; 4] {
        return None;
    }
    let mut quot = [0u64; 4];
    let mut rem = [0u64; 4];
    for bit in (0..256).rev() {
        let num_bit = (num[bit / 64] >> (bit % 64)) & 1;
        let (shifted, rem_hi) = shl1_with_lsb(rem, num_bit);
        if rem_hi || cmp_u256(&shifted, &den) != Ordering::Less {
            rem = sub_u256_wrapping(shifted, den);
            quot[bit / 64] |= 1u64 << (bit % 64);
        } else {
            rem = shifted;
        }
    }
    Some(quot)
}

fn encode_compact(value: [u64; 4]) -> u32 {
    let bytes = u256_to_le_bytes(value);
    let mut size = 32usize;
    while size > 0 && bytes[size - 1] == 0 {
        size -= 1;
    }
    if size == 0 {
        return 0;
    }
    let mut word = match size {
        1 => u32::from(bytes[0]) << 16,
        2 => (u32::from(bytes[1]) << 16) | (u32::from(bytes[0]) << 8),
        _ => {
            (u32::from(bytes[size - 1]) << 16)
                | (u32::from(bytes[size - 2]) << 8)
                | u32::from(bytes[size - 3])
        }
    };
    if (word & 0x0080_0000) != 0 {
        word >>= 8;
        size += 1;
    }
    ((size as u32) << 24) | word
}

/// Computes per-block proof-of-work `floor(2^256 / (target + 1))` as four
/// little-endian 64-bit limbs (low limb first).
pub fn block_work(network: Network, bits: u32) -> Result<[u64; 4], Error> {
    let target_bytes = derive_target(bits, pow_limit(network)).map_err(map_target_err)?;
    let target = u256_from_le_bytes(&target_bytes);
    let denom = add_u256_u64(target, 1).ok_or(Error::Invalid("target overflow"))?;
    let inverted = [!target[0], !target[1], !target[2], !target[3]];
    let quotient = div_u256(inverted, denom).ok_or(Error::Invalid("division by zero"))?;
    add_u256_u64(quotient, 1).ok_or(Error::Invalid("work overflow"))
}

/// Computes expected compact `nBits` for the candidate block at `parent_height + 1`.
///
/// On difficulty period boundaries (`(parent_height + 1) % 2016 == 0` on mainnet,
/// `% 144 == 0` on default regtest), `epoch_first_time` must supply the period-start
/// ancestor timestamp; otherwise returns `Error::Deferred`.
pub fn next_bits(
    network: Network,
    parent_height: u32,
    parent_bits: u32,
    parent_time: u32,
    epoch_first_time: Option<u32>,
) -> Result<u32, Error> {
    let plan = retarget::plan_next_bits(
        network,
        parent_height,
        parent_bits,
        parent_time,
        epoch_first_time,
    );
    if plan == RetargetPlan::InvalidHeight {
        return Err(Error::Invalid("candidate height out of range"));
    }
    if plan == RetargetPlan::InvalidRegtestParentBits {
        return Err(Error::Invalid("regtest parent bits must be pow limit"));
    }
    let parent_bytes = derive_target(parent_bits, pow_limit(network)).map_err(map_target_err)?;
    let clamped_timespan = match plan {
        RetargetPlan::Retarget(span) => span,
        RetargetPlan::Unchanged(bits) => return Ok(bits),
        _ => return Err(Error::Deferred("missing epoch first timestamp")),
    };
    let parent_target = u256_from_le_bytes(&parent_bytes);
    let scaled = mul_u256_u64(parent_target, clamped_timespan)
        .ok_or(Error::Invalid("retarget multiplication overflow"))?;
    let mut new_target = div_u256(scaled, [POW_TARGET_TIMESPAN as u64, 0, 0, 0])
        .ok_or(Error::Invalid("retarget division failed"))?;
    let limit = u256_from_le_bytes(&POW_LIMIT_MAINNET);
    if cmp_u256(&new_target, &limit) == Ordering::Greater {
        new_target = limit;
    }
    Ok(encode_compact(new_target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mainnet_epoch_and_non_boundary() {
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x1d00_ffff,
                1_262_152_739,
                Some(1_261_130_161)
            ),
            Ok(0x1d00_d86a)
        );
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x1d00_ffff,
                1_604_800,
                Some(1_000_000)
            ),
            Ok(0x1c7f_ff80)
        );
        assert_eq!(
            next_bits(Network::Mainnet, 2014, 0x1c7f_ff80, 1_000, None),
            Ok(0x1c7f_ff80)
        );
        assert_eq!(
            next_bits(Network::Mainnet, 1, 0x0400_0001, 1_000, None),
            Ok(0x0400_0001)
        );
        assert!(matches!(
            next_bits(Network::Mainnet, 2015, 0x1d00_ffff, 1_000, None),
            Err(Error::Deferred(_))
        ));
        assert!(matches!(
            next_bits(Network::Mainnet, 2015, 0x207f_ffff, 1_000, None),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            next_bits(
                Network::Mainnet,
                i32::MAX as u32,
                0x1d00_ffff,
                1_000,
                Some(0)
            ),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            next_bits(Network::Mainnet, u32::MAX, 0x1d00_ffff, 1_000, Some(0)),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn mainnet_retarget_clamps_and_underflow() {
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x1d00_ffff,
                900_000,
                Some(1_000_000)
            ),
            Ok(0x1c3f_ffc0)
        );
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x1d00_ffff,
                10_000_000,
                Some(1_000_000)
            ),
            Ok(0x1d00_ffff)
        );
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x1c0f_ffff,
                10_000_000,
                Some(1_000_000)
            ),
            Ok(0x1c3f_fffc)
        );
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x1c20_0000,
                10_000_000,
                Some(1_000_000)
            ),
            Ok(0x1d00_8000)
        );
        assert_eq!(
            next_bits(
                Network::Mainnet,
                2015,
                0x0101_0000,
                1_000_000,
                Some(1_000_000)
            ),
            Ok(0x0000_0000)
        );
    }

    #[test]
    fn regtest_no_retarget_and_guards() {
        assert_eq!(
            next_bits(Network::Regtest, 0, REGTEST_POW_LIMIT_BITS, 1_000, None),
            Ok(REGTEST_POW_LIMIT_BITS)
        );
        assert_eq!(
            next_bits(
                Network::Regtest,
                143,
                REGTEST_POW_LIMIT_BITS,
                9_000_000,
                Some(1_296_688_602)
            ),
            Ok(REGTEST_POW_LIMIT_BITS)
        );
        assert!(matches!(
            next_bits(Network::Regtest, 143, REGTEST_POW_LIMIT_BITS, 1_000, None),
            Err(Error::Deferred(_))
        ));
        assert!(matches!(
            next_bits(Network::Regtest, 143, 0x1d00_ffff, 1_000, None),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn compact_sign_boundaries() {
        assert_eq!(encode_compact([0; 4]), 0);
        assert_eq!(encode_compact([0x7f, 0, 0, 0]), 0x017f_0000);
        assert_eq!(encode_compact([0x80, 0, 0, 0]), 0x0200_8000);
        assert_eq!(encode_compact([0x7fff, 0, 0, 0]), 0x027f_ff00);
        assert_eq!(encode_compact([0x8001, 0, 0, 0]), 0x0300_8001);
        assert_eq!(encode_compact([0x7f_ffff, 0, 0, 0]), 0x037f_ffff);
        assert_eq!(encode_compact([0x80_00ff, 0, 0, 0]), 0x0400_8000);
        assert_eq!(encode_compact([0x7fff_ffff, 0, 0, 0]), 0x047f_ffff);
        assert_eq!(encode_compact([0x8000_0000, 0, 0, 0]), 0x0500_8000);
        assert_eq!(
            encode_compact(u256_from_le_bytes(&POW_LIMIT_MAINNET)),
            0x1d00_ffff
        );
        assert_eq!(
            encode_compact(u256_from_le_bytes(&POW_LIMIT_REGTEST)),
            0x207f_ffff
        );
    }

    #[test]
    fn block_work_vectors_and_bounds() {
        assert_eq!(
            block_work(Network::Mainnet, 0x1d00_ffff),
            Ok([0x0001_0001_0001, 0, 0, 0])
        );
        assert_eq!(block_work(Network::Regtest, 0x207f_ffff), Ok([2, 0, 0, 0]));
        let max_work = [0, 0, 0, 0x8000_0000_0000_0000];
        assert_eq!(block_work(Network::Mainnet, 0x0101_0000), Ok(max_work));
        assert_eq!(block_work(Network::Regtest, 0x0300_0001), Ok(max_work));
        assert_eq!(
            block_work(Network::Mainnet, 0x0102_0000),
            Ok([0x5555_5555_5555_5555; 4])
        );
        for bits in [
            0x0000_0000,
            0x0100_ffff,
            0x0180_0000,
            0x1d80_ffff,
            0x2201_0000,
            0x207f_ffff,
        ] {
            assert!(matches!(
                block_work(Network::Mainnet, bits),
                Err(Error::Invalid(_))
            ));
        }
        assert!(matches!(
            block_work(Network::Regtest, 0x2100_8000),
            Err(Error::Invalid(_))
        ));
    }
}
