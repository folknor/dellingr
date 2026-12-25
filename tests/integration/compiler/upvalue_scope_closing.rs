//! Where code generation closes captured locals: at block, `if` arm, loop
//! iteration and `break` exits, before the slot is reused.

use crate::support;

// The unwritten local can be copied into an already closed cell. A write
// after capture forces sharing until scope exit, then the next local must
// reuse the slot without changing the reader's answer.
fn check_slot_reuse(source: impl Fn(&str) -> String, initial: f64) {
    assert_eq!(support::eval_number(source("")), initial);
    assert_eq!(support::eval_number(source("x = 9")), 9.0);
}

#[test]
fn block_upvalue_closes_before_slot_reuse() {
    check_slot_reuse(
        |write| {
            format!(
                "do local x = 1; f = function() return x end; {write} end
                 local x = 2; return f()"
            )
        },
        1.0,
    );
}

#[test]
fn if_arm_upvalue_closes_and_false_branch_reaches_next_arm() {
    check_slot_reuse(
        |write| {
            format!(
                "if false then local x = 1; f = function() return x end
                 elseif true then local x = 2; f = function() return x end; {write}
                 else local x = 3; f = function() return x end end
                 local x = 4; return f()"
            )
        },
        2.0,
    );
}

#[test]
fn plain_if_arm_closes_captured_local_before_slot_reuse() {
    check_slot_reuse(
        |write| {
            format!(
                "if true then local x = 1; f = function() return x end; {write} end
                 local x = 2; return f()"
            )
        },
        1.0,
    );
}

// Check each result in iteration order. A sum can hide a permutation.
fn check_readers(source: &str, expected: &[i32]) {
    let mut state = dellingr::State::new();
    let count = u8::try_from(expected.len()).expect("the reader results fit a fixed return count");
    support::eval(&mut state, source, count);
    for (slot, &value) in (1..).zip(expected) {
        assert_eq!(
            state.to_number(slot).expect("each reader returns numbers"),
            f64::from(value),
            "result {slot} of {source}"
        );
    }
}

#[test]
fn numeric_for_closes_visible_variable_each_iteration() {
    for (write, expected) in [("", [1, 2, 3]), ("i = i + 10", [11, 12, 13])] {
        let source = format!(
            "local t = {{}}
             for i = 1, 3 do
                 t[i] = function() return i end
                 {write}
             end
             return t[1](), t[2](), t[3]()"
        );
        check_readers(&source, &expected);
    }
}

#[test]
fn generic_for_closes_all_visible_variables_each_iteration() {
    for (write, expected) in [
        ("", [1, 10, 2, 20, 3, 30]),
        ("k, v = k + 3, v + 5", [4, 15, 5, 25, 6, 35]),
    ] {
        let source = format!(
            "local t = {{}}
             for k, v in ipairs({{10, 20, 30}}) do
                 t[k] = function() return k, v end
                 {write}
             end
             local a, b = t[1]()
             local c, d = t[2]()
             return a, b, c, d, t[3]()"
        );
        check_readers(&source, &expected);
    }
}

#[test]
fn break_closes_nested_loop_local_before_slot_reuse() {
    check_slot_reuse(
        |write| {
            format!(
                "while true do
                     do local x = 7; f = function() return x end; {write} break end
                 end
                 local x = 8; return f()"
            )
        },
        7.0,
    );
}

// The break jumps past the loop's fall-through close.
#[test]
fn break_closes_direct_while_local_before_slot_reuse() {
    check_slot_reuse(
        |write| {
            format!(
                "while true do local x = 5; f = function() return x end; {write} break end
                 local x = 6; return f()"
            )
        },
        5.0,
    );
}

#[test]
fn while_iterations_keep_outer_upvalue_shared() {
    assert_eq!(
        support::eval_number(
            "local counter = 0
             while counter < 3 do
                 counter = counter + 1
                 if counter == 1 then f = function() return counter end end
             end
             return f() * 10 + counter"
        ),
        33.0
    );
}

#[test]
fn repeat_condition_first_captures_body_local() {
    // The condition creates the first capture and writes through it before
    // either the back edge or the exit reuses the slot.
    assert!(support::eval_boolean(
        "local t = {}
         local n = 0
         repeat
             n = n + 1
             local x = n
         until (function()
             t[n] = function() return x end
             x = x + 10
             return n == 2
         end)()
         local x = 99
         return t[1]() == 11 and t[2]() == 12"
    ));
}

#[test]
fn nested_writer_shares_the_readers_cell_across_block_exit() {
    assert!(support::eval_boolean(
        "local read, write
         do
             local x = 1
             read = function() return x end
             local function middle()
                 return function() x = x + 1 end
             end
             write = middle()
             write()
             if read() ~= 2 then error('unshared open cell') end
         end
         local x = 99
         write()
         return read() == 3 and x == 99"
    ));
}
