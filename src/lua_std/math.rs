//! Lua's Math Library
//!
//! `math.random` draws from the in-crate seeded `VmRng`, so a fixed seed yields
//! the same stream on every platform. `sin`, `cos`, `tan`, `asin`, `acos`,
//! `atan`, `atan2`, `exp` and `log` come from `crate::crmath`, in-crate ports
//! of the CORE-MATH correctly rounded functions that give the same bits on
//! every supported host (as does the `^` operator, whose opcode uses
//! `crmath::pow`); `docs/determinism.md` states the guarantee and
//! `reference/deterministic-math.md` how it is built. `sqrt` is correctly
//! rounded by IEEE 754. Basic arithmetic (`+ - * / %` and unary minus),
//! comparisons, `sqrt`, and `math.random` are bit-stable across platforms too.
//! The sign and payload of a NaN any of them produce are not (x86-64's
//! default NaN is negative, aarch64's positive), but no Lua operation observes
//! those bits. `tostring` prints `nan`. In `string.format`, the directive
//! determines the spelling (`+nan` for `%+f`, `NAN` for `%G`, `(0/0)` for `%q`).

use super::{MATH_LIBRARY_CAPACITY, check_number_named};
use crate::cost_model::Charge;
use crate::crmath;
use crate::error::{ArgDetail, Error, LibraryError, LibraryFunction};
use crate::numeral::exact_i64;
use crate::vm::Val;
use crate::{Result, State};
use std::f64::consts::PI;

// Every math function but three charges one unit per call under its own
// `Math*` charge, a published price with no primitive spelling. `abs`, `min`
// and `max` charge the primitive events they perform instead (a `Negate`
// when `abs` negates; comparisons, which are free), so they cost what the
// same operations spelled with operators cost. The charges are registered in
// `crate::cost_model` (units measured here, the weight from the registry).
// Only min and max visit a variable number of arguments.
// Keep registration order stable: it determines table iteration order and
// snapshot baselines.
// The constants follow the functions in the math table; keep their order stable.
pub(super) const MATH_CONSTANTS: &[(&str, f64)] = &[
    // math.pi (constant)
    ("pi", PI),
    // math.huge (infinity constant)
    ("huge", f64::INFINITY),
];

