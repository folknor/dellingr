//! Compare normal execution against forced cache misses (including the
//! builtin mirror), library callbacks instead of leaves, and scalar dispatch
//! instead of numeric regions and leaves. Fills still happen in both arms.
//! A difference can come from any of these paths.
//!
//! Both fresh States run one compiled [`Program`]. Compare ordered host
//! events, errors, accepted opcode charge sites, total cost and returns,
//! then save with an empty stack after each call. A global `_bench` starts a
//! new invocation on the warm State, even after a failed chunk. It receives
//! any returned tables and functions in order, kept alive across the save
//! by host anchors. The corpus returns none. Fixtures use these arguments
//! to probe contents and behavior beyond the alias comparison.
//!
//! The `inline-cache-differential` shape enables `snapshot` for the save
//! floors. Warm versus restored execution is covered separately by
//! `tests/integration/snapshot/corpus_roundtrip.rs`.

use std::sync::{Arc, Mutex};

use super::caches::HitMode;
use super::{IndexMap, PointerIdKey};
use crate::error::{Error, VmFault};
use crate::example_list::EXAMPLES;
use crate::{ArgCount, HostCallbacks, LuaType, Program, RetCount, State};

#[derive(Debug, PartialEq)]
struct Failure {
    display: String,
    fault: Option<VmFault>,
}

impl From<&Error> for Failure {
    fn from(error: &Error) -> Self {
        Self {
            display: error.to_string(),
            fault: error.vm_fault().cloned(),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Event {
    Print(Option<Vec<u8>>, u32, Vec<u8>),
    Error(Failure),
}

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<Event>>>);

impl Output {
    fn events(&self) -> std::sync::MutexGuard<'_, Vec<Event>> {
        self.0.lock().expect("output lock is not poisoned")
    }
}

impl HostCallbacks for Output {
    fn on_print(&mut self, source: Option<&[u8]>, line: u32, message: &[u8]) {
        self.events().push(Event::Print(
            source.map(<[u8]>::to_vec),
            line,
            message.to_vec(),
        ));
    }

