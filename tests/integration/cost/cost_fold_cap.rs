//! Charging against the live balance, and folding a sequence of charges
//! into one debit, must not change budget outcomes.

use dellingr::error::ErrorKind;
use dellingr::{ArgCount, RetCount, State};

use crate::support;

/// Reference behavior of `charges` one-unit charges in a row, each admitted
/// while anything is left.
fn one_at_a_time_reference(budget: i64, charges: usize) -> (bool, u64) {
    let mut remaining = budget;
    let mut used = 0_u64;

    for _ in 0..charges {
        if remaining <= 0 {
            return (false, used);
        }
        remaining -= 1;
        used += 1;
    }

    (true, used)
}

/// `additions` statements, each one charged addition then one charged
/// global write, over a global the host sets to 0 first.
fn arithmetic_program(additions: usize) -> String {
    let mut source = String::new();
    for _ in 0..additions {
        source.push_str("interval_value = interval_value + 1\n");
    }
    source.push_str("return interval_value");
    source
}

fn reset_interval_value(state: &mut State) {
    state.push_number(0.0).expect("a slot for the start value");
    state
        .set_global("interval_value")
        .expect("the host sets the start value");
}

#[test]
fn opcode_charges_match_the_one_at_a_time_reference_across_budgets() {
    // Each statement emits one charged addition and one charged global
    // write; global reads are free.
    for additions in [1, 2, 63, 64, 65, 127, 128, 129] {
        let source = arithmetic_program(additions);

        let charges = 2 * additions;
        let mut count_only = State::new();
        reset_interval_value(&mut count_only);
        support::eval(&mut count_only, &source, 1);
        assert_eq!(
            count_only.cost_used(),
            u64::try_from(charges).expect("test program size fits in u64")
        );

        let max_budget = i64::try_from(charges).expect("test program size fits in i64") + 1;
        for budget in -1..=max_budget {
            let (should_complete, expected_used) = one_at_a_time_reference(budget, charges);
            let mut state = State::new();
            reset_interval_value(&mut state);
            state.set_cost_budget(budget).expect("the State is metered");
            support::load(&mut state, &source);

            let call = state.call(ArgCount::Fixed(0), RetCount::Fixed(1));
            if should_complete {
                call.expect("reference says the program fits its budget");
            } else {
                let error = call.expect_err("reference says the next addition is blocked");
                assert!(
                    matches!(error.kind(), ErrorKind::BudgetExceeded { .. }),
                    "budget {budget} returned {error:?}"
                );
            }

            assert_eq!(state.cost_used(), expected_used, "budget {budget}");
            state
                .get_global("interval_value")
                .expect("global value remains readable after the call");
            let actual_value = state
                .to_number(-1)
                .expect("global arithmetic result remains numeric");
            // Every admitted write follows its admitted add.
            assert_eq!(
                actual_value,
                f64::from(u32::try_from(expected_used / 2).expect("test cost fits in u32")),
                "budget {budget}"
            );
        }
    }
}

/// The folding differential: every corpus program, boundary case and
/// natural failure run with a fold cap of 1, where every positive-cost
/// sequence admission fails so typed regions, folded leaves, `..` and
/// multi-event library leaves charge one event at a time, against the
/// uncapped build, comparing prints, cost, errors and the accepted opcode
/// charge sites. Keep the sweep bounded in charged work, including stress
/// examples. Compile each example once and reuse its Program in both modes
/// and every budget.
#[cfg(feature = "cost-fold-cap")]
#[test]
fn corpus_cost_fold_cap_differential() {
    use crate::support::PushNewRustFn;
    use dellingr::{Program, with_cost_fold_cap};

    fn execute(
        program: &Program,
        budget: i64,
        natural: Option<support::error_boundary_cases::Setup>,
    ) -> (Vec<Vec<u8>>, u64, Option<String>) {
        let (mut state, recorder) = support::Recorder::state();
        if let Some(setup) = natural {
            // The natural cases' callbacks, as `error_boundary_cases::run`
            // registers them; that runner rejects non-budget errors under a
            // budget, so the natural rows execute here.
            let callbacks: [(&str, dellingr::RustFunc); 3] = [
                ("fail", support::error_boundary_cases::fail),
                ("overreport", support::error_boundary_cases::overreport),
                ("oversized", support::error_boundary_cases::oversized),
            ];
            for (name, callback) in callbacks {
                state.push_new_rust_fn(callback).unwrap();
                state.set_global(name).unwrap();
            }
            setup.install(&mut state);
        }
        state.load(program).unwrap();
        state.set_cost_budget(budget).expect("the State is metered");
        let error = state
            .call(ArgCount::Fixed(0), RetCount::Fixed(0))
            .err()
            .map(|error| error.to_string());
        (recorder.prints(), state.cost_used(), error)
    }

    let budgets = [-1, 0, 1, 2, 3, 7, 63, 64, 65, 127, 128, 129, 257];
    for example in support::examples::EXAMPLES {
        let source = std::fs::read(example.path).unwrap();
        let program = Program::compile(&source, Some(b"fold-cap-corpus")).unwrap();
        for budget in budgets {
            let unfolded = with_cost_fold_cap(1, || execute(&program, budget, None));
            let folded = with_cost_fold_cap(u64::MAX, || execute(&program, budget, None));
            assert_eq!(unfolded, folded, "{} budget={budget}", example.relative);
        }
    }

    // The shared boundary runner also checks surviving operands, handler
    // writes, notification counts and reuse after each failed call. These
    // cases are small, so walk every prefix up to completion, as the boundary
    // sweep does, rather than only a few budgets.
    for &(name, source) in support::error_boundary_cases::CASES {
        let complete = support::error_boundary_cases::run(name, source, None, None).cost;
        let complete = i64::try_from(complete).expect("boundary case cost fits in i64");
        for budget in -1..=complete + 1 {
            let run = || {
                let outcome = support::error_boundary_cases::run(name, source, Some(budget), None);
                (outcome.cost, outcome.transcript)
            };
            assert_eq!(
                with_cost_fold_cap(1, run),
                with_cost_fold_cap(u64::MAX, run),
                "boundary {name} budget={budget}"
            );
        }
    }
    for (name, source, setup) in support::error_boundary_cases::natural() {
        let program = Program::compile(&source, Some(b"fold-cap-natural")).unwrap();
        // Include unbounded execution so each natural failure actually occurs;
        // small budgets also exercise the prefixes that stop before it.
        for budget in budgets.into_iter().chain([i64::MAX]) {
            let run = || execute(&program, budget, Some(setup));
            assert_eq!(
                with_cost_fold_cap(1, run),
                with_cost_fold_cap(u64::MAX, run),
                "natural failure {name} budget={budget}"
            );
        }
    }
}
