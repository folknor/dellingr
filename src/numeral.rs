//! Lua numeral recognition and numeric semantics shared by runtime-facing
//! conversions, the dispatch loop and the typed loop regions.

/// The one quiet-NaN bit pattern that stands in for every NaN wherever its
/// bits must not depend on the host: hardware default NaNs differ by host
/// (sign bit set on x86-64, clear on aarch64).
pub(crate) const CANONICAL_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// `n` with any NaN replaced by the canonical NaN; every other value,
/// `-0.0` included, keeps its exact bits.
///
/// Used when publishing a number as a runtime value and at boundaries that
/// expose or store its bits.
#[inline]
pub(crate) fn canonical_nan(n: f64) -> f64 {
    // An integer test, not `is_nan`: no floating-point instruction, so a
    // signalling NaN raises nothing under unmasked traps, and `to_number`
    // stays independent of the environment it no longer checks.
    if n.to_bits() & !(1 << 63) > f64::INFINITY.to_bits() {
        f64::from_bits(CANONICAL_NAN_BITS)
    } else {
        n
    }
}

// The VM dispatch and the typed loop regions call these named functions
// directly, so every path computes bit-identical results by construction.

/// Lua `+` on numbers.
#[inline(always)]
pub(crate) fn lua_add(a: f64, b: f64) -> f64 {
    a + b
}

/// Lua `-` on numbers.
#[inline(always)]
pub(crate) fn lua_sub(a: f64, b: f64) -> f64 {
    a - b
}

/// Lua `*` on numbers.
#[inline(always)]
pub(crate) fn lua_mul(a: f64, b: f64) -> f64 {
    a * b
}

/// Lua `/` on numbers.
#[inline(always)]
pub(crate) fn lua_div(a: f64, b: f64) -> f64 {
    a / b
}

/// Lua 5.4 floored modulo, including its special floating-point cases.
///
/// Every path that computes `%` calls this one definition, so their results
/// are bit-exact.
pub(crate) fn lua_modulo(a: f64, b: f64) -> f64 {
    let mut m = a % b;
    if (m > 0.0 && b < 0.0) || (m < 0.0 && b > 0.0) {
        m += b;
    }
    m
}

/// Returns an integer-valued finite `f64` when it lies inside the range whose
/// endpoints can be checked exactly in an `f64`.
pub(crate) fn exact_i64(number: f64) -> Option<i64> {
    let minimum = i64::MIN as f64;
    let maximum = f64::from_bits((i64::MAX as f64).to_bits() - 1);
    let outside_i64 = number.total_cmp(&minimum).is_lt() || number.total_cmp(&maximum).is_gt();
    if number.is_finite() && !outside_i64 && number.trunc().to_bits() == number.to_bits() {
        Some(number as i64)
    } else {
        None
    }
}

/// Magnitude through which every integer has a distinct exact `f64` value.
/// Some individual integers above this boundary are exact as well.
pub(crate) const MAX_EXACT_INTEGER: i64 = 1 << 53;

/// Converts a complete Lua numeral, allowing only Lua's ASCII whitespace.
pub(crate) fn parse_lua_numeral(input: &[u8]) -> Option<f64> {
    let bytes = trim_lua_whitespace(input);
    let (negative, body) = match bytes {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, bytes),
    };
    let value = if body.starts_with(b"0x") || body.starts_with(b"0X") {
        parse_hex(&body[2..])?
    } else {
        parse_decimal(body)?
    };
    Some(if negative { -value } else { value })
}

