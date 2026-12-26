use crate::tapsighash::{tagged_hash, tapleaf_hash};
use crate::witness::{
    TAPROOT_CONTROL_MAX_NODE_COUNT, TAPROOT_LEAF_MASK, TaprootControlBlock, TaprootLeafKind,
};
use crate::{Error, Hash};

const TAG_TAPBRANCH: &[u8] = b"TapBranch";
const TAG_TAPTWEAK: &[u8] = b"TapTweak";

/// Verified BIP341 script-path commitment outputs for downstream execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedControl {
    pub leaf_kind: TaprootLeafKind,
    pub tapleaf_hash: Hash,
    pub merkle_root: Hash,
    pub tweak_hash: Hash,
}

/// Computes `tagged_hash("TapBranch", min(a, b) || max(a, b))` under unsigned byte order.
pub fn tapbranch_hash(a: &Hash, b: &Hash, sha256: &impl Fn(&[u8]) -> Hash) -> Result<Hash, Error> {
    let (left, right) = if a < b { (a, b) } else { (b, a) };
    let mut buf = [0u8; 64];
    buf[..32].copy_from_slice(left);
    buf[32..].copy_from_slice(right);
    tagged_hash(TAG_TAPBRANCH, &buf, sha256)
}

/// Folds `merkle_path` siblings from `leaf_hash` to the BIP341 Merkle root.
pub fn compute_merkle_root(
    leaf_hash: Hash,
    merkle_path: &[Hash],
    sha256: &impl Fn(&[u8]) -> Hash,
) -> Result<Hash, Error> {
    if merkle_path.len() > TAPROOT_CONTROL_MAX_NODE_COUNT {
        return Err(Error::Invalid("taproot control block depth exceeds limit"));
    }
    let mut root = leaf_hash;
    for node in merkle_path {
        root = tapbranch_hash(&root, node, sha256)?;
    }
    Ok(root)
}

/// Computes `tagged_hash("TapTweak", internal_key || merkle_root)`.
pub fn taptweak_hash(
    internal_key: &Hash,
    merkle_root: &Hash,
    sha256: &impl Fn(&[u8]) -> Hash,
) -> Result<Hash, Error> {
    let mut buf = [0u8; 64];
    buf[..32].copy_from_slice(internal_key);
    buf[32..].copy_from_slice(merkle_root);
    tagged_hash(TAG_TAPTWEAK, &buf, sha256)
}

