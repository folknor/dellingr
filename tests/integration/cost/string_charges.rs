//! Cost-model invariants for data-dependent native library work.

use dellingr::error::{Error, ErrorKind, LibraryError, TypeError};
use dellingr::limits::MAX_STRING_BYTES;
use dellingr::{ArgCount, Charge, CostModel, Costing, LuaType, RetCount, State};

use super::cost_golden::pinned_cost;
use crate::support;

fn run_with_budget(source: &str, budget: i64) -> (Box<State>, Error) {
    let mut state = State::new();
    state.set_cost_budget(budget).expect("the State is metered");
    support::load(&mut state, source);
    let error = state
        .call(ArgCount::Fixed(0), RetCount::Fixed(0))
        .expect_err("test program exhausts its budget");
    (state, error)
}

#[test]
fn len_is_free_even_for_a_large_string() {
    let subject = "a".repeat(16 * 1024);
    assert_eq!(
        support::cost_of(format!("return string.len('{subject}')")),
        pinned_cost("len_large")
    );
}

/// Capture bytes are produced strings and free; a capture costs only the
/// matcher steps of its open and close items, whatever it captures.
#[test]
fn captures_have_a_constant_cost_delta_independent_of_subject_size() {
    fn cost(subject_len: usize, pattern: &str) -> u64 {
        let subject = "a".repeat(subject_len);
        support::cost_of(format!(
            "for _ = 1, 100 do string.match('{subject}', '{pattern}') end"
        ))
    }

    let short_delta = cost(23, "(%a+)") - cost(23, "%a+");
    let long_delta = cost(1472, "(%a+)") - cost(1472, "%a+");
    assert_eq!(short_delta, long_delta);
    assert_eq!(short_delta, pinned_cost("match_captures"));
}

/// The compile-once half of this check is a crate unit test, since the
/// compilation counter is test-only instrumentation.
#[test]
fn gmatch_full_scan_is_linear_in_its_subject() {
    fn cost(words: usize) -> u64 {
        let subject = "a ".repeat(words);
        support::cost_of(format!("for _ in string.gmatch('{subject}', '%a+') do end"))
    }

    let short = cost(128);
    let long = cost(256);
    assert_eq!(
        long - short,
        pinned_cost("gmatch_subject_doubling"),
        "{short} -> {long}"
    );
}

#[test]
fn extracting_a_helper_does_not_change_the_bill() {
    let inlined = support::cost_of("for _ = 1, 20 do string.upper('abcd') end");
    let extracted = support::cost_of(
        "local function upper() return string.upper('abcd') end for _ = 1, 20 do upper() end",
    );
    assert_eq!(inlined, extracted);
}

#[test]
fn basic_native_charges_are_exact() {
    for (source, expected) in [
        // The transforms: one unit per input byte, changed or not.
        ("return string.upper('')", 0),
        ("return string.upper('abcdef')", 6),
        ("return string.upper('ABC')", 3),
        ("return string.lower('ABC')", 3),
        ("return string.reverse('abc')", 3),
        // One unit per call, whatever the bytes read or produced.
        ("return string.sub('', 1, 0)", 1),
        ("return string.sub('abcdef', 2)", 1),
        // A search's unit, plus one step per empty match: `gsub` replaces at
        // every boundary, `gmatch` steps only when called.
        ("return string.find('', '')", 2),
        ("return string.match('', '')", 2),
        ("return string.gmatch('', '')", 1),
        ("return string.gsub('', '', '')", 2),
        // Output pieces pay a join each but the first: `-a-b-c-` is seven
        // pieces, `-a-bc` four (the unreplaced `bc` one run), and a kept
        // empty match is still a piece. A template pays its own pieces
        // minus one per application (`x`, `%0`, `y`: two).
        ("return string.gsub('abc', '', '-')", 11),
        ("return string.gsub('abc', '', '-', 2)", 6),
        ("return string.gsub('abc', '', function() end)", 11),
        ("return string.gsub('', '', 'x%0y')", 4),
        (
            "local n = 0 for _ in string.gmatch('abc', '') do n = n + 1 end",
            9,
        ),
        ("return string.gsub('abcdef', 'x', 'y', 0)", 1),
        // format: each conversion's events, then a join per boundary
        // between pieces; literal text and a string's own `%s` are free.
        ("return string.format('')", 0),
        ("return string.format('literal text %% only')", 0),
        ("return string.format('%s', 'abcdef')", 0),
        ("return string.format('%.2s', 'abcdef')", 1),
        // Two renders, a quote, and four joins between five pieces.
        ("return string.format('%d %5.2f %q', 1, 2, 'x')", 7),
        // A parse and a render, as `tonumber` then `%d` would pay.
        ("return string.format('%d', '12')", 2),
        ("return string.format('%c', 65)", 1),
        // Table constructor, its array elements, then concat's joins; a
        // given separator is a piece of its own.
        ("return table.concat({}, '')", 1),
        ("return table.concat({}, 'x')", 1),
        ("return table.concat({'a', 'b'})", 4),
        ("return table.concat({'a', 'b'}, '')", 5),
        ("return table.concat({'a', 'bb'}, ',')", 5),
        ("return table.concat({1, 'bb'}, ',')", 6),
        // A number argument is rendered once.
        ("return string.upper(12)", 3),
        ("return string.sub(12345, 2, 3)", 2),
        // Two renders, the call, and three scan comparisons.
        ("return string.find(12345, 3)", 6),
    ] {
        assert_eq!(support::cost_of(source), expected, "{source}");
    }
}