fn trim_lua_whitespace(mut bytes: &[u8]) -> &[u8] {
    while bytes.first().is_some_and(|byte| is_lua_whitespace(*byte)) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(|byte| is_lua_whitespace(*byte)) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

/// Fixed ASCII whitespace, deliberately independent of the host locale that
/// reference Lua's `isspace` follows, so number parsing is the same everywhere.
pub(crate) const fn is_lua_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Returns whether two adjacent newline characters form one Lua line ending.
pub(crate) const fn is_newline_pair(first: u8, second: u8) -> bool {
    matches!((first, second), (b'\r', b'\n') | (b'\n', b'\r'))
}

// Scientific exponents that can round to a finite, nonzero binary64 value.
const MIN_DECIMAL_EXPONENT: i64 = -324;
const MAX_DECIMAL_EXPONENT: i64 = 308;

fn parse_decimal(bytes: &[u8]) -> Option<f64> {
    // Exact fast path for short digit runs: at most 15 digits is below
    // 10^15 < 2^53, so the integer converts to f64 exactly and agrees with
    // `str::parse`. Everything else takes the validating path below.
    if (1..=15).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_digit) {
        let mut value = 0u64;
        // bounded: at most 15 digits.
        for byte in bytes {
            value = value * 10 + u64::from(byte - b'0');
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "at most 15 decimal digits, below 2^53, so the conversion is exact"
        )]
        return Some(value as f64);
    }
    let (mantissa, exponent) = split_exponent(bytes, b'e', b'E')?;
    let digits = validate_mantissa(mantissa, |byte| byte.is_ascii_digit())?;
    if digits == 0 {
        return None;
    }
    if let Some(exponent) = exponent {
        // Rust's decimal parser can stop accumulating exponent digits at
        // 65536, before accounting for a cancelling point displacement.
        // Only delegate small exponents directly. One place per mantissa
        // byte plus 325 leaves even maximal cancellation out of range.
        let len = i64::try_from(mantissa.len()).expect("a slice length fits in i64");
        let limit = len.saturating_add(1 - MIN_DECIMAL_EXPONENT);
        let scale = parse_signed_i64_saturating(exponent, limit)?;
        if !(MIN_DECIMAL_EXPONENT..=MAX_DECIMAL_EXPONENT).contains(&scale) {
            return parse_scaled_decimal(mantissa, scale);
        }
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => return None,
    };
    round_decimal(text)
}

fn parse_scaled_decimal(mantissa: &[u8], scale: i64) -> Option<f64> {
    use std::fmt::Write;

    let point = mantissa
        .iter()
        .position(|&b| b == b'.')
        .unwrap_or(mantissa.len());
    let mut digits = mantissa.iter().copied().filter(|&b| b != b'.');
    let Some((leading, first)) = digits.by_ref().enumerate().find(|&(_, b)| b != b'0') else {
        return Some(0.0);
    };
    let point = i64::try_from(point).expect("a slice length fits in i64");
    let zeros = i64::try_from(leading).expect("a slice length fits in i64");
    let exponent = scale.saturating_add(point - zeros - 1);
    if exponent > MAX_DECIMAL_EXPONENT {
        return Some(f64::INFINITY);
    }
    if exponent < MIN_DECIMAL_EXPONENT {
        return Some(0.0);
    }

    // A binary64 rounding midpoint is an integer of at most 54 bits
    // times a power of two no smaller than 2^-1075. Even (2^54 - 1)
    // * 5^1075 has only 768 decimal digits. Beyond that prefix only
    // the presence of a nonzero tail can break a tie.
    const PREFIX: usize = 768;
    let mut text = String::with_capacity(PREFIX + 7);
    text.push(char::from(first));
    text.push('.');
    text.extend(digits.by_ref().take(PREFIX - 1).map(char::from));
    if digits.any(|b| b != b'0') {
        text.push('1');
    }
    write!(text, "e{exponent}").expect("writing to a String is infallible");
    round_decimal(&text)
}

fn round_decimal(text: &str) -> Option<f64> {
    // `Result::ok` is banned; a let-else keeps clippy's `manual_ok_err` quiet.
    let Ok(value) = text.parse::<f64>() else {
        return None;
    };
    Some(value)
}

