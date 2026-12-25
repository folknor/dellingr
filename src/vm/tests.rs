use super::Bytecode;
use super::Instr;
use super::State;
use super::lua_val::Val;
use crate::compiler::compile;
use crate::instr::{ArithOp, ArithOperands, RetCount};

/// The GC tests walk chains long enough that one native frame per link cannot
/// fit this stack, even with release frames.
const ITERATIVE_GC_TEST_STACK_BYTES: usize = 256 << 10;

/// Run an iterative GC walker test with a fixed stack, independent of `RUST_MIN_STACK`.
pub(super) fn on_iterative_gc_test_stack(name: &'static str, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(ITERATIVE_GC_TEST_STACK_BYTES)
        .spawn(f)
        .expect("spawning the iterative GC test thread should succeed")
        .join()
        .expect("iterative GC test thread should not panic");
}

fn compile_unnamed(source: &str) -> crate::Result<Bytecode> {
    compile(source, None)
}

fn force_gc(state: &mut State) -> crate::Result<u8> {
    state.gc_collect();
    Ok(0)
}

#[test]
fn auto_gc_marks_a_deep_lua_table_chain_iteratively() {
    on_iterative_gc_test_stack("auto-gc-deep-table-chain", || {
        let mut state = State::new();
        crate::Program::compile(
            "t = {}\nfor i = 1, 100000 do t = { t } end\ndone = t ~= nil",
            None,
        )
        .and_then(|program| state.load(&program))
        .expect("deep chain compiles");
        state
            .call(crate::instr::ArgCount::Fixed(0), RetCount::Fixed(0))
            .expect("deep chain completes without overflowing the native stack");
        state
            .get_global("done")
            .expect("the completed result is readable");
        assert!(state.to_boolean(-1), "the deep chain remains reachable");
        state.pop(1).expect("the completion result is popped");
    });
}

#[test]
fn consume_cost_saturates_large_host_charges() {
    for (cost, remaining) in [
        (i64::MAX as u64, 0),
        (i64::MAX as u64 + 1, -1),
        (u64::MAX, i64::MIN),
    ] {
        let mut state = State::new();
        state
            .set_cost_budget(i64::MAX)
            .expect("the State is metered");
        state
            .consume_cost(cost)
            .expect("first charge may cross the budget");
        assert_eq!(state.cost_remaining(), remaining);
        assert_eq!(state.cost_used(), cost);
    }

    let mut state = State::new();
    state.set_cost_budget(1).expect("the State is metered");
    state
        .consume_cost(u64::MAX)
        .expect("first charge may cross the budget");
    assert!(state.consume_cost(1).is_err());

    // Reach a near-saturated meter through the API. Count-only, so the
    // second charge cannot be blocked by an exhausted budget.
    let mut state = State::new();
    state
        .consume_cost(u64::MAX - 1)
        .expect("count-only charges are never blocked");
    state
        .consume_cost(2)
        .expect("saturating used-cost charge should succeed");
    assert_eq!(state.cost_used(), u64::MAX);
}

#[test]
fn compiled_assignment_stores_numeric_global() {
    let mut state = State::new();
    let input = compile_unnamed("a = 1").unwrap();
    state.eval_chunk(input, 0).unwrap();
    assert_eq!(
        Val::num(1.0),
        state.global_env.get(&state.heap, "a").unwrap()
    );
}

#[test]
fn nil_assignment_does_not_create_unknown_globals_including_builtins() {
    let mut state = State::raw();
    crate::Program::compile("never_set = nil; print = nil", None)
        .and_then(|program| state.load(&program))
        .unwrap();
    state
        .call(crate::instr::ArgCount::Fixed(0), RetCount::Fixed(0))
        .unwrap();
    assert!(state.global_env.is_empty(&state.heap));
    for name in ["never_set", "print"] {
        state.push_nil().unwrap();
        state.set_global(name).unwrap();
    }
    assert!(state.global_env.is_empty(&state.heap));
}

fn run_lua(state: &mut State, source: &str) {
    crate::Program::compile(source, None)
        .and_then(|program| state.load(&program))
        .unwrap();
    state
        .call(crate::instr::ArgCount::Fixed(0), RetCount::Fixed(0))
        .unwrap();
}

const COMPUTED_NAME_CHURN: &str = "
    for i = 1, 2000 do
        _G['k' .. i] = i
        _G['k' .. i] = nil
    end
    for i = 1, 2000 do
        local name = 'c' .. i
        c_cached = i
        c_cached = nil
        _G[name] = true
        _G[name] = nil
    end
";

#[test]
fn sealed_globals_compact_computed_name_churn() {
    let mut state = State::new();
    run_lua(&mut state, "setup_value = 1; setup_value = nil");
    state.seal_globals();
    let baseline = state.global_env.len(&state.heap);
    run_lua(&mut state, COMPUTED_NAME_CHURN);
    // The table stays within twice its live size, whatever the number of
    // names the script has used.
    assert!(state.global_env.len(&state.heap) <= 2 * baseline + 2);
    // A name written before sealing is pinned, so a load keeps it deleted
    // even once its tombstone has compacted away.
    #[cfg(feature = "snapshot")]
    {
        let pinned: Vec<&[u8]> = state
            .global_env
            .pins()
            .iter()
            .map(|pin| state.heap.get_string(*pin))
            .collect();
        assert!(pinned.contains(&&b"setup_value"[..]));
    }
}

#[test]
fn a_toggled_global_keeps_its_slot_in_every_phase() {
    // Clearing and setting one global must not grow the table: the global
    // takes its slot back, before sealing (when nothing compacts) and after.
    let mut state = State::new();
    for seal in [false, true] {
        if seal {
            state.seal_globals();
        }
        let before = state.global_env.len(&state.heap);
        run_lua(
            &mut state,
            "for i = 1, 1000 do target = i; target = nil end \
             for i = 1, 1000 do _G.other = i; _G.other = nil end \
             for i = 1, 1000 do rawset(_G, 'third', i); rawset(_G, 'third', nil) end",
        );
        assert!(state.global_env.len(&state.heap) <= before + 3);
    }
}

#[test]
fn unsealed_globals_keep_every_tombstone() {
    let mut state = State::new();
    let baseline = state.global_env.len(&state.heap);
    run_lua(&mut state, COMPUTED_NAME_CHURN);
    assert_eq!(state.global_env.len(&state.heap), baseline + 4001);
}

#[test]
fn compaction_keeps_live_order_and_cached_writes() {
    let _hits = super::caches::HitMode::required();
    let mut state = State::new();
    state.seal_globals();
    let baseline = state.global_env.len(&state.heap);
    // `bump` warms its GET_GLOBAL/SET_GLOBAL caches on `kept`, compaction then
    // moves `kept` down by the five `t` tombstones before it, and the second
    // call reuses the same instructions. The stale index stays in bounds and
    // now names `u5`, so only the version bump keeps the write off it.
    run_lua(
        &mut state,
        "
        function bump() kept = kept + 1 end
        for i = 1, 5 do _G['t' .. i] = i end
        kept = 0
        for i = 1, 10 do _G['u' .. i] = i end
        for i = 1, 200 do _G['v' .. i] = i end
        bump()
        for i = 1, 5 do _G['t' .. i] = nil end
        for i = 1, 200 do _G['v' .. i] = nil end
        last = 1
        bump()
        ",
    );
    let names: Vec<String> = state
        .global_env
        .names(&state.heap)
        .into_iter()
        .skip(baseline)
        .collect();
    let mut expected = vec!["bump".to_string(), "kept".to_string()];
    expected.extend((1..=10).map(|i| format!("u{i}")));
    expected.push("last".to_string());
    assert_eq!(names, expected);
    assert_eq!(
        state.global_env.get(&state.heap, "kept"),
        Some(Val::num(2.0))
    );
    assert_eq!(state.global_env.get(&state.heap, "u5"), Some(Val::num(5.0)));
}

