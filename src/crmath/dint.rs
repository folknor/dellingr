//! CORE-MATH's `dint64_t`: a 128-bit significand `hi:lo` with a binary
//! exponent and a sign. In `log`, `log10` and `pow` it represents
//! `(-1)^sgn * (hi:lo / 2^127) * 2^ex`
//! (normalised values have the top bit of `hi` set). Tangent divides by
//! 2^128 instead, so the same value has an exponent one higher.
//!
//! Upstream carries several copies of the arithmetic on this type whose
//! rounding behaviour differs. We correct alignment in the logarithm sum. The
//! operations live in per-source modules ([`v1`] for `log`/`log10`,
//! [`v2`] for `pow`). Tangent shares only [`v2::add_dint`], which depends
//! on exponent differences, and uses its own products and conversions in
//! `trig_dint`. Unsigned arithmetic wraps exactly as C unsigned arithmetic does.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Dint {
    pub(crate) hi: u64,
    pub(crate) lo: u64,
    pub(crate) ex: i64,
    pub(crate) sgn: u64,
}

impl Dint {
    #[inline(always)]
    pub(crate) const fn r(&self) -> u128 {
        ((self.hi as u128) << 64) | self.lo as u128
    }

    #[inline(always)]
    pub(crate) fn set_r(&mut self, r: u128) {
        self.hi = (r >> 64) as u64;
        self.lo = r as u64;
    }
}

#[inline(always)]
fn cmp_i64(a: i64, b: i64) -> i32 {
    i32::from(a > b) - i32::from(a < b)
}

#[inline(always)]
fn cmp_u64(a: u64, b: u64) -> i32 {
    i32::from(a > b) - i32::from(a < b)
}

#[inline(always)]
fn cmp_u128(a: u128, b: u128) -> i32 {
    i32::from(a > b) - i32::from(a < b)
}

/// `(biased exponent - bias_offset, significand with hidden bit)` of `x`.
#[inline(always)]
fn fast_extract(x: f64, bias: i64) -> (i64, u64) {
    let u = x.to_bits();
    let e = ((u >> 52) & 0x7ff) as i64;
    let m = (u & (!0u64 >> 12)) + if e != 0 { 1u64 << 52 } else { 0 };
    (e - bias, m)
}

/// The arithmetic of `log/dint.h` and `log10/dint.h`.
pub(crate) mod v1 {
    use super::{Dint, fast_extract};

    pub(crate) const M_ONE: Dint = Dint {
        hi: 0x8000000000000000,
        lo: 0x0,
        ex: 0,
        sgn: 0x1,
    };
    /// log(2) with absolute error below 2^-129.97.
    pub(crate) const LOG2: Dint = Dint {
        hi: 0xb17217f7d1cf79ab,
        lo: 0xc9e3b39803f2f6af,
        ex: -1,
        sgn: 0x0,
    };
    /// 1/log(10) with absolute error below 2^-131.72.
    pub(crate) const ONE_OVER_LOG10: Dint = Dint {
        hi: 0xde5bd8a937287195,
        lo: 0x355baaafad33dc32,
        ex: -2,
        sgn: 0x0,
    };
    pub(crate) const ZERO: Dint = Dint {
        hi: 0x0,
        lo: 0x0,
        ex: 0,
        sgn: 0x0,
    };

    /// `addu_128`: wrapping sum and whether it carried.
    #[inline(always)]
    fn addu_128(a: u128, b: u128) -> (u128, bool) {
        let al = a as u64;
        let ah = (a >> 64) as u64;
        let bl = b as u64;
        let bh = (b >> 64) as u64;
        let rl = al.wrapping_add(bl);
        let rh = ah.wrapping_add(bh).wrapping_add(u64::from(rl < al));
        let carry = if rh == ah { rl < al } else { rh < ah };
        (((rh as u128) << 64) | rl as u128, carry)
    }

    /// Sum of normalised logarithm intermediates (or zeros), rounded once
    /// to nearest even. Error <= 1/2 ulp of the exact sum, including after
    /// cancellation. Upstream increments the smaller significand before
    /// shifting it, which can wrap all ones to zero even at a gap of one.
    pub(crate) fn add_dint(a: &Dint, b: &Dint) -> Dint {
        let sum = rounded_sum(a, b);
        debug_assert!(sum.r() == 0 || sum.hi >> 63 == 1);
        #[cfg(test)]
        tests::check_sum(a, b, &sum);
        sum
    }