// The callback and its leaf identify the same operation by construction.
// Both arrays are in catalog order, including for snapshots.
macro_rules! math_functions {
    ($($op:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Operation {
            $($op),+
        }

        impl Operation {
            // Dispatch once at the leaf boundary. Each arm gives the shared
            // evaluator a constant operation, including its unary function.
            #[inline(always)]
            pub(crate) fn evaluate_leaf(
                self,
                state: &mut State,
                n: usize,
                admit: impl Fn(&mut State, Option<Charge>) -> Result<()>,
            ) -> std::result::Result<(f64, Option<f64>), Failure> {
                match self {
                    $(Self::$op => Self::$op.evaluate(state, n, admit)),+
                }
            }
        }

        pub(super) const MATH_FUNCTIONS: &[(&str, crate::RustFunc)] = &[
            $((concat!("math.", $name), |state| callback(state, Operation::$op, $name))),+
        ];

        pub(super) const OPERATIONS: &[Operation] = &[$(Operation::$op),+];
    };
}

math_functions! {
    Sin => "sin",
    Cos => "cos",
    Atan2 => "atan2",
    Sqrt => "sqrt",
    Abs => "abs",
    Min => "min",
    Max => "max",
    Floor => "floor",
    Ceil => "ceil",
    Random => "random",
    Tan => "tan",
    Acos => "acos",
    Asin => "asin",
    Atan => "atan",
    Deg => "deg",
    Rad => "rad",
    Exp => "exp",
    Log => "log",
    Fmod => "fmod",
    Modf => "modf",
}

/// Only validation failures may decline a leaf. Once admission starts,
/// propagate the VM error without retrying the call.
pub(crate) enum Failure {
    Number(usize),
    Integer(usize),
    Empty,
    Arity,
    Vm(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Vm(error)
    }
}

impl Failure {
    fn diagnostic(self, state: &mut State, name: &str) -> Error {
        let position =
            |index: usize| isize::try_from(index + 1).expect("argument indices fit in isize");
        match self {
            // Repeat the failed read through the check that owns its error.
            Self::Number(index) => check_number_named(state, position(index), name)
                .expect_err("evaluate found no number at this position"),
            Self::Integer(index) => {
                super::argument_error(state, position(index), name, ArgDetail::NoInteger)
            }
            // Both empty intervals blame the first argument, including random(m, n).
            Self::Empty => super::argument_error(state, 1, name, ArgDetail::IntervalEmpty),
            Self::Arity => state.library_error(LibraryError::WrongNumberOfArguments {
                function: LibraryFunction::Random,
            }),
            Self::Vm(error) => error,
        }
    }
}

fn callback(state: &mut State, op: Operation, name: &str) -> Result<u8> {
    // invoke_rust_fn already polled at entry.
    state.check_usable()?;
    let n = state.get_top();
    let (first, second) = op
        .evaluate(state, n, |state, charge| match charge {
            Some(charge) => state.charge(charge, 1),
            None => Ok(()),
        })
        .map_err(|failure| failure.diagnostic(state, name))?;
    state.set_top(0)?;
    state.push_number(first)?;
    if let Some(second) = second {
        state.push_number(second)?;
        Ok(2)
    } else {
        Ok(1)
    }
}

fn number(args: &[Val], index: usize) -> std::result::Result<f64, Failure> {
    args.get(index)
        .and_then(Val::as_num)
        .ok_or(Failure::Number(index))
}

fn random_range(args: &[Val]) -> std::result::Result<Option<(i64, i64)>, Failure> {
    let integer = |index| {
        let x = number(args, index)?;
        exact_i64(x).ok_or(Failure::Integer(index))
    };
    let (low, high) = match args.len() {
        0 => return Ok(None),
        1 => (1, integer(0)?),
        2 => (integer(0)?, integer(1)?),
        _ => return Err(Failure::Arity),
    };
    if low > high {
        return Err(Failure::Empty);
    }
    Ok(Some((low, high)))
}

impl Operation {
    /// Both call windows end with the actual arguments. Validate before
    /// admission even at zero fuel, then compute before checking result slots.
    #[inline(always)]
    fn evaluate(
        self,
        state: &mut State,
        n: usize,
        admit: impl Fn(&mut State, Option<Charge>) -> Result<()>,
    ) -> std::result::Result<(f64, Option<f64>), Failure> {
        let args = &state.stack[state.stack.len() - n..];
        if self == Self::Random {
            let range = random_range(args)?;
            admit(state, Some(Charge::MathRandom))?;
            let draw = match range {
                None => state.rng.random_f64(),
                Some((low, high)) => draw_range(state, low, high)?,
            };
            return Ok((draw, None));
        }

        let x = number(args, 0)?;
        let unary = |state: &mut State, charge, f: fn(f64) -> f64| {
            admit(state, Some(charge))?;
            Ok::<_, Error>(f(x))
        };
        let result = match self {
            Self::Sin => unary(state, Charge::MathSin, crmath::sin)?,
            Self::Cos => unary(state, Charge::MathCos, crmath::cos)?,
            Self::Sqrt => unary(state, Charge::MathSqrt, f64::sqrt)?,
            Self::Floor => unary(state, Charge::MathFloor, f64::floor)?,
            Self::Ceil => unary(state, Charge::MathCeil, f64::ceil)?,
            Self::Tan => unary(state, Charge::MathTan, crmath::tan)?,
            Self::Acos => unary(state, Charge::MathAcos, crmath::acos)?,
            Self::Asin => unary(state, Charge::MathAsin, crmath::asin)?,
            Self::Deg => unary(state, Charge::MathDeg, f64::to_degrees)?,
            Self::Rad => unary(state, Charge::MathRad, f64::to_radians)?,
            Self::Exp => unary(state, Charge::MathExp, crmath::exp)?,
            Self::Abs => {
                admit(state, x.is_sign_negative().then_some(Charge::Negate))?;
                x.abs()
            }
            Self::Min | Self::Max => {
                let mut result = x;
                // bounded: one step per argument, at most MAX_ARGUMENTS.
                for i in 1..n {
                    let v = number(args, i)?;
                    result = if self == Self::Min {
                        min_step(result, v)
                    } else {
                        max_step(result, v)
                    };
                }
                admit(state, None)?;
                result
            }
            Self::Atan | Self::Log => {
                let y = match args.get(1) {
                    Some(v) if !v.is_nil() => Some(number(args, 1)?),
                    _ => None,
                };
                if self == Self::Atan {
                    admit(state, Some(Charge::MathAtan))?;
                    atan_of(x, y)
                } else {
                    admit(state, Some(Charge::MathLog))?;
                    log_of(x, y)
                }
            }
            Self::Atan2 | Self::Fmod => {
                let y = number(args, 1)?;
                if self == Self::Atan2 {
                    admit(state, Some(Charge::MathAtan2))?;
                    crmath::atan2(x, y)
                } else {
                    admit(state, Some(Charge::MathFmod))?;
                    x % y
                }
            }
            Self::Modf => {
                admit(state, Some(Charge::MathModf))?;
                let (integral, fractional) = modf_of(x);
                return Ok((integral, Some(fractional)));
            }
            Self::Random => unreachable!("random accepts zero arguments and was handled first"),
        };
        Ok((result, None))
    }
}

/// One step of `math.min`: the running minimum after seeing `v`.
fn min_step(result: f64, v: f64) -> f64 {
    if v < result { v } else { result }
}

/// One step of `math.max`: the running maximum after seeing `v`.
fn max_step(result: f64, v: f64) -> f64 {
    if v > result { v } else { result }
}

/// `math.atan(y [, x])`.
fn atan_of(y: f64, x: Option<f64>) -> f64 {
    match x {
        Some(x) => crmath::atan2(y, x),
        None => crmath::atan(y),
    }
}

/// `math.log(x [, base])`.
fn log_of(x: f64, base: Option<f64>) -> f64 {
    let Some(base) = base else {
        return crmath::ln(x);
    };
    // Like Lua 5.2, this special-cases base 10 with log10, which makes
    // math.log(1000, 10) exactly 3 rather than 2.9999999999999996.
    // Lua 5.4 also special-cases base 2 with log2; this VM deliberately
    // uses the quotient of natural logs for every other base.
    // Any other base is the quotient of two correctly rounded natural
    // logarithms, rounded once more: deterministic, but not a
    // correctly rounded log_base.
    #[expect(
        clippy::float_cmp,
        reason = "Only the exact base 10 takes the log10 special case."
    )]
    let is_base_ten = base == 10.0;
    if is_base_ten {
        crmath::log10(x)
    } else {
        crmath::ln(x) / crmath::ln(base)
    }
}