#[test]
fn restricted_env_counts_a_repeated_whitelist_name_once() {
    let mut state = State::new();
    state.seal_globals();
    run_lua(&mut state, "x = 1; x = nil; y = 1");
    let outer_slots = state.global_env.len(&state.heap);
    state
        .with_restricted_env(&["y", "y"], |state| {
            assert_eq!(state.global_env.len(&state.heap), 1);
            // The suspended outer table still has x's tombstone. Collection
            // checks its count in debug builds.
            state.gc_collect();
            assert_eq!(state.global_env.len(&state.heap), 1);
        })
        .unwrap();
    assert_eq!(state.global_env.len(&state.heap), outer_slots);
}

#[test]
fn bytecode_concat_stores_joined_string() {
    let mut state = State::new();
    let input = Bytecode {
        code: vec![
            Instr::load_str(0, 1),
            Instr::load_str(1, 2),
            Instr::concat(0, 0, 2),
            Instr::set_global(0, 0, None),
            Instr::ret(0, RetCount::Fixed(0)),
        ],
        string_literals: vec!["key".into(), "a".into(), "b".into()],
        max_stack: 2,
        ..Bytecode::default()
    };
    state.eval_chunk(input, 0).unwrap();
    let val = state.global_env.get(&state.heap, "key").unwrap();
    assert_eq!(val.as_string(&state.heap), Some(&b"ab"[..]));
}

#[test]
fn bytecode_equality_stores_true_for_equal_numbers() {
    let mut state = State::new();
    let input = Bytecode {
        code: vec![
            Instr::load_num(0, 0),
            Instr::load_num(1, 0),
            Instr::compare(crate::instr::CompareOp::Eq, 0, 0, 1),
            Instr::set_global(0, 0, None),
            Instr::ret(0, RetCount::Fixed(0)),
        ],
        number_literals: vec![2.5],
        string_literals: vec!["a".into()],
        max_stack: 2,
        ..Bytecode::default()
    };
    state.eval_chunk(input, 0).unwrap();
    assert_eq!(
        Val::boolean(true),
        state.global_env.get(&state.heap, "a").unwrap()
    );
}

#[test]
fn bytecode_test_false_evaluates_boolean_rhs() {
    let mut state = State::new();
    let input = Bytecode {
        code: vec![
            // key = true and false
            Instr::load_bool(0, true),
            Instr::test_false(0, 1),
            Instr::load_bool(0, false),
            Instr::set_global(0, 0, None),
            Instr::ret(0, RetCount::Fixed(0)),
        ],
        string_literals: vec!["key".into()],
        max_stack: 1,
        ..Bytecode::default()
    };
    state.eval_chunk(input, 0).unwrap();
    assert_eq!(
        Val::boolean(false),
        state.global_env.get(&state.heap, "key").unwrap()
    );
}

#[test]
fn bytecode_test_false_continues_for_truthy_value() {
    let mut state = State::new();
    let code = vec![
        Instr::load_bool(0, true),
        Instr::test_false(0, 2),
        Instr::load_num(0, 0),
        Instr::set_global(0, 0, None),
        Instr::ret(0, RetCount::Fixed(0)),
    ];
    let chunk = Bytecode {
        code,
        number_literals: vec![5.0],
        string_literals: vec!["a".into()],
        max_stack: 1,
        ..Bytecode::default()
    };
    state.eval_chunk(chunk, 0).unwrap();
    assert_eq!(
        Val::num(5.0),
        state.global_env.get(&state.heap, "a").unwrap()
    );
}

#[test]
fn bytecode_less_than_branch_distinguishes_equal_and_ordered_numbers() {
    let mut state = State::new();
    let code = vec![
        Instr::load_num(0, 0),
        Instr::load_num(1, 1),
        Instr::branch_compare(crate::instr::CompareOp::Lt, 0, 1, 2),
        Instr::load_bool(0, true),
        Instr::set_global(0, 0, None),
        Instr::ret(0, RetCount::Fixed(0)),
    ];
    let chunk = Bytecode {
        code,
        number_literals: vec![2.0, 2.0],
        string_literals: vec!["a".into()],
        max_stack: 2,
        ..Bytecode::default()
    };
    state.eval_chunk(chunk.clone(), 0).unwrap();
    assert!(state.global_env.get(&state.heap, "a").is_none());

    let mut positive_control = chunk;
    positive_control.number_literals[1] = 3.0;
    state.eval_chunk(positive_control, 0).unwrap();
    assert_eq!(
        state.global_env.get(&state.heap, "a").unwrap(),
        Val::boolean(true)
    );
}

#[test]
fn bytecode_global_while_loop_reaches_limit() {
    let code = vec![
        // a = 0; while a < 10 do a = a + 1 end
        Instr::load_num(0, 2),
        Instr::set_global(0, 0, None),
        Instr::get_global(0, 0, None),
        Instr::load_num(1, 1),
        Instr::branch_compare(crate::instr::CompareOp::Lt, 0, 1, 4),
        Instr::get_global(0, 0, None),
        Instr::arith(ArithOp::Add, ArithOperands::RegConst, 0, 0, 0),
        Instr::set_global(0, 0, None),
        Instr::jump(-7),
        Instr::ret(0, RetCount::Fixed(0)),
    ];
    let chunk = Bytecode {
        code,
        number_literals: vec![1.0, 10.0, 0.0],
        string_literals: vec!["a".into()],
        max_stack: 2,
        ..Bytecode::default()
    };
    let mut state = State::new();
    state.eval_chunk(chunk, 0).unwrap();
    assert_eq!(
        Val::num(10.0),
        state.global_env.get(&state.heap, "a").unwrap()
    );
}

#[test]
fn bytecode_local_while_loop_reaches_limit() {
    // local a = 1
    // while a < 10 do
    //   a = a + 1
    // end
    // x = a
    let code = vec![
        Instr::load_num(0, 0),
        Instr::load_num(1, 1),
        Instr::branch_compare(crate::instr::CompareOp::Lt, 0, 1, 2),
        Instr::arith(ArithOp::Add, ArithOperands::RegConst, 0, 0, 2),
        Instr::jump(-4),
        Instr::set_global(0, 0, None),
        Instr::ret(0, RetCount::Fixed(0)),
    ];
    let chunk = Bytecode {
        code,
        number_literals: vec![1.0, 10.0, 1.0],
        string_literals: vec!["x".into()],
        num_locals: 1,
        max_stack: 2,
        ..Bytecode::default()
    };
    let mut state = State::new();
    state.eval_chunk(chunk, 0).unwrap();
    assert_eq!(
        Val::num(10.0),
        state.global_env.get(&state.heap, "x").unwrap()
    );
}

#[test]
fn bytecode_for_prep_skips_empty_positive_range() {
    let code = vec![
        // For loop control variables
        Instr::load_num(0, 0), // start = 6
        Instr::load_num(1, 1), // limit = 2
        Instr::load_num(2, 2), // step = 2
        // Start loop
        Instr::for_prep(0, 3),
        Instr::load_num(4, 0),
        Instr::set_global(4, 0, None), // a = 6
        // End loop
        Instr::for_loop(0, -3),
        Instr::ret(0, RetCount::Fixed(0)),
    ];
    let chunk = Bytecode {
        code,
        number_literals: vec![6.0, 2.0, 2.0],
        string_literals: vec!["a".into()],
        num_locals: 4,
        max_stack: 5,
        ..Bytecode::default()
    };
    let mut state = State::new();
    state.eval_chunk(chunk.clone(), 0).unwrap();
    assert!(state.global_env.get(&state.heap, "a").is_none());

    let mut positive_control = chunk;
    positive_control.number_literals[1] = 8.0;
    state.eval_chunk(positive_control, 0).unwrap();
    assert_eq!(
        state.global_env.get(&state.heap, "a").unwrap(),
        Val::num(6.0)
    );
}

