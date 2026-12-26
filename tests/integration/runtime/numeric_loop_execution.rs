//! Numeric `for` execution: ascending, stepped, descending and empty ranges,
//! and the typed loop region against canonical dispatch.
//!
//! The budget sweeps here are most of the integration crate's compute, so
//! `brokkr check` runs this module in each dev shape's parallel lane, beside
//! the standalone corpus tests, instead of the serial one (brokkr.toml, the
//! comment above the default sweep). Tests placed here therefore run
//! concurrently: each builds its own `State` and must keep to small memory.
//!
//! The numeric-paths lane uses the same compiled program in both arms,
//! disabling regions and direct numeric leaves for the oracle. It checks
//! actual commits on a complete run. The ordinary builds keep the source
//! twins as independent regression cases without instrumentation.
//!
//! A sweep compiles each source once and loads the `Program` into a fresh
//! State per outcome: a `Program` is immutable bytecode, and every cache,
//! region plan and interned literal belongs to the State that loads it, so
//! no outcome warms the next. Compiling per outcome was about a third of
//! the slowest sweep's dev time; the rest is State construction and the run.

/// This module's path; the lane partition in `corpus::run_examples` derives
/// its selector from it, so a rename fails there instead of moving the tests.
pub(crate) const MODULE: &str = module_path!();

use dellingr::{ArgCount, Charge, CostModel, Costing, Program, RetCount, State};

use crate::support;
use crate::support::PushNewRustFn;
use crate::support::eval_number;

/// A loop whose body is straight-line arithmetic, a move and a literal load,
/// so it runs as a typed region, with a closure taken before the loop that
/// reads the captured locals after a failure. `{twin}` is spliced into the
/// body: a free upvalue load never read disqualifies the region without changing
/// any charge, giving the canonical reference.
fn region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            for i = 1, 40 do
                sum = sum + i * 2.5 - i / 3.0
                last = i
                k = 7
                sum = -sum
                {twin}
            end -- expect region pass
            return sum
        end
        "#
    )
}

// Each marked instruction occupies its own source line in this chunk,
// including its nested functions. FOR_LOOP belongs to end, TFOR_LOOP to
// do, and CALL to the call expression. Count the markers independently
// so removing one from a multi-loop fixture cannot silently drop coverage.
type Site = (&'static str, u32);

fn compile_regions(source: impl AsRef<str>, expected: usize) -> (Program, Vec<Site>) {
    let source = source.as_ref();
    let sites: Vec<_> = source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (_, marker) = line.split_once("-- expect ")?;
            let event = match marker {
                "region pass" => "region pass",
                "region call" => "region call",
                "ipairs pass" => "ipairs pass",
                _ => panic!("unknown path marker {marker}"),
            };
            let line = u32::try_from(index + 1).expect("small Lua fixture");
            Some((event, line))
        })
        .collect();
    assert_eq!(sites.len(), expected, "{source}");
    (support::compile(source), sites)
}

#[derive(Clone, Copy, Debug)]
enum Path<'a> {
    Canonical,
    Leaf,
    ShortBranch,
    StoringCalls(Site),
    Regions(&'a [Site]),
    Handoff(Site),
}

impl Path<'_> {
    // Observe only run(), excluding the setup chunk and peek(). Low
    // budgets can refuse before entry or force a first-pass handoff.
    fn call(self, state: &mut State, budget: i64) -> Ending {
        match self {
            Self::Regions(sites) => assert!(!sites.is_empty()),
            Self::StoringCalls(site) | Self::Handoff(site) => assert_eq!(site.0, "region call"),
            _ => {}
        }
        let call = |state: &mut State| state.call(ArgCount::Fixed(0), RetCount::Fixed(1));
        #[cfg(feature = "cost-fold-cap")]
        let result = {
            let regions = !matches!(self, Self::Canonical | Self::Leaf | Self::ShortBranch);
            let leaves = !matches!(self, Self::Canonical);
            let (result, events) = State::with_numeric_paths(regions, leaves, || call(state));
            let saw = |name| events.iter().any(|&(event, ..)| event == name);
            if !regions {
                assert!(!saw("region entry"), "{self:?}: {events:?}");
            }
            if !leaves {
                assert!(events.is_empty(), "{self:?}: {events:?}");
            } else if (budget == i64::MAX || matches!(self, Self::ShortBranch))
                && !cfg!(any(
                    feature = "fault-injection",
                    feature = "disable-inline-caches"
                ))
            {
                let hits = |(name, line): Site| {
                    events
                        .iter()
                        .filter(|&&(event, _, at)| event == name && at == Some(line))
                        .count()
                };
                let observed = match self {
                    Self::Canonical => unreachable!(),
                    Self::Leaf => saw("leaf entry") && saw("leaf commit"),
                    Self::ShortBranch => saw("path commit"),
                    Self::StoringCalls(site) => hits(site) == 5,
                    Self::Regions(sites) => {
                        for &site in sites {
                            assert!(hits(site) > 0, "missing {site:?}: {events:?}");
                        }
                        true
                    }
                    Self::Handoff((_, line)) => {
                        !saw("region call")
                            && matches!(
                                events.as_slice(),
                                [
                                    ("region entry", ..),
                                    ("region fallback", pc, Some(at)),
                                    ("leaf entry", call, _),
                                    ..
                                ]
                                    if pc == call && *at == line
                            )
                    }
                };
                assert!(observed, "{self:?}: {events:?}");
            }
            result
        };
        #[cfg(not(feature = "cost-fold-cap"))]
        let result = call(state);
        ending(result, budget)
            .map(|()| state.to_number(-1).expect("run returns a number").to_bits())
    }
}

// Compare the returned number independently of peek, including NaNs and
// signed zero. A refusal includes its kind, meter, location and traceback.
type Ending = Result<u64, String>;

/// `Ok`, or the budget refusal as an `Ending`; any other error panics, so
/// a sweep cannot degenerate into two equal failures of another kind.
fn ending(result: dellingr::Result<()>, budget: i64) -> Result<(), String> {
    result.map_err(|error| {
        assert!(
            matches!(
                error.kind(),
                dellingr::error::ErrorKind::BudgetExceeded { .. }
            ),
            "budget {budget} returned {error:?}"
        );
        format!("{error:?}")
    })
}

// Instrumented builds select the path at execution time. Ordinary
// builds still need the alternate source to discourage recognition.
fn reference<'a>(program: &'a Program, alternate: &'a Program) -> &'a Program {
    if cfg!(feature = "cost-fold-cap") {
        program
    } else {
        alternate
    }
}