    fn rounded_sum(a: &Dint, b: &Dint) -> Dint {
        const TOP: u128 = 1 << 127;
        if a.r() == 0 {
            return *b;
        }
        if b.r() == 0 {
            return *a;
        }
        let (a, b) = if (a.ex, a.r()) < (b.ex, b.r()) {
            (b, a)
        } else {
            (a, b)
        };
        let mut result = *a;
        let gap = a.ex - b.ex;
        let subtract = a.sgn != b.sgn;
        // Below a power of two the spacing halves. At gap 129 only
        // subtraction there can cross a midpoint (the tie keeps a).
        if gap > 128 {
            if gap == 129 && subtract && a.r() == TOP && b.r() > TOP {
                result.ex -= 1;
                result.set_r(u128::MAX);
            }
            return result;
        }

        // In units of a's last bit, keep the entire fractional part of b.
        let (whole, mut fraction) = match gap {
            0 => (b.r(), 0),
            128 => (0, b.r()),
            _ => (b.r() >> gap, b.r() << (128 - gap)),
        };
        let mut high;
        if subtract {
            high = a.r() - whole - u128::from(fraction != 0);
            fraction = fraction.wrapping_neg();
            if high == 0 {
                if fraction == 0 {
                    return ZERO;
                }
                // Only gap one can leave a nonzero sum below one unit.
                result.ex -= 128;
                result.set_r(fraction);
                return result;
            }
            let shift = high.leading_zeros();
            if shift != 0 {
                high = (high << shift) | (fraction >> (128 - shift));
                fraction <<= shift;
                result.ex -= i64::from(shift);
            }
        } else {
            let (sum, carry) = a.r().overflowing_add(whole);
            high = sum;
            if carry {
                // Preserve the discarded low bit as sticky for ties.
                fraction = (high << 127) | (fraction >> 1) | (fraction & 1);
                high = TOP | (high >> 1);
                result.ex += 1;
            }
        }
        if fraction > TOP || (fraction == TOP && high & 1 != 0) {
            let (rounded, carry) = high.overflowing_add(1);
            high = if carry { TOP } else { rounded };
            result.ex += i64::from(carry);
        }
        result.set_r(high);
        result
    }

    /// Multiply with 126 bits of accuracy.
    pub(crate) fn mul_dint(a: &Dint, b: &Dint) -> Dint {
        let mut t = (a.hi as u128) * (b.hi as u128);
        let m1 = (a.hi as u128) * (b.lo as u128);
        let m2 = (a.lo as u128) * (b.hi as u128);
        let (m, carry) = addu_128(m1, m2);
        // t.h += carry
        t = t.wrapping_add((u128::from(carry)) << 64);
        t = t.wrapping_add(m >> 64);
        // Ensure that hi starts with a 1.
        let ex = u64::from((t >> 127) == 0);
        if ex != 0 {
            t <<= 1;
        }
        t = t.wrapping_add((m as u64 >> 63) as u128);
        let mut r = Dint {
            hi: 0,
            lo: 0,
            ex: a
                .ex
                .wrapping_add(b.ex)
                .wrapping_sub(ex as i64)
                .wrapping_add(1),
            sgn: a.sgn ^ b.sgn,
        };
        r.set_r(t);
        r
    }

    /// Multiply by a small integer.
    pub(crate) fn mul_dint_2(b: i64, a: &Dint) -> Dint {
        if b == 0 {
            return ZERO;
        }
        let c = b.unsigned_abs();
        let sgn = if b < 0 { u64::from(a.sgn == 0) } else { a.sgn };
        let mut t = (a.hi as u128) * (c as u128);
        let th = (t >> 64) as u64;
        let mut m: i64 = if th != 0 {
            i64::from(th.leading_zeros())
        } else {
            64
        };
        t <<= m;
        // Callers pass |b| < 2^11, so hi * c < 2^75 and m >= 53: the shift by
        // m - 1 below is in range, as upstream assumes.
        let mut l = (a.lo as u128) * (c as u128);
        l = (l << (m - 1)) >> 63;
        let (mut s, carry) = addu_128(l, t);
        if carry {
            s = s.wrapping_add(s & 0x1);
            s = (1u128 << 127) | (s >> 1);
            m -= 1;
        }
        let mut r = Dint {
            hi: 0,
            lo: 0,
            ex: a.ex + 64 - m,
            sgn,
        };
        r.set_r(s);
        r
    }

    /// `x` as a [`Dint`], for normal or subnormal nonzero `x`.
    pub(crate) fn dint_fromd(b: f64) -> Dint {
        let (ex, hi) = fast_extract(b, 0x3ff);
        let t = i64::from(hi.leading_zeros());
        Dint {
            hi: hi << t,
            lo: 0,
            ex: ex - if t > 11 { t - 12 } else { 0 },
            sgn: u64::from(b < 0.0),
        }
    }

