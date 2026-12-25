//! `log` (natural logarithm), ported from CORE-MATH
//! `src/binary64/log/log.c` (Paul Zimmermann and Tom Hubrecht).

macro_rules! kernel {
    ($backend:ident, $fma:path, $test_cfg:meta, $inline:meta, $(#[$feature:meta])*) => {
        use $fma as fma;
        use crate::crmath::dint::Dint;
        use crate::crmath::dint::v1::{LOG2, M_ONE, add_dint, dint_fromd, dint_tod, mul_dint, mul_dint_2};
        use crate::crmath::tables::log::{INVERSE, INVERSE_2, LOG_INV, LOG_INV_2, P, P_2};
        use crate::crmath::{bits, fasttwosum, from_bits};

        /// Double-double approximation of log(2^e * x) for 1 <= x < 2, with absolute
        /// error below 0x1.b6p-69.
        #[$inline]
        $(#[$feature])*
        fn log_fast(e: i32, v: u64) -> (f64, f64) {
            let m = 0x10000000000000 | (v & 0xfffffffffffff);
            // If x > sqrt(2), halve it to avoid cancellation.
            let c = usize::from(m >= 0x16a09e667f3bcd);
            let e = e + c as i32;
            const CY: [f64; 2] = [1.0, 0.5];
            const CM: [u32; 2] = [43, 44];
            let i = (m >> CM[c]) as usize;
            let y = from_bits(v) * CY[c];
            const OFFSET: usize = 362;
            let r = INVERSE[i - OFFSET];
            let l1 = LOG_INV[i - OFFSET][0];
            let l2 = LOG_INV[i - OFFSET][1];
            let z = fma(r, y, -1.0); // exact
            let z2 = z * z;
            let p45 = fma(P[5], z, P[4]);
            let p23 = fma(P[3], z, P[2]);
            let mut ph = fma(p45, z2, p23);
            ph = fma(ph, z, P[1]);
            ph *= z2;
            let log2_h = h!("0x1.62e42fefa38p-1");
            let log2_l = h!("0x1.ef35793c7673p-45");
            let ee = f64::from(e);
            let (h, l) = fasttwosum(fma(ee, log2_h, l1), z);
            let l = ph + (l + l2);
            let l = fma(ee, log2_l, l);
            (h, l)
        }

        /// Degree-12 polynomial for the accurate path.
        $(#[$feature])*
        fn p_2(z: &Dint) -> Dint {
            let mut r = P_2[0];
            for coefficient in &P_2[1..] {
                r = mul_dint(z, &r);
                r = add_dint(coefficient, &r);
            }
            mul_dint(z, &r)
        }

        $(#[$feature])*
        fn log_2(x: &Dint) -> Dint {
            let mut x = *x;
            let mut e = x.ex;
            // Lookup index.
            let mut i = (x.hi >> 55) as u16;
            if x.hi > 0xb504f333f9de6484 {
                e += 1;
                i >>= 1;
            }
            x.ex -= e;
            let z = mul_dint(&x, &INVERSE_2[usize::from(i) - 128]);
            let z = add_dint(&M_ONE, &z);
            // E * log(2)
            let r = mul_dint_2(e, &LOG2);
            let p = p_2(&z);
            let p = add_dint(&LOG_INV_2[usize::from(i) - 128], &p);
            add_dint(&p, &r)
        }

        #[cfg($test_cfg)]
        #[test]
        fn accurate_sum_near_one() {
            // Force the wide path. For z = 2^-52 the first Horner sum
            // discards 0xffb6e966a70f6 at gap 52, above the midpoint.
            // The test build checks each addition against exact integers.
            let x = dint_fromd(1.0 + f64::EPSILON);
            let ln = log_2(&x);
            assert_eq!(dint_tod(&ln).to_bits(), f64::EPSILON.to_bits() - 1);
        }

        #[cold]
        #[inline(never)]
        $(#[$feature])*
        fn log_accurate(x: f64) -> f64 {
            let xd = dint_fromd(x);
            let y = log_2(&xd);
            dint_tod(&y)
        }

        /// Fast path for 1 - 2^-9 <= x < 1 + 2^-9 (upstream `cr_log_tiny`; the
        /// Gappa proof is logtiny.g): a degree-7 polynomial in r = x - 1 with a
        /// rounding test relative to |r|.
        #[$inline]
        $(#[$feature])*
        fn log_tiny(x: f64) -> f64 {
            if x == 1.0 {
                return 0.0;
            }
            const C: [f64; 6] = [
                h!("-0x1p-1"),
                h!("0x1.5555555555555p-2"),
                h!("-0x1.fffffffff7999p-3"),
                h!("0x1.9999999a0bbcfp-3"),
                h!("-0x1.5555b5558ae3p-3"),
                h!("0x1.24915abb06a9p-3"),
            ];
            let r = x - 1.0;
            let r2 = r * r;
            let p6 = C[4] + r * C[5];
            let p4 = C[2] + r * C[3];
            let p2 = C[0] + r * C[1];
            let p4 = p4 + r2 * p6;
            let p2 = p2 + r2 * p4;
            let (h, l) = fasttwosum(r, r2 * p2);
            let eps = h!("0x1.d1p-61");
            let lb = h + (l - eps * r);
            let ub = h + (l + eps * r);
            if lb == ub {
                return lb;
            }
            log_accurate(x)
        }

        /// Correctly rounded natural logarithm.
        $(#[$feature])*
        pub(crate) fn ln(x: f64) -> f64 {
            let mut v = bits(x);
            // C computes this in `int`: the biased exponent field minus the bias,
            // with the sign bit landing above it for negative inputs.
            let mut e = (v >> 52) as i32 - 0x3ff;
            if e >= 0x400 || e == -0x3ff {
                // x <= 0, NaN, infinity or subnormal.
                let minus_infinity = from_bits(0xfffu64 << 52);
                if e == 0x400 || (e == 0xc00 && x != minus_infinity) {
                    return x + x; // +inf or NaN
                }
                if x <= 0.0 {
                    // log(x < 0) is NaN, log(+-0) is -inf.
                    if x < 0.0 {
                        return f64::NAN;
                    }
                    return f64::NEG_INFINITY;
                }
                // Subnormal.
                v = bits(from_bits(v) * h!("0x1p52"));
                e = (v >> 52) as i32 - 0x3ff - 52;
            }
            if (0x3feff00000000000..0x3ff0080000000000).contains(&v) {
                return log_tiny(x);
            }
            // Normalise v to [1, 2).
            v = (0x3ffu64 << 52) | (v & 0xfffffffffffff);
            let (h, l) = log_fast(e, v);
            let err = h!("0x1.b6p-69");
            let left = h + (l - err);
            let right = h + (l + err);
            if left == right {
                return left;
            }
            // The fast path fails with probability about 2^-11.5.
            log_accurate(x)
        }
    };
}

pub(crate) mod software {
    kernel!(software, crate::crmath::soft_fma, test, inline(always),);
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub(crate) mod hardware {
    kernel!(hardware, crate::crmath::x86_fma, any(), inline, #[target_feature(enable = "fma")]);
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
pub(crate) mod hardware {
    kernel!(hardware, crate::crmath::fma_dispatch, any(), inline(always),);
}

pub(crate) fn ln(x: f64) -> f64 {
    #[cfg(any(
        target_arch = "x86",
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    if crate::crmath::kernel_hardware_available() {
        #[cfg(test)]
        crate::crmath::tests::record_kernel_backend(true);
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        // SAFETY: kernel_hardware_available checked x86 FMA support before
        // entering this branch. Forced hardware tests also check support.
        return unsafe { hardware::ln(x) };
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        return hardware::ln(x);
    }
    #[cfg(test)]
    crate::crmath::tests::record_kernel_backend(false);
    software::ln(x)
}
