use dellingr::{ArgCount, RetCount, State};

use crate::support;

fn run_one(code: &str) -> Box<State> {
    let mut state = State::new();
    support::eval(&mut state, code, 1);
    state
}

#[test]
fn gsub_dot_matches_utf8_bytes() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"return string.gsub("\226\154\160", ".", "X")"#,
        2,
    );

    assert_eq!(state.to_bytes(-2).unwrap(), b"XXX");
    assert_eq!(state.to_number(-1).unwrap(), 3.0);
}

#[test]
fn gsub_can_remove_multibyte_string_bytewise() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"return string.gsub("\226\154\160", ".", "")"#,
        2,
    );

    assert_eq!(state.to_bytes(-2).unwrap(), b"");
    assert_eq!(state.to_number(-1).unwrap(), 3.0);
}

#[test]
fn gsub_can_produce_invalid_utf8() {
    let state = run_one(
        r#"
        return string.gsub("\226\154\160", ".", function()
            return string.format("%c", 255)
        end)
        "#,
    );

    assert_eq!(state.to_bytes(-1).unwrap(), &[0xff, 0xff, 0xff]);
}

#[test]
fn empty_pattern_find_and_match_respect_init_bounds() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local f1, f2 = string.find("abc", "", 4)
            local f3 = string.find("abc", "", 5)
            local m1 = string.match("abc", "", 4)
            local m2 = string.match("abc", "", 5)
            return f1, f2, f3, m1, m2
        "#,
        5,
    );

    assert_eq!(state.to_number(-5).unwrap(), 4.0);
    assert_eq!(state.to_number(-4).unwrap(), 3.0);
    assert_eq!(state.typ(-3), dellingr::LuaType::Nil);
    assert_eq!(state.to_bytes(-2).unwrap(), b"");
    assert_eq!(state.typ(-1), dellingr::LuaType::Nil);
}

#[test]
fn empty_pattern_gsub_replaces_boundaries() {
    let mut state = State::new();
    support::eval(&mut state, r#"return string.gsub("abc", "", "-")"#, 2);

    assert_eq!(state.to_string(-2).unwrap(), "-a-b-c-");
    assert_eq!(state.to_number(-1).unwrap(), 4.0);
}

#[test]
fn empty_pattern_gsub_respects_replacement_limit() {
    let mut state = State::new();
    support::eval(&mut state, r#"return string.gsub("abc", "", "-", 2)"#, 2);

    assert_eq!(state.to_string(-2).unwrap(), "-a-bc");
    assert_eq!(state.to_number(-1).unwrap(), 2.0);
}

#[test]
fn empty_pattern_gmatch_visits_each_boundary() {
    let state = run_one(
        r#"
        local count = 0
        for match in string.gmatch("abc", "") do
            if match ~= "" then return -1 end
            count = count + 1
        end
        return count
        "#,
    );

    assert_eq!(state.to_number(-1).unwrap(), 4.0);
}

#[test]
fn exhausted_gmatch_iterators_return_no_results() {
    // Every exhaustion exit: init past the end, no match left, a general
    // iterator past its last match, and the empty-pattern iterator; each
    // stays exhausted on a repeat call.
    let state = run_one(
        r##"
        local function counts(iter, calls)
            local out = {}
            for i = 1, calls do out[i] = select("#", iter()) end
            return table.concat(out, ",")
        end
        local got = counts(string.gmatch("abc", "a", 5), 2)
            .. ";" .. counts(string.gmatch("abc", "z"), 2)
            .. ";" .. counts(string.gmatch("abc", "a"), 3)
            .. ";" .. counts(string.gmatch("ab", ""), 4)
        return got
        "##,
    );

    assert_eq!(state.to_bytes(-1).unwrap(), b"0,0;0,0;1,0,0;1,1,1,0");
}

#[test]
fn gmatch_treats_a_leading_caret_as_literal() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local none = 0
            for _ in string.gmatch("aaa", "^a") do none = none + 1 end
            local found = {}
            for x in string.gmatch("^a^a", "^a") do found[#found + 1] = x end
            return none, #found, found[1], found[2]
            "#,
        4,
    );
    assert_eq!(state.to_number(-4).unwrap(), 0.0);
    assert_eq!(state.to_number(-3).unwrap(), 2.0);
    assert_eq!(state.to_bytes(-2).unwrap(), b"^a");
    assert_eq!(state.to_bytes(-1).unwrap(), b"^a");
}

#[test]
fn gmatch_returns_a_self_contained_closure() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local f = string.gmatch("a b", "%w+")
            return type(f), f(), f(), f()
            "#,
        4,
    );
    assert_eq!(state.to_bytes(-4).unwrap(), b"function");
    assert_eq!(state.to_bytes(-3).unwrap(), b"a");
    assert_eq!(state.to_bytes(-2).unwrap(), b"b");
    assert_eq!(state.typ(-1), dellingr::LuaType::Nil);
}