    /// Round to binary64 for results in the normal range. Upstream relies on
    /// the bits after the round bit never all being zero (the hardest input
    /// has 64 identical bits after it), so a sticky 2^-54 is always added.
    pub(crate) fn dint_tod(a: &Dint) -> f64 {
        let mut r = f64::from_bits((a.hi >> 11) | (0x3ffu64 << 52));
        let mut rd = h!("0x1p-54");
        if (a.hi >> 10) & 0x1 != 0 {
            rd += h!("0x1p-53");
        }
        r = f64::from_bits(r.to_bits() | (a.sgn << 63));
        r += if a.sgn == 0 { rd } else { -rd };
        let e = f64::from_bits(((a.ex.wrapping_add(1023) as u64) & 0x7ff) << 52);
        r * e
    }

    #[cfg(test)]
    mod tests {
        use super::{Dint, ZERO, add_dint};
        use libbeef::{BigFloat, BigFormat, ExpBits, Precision, Rounding};

        const EXACT: BigFormat = BigFormat {
            precision: Precision::Infinite,
            rounding: Rounding::NearestEven,
            exp_bits: ExpBits::Max,
            subnormal: false,
            radix_point_precision: false,
        };

        // Express all three values as signed integers in a common unit.
        fn integer(x: &Dint, base: i64) -> BigFloat {
            let n = BigFloat::from_u64(x.hi)
                .mul_exp2(64)
                .add(&BigFloat::from_u64(x.lo), EXACT)
                .mul_exp2(x.ex - base);
            if x.sgn == 0 { n } else { n.neg() }
        }

        // Also check the actual Horner and reconstruction sums reached by
        // both logarithms in the golden and oracle tests, on either backend.
        pub(super) fn check_sum(a: &Dint, b: &Dint, sum: &Dint) {
            for x in [a, b, sum] {
                assert!(x.r() == 0 || x.hi >> 63 == 1, "unnormalised {x:?}");
            }
            let base = a.ex.min(b.ex).min(sum.ex);
            let exact = integer(a, base).add(&integer(b, base), EXACT);
            let nearest = exact.round(BigFormat {
                precision: Precision::Bits(128),
                ..EXACT
            });
            assert_eq!(integer(sum, base), nearest, "{a:?} + {b:?} gave {sum:?}");
        }

        fn value(bits: u128, ex: i64, sgn: u64) -> Dint {
            Dint {
                hi: (bits >> 64) as u64,
                lo: bits as u64,
                ex,
                sgn,
            }
        }

        const TOP: u128 = 1 << 127;

        #[test]
        fn alignment_and_cancellation() {
            let one = value(TOP, 0, 0);
            let almost_minus_one = value(u128::MAX, -1, 1);
            assert_eq!(add_dint(&one, &almost_minus_one), value(TOP, -128, 0));
            assert_eq!(add_dint(&one, &value(TOP, 0, 1)), ZERO);
            assert_eq!(
                add_dint(&one, &value(TOP + 5, -3, 0)),
                value(TOP + (TOP >> 3) + 1, 0, 0)
            );
            assert_eq!(
                add_dint(&one, &value(TOP + 1, -129, 1)),
                value(u128::MAX, -1, 0)
            );
        }

        #[test]
        fn sums_across_alignment_gaps() {
            // Even and odd ties, carries through either limb and across
            // binades, and both orders of subtraction.
            for gap in (0..=130).chain([1074]) {
                for x in [TOP, TOP + 1, TOP + u128::from(u64::MAX), u128::MAX] {
                    let a = value(x, 0, 0);
                    for y in [TOP, TOP + 1, TOP + 5, u128::MAX - 1, u128::MAX] {
                        for sign in [0, 1] {
                            let b = value(y, -gap, sign);
                            assert_eq!(add_dint(&a, &b), add_dint(&b, &a));
                        }
                    }
                }
            }
        }
    }
}

/// The arithmetic of `pow/dint.h`, whose operations `tan.c` also copies.
pub(crate) mod v2 {
    use super::{Dint, cmp_i64, cmp_u64, cmp_u128, fast_extract};

