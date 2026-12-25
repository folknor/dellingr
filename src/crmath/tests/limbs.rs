//! Synthetic helper inputs. These exercise the arithmetic contracts even
//! where the coefficients or range reduction exclude a case in the kernel.

use super::super::{
    atan2::Tint,
    dint::{Dint, v1, v2},
    qint::{self, Qint},
    trig_dint::software as trig,
};
use super::oracle::EXACT;
use libbeef::{BigFloat, Rounding};

const TOP: u64 = 1 << 63;

// Common representation with the exponent of the leading bit. Shorter
// operations read only a prefix, even when the destination retains a tail.
pub(in crate::crmath) trait Wide: Copy + PartialEq + std::fmt::Debug {
    fn new(words: [u64; 4], ex: i64, sgn: u64) -> Self;
    fn parts(self) -> ([u64; 4], i64, u64);

    fn exact(self, count: usize) -> BigFloat {
        let (words, ex, sgn) = self.parts();
        let mut n = BigFloat::from_u64(0);
        for &word in &words[..count] {
            n = n.mul_exp2(64).add(&BigFloat::from_u64(word), EXACT);
        }
        let n = n.mul_exp2(ex + 1 - 64 * count as i64);
        if sgn == 0 { n } else { n.neg() }
    }
}

impl Wide for Dint {
    fn new([hi, lo, ..]: [u64; 4], ex: i64, sgn: u64) -> Self {
        Self { hi, lo, ex, sgn }
    }

    fn parts(self) -> ([u64; 4], i64, u64) {
        ([self.hi, self.lo, 0, 0], self.ex, self.sgn)
    }
}

impl Wide for Tint {
    fn new([h, m, l, _]: [u64; 4], ex: i64, sgn: u64) -> Self {
        Self {
            h,
            m,
            l,
            ex: ex + 1,
            sgn,
        }
    }

    fn parts(self) -> ([u64; 4], i64, u64) {
        ([self.h, self.m, self.l, 0], self.ex - 1, self.sgn)
    }
}

impl Wide for Qint {
    fn new([hh, hl, lh, ll]: [u64; 4], ex: i64, sgn: u64) -> Self {
        Self {
            hh,
            hl,
            lh,
            ll,
            ex,
            sgn,
        }
    }

    fn parts(self) -> ([u64; 4], i64, u64) {
        ([self.hh, self.hl, self.lh, self.ll], self.ex, self.sgn)
    }
}

fn patterns(count: usize) -> Vec<[u64; 4]> {
    let mut one = [TOP, 0, 0, 0];
    let mut cases = vec![one];
    for i in 0..count {
        let mut next = one;
        next[i] += 1;
        cases.push(next);
        let mut below = one;
        below[i..count].fill(u64::MAX);
        cases.push(below);
    }
    one[count - 1] |= 5;
    cases.push(one);
    cases
}

fn check<T: Wide>(
    a: T,
    b: impl std::fmt::Debug + Copy,
    got: T,
    count: usize,
    expected: &BigFloat,
    bound: u64,
) {
    let (words, ex, _) = got.parts();
    let actual = got.exact(count);
    if expected.is_zero() {
        assert!(actual.is_zero(), "{a:?}, {b:?} gave {got:?}");
        return;
    }
    assert!(words[0] >= TOP, "unnormalised {got:?} from {a:?}, {b:?}");
    let error = actual.sub(expected, EXACT).abs();
    let limit = BigFloat::from_u64(bound).mul_exp2(ex + 1 - 64 * count as i64);
    assert!(
        error.is_zero() || error < limit,
        "{a:?}, {b:?} gave {got:?}, error {error:?}, strict bound {limit:?}"
    );
}

pub(in crate::crmath) fn sums<T: Wide>(count: usize, add: fn(&T, &T) -> T, sterbenz: bool) {
    let cases = patterns(count);
    for gap in [
        0, 1, 2, 3, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256, 257, 1074,
    ] {
        for &x in &cases {
            let a = T::new(x, 0, 0);
            let left = a.exact(count);
            for &y in &cases {
                for sign in [0, 1] {
                    let b = T::new(y, -gap, sign);
                    let expected = left.add(&b.exact(count), EXACT);
                    // With a one-binade gap the ratio is <= 2 iff x <= y.
                    let exact = sign == 1 && (gap == 0 || (sterbenz && gap == 1 && x <= y));
                    let bound = if exact { 0 } else { 2 };
                    let got = add(&a, &b);
                    assert_eq!(got, add(&b, &a), "{a:?} + {b:?}");
                    check(a, b, got, count, &expected, bound);
                }
            }
        }
    }
}