/// Output that crosses the string size cap is refused with the size error,
/// and the bytes produced are free either way. The joins are charged once
/// the output is built, so the refused call charges none and the fitting
/// call its one.
#[test]
fn format_output_across_the_size_cap_charges_only_built_joins() {
    fn after_format(format: &str) -> (dellingr::Result<()>, u64) {
        let mut state = State::new();
        state
            .push_bytes(&vec![b'a'; MAX_STRING_BYTES - 2])
            .expect("a string under the cap fits");
        state.set_global("s").expect("global set");
        let before = state.cost_used();
        let result = support::try_run(&mut state, format!("string.format('{format}', s)"));
        (result, state.cost_used() - before)
    }

    let (fits, fitting_cost) = after_format("%sxy");
    fits.expect("output exactly at the cap fits");
    let (crosses, crossing_cost) = after_format("%sxyzw");
    let error = crosses.expect_err("output past the cap is refused");
    // The literal run is checked as one append, so the error names the size
    // the whole run would reach.
    assert!(
        matches!(error.kind(), ErrorKind::StringSizeExceeded { size, limit }
            if *size == MAX_STRING_BYTES + 2 && *limit == MAX_STRING_BYTES),
        "{error}"
    );
    assert_eq!(crossing_cost, 0);
    assert_eq!(fitting_cost, 1);
}

/// Each call ends with a one-digit conversion. Price only that conversion
/// and joins so the matcher and setup cannot spend the test budget.
#[test]
fn rendering_precedes_the_output_size_check() {
    let model = CostModel::zero()
        .with(Charge::NumberToText, 5)
        .with(Charge::Join, 1);
    // The same s is a literal prefix everywhere except the template case.
    // There "%1" becomes one digit after the two unreplaced bytes "ab",
    // so the output is again one byte longer than s, with one extra join.
    let cases = [
        ("return table.concat({s, 7})", 1),
        ("return table.concat({s, tostring(7)})", 1),
        (
            "local t = setmetatable({s}, {__index = function() return 7 end}) \
             return table.concat(t, nil, 1, 2)",
            1,
        ),
        ("return string.format('%s%s', s, 7)", 1),
        ("return string.format('%s%d', s, 7)", 1),
        ("return string.gsub('ab', '.', {a = s, b = 7})", 1),
        (
            "return string.gsub('ab', '().', function(p) \
             if p == 1 then return s end return p end)",
            1,
        ),
        (
            "return string.gsub('ab', '().', function(p) \
             if p == 1 then return s end return tostring(p) end)",
            1,
        ),
        ("return string.gsub('abc', '()c', s)", 2),
    ];
    for len in [MAX_STRING_BYTES - 1, MAX_STRING_BYTES] {
        let mut state = State::builder()
            .costing(Costing::Metered(model.clone()))
            .build();
        let mut bytes = vec![b'a'; len];
        bytes[len - 2..].copy_from_slice(b"%1");
        state.push_bytes(&bytes).unwrap();
        drop(bytes);
        state.set_global("s").unwrap();
        for (source, joins) in cases {
            let before = state.cost_used();
            let result = support::try_run(&mut state, source);
            let used = state.cost_used() - before;
            if len < MAX_STRING_BYTES {
                result.unwrap();
                assert_eq!(used, 5 + joins, "{source}");
            } else {
                let error = result.expect_err("the digit crosses the string cap");
                assert!(
                    matches!(error.kind(), ErrorKind::StringSizeExceeded { size, limit }
                        if *size == MAX_STRING_BYTES + 1 && *limit == MAX_STRING_BYTES),
                    "{source}: {error}"
                );
                assert_eq!(used, 5, "{source}");
            }
        }
        if len == MAX_STRING_BYTES {
            state.set_cost_budget(0).unwrap();
            for (source, _) in cases {
                let error = support::try_run(&mut state, source).expect_err("rendering refused");
                assert!(
                    matches!(error.kind(), ErrorKind::BudgetExceeded { .. }),
                    "{source}: {error}"
                );
                assert_eq!(state.cost_used(), 0, "{source}");
            }
        }
    }
}