fn parse_hex(bytes: &[u8]) -> Option<f64> {
    let (mantissa, exponent) = split_exponent(bytes, b'p', b'P')?;
    let digits = validate_mantissa(mantissa, |byte| byte.is_ascii_hexdigit())?;
    if digits == 0 {
        return None;
    }

    // Any mantissa correction is bounded by four bits per byte. Once an
    // exponent exceeds this limit, no mantissa of this length can move the
    // result back from definite overflow or underflow.
    let mantissa_len = i64::try_from(mantissa.len()).expect("a source slice length fits in i64");
    let exponent_limit = mantissa_len.saturating_mul(4).saturating_add(2048);

    let exponent = match exponent {
        Some(exponent) => parse_signed_i64_saturating(exponent, exponent_limit)?,
        None => 0,
    };

    let mut prefix = 0_u64;
    let mut significant_digits = 0_i64;
    let mut fractional_digits = 0_i64;
    let mut dropped_digits = 0_i64;
    let mut dropped_nonzero = false;
    let mut fractional = false;

    for &byte in mantissa {
        if byte == b'.' {
            fractional = true;
            continue;
        }
        let digit = hex_value(byte)?;
        if fractional {
            fractional_digits = fractional_digits.saturating_add(1);
        }
        // Leading zeroes affect the radix-point correction, but not the
        // significant-digit budget.
        if significant_digits == 0 && digit == 0 {
            continue;
        }
        if significant_digits < MAX_SIGNIFICANT_HEX_DIGITS {
            prefix = prefix.saturating_mul(16).saturating_add(u64::from(digit));
            significant_digits = significant_digits.saturating_add(1);
        } else {
            dropped_digits = dropped_digits.saturating_add(1);
            dropped_nonzero |= digit != 0;
        }
    }

    // Zero must bypass all scaling so it can never become 0 * inf.
    if significant_digits == 0 {
        return Some(0.0);
    }

    // Exact value = (prefix + discarded_fraction)
    //   * 2^(exponent + 4*(dropped_digits - fractional_digits))
    let digit_adjustment = dropped_digits
        .saturating_sub(fractional_digits)
        .saturating_mul(4);
    let scale = exponent.saturating_add(digit_adjustment);

    Some(finish_hex(prefix, dropped_nonzero, scale))
}

const MAX_SIGNIFICANT_HEX_DIGITS: i64 = 16;
const F64_PRECISION_BITS: u32 = f64::MANTISSA_DIGITS;
const MIN_NORMAL_EXPONENT: i64 = -1022;
const HALF_MIN_SUBNORMAL_EXPONENT: i64 = -1075;
const MAX_NORMAL_EXPONENT: i64 = 1023;

fn parse_signed_i64_saturating(bytes: &[u8], limit: i64) -> Option<i64> {
    validate_signed_digits(bytes)?;
    let (negative, digits) = match bytes {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, bytes),
    };
    let mut magnitude = 0_i64;
    for &byte in digits {
        magnitude = magnitude
            .saturating_mul(10)
            .saturating_add(i64::from(byte - b'0'))
            .min(limit);
    }
    Some(if negative { -magnitude } else { magnitude })
}

fn finish_hex(prefix: u64, dropped_nonzero: bool, scale: i64) -> f64 {
    let bit_count = u64::BITS - prefix.leading_zeros();
    let top_exponent = scale.saturating_add(i64::from(bit_count.saturating_sub(1)));

    if top_exponent > MAX_NORMAL_EXPONENT {
        return f64::INFINITY;
    }
    if top_exponent < HALF_MIN_SUBNORMAL_EXPONENT {
        return 0.0;
    }
    if top_exponent < MIN_NORMAL_EXPONENT {
        return round_hex_subnormal(prefix, dropped_nonzero, scale);
    }

    let shift = bit_count.saturating_sub(F64_PRECISION_BITS);
    let significand = round_shift_right(prefix, shift, dropped_nonzero);
    let adjusted_scale = scale.saturating_add(i64::from(shift));
    scale_finite_by_power_of_two(significand as f64, adjusted_scale)
}