    pub(crate) const M_ONE: Dint = Dint {
        hi: 0x8000000000000000,
        lo: 0x0,
        ex: 0,
        sgn: 0x1,
    };
    /// log(2) to nearest, absolute error below 2^-129.97.
    pub(crate) const LOG2: Dint = Dint {
        hi: 0xb17217f7d1cf79ab,
        lo: 0xc9e3b39803f2f6af,
        ex: -1,
        sgn: 0x0,
    };
    /// 2^12/log(2), absolute error below 2^-52.96.
    pub(crate) const LOG2_INV: Dint = Dint {
        hi: 0xb8aa3b295c17f0bc,
        lo: 0x0,
        ex: 12,
        sgn: 0x0,
    };
    /// Zero, with an exponent that makes `dint_tod(ZERO)` return 0.
    pub(crate) const ZERO: Dint = Dint {
        hi: 0x0,
        lo: 0x0,
        ex: -1076,
        sgn: 0x0,
    };

    #[inline(always)]
    pub(crate) fn dint_zero_p(a: &Dint) -> bool {
        a.hi == 0
    }

    /// Compare absolute values: -1, 0 or +1.
    #[inline(always)]
    pub(crate) fn cmp_dint_abs(a: &Dint, b: &Dint) -> i32 {
        if dint_zero_p(a) {
            return if dint_zero_p(b) { 0 } else { -1 };
        }
        if dint_zero_p(b) {
            return 1;
        }
        let c1 = cmp_i64(a.ex, b.ex);
        if c1 != 0 { c1 } else { cmp_u128(a.r(), b.r()) }
    }

    #[inline(always)]
    fn cmp_dint_11(a: &Dint, b: &Dint) -> i32 {
        let c1 = cmp_i64(a.ex, b.ex);
        if c1 != 0 { c1 } else { cmp_u64(a.hi, b.hi) }
    }

    /// Sum with error below 2 ulps; exact in the Sterbenz case.
    pub(crate) fn add_dint(a: &Dint, b: &Dint) -> Dint {
        if a.hi | a.lo == 0 {
            return *b;
        }
        let (a, b) = match cmp_dint_abs(a, b) {
            0 => {
                if a.sgn ^ b.sgn != 0 {
                    return ZERO;
                }
                let mut r = *a;
                r.ex += 1;
                return r;
            }
            -1 => (b, a),
            _ => (a, b),
        };
        // From now on |A| > |B|, thus a.ex >= b.ex.
        let aa = a.r();
        let mut bb = b.r();
        let k = (a.ex as u64).wrapping_sub(b.ex as u64);
        if k > 0 {
            bb = if k < 128 { bb >> k } else { 0 };
        }
        let sgn = a.sgn;
        let mut ex_r = a.ex;
        let c = if a.sgn ^ b.sgn != 0 {
            let mut c = aa.wrapping_sub(bb);
            // Alignment can round the provisional difference up to a
            // power of two. Recover the discarded half unit before
            // normalising, including MAX - MAX/2 at the Sterbenz endpoint.
            let mut ex = u64::from(c.leading_zeros());
            if k == 1 && c == 1 << 127 && b.lo & 1 != 0 {
                ex = 1;
            }
            if ex > 0 {
                c = if k == 1 {
                    // Sterbenz case.
                    (aa << ex).wrapping_sub(b.r() << (ex - 1))
                } else {
                    (aa << ex).wrapping_sub(bb << ex)
                };
                ex_r = ex_r.wrapping_sub(ex as i64);
                ex = u64::from(((c >> 64) as u64).leading_zeros());
            }
            c <<= ex;
            ex_r = ex_r.wrapping_sub(ex as i64);
            c
        } else {
            let mut c = aa.wrapping_add(bb);
            if c < aa {
                c = (1u128 << 127) | (c >> 1);
                ex_r += 1;
            }
            c
        };
        let mut r = Dint {
            hi: 0,
            lo: 0,
            ex: ex_r,
            sgn,
        };
        r.set_r(c);
        r
    }

    /// Sum of the high limbs, error below 2 ulps (64-bit). The next
    /// mul_dint_11 in pow ignores the low limb left by the previous product.
    pub(crate) fn add_dint_11(a: &Dint, b: &Dint) -> Dint {
        let destination_lo = b.lo;
        if a.hi == 0 {
            return *b;
        }
        if b.hi == 0 {
            return *a;
        }
        let (a, b) = match cmp_dint_11(a, b) {
            0 => {
                if a.sgn ^ b.sgn != 0 {
                    return ZERO;
                }
                let mut r = *a;
                r.ex += 1;
                return r;
            }
            -1 => (b, a),
            _ => (a, b),
        };
        let aa = a.hi;
        let k = (a.ex as u64).wrapping_sub(b.ex as u64);
        let bb = if k < 64 { b.hi >> k } else { 0 };
        let sgn = a.sgn;
        let mut ex_r = a.ex;
        let c: u64 = if a.sgn ^ b.sgn != 0 {
            let mut c = aa.wrapping_sub(bb);
            let mut ex = c.leading_zeros();
            if ex > 0 {
                // Across adjacent binades cancellation can expose the bit
                // lost to alignment. At 1 - (1 - 2^-64) it is half the
                // provisional difference. The small arguments of p_2 and
                // q_2 keep their products many binades below the coefficients.
                c = if k == 1 {
                    (aa << ex).wrapping_sub(b.hi << (ex - 1))
                } else {
                    c << ex
                };
                ex_r -= i64::from(ex);
                ex = c.leading_zeros();
            }
            c <<= ex;
            ex_r -= i64::from(ex);
            c
        } else {
            let mut c = aa.wrapping_add(bb);
            if c < aa {
                c = (1u64 << 63) | (c >> 1);
                ex_r += 1;
            }
            c
        };
        // Upstream writes only the high limb and leaves the destination's low
        // limb alone. Every upstream call is `add_dint_11(r, &C, r)`, so the
        // destination is the second operand, whose low limb survives (`b`
        // captured before any swap).
        Dint {
            hi: c,
            lo: destination_lo,
            ex: ex_r,
            sgn,
        }
    }