#[test]
fn gmatch_iterators_are_called_through_every_function_route() {
    // An iterator is a function value: a `__call`, `__index` or `__newindex`
    // handler, a tail call and a method-style call all step it, and the
    // arguments they pass are ignored.
    let mut state = State::new();
    support::run(
        &mut state,
        r#"
            local it = string.gmatch("a b c d e f", "%a")
            local callable = setmetatable({}, {__call = it})
            if callable(1, 2) ~= "a" then error("__call") end
            local reader = setmetatable({}, {__index = it})
            if reader.missing ~= "b" then error("__index") end
            local writer = setmetatable({}, {__newindex = it})
            writer.x = 1
            if rawget(writer, "x") ~= nil then error("__newindex stored") end
            local function tail() return it() end
            if tail() ~= "d" then error("tail call") end
            local holder = {step = it}
            if holder:step() ~= "e" then error("method call") end
            if it ~= it or it == string.gmatch("a", "%a") then error("identity") end
            if type(it) ~= "function" then error("type") end
            local rendered = tostring(it)
            if rendered:sub(1, 9) ~= "function:" then error(rendered) end
            for rest in it do
                if rest ~= "f" then error("generic for") end
            end
        "#,
    );
}

#[test]
fn gmatch_captures_survive_collection_between_pushes() {
    // The iterator is the only owner of a built subject; each capture is
    // interned while collection runs at every allocation.
    let mut state = State::new();
    state.gc_set_threshold(1);
    support::run(
        &mut state,
        r#"
            local tail, pattern = "cd", "(%a)"
            local it = string.gmatch("ab" .. tail, pattern .. pattern)
            tail, pattern = nil, nil
            local a, b = it()
            local c, d = it()
            if a .. b .. c .. d ~= "abcd" then error(a .. b .. c .. d) end
        "#,
    );
}

#[test]
fn gmatch_closures_keep_independent_state() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local f = string.gmatch("ab", ".")
            local g = string.gmatch("xy", ".")
            return f(), g(), f(), g()
            "#,
        4,
    );
    assert_eq!(state.to_bytes(-4).unwrap(), b"a");
    assert_eq!(state.to_bytes(-3).unwrap(), b"x");
    assert_eq!(state.to_bytes(-2).unwrap(), b"b");
    assert_eq!(state.to_bytes(-1).unwrap(), b"y");
}

#[test]
fn sub_and_reverse_are_bytewise() {
    let state = run_one(
        r#"
        local first = string.sub("\226\154\160", 1, 1)
        local reversed = string.reverse("\226\154\160")
        return first .. reversed
        "#,
    );

    assert_eq!(state.to_bytes(-1).unwrap(), &[0xe2, 0xa0, 0x9a, 0xe2]);
}

#[test]
fn push_bytes_and_to_bytes_preserve_invalid_utf8() {
    let mut state = State::new();
    state
        .push_bytes(&[0xff, b'a'])
        .expect("short test string fits");

    assert_eq!(state.to_bytes(-1).unwrap(), &[0xff, b'a']);
    assert_eq!(state.to_string(-1).unwrap(), "\u{fffd}a");
}

#[test]
fn match_backreferences_compare_captures() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local mismatch = string.match("ab", "(a)%1")
            local single = string.match("aa", "(a)%1")
            local repeated = string.match("abcabc", "(abc)%1")
            local empty = string.match("b", "^(a*)%1b$")
            local short = string.match("abcab", "^(abc)%1$")
            return mismatch, single, repeated, empty, short
            "#,
        5,
    );

    assert_eq!(state.typ(-5), dellingr::LuaType::Nil);
    assert_eq!(state.to_bytes(-4).unwrap(), b"a");
    assert_eq!(state.to_bytes(-3).unwrap(), b"abc");
    assert_eq!(state.to_bytes(-2).unwrap(), b"");
    assert_eq!(state.typ(-1), dellingr::LuaType::Nil);
}