pub(in crate::crmath) fn products<T: Wide>(
    left: usize,
    right: usize,
    out: usize,
    bound: u64,
    mul: fn(&T, &T) -> T,
) {
    let rhs = patterns(right);
    for x in patterns(left) {
        let a = T::new(x, -4, 1);
        for &y in &rhs {
            let b = T::new(y, 7, 0);
            let expected = a.exact(left).mul(&b.exact(right), EXACT);
            check(a, b, mul(&a, &b), out, &expected, bound);
        }
    }
}

#[test]
fn alignment_and_cancellation() {
    sums(1, v2::add_dint_11, false);
    sums(2, v2::add_dint, true);
    sums(2, qint::add_qint_22, false);
    sums(4, qint::add_qint, true);
}

#[test]
fn product_carries() {
    products(2, 2, 2, 4, v1::mul_dint);
    products(2, 2, 2, 6, v2::mul_dint);
    products(2, 1, 2, 2, v2::mul_dint_21);
    products(1, 1, 2, 0, v2::mul_dint_11);
    // Tangent puts the binary point before the leading bit. Compensate
    // for one extra factor of two in the inputs relative to the output.
    products(2, 2, 2, 6, |a, b| {
        let mut r = trig::mul_dint(a, b);
        r.ex += 1;
        r
    });
    products(2, 1, 2, 2, |a, b| {
        let mut r = trig::mul_dint_21(a, b);
        r.ex += 1;
        r
    });
    products(4, 4, 4, 14, qint::mul_qint);
    products(3, 3, 4, 6, qint::mul_qint_33);
    products(4, 1, 4, 2, qint::mul_qint_41);
    products(3, 1, 4, 0, qint::mul_qint_31);
    products(2, 2, 4, 0, qint::mul_qint_22);
    products(2, 1, 4, 0, qint::mul_qint_21);
    products(1, 1, 4, 0, qint::mul_qint_11);
}

#[test]
fn small_integer_products() {
    for k in [-1074, -3, -1, 0, 1, 2, 3, 1023, 2047] {
        let factor = BigFloat::from_i64(k);
        for words in patterns(2) {
            let a = Dint::new(words, -1, 0);
            let expected = a.exact(2).mul(&factor, EXACT);
            check(a, k, v1::mul_dint_2(k, &a), 2, &expected, 1);
            check(a, k, v2::mul_dint_int64(&a, k), 2, &expected, 1);
        }
        for words in patterns(4) {
            let a = Qint::new(words, -1, 0);
            let expected = a.exact(4).mul(&factor, EXACT);
            check(a, k, qint::mul_qint_2(k, &a), 4, &expected, 2);
        }
    }
}

#[test]
fn normalisation_at_each_subnormal_exponent() {
    for bit in 0..=52 {
        for magnitude in [1u64 << bit, (2u64 << bit) - 1] {
            for sign in [0, 1] {
                let x = f64::from_bits(magnitude | (sign << 63));
                let expected = BigFloat::from_f64(x);
                assert_eq!(v1::dint_fromd(x).exact(2), expected);
                assert_eq!(v2::dint_fromd(x).exact(2), expected);
                assert_eq!(qint::qint_fromd(x).exact(4), expected);
                let t = trig::dint_fromd(x);
                assert_eq!(t.exact(2).mul_exp2(-1), expected);
                assert_eq!(trig::dint_tod(&t).to_bits(), x.to_bits());
            }
        }
    }
}

#[test]
fn conversions_with_nonzero_sticky_bits() {
    // The logarithm and fixed-point sine/cosine conversions assume
    // midpoints have already been excluded by the kernel's error analysis.
    for shift in 0..64 {
        let mid = (1u128 << 127) | (1 << 74);
        for r in [(mid >> shift) - 1, (mid >> shift) + 1] {
            for sign in [0, 1] {
                let a = Dint::new([(r >> 64) as u64, r as u64, 0, 0], -1, sign);
                let x = a.exact(2);
                let expected = x.to_f64(Rounding::NearestEven);
                let got = super::super::sin::software::u128_tod(r, sign as usize);
                assert_eq!(got.to_bits(), expected.to_bits(), "{a:?}");
                if shift == 0 {
                    assert_eq!(v1::dint_tod(&a).to_bits(), expected.to_bits());
                }
            }
        }
    }
}