// One successful reference run establishes the range even for a custom
// model. Include one unit of slack for strict fold admission, and a full
// run where even a leaf's untaken paths fit.
fn sweep<T: PartialEq + std::fmt::Debug>(
    model: &CostModel,
    fast: &Program,
    twin: &Program,
    path: Path<'_>,
    outcome: impl Fn(&Program, Path<'_>, i64) -> (Ending, u64, T),
) -> T {
    let oracle = reference(fast, twin);
    let whole = outcome(oracle, Path::Canonical, i64::MAX);
    assert!(whole.0.is_ok(), "reference under {model:?}: {whole:?}");
    assert_eq!(
        outcome(fast, path, i64::MAX),
        whole,
        "{path:?} under {model:?}"
    );
    let used = i64::try_from(whole.1).expect("small fixed program");
    for budget in -1..=used + 1 {
        assert_eq!(
            outcome(fast, path, budget),
            outcome(oracle, Path::Canonical, budget),
            "{path:?}, budget {budget} under {model:?}"
        );
    }
    whole.2
}

fn compare(
    model: &CostModel,
    fast: &Program,
    twin: &Program,
    path: Path<'_>,
    collecting: bool,
) -> [u64; 3] {
    sweep(model, fast, twin, path, |program, mode, budget| {
        region_outcome(model, program, mode, budget, collecting)
    })
}

/// With `collecting` the program's `arm()`, called
/// just before its loop, leaves automatic GC pressure that only a
/// checkpoint can service: the policy's zero initial threshold is due at
/// once and arms the poll, so the first poll after it collects. In an
/// allocation-free region that is its first back-edge checkpoint; a region
/// whose first pass makes a call hands that call to dispatch instead, and
/// an `ipairs` loop's first step runs in dispatch, so there the collection
/// precedes the region. Without `collecting`, `arm()` does
/// nothing. Pressure set before `run` would not do: `run`'s own
/// allocations would collect it and raise the threshold past the live
/// count, and a host-set threshold (`gc_set_threshold`) is manual, which a
/// checkpoint never services.
fn region_outcome(
    model: &CostModel,
    program: &Program,
    path: Path<'_>,
    budget: i64,
    collecting: bool,
) -> (Ending, u64, [u64; 3]) {
    let mut state = State::builder()
        .costing(Costing::Metered(model.clone()))
        .build();
    if collecting {
        state.push_new_rust_fn(|state| {
            state.gc_set_policy(0, 0, 1);
            Ok(0)
        })
    } else {
        state.push_new_rust_fn(|_| Ok(0))
    }
    .expect("arm is pushed");
    state.set_global("arm").expect("arm is installed");
    support::run_program(&mut state, program);
    state.set_cost_budget(budget).expect("the State is metered");
    state.get_global("run").expect("run is defined");
    let completed = path.call(&mut state, budget);
    let used = state.cost_used();
    state
        .set_cost_budget(i64::MAX)
        .expect("the State is metered");
    state.get_global("peek").expect("peek is read");
    // `peek = function ...` is a charged global write: a budget too small
    // for it leaves no closure, the same on both paths.
    if state.typ(-1) == dellingr::LuaType::Nil {
        return (completed, used, [f64::MIN.to_bits(); 3]);
    }
    state
        .call(ArgCount::Fixed(0), RetCount::Fixed(3))
        .expect("peek runs unmetered");
    let values = [
        state.to_number(-3).expect("sum is a number"),
        state.to_number(-2).expect("last is a number"),
        state.to_number(-1).expect("k is a number"),
    ];
    (completed, used, values.map(f64::to_bits))
}

#[test]
fn numeric_loop_region_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(region_program(""), 1);
    let canonical = support::compile(region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5)
            .with(Charge::Negate, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// A loop whose body is mostly literal arithmetic: chains, a negated
/// literal, a register written from literals then read and rewritten in
/// the same pass, the loop variable overwritten, a NaN and a negative zero.
/// The region's fast passes evaluate the literal parts once per entry, so
/// this checks they leave every captured local, the meter and each refusal
/// where canonical dispatch does.
fn literal_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            for i = 1, 30 do
                sum = sum + 60 * 1000
                k = 2 * 3 * 7
                sum = sum - k + -5
                k = i + 1
                sum = sum + k
                k = 7 % 3 ^ 2
                last = (0 / 0) * 0 + 1
                last = -(0 * -1) * 1
                i = 2 ^ 0.5
                sum = sum * 0.5 + i
                {twin}
            end -- expect region pass
            return sum
        end
        "#
    )
}

#[test]
fn literal_region_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(literal_region_program(""), 1);
    let canonical = support::compile(literal_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Mul, 0)
            .with(Charge::Pow, 4)
            .with(Charge::Negate, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// A loop carrying a NaN, negated every pass, so the region's powers see a
/// NaN of the sign dispatch never stores. The region's mirror
/// keeps raw NaN bits where dispatch canonicalizes each write, so this
/// pins that nothing a region computes from a NaN depends on its sign or
/// payload: `NaN ^ 0` and `1 ^ NaN` are 1 whatever the NaN, modulo and the
/// other arithmetic stay NaN, and publication canonicalizes.
fn nan_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        function run()
            local sum, last, k = 0 / 0, 0, 0
            peek = function() return sum, last, k end
            for i = 1, 40 do
                sum = -sum
                last = sum ^ 0 + 1 ^ sum + last
                k = (-sum) % 2 * i - sum
                sum = sum * -1.5
                {twin}
            end -- expect region pass
            return last
        end
        "#
    )
}