#[test]
fn rawset_and_pattern_argument_errors_precede_admission() {
    for (source, index) in [
        ("rawset(1)", 1),
        ("rawset(_G)", 2),
        ("rawset(_G, nil)", 3),
        ("string.find('a', 'a', 1.5)", 3),
        ("string.match('a', 'a', 1.5)", 3),
        ("string.gmatch('a', 'a', 1.5)", 3),
        ("string.find(1, false, 1.5)", 2),
        ("string.match(1, 2, false)", 3),
        ("string.gmatch(1, 2, false)", 3),
        ("string.gsub(1, 2, false)", 3),
        ("string.gsub(1, 2, 3, 1.5)", 4),
    ] {
        for budget in [0, 10] {
            let mut state = State::new();
            state.set_cost_budget(budget).unwrap();
            let error = support::try_run(&mut state, source).expect_err("invalid argument");
            assert!(
                matches!(error.kind(), ErrorKind::ArgError(arg) if arg.arg_number() == index),
                "{source}: {error}"
            );
            assert_eq!(state.cost_used(), 0, "{source}");
            assert_eq!(state.cost_remaining(), budget, "{source}");
        }
    }
}

#[test]
fn rawset_charges_an_attempted_store_with_a_nil_key() {
    for source in ["rawset(_G, nil, 1)", "_G[nil] = 1"] {
        let mut state = State::new();
        let error = support::try_run(&mut state, source).expect_err("nil key");
        assert!(matches!(
            error.kind(),
            ErrorKind::TypeError(TypeError::TableKeyNil)
        ));
        assert_eq!(state.cost_used(), 1, "{source}");
        state.set_cost_budget(0).unwrap();
        let error = support::try_run(&mut state, source).expect_err("write refused");
        assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
        assert_eq!(state.cost_used(), 0, "{source}");
    }
}

#[test]
fn gsub_rejects_an_invalid_replacement_before_charging() {
    for source in [
        "return string.gsub('subject', 'pattern')",
        "return string.gsub('subject', 'pattern', false)",
        // Replacement validation precedes both numeric renderings and the call unit.
        "return string.gsub(12, 'x', false)",
        "return string.gsub('subject', 12, false)",
    ] {
        let mut state = State::new();
        state.set_cost_budget(0).expect("the State is metered");
        support::load(&mut state, source);
        let error = state
            .call(ArgCount::Fixed(0), RetCount::Fixed(1))
            .expect_err("gsub should reject the replacement type");

        assert!(
            error.to_string().contains("bad argument #3 to 'gsub'"),
            "unexpected error: {error}"
        );
        assert_eq!(state.cost_used(), pinned_cost("gsub_invalid_replacement"));
    }
}

/// gmatch reads a leading `^` as a literal byte by compiling it that way, not
/// by rewriting the pattern to `%^`, so `^a` and `%^a` run the same matcher
/// program and, with pattern bytes free, cost the same.
#[test]
fn gmatch_leading_caret_is_charged_as_written() {
    fn cost(pattern: &str) -> u64 {
        support::cost_of(format!(
            "local n = 0 for w in string.gmatch('^a^a', '{pattern}') do n = n + #w end \
             if n ~= 4 then error('two literal-caret matches expected') end"
        ))
    }
    assert_eq!(cost("%^a") - cost("^a"), pinned_cost("gmatch_caret_delta"));
    // 1 for the call, 5 + 5 + 2 matcher steps for two matches and the final
    // miss, and the two loop adds.
    assert_eq!(cost("^a"), 15);
}