    fn on_error(&mut self, error: &Error) {
        self.events().push(Event::Error(error.into()));
    }
}

// A larger per-example ceiling gives ordinary programs room to reach repeated
// calls and cache hits, while keeping stress workloads and long debug kernels
// bounded under the differential check's time cap. Each phase gets it afresh.
const COST_BUDGET: i64 = 100_000;
// Floors over the corpus alone (the inline fixtures do not count), so a
// budget or corpus change cannot silently shrink the comparison back to
// prefixes, refusals or skipped continuations. They were set below the counts
// measured when they were introduced; revisit them with the budget when either
// moves.
const MIN_COMPLETED_EXAMPLES: usize = 40;
const MIN_CONTINUATIONS: usize = 35;
const MIN_COMPLETED_CONTINUATIONS: usize = 35;
const MIN_SAVED_EXAMPLES: usize = 80;

/// A returned value, observed without pointer identities.
#[derive(Debug, PartialEq)]
enum Returned {
    Nil,
    Boolean(bool),
    /// Bits of the public number read, so NaN is canonical and the sign of
    /// zero stays visible.
    Number(u64),
    String(Vec<u8>),
    /// First stack position with this identity, local to this result list.
    Object(LuaType, isize),
}

#[derive(Debug, PartialEq)]
struct Phase {
    events: Vec<Event>,
    charges: Vec<(usize, u64)>,
    cost: u64,
    error: Option<Failure>,
    returns: Vec<Returned>,
}

#[derive(Debug, PartialEq)]
struct Run {
    first: Phase,
    first_save: Result<Vec<u8>, String>,
    continuation: Option<Phase>,
    final_save: Result<Vec<u8>, String>,
}

/// Leave results available for the host to anchor before clearing the stack.
fn phase(state: &mut State, output: &Output, pending: crate::Result<()>, args: u8) -> Phase {
    // Observe accepted opcode charges without limiting sequence admission.
    let (result, charges) = crate::with_cost_fold_cap(u64::MAX, || {
        pending.and_then(|()| state.call(ArgCount::Fixed(args), RetCount::All))
    });
    let error = result.as_ref().err().map(Failure::from);
    let top = state.get_top();
    if error.is_some() {
        // Cleanup would hide partial results a failed call leaked.
        assert_eq!(top, 0, "a failed call left values on the stack");
    }
    let mut identities = IndexMap::default();
    let returns = (1..=top)
        .map(|index| {
            let index = isize::try_from(index).expect("a stack index fits isize");
            match state.typ(index) {
                LuaType::Nil => Returned::Nil,
                LuaType::Boolean => Returned::Boolean(state.to_boolean(index)),
                LuaType::Number => Returned::Number(
                    state
                        .to_number(index)
                        .expect("a number reads as a number")
                        .to_bits(),
                ),
                LuaType::String => Returned::String(
                    state
                        .to_bytes(index)
                        .expect("a string reads as bytes")
                        .to_vec(),
                ),
                other => {
                    let value = state.at_index(index).expect("result is on the stack");
                    let key = PointerIdKey::from_val(value).expect("objects have identity");
                    Returned::Object(other, *identities.entry(key).or_insert(index))
                }
            }
        })
        .collect();
    Phase {
        events: std::mem::take(&mut *output.events()),
        charges,
        cost: state.cost_used(),
        error,
        returns,
    }
}

#[cfg(feature = "snapshot")]
fn save(state: &State) -> Result<Vec<u8>, String> {
    state
        .save_state()
        .map(|save| save.bytes)
        .map_err(|error| error.to_string())
}

#[cfg(not(feature = "snapshot"))]
fn save(_state: &State) -> Result<Vec<u8>, String> {
    Err("built without the snapshot feature".to_owned())
}

fn execute(program: &Program, enabled: bool, setup: fn(&mut State)) -> Run {
    let _mode = HitMode::new(enabled);
    let output = Output::default();
    let mut state = State::builder().callbacks(Box::new(output.clone())).build();
    state
        .set_cost_budget(COST_BUDGET)
        .expect("the State is metered");
    setup(&mut state);
    let loaded = state.load(program);
    let first = phase(&mut state, &output, loaded, 0);
    let mut objects = Vec::new();
    for (offset, value) in first.returns.iter().enumerate() {
        if matches!(value, Returned::Object(..)) {
            let index = isize::try_from(offset + 1).expect("stack positions fit isize");
            objects.push(state.anchor_at(index).expect("objects are non-nil"));
        }
    }
    state.set_top(0).expect("emptying the stack succeeds");
    let first_save = save(&state);
    state
        .set_cost_budget(COST_BUDGET)
        .expect("the State is metered");
    state
        .get_global("_bench")
        .expect("global lookup fits the empty stack");
    let continuation = if state.typ(-1) == LuaType::Function {
        for object in &objects {
            state
                .push_anchor(object)
                .expect("the State owns the anchor");
        }
        let args = u8::try_from(objects.len()).expect("fixture arguments fit one call");
        let observed = phase(&mut state, &output, Ok(()), args);
        state.set_top(0).expect("emptying the stack succeeds");
        Some(observed)
    } else {
        state.pop(1).expect("global lookup pushed one value");
        None
    };
    let final_save = save(&state);
    Run {
        first,
        first_save,
        continuation,
        final_save,
    }
}

fn compare(name: &str, source: &[u8]) -> Run {
    compare_with(name, source, |_| {})
}

fn compare_with(name: &str, source: &[u8], setup: fn(&mut State)) -> Run {
    let program = Program::compile(source, Some(name.as_bytes()))
        .unwrap_or_else(|error| panic!("{name}: compile: {error}"));
    let with_hits = execute(&program, true, setup);
    let (without_hits, _) =
        State::with_numeric_paths(false, false, || execute(&program, false, setup));
    assert_eq!(with_hits.first, without_hits.first, "{name}: first phase");
    assert_eq!(
        with_hits.first_save, without_hits.first_save,
        "{name}: save after the first phase"
    );
    assert_eq!(
        with_hits.continuation, without_hits.continuation,
        "{name}: continuation"
    );
    assert_eq!(
        with_hits.final_save, without_hits.final_save,
        "{name}: final save"
    );
    with_hits
}

#[test]
fn corpus_inline_cache_differential() {
    let mut completed = 0;
    let mut continuations = 0;
    let mut completed_continuations = 0;
    let mut saved = 0;
    for example in EXAMPLES {
        let source = std::fs::read(example.path).expect("corpus source is readable");
        let run = compare(example.relative, &source);
        if run.first.error.is_none() {
            completed += 1;
        }
        if let Some(continuation) = &run.continuation {
            continuations += 1;
            if continuation.error.is_none() {
                completed_continuations += 1;
            }
        }
        if run.first_save.is_ok() && run.final_save.is_ok() {
            saved += 1;
        }
    }
    let counts = format!(
        "of {} examples with cost budget {COST_BUDGET}: {completed} completed (floor \
         {MIN_COMPLETED_EXAMPLES}), {continuations} continued (floor {MIN_CONTINUATIONS}), \
         {completed_continuations} continuations completed (floor \
         {MIN_COMPLETED_CONTINUATIONS}), {saved} saved both times (floor {MIN_SAVED_EXAMPLES})",
        EXAMPLES.len()
    );
    assert!(completed >= MIN_COMPLETED_EXAMPLES, "{counts}");
    assert!(continuations >= MIN_CONTINUATIONS, "{counts}");
    assert!(
        completed_continuations >= MIN_COMPLETED_CONTINUATIONS,
        "{counts}"
    );
    assert!(saved >= MIN_SAVED_EXAMPLES, "{counts}");
}

/// The corpus has no top-level returns; this chunk returns one value of
/// every kind the comparison distinguishes.
#[test]
fn returned_values_match_with_and_without_hits() {
    let run = compare(
        "returns",
        br"
        local t = setmetatable({}, { __index = { k = 'via index' } })
        local function read() return t.k end
        read()
        function _bench(result, lookup)
            local inherited = result.k
            result.k = 'own'
            return inherited, lookup()
        end
        return nil, true, false, 1.5, -0.0, 0/0, read(), t, read
        ",
    );
    let expected = vec![
        Returned::Nil,
        Returned::Boolean(true),
        Returned::Boolean(false),
        Returned::Number(1.5f64.to_bits()),
        Returned::Number((-0.0f64).to_bits()),
        Returned::Number(crate::numeral::CANONICAL_NAN_BITS),
        Returned::String(b"via index".to_vec()),
        Returned::Object(LuaType::Table, 8),
        Returned::Object(LuaType::Function, 9),
    ];
    assert_eq!(run.first.returns, expected);
    let observed = run.continuation.as_ref().expect("_bench is defined");
    assert_eq!(
        observed.returns,
        vec![
            Returned::String(b"via index".to_vec()),
            Returned::String(b"own".to_vec()),
        ]
    );
    assert!(run.first_save.is_ok() && run.final_save.is_ok(), "{run:?}");
}

/// One method site warmed by the chunk, then revalidated in the continuation
/// after a method update and after an `__index` replacement, each result
/// recorded.
#[test]
fn a_continuation_revalidates_a_site_the_chunk_warmed() {
    let run = compare(
        "continuation",
        br"
        local methods_a = {}
        function methods_a:f() return 1 end
        local methods_b = {}
        function methods_b:f() return 3 end
        local mt = { __index = methods_a }
        local t = setmetatable({}, mt)
        local function call() return t:f() end
        warm = call()
        function _bench()
            function methods_a:f() return 2 end
            local updated = call()
            mt.__index = methods_b
            local replaced = call()
            return warm * 100 + updated * 10 + replaced
        end
        ",
    );
    let continuation = run.continuation.as_ref().expect("_bench is defined");
    assert_eq!(
        continuation.returns,
        vec![Returned::Number(123f64.to_bits())]
    );
    assert!(run.first_save.is_ok() && run.final_save.is_ok(), "{run:?}");
}

/// Only the returned values keep these objects alive. Reuse the same lookup
/// sites after replacing both fields with different objects of the same type.
#[test]
fn continuation_inspects_returned_objects() {
    let run = compare(
        "objects",
        br"
        function _bench(t, f, alias, again, old, previous)
            local before = f()
            alias.n = 42
            return t == alias, f == again, t ~= old, f ~= previous,
                   before, again(), t.n, previous()
        end
        local function pair(n)
            local t = { n = n }
            return t, function() return t.n end
        end
        local box = {}
        local function read() return box.t, box.f end
        box.t, box.f = pair(1)
        local old, previous = read()
        box.t, box.f = pair(2)
        local t, f = read()
        return t, f, box.t, box.f, old, previous
        ",
    );
    assert_eq!(
        run.first.returns,
        vec![
            Returned::Object(LuaType::Table, 1),
            Returned::Object(LuaType::Function, 2),
            Returned::Object(LuaType::Table, 1),
            Returned::Object(LuaType::Function, 2),
            Returned::Object(LuaType::Table, 5),
            Returned::Object(LuaType::Function, 6),
        ]
    );
    let observed = run.continuation.as_ref().expect("_bench is defined");
    assert_eq!(
        observed.returns,
        vec![
            Returned::Boolean(true),
            Returned::Boolean(true),
            Returned::Boolean(true),
            Returned::Boolean(true),
            Returned::Number(2f64.to_bits()),
            Returned::Number(42f64.to_bits()),
            Returned::Number(42f64.to_bits()),
            Returned::Number(1f64.to_bits()),
        ]
    );
    assert!(run.first_save.is_ok() && run.final_save.is_ok(), "{run:?}");
}

/// A nested failure handled in Rust is visible only through the host event
/// stream and surviving writes. Only internal errors carry a VmFault, so
/// inject one through a second callback to exercise the PC comparison too.
#[test]
fn continuation_inspects_writes_after_host_catches_errors() {
    fn catch(state: &mut State) -> crate::Result<u8> {
        state
            .call(ArgCount::Fixed(0), RetCount::All)
            .expect_err("the supplied Lua function raises an error");
        assert_eq!(state.get_top(), 0);
        Ok(0)
    }

    fn fail(_state: &mut State) -> crate::Result<u8> {
        Err(Error::internal_fault(crate::error::InternalFault::Test))
    }

    let run = compare_with(
        "caught",
        br"
        local t = { n = 1 }
        local function read() return t.n end
        function _bench() return read(), after end
        print(read())
        catch(function()
            t.n = 2
            error('nested failure')
        end)
        after = read()
        print(after)
        local fault = fail
        catch, fail = nil, nil
        t.n = 3
        fault()
        t.n = 4
        ",
        |state| {
            state.push_new_rust_fn(catch).unwrap();
            state.set_global("catch").unwrap();
            state.push_new_rust_fn(fail).unwrap();
            state.set_global("fail").unwrap();
        },
    );
    let failure = run
        .first
        .error
        .as_ref()
        .expect("the injected fault escapes");
    assert!(failure.fault.is_some());
    let events = &run.first.events;
    assert_eq!(events.len(), 4);
    assert!(matches!(&events[0], Event::Print(_, _, text) if text == b"1"));
    assert!(matches!(&events[1], Event::Error(e) if e.display.contains("nested failure")));
    assert!(matches!(&events[2], Event::Print(_, _, text) if text == b"2"));
    assert!(matches!(&events[3], Event::Error(e) if e == failure));
    assert!(!run.first.charges.is_empty());
    let observed = run
        .continuation
        .as_ref()
        .expect("_bench survives the error");
    assert!(observed.events.is_empty());
    assert_eq!(
        observed.returns,
        vec![
            Returned::Number(3f64.to_bits()),
            Returned::Number(2f64.to_bits())
        ]
    );
    assert!(run.first_save.is_ok() && run.final_save.is_ok(), "{run:?}");
}