#[test]
fn nan_region_matches_canonical_dispatch_bits_at_every_budget() {
    let (region, sites) = compile_regions(nan_region_program(""), 1);
    let canonical = support::compile(nan_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Pow, 4)
            .with(Charge::Negate, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// A loop reading fields of an upvalue table and of a local table it never
/// writes, besides arithmetic, so it runs as a region with invariant reads.
/// A field of the upvalue is read into a new local, as a region takes such a
/// read only where the field replaces the table in the same register.
fn field_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local cfg = {{ rate = 1.5, bias = -2 }}
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            local obj = {{ gain = 0.25 }}
            for i = 1, 40 do
                sum = sum + cfg.rate * i - obj.gain
                local bias = cfg.bias
                last = bias
                k = sum * obj.gain
                {twin}
            end -- expect region pass
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_field_reads_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(field_region_program(""), 1);
    let canonical = support::compile(field_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

#[test]
fn numeric_loop_region_field_reads_keep_canonical_semantics() {
    // An inherited field resolves through `__index`; a string field fails.
    let sum = eval_number(
        r#"
        local base = { step = 2 }
        local t = setmetatable({}, { __index = base })
        local sum = 0
        for i = 1, 5 do
            sum = sum + t.step
        end
        return sum
    "#,
    );
    assert_eq!(sum, 10.0);
    let error = support::run_error(
        r#"
        local t = { step = "x" }
        local sum = 0
        for i = 1, 3 do
            sum = sum + t.step
        end
        "#,
    );
    assert!(
        error
            .to_string()
            .contains("attempt to perform arithmetic on a string value"),
        "{error}"
    );
}

/// A loop reading and writing captured numbers: a running sum that wraps at
/// a captured limit and a wrap count written on one arm only, an old value
/// of the sum read into a local before the write and used after it, and an
/// indexed read of `ys` that misses past 25 and answers through `__index`,
/// exiting the region mid-pass after this pass's writes. With `open` the
/// captures are locals of `run`, whose frame is live while `step` loops,
/// so the cells are open; otherwise they are closed before `run` is called.
fn upvalue_write_program(twin: &str, open: bool) -> String {
    let (outer, inner) = if open { ("", "local") } else { ("local", "") };
    format!(
        r#"
        local up = 0
        {outer} sum, wraps, limit = 0.5, 0, 97
        local ys = setmetatable({{}}, {{ __index = function(_, key) return key * 2 end }})
        for i = 1, 25 do ys[i] = 31 - i end
        function run()
            {inner} sum, wraps, limit = 0.5, 0, 97
            peek = function() return sum, wraps, limit end
            local function step()
                local d = 0
                arm()
                for i = 1, 40 do
                    local old = sum
                    sum = sum + i + ys[i]
                    if sum > limit then
                        sum = sum - limit
                        wraps = wraps + 1
                    end
                    d = d + old
                    {twin}
                end -- expect region pass
                return d
            end
            -- Not `return step()`: a tail call closes `run`'s cells first.
            local d = step()
            return d
        end
        "#
    )
}

#[test]
fn numeric_loop_region_writing_upvalues_matches_canonical_dispatch_at_every_budget() {
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Add, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for open in [false, true] {
        let (region, sites) = compile_regions(upvalue_write_program("", open), 1);
        let canonical = support::compile(upvalue_write_program("local _u = up", open));
        for model in &models {
            compare(model, &region, &canonical, Path::Regions(&sites), false);
            // Collect at the first back edge with the entry value still in the cell.
            compare(model, &region, &canonical, Path::Regions(&sites), true);
        }
    }
}

/// A loop with forward branches, a write on one arm only, and indexed reads
/// of an upvalue table and of a local table it never writes. The upvalue
/// read's key is a local, as a region takes such a read only with the table
/// load adjacent to the index. `ys` misses
/// past 25 and answers through `__index`, which exits the region mid-body
/// to canonical dispatch.
fn control_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local xs = {{}}
        for i = 1, 30 do xs[i] = i * 1.5 end
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            local ys = setmetatable({{}}, {{ __index = function(_, key) return key * 2 end }})
            for i = 1, 25 do ys[i] = 31 - i end
            for i = 1, 40 do
                local j = i % 30 + 1
                local a = xs[j]
                local b = ys[i]
                if a < b or b == 7 then
                    sum = sum + a
                else
                    last = b
                end
                if a ~= 3 then k = k + 1 end
                sum = -sum
                {twin}
            end -- expect region pass
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_branches_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(control_region_program(""), 1);
    let canonical = support::compile(control_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Add, 0)
            .with(Charge::Mod, 5)
            .with(Charge::Negate, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// Raw tests of values the loop never changes, decided once per region
/// entry: a captured string mode tested after its load (the `closed_mode`
/// shape), a local mode register, a nil test and a truth test, with the
/// modes switched between rounds so each edge is taken in some entry. The
/// tally lives in closed-over captures the loop writes, and `ys` misses
/// past 25 into `__index`, which exits mid-body to canonical dispatch.
fn decided_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local ys = setmetatable({{}}, {{ __index = function(_, key) return key * 2 end }})
        for i = 1, 25 do ys[i] = 31 - i end
        local sum, wraps, limit, mode = 0.5, 0, 97, "wrap"
        function run()
            sum, wraps = 0.5, 0
            peek = function() return sum, wraps, limit end
            local function step(local_mode, flag, gone)
                arm()
                for i = 1, 30 do
                    sum = sum + i + ys[i]
                    if mode == "wrap" and sum > limit then
                        sum = sum - limit
                        wraps = wraps + 1
                    end
                    if local_mode ~= "off" then sum = sum + 1 end
                    if gone == nil then wraps = wraps + 0.5 end
                    if flag then sum = sum * 0.5 end
                    {twin}
                end -- expect region pass
            end
            step("on", true, nil)
            mode = "clamp"
            step("off", false, 1)
            mode = "wrap"
            step("off", nil, false)
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_decided_tests_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(decided_region_program(""), 1);
    let canonical = support::compile(decided_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Add, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        for collecting in [false, true] {
            compare(
                model,
                &region,
                &canonical,
                Path::Regions(&sites),
                collecting,
            );
        }
    }
}

/// A caller looping over a numeric helper. `{twin}` is spliced at the top of
/// the helper: a free boolean load there keeps it off the leaf path without
/// changing any charge. (An unread upvalue load would not: a leaf takes it
/// as a field receiver it never uses, or as a number read at entry.)
fn leaf_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local function step(x, y)
            {twin}
            local t = x * 2.5 - y
            return -t / 3
        end
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            for i = 1, 40 do
                sum = step(sum, i)
                last = i
                k = step(i, 1)
            end
            return sum
        end
        "#
    )
}

#[test]
fn numeric_leaf_matches_canonical_call_at_every_budget() {
    let leaf = support::compile(leaf_program(""));
    let canonical = support::compile(leaf_program("local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5)
            .with(Charge::Negate, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &leaf, &canonical, Path::Leaf, false);
    }
}

/// A branching helper called from a `while` loop, so the direct leaf call
/// (not a region) runs it. One arm carries the weight the other skips, so
/// near the budget edge the leaf is admitted by the path it took, while the
/// whole weight no longer fits. `{twin}` keeps it off the leaf path.
fn while_branching_leaf_program(twin: &str) -> String {
    format!(
        r#"
        local function pick(x, y)
            {twin}
            if x < y then
                x = x - y * 2
            end
            return x + 1
        end
        function run()
            local sum, last, k = 0.5, 0, 1
            peek = function() return sum, last, k end
            while k < 40 do
                sum = pick(sum, -k)
                last = pick(-sum, k)
                k = k + 1
            end
            return sum
        end
        "#
    )
}

#[test]
fn branching_leaf_admitted_by_path_matches_canonical_call_at_every_budget() {
    let leaf = support::compile(while_branching_leaf_program(""));
    let canonical = support::compile(while_branching_leaf_program("local _u = false"));
    // With default weights the peek write and -k leave two units.
    // The first pick skips the multiply and subtract: one unit fits,
    // while its three-unit whole weight does not.
    let model = CostModel::default();
    let oracle = reference(&leaf, &canonical);
    assert_eq!(
        region_outcome(&model, &leaf, Path::ShortBranch, 4, false),
        region_outcome(&model, oracle, Path::Canonical, 4, false)
    );
    let models = [
        model,
        CostModel::default()
            .with(Charge::Add, 0)
            .with(Charge::Sub, 5)
            .with(Charge::Mul, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &leaf, &canonical, Path::Leaf, false);
    }
}

/// Closures reading number captures, created and called per iteration
/// (value captures), through a cell still open on the caller (`n`, written
/// so it is captured by reference) and through a closed one (`g`). `{twin}`
/// keeps each callee off the leaf path.
fn captured_leaf_program(twin: &str) -> String {
    format!(
        r#"
        local function make(x)
            return function(y)
                {twin}
                return x * 2 - y
            end
        end
        function run()
            local sum, last, k = 0.5, 0, 0
            local n = 0
            n = 1.5
            peek = function() return sum, last, k end
            local h = function(y)
                {twin}
                return n + y
            end
            local g = make(3)
            for i = 1, 30 do
                local x = i
                local f = function(y)
                    {twin}
                    return x + y
                end
                sum = sum + f(1)
                last = h(i)
                k = g(i)
            end
            return sum
        end
        "#
    )
}

#[test]
fn captured_number_leaf_matches_canonical_call_at_every_budget() {
    let leaf = support::compile(captured_leaf_program(""));
    let canonical = support::compile(captured_leaf_program("local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Add, 3)
            .with(Charge::Mul, 0),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &leaf, &canonical, Path::Leaf, false);
    }
}

#[test]
fn mixed_leaf_rereads_both_captures_between_calls() {
    let source = |twin: &str| {
        format!(
            r#"
            function run()
                local k, t = 1, {{v = 2}}
                local first, second = 0, 0
                peek = function() return first, second, t.v end
                local function f(x)
                    {twin}
                    x = x + k
                    x = x + t.v
                    x = x + t.v
                    t.v = k
                    return x
                end
                first = f(10)
                k, t = 7, {{v = 3}}
                second = f(10)
                return second
            end
            "#
        )
    };
    let leaf = support::compile(source(""));
    let canonical = support::compile(source("local _u = false"));
    let model = CostModel::default();
    let values = compare(&model, &leaf, &canonical, Path::Leaf, false);
    assert_eq!(values, [15.0, 23.0, 7.0].map(f64::to_bits));
}

/// A typed loop calling leaves that read number captures: a value capture
/// (`scale`), a closed cell shared by two closures (`make`'s `x`, written
/// after both are created), a cell open on an enclosing frame below the
/// region's (`bias`, `run`'s local, read by the loops of `loops`), a method
/// mixing a field receiver with a captured number, and a leaf storing
/// into a captured table beside a captured number, whose stored value the
/// outcome reads (`last`). Two loops, as a region takes at most four call
/// sites. `{twin}` is spliced into each loop body: a free boolean load
/// keeps the loop canonical without changing any charge.
fn captured_region_program(twin: &str) -> String {
    format!(
        r#"
        local scale = 2.5
        local acc = {{ c = 0 }}
        local Point = {{}}
        Point.__index = Point
        function Point:dot(y) return self.x * scale + y end
        local function make(x)
            local function a(y) return x * y end
            local function b(y) return x - y end
            x = x + 0.5
            return a, b
        end
        local fa, fb = make(3)
        local p = setmetatable({{ x = 4 }}, Point)
        local function stash(y) acc.c = scale * y end
        function run()
            local bias = 0
            bias = 0.25
            local function shifted(y) return y + bias end
            local function loops()
                local sum, last, k = 0.5, 0, 0
                peek = function() return sum, last, k end
                for i = 1, 30 do
                    sum = sum + fa(i) -- expect region call
                    last = fb(i) + shifted(i)
                    {twin}
                end
                for i = 1, 20 do
                    k = p:dot(i) -- expect region call
                    stash(i)
                    {twin}
                end
                last = last + acc.c
                return sum
            end
            -- Not a tail call, which would close `bias` first.
            local result = loops()
            return result
        end
        "#
    )
}

#[test]
fn region_calling_captured_number_leaves_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(captured_region_program(""), 2);
    let canonical = support::compile(captured_region_program("local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Add, 3)
            .with(Charge::Mul, 0),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

// Parentheses keep the CALL whose numeric leaf guard sees the table.
// A tail call admits a Lua closure directly and never tries that guard.
fn captured_table_error(expression: &str, tail: bool) {
    let source = |prefix: &str| {
        support::compile(format!(
            "local x = {{}}\nlocal function f(y)\n{prefix}\nreturn x + y\nend\nfunction run() return {expression} end"
        ))
    };
    let outcome = |program: &Program, enabled: bool| {
        let mut state = State::new();
        support::run_program(&mut state, program);
        state.get_global("run").expect("run is defined");
        let call = |state: &mut State| state.call(ArgCount::Fixed(0), RetCount::Fixed(1));
        #[cfg(feature = "cost-fold-cap")]
        let result = {
            let (result, events) = State::with_numeric_paths(false, enabled, || call(&mut state));
            if enabled && !tail && !cfg!(feature = "fault-injection") {
                let [("leaf entry", call, _), ("capture fallback", resume, _)] = events.as_slice()
                else {
                    panic!("expected a capture refusal: {events:?}");
                };
                assert_eq!(call, resume);
            } else {
                assert!(events.is_empty(), "{events:?}");
            }
            result
        };
        #[cfg(not(feature = "cost-fold-cap"))]
        let result = call(&mut state);
        let error = result.expect_err("adding a table fails");
        assert_eq!(
            error.line_num(),
            4,
            "tail {tail}, enabled {enabled}: {error}"
        );
        assert!(
            error.to_string().contains("arithmetic on a table"),
            "{error}"
        );
        format!("{error:?}")
    };
    let program = source("");
    let twin = source("local _u = false");
    let expected = outcome(reference(&program, &twin), false);
    assert_eq!(outcome(&program, true), expected);
}

#[test]
fn captured_non_number_leaf_fails_in_the_callee() {
    captured_table_error("(f(1))", false);
}

#[test]
fn captured_non_number_tail_call_fails_in_the_callee() {
    captured_table_error("f(1)", true);
}

/// A typed loop calling global numeric leaves, one with a temporary above
/// its function register, so the region runs across the calls. `{twin}` is
/// spliced into one helper: a free boolean load makes it no leaf, which
/// keeps the whole loop canonical without changing any charge.
fn global_call_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        function scale(x, y)
            {twin}
            return x * 0.5 + y
        end
        function shift(x) return x - 3 end
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k end
            for i = 1, 40 do
                last = i * 2
                sum = scale(sum, i * 3 - 1) -- expect region call
                k = shift(sum) / 2
            end
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_leaf_calls_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(global_call_program(""), 1);
    let canonical = support::compile(global_call_program("local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5)
            .with(Charge::Add, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

#[test]
fn numeric_loop_region_calls_see_the_callee_the_loop_started_with() {
    // A callee that is not a leaf, or that is rebound before the loop, runs
    // canonically; a non-function callee fails as a call does.
    let n = eval_number(
        r#"
        function f(x) return x + 1 end
        local sum = 0
        for i = 1, 3 do sum = f(sum) end
        f = function(x) return x + 10 end
        for i = 1, 3 do sum = f(sum) end
        return sum
    "#,
    );
    assert_eq!(n, 33.0);
    let error = support::run_error(
        r#"
        g = 5
        local sum = 0
        for i = 1, 3 do sum = g(sum) end
        "#,
    );
    assert!(error.to_string().contains("attempt to call"), "{error}");
}

#[test]
fn numeric_leaf_declines_arguments_that_are_not_numbers() {
    let error = support::run_error(
        r#"
        local function inc(x) return x + 1 end
        inc("x")
        "#,
    );
    assert!(
        error
            .to_string()
            .contains("attempt to perform arithmetic on a string value"),
        "{error}"
    );
    let error = support::run_error(
        r#"
        local function inc(x) return x + 1 end
        inc()
        "#,
    );
    assert!(
        error.to_string().contains("arithmetic on a nil value"),
        "{error}"
    );
    // `return x` reads `x`: a non-number passes through canonically.
    let n = eval_number(
        r#"
        local function id(x) return x end
        local function two(a, b) return a + b end
        local s = id("abc")
        local a, b = two(1, 2), two(3, 4, 5)
        if s ~= "abc" or id() ~= nil then return -1 end
        return a + b
    "#,
    );
    assert_eq!(n, 10.0);
}

/// Methods and helpers that read and store fields of a parameter and of an
/// upvalue table, one returning nothing, called from a loop that is no
/// region. `{twin}` is spliced at the top of each: a free boolean load keeps
/// them off the leaf path without changing any charge.
fn field_leaf_program(twin: &str) -> String {
    format!(
        r#"
        local stats = {{ calls = 0 }}
        local Counter = {{}}
        Counter.__index = Counter
        function Counter:inc(n)
            {twin}
            stats.calls = stats.calls + 1
            self.count = self.count + n * 2
            return self.count
        end
        function Counter:damage(n)
            {twin}
            self.hp = self.hp - n
        end
        local function area(s)
            {twin}
            return s.w * s.h
        end
        local function bump(t)
            {twin}
            stats.calls = stats.calls + 1
            t.calls = t.calls + 10
            return stats.calls
        end
        local c = setmetatable({{ count = 0.5, hp = 100 }}, Counter)
        local sh = {{ w = 2, h = 3 }}
        local k = 0
        peek = function() return c.count + stats.calls, c.hp, k end
        function run()
            local sum = 0
            for i = 1, 30 do
                sum = c:inc(i)
                c:damage(i % 3)
                k = k + area(sh) + bump(stats)
            end
            return sum
        end
        "#
    )
}

#[test]
fn field_leaf_matches_canonical_call_at_every_budget() {
    let leaf = support::compile(field_leaf_program(""));
    let canonical = support::compile(field_leaf_program("local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &leaf, &canonical, Path::Leaf, false);
    }
}

#[test]
fn region_calls_storing_field_leaf_on_every_pass() {
    // Capture acc: a global load inside g would exclude it from leaf plans.
    let (program, sites) = compile_regions(
        r#"
        local acc = { v = 0 }
        function g(x) acc.v = acc.v + x return x end
        function run()
            local s = 0
            for i = 1, 5 do s = g(i) end -- expect region call
            return s + acc.v
        end
        "#,
        1,
    );
    // The second run reuses the warmed call and field sites.
    let run = |path: Path<'_>| {
        let mut state = State::new();
        support::run_program(&mut state, &program);
        [20.0_f64, 35.0].map(|expected| {
            state.set_cost_budget(i64::MAX).expect("metered State");
            state.get_global("run").expect("run is defined");
            let result = path.call(&mut state, i64::MAX);
            assert_eq!(result, Ok(expected.to_bits()));
            state.pop(1).expect("run left one result");
            state.cost_used()
        })
    };
    let used = run(Path::StoringCalls(sites[0]));
    if cfg!(feature = "cost-fold-cap") {
        assert_eq!(used, run(Path::Canonical));
    }
}

#[test]
fn field_leaf_declines_to_canonical_semantics() {
    // A read through `__index`, a store of a new key through `__newindex`,
    // aliased receivers, a zero-result call adjusted to fixed and open
    // results, and a receiver whose register a later number overwrites.
    let n = eval_number(
        r##"
        local log = 0
        local base = { step = 2 }
        local mt = { __index = base, __newindex = function(t, k, v) log = log + v end }
        local function add(t, n) t.step = t.step + n return t.step end
        local inherited = setmetatable({}, mt)
        local first = add(inherited, 1)
        if first ~= 2 or log ~= 3 or rawget(inherited, "step") ~= nil then return -1 end
        local own = setmetatable({ step = 5 }, mt)
        if add(own, 1) ~= 6 or log ~= 3 then return -2 end
        local g = { n = 1 }
        local function both(t) g.n = g.n + 1 t.n = t.n * 10 return g.n end
        if both(g) ~= 20 then return -3 end
        local function hit(t) t.n = t.n - 1 end
        local a, b = hit(g)
        if a ~= nil or b ~= nil or select("#", hit(g)) ~= 0 or g.n ~= 18 then return -4 end
        return first + log
    "##,
    );
    assert_eq!(n, 5.0);
    let error = support::run_error(
        r#"
        local function add(t, n) t.x = t.x + n return t.x end
        add({ x = "s" }, 1)
        "#,
    );
    assert!(
        error
            .to_string()
            .contains("attempt to perform arithmetic on a string value"),
        "{error}"
    );
    let error = support::run_error(
        r#"
        local function add(t, n) t.x = t.x + n return t.x end
        add(7, 1)
        "#,
    );
    assert!(error.to_string().contains("number value"), "{error}");
}

/// A typed loop making method calls to field leaves, one inherited two
/// `__index` levels up and kept for one result, one dropping its result,
/// and a plain call of a global field leaf for no result. `{twin}` is
/// spliced at the top of each callee: a free boolean load makes it no leaf,
/// which keeps the whole loop canonical without changing any charge.
fn method_region_program(twin: &str) -> String {
    format!(
        r#"
        local stats = {{ calls = 0 }}
        local Base = {{}}
        Base.__index = Base
        function Base:inc(n)
            {twin}
            stats.calls = stats.calls + 1
            self.count = self.count + n * 2
            return self.count
        end
        local Sub = setmetatable({{}}, {{ __index = Base }})
        Sub.__index = Sub
        function Sub:damage(n)
            {twin}
            self.hp = self.hp - n
        end
        function bump(x)
            {twin}
            stats.calls = stats.calls + x
        end
        local c = setmetatable({{ count = 0.5, hp = 100 }}, Sub)
        peek = function() return c.count + stats.calls, c.hp, stats.calls end
        function run()
            local sum, k = 0, 0
            for i = 1, 30 do
                sum = c:inc(i) -- expect region call
                c:damage(i * 0.5)
                bump(1)
                k = k + c:inc(1) - sum
            end
            return sum + k
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_method_calls_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(method_region_program(""), 1);
    let canonical = support::compile(method_region_program("local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

#[test]
fn numeric_loop_region_method_calls_decline_what_a_store_could_change() {
    // `hit` stores a number under the key the next call looks its method up
    // by, so the region declines and the second call fails as a call does.
    let error = support::run_error(
        r#"
        local M = {}
        M.__index = M
        function M:hit() self.f = 1 end
        local o = setmetatable({}, M)
        o.f = function(self) end
        for i = 1, 3 do
            o:hit()
            o:f()
        end
        "#,
    );
    assert!(error.to_string().contains("attempt to call"), "{error}");
    // A method found through a function `__index`, a method that is no
    // leaf, and a receiver that is not a table run canonically.
    let n = eval_number(
        r#"
        local calls = 0
        local P = setmetatable({}, { __index = function(t, k)
            calls = calls + 1
            return function(self, x) return x + 1 end
        end })
        local s = 0
        for i = 1, 4 do s = P:m(s) end
        local Q = { v = 0 }
        function Q:m(x) if x then self.v = self.v + x end return self.v end
        for i = 1, 4 do s = s + Q:m(i) end
        return s * 100 + calls
    "#,
    );
    assert_eq!(n, 2404.0);
    // A method capturing a local of the chunk that is still running: the
    // capture is open on the chunk's frame, below the looping function's.
    let n = eval_number(
        r#"
        local stats = { calls = 0 }
        local C = {}
        C.__index = C
        function C:inc(n) stats.calls = stats.calls + 1 self.v = self.v + n end
        local o = setmetatable({ v = 0 }, C)
        local function loop() for i = 1, 10 do o:inc(i) end end
        loop()
        loop()
        return o.v * 100 + stats.calls
    "#,
    );
    assert_eq!(n, 11020.0);
    let error = support::run_error(
        r#"
        local o = 5
        for i = 1, 3 do o:m(i) end
        "#,
    );
    assert!(error.to_string().contains("attempt to index"), "{error}");
}

/// Method calls on records read per pass: three classes behind one site,
/// one inheriting two `__index` levels up, one record holding the method
/// itself, one class whose method is no leaf, one record inheriting a field
/// its method reads, and a method storing into its record, which the loop
/// then reads and stores. The call's result goes through a local, as
/// `sum + s:area()` copies `sum` between the record's load and its method
/// lookup, which no region takes. The loop is nested in a round loop, with a branch
/// beside the call and a `break` out of the inner loop. `{twin}` goes into
/// the inner body, where an unread upvalue load keeps every loop canonical,
/// and `{leaf_twin}` into every leaf, where a free boolean load makes it no
/// leaf; neither changes a charge.
fn record_method_program(twin: &str, leaf_twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local stats = {{ calls = 0 }}
        local Shape = {{}}
        Shape.__index = Shape
        function Shape:area()
            {leaf_twin}
            return self.w * self.h
        end
        local Rect = setmetatable({{}}, {{ __index = Shape }})
        Rect.__index = Rect
        Rect.h = 5
        local Circle = {{}}
        Circle.__index = Circle
        function Circle:area()
            {leaf_twin}
            stats.calls = stats.calls + 1
            self.r = self.r + 0.5
            return 3 * self.r
        end
        local Odd = {{}}
        Odd.__index = Odd
        function Odd:area() if self.w then return 1 end return 2 end
        local shapes = {{}}
        function run()
            local sum, k = 0.5, 0
            peek = function()
                local c = 0
                for i = 1, 9 do
                    local s = shapes[i]
                    if s then c = c + (rawget(s, "r") or 0) * i end
                end
                return sum, c + k, stats.calls
            end
            for i = 1, 9 do
                if i % 3 == 0 then
                    shapes[i] = setmetatable({{ w = i, h = 2 }}, Rect)
                else
                    shapes[i] = setmetatable({{ r = i }}, Circle)
                end
            end
            shapes[5] = setmetatable({{ w = 1, h = 1 }}, Shape)
            shapes[8] = setmetatable({{ w = 1 }}, Rect)
            shapes[9] = setmetatable({{ w = 4, area = function(self) return 7 end }}, Circle)
            shapes[7] = setmetatable({{ w = 1 }}, Odd)
            for round = 1, 3 do
                for i = 1, 9 do
                    if round == 3 and i == 6 then break end
                    local s = shapes[i]
                    local area = s:area() -- expect region call
                    sum = sum + area
                    if sum > 40 then sum = sum - 40 end
                    k = k + i
                    {twin}
                end
                k = k + round
            end
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_method_calls_on_records_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(record_method_program("", ""), 1);
    let canonical = support::compile(record_method_program("local _u = up", "local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// Method calls on records whose leaves read captured numbers, so each
/// class binding at the one `items[i]:step(i)` site carries its own capture seed:
/// `A:step` reads `gain`, a closed cell the outer loop rewrites between
/// region entries (a seed is read per entry, not per run of the program);
/// two classes made by `scaled` share one function literal but capture
/// different values, interleaved at the site; and `D:step`, which the
/// inner loop's records reach only from round 3, captures `bias`, a local
/// of `run` that the region itself increments before each call, so its
/// cell is open on the region's frame and admission refuses it at the
/// lookup (a stale seed or stack read would show in `sum`). `{twin}` keeps
/// the loop canonical and `{leaf_twin}` every leaf; neither changes a
/// charge, and each sits on its own line so every location is shared.
/// Index inline here and in the flip loop below. The compiler copies the
/// captured sum before evaluating the index, leaving GET_TABLE and SELF
/// adjacent. Naming the record first would put the copy between them.
fn captured_method_program(twin: &str, leaf_twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local gain = 3
        local A = {{}}
        A.__index = A
        function A:step(x)
            {leaf_twin}
            return self.v * gain + x
        end
        local function setgain(g) gain = g end
        local function scaled(s)
            local C = {{}}
            C.__index = C
            function C:step(x)
                {leaf_twin}
                return self.v * s - x
            end
            return C
        end
        local B = scaled(2)
        local C = scaled(-1.5)
        local items = {{}}
        function run()
            local sum, k, bias = 0.5, 0, 0
            local D = {{}}
            D.__index = D
            function D:step(x)
                {leaf_twin}
                return bias * x
            end
            peek = function() return sum, k, gain end
            local classes = {{ A, B, C, B, C, A, B, C }}
            for i = 1, 8 do items[i] = setmetatable({{ v = i }}, classes[i]) end
            for round = 1, 4 do
                for i = 1, 8 do
                    bias = bias + 1
                    sum = sum + items[i]:step(i) -- expect region call
                    if sum > 50 then sum = sum - 50 end
                    k = k + i
                    {twin}
                end
                setgain(round + 0.5)
                if round == 2 then
                    items[5] = setmetatable({{ v = 0 }}, D)
                    items[7] = setmetatable({{ v = 0 }}, D)
                end
            end
            return sum
        end
        "#
    )
}

#[test]
fn region_method_leaves_with_captured_numbers_match_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(captured_method_program("", ""), 1);
    let direct = support::compile(captured_method_program("local _u = up", ""));
    let direct = reference(&region, &direct);
    let canonical = support::compile(captured_method_program("local _u = up", "local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Mul, 0)
            .with(Charge::Add, 3),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
        compare(model, direct, &canonical, Path::Leaf, false);
    }
}

/// Field leaves with forward branches: a guard on a field's truthiness (a
/// boolean, a number the leaf itself stores into the tested field first, a
/// table), compare-branches with an `else`, called from canonical dispatch
/// and from a region over records, with charges that differ per path. A
/// region runs a leaf only on a record holding every field the leaf names,
/// so every body but one starts with each tested field: body 7 lacks
/// `alive` and body 8 `tag`, which end their loop's region at that call.
/// `{leaf_twin}` keeps every leaf canonical and `{twin}` the region.
fn branching_leaf_program(twin: &str, leaf_twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local Body = {{}}
        Body.__index = Body
        function Body:step(dt)
            {leaf_twin}
            if self.alive then
                self.x = self.x + self.vx * dt
                if self.x > 30 then self.x = self.x - 25 else self.age = self.age + 1 end
            end
        end
        function Body:flip(n)
            {leaf_twin}
            self.mark = n
            if not self.mark then self.age = self.age * 2 end
            if self.tag then self.age = self.age + n / 4 end
            return self.age
        end
        local bodies = {{}}
        for i = 1, 8 do
            bodies[i] = setmetatable({{ alive = i % 3 ~= 0, x = i, vx = i % 4 - 1, age = 0, mark = false, tag = false }}, Body)
        end
        bodies[5].tag = bodies
        bodies[7].alive = nil
        bodies[8].tag = nil
        function run()
            local sum, k = 0.5, 0
            peek = function()
                local c = 0
                for i = 1, 8 do c = c + bodies[i].x * i + bodies[i].age end
                return sum, c, k
            end
            for round = 1, 4 do
                for i = 1, 8 do
                    bodies[i]:step(2) -- expect region call
                    {twin}
                end
                for i = 1, 8 do
                    sum = sum + bodies[i]:flip(round) -- expect region call
                end
                k = k + round
            end
            return sum
        end
        "#
    )
}

#[test]
fn branching_field_leaves_match_canonical_dispatch_at_every_budget() {
    let (fast, sites) = compile_regions(branching_leaf_program("", ""), 2);
    let canonical = support::compile(branching_leaf_program("local _u = up", "local _u = false"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &fast, &canonical, Path::Regions(&sites), false);
    }
}

/// A straight-line loop body calling leaves with branches: a global leaf
/// on numbers and a field leaf of a loop-invariant receiver. The body has
/// no branch of its own, so the straight-line runner sees the call first
/// and hands the loop to the control runner. `{twin}` keeps the loop
/// canonical, `{leaf_twin}` every leaf.
fn straight_branching_leaf_program(twin: &str, leaf_twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local Body = {{}}
        Body.__index = Body
        function clamp(x, hi)
            {leaf_twin}
            if x > hi then x = x - hi * 0.75 else x = x + 1.5 end
            return x
        end
        function Body:pull(d)
            {leaf_twin}
            if self.alive then self.x = self.x + d end
            if self.x > 20 then self.x = self.x / 3 end
            return self.x
        end
        local b = setmetatable({{ alive = true, x = 1 }}, Body)
        function run()
            local sum, last, k = 0.5, 0, 0
            peek = function() return sum, last, k + b.x end
            arm()
            for i = 1, 40 do
                sum = clamp(sum + i, 30) -- expect region call
                last = b:pull(i % 5)
                k = k + last * 0.5
                {twin}
            end
            return sum
        end
        "#
    )
}

#[test]
fn straight_line_loops_calling_branching_leaves_match_canonical_dispatch_at_every_budget() {
    let (fast, sites) = compile_regions(straight_branching_leaf_program("", ""), 1);
    let canonical = support::compile(straight_branching_leaf_program(
        "local _u = up",
        "local _u = false",
    ));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &fast, &canonical, Path::Regions(&sites), false);
        // Armed pressure hands the first clamp call back to dispatch.
        compare(model, &fast, &canonical, Path::Handoff(sites[0]), true);
    }
}

/// Nested loops inside one region: an outer pass reading two upvalue
/// tables, a number upvalue as the inner limit, an inner loop that may not
/// enter, a forward branch out of the inner loop, and a third loop nested
/// in the second. `{twin}` in the innermost body keeps every loop canonical.
fn nested_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local n = 6
        local xs, ys = {{}}, {{}}
        for i = 1, 8 do xs[i] = i * 3 % 7 ys[i] = i * 5 % 9 end
        function run()
            local sum, hits, last = 0.5, 0, 0
            peek = function() return sum, hits, last end
            for i = 1, 8 do
                local a = xs[i]
                for j = i, n do
                    if ys[j] > a + 4 then break end
                    for k = 1, j % 3 do
                        sum = sum + k * a - j
                        {twin}
                    end -- expect region pass
                    hits = hits + 1
                end -- expect region pass
                last = i + a
            end -- expect region pass
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_nested_loops_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(nested_region_program(""), 3);
    let canonical = support::compile(nested_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::Mul, 0)
            .with(Charge::Sub, 5),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// A loop reading a record from a local table on every iteration, then
/// reading, updating and storing its fields. Record 5 has no raw `x`, so its
/// first read answers through `__index` and its store makes a new key
/// through `__newindex`; record 3 has no `hp`, so its first store exits
/// before its charge; record 8 is the outer table itself. The inner loop is
/// entered once per round, so it runs as a region again after each exit.
fn record_region_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local log = 0
        local M = {{
            __index = function(t, k) return 0.5 end,
            __newindex = function(t, k, v) log = log + 1 rawset(t, k, v) end,
        }}
        function run()
            local sum, k = 0.5, 0
            local us
            peek = function()
                local c = 0
                for i = 1, 12 do
                    local u = us and us[i]
                    if u then c = c + (rawget(u, "x") or 0) * i + (rawget(u, "hp") or 0) end
                end
                return sum, c, log
            end
            us = {{}}
            for i = 1, 12 do
                us[i] = setmetatable({{ x = i, speed = i % 3, hp = 0, a = 1, b = 2 }}, M)
            end
            us[5] = setmetatable({{ speed = 2, hp = 0 }}, M)
            us[3] = setmetatable({{ x = 3, speed = 1 }}, M)
            us[8] = us
            us.x, us.speed, us.hp = 1, 4, 0
            for round = 1, 3 do
                for i = 1, 12 do
                    local u = us[i]
                    u.x = u.x + u.speed
                    sum = sum + u.x
                    u.hp = i
                    k = i
                    {twin}
                end -- expect region pass
            end
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_records_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(record_region_program(""), 1);
    let canonical = support::compile(record_region_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Add, 0),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// `ipairs` loops whose value is a record, bound afresh every pass. Key 1
/// is a raw miss answered by `__index` with a fresh receiver of a fresh
/// class, which dies once the step replaces it; record 6 inherits `x`, so
/// its first store exits before its charge; record 7 is the iterated table
/// itself; from the second round key 5 holds `true`, which the body skips
/// but the bind refuses, handing the rest of that loop back. Run with a
/// collection at the first poll after each `arm()` too, which is the
/// dispatch step before the region.
fn ipairs_record_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local stats = {{ calls = 0 }}
        local Unit = {{ x = 0.5 }}
        Unit.__index = Unit
        function Unit:speed() return self.vx * 2 end
        local Ghost = {{}}
        Ghost.__index = Ghost
        function Ghost:speed() stats.calls = stats.calls + 1 return 1 end
        local Src = {{}}
        Src.__index = function(t, key)
            if key == 1 then
                local class = {{}}
                class.__index = {{ speed = function(self) return self.vx + 0.5 end }}
                return setmetatable({{ x = 100, vx = 3 }}, class)
            end
        end
        function run()
            local sum, k = 0.5, 0
            local us
            peek = function()
                local c = 0
                for i = 2, 10 do
                    local u = us and rawget(us, i)
                    if u and u ~= true then c = c + (rawget(u, "x") or 0) * i end
                end
                return sum, c + k, stats.calls
            end
            us = setmetatable({{}}, Src)
            for i = 2, 10 do
                us[i] = setmetatable({{ x = i, vx = i % 3 }}, i % 4 == 0 and Ghost or Unit)
            end
            us[6] = setmetatable({{ vx = 1 }}, Unit)
            us.x, us.vx = 1, 2
            for round = 1, 3 do
                if round == 2 then us[5] = true end
                us[7] = nil
                arm()
                for i, u in ipairs(us) do -- expect ipairs pass
                    if i ~= 5 then
                        u.x = u.x + u.vx
                        sum = sum + u:speed() -- expect region call
                    end
                    k = k + i
                    {twin}
                end
                us[7] = us
                arm()
                for i, u in ipairs(us) do -- expect ipairs pass
                    if i ~= 5 then
                        u.vx = u.vx + 1
                        sum = sum + u.x * 0.5
                    end
                    {twin}
                end
            end
            return sum
        end
        "#
    )
}

#[test]
fn ipairs_region_with_records_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(ipairs_record_program(""), 3);
    let canonical = support::compile(ipairs_record_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Add, 0),
        CostModel::zero(),
    ];
    for model in &models {
        for collecting in [false, true] {
            compare(
                model,
                &region,
                &canonical,
                Path::Regions(&sites),
                collecting,
            );
        }
    }
}

/// Records read by a string key held in a register (`us[i][key]`), the key
/// moving between entries: misses through `__index`, a key stored through
/// a literal of the same name in the same body, records of other layouts,
/// a record that is its own source table, a record replaced between
/// entries, and a number key, which declines the region at entry.
fn keyed_record_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local M = {{ __index = function(t, k) return 0.25 end }}
        function run()
            local sum, rounds = 0.5, 0
            local us
            peek = function()
                local c = 0
                for i = 1, 12 do
                    local u = us and us[i]
                    if u then c = c + (rawget(u, "x") or 0) * i end
                end
                return sum, c, rounds
            end
            us = {{}}
            for i = 1, 12 do
                us[i] = setmetatable({{ hp = i, armor = i % 4, speed = 2, x = 1 }}, M)
            end
            us[4] = setmetatable({{ speed = 3, hp = 1, armor = 0, x = 2 }}, M)
            us[6] = setmetatable({{ armor = 9 }}, M)
            us[9] = setmetatable({{ hp = 1, speed = 1, armor = 1, x = 0 }}, M)
            us[11] = setmetatable(us, M)
            us.hp, us.armor, us.speed, us.x = 1, 2, 3, 4
            local keys = {{ "hp", "armor", "speed", "x", 13, "missing", "hp" }}
            for round = 1, #keys do
                local key = keys[round]
                rounds = round
                if round == 7 then us[6] = setmetatable({{ hp = 2 }}, M) end
                for i = 1, 12 do
                    local u = us[i]
                    u.x = u[key] + u.x
                    sum = sum + u[key]
                    {twin}
                end -- expect region pass
            end
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_keyed_records_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(keyed_record_program(""), 1);
    let canonical = support::compile(keyed_record_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Add, 0),
        CostModel::zero(),
    ];
    for model in &models {
        compare(model, &region, &canonical, Path::Regions(&sites), false);
    }
}

/// A loop truth-testing record fields, `if u.alive then` and
/// `if not u.dead then`, the tested register reused for a number on the
/// taken path. `alive` holds booleans, numbers (zero is true), a table that
/// the register then roots, and on record 7 nothing, a raw miss answered by
/// `__index`, which exits the region at its lookup; the inner loop is
/// entered once per round, so it runs as a region again after each exit.
/// Run with a collection at the first checkpoint after each `arm()` too.
fn record_test_program(twin: &str) -> String {
    format!(
        r#"
        local up = 0
        local M = {{ __index = function(t, k) return k == "alive" end }}
        function run()
            local sum, k = 0.5, 0
            local us
            peek = function()
                local c = 0
                for i = 1, 12 do
                    local u = us and us[i]
                    if u then c = c + (rawget(u, "x") or 0) * i end
                end
                return sum, c, k
            end
            us = {{}}
            for i = 1, 12 do
                local alive = i % 3 ~= 0
                if i == 4 then alive = 0 elseif i == 5 then alive = {{}} end
                us[i] = setmetatable({{ x = i, speed = i % 4, alive = alive, dead = i == 2 }}, M)
            end
            us[7] = setmetatable({{ x = 7, speed = 1, dead = false }}, M)
            for round = 1, 3 do
                arm()
                for i = 1, 12 do
                    local u = us[i]
                    if u.alive then
                        u.x = u.x + u.speed
                    end
                    if not u.dead then
                        sum = sum + u.x
                    end
                    k = i
                    {twin}
                end -- expect region pass
            end
            return sum
        end
        "#
    )
}

#[test]
fn numeric_loop_region_with_record_tests_matches_canonical_dispatch_at_every_budget() {
    let (region, sites) = compile_regions(record_test_program(""), 1);
    let canonical = support::compile(record_test_program("local _u = up"));
    let models = [
        CostModel::default(),
        CostModel::default()
            .with(Charge::TableWrite, 4)
            .with(Charge::Add, 0),
        CostModel::zero(),
    ];
    for model in &models {
        for collecting in [false, true] {
            compare(
                model,
                &region,
                &canonical,
                Path::Regions(&sites),
                collecting,
            );
        }
    }
}

/// Truth tests whose value is a fresh table that a number store then
/// replaces in its field, so the tested local `a` is its only root: after
/// the first loop it still holds the last one, which `census` (a full
/// collection, then the live object count) sees; in the second a number
/// read into `a` drops it. The tables are refilled every round. `{twin}`
/// must leave the register layout alone, since dead registers are roots
/// too.
fn record_test_root_program(twin: &str) -> String {
    format!(
        r#"
        local up = {{}}
        keep = up
        local function refill(us)
            for i = 1, 12 do us[i].alive = {{}} end
        end
        function run()
            local us = {{}}
            for i = 1, 12 do us[i] = {{ x = i }} end
            local sum, k, seen = 0.5, 0, 0
            local a
            for round = 1, 3 do
                refill(us)
                for i = 1, 12 do
                    local u = us[i]
                    a = u.alive
                    if a then u.alive = i end
                    {twin}
                    k = i
                end -- expect region pass
                seen = seen + census()
                refill(us)
                for i = 1, 12 do
                    local u = us[i]
                    a = u.alive
                    if a then u.alive = i end
                    a = u.x
                    sum = sum + a
                    {twin}
                    k = i
                end -- expect region pass
                seen = seen + census()
            end
            return sum + seen
        end
        "#
    )
}

/// `run()` of `source` under `budget` with a collection at every
/// allocation (a host-set threshold of 1, which checkpoints do not
/// service) and in each `census`: its result or refusal (`ending`), the
/// meter, and the live object count right after it returned, which the
/// roots at its last collection decided.
fn rooted_outcome(
    model: &CostModel,
    program: &Program,
    path: Path<'_>,
    budget: i64,
) -> (Ending, u64, usize) {
    let mut state = State::builder()
        .costing(Costing::Metered(model.clone()))
        .build();
    state
        .push_new_rust_fn(|state| {
            state.gc_collect();
            let live = state.object_count();
            state.push_number(live as f64)?;
            Ok(1)
        })
        .expect("census is pushed");
    state.set_global("census").expect("census is installed");
    support::run_program(&mut state, program);
    state.gc_set_threshold(1);
    state.set_cost_budget(budget).expect("the State is metered");
    state.get_global("run").expect("run is defined");
    let result = path.call(&mut state, budget);
    (result, state.cost_used(), state.object_count())
}

#[test]
fn record_tests_root_what_canonical_dispatch_roots_at_every_budget() {
    let (region, sites) = compile_regions(record_test_root_program(""), 2);
    // A free load of a table upvalue into `k`, overwritten next, refuses
    // the region without moving any register, so every dead register holds
    // what it would in the region.
    let canonical = support::compile(record_test_root_program("k = up"));
    let models = [CostModel::default(), CostModel::zero()];
    for model in &models {
        sweep(
            model,
            &region,
            &canonical,
            Path::Regions(&sites),
            |program, path, budget| rooted_outcome(model, program, path, budget),
        );
    }
}

#[test]
fn numeric_loop_region_falls_back_when_a_read_is_not_a_number() {
    let error = support::run_error(
        r#"
        local sum = "x"
        for i = 1, 3 do
            sum = sum * 2
        end
        "#,
    );
    assert!(
        error
            .to_string()
            .contains("attempt to perform arithmetic on a string value"),
        "{error}"
    );
}

#[test]
fn numeric_for_loop_basic() {
    let sum = eval_number(
        r#"
        local sum = 0
        for i = 1, 10 do
            sum = sum + i
        end
        return sum
    "#,
    );
    assert_eq!(sum, 55.0);
}

#[test]
fn numeric_for_loop_step() {
    let sum = eval_number(
        r#"
        local sum = 0
        for i = 0, 10, 2 do
            sum = sum + i
        end
        return sum
    "#,
    );
    assert_eq!(sum, 30.0);
}

#[test]
fn numeric_for_loop_negative_step() {
    let sum = eval_number(
        r#"
        local sum = 0
        for i = 10, 1, -1 do
            sum = sum + i
        end
        return sum
    "#,
    );
    assert_eq!(sum, 55.0);
}

#[test]
fn numeric_for_loop_empty_range() {
    let count = eval_number(
        r#"
        local count = 0
        for i = 10, 1 do
            count = count + 1
        end
        return count
    "#,
    );
    assert_eq!(count, 0.0);
}