/// A match is never free: an empty pattern or needle (plain or not) found at
/// `init` pays its call unit and the one `MatchStep` an empty match is, up to
/// and including the end of the subject. Past the end no search runs, and
/// the call pays its unit alone.
#[test]
fn empty_find_and_match_pay_one_step_per_match() {
    let matched = pinned_cost("empty_find_match");
    for (source, results, cost) in [
        ("return string.find('abc', '', 4)", "4 3", matched),
        ("return string.find('abc', '', 5)", "nil", 1),
        ("return string.find('abc', '', 2, true)", "2 1", matched),
        ("return string.match('abc', '', 3)", "", matched),
        ("return string.match('abc', '', 5)", "nil", 1),
        ("return string.find('abc', '^')", "1 0", matched),
    ] {
        let mut state = State::new();
        support::run(
            &mut state,
            format!(
                "local r = table.pack({}) local out = {{}} \
                 for i = 1, r.n do out[i] = tostring(r[i]) end \
                 result = table.concat(out, ' ')",
                source.trim_start_matches("return ")
            ),
        );
        state.get_global("result").expect("result is set");
        assert_eq!(state.to_string(-1).expect("result is a string"), results);
        assert_eq!(support::cost_of(source), cost, "{source}");
    }
}

#[test]
fn matcher_refusal_is_a_budget_error_at_the_exact_budget() {
    let mut state = State::new();
    support::run(&mut state, "iter = string.gmatch('aaaaaaaa', 'a*a*a*a*b')");
    state.set_cost_budget(17).expect("the State is metered");
    support::load(&mut state, "return iter()");
    let error = state
        .call(ArgCount::Fixed(0), RetCount::Fixed(1))
        .expect_err("pathological matcher exhausts its budget");
    assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
    assert_eq!(state.cost_used(), pinned_cost("matcher_refusal"));
}

#[test]
fn gsub_does_not_return_a_partial_result_and_keeps_callback_effects() {
    let (mut state, error) = run_with_budget(
        "calls = 0; result = string.gsub('aaaa', 'a', function() calls = calls + 1; return 'xx' end)",
        // The first global write, the call, the first match's comparison,
        // and the first replacement's add and write.
        5,
    );
    assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
    support::eval(&mut state, "return calls, result", 2);
    assert!(state.to_number(-2).expect("calls is numeric") > 0.0);
    assert_eq!(state.typ(-1), LuaType::Nil);
}

#[test]
fn gmatch_refusal_does_not_advance_the_iterator() {
    let mut state = State::new();
    support::run(&mut state, "iter = string.gmatch('one two', '%a+')");
    state.set_cost_budget(0).expect("the State is metered");
    support::load(&mut state, "return iter()");
    let error = state
        .call(ArgCount::Fixed(0), RetCount::Fixed(1))
        .expect_err("iterator refuses before a match");
    assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));

    state.set_cost_budget(1_000).expect("the State is metered");
    support::eval(&mut state, "return iter()", 1);
    assert_eq!(
        state.to_string(-1).expect("iterator returns a string"),
        "one"
    );
}

/// A search that runs to the end without a match leaves the iterator
/// exhausted: calling it again runs no matcher steps, where a rescan of the
/// suffix would charge the miss's steps again.
#[test]
fn gmatch_miss_exhausts_the_iterator() {
    let mut state = State::new();
    support::run(
        &mut state,
        "iter = string.gmatch('a long subject without digits', '%d')",
    );
    let mut call_costs = Vec::new();
    for _ in 0..3 {
        let before = state.cost_used();
        support::eval(&mut state, "return select('#', iter())", 1);
        assert_eq!(state.to_number(-1).expect("a count"), 0.0);
        state.pop(1).expect("the count is on the stack");
        call_costs.push(state.cost_used() - before);
    }
    assert!(
        call_costs[0] > call_costs[1],
        "the miss charges its steps once: {call_costs:?}"
    );
    assert_eq!(call_costs[1], call_costs[2], "{call_costs:?}");
}

/// The compile-once half of this check is a crate unit test, since the
/// compilation counter is test-only instrumentation.
#[test]
fn malformed_gmatch_iterator_repeats_its_deferred_error() {
    let mut state = State::new();
    support::run(&mut state, "iter = string.gmatch('abc', '%')");
    for _ in 0..2 {
        support::load(&mut state, "return iter()");
        let error = state
            .call(ArgCount::Fixed(0), RetCount::Fixed(1))
            .expect_err("malformed iterator reports its deferred error");
        assert!(matches!(error.kind(), ErrorKind::PatternError(_)));
    }
}

#[test]
fn gsub_keeps_its_pattern_across_collections_in_its_replacement() {
    let mut state = State::new();
    support::eval(
        &mut state,
        "local junk
             local out, n = string.gsub('a1b2c3d4e5f6', '(%a)(%d)',
                 function(a, d)
                     for i = 1, 200 do junk = {i, tostring(i)} end
                     local inner = string.gsub(a .. d, '(%a)(%d)', '%2%1')
                     return inner
                 end)
             return out .. ':' .. n",
        1,
    );
    assert_eq!(
        state.to_string(-1).expect("gsub result is a string"),
        "1a2b3c4d5e6f:6"
    );
}

