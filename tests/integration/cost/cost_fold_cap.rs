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
        source.push_str("counter_value = counter_value + 1\n");
    }
    source.push_str("return counter_value");
    source
}

fn reset_counter_value(state: &mut State) {
    state.push_number(0.0).expect("a slot for the start value");
    state
        .set_global("counter_value")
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
        reset_counter_value(&mut count_only);
        support::eval(&mut count_only, &source, 1);
        assert_eq!(
            count_only.cost_used(),
            u64::try_from(charges).expect("test program size fits in u64")
        );

        let max_budget = i64::try_from(charges).expect("test program size fits in i64") + 1;
        for budget in -1..=max_budget {
            let (should_complete, expected_used) = one_at_a_time_reference(budget, charges);
            let mut state = State::new();
            reset_counter_value(&mut state);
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
                .get_global("counter_value")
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

/// The models the folding differential runs under: the default schedule,
/// and one that raises some weights and zeroes others, so a sequence's last
/// positive event is not its last event, a plain scan comparison costs more
/// than one unit, and the table leaves' events weigh differently from each
/// other. The all-zero model is not swept: every total is 0, which both
/// arms admit alike.
#[cfg(feature = "cost-fold-cap")]
fn differential_models() -> [dellingr::CostModel; 2] {
    use dellingr::{Charge, CostModel};
    [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Add, 2)
            .with(Charge::Sub, 5)
            .with(Charge::Mul, 0)
            .with(Charge::TableWrite, 2)
            .with(Charge::NewTable, 3)
            .with(Charge::ArrayElement, 2)
            .with(Charge::Join, 2)
            .with(Charge::NumberToText, 0)
            .with(Charge::ScanCompare, 2)
            .with(Charge::StringFind, 3),
    ]
}

/// A recording State charging by `model`.
#[cfg(feature = "cost-fold-cap")]
fn model_state(model: &dellingr::CostModel) -> (Box<State>, support::Recorder) {
    let recorder = support::Recorder::default();
    let state = State::builder()
        .callbacks(Box::new(recorder.clone()))
        .costing(dellingr::Costing::Metered(model.clone()))
        .build();
    (state, recorder)
}

/// The folding differential: every corpus program, boundary case and
/// natural failure run with a fold cap of 1, where every positive-cost
/// sequence admission fails so typed regions, folded leaves, `..` and
/// multi-event library leaves charge one event at a time, against the
/// uncapped build, comparing prints, cost, errors and the accepted opcode
/// charge sites. The corpus and natural rows run under every
/// [`differential_models`] model; the boundary runner builds its own
/// default-model State. Keep the sweep bounded in charged work, including
/// stress examples. Compile each example once and reuse its Program in both
/// modes and every budget.
#[cfg(feature = "cost-fold-cap")]
#[test]
fn corpus_cost_fold_cap_differential() {
    use crate::support::PushNewRustFn;
    use dellingr::{CostModel, Program, with_cost_fold_cap};

    fn execute(
        model: &CostModel,
        program: &Program,
        budget: i64,
        natural: Option<support::error_boundary_cases::Setup>,
    ) -> (Vec<Vec<u8>>, u64, Option<String>) {
        let (mut state, recorder) = model_state(model);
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

    let models = differential_models();
    let budgets = [-1, 0, 1, 2, 3, 7, 63, 64, 65, 127, 128, 129, 257];
    for example in support::examples::EXAMPLES {
        let source = std::fs::read(example.path).unwrap();
        let program = Program::compile(&source, Some(b"fold-cap-corpus")).unwrap();
        for model in &models {
            for budget in budgets {
                let run = || execute(model, &program, budget, None);
                assert_eq!(
                    with_cost_fold_cap(1, run),
                    with_cost_fold_cap(u64::MAX, run),
                    "{} budget={budget} under {model:?}",
                    example.relative
                );
            }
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
        for model in &models {
            for budget in budgets.into_iter().chain([i64::MAX]) {
                let run = || execute(model, &program, budget, Some(setup));
                assert_eq!(
                    with_cost_fold_cap(1, run),
                    with_cost_fold_cap(u64::MAX, run),
                    "natural failure {name} budget={budget} under {model:?}"
                );
            }
        }
    }
}

#[cfg(feature = "cost-fold-cap")]
// process-global: per-thread state of one test's `reset` callback, set and cleared by that test before every run.
thread_local! {
    /// The budget `reset` sets.
    // process-global: thread-local, set by its one test before each run.
    static NEXT_BUDGET: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    /// `cost_used` and `cost_remaining` either side of each `reset` call.
    // process-global: thread-local, cleared by its one test before each run.
    static RESETS: std::cell::RefCell<Vec<(u64, i64, u64, i64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// `reset()`: a Rust callback that sets the budget to `NEXT_BUDGET` mid-run,
/// logging the meter on both sides of the reset.
#[cfg(feature = "cost-fold-cap")]
fn reset_budget(state: &mut State) -> dellingr::Result<u8> {
    let budget = NEXT_BUDGET.get();
    let before = (state.cost_used(), state.cost_remaining());
    state.set_cost_budget(budget)?;
    let after = (state.cost_used(), state.cost_remaining());
    RESETS.with_borrow_mut(|log| log.push((before.0, before.1, after.0, after.1)));
    Ok(0)
}

/// Folding across a mid-run budget reset: folded work (typed regions, `..`,
/// table leaves, a plain scan) runs before a Rust callback resets the
/// budget and again after it, each side swept across its budget edge,
/// under every differential model. The fold cap of 1 must agree with the
/// uncapped build on prints, final cost, errors, the meter either side of
/// each reset and the tables and accumulators the program leaves behind.
#[cfg(feature = "cost-fold-cap")]
#[test]
fn mid_run_budget_reset_fold_cap_differential() {
    use crate::support::PushNewRustFn;
    use dellingr::{CostModel, Program, with_cost_fold_cap};

    const BODY: &str = "
        local a = s
        for k = 1, 6 do a = a * 1 + k - 1 end
        s = a
        local x = i .. 'a' .. s
        table.insert(t, x)
        table.insert(t, 1, i)
        local p = table.pack(i, s, x)
        t[#t + 1] = p.n
        if string.find('aaaaaaaab', 'aab', 1, true) then t[#t + 1] = 'f' end
        table.remove(t, 1)
    ";

    type Outcome = (
        Vec<Vec<u8>>,
        u64,
        Option<String>,
        Vec<(u64, i64, u64, i64)>,
        Vec<u8>,
    );

    fn execute(model: &CostModel, program: &Program, first: i64, second: i64) -> Outcome {
        RESETS.with_borrow_mut(Vec::clear);
        let (mut state, recorder) = model_state(model);
        state.push_new_rust_fn(reset_budget).unwrap();
        state.set_global("reset").unwrap();
        NEXT_BUDGET.set(second);
        state.load(program).unwrap();
        state.set_cost_budget(first).expect("the State is metered");
        let error = state
            .call(ArgCount::Fixed(0), RetCount::Fixed(0))
            .err()
            .map(|error| error.to_string());
        let used = state.cost_used();
        // What the refused or finished run left behind, read unmetered.
        state.set_cost_budget(i64::MAX).unwrap();
        let peek = Program::compile(
            b"return tostring(s) .. '|' .. tostring(i) .. '|' .. \
              (type(t) == 'table' and table.concat(t, ',') or '-')",
            Some(b"fold-cap-reset-peek"),
        )
        .unwrap();
        state.load(&peek).unwrap();
        state.call(ArgCount::Fixed(0), RetCount::Fixed(1)).unwrap();
        let left = state.to_bytes(-1).unwrap().to_vec();
        (
            recorder.prints(),
            used,
            error,
            RESETS.with_borrow(Vec::clone),
            left,
        )
    }

    let source = format!("s = 0 t = {{}} i = 1\n{BODY}\nreset()\ni = 2\n{BODY}\nprint(s, #t)");
    let program = Program::compile(source.as_bytes(), Some(b"fold-cap-reset")).unwrap();
    for model in &differential_models() {
        // Each side's complete cost, so the sweep walks every edge on it.
        let (_, total, error, resets, _) = execute(model, &program, i64::MAX, i64::MAX);
        assert_eq!(error, None, "the program completes under {model:?}");
        let prefix = resets[0].0;
        let prefix = i64::try_from(prefix).unwrap();
        let suffix = i64::try_from(total).unwrap();
        for first in (-1..=prefix + 1).chain([i64::MAX]) {
            for second in -1..=suffix + 1 {
                let run = || execute(model, &program, first, second);
                let capped = with_cost_fold_cap(1, run);
                let uncapped = with_cost_fold_cap(u64::MAX, run);
                assert_eq!(
                    capped, uncapped,
                    "first={first} second={second} under {model:?}"
                );
                // Only `reset` reads the second budget, so a run refused
                // before reaching it is the same run for every other one.
                let (_, _, _, resets, _) = &uncapped.0;
                if resets.is_empty() {
                    break;
                }
            }
        }
    }
}