fn round_shift_right(value: u64, shift: u32, sticky: bool) -> u64 {
    if shift == 0 {
        return value;
    }
    let kept = value >> shift;
    let remainder_mask = (1_u64 << shift) - 1;
    let remainder = value & remainder_mask;
    let halfway = 1_u64 << (shift - 1);
    let round_up = remainder > halfway || (remainder == halfway && (sticky || (kept & 1) != 0));
    kept.saturating_add(u64::from(round_up))
}

fn round_hex_subnormal(prefix: u64, sticky: bool, scale: i64) -> f64 {
    // Round exact_value / 2^-1074 to the nearest integer.
    let shift = (-1074_i64).saturating_sub(scale);
    let units = if shift <= 0 {
        let left = shift.saturating_neg().clamp(0, 63) as u32;
        prefix << left
    } else if shift < 64 {
        round_shift_right(prefix, shift.clamp(1, 63) as u32, sticky)
    } else if shift == 64 {
        let halfway = 1_u64 << 63;
        u64::from(prefix > halfway || (prefix == halfway && sticky))
    } else {
        0
    };
    // Subnormal patterns are an integer number of 2^-1074 units; units==1<<52
    // yields the smallest normal value.
    f64::from_bits(units)
}

fn scale_finite_by_power_of_two(value: f64, scale: i64) -> f64 {
    const FRACTION_MASK: u64 = (1_u64 << 52) - 1;
    const ONE_EXPONENT_BITS: u64 = 1023_u64 << 52;
    let bits = value.to_bits();
    let encoded_exponent = ((bits >> 52) & 0x7ff) as i64;
    let value_exponent = encoded_exponent.saturating_sub(1023);
    let exponent = scale.saturating_add(value_exponent);

    if exponent > MAX_NORMAL_EXPONENT {
        return f64::INFINITY;
    }
    // The rounded significand has the retained bit count or one extra bit if
    // rounding carries. Its exponent is therefore `top_exponent` or one above.
    // `finish_hex` calls this only when `top_exponent` is at least
    // `MIN_NORMAL_EXPONENT`; subnormals use `round_hex_subnormal` instead.
    debug_assert!(
        exponent >= MIN_NORMAL_EXPONENT,
        "normal hex scaling must not receive a subnormal exponent"
    );
    if exponent >= MIN_NORMAL_EXPONENT {
        // The result is normal: assemble its encoding directly, with no
        // floating-point operation at all.
        return f64::from_bits((bits & FRACTION_MASK) | (((exponent + 1023) as u64) << 52));
    }
    // Not reached (see the assertion); kept correct anyway. Both scalings are
    // by exact powers of two, the first exact and the second the only
    // rounding.
    let normalized = f64::from_bits((bits & FRACTION_MASK) | ONE_EXPONENT_BITS);
    let first = f64::from_bits(1_u64 << 52); // 2^-1022
    let second = f64::from_bits(((exponent + 1022 + 1023).max(1) as u64) << 52);
    normalized * first * second
}

fn split_exponent(bytes: &[u8], lower: u8, upper: u8) -> Option<(&[u8], Option<&[u8]>)> {
    let index = bytes
        .iter()
        .position(|byte| *byte == lower || *byte == upper);
    match index {
        Some(index)
            if bytes[index + 1..]
                .iter()
                .any(|byte| *byte == lower || *byte == upper) =>
        {
            None
        }
        Some(index) => Some((&bytes[..index], Some(&bytes[index + 1..]))),
        None => Some((bytes, None)),
    }
}

fn validate_mantissa(bytes: &[u8], valid_digit: impl Fn(u8) -> bool) -> Option<usize> {
    let mut dots = 0;
    let mut digits = 0;
    for byte in bytes {
        if *byte == b'.' {
            dots += 1;
            if dots > 1 {
                return None;
            }
        } else if valid_digit(*byte) {
            digits += 1;
        } else {
            return None;
        }
    }
    Some(digits)
}

fn validate_signed_digits(bytes: &[u8]) -> Option<()> {
    let bytes = match bytes {
        [b'+' | b'-', rest @ ..] => rest,
        _ => bytes,
    };
    (!bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit)).then_some(())
}