#[test]
fn state_is_reusable_after_a_native_refusal() {
    let (mut state, error) = run_with_budget("return string.upper('abcdef')", 0);
    assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
    state.set_cost_budget(100).expect("the State is metered");
    support::eval(&mut state, "return string.upper('ok')", 1);
    assert_eq!(state.to_string(-1).expect("retry result is string"), "OK");
}

#[cfg(feature = "snapshot")]
#[test]
fn refusal_leaves_snapshot_state_quiescent() {
    let mut matcher_state = State::new();
    support::run(&mut matcher_state, "iter = string.gmatch('aaaa', 'a+')");
    support::load(&mut matcher_state, "return iter()");
    // Discard the warm result: a retained return value would leave the stack
    // non-empty and fail quiescence for reasons unrelated to the refusal.
    matcher_state
        .call(ArgCount::Fixed(0), RetCount::Fixed(0))
        .expect("warm iterator call runs");
    support::run(&mut matcher_state, "iter = string.gmatch('aaaa', 'a+')");
    matcher_state
        .set_cost_budget(0)
        .expect("the State is metered");
    support::load(&mut matcher_state, "return iter()");
    let matcher_error = matcher_state
        .call(ArgCount::Fixed(0), RetCount::Fixed(1))
        .expect_err("matcher refusal occurs after the cache hit");

    let upper = run_with_budget("return string.upper('abcdef')", 0);
    for (label, (state, error)) in [
        ("upper", upper),
        ("matcher", (matcher_state, matcher_error)),
    ] {
        assert!(matches!(error.kind(), ErrorKind::BudgetExceeded { .. }));
        state
            .save_state()
            .unwrap_or_else(|err| panic!("{label} refusal left the state non-quiescent: {err:?}"));
    }
}

#[test]
fn table_concat_cost_is_identical_with_or_without_a_budget() {
    for (source, expected_cost, expect_invalid_value) in [
        ("return table.concat({'a', 'bb'}, ',')", 5, false),
        // The constructor's charges; the joins are never reached.
        ("return table.concat({'a', false, 'bb'}, ',')", 4, true),
    ] {
        for budget in [None, Some(1_000_000)] {
            let mut state = State::new();
            if let Some(budget) = budget {
                state.set_cost_budget(budget).expect("the State is metered");
            }
            support::load(&mut state, source);
            let result = state.call(ArgCount::Fixed(0), RetCount::Fixed(1));
            if expect_invalid_value {
                let error = result.expect_err("concat rejects a boolean element");
                assert!(matches!(
                    error.kind(),
                    ErrorKind::LibraryError(LibraryError::InvalidConcatValue {
                        value_type: LuaType::Boolean,
                        index: 2,
                    })
                ));
            } else {
                result.expect("concat accepts string elements");
                assert_eq!(
                    state.to_string(-1).expect("concat returns a string"),
                    "a,bb"
                );
            }
            assert_eq!(state.cost_used(), expected_cost, "{source}");
        }
    }
}

/// A template writing a position capture and a function returning it are
/// the same work: equal totals, and under every budget the same admitted
/// prefix, since both pay each rendering and join before the next search.
#[test]
fn gsub_position_template_and_function_admit_the_same_prefix() {
    let template = "return string.gsub('a b c', '()%a', '%1')";
    let function = "return string.gsub('a b c', '()%a', f)";
    let outcome = |source: &str, budget: Option<i64>| {
        let mut state = State::new();
        support::run(&mut state, "function f(p) return p end");
        state
            .set_cost_budget(budget.unwrap_or(i64::MAX))
            .expect("the State is metered");
        support::load(&mut state, source);
        let result = state.call(ArgCount::Fixed(0), RetCount::Fixed(1));
        let text = result
            .is_ok()
            .then(|| state.to_string(-1).expect("gsub returns a string"));
        (text, state.cost_used())
    };
    let (text, total) = outcome(template, None);
    assert_eq!(text.as_deref(), Some("1 3 5"));
    assert_eq!(outcome(function, None), (text, total));
    for budget in 0..=i64::try_from(total).expect("a small cost") {
        assert_eq!(
            outcome(template, Some(budget)),
            outcome(function, Some(budget)),
            "budget {budget}"
        );
    }
}

#[test]
fn gsub_count_only_cost_matches_between_fresh_states() {
    let source = "return string.gsub('ab ab ab', '(%a+)', '%1%1')";
    assert_eq!(support::cost_of(source), support::cost_of(source));
}