#[test]
fn compiled_numeric_loop_accumulates_sum() {
    let text = "
        a = 0
        for i = 1, 3 do
            a = a + i
        end";
    let chunk = compile_unnamed(text).unwrap();
    let mut state = State::new();
    state.eval_chunk(chunk, 0).unwrap();
    let a = state
        .global_env
        .get(&state.heap, "a")
        .unwrap()
        .as_num()
        .unwrap();
    assert_eq!(a, 6.0);
}

#[test]
fn gc_host_controlled() {
    let mut state = State::new();

    // Check initial state
    let initial_objects = state.object_count();
    let initial_strings = state.string_count();
    assert_eq!(
        state.heap_size(),
        initial_objects.saturating_add(initial_strings),
        "heap size counts objects and interned strings"
    );

    // Disable auto-GC
    state.gc_disable_auto();
    assert_eq!(state.gc_threshold(), usize::MAX);

    // Create some tables - GC won't trigger automatically
    let code = compile_unnamed("t1 = {} t2 = {} t3 = {}").unwrap();
    state.eval_chunk(code, 0).unwrap();

    // Should have more objects now
    assert!(state.object_count() > initial_objects);

    // Manually trigger GC - tables are reachable so they survive. The first
    // collection frees the chunk's own closure, which `eval_chunk` places in
    // the call's function slot like any call and is garbage once it returns.
    state.gc_collect();
    let before_gc = state.object_count();
    state.gc_collect();
    assert_eq!(state.object_count(), before_gc); // All tables are reachable

    // Remove references and collect
    let code = compile_unnamed("t1 = nil t2 = nil t3 = nil").unwrap();
    state.eval_chunk(code, 0).unwrap();
    state.gc_collect();

    // Now the tables should be collected
    assert!(state.object_count() < before_gc);
}

#[test]
fn gc_collect_preserves_disabled_auto_gc() {
    let mut state = State::new();
    state.gc_disable_auto();

    let code = compile_unnamed("t1 = {} t2 = {} t3 = {}").unwrap();
    state.eval_chunk(code, 0).unwrap();

    // An explicit collection must not clobber the disabled-auto sentinel.
    state.gc_collect();
    assert_eq!(state.gc_threshold(), usize::MAX);
    assert!(!state.gc_should_run());

    // Resuming the automatic policy restores adaptive recomputation.
    state.gc_set_auto_threshold();
    state.gc_collect();
    assert_ne!(state.gc_threshold(), usize::MAX);
    assert!(state.gc_threshold() >= 20);
}

#[test]
fn gc_preserves_nested_suspended_environments() {
    let mut state = State::new();
    state.new_table().unwrap();
    state.set_global("original").unwrap();

    state
        .with_restricted_env(&[], |state| {
            state.new_table().unwrap();
            state.set_global("outer").unwrap();

            state
                .with_restricted_env(&[], |state| {
                    state.gc_collect();
                })
                .expect("state is not poisoned");

            let outer = state
                .global_env
                .get(&state.heap, "outer")
                .expect("outer restricted value must be restored");
            // Dereference through the heap. `as_object_ptr().is_some()` only
            // inspects the Val variant, so a swept generational pointer still
            // returns Some and the assertion could not fail.
            assert!(
                live_table(state, outer),
                "outer restricted value was collected"
            );
        })
        .expect("state is not poisoned");

    state.gc_collect();
    let original = state
        .global_env
        .get(&state.heap, "original")
        .expect("original value must be restored");
    assert!(
        live_table(&state, original),
        "original global was collected"
    );
    let math = state
        .global_env
        .read_builtin(&state.heap, crate::instr::Builtin::Math as u8);
    assert!(live_table(&state, math), "math library table was collected");
}

/// True only if `val` is a table that is still resolvable on the heap. Used by
/// the GC-root tests, where checking the `Val` variant alone would pass against
/// a dangling pointer.
fn set_global_fn(state: &mut State, name: &str, function: crate::RustFunc) {
    state.push_new_rust_fn(function).unwrap();
    state.set_global(name).unwrap();
}

fn live_table(state: &State, val: Val) -> bool {
    val.as_table_ptr()
        .map(|ptr| state.heap.table(ptr))
        .is_some()
}

#[test]
fn gc_preserves_frame_varargs() {
    let mut state = State::new();
    set_global_fn(&mut state, "force_gc", force_gc);
    let input = compile_unnamed(
        r#"
        local function f(...)
            force_gc()
            return ...
        end
        return f({ marker = 42 }).marker
        "#,
    )
    .expect("vararg script must parse");
    state
        .eval_chunk(input, 0)
        .expect("vararg object must survive GC");
    assert_eq!(state.to_number(-1).expect("return must be numeric"), 42.0);
}

#[test]
fn table_sort_array_survives_comparator_collection() {
    let mut state = State::new();
    set_global_fn(&mut state, "force_gc", force_gc);
    let input = compile_unnamed(
        r#"
        local t = {}
        for i = 1, 20 do t[i] = { v = 21 - i } end
        local collected = false
        table.sort(t, function(a, b)
            if not collected then
                collected = true
                for k in pairs(t) do t[k] = nil end
                force_gc()
            end
            return a.v < b.v
        end)
        return t[1].v, t[20].v
        "#,
    )
    .expect("sort script must parse");
    state
        .eval_chunk(input, 0)
        .expect("detached sort array must survive comparator GC");
    assert_eq!(
        state.to_number(-2).expect("first result must be numeric"),
        1.0
    );
    assert_eq!(
        state.to_number(-1).expect("last result must be numeric"),
        20.0
    );
}

#[test]
fn set_table_str_key_value_roots_heap_value() {
    let mut state = State::raw();
    state.gc_disable_auto();
    let child = state.alloc_table();
    state.new_table().unwrap();
    state.gc_set_threshold(state.heap_size());

    state
        .set_table_str_key_value(1, "child", child)
        .expect("setting rooted heap value must succeed");
    state.push_string("child").expect("short test string fits");
    state.get_table_raw(1).expect("child lookup must succeed");
    // Must dereference: if interning the key had collected the child, the
    // stale pointer would still satisfy an `as_object_ptr().is_some()` check.
    let stored = state.pop_val();
    assert!(
        live_table(&state, stored),
        "child was collected while interning the key"
    );
}

#[test]
fn gc_threshold_control() {
    let mut state = State::raw(); // Empty state, no stdlib tables

    // Set a custom threshold
    state.gc_set_threshold(100);
    assert_eq!(state.gc_threshold(), 100);

    // Should not need GC yet
    assert!(!state.gc_should_run());

    // Set very low threshold
    state.gc_set_threshold(1);

    // Trigger allocation while the manual threshold is active.
    let code = compile_unnamed("t = {}").unwrap();
    state.eval_chunk(code, 0).unwrap();

    // Allocation may collect, but a manual threshold remains fixed.
    assert_eq!(state.gc_threshold(), 1);
    assert!(state.gc_should_run());
}

