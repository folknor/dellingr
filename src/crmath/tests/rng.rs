//! SplitMix64 inputs shared by verification and the regeneration tool.

pub(crate) struct TestRng(u64);

impl TestRng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Reject infinities and NaNs from uniform 64-bit patterns. Each finite
    /// exponent field has equal weight, including field zero (both signed
    /// zeros and all subnormals).
    pub(crate) fn finite(&mut self) -> f64 {
        loop {
            let x = f64::from_bits(self.next_u64());
            if x.is_finite() {
                return x;
            }
        }
    }

    /// Map a uniform 53-bit fraction in [0, 1) by `lo + (hi - lo) * u`.
    /// This samples a grid with floating-point rounding. For example, on
    /// [-1, 1] the spacing is 2^-52. Outputs need not be equally likely,
    /// and rounding can produce `hi` even when `lo` and `hi` are adjacent.
    pub(crate) fn in_range(&mut self, lo: f64, hi: f64) -> f64 {
        let u = (self.next_u64() >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0);
        lo + (hi - lo) * u
    }
}

#[test]
fn scaled_fraction_can_round_to_upper_endpoint() {
    // The first fraction from seed zero is above 1/2.
    let hi = 1.0f64.next_up();
    let sample = TestRng::new(0).in_range(1.0, hi);
    assert_eq!(sample.to_bits(), hi.to_bits());
}