/// Validates a BIP341 script-path control commitment before applying leaf policy.
/// `check_tweak` receives `(internal_key, tweak_digest, output_key, parity)` (`parity` in `0..=1`).
pub fn verify_control_commitment(
    control: &TaprootControlBlock<'_>,
    script: &[u8],
    output_key: &Hash,
    discourage_upgradable_leaf: bool,
    sha256: &impl Fn(&[u8]) -> Hash,
    check_tweak: &impl Fn(&Hash, &Hash, &Hash, u8) -> bool,
) -> Result<VerifiedControl, Error> {
    let (leaf_version, parity) = (control.leaf_version(), control.output_key_parity());
    if (leaf_version & !TAPROOT_LEAF_MASK) != 0 || parity > 1 {
        return Err(Error::Invalid("invalid taproot control version bits"));
    }
    if control.merkle_path().len() > TAPROOT_CONTROL_MAX_NODE_COUNT {
        return Err(Error::Invalid("taproot control block depth exceeds limit"));
    }
    let tapleaf_hash = tapleaf_hash(leaf_version, script, sha256)?;
    let merkle_root = compute_merkle_root(tapleaf_hash, control.merkle_path(), sha256)?;
    let internal_key = control.internal_key();
    let tweak_hash = taptweak_hash(internal_key, &merkle_root, sha256)?;
    if !check_tweak(internal_key, &tweak_hash, output_key, parity) {
        return Err(Error::Invalid("WITNESS_PROGRAM_MISMATCH"));
    }
    let leaf_kind = control.leaf_kind();
    if discourage_upgradable_leaf && matches!(leaf_kind, TaprootLeafKind::Unknown(_)) {
        return Err(Error::Invalid("discourage upgradable taproot leaf version"));
    }
    Ok(VerifiedControl {
        leaf_kind,
        tapleaf_hash,
        merkle_root,
        tweak_hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::witness::TAPROOT_CONTROL_MAX_SIZE;
    use alloc::vec::Vec;
    use core::cell::{Cell, RefCell};

    fn test_hash(data: &[u8]) -> Hash {
        let mut s = [
            0x6a09_e667_f3bc_c908u64,
            0xbb67_ae85_84ca_a73b,
            0x3c6e_f372_fe94_f82b,
            0xa54f_f53a_5f1d_36f1,
        ];
        for (i, &b) in data.iter().enumerate() {
            let l = i & 3;
            s[l] = s[l]
                .wrapping_add((b as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                .rotate_left(17)
                ^ s[(l + 1) & 3].wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        let mut out = [0u8; 32];
        for r in 0..4 {
            let w = s[r]
                .wrapping_add((data.len() as u64).wrapping_mul(0x94d0_49bb_1331_11eb))
                .rotate_left(29)
                ^ s[(r + 3) & 3];
            out[r * 8..(r + 1) * 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn make_control(header: u8, internal: Hash, path: &[Hash]) -> Vec<u8> {
        let mut out = Vec::with_capacity(33 + path.len() * 32);
        out.push(header);
        out.extend_from_slice(&internal);
        for n in path {
            out.extend_from_slice(n);
        }
        out
    }

    #[test]
    fn branch_sorting_and_tweak_order() {
        let calls = RefCell::new(Vec::<Vec<u8>>::new());
        let rec = |d: &[u8]| {
            calls.borrow_mut().push(Vec::from(d));
            test_hash(d)
        };
        let (lo, hi) = ([0x7fu8; 32], [0x80u8; 32]);
        let h1 = tapbranch_hash(&hi, &lo, &rec).unwrap();
        {
            let c = calls.borrow();
            assert_eq!(
                (&c[0][..], &c[1][64..96], &c[1][96..128]),
                (TAG_TAPBRANCH, &lo[..], &hi[..])
            );
        }
        calls.borrow_mut().clear();
        assert_eq!(tapbranch_hash(&lo, &hi, &rec).unwrap(), h1);
        assert_eq!(
            tapbranch_hash(&lo, &lo, &test_hash).unwrap(),
            tagged_hash(TAG_TAPBRANCH, &[0x7fu8; 64], &test_hash).unwrap()
        );
        calls.borrow_mut().clear();
        let _ = taptweak_hash(&hi, &lo, &rec).unwrap();
        {
            let c = calls.borrow();
            assert_eq!(
                (&c[0][..], &c[1][64..96], &c[1][96..128]),
                (TAG_TAPTWEAK, &hi[..], &lo[..])
            );
        }
    }

    #[test]
    fn depth_boundaries_and_fold_order() {
        let (ik, ok, n0, n1) = ([0x11u8; 32], [0x22u8; 32], [0xaa; 32], [0xbb; 32]);
        let (c0, c2) = (
            make_control(0xc0, ik, &[]),
            make_control(0xc0, ik, &[n0, n1]),
        );
        let p0 = TaprootControlBlock::parse(&c0).unwrap();
        let v0 =
            verify_control_commitment(&p0, &[], &ok, true, &test_hash, &|_, _, _, _| true).unwrap();
        assert_eq!(
            (v0.merkle_root, v0.tweak_hash),
            (
                v0.tapleaf_hash,
                taptweak_hash(&ik, &v0.tapleaf_hash, &test_hash).unwrap()
            )
        );
        assert_ne!(
            verify_control_commitment(&p0, &[0x51], &ok, true, &test_hash, &|_, _, _, _| true)
                .unwrap()
                .tapleaf_hash,
            v0.tapleaf_hash
        );
        let v2 = verify_control_commitment(
            &TaprootControlBlock::parse(&c2).unwrap(),
            &[0x51],
            &ok,
            false,
            &test_hash,
            &|_, _, _, _| true,
        )
        .unwrap();
        let exp = tapbranch_hash(
            &tapbranch_hash(&v2.tapleaf_hash, &n0, &test_hash).unwrap(),
            &n1,
            &test_hash,
        )
        .unwrap();
        let rev = tapbranch_hash(
            &tapbranch_hash(&v2.tapleaf_hash, &n1, &test_hash).unwrap(),
            &n0,
            &test_hash,
        )
        .unwrap();
        assert_eq!((v2.merkle_root, v2.merkle_root != rev), (exp, true));
        let mut c128 = [0x33u8; TAPROOT_CONTROL_MAX_SIZE];
        c128[0] = 0xc1;
        assert!(
            verify_control_commitment(
                &TaprootControlBlock::parse(&c128).unwrap(),
                &[0x51],
                &ok,
                true,
                &test_hash,
                &|_, _, _, _| true
            )
            .is_ok()
        );
        let calls = Cell::new(0usize);
        let over = [[0u8; 32]; TAPROOT_CONTROL_MAX_NODE_COUNT + 1];
        assert_eq!(
            compute_merkle_root([0u8; 32], &over, &|d| {
                calls.set(calls.get() + 1);
                test_hash(d)
            }),
            Err(Error::Invalid("taproot control block depth exceeds limit"))
        );
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn callback_wiring_version_bits_and_policy_order() {
        let (ik, ok) = ([0x44u8; 32], [0x55u8; 32]);
        let seen = RefCell::new(None::<(Hash, Hash, Hash, u8)>);
        let cap = |k: &Hash, t: &Hash, o: &Hash, p: u8| {
            *seen.borrow_mut() = Some((*k, *t, *o, p));
            true
        };
        let (c_ev, c_od, c_unk) = (
            make_control(0xc0, ik, &[]),
            make_control(0xc1, ik, &[]),
            make_control(0xc3, ik, &[]),
        );
        let v0 = verify_control_commitment(
            &TaprootControlBlock::parse(&c_ev).unwrap(),
            &[0xac],
            &ok,
            true,
            &test_hash,
            &cap,
        )
        .unwrap();
        assert_eq!(
            (*seen.borrow(), v0.leaf_kind),
            (Some((ik, v0.tweak_hash, ok, 0)), TaprootLeafKind::Tapscript)
        );
        let v1 = verify_control_commitment(
            &TaprootControlBlock::parse(&c_od).unwrap(),
            &[0xac],
            &ok,
            true,
            &test_hash,
            &cap,
        )
        .unwrap();
        assert_eq!(
            (
                *seen.borrow(),
                v1.tapleaf_hash,
                v1.merkle_root,
                v1.tweak_hash
            ),
            (
                Some((ik, v1.tweak_hash, ok, 1)),
                v0.tapleaf_hash,
                v0.merkle_root,
                v0.tweak_hash
            )
        );
        let p_unk = TaprootControlBlock::parse(&c_unk).unwrap();
        let called = Cell::new(0usize);
        let rej = |k: &Hash, t: &Hash, o: &Hash, p: u8| {
            called.set(called.get() + 1);
            assert_eq!((*k, *o, p), (ik, ok, 1));
            assert_ne!(*t, v0.tweak_hash);
            false
        };
        assert_eq!(
            verify_control_commitment(&p_unk, &[0xac], &ok, true, &test_hash, &rej),
            Err(Error::Invalid("WITNESS_PROGRAM_MISMATCH"))
        );
        assert_eq!(
            (
                called.get(),
                verify_control_commitment(&p_unk, &[0xac], &ok, true, &test_hash, &|_, _, _, _| {
                    true
                })
            ),
            (
                1,
                Err(Error::Invalid("discourage upgradable taproot leaf version"))
            )
        );
        assert_eq!(
            verify_control_commitment(&p_unk, &[0xac], &ok, false, &test_hash, &|_, _, _, _| true)
                .unwrap()
                .leaf_kind,
            TaprootLeafKind::Unknown(0xc2)
        );
    }
}