#[test]
fn string_allocations_drive_automatic_gc_threshold() {
    const THRESHOLD: usize = 40;
    let mut state = State::raw();
    // An automatic policy, not a fixed host threshold, so collection adapts.
    state.gc_set_policy(THRESHOLD, THRESHOLD, 2);

    // Keep distinct strings rooted until the score reaches the threshold. The
    // check runs before each allocation, so the string that reaches it does
    // not collect. The State's global table, its backing and its interned
    // metamethod and builtin names count from construction on.
    let mut i = 0;
    while !state.gc_should_run() {
        state
            .push_string(&format!("live-{i}"))
            .expect("short test string fits");
        i += 1;
    }
    assert_eq!(state.gc_threshold(), THRESHOLD);
    let strings = state.string_count();
    let live_score = state.gc_score();

    // This allocation must collect first. Everything survives, so the
    // adaptive threshold must include it all and double.
    state
        .push_string("trigger")
        .expect("short test string fits");

    assert_eq!(state.string_count(), strings + 1);
    assert_eq!(state.gc_threshold(), 2 * live_score);
    assert!(!state.gc_should_run());

    // Drop every live string, then verify string-only churn is collected
    // automatically rather than growing without bound.
    state.set_top(0).unwrap();
    for i in 0..1_000 {
        state
            .push_string(&format!("temporary-{i}"))
            .expect("short test string fits");
        state.pop(1).unwrap();
    }

    assert_eq!(state.object_count(), 1);
    assert!(
        state.string_count() <= state.gc_threshold(),
        "temporary strings should have triggered automatic collection"
    );
}

/// Test the callback pattern used by fcomm2:
/// - Main chunk defines local functions and global callbacks that capture them
/// - Main chunk finishes (upvalues should be closed)
/// - Later, the global callback is called from Rust (simulating game tick)
#[test]
fn callback_pattern_local_upvalue() {
    use crate::{ArgCount, RetCount};

    let mut state = State::new();

    // Load and execute main chunk that defines a global callback
    // capturing a local function
    let code = r#"
        local function helper()
            return 42
        end

        function on_tick()
            return helper()
        end
    "#;

    crate::Program::compile(code, None)
        .and_then(|program| state.load(&program))
        .unwrap();
    state.call(ArgCount::Fixed(0), RetCount::Fixed(0)).unwrap();

    // Now the main chunk has finished. The upvalue for `helper` should be closed.
    // Call the global callback from "outside" (simulating fcomm2's callback pattern)
    state.get_global("on_tick").unwrap();
    assert_eq!(state.typ(-1), crate::LuaType::Function);

    state.call(ArgCount::Fixed(0), RetCount::Fixed(1)).unwrap();

    // Should get 42 back
    let result = state.to_number(-1).unwrap();
    assert_eq!(result, 42.0);
}

/// More complex callback pattern with mutable upvalue
#[test]
fn callback_pattern_mutable_upvalue() {
    use crate::{ArgCount, RetCount};

    let mut state = State::new();

    let code = r#"
        local counter = 0

        local function increment()
            counter = counter + 1
            return counter
        end

        function tick()
            return increment()
        end
    "#;

    crate::Program::compile(code, None)
        .and_then(|program| state.load(&program))
        .unwrap();
    state.call(ArgCount::Fixed(0), RetCount::Fixed(0)).unwrap();

    // Call tick multiple times
    for expected in 1..=5 {
        state.get_global("tick").unwrap();
        state.call(ArgCount::Fixed(0), RetCount::Fixed(1)).unwrap();
        let result = state.to_number(-1).unwrap();
        state.pop(1).unwrap();
        assert_eq!(result, expected as f64);
    }
}

/// Nested local functions with upvalues
#[test]
fn callback_pattern_nested_locals() {
    use crate::{ArgCount, RetCount};

    let mut state = State::new();

    let code = r#"
        local base = 100

        local function inner()
            return base
        end

        local function outer()
            return inner() + 10
        end

        function callback()
            return outer() + 1
        end
    "#;

    crate::Program::compile(code, None)
        .and_then(|program| state.load(&program))
        .unwrap();
    state.call(ArgCount::Fixed(0), RetCount::Fixed(0)).unwrap();

    state.get_global("callback").unwrap();
    state.call(ArgCount::Fixed(0), RetCount::Fixed(1)).unwrap();
    let result = state.to_number(-1).unwrap();
    assert_eq!(result, 111.0); // 100 + 10 + 1
}

/// Test that error line numbers are accurate
#[test]
fn error_line_numbers() {
    use crate::{ArgCount, RetCount};

    let mut state = State::new();

    // Error is on line 3 (t() call), not line 2 (t = {})
    let code = "-- comment\nlocal t = {}\nt()";

    crate::Program::compile(code, None)
        .and_then(|program| state.load(&program))
        .unwrap();
    let result = state.call(ArgCount::Fixed(0), RetCount::Fixed(0));

    assert!(result.is_err());
    let err = result.unwrap_err();
    // Check the stack trace points to line 3
    assert!(!err.stack_trace().is_empty());
    assert_eq!(err.stack_trace()[0].line, 3);
}

// --- MAX_STACK_SIZE is a real cap on the shared Lua/Rust value stack ---

use super::MAX_STACK_SIZE;

/// Fill the value stack to exactly one slot below the cap.
fn fill_to_one_below_cap(state: &mut State) {
    state
        .set_top((MAX_STACK_SIZE - 1) as isize)
        .expect("filling to one below the cap must be allowed");
    assert_eq!(state.get_top(), MAX_STACK_SIZE - 1);
}

#[test]
fn last_slot_below_the_cap_is_usable() {
    let mut state = State::raw();
    fill_to_one_below_cap(&mut state);

    // The cap is exclusive of nothing: the millionth value is still legal.
    state.push_nil().expect("the final slot must be usable");
    assert_eq!(state.get_top(), MAX_STACK_SIZE);
}

#[test]
fn every_push_type_is_rejected_at_the_cap() {
    let mut state = State::raw();
    fill_to_one_below_cap(&mut state);
    state.push_nil().expect("the final slot must be usable");

    let top = state.get_top();
    assert_eq!(top, MAX_STACK_SIZE);

    // Each public push must refuse, and must leave the stack untouched.
    assert!(state.push_nil().is_err());
    assert_eq!(state.get_top(), top);
    assert!(state.push_number(1.0).is_err());
    assert_eq!(state.get_top(), top);
    assert!(state.push_boolean(true).is_err());
    assert_eq!(state.get_top(), top);
    let force_gc_handle = state.add_rust_fn("force_gc", force_gc).unwrap();
    assert!(state.push_rust_fn(force_gc_handle).is_err());
    assert_eq!(state.get_top(), top);
    assert!(state.push_string("x").is_err());
    assert_eq!(state.get_top(), top);
    assert!(state.push_bytes(b"x").is_err());
    assert_eq!(state.get_top(), top);
    assert!(state.push_value(1).is_err());
    assert_eq!(state.get_top(), top);
    assert!(state.new_table().is_err());
    assert_eq!(state.get_top(), top);
}

#[test]
fn a_rejected_push_reports_stack_overflow() {
    let mut state = State::raw();
    fill_to_one_below_cap(&mut state);
    state.push_nil().expect("the final slot must be usable");

    // Host push cap checks reach `check_stack_slot(&self)`, which cannot access
    // CostState; the receiver is the guarantee that this path does not charge.
    let err = state.push_nil().expect_err("the cap must be enforced");
    assert!(
        matches!(err.kind(), crate::error::ErrorKind::StackOverflow { .. }),
        "expected StackOverflow, got {:?}",
        err.kind()
    );
}

#[test]
fn set_top_cannot_exceed_the_cap() {
    let mut state = State::raw();
    // The bulk path preflights, so it must refuse in one shot rather than
    // allocating most of the way and then failing.
    assert!(state.set_top((MAX_STACK_SIZE + 1) as isize).is_err());
    assert_eq!(state.get_top(), 0);
}