/// `math.modf(x)`: the integral part and the fraction, 0 when they are equal
/// (so an infinity has a zero fraction).
fn modf_of(x: f64) -> (f64, f64) {
    let integral = x.trunc();
    let fractional = if matches!(x.partial_cmp(&integral), Some(std::cmp::Ordering::Equal)) {
        0.0
    } else {
        x - integral
    };
    (integral, fractional)
}

/// An integer `math.random` draw in `[m, n]` (`m <= n`). Each rejected draw
/// is an interrupt safepoint; an interrupted draw leaves the stream unmoved
/// (`VmRng::random_range_i64`).
fn draw_range(state: &mut State, m: i64, n: i64) -> Result<f64> {
    let flag = state.heap.interrupt().flag();
    match state.rng.random_range_i64(m, n, flag) {
        // At fixed span each residue occurs equally often among accepted
        // words over a full period. First draws across seeds can differ in
        // frequency: for span 3 only raw zero retries, giving the seed that
        // drew zero the same result as seed zero. Beyond +-2^53, rounding can
        // skew the distribution, but cannot leave the interval: both
        // bounds came from f64 and round-to-nearest is monotonic.
        Some(v) => Ok(v as f64),
        None => Err(state.interrupted_error()),
    }
}

pub(crate) fn open_math(state: &mut State) -> Result<()> {
    // Create the math table
    state.new_table_with_capacity(MATH_LIBRARY_CAPACITY)?;

    super::install_library_functions(state, super::MATH_SEGMENT)?;

    // bounded: a fixed list of constants.
    for &(name, value) in MATH_CONSTANTS {
        state.set_table_str_key_number(-1, name, value)?;
    }

    // Set the math table as a global
    state.pop_to_global("math")?;
    Ok(())
}