    /// Product with error below 6 ulps.
    pub(crate) fn mul_dint(a: &Dint, b: &Dint) -> Dint {
        let bh = b.hi as u128;
        let bl = b.lo as u128;
        let m1 = (a.hi as u128) * bl;
        let m2 = (a.lo as u128) * bh;
        let mut r = (a.hi as u128) * bh;
        r = r.wrapping_add((m1 >> 64) + (m2 >> 64));
        let ex = (r >> 127) as u64;
        r <<= 1 - ex;
        let mut out = Dint {
            hi: 0,
            lo: 0,
            ex: a.ex + b.ex + ex as i64,
            sgn: a.sgn ^ b.sgn,
        };
        out.set_r(r);
        out
    }

    /// Product assuming the low limb of `b` is zero; error below 2 ulps.
    pub(crate) fn mul_dint_21(a: &Dint, b: &Dint) -> Dint {
        let bh = b.hi as u128;
        let hi = (a.hi as u128) * bh;
        let lo = (a.lo as u128) * bh;
        let mut r = hi.wrapping_add(lo >> 64);
        let ex = (r >> 127) as u64;
        r <<= 1 - ex;
        let mut out = Dint {
            hi: 0,
            lo: 0,
            ex: a.ex + b.ex + ex as i64,
            sgn: a.sgn ^ b.sgn,
        };
        out.set_r(r);
        out
    }

    /// Exact product assuming both low limbs are zero.
    pub(crate) fn mul_dint_11(a: &Dint, b: &Dint) -> Dint {
        let mut r = (a.hi as u128) * (b.hi as u128);
        let ex = (r >> 127) as u64;
        r <<= 1 - ex;
        let mut out = Dint {
            hi: 0,
            lo: 0,
            ex: a.ex + b.ex + ex as i64,
            sgn: a.sgn ^ b.sgn,
        };
        out.set_r(r);
        out
    }

    /// Product with a small integer, error below 1 ulp.
    pub(crate) fn mul_dint_int64(a: &Dint, b: i64) -> Dint {
        if b == 0 {
            return ZERO;
        }
        let c = b.unsigned_abs();
        let sgn = if b < 0 { u64::from(a.sgn == 0) } else { a.sgn };
        let mut ex = a.ex + 64;
        let mut r = (a.hi as u128) * (c as u128);
        let rh = (r >> 64) as u64;
        // If c = 1 the high limb may be zero.
        let m: u32 = if rh != 0 { rh.leading_zeros() } else { 64 };
        r <<= m;
        ex -= i64::from(m);
        // hi * c < 2^(128 - m) and hi >= 2^63 give c < 2^(65 - m), so this
        // shift cannot overflow (upstream's argument).
        let mut l = (a.lo as u128) * (c as u128);
        l = (l << (m - 1)) >> 63;
        r = r.wrapping_add(l);
        if r < l {
            r = (1u128 << 127) | (r >> 1);
            ex += 1;
        }
        let mut out = Dint {
            hi: 0,
            lo: 0,
            ex,
            sgn,
        };
        out.set_r(r);
        out
    }

    /// A nonzero `x` as a [`Dint`]: |x| = 2^ex * hi / 2^63, exact.
    pub(crate) fn dint_fromd(b: f64) -> Dint {
        let (ex, hi) = fast_extract(b, 0x3ff);
        let t = i64::from(hi.leading_zeros());
        Dint {
            hi: hi << t,
            lo: 0,
            ex: ex - if t > 11 { t - 12 } else { 0 },
            sgn: u64::from(b < 0.0),
        }
    }
}