#[test]
fn table_next_preflights_its_net_growth_before_replacing_the_key() {
    // `next` replaces one key with two values, so it needs one free slot
    // measured against the entry stack, before the key is consumed.
    let mut state = State::raw();
    state.new_table().expect("room for the table");
    state.push_string("k").expect("room for the key");
    state.push_number(1.0).expect("room for the value");
    state.set_table_raw(1).expect("populating the table");

    // Top of stack is the traversal key that `table_next` consumes.
    state
        .set_top(MAX_STACK_SIZE as isize)
        .expect("filling to the cap");

    let err = state
        .table_next(1)
        .expect_err("popping one and pushing two must not fit at the cap");
    assert!(
        matches!(err.kind(), crate::error::ErrorKind::StackOverflow { .. }),
        "expected StackOverflow, got {:?}",
        err.kind()
    );
    assert_eq!(state.get_top(), MAX_STACK_SIZE);
    assert_eq!(state.typ(-1), crate::LuaType::Nil);

    state.pop(1).expect("shrinking frees the result slot");
    assert!(state.table_next(1).expect("one free slot is enough"));
    assert_eq!(state.get_top(), MAX_STACK_SIZE);
    assert_eq!(state.to_string(-2).unwrap(), "k");
    assert_eq!(state.to_number(-1).unwrap(), 1.0);
}

#[test]
fn lossy_utf8_forms_agree_on_text_and_expanded_length() {
    // The lossy length skips the valid prefix found by validation, so mixed
    // inputs must still count every replacement character.
    let cases: [&[u8]; 6] = [
        b"",
        b"plain",
        "caf\u{e9}".as_bytes(),
        b"ok\xffmid\xc3",
        b"\xe2\x82",
        b"\xff\xfe\xfdtail",
    ];
    for raw in cases {
        let expected = String::from_utf8_lossy(raw).into_owned();
        assert_eq!(State::lossy_utf8_len(raw), expected.len());
        assert_eq!(State::lossy_utf8_from_slice(raw).unwrap(), expected);
        assert_eq!(State::lossy_utf8_from_vec(raw.to_vec()).unwrap(), expected);
    }
}

#[test]
fn table_remove_at_does_not_mutate_when_the_result_has_nowhere_to_go() {
    // The removed value can only be returned by pushing it. If the push is
    // going to fail, the element must still be in the table afterwards.
    let mut state = State::raw();
    state.new_table().expect("room for the table");
    state.push_number(1.0).expect("room for the key");
    state.push_number(42.0).expect("room for the value");
    state.set_table_raw(1).expect("populating the array part");
    assert_eq!(state.table_len(1).expect("index 1 holds the table"), 1);

    state
        .set_top(MAX_STACK_SIZE as isize)
        .expect("filling to the cap");

    assert!(
        state.table_remove_at(1, 1).is_err(),
        "there is no slot for the removed value"
    );
    assert_eq!(
        state.table_len(1).expect("index 1 holds the table"),
        1,
        "the element must survive a rejected removal"
    );
}

#[test]
fn open_libs_is_all_or_nothing_against_the_cap() {
    // `State::open_libs` is public, so a host can call it on a full stack. It
    // must refuse up front rather than installing part of the standard library.
    let mut state = State::raw();
    assert!(
        state.global_env.is_empty(&state.heap),
        "empty() starts with no globals"
    );

    // One free slot fits _G but not its metatable.
    state.set_top((MAX_STACK_SIZE - 2) as isize).unwrap();
    state.push_boolean(true).unwrap();
    let err = state.open_libs().unwrap_err();
    assert!(matches!(
        err.kind(),
        crate::error::ErrorKind::StackOverflow { size, .. } if *size == MAX_STACK_SIZE + 1
    ));
    assert_eq!(state.get_top(), MAX_STACK_SIZE - 1);
    assert_eq!(state.stack.last(), Some(&Val::boolean(true)));
    assert!(
        state.global_env.is_empty(&state.heap),
        "a rejected open_libs must not install any globals"
    );
}

#[test]
fn open_libs_succeeds_with_exactly_two_slots_of_headroom() {
    let mut state = State::raw();
    state.set_top((MAX_STACK_SIZE - 3) as isize).unwrap();
    state.push_boolean(true).unwrap();
    state.open_libs().expect("two slots cover the full setup");
    assert_eq!(state.get_top(), MAX_STACK_SIZE - 2);
    assert_eq!(state.stack.last(), Some(&Val::boolean(true)));
    state.pop(1).unwrap(); // Make room for the lookup key too.
    state.get_global("_G").unwrap();
    state.get_metatable_of(-1).unwrap();
    state.push_string("__metatable").unwrap();
    state.get_table_raw(-2).unwrap();
    assert_eq!(state.stack.last(), Some(&Val::boolean(false)));
}

#[test]
fn open_libs_with_values_on_the_stack_targets_its_own_g_table() {
    // `_G` setup must address its table relative to the top, not absolute
    // index 1, or a host value already on the stack receives the metatable.
    let mut state = State::raw();
    state.new_table().expect("host table fits");
    state
        .open_libs()
        .expect("stdlib installs above a host value");
    assert_eq!(state.get_top(), 1, "open_libs leaves the host value alone");
    state.get_metatable_of(1).expect("index 1 is valid");
    assert_eq!(
        state.typ(-1),
        crate::LuaType::Nil,
        "the host table must not receive _G's metatable"
    );
    state.pop(1).expect("metatable slot");

    state.get_global("_G").expect("_G fits");
    state.get_metatable_of(-1).expect("_G is on the stack");
    assert_eq!(
        state.typ(-1),
        crate::LuaType::Table,
        "_G has its protected metatable"
    );
}

/// A rejected registration changes neither the function table nor the id
/// map: a second registration of an id is refused whatever function it
/// names, without comparing function pointers, and an over-long id is refused
/// before anything is appended.
#[cfg(feature = "snapshot")]
#[test]
fn a_rejected_registration_changes_nothing() {
    fn host_fn(_state: &mut State) -> crate::Result<u8> {
        Ok(0)
    }

    let mut state = State::new();
    let first = state
        .register_rust_fn("host.fn", "host_fn", host_fn)
        .unwrap();
    let entries = state.rust_fns.next_entry_for_test();
    let error = state
        .register_rust_fn("host.fn", "host_fn", host_fn)
        .expect_err("duplicate id is refused");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::DuplicateFunctionRegistration { id } if id == "host.fn"
    ));
    let long_id = "x".repeat(crate::limits::MAX_SAVE_IDENTIFIER_BYTES + 1);
    let error = state
        .register_rust_fn(&long_id, "host_fn", host_fn)
        .expect_err("over-long id is refused");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::FunctionIdSizeExceeded { size, limit }
            if *size == crate::limits::MAX_SAVE_IDENTIFIER_BYTES + 1
                && *limit == crate::limits::MAX_SAVE_IDENTIFIER_BYTES
    ));
    let long_name = "n".repeat(crate::limits::MAX_STRING_BYTES + 1);
    let error = state
        .register_rust_fn("host.other", &long_name, host_fn)
        .expect_err("over-long name is refused");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::StringSizeExceeded { .. }
    ));
    let error = state
        .add_rust_fn(&long_name, host_fn)
        .expect_err("over-long name is refused");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::StringSizeExceeded { .. }
    ));
    assert_eq!(state.rust_fns.next_entry_for_test(), entries);
    assert_eq!(state.registered_rust_fn("host.fn"), Some(first));
    assert_eq!(state.registered_rust_fn(&long_id), None);
    assert_eq!(state.registered_rust_fn("host.other"), None);
}

