//! Table library charges and error precedence at the budget boundary.

use dellingr::error::ErrorKind;
use dellingr::{ArgCount, RetCount, State};

use crate::support;

#[test]
fn table_sort_charges_before_mutating() {
    // At an exhausted budget the sort must be blocked BEFORE it mutates the
    // table or runs the comparator. table_sort charges its cost up front, so
    // with budget 0 it errors instead of sorting.
    let mut state = State::new();
    support::eval(&mut state, "return {3, 1, 2}", 1);

    state.set_cost_budget(0).expect("the State is metered");
    let err = host_table_sort(&mut state).expect_err("exhausted budget must block the sort");
    assert!(matches!(err.kind(), ErrorKind::BudgetExceeded { .. }));
    assert_eq!(state.get_top(), 1);

    // Restore budget and confirm the table is untouched: still {3, 1, 2}.
    state
        .set_cost_budget(i64::MAX)
        .expect("the State is metered");
    state.push_number(1.0).unwrap();
    state.get_table(1).unwrap();
    assert_eq!(state.to_number(-1).unwrap(), 3.0);
}

#[test]
fn table_move_costs_empty_and_each_moved_element() {
    for (code, expected_cost) in [
        // The constructor's table, then one write per copied element; an
        // empty range copies, and charges, nothing.
        ("return table.move({}, 1, 0, 1)", 1),
        ("return table.move({}, 1, 1, 1)", 2),
        ("return table.move({}, 1, 3, 1)", 4),
    ] {
        let mut state = State::new();
        support::eval(&mut state, code, 1);
        assert_eq!(state.cost_used(), expected_cost, "{code}");
    }

    let mut state = State::new();
    state.set_cost_budget(0).expect("the State is metered");
    // Call the native function directly so bytecode dispatch cannot consume
    // the exhausted budget first: an empty move needs no budget.
    state.get_global("table").unwrap();
    state.push_bytes(b"move").expect("short test string fits");
    state.get_table(-2).expect("table.move lookup succeeds");
    state.remove(-2).expect("table table is removed");
    state.new_table().unwrap();
    state.push_number(2.0).unwrap();
    state.push_number(1.0).unwrap();
    state.push_number(1.0).unwrap();
    state
        .call(ArgCount::Fixed(4), RetCount::Fixed(1))
        .expect("an empty table.move charges nothing, so a spent budget admits it");
    assert_eq!(state.cost_used(), 0);
}

fn table_after_budgeted_move(budget: i64) -> (dellingr::error::Error, Vec<f64>) {
    let mut state = State::new();
    support::run(&mut state, "t = {1, 2, 3, 4, 5}");
    state.set_cost_budget(budget).expect("the State is metered");
    support::load(&mut state, "table.move(t, 1, 4, 2)");
    let error = state
        .call(ArgCount::Fixed(0), RetCount::Fixed(0))
        .expect_err("limited move must stop at the exhausted budget");

    state.get_global("t").unwrap();
    let mut values = Vec::new();
    for index in 1..=5 {
        state.push_number(index as f64).unwrap();
        state.get_table(-2).expect("table read succeeds");
        values.push(state.to_number(-1).expect("table value is numeric"));
        state.pop(1).unwrap();
    }
    (error, values)
}

#[test]
fn table_move_budget_zero_does_not_mutate() {
    let (error, values) = table_after_budgeted_move(0);
    assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
    assert_eq!(values, [1.0, 2.0, 3.0, 4.0, 5.0]);
}

#[test]
fn table_move_budget_partial_mutation_is_deterministic() {
    let first = table_after_budgeted_move(2);
    let second = table_after_budgeted_move(2);
    assert!(matches!(first.0.kind(), ErrorKind::BudgetExceeded { .. }));
    assert!(matches!(second.0.kind(), ErrorKind::BudgetExceeded { .. }));
    assert_eq!(first.1, [1.0, 2.0, 3.0, 3.0, 4.0]);
    assert_eq!(first.1, second.1);
}

#[test]
fn table_move_cost_matches_between_fresh_states() {
    let run = || {
        let mut state = State::new();
        support::run(&mut state, "local t = {1, 2, 3}; table.move(t, 1, 3, 4)");
        state.cost_used()
    };
    assert_eq!(run(), run());
}

fn host_table_sort(state: &mut State) -> dellingr::Result<()> {
    state.get_global("table")?;
    state.push_string("sort")?;
    state.get_table(-2)?;
    state.remove(-2)?;
    state.push_value(1)?;
    state.call(ArgCount::Fixed(1), RetCount::Fixed(0))
}

#[test]
fn move_scratch_failure_precedes_the_first_write() {
    use dellingr::limits::MAX_STACK_SIZE;
    use dellingr::{Charge, CostModel, Costing};

    for table in ["{42}", "setmetatable({42}, {__index = {}})"] {
        for budget in [None, Some(0), Some(8)] {
            let model = CostModel::zero().with(Charge::TableWrite, 3);
            let mut state = State::builder().costing(Costing::Metered(model)).build();
            support::run(&mut state, format!("t = {table}; move = table.move"));
            state.set_top((MAX_STACK_SIZE - 5) as isize).unwrap();
            state.get_global("move").unwrap();
            state.get_global("t").unwrap();
            for key in [1.0, 100.0, 101.0] {
                state.push_number(key).unwrap();
            }
            if let Some(limit) = budget {
                state.set_cost_budget(limit).unwrap();
            }
            let before = (state.cost_used(), state.cost_remaining());
            let error = state
                .call(ArgCount::Fixed(4), RetCount::Fixed(0))
                .unwrap_err();
            assert!(
                matches!(error.kind(), ErrorKind::StackOverflow { .. }),
                "{error}"
            );
            assert_eq!((state.cost_used(), state.cost_remaining()), before);
            state.set_top(0).unwrap();
            state.get_global("t").unwrap();
            state.push_number(101.0).unwrap();
            state.get_table_raw(1).unwrap();
            assert_eq!(state.typ(-1), dellingr::LuaType::Nil);
        }
    }
}

#[test]
fn concat_validates_both_indices_before_rendering_the_separator() {
    use dellingr::{Charge, CostModel, Costing};

    for (args, index) in [("42, false", 3), ("42, 1, 1.5", 4), ("false, false", 2)] {
        for budget in [0, 11] {
            let model = CostModel::zero().with(Charge::NumberToText, 5);
            let mut state = State::builder().costing(Costing::Metered(model)).build();
            support::load(&mut state, format!("return table.concat({{}}, {args})"));
            state.set_cost_budget(budget).unwrap();
            let error = state
                .call(ArgCount::Fixed(0), RetCount::Fixed(1))
                .unwrap_err();
            assert!(
                matches!(error.kind(), ErrorKind::ArgError(arg) if arg.arg_number() == index),
                "{error}"
            );
            assert_eq!((state.cost_used(), state.cost_remaining()), (0, budget));
        }
    }
    let mut state = State::new();
    support::run(&mut state, "t = {}");
    state.set_cost_budget(1).unwrap();
    support::eval(&mut state, "return table.concat(t, 42, 2, 1)", 1);
    assert_eq!((state.cost_used(), state.cost_remaining()), (1, 0));
}