pub(crate) const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::crmath::{TestRng, parse_hex_float};
    use crate::{ArgCount, Program, RetCount, State};

    use super::{CANONICAL_NAN_BITS, canonical_nan, parse_lua_numeral};

    #[test]
    fn canonical_nan_replaces_every_nan_and_keeps_every_other_bit_pattern() {
        let nans = [
            0x7ff8_0000_0000_0000_u64,
            0xfff8_0000_0000_0001,
            0x7ff0_0000_0000_0001, // signalling
            0xfff7_ffff_ffff_ffff, // signalling, negative
            0x7fff_ffff_ffff_ffff,
        ];
        for bits in nans {
            assert_eq!(
                canonical_nan(f64::from_bits(bits)).to_bits(),
                CANONICAL_NAN_BITS
            );
        }
        let kept = [
            0_u64,
            1 << 63,               // -0
            1,                     // smallest subnormal
            0x800f_ffff_ffff_ffff, // largest negative subnormal
            0x7ff0_0000_0000_0000, // inf
            0xfff0_0000_0000_0000, // -inf
            0x7fef_ffff_ffff_ffff, // max
            1.5_f64.to_bits(),
        ];
        for bits in kept {
            assert_eq!(canonical_nan(f64::from_bits(bits)).to_bits(), bits);
        }
    }

    fn assert_hex_matches_oracle(input: &str) {
        let parsed = parse_lua_numeral(input.as_bytes()).expect("the generated hex float is valid");
        let (negative, body) = match input.strip_prefix('-') {
            Some(body) => (true, body),
            None => (false, input),
        };
        let oracle = parse_hex_float(body);
        let oracle = if negative { -oracle } else { oracle };
        assert_eq!(
            parsed.to_bits(),
            oracle.to_bits(),
            "hex float {input}: parser {parsed:?} ({:016x}), oracle {oracle:?} ({:016x})",
            parsed.to_bits(),
            oracle.to_bits()
        );
    }

    /// The short-integer fast path and the general path agree bit for bit,
    /// across the fast path's length boundary and with signs and padding.
    #[test]
    fn short_decimal_integers_match_the_general_parse() {
        let cases = [
            "0",
            "-0",
            "007",
            "1",
            " 42 ",
            "999999999999999",
            "1000000000000000",
            "9007199254740993",
            "123456789012345678901234567890",
            "-999999999999999",
        ];
        for input in cases {
            let parsed = parse_lua_numeral(input.as_bytes()).expect("a valid decimal numeral");
            let trimmed = input.trim();
            let expected: f64 = trimmed.parse().expect("std parses a plain decimal integer");
            assert_eq!(parsed.to_bits(), expected.to_bits(), "numeral {input}");
        }
    }

    #[test]
    fn decimal_exponent_cancels_the_full_point_displacement() {
        for places in [65_535, 65_536, 65_537, 655_360, 655_361] {
            let fraction = format!("0.{}1", "0".repeat(places - 1));
            let integer = format!("1{}", "0".repeat(places));
            for (input, value) in [
                (format!("{fraction}E+000{places}"), 1.0_f64),
                (format!("{integer}e-{places}"), 1.0),
                (format!("{fraction}e{}", places + 1), 10.0),
                (format!("{integer}e-{}", places + 324), 0.0),
                (format!("{integer}e-{}", places + 323), f64::from_bits(2)),
            ] {
                let parsed = parse_lua_numeral(input.as_bytes()).expect("valid decimal");
                assert_eq!(parsed.to_bits(), value.to_bits(), "{places} places");
            }
        }
        for (input, value) in [
            (format!("0.{}1e655360", "0".repeat(65_535)), f64::INFINITY),
            (format!("-1{}e-655360", "0".repeat(65_536)), -0.0),
            (format!("-0.0e{}", "9".repeat(100)), -0.0),
            (format!("-1e{}", "9".repeat(100)), f64::NEG_INFINITY),
        ] {
            let parsed = parse_lua_numeral(input.as_bytes()).expect("valid decimal");
            assert_eq!(parsed.to_bits(), value.to_bits());
        }
        assert_eq!(parse_lua_numeral(b"0e999999999999999999999x"), None);
    }

    #[test]
    fn decimal_cancellation_preserves_distant_tie_breaking_digits() {
        // 1 + 2^-53 is halfway between 1 and its successor.
        let midpoint = "100000000000000011102230246251565404236316680908203125";
        let zeros = "0".repeat(655_360 - midpoint.len());
        for (last, bits) in [('0', 1.0_f64.to_bits()), ('1', 1.0_f64.to_bits() + 1)] {
            let input = format!("00{midpoint}{zeros}{last}.0e-655360");
            let parsed = parse_lua_numeral(input.as_bytes()).expect("valid decimal");
            assert_eq!(parsed.to_bits(), bits);
        }
    }

    #[test]
    fn decimal_cancellation_reaches_literals_and_runtime_conversions() {
        let one = format!("0.{}1e655360", "0".repeat(655_359));
        let source = format!(
            r#"
            local s = "{one}"
            local t = setmetatable({{"item"}}, {{__len = function() return s end}})
            return {one}, tonumber(s), string.format("%d", s), table.concat(t)
            "#
        );
        let program = Program::compile(source, None).expect("valid source");
        let mut state = State::new();
        state.load(&program).expect("the chunk fits");
        state
            .call(ArgCount::Fixed(0), RetCount::Fixed(4))
            .expect("all conversions succeed");
        for idx in [1, 2] {
            assert_eq!(state.to_number(idx).unwrap().to_bits(), 1.0_f64.to_bits());
        }
        assert_eq!(state.to_bytes(3).unwrap(), b"1");
        assert_eq!(state.to_bytes(4).unwrap(), b"item");

        // Host calls enter the Rust callback directly, bypassing the Lua leaf.
        state.get_global("tonumber").expect("standard library open");
        state.push_string(&one).expect("the numeral fits");
        state
            .call(ArgCount::Fixed(1), RetCount::Fixed(1))
            .expect("tonumber accepts a string");
        assert_eq!(state.to_number(-1).unwrap().to_bits(), 1.0_f64.to_bits());
    }

    #[test]
    fn parse_hex_extremes() {
        let long_f = format!("0x{}p-1000", "f".repeat(300));
        let long_one = format!("0x1{}p-1000", "0".repeat(299));
        let cases = [
            ("0x1.8p1", Some(3.0_f64.to_bits())),
            ("0xA", Some(10.0_f64.to_bits())),
            ("0x.8", Some(0.5_f64.to_bits())),
            ("0x1p4", Some(16.0_f64.to_bits())),
            ("0x00000000000000000001.8p1", Some(3.0_f64.to_bits())),
            ("0x1p2147483648", Some(f64::INFINITY.to_bits())),
            ("0x1p9999999999", Some(f64::INFINITY.to_bits())),
            ("0x1p-2147483648", Some(0.0_f64.to_bits())),
            ("0x1p-9999999999", Some(0.0_f64.to_bits())),
            ("0x0p9999999999", Some(0.0_f64.to_bits())),
            ("-0x0p9999999999", Some(0x8000_0000_0000_0000)),
            ("0x1p1023", Some(0x7fe0_0000_0000_0000)),
            ("0x1.fffffffffffffp1023", Some(f64::MAX.to_bits())),
            ("0x1p1024", Some(f64::INFINITY.to_bits())),
            ("0x1p-1022", Some(f64::MIN_POSITIVE.to_bits())),
            ("0x1p-1074", Some(0x0000_0000_0000_0001)),
            ("0x1p-1075", Some(0.0_f64.to_bits())),
            ("0x1.0000000000001p-1075", Some(0x0000_0000_0000_0001)),
            ("0x1p+", None),
            ("0x1p--1", None),
        ];

        for (input, expected) in cases {
            assert_eq!(
                parse_lua_numeral(input.as_bytes()).map(f64::to_bits),
                expected
            );
        }
        assert_eq!(
            parse_lua_numeral(long_f.as_bytes()).map(f64::to_bits),
            Some(0x4c70_0000_0000_0000)
        );
        assert_eq!(
            parse_lua_numeral(long_one.as_bytes()).map(f64::to_bits),
            Some(0x4c30_0000_0000_0000)
        );
    }

    #[test]
    fn parse_hex_subnormal_boundaries_round_to_even() {
        let cases = [
            ("0x1.ffffffffffffep-1023", 0x000f_ffff_ffff_ffff),
            ("0x1.fffffffffffffp-1023", 0x0010_0000_0000_0000),
            ("0x1p-1022", 0x0010_0000_0000_0000),
            ("0x1p-1074", 0x0000_0000_0000_0001),
            ("0x1p-1075", 0x0000_0000_0000_0000),
            ("0x3p-1075", 0x0000_0000_0000_0002),
            ("0x5p-1075", 0x0000_0000_0000_0002),
            ("0x1.0000000000001p-1075", 0x0000_0000_0000_0001),
        ];

        for (input, expected) in cases {
            assert_eq!(
                parse_lua_numeral(input.as_bytes()).map(f64::to_bits),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn parse_hex_matches_exact_oracle_for_seeded_inputs() {
        for input in [
            "0x1p-1075",
            "0x3p-1075",
            "0x5p-1075",
            "0x7p-1075",
            "0x1.fffffffffffffp-1023",
            "0x1p+1024",
            "-0x1.0000000000001p-1075",
        ] {
            assert_hex_matches_oracle(input);
        }

        let mut rng = TestRng::new(0x51a7_1eed_91c4_2b63);
        for sample in 0..1024 {
            let digit_count = usize::try_from(rng.next_u64() % 32)
                .expect("a generated digit count fits in usize")
                + 1;
            let mut digits = Vec::with_capacity(digit_count);
            for _ in 0..digit_count {
                let digit_index = usize::try_from(rng.next_u64() & 0xf)
                    .expect("a hexadecimal digit index fits in usize");
                digits.push(b"0123456789abcdef"[digit_index]);
            }
            if digits.iter().all(|digit| *digit == b'0') {
                digits[digit_count - 1] = b'1';
            }

            let point_range =
                u64::try_from(digit_count + 1).expect("the generated mantissa length fits in u64");
            let point = usize::try_from(rng.next_u64() % point_range)
                .expect("the generated decimal point fits in usize");
            let exponent = match sample % 4 {
                0 => {
                    i64::try_from(rng.next_u64() % 2401)
                        .expect("the generated exponent offset fits in i64")
                        - 1200
                }
                1 => {
                    i64::try_from(rng.next_u64() % 33)
                        .expect("the generated exponent offset fits in i64")
                        - 1080
                }
                2 => {
                    i64::try_from(rng.next_u64() % 49)
                        .expect("the generated exponent offset fits in i64")
                        + 1000
                }
                _ => {
                    i64::try_from(rng.next_u64() % 257)
                        .expect("the generated exponent offset fits in i64")
                        - 128
                }
            };
            let long_zero_prefix = if sample % 32 == 0 {
                "0".repeat(512)
            } else {
                String::new()
            };
            let mut input = String::with_capacity(long_zero_prefix.len() + digit_count + 24);
            if sample % 2 == 0 {
                input.push('-');
            }
            input.push_str("0x");
            input.push_str(&long_zero_prefix);
            input.push_str(std::str::from_utf8(&digits[..point]).expect("hex digits are ASCII"));
            input.push('.');
            input.push_str(std::str::from_utf8(&digits[point..]).expect("hex digits are ASCII"));
            input.push_str(&format!("p{exponent:+}"));
            assert_hex_matches_oracle(&input);
        }
    }
}