/// A handle from another State is refused before the stack changes, even
/// when that State's table has an entry at the same index.
#[test]
fn a_wrong_state_rust_fn_handle_is_refused() {
    fn host_fn(_state: &mut State) -> crate::Result<u8> {
        Ok(0)
    }

    let mut issuer = State::raw();
    let mut other = State::raw();
    let handle = issuer.add_rust_fn("host_fn", host_fn).unwrap();
    other.add_rust_fn("host_fn", host_fn).unwrap();
    let error = other.push_rust_fn(handle).unwrap_err();
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::InvalidRustFnHandle
    ));
    assert_eq!(other.get_top(), 0);
    issuer.push_rust_fn(handle).unwrap();
    assert_eq!(issuer.get_top(), 1);
}

#[test]
fn a_state_stays_usable_after_a_rejected_push() {
    let mut state = State::raw();
    fill_to_one_below_cap(&mut state);
    state.push_nil().expect("the final slot must be usable");
    assert!(state.push_nil().is_err());

    // Drop back well below the cap; the State must behave normally afterwards.
    state.set_top(2).expect("shrinking is always allowed");
    assert_eq!(state.get_top(), 2);
    state.push_number(7.0).expect("room again below the cap");
    assert_eq!(state.to_number(-1).unwrap(), 7.0);
}

#[test]
fn gc_sweeps_dead_upvalue_pool_slots_and_reuses_them() {
    let mut state = State::new();
    let make_counters = r#"
        counters = {}
        for i = 1, 100 do
            local n = i
            counters[i] = function() n = n + 1 return n end
        end
    "#;
    state
        .eval_chunk(compile_unnamed(make_counters).unwrap(), 0)
        .expect("closure factory runs");
    state.gc_collect();
    let occupied_live = state.upvalue_pool.occupied_count();
    assert!(occupied_live >= 100, "each counter holds one captured slot");

    state
        .eval_chunk(compile_unnamed("counters = nil").unwrap(), 0)
        .expect("release runs");
    state.gc_collect();
    assert!(
        state.upvalue_pool.occupied_count() < occupied_live - 90,
        "dead capture slots must be swept onto the free list"
    );

    // A second wave must reuse freed slots instead of growing the pool.
    let total_before = state.upvalue_pool.total_slots();
    state
        .eval_chunk(compile_unnamed(make_counters).unwrap(), 0)
        .expect("second closure factory runs");
    assert_eq!(
        state.upvalue_pool.total_slots(),
        total_before,
        "the second wave should be served from the free list"
    );
}

#[test]
fn live_upvalues_survive_the_pool_sweep_and_keep_working() {
    let mut state = State::new();
    set_global_fn(&mut state, "force_gc", force_gc);
    let input = compile_unnamed(
        r#"
        local n = 10
        local function bump() n = n + 1 return n end
        bump()
        force_gc()
        return bump()
        "#,
    )
    .expect("upvalue script parses");
    state
        .eval_chunk(input, 0)
        .expect("live upvalue must survive the pool sweep");
    assert_eq!(state.to_number(-1).expect("numeric return"), 12.0);
}

#[test]
fn length_metamethod_preflights_three_slots_at_the_stack_cap() {
    fn len_handler(state: &mut State) -> crate::Result<u8> {
        assert_eq!(state.get_top(), 2);
        assert!(state.raw_equal(1, 2));
        *state
            .user_data_mut::<usize>()
            .expect("call counter is installed") += 1;
        state.push_number(7.0)?;
        Ok(1)
    }

    let mut state = State::new();
    state.set_user_data(0usize);
    set_global_fn(&mut state, "len_handler", len_handler);
    crate::Program::compile("t = setmetatable({}, { __len = len_handler })", None)
        .and_then(|program| state.load(&program))
        .unwrap();
    state
        .call(crate::ArgCount::Fixed(0), RetCount::Fixed(0))
        .unwrap();
    state.get_global("t").unwrap();
    let table = state.stack[0];
    for entry_size in [MAX_STACK_SIZE - 2, MAX_STACK_SIZE] {
        state.set_top(entry_size as isize).unwrap();
        let error = state
            .resolve_length(table)
            .expect_err("three slots do not fit");
        assert!(matches!(
            error.kind(),
            crate::error::ErrorKind::StackOverflow { size, limit }
                if *size == entry_size + 3 && *limit == MAX_STACK_SIZE
        ));
        assert_eq!(state.get_top(), entry_size);
        assert_eq!(*state.user_data::<usize>().unwrap(), 0);
    }

    state.set_top((MAX_STACK_SIZE - 3) as isize).unwrap();
    let pending = state.resolve_length(table).expect("three free slots");
    assert!(pending.is_none(), "the handler's window is pushed");
    assert_eq!(state.get_top(), MAX_STACK_SIZE);
    state
        .call(crate::ArgCount::Fixed(2), RetCount::Fixed(1))
        .unwrap();
    assert_eq!(state.get_top(), MAX_STACK_SIZE - 2);
    assert_eq!(state.to_number(-1).unwrap(), 7.0);
    assert_eq!(*state.user_data::<usize>().unwrap(), 1);
}

/// The library's length lookup takes no stack room: with the stack full, a
/// table without a metatable or without `__len` answers with its border, and
/// the sequence-metamethod probe answers too. Only a handler call needs room,
/// and its window is preflighted whole, as the VM's `#` does: refused with
/// one or two free slots (stack unchanged, handler not called), pushed and
/// callable with three. A non-nil, non-function `__len` still counts as a
/// handler; call resolution judges it.
#[test]
fn library_length_lookup_needs_no_stack_room_and_preflights_the_window() {
    fn len_handler(state: &mut State) -> crate::Result<u8> {
        *state
            .user_data_mut::<usize>()
            .expect("call counter is installed") += 1;
        state.push_number(7.0)?;
        Ok(1)
    }

    let mut state = State::new();
    state.set_user_data(0usize);
    set_global_fn(&mut state, "len_handler", len_handler);
    crate::Program::compile(
        "plain = {1, 2, 3} \
         indexed = setmetatable({1, 2}, { __index = {} }) \
         unrelated = setmetatable({1}, { __call = len_handler }) \
         measured = setmetatable({}, { __len = len_handler }) \
         odd = setmetatable({}, { __len = false })",
        None,
    )
    .and_then(|program| state.load(&program))
    .unwrap();
    state
        .call(crate::ArgCount::Fixed(0), RetCount::Fixed(0))
        .unwrap();
    for name in ["plain", "indexed", "unrelated", "measured", "odd"] {
        state.get_global(name).unwrap();
    }

    state.set_top(MAX_STACK_SIZE as isize).unwrap();
    assert_eq!(state.length_or_push_len_call(1).unwrap(), Some(3));
    assert_eq!(state.length_or_push_len_call(2).unwrap(), Some(2));
    assert_eq!(state.length_or_push_len_call(3).unwrap(), Some(1));
    assert!(!state.has_sequence_metamethods(1).unwrap());
    assert!(state.has_sequence_metamethods(2).unwrap());
    assert!(!state.has_sequence_metamethods(3).unwrap());
    assert!(state.has_sequence_metamethods(4).unwrap());
    assert!(state.has_sequence_metamethods(5).unwrap());
    assert_eq!(state.get_top(), MAX_STACK_SIZE);

    for entry_size in [MAX_STACK_SIZE - 2, MAX_STACK_SIZE - 1, MAX_STACK_SIZE] {
        state.set_top(entry_size as isize).unwrap();
        let error = state
            .length_or_push_len_call(4)
            .expect_err("three slots do not fit");
        assert!(matches!(
            error.kind(),
            crate::error::ErrorKind::StackOverflow { size, limit }
                if *size == entry_size + 3 && *limit == MAX_STACK_SIZE
        ));
        assert_eq!(state.get_top(), entry_size);
        assert_eq!(*state.user_data::<usize>().unwrap(), 0);
    }

    state.set_top((MAX_STACK_SIZE - 3) as isize).unwrap();
    assert_eq!(state.length_or_push_len_call(4).unwrap(), None);
    assert_eq!(state.get_top(), MAX_STACK_SIZE);
    state
        .call(crate::ArgCount::Fixed(2), RetCount::Fixed(1))
        .unwrap();
    assert_eq!(state.to_number(-1).unwrap(), 7.0);
    assert_eq!(*state.user_data::<usize>().unwrap(), 1);

    state.set_top(5).unwrap();
    assert_eq!(state.length_or_push_len_call(5).unwrap(), None);
    assert_eq!(state.get_top(), 8);
    assert_eq!(state.at_index(6).unwrap(), Val::boolean(false));
}