#[test]
fn find_backreferences_compare_captures() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local mismatch_start, mismatch_end = string.find("ab", "(a)%1")
            local start, finish, capture = string.find("zaaz", "(a)%1")
            return mismatch_start, mismatch_end, start, finish, capture
            "#,
        5,
    );

    assert_eq!(state.typ(-5), dellingr::LuaType::Nil);
    assert_eq!(state.typ(-4), dellingr::LuaType::Nil);
    assert_eq!(state.to_number(-3).unwrap(), 2.0);
    assert_eq!(state.to_number(-2).unwrap(), 3.0);
    assert_eq!(state.to_bytes(-1).unwrap(), b"a");
}

#[test]
fn string_match_returns_all_32_capture_results() {
    for (pattern, subject, expected_position) in [
        ("()".repeat(32), "x".to_owned(), true),
        ("(x)".repeat(32), "x".repeat(32), false),
    ] {
        let mut state = State::new();
        support::load(
            &mut state,
            format!("return string.match({subject:?}, {pattern:?})"),
        );
        state.call(ArgCount::Fixed(0), RetCount::All).unwrap();
        assert_eq!(state.get_top(), 32);
        for index in 1..=32 {
            if expected_position {
                assert_eq!(state.to_number(index).unwrap(), 1.0);
            } else {
                assert_eq!(state.to_bytes(index).unwrap(), b"x");
            }
        }
    }
}

#[test]
fn position_captures_are_numbers_in_all_string_wrappers() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
        local fa, fb, fc, fd, fe = string.find("abc", "()(a)()")
        local m1, m2, m3 = string.match("abc", "()(a)()")
        local g1, g2, g3
        for x, y, z in string.gmatch("abc", "()(a)()") do
            g1, g2, g3 = x, y, z
            break
        end
        return fa, fb, fc, fd, fe, m1, m2, m3, g1, g2, g3
        "#,
        11,
    );

    // find: start, end, then the () (a) () captures -> 1, 1, 1, "a", 2.
    assert_eq!(state.to_number(-11).unwrap(), 1.0);
    assert_eq!(state.to_number(-10).unwrap(), 1.0);
    assert_eq!(state.to_number(-9).unwrap(), 1.0);
    assert_eq!(state.to_bytes(-8).unwrap(), b"a");
    assert_eq!(state.to_number(-7).unwrap(), 2.0);
    // match and gmatch: the three captures -> 1, "a", 2.
    assert_eq!(state.to_number(-6).unwrap(), 1.0);
    assert_eq!(state.to_bytes(-5).unwrap(), b"a");
    assert_eq!(state.to_number(-4).unwrap(), 2.0);
    assert_eq!(state.to_number(-3).unwrap(), 1.0);
    assert_eq!(state.to_bytes(-2).unwrap(), b"a");
    assert_eq!(state.to_number(-1).unwrap(), 2.0);
}

#[test]
fn position_captures_use_absolute_positions_after_init() {
    let state = run_one(r#"return string.match("abc", "()", 3)"#);
    assert_eq!(state.to_number(-1).unwrap(), 3.0);
}

#[test]
fn resumed_patterns_keep_frontier_context_and_absolute_captures() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
        local a, b = string.find("ab", "%f[%a]%a", 2)
        local c, d = string.find("abcd", "%f[%w]%w", 2)
        local m, p, q = string.match("ab", "()(b)()", 2)
        local out, n = string.gsub("abcd", "%f[%w]%w", "X")
        local g
        for x in string.gmatch("ab", ".%f[%z]") do g = x end
        return a, b, c, d, m, p, q, out, n, g
        "#,
        10,
    );
    assert_eq!(state.typ(-10), dellingr::LuaType::Nil);
    assert_eq!(state.typ(-9), dellingr::LuaType::Nil);
    assert_eq!(state.typ(-8), dellingr::LuaType::Nil);
    assert_eq!(state.typ(-7), dellingr::LuaType::Nil);
    assert_eq!(state.to_number(-6).unwrap(), 2.0);
    assert_eq!(state.to_bytes(-5).unwrap(), b"b");
    assert_eq!(state.to_number(-4).unwrap(), 3.0);
    assert_eq!(state.to_bytes(-3).unwrap(), b"Xbcd");
    assert_eq!(state.to_number(-2).unwrap(), 1.0);
    assert_eq!(state.to_bytes(-1).unwrap(), b"b");
}

