#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

pub open spec fn work_int(w: [u64; 4]) -> int {
    (((w@[3] as int) * 0x1_0000_0000_0000_0000int + (w@[2] as int))
        * 0x1_0000_0000_0000_0000int
        + (w@[1] as int))
        * 0x1_0000_0000_0000_0000int
        + (w@[0] as int)
}

pub open spec fn u256_modulus() -> int {
    0x1_0000_0000_0000_0000int
        * 0x1_0000_0000_0000_0000int
        * 0x1_0000_0000_0000_0000int
        * 0x1_0000_0000_0000_0000int
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(res =>
    requires
        carry <= 1,
    ensures
        res.1 <= 1,
        (res.0 as int) + (res.1 as int) * 0x1_0000_0000_0000_0000int
            == (x as int) + (y as int) + (carry as int),
))]
fn add_limb(x: u64, y: u64, carry: u128) -> (u64, u128) {
    let base: u128 = 0x1_0000_0000_0000_0000;
    let sum = (x as u128) + (y as u128) + carry;
    if sum >= base {
        ((sum - base) as u64, 1)
    } else {
        (sum as u64, 0)
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures
        match result {
            Some(sum) =>
                work_int(a) + work_int(b) < u256_modulus()
                && work_int(sum) == work_int(a) + work_int(b),
            None => work_int(a) + work_int(b) >= u256_modulus(),
        }
))]
pub fn add_work(a: [u64; 4], b: [u64; 4]) -> Option<[u64; 4]> {
    let (l0, c0) = add_limb(a[0], b[0], 0);
    let (l1, c1) = add_limb(a[1], b[1], c0);
    let (l2, c2) = add_limb(a[2], b[2], c1);
    let (l3, c3) = add_limb(a[3], b[3], c2);
    if c3 != 0 {
        None
    } else {
        Some([l0, l1, l2, l3])
    }
}

#[cfg(test)]
mod tests {
    use super::add_work;

    #[test]
    fn zero_identity_and_nominal_work() {
        let x = [1, 2, 3, 4];
        assert_eq!(add_work([0; 4], [0; 4]), Some([0; 4]));
        assert_eq!(add_work(x, [0; 4]), Some(x));
        assert_eq!(add_work([0; 4], x), Some(x));
        assert_eq!(add_work([u64::MAX; 4], [0; 4]), Some([u64::MAX; 4]));
        assert_eq!(add_work([2, 0, 0, 0], [2, 0, 0, 0]), Some([4, 0, 0, 0]));
        assert_eq!(
            add_work([0x1_0000_0000, 0, 0, 0], [0x1_0000_0000, 0, 0, 0]),
            Some([0x2_0000_0000, 0, 0, 0])
        );
    }

    #[test]
    fn carry_across_every_limb_boundary() {
        assert_eq!(
            add_work([u64::MAX, 0, 0, 0], [1, 0, 0, 0]),
            Some([0, 1, 0, 0])
        );
        assert_eq!(
            add_work([0, u64::MAX, 0, 0], [0, 1, 0, 0]),
            Some([0, 0, 1, 0])
        );
        assert_eq!(
            add_work([0, 0, u64::MAX, 0], [0, 0, 1, 0]),
            Some([0, 0, 0, 1])
        );
        assert_eq!(
            add_work([u64::MAX, u64::MAX, u64::MAX, 0], [1, 0, 0, 0]),
            Some([0, 0, 0, 1])
        );
        assert_eq!(
            add_work([u64::MAX, u64::MAX, u64::MAX, u64::MAX - 1], [1, 0, 0, 0]),
            Some([0, 0, 0, u64::MAX])
        );
    }

    #[test]
    fn max_limb_sum_with_carry_in_and_commutativity() {
        assert_eq!(
            add_work(
                [u64::MAX, u64::MAX, u64::MAX, 0],
                [u64::MAX, u64::MAX, u64::MAX, 0],
            ),
            Some([u64::MAX - 1, u64::MAX, u64::MAX, 1])
        );
        assert_eq!(
            add_work([u64::MAX, u64::MAX, 0, 0], [1, u64::MAX, 0, 0]),
            Some([0, u64::MAX, 1, 0])
        );

        let a = [
            0x8000_0000_0000_0001,
            0x1234_5678_9abc_def0,
            0xffff_ffff_ffff_ffff,
            0x0000_0000_0000_0005,
        ];
        let b = [
            0x8000_0000_0000_0002,
            0xedcb_a987_6543_210f,
            0x0000_0000_0000_0000,
            0x0000_0000_0000_000a,
        ];
        assert_eq!(add_work(a, b), Some([3, 0, 0, 0x10]));
        assert_eq!(add_work(b, a), Some([3, 0, 0, 0x10]));
    }

    #[test]
    fn exact_overflow_boundary() {
        assert_eq!(
            add_work([u64::MAX - 1, u64::MAX, u64::MAX, u64::MAX], [1, 0, 0, 0],),
            Some([u64::MAX; 4])
        );
        assert_eq!(
            add_work([0, 0, 0, u64::MAX], [u64::MAX, u64::MAX, u64::MAX, 0]),
            Some([u64::MAX; 4])
        );
        assert_eq!(add_work([u64::MAX; 4], [1, 0, 0, 0]), None);
        assert_eq!(
            add_work([1, 0, 0, u64::MAX], [u64::MAX, u64::MAX, u64::MAX, 0]),
            None
        );
        assert_eq!(add_work([0, 0, 0, u64::MAX], [0, 0, 0, 1]), None);
        assert_eq!(add_work([0, 0, 0, 1u64 << 63], [0, 0, 0, 1u64 << 63]), None);
        assert_eq!(add_work([u64::MAX; 4], [u64::MAX; 4]), None);
    }
}