/// Default rendering that runs out of pointer identities is an execution
/// failure of `tostring_bytes`, so it notifies like a failed `__tostring`.
#[test]
fn exhausted_format_pointer_rendering_notifies_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Count(Arc<AtomicUsize>);
    impl crate::HostCallbacks for Count {
        fn on_print(&mut self, _: Option<&[u8]>, _: u32, _: &[u8]) {}
        fn on_error(&mut self, _: &crate::error::Error) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let count = Arc::new(AtomicUsize::new(0));
    let mut state = State::builder()
        .callbacks(Box::new(Count(Arc::clone(&count))))
        .build();
    state.new_table().unwrap();
    state.next_format_pointer_id = u64::MAX;
    let error = state
        .tostring_bytes(1)
        .expect_err("no identity is left for the table");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::LibraryError(
            crate::error::LibraryError::FormatPointerIdentitySpaceExhausted
        )
    ));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn exhausted_format_pointer_counter_does_not_wrap_or_mutate() {
    let mut state = State::raw();
    state.new_table().unwrap();
    state.new_table().unwrap();
    state.next_format_pointer_id = u64::MAX - 1;
    assert_eq!(state.format_pointer_id(1).unwrap(), Some(u64::MAX - 1));
    assert_eq!(state.next_format_pointer_id, u64::MAX);

    let error = state
        .format_pointer_id(2)
        .expect_err("counter must not wrap");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::LibraryError(
            crate::error::LibraryError::FormatPointerIdentitySpaceExhausted
        )
    ));
    assert_eq!(
        error.kind().to_string(),
        "format pointer identity space exhausted"
    );
    assert_eq!(state.next_format_pointer_id, u64::MAX);
    assert_eq!(state.format_pointer_ids.len(), 1);
    assert_eq!(state.format_pointer_id(1).unwrap(), Some(u64::MAX - 1));
    state.push_number(f64::NAN).unwrap();
    assert_eq!(
        state.format_pointer_id(-1).unwrap(),
        None,
        "values without pointer identity never enter the id map"
    );
    assert_eq!(state.format_pointer_ids.len(), 1);
    state.pop_val();
    assert_eq!(state.get_top(), 2);
}

#[test]
fn gc_drops_format_pointer_ids_for_dead_values() {
    let mut state = State::new();
    // Auto-GC would sweep dead entries mid-loop; disable it so the assertion
    // below observes the accumulation and one explicit collect does the sweep.
    state.gc_disable_auto();
    let input = compile_unnamed(
        r#"
        keep = {}
        local ids = string.format("%p", keep)
        for i = 1, 50 do
            ids = string.format("%p", { i })
        end
        "#,
    )
    .expect("%p script parses");
    state.eval_chunk(input, 0).expect("%p script runs");
    assert!(state.format_pointer_ids.len() >= 50);
    let next_id = state.next_format_pointer_id;
    state.gc_collect();
    assert!(
        state.format_pointer_ids.len() <= 2,
        "entries for collected values must be swept, got {}",
        state.format_pointer_ids.len()
    );
    // The id counter never rewinds: a swept identity is never reissued.
    assert_eq!(state.next_format_pointer_id, next_id);
    // The surviving global keeps its entry.
    assert!(
        state
            .format_pointer_ids
            .iter()
            .any(|(key, _)| live_table(&state, key.as_val())),
        "the reachable value's identity entry must survive"
    );
}

/// A dead closure peak gives its slots back at a collection; the survivor
/// keeps its identity and a closure reusing a dropped slot gets a fresh one.
#[test]
fn closure_peak_storage_is_trimmed_and_identities_hold() {
    let mut state = State::new();
    state.gc_disable_auto();
    let input = compile_unnamed(
        r#"
        keep = function() return 1 end
        keep_id = string.format("%p", keep)
        local batch = {}
        for i = 1, 20000 do
            batch[i] = function() return i end
        end
        dead_id = string.format("%p", batch[20000])
        "#,
    )
    .expect("peak script parses");
    state.eval_chunk(input, 0).expect("peak script runs");
    let peak = state.heap.closure_slot_count();
    assert!(peak > 20_000);
    state.gc_collect();
    let trimmed = state.heap.closure_slot_count();
    assert!(
        trimmed < 64,
        "the dead peak's slots are given back, {trimmed} held"
    );
    let input = compile_unnamed(
        r#"
        local fresh = {}
        for i = 1, 200 do
            fresh[i] = function() return i end
            if string.format("%p", fresh[i]) == dead_id then
                error("a reused slot repeated a dead identity")
            end
        end
        if string.format("%p", keep) ~= keep_id then
            error("the survivor changed identity")
        end
        "#,
    )
    .expect("reuse script parses");
    state
        .eval_chunk(input, 0)
        .expect("identities hold after the trim");
}

fn internal_failure(_state: &mut State) -> crate::Result<u8> {
    Err(crate::error::Error::internal_fault(
        crate::error::InternalFault::Test,
    ))
}

/// Only dellingr constructs internal errors, so the instruction context they
/// pick up while escaping dispatch is tested here rather than from a host.
#[test]
fn internal_fault_keeps_innermost_instruction() {
    let mut state = State::new();
    state.push_new_rust_fn(internal_failure).unwrap();
    state.set_global("fail_internal").unwrap();
    let program = crate::Program::compile(
        "local function inner() return fail_internal() end\n\
         local function outer() return inner() end\n\
         return outer()",
        None,
    )
    .unwrap();
    state.load(&program).unwrap();
    let error = state
        .call(crate::instr::ArgCount::Fixed(0), RetCount::Fixed(0))
        .expect_err("callback fails through nested Lua frames");
    let fault = error.vm_fault().expect("Lua dispatch supplies context");
    // The trace also starts at inner; preserving this instruction prevents
    // outer frame unwinding from overwriting it with its own call site.
    assert_eq!(fault.function_name, error.stack_trace()[0].function_name);
    assert_eq!(error.stack_trace()[0].line, 1);
    assert_eq!(error.kind().to_string(), "internal error: test fault");
    assert!(matches!(
        error.kind(),
        crate::error::ErrorKind::InternalError(_)
    ));
}

// The compiled-pattern cache's compilation counter is test-only
// instrumentation, so these cache-sharing checks live beside the State.

#[test]
fn gmatch_full_scan_compiles_its_pattern_once() {
    for words in [128, 256] {
        let mut state = State::new();
        let subject = "a ".repeat(words);
        run_lua(
            &mut state,
            &format!("for _ in string.gmatch('{subject}', '%a+') do end"),
        );
        assert_eq!(state.pattern_compilations(), 1, "{words} words");
    }
}

