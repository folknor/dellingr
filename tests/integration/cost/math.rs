//! Argument errors and admission, independent of the leaf/callback differential.

use crate::support;
use dellingr::error::{ArgDetail, ErrorKind, LibraryError, LibraryFunction};
use dellingr::{ArgCount, Charge, CostModel, Costing, RetCount, State};

#[test]
fn math_argument_errors_precede_admission() {
    use ArgDetail::{IntervalEmpty, NoInteger, TypeMismatch};

    for (call, arg, detail) in [
        ("acos(nil)", 1, TypeMismatch),
        ("asin(false)", 1, TypeMismatch),
        ("atan(1, false)", 2, TypeMismatch),
        ("atan2(1)", 2, TypeMismatch),
        ("ceil(nil)", 1, TypeMismatch),
        ("cos(false)", 1, TypeMismatch),
        ("deg(nil)", 1, TypeMismatch),
        ("exp(nil)", 1, TypeMismatch),
        ("floor()", 1, TypeMismatch),
        ("fmod(1, '2')", 2, TypeMismatch),
        ("log(2, false)", 2, TypeMismatch),
        ("modf(nil)", 1, TypeMismatch),
        ("rad(nil)", 1, TypeMismatch),
        ("random(nil)", 1, TypeMismatch),
        ("random(1.5)", 1, NoInteger),
        ("random(1, 2.5)", 2, NoInteger),
        ("random(0)", 1, IntervalEmpty),
        ("random(3, 1)", 1, IntervalEmpty),
        ("sin(nil)", 1, TypeMismatch),
        ("sqrt(nil)", 1, TypeMismatch),
        ("tan(nil)", 1, TypeMismatch),
    ] {
        for prefix in ["", "return "] {
            let source = format!("{prefix}math.{call}");
            for budget in [0, 1] {
                let mut state = State::new();
                state.set_cost_budget(budget).unwrap();
                let error = support::try_run(&mut state, &source).expect_err("invalid argument");
                let ErrorKind::ArgError(e) = error.kind() else {
                    panic!("{source} at budget {budget}: {error}");
                };
                assert_eq!(e.arg_number(), arg, "{source}");
                assert_eq!(e.detail(), &detail, "{source}");
                assert_eq!(e.func_name(), call.split_once('(').map(|(name, _)| name));
                assert_eq!(state.cost_used(), 0, "{source}");
                assert_eq!(state.cost_remaining(), budget, "{source}");
            }
        }
    }
}

#[test]
fn rejected_random_calls_preserve_fuel_and_the_next_draw() {
    for budget in [0, 2] {
        let model = CostModel::default().with(Charge::MathRandom, 7);
        let mut state = State::builder().costing(Costing::Metered(model)).build();
        state.set_rng_seed(0);
        state.set_cost_budget(budget).unwrap();

        for source in ["math.random(1, 2, 3)", "return math.random(1, 2, 3)"] {
            let error = support::try_run(&mut state, source).expect_err("unsupported arity");
            assert!(matches!(
                error.kind(),
                ErrorKind::LibraryError(LibraryError::WrongNumberOfArguments {
                    function: LibraryFunction::Random
                })
            ));
            assert_eq!(state.cost_used(), 0);
        }

        // Call the library function itself from the host.
        support::eval(&mut state, "return math.random", 1);
        state.push_number(0.0).unwrap();
        let error = state
            .call(ArgCount::Fixed(1), RetCount::Fixed(1))
            .unwrap_err();
        assert!(matches!(
            error.kind(),
            ErrorKind::ArgError(e) if e.detail() == &ArgDetail::IntervalEmpty
        ));
        assert_eq!(state.cost_used(), 0);
        assert_eq!(state.cost_remaining(), budget);

        if budget == 0 {
            let error = support::try_run(&mut state, "return math.random()").unwrap_err();
            assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
            assert_eq!(state.cost_used(), 0);
            state.set_cost_budget(2).unwrap();
        }
        support::eval(&mut state, "return math.random()", 1);
        // First seed-zero draw, pinned independently in library::replay_goldens.
        let first = 7_956_156_453_446_585.0_f64 / 9_007_199_254_740_992.0;
        assert_eq!(state.to_number(-1).unwrap().to_bits(), first.to_bits());
        assert_eq!(state.cost_used(), 7);
        assert_eq!(state.cost_remaining(), -5);
    }
}

#[test]
fn a_domain_nan_is_a_charged_result() {
    let mut state = State::new();
    support::eval(&mut state, "return math.sqrt(-1)", 1);
    assert!(state.to_number(-1).unwrap().is_nan());
    assert_eq!(state.cost_used(), 2); // Negate and MathSqrt.
}