#[test]
fn deferred_pattern_validation_keeps_existing_call_timing() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
            local f = string.find("abc", "%", 5)
            local m = string.match("abc", "%", 5)
            local g, n = string.gsub("abc", "%", "X", 0)
            local iter = string.gmatch("abc", "%")
            return f, m, g, n, type(iter)
            "#,
        5,
    );
    assert_eq!(state.typ(-5), dellingr::LuaType::Nil);
    assert_eq!(state.typ(-4), dellingr::LuaType::Nil);
    assert_eq!(state.to_bytes(-3).unwrap(), b"abc");
    assert_eq!(state.to_number(-2).unwrap(), 0.0);
    assert_eq!(state.to_bytes(-1).unwrap(), b"function");
}

#[test]
fn end_position_patterns_match_once() {
    let mut state = State::new();
    support::eval(
        &mut state,
        r#"
        local a, b = string.find("", "$")
        local c = string.match("", "$")
        local d, e = string.find("abc", "$", 4)
        local n = 0
        for _ in string.gmatch("abc", "$") do n = n + 1 end
        return a, b, c, d, e, n
        "#,
        6,
    );
    assert_eq!(state.to_number(-6).unwrap(), 1.0);
    assert_eq!(state.to_number(-5).unwrap(), 0.0);
    assert_eq!(state.to_bytes(-4).unwrap(), b"");
    assert_eq!(state.to_number(-3).unwrap(), 4.0);
    assert_eq!(state.to_number(-2).unwrap(), 3.0);
    assert_eq!(state.to_number(-1).unwrap(), 1.0);
}

#[cfg(feature = "fault-injection")]
#[test]
fn gmatch_refused_push_preserves_the_next_match() {
    // Sweep every structural refusal in one iterator call, then retry that
    // same globally rooted closure. Merely checking State reuse misses an
    // iterator that has silently consumed its result or torn its end marker.
    let cases = [
        ("abc".to_owned(), "%a*".to_owned(), vec!["abc"]),
        ("ab".to_owned(), "(.)".to_owned(), vec!["a"]),
        ("ab".to_owned(), String::new(), vec![""]),
        ("a".repeat(32), "(a)".repeat(32), vec!["a"; 32]),
    ];
    for (subject, pattern, expected) in cases {
        let setup = format!("iterator = string.gmatch({subject:?}, {pattern:?})");
        let prepare = || {
            let mut state = run_one(&setup);
            state.set_top(0).unwrap();
            state.get_global("iterator").unwrap();
            state
        };
        let mut baseline = prepare();
        baseline.arm_fault_injection(None);
        baseline.call(ArgCount::Fixed(0), RetCount::All).unwrap();
        let count = baseline
            .finish_fault_injection()
            .iter()
            .filter(|event| event.eligible)
            .count();
        assert_eq!(baseline.get_top(), expected.len());
        for target in 1..=count {
            let mut state = prepare();
            state.arm_fault_injection(Some(u32::try_from(target).unwrap()));
            let result = state.call(ArgCount::Fixed(0), RetCount::All);
            let events = state.finish_fault_injection();
            assert_eq!(
                events.iter().filter(|event| event.fired).count(),
                1,
                "target {target}: {events:?}"
            );
            assert!(result.is_err(), "target {target}: {events:?}");
            assert_eq!(state.get_top(), 0);
            state.get_global("iterator").unwrap();
            state.call(ArgCount::Fixed(0), RetCount::All).unwrap();
            assert_eq!(state.get_top(), expected.len(), "target {target}");
            for (index, value) in expected.iter().enumerate() {
                assert_eq!(
                    state.to_bytes(isize::try_from(index + 1).unwrap()).unwrap(),
                    value.as_bytes(),
                    "target {target}"
                );
            }
            state.set_top(0).unwrap();
            state.get_global("iterator").unwrap();
            state.call(ArgCount::Fixed(0), RetCount::All).unwrap();
            if pattern == "%a*" || expected.len() == 32 {
                assert_eq!(state.get_top(), 0, "target {target}");
            } else {
                assert_eq!(state.get_top(), 1, "target {target}");
                let next: &[u8] = if pattern.is_empty() { b"" } else { b"b" };
                assert_eq!(state.to_bytes(1).unwrap(), next, "target {target}");
            }
        }
    }
}