#[test]
fn malformed_gmatch_iterator_compiles_once() {
    let mut state = State::new();
    run_lua(&mut state, "iter = string.gmatch('abc', '%')");
    for _ in 0..2 {
        crate::Program::compile("return iter()", None)
            .and_then(|program| state.load(&program))
            .unwrap();
        let error = state
            .call(crate::instr::ArgCount::Fixed(0), RetCount::Fixed(1))
            .expect_err("malformed iterator reports its deferred error");
        assert!(matches!(
            error.kind(),
            crate::error::ErrorKind::PatternError(_)
        ));
    }
    assert_eq!(state.pattern_compilations(), 1);
}

#[test]
fn find_match_gsub_and_gmatch_share_one_compiled_pattern() {
    let mut state = State::new();
    run_lua(
        &mut state,
        "local s = 'alpha beta gamma'
         for _ = 1, 50 do
             string.find(s, '%a+')
             string.match(s, '%a+')
             string.gsub(s, '%a+', 'x')
         end
         for _ in string.gmatch(s, '%a+') do end",
    );
    assert_eq!(state.pattern_compilations(), 1);
}

#[test]
fn a_held_gmatch_program_is_shared_across_eviction() {
    // An iterator holds its program, so evicting the cache entry neither
    // recompiles its steps nor makes a later acquisition of the same pattern
    // (another iterator, a find) compile a second copy.
    let mut state = State::new();
    // No collection may prune the cache instead of the FIFO evicting it.
    state.gc_disable_auto();
    let fill = crate::limits::PATTERN_CACHE_ENTRIES + 1;
    run_lua(
        &mut state,
        &format!(
            "iter = string.gmatch('a b c', '%a')
             iter()
             for i = 1, {fill} do string.find('x', '[x]' .. i) end
             again = string.gmatch('a b c', '%a')
             string.find('a', '%a')
             iter() again()"
        ),
    );
    assert_eq!(
        state.pattern_compilations(),
        1 + u64::try_from(fill).unwrap()
    );
}

fn assert_argument(error: &crate::error::Error, number: isize) {
    match error.kind() {
        crate::error::ErrorKind::ArgError(arg) => assert_eq!(arg.arg_number(), number),
        kind => panic!("expected an argument error, got {kind:?}"),
    }
}

#[test]
fn gmatch_string_checks_preserve_relative_indexes_in_nested_frames() {
    use crate::instr::{ArgCount, RetCount};

    let mut state = crate::vm::State::new();
    state.push_nil().unwrap();
    state.push_nil().unwrap();
    state
        .push_new_rust_fn(|state| {
            state.push_new_rust_fn(|state| {
                // The pattern is validated before the other arguments: slot
                // 2 is no string either, and slot 1's error wins.
                state.push_nil()?;
                assert_argument(
                    &state
                        .with_lent_pattern(
                            &crate::vm::StringArg::Slot(1),
                            [&crate::vm::StringArg::Slot(2)],
                            crate::cost_model::Charge::MatchStep,
                            |_, _, _, _, _| (),
                        )
                        .expect_err("non-string pattern fails"),
                    1,
                );
                state.pop(1)?;
                assert_argument(&state.to_bytes(1).unwrap_err(), 1);
                assert_argument(&state.to_bytes(-1).unwrap_err(), -1);
                assert_argument(&state.push_bytes_from_stack_range(1, 0..0).unwrap_err(), 1);
                state.push_string("subject")?;
                Ok(0)
            })?;
            state.push_nil()?;
            state.call(ArgCount::Fixed(1), RetCount::Fixed(0))?;
            Ok(0)
        })
        .unwrap();
    state.call(ArgCount::Fixed(0), RetCount::Fixed(0)).unwrap();
    assert_eq!(state.get_top(), 2, "nested calls preserve host operands");
}

fn run_object_identity_script(state: &mut State, source: &str) {
    let program = crate::Program::compile(source, None).expect("identity script compiles");
    state.load(&program).expect("identity script loads");
    state
        .call(crate::ArgCount::Fixed(0), RetCount::Fixed(0))
        .expect("object identities agree");
}

fn state_with_equal_object_payloads() -> Box<State> {
    let mut state = State::new();
    let program = crate::Program::compile("return 42", None).expect("test closure compiles");
    let runtime = state
        .resolve_bytecode_runtime(&program.bytecode)
        .expect("test closure runtime");
    let table = state.heap.no_gc_allocator().alloc_table();
    let payload = table.payload();

    // Match the table's slot and generation in each of the other arenas.
    // The standard library uses tables but leaves these two arenas empty.
    let closure = loop {
        let ptr = state.heap.no_gc_allocator().alloc_lua_fn(
            std::sync::Arc::clone(&runtime),
            super::object::Captures::EMPTY,
        );
        if ptr.payload() == payload {
            break ptr;
        }
        assert!(ptr.payload() < payload);
    };
    let iter = loop {
        let ptr = state
            .heap
            .no_gc_allocator()
            .alloc_gmatch(super::GmatchIter::Empty { pos: 0, len: 2 }, None);
        if ptr.payload() == payload {
            break ptr;
        }
        assert!(ptr.payload() < payload);
    };
    for (name, value) in [
        ("identity_table", Val::table(table)),
        ("identity_closure", Val::lua_fn(closure)),
        ("identity_iter", Val::gmatch(iter)),
    ] {
        state
            .set_global_value(name, value)
            .expect("identity value fits in globals");
    }
    run_object_identity_script(
        &mut state,
        r#"
        local t, f, g = identity_table, identity_closure, identity_iter
        identity_keys = {[t] = "table", [f] = "closure", [g] = "iterator"}
        identity_strings = {tostring(t), tostring(f), tostring(g)}
        identity_pointers = {
            string.format("%p", t), string.format("%p", f), string.format("%p", g)
        }
        "#,
    );
    state
}

fn check_equal_payload_object_identities(state: &mut State) {
    run_object_identity_script(
        state,
        r#"
        local t, f, g = identity_table, identity_closure, identity_iter
        if rawequal(t, f) or rawequal(t, g) or rawequal(f, g) then
            error("different object kinds compare equal")
        end
        if identity_keys[t] ~= "table" or identity_keys[f] ~= "closure"
            or identity_keys[g] ~= "iterator" then
            error("object keys collide")
        end
        local keys = {t, f, g}
        local count = 0
        for k in pairs(identity_keys) do
            count = count + 1
            if not rawequal(k, keys[count]) then error("key order changed") end
        end
        if count ~= 3 then error("key count changed") end
        local ts, ps = identity_strings, identity_pointers
        if ts[1] == ts[2] or ts[1] == ts[3] or ts[2] == ts[3]
            or ps[1] == ps[2] or ps[1] == ps[3] or ps[2] == ps[3] then
            error("rendered identities collide")
        end
        for i, key in ipairs(keys) do
            if tostring(key) ~= ts[i] or string.format("%p", key) ~= ps[i] then
                error("rendered identity changed")
            end
        end
        if f() ~= 42 or g() ~= "" then error("function kind changed") end
        "#,
    );
}

#[test]
fn equal_object_payloads_keep_distinct_identities_after_gc() {
    let mut state = state_with_equal_object_payloads();
    check_equal_payload_object_identities(&mut state);
    state.gc_collect();
    check_equal_payload_object_identities(&mut state);
}

#[cfg(feature = "snapshot")]
#[test]
fn equal_object_payloads_keep_distinct_identities_after_snapshot_load() {
    let mut state = state_with_equal_object_payloads();
    state.gc_collect();
    let saved = state.save_state().expect("identity graph saves");
    let mut loaded = State::load_state(&saved.bytes, Box::new(crate::DefaultCallbacks), |_| {
        Ok::<(), std::convert::Infallible>(())
    })
    .expect("identity graph loads");
    check_equal_payload_object_identities(&mut loaded);
}
