use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use dellingr::{ArgCount, Charge, LuaType, Program, RetCount, ScopeCost, State};
use xxhash_rust::xxh3::xxh3_128;

use crate::support;

// A setup fills tables of up to a million entries in a numeric `for`: one
// write and one loop step (an `Add`) per entry.
const BENCH_SETUP_COST_BUDGET: i64 = 4_000_000;
const BENCH_KERNEL_COST_BUDGET: i64 = 80_000_000;
const BENCH_SCRIPT_WORKERS: usize = 8;

// The generated parse probe has no separate verdict-side benchmark file.
const SAME_FILE_WORKLOAD_ALLOWLIST: &[(&str, &str)] =
    &[("large_source", "examples/parse/large_source.lua")];

// Keep the expected function name tied to the constant used by the harness.
const HOTPATH_SOURCE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/bin/dellingr-bench.rs"
));

fn hotpath_bench_function() -> &'static str {
    const PREFIX: &str = "const BENCH_FUNCTION: &str = \"";

    let declarations = HOTPATH_SOURCE
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix(PREFIX)
                .and_then(|value| value.strip_suffix("\";"))
        })
        .collect::<Vec<_>>();
    assert_eq!(declarations.len(), 1, "hotpath must declare one bench name");
    declarations[0]
}

fn bench_scripts(bench_dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(bench_dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", bench_dir.display()));
    let mut scripts = entries
        .map(|entry| entry.unwrap_or_else(|error| panic!("cannot read bench entry: {error}")))
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension == OsStr::new("lua"))
        })
        .collect::<Vec<_>>();
    scripts.sort();
    scripts
}

#[derive(Debug, PartialEq, Eq)]
struct CostFingerprint {
    own_cost: u64,
    // Units of every charge, so swapping one operator for another (`+` for
    // `^`) changes the fingerprint.
    units: Vec<(&'static str, u64)>,
    function_calls: u64,
    instructions: u64,
    nested: Vec<CostFingerprint>,
}

fn cost_fingerprint(scope: &ScopeCost) -> CostFingerprint {
    CostFingerprint {
        own_cost: scope.own_cost(),
        units: Charge::ALL
            .iter()
            .map(|&charge| (charge.name(), scope.units(charge)))
            .collect(),
        function_calls: scope.function_calls(),
        instructions: scope.instructions(),
        nested: scope.nested().iter().map(cost_fingerprint).collect(),
    }
}

#[derive(Debug)]
struct WorkloadPair {
    name: String,
    file: String,
    xxh128: String,
    hotpath_file: String,
    hotpath_xxh128: String,
}

/// Every workload name registered at both scales of brokkr.d/bench.toml:
/// `data.workloads.bench` (the seconds-scale verdict file) and
/// `data.workloads.hotpath` (its ms-scale profiling counterpart). A name at
/// only one scale fails here, so each bench file keeps its pair.
fn workload_pairs() -> Vec<WorkloadPair> {
    let config = support::bench_config();
    let scale = |scale: &str| {
        config
            .get("data")
            .and_then(|data| data.get("workloads"))
            .and_then(|workloads| workloads.get(scale))
            .and_then(toml::Value::as_table)
            .unwrap_or_else(|| panic!("brokkr.d/bench.toml has no [data.workloads.{scale}] table"))
    };
    let bench = scale("bench");
    let hotpath = scale("hotpath");

    assert!(
        !bench.is_empty(),
        "brokkr.d/bench.toml contains no workload registrations"
    );
    assert_eq!(
        bench.keys().collect::<Vec<_>>(),
        hotpath.keys().collect::<Vec<_>>(),
        "data.workloads.bench and data.workloads.hotpath must register the same workload names"
    );
    bench
        .iter()
        .map(|(name, registration)| {
            let profiled = &hotpath[name];
            WorkloadPair {
                name: name.clone(),
                file: workload_string(registration, "file", "bench", name),
                xxh128: workload_string(registration, "xxhash", "bench", name),
                hotpath_file: workload_string(profiled, "file", "hotpath", name),
                hotpath_xxh128: workload_string(profiled, "xxhash", "hotpath", name),
            }
        })
        .collect()
}

fn workload_string(registration: &toml::Value, key: &str, scale: &str, workload: &str) -> String {
    let value = registration
        .get(key)
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| {
            panic!(
                "[data.workloads.{scale}.{workload}].{key} must be a string in brokkr.d/bench.toml"
            )
        });
    assert!(
        !value.is_empty(),
        "[data.workloads.{scale}.{workload}].{key} must not be empty in brokkr.d/bench.toml"
    );
    value.to_owned()
}

fn runtime_source(
    source: &str,
    expected_loop: &str,
    expected_print: &str,
) -> Result<String, String> {
    let lines = source.lines().collect::<Vec<_>>();
    let footer_lines = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if footer_lines.len() < 2 {
        return Err("standalone footer is missing".to_owned());
    }

    let loop_index = footer_lines[footer_lines.len() - 2];
    let print_index = footer_lines[footer_lines.len() - 1];
    if lines[loop_index].trim() != expected_loop || lines[print_index].trim() != expected_print {
        return Err("standalone footer changed before runtime validation".to_owned());
    }

    Ok(lines
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != loop_index && *index != print_index)
        .map(|(_, line)| *line)
        .collect::<Vec<_>>()
        .join("\n"))
}

// Recognize the two wrapper forms explicitly. Change only the repeat
// count, leaving setup, the kernel and the wrapper's own return path live.
fn one_kernel_source(source: &str) -> Result<String, String> {
    let mut lines = Vec::new();
    let mut scaled = false;
    let mut in_wrapper = false;
    let mut loops = 0;
    let mut kernel_calls = 0;

    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed == "function _bench()" {
            in_wrapper = true;
        }
        if in_wrapper {
            if trimmed == "for _ = 1, K do" {
                loops += 1;
            }
            if trimmed == "acc = acc + kernel()" {
                kernel_calls += 1;
            }
        }
        let literal = trimmed.strip_prefix("local K = ").or_else(|| {
            if !in_wrapper {
                return None;
            }
            let count = trimmed
                .strip_prefix("for i = 1, ")?
                .strip_suffix(" do sum = sum + kernel() end")?;
            loops += 1;
            kernel_calls += 1;
            Some(count)
        });
        if let Some(count) = literal {
            if scaled || !matches!(count.parse::<u32>(), Ok(1..)) {
                return Err("expected one positive integer wrapper scale".to_owned());
            }
            lines.push(line.replacen(count, "1", 1));
            scaled = true;
        } else {
            lines.push(line.to_owned());
        }
    }
    if !scaled || loops != 1 || kernel_calls != 1 {
        return Err("expected one scaled kernel loop in _bench".to_owned());
    }
    Ok(lines.join("\n"))
}

fn run_bench_once(script_path: &Path, source: &str, bench_function: &str) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let relative_path = script_path.strip_prefix(root).map_err(|error| {
        format!(
            "{} is outside the repository: {error}",
            script_path.display()
        )
    })?;
    let display_path = relative_path.to_string_lossy().replace('\\', "/");
    let display_stem = relative_path
        .with_extension("")
        .to_string_lossy()
        .replace('\\', "/");
    let expected_loop = format!("for i = 1, 30 do {bench_function}() end");
    let expected_print = format!("print(\"{display_stem}: true\")");
    let source = runtime_source(source, &expected_loop, &expected_print)
        .map_err(|error| format!("{display_path}: {error}"))?;
    let source = one_kernel_source(&source).map_err(|error| format!("{display_path}: {error}"))?;
    let program = Program::compile(&source, Some(display_path.as_bytes()))
        .map_err(|error| format!("{display_path} does not parse: {error}"))?;

    let mut state = State::new();
    if scenario::wants_host_records(source.as_bytes()) {
        scenario::install_host_records(&mut state)
            .map_err(|error| format!("{display_path} host setup failed: {error}"))?;
    }
    state
        .set_cost_budget(BENCH_SETUP_COST_BUDGET)
        .map_err(|error| format!("{display_path} setup budget refused: {error}"))?;
    state
        .load(&program)
        .map_err(|error| format!("{display_path} does not load: {error}"))?;
    state
        .call(ArgCount::Fixed(0), RetCount::Fixed(0))
        .map_err(|error| format!("{display_path} setup failed: {error}"))?;
    state
        .get_global(bench_function)
        .map_err(|error| format!("{display_path} cannot read {bench_function}: {error}"))?;
    let actual_type = state.typ(-1);
    if actual_type != LuaType::Function {
        return Err(format!(
            "{display_path} did not install a global {bench_function} function (got {actual_type})"
        ));
    }
    state
        .set_cost_budget(BENCH_KERNEL_COST_BUDGET)
        .map_err(|error| format!("{display_path} kernel budget refused: {error}"))?;
    state
        .call(ArgCount::Fixed(0), RetCount::Fixed(1))
        .map_err(|error| format!("{display_path} {bench_function} failed: {error}"))?;
    let result = state
        .to_number(-1)
        .map_err(|error| format!("{display_path} invalid result: {error}"))?;
    if !result.is_finite() {
        return Err(format!("{display_path} expected a finite result"));
    }
    Ok(())
}

#[test]
fn smoke_runs_the_literal_wrapper_with_the_records_host() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/probe.lua");
    let source = r#"-- Harness host: records
local function kernel()
    return 1
end
function _bench()
    local sum = 0
    for i = 1, 700 do sum = sum + kernel() end
    if not _host_decode or sum ~= 1 then error("wrong path") end
    return sum
end
for i = 1, 30 do _bench() end
print("bench/probe: true")"#;
    run_bench_once(&path, source, "_bench").expect("one real wrapper iteration with the host");
    let broken = source.replace("return sum", "error('wrapper failed')");
    assert!(
        run_bench_once(&path, &broken, "_bench")
            .expect_err("a broken wrapper must fail")
            .contains("wrapper failed")
    );
    assert!(one_kernel_source(&source.replace("700", "0")).is_err());
    let named = "local K = 17\nfunction _bench()\nfor _ = 1, K do\nacc = acc + kernel()\nend\nend";
    assert!(one_kernel_source(named).is_ok());
    assert!(one_kernel_source(&named.replace("17", "0")).is_err());
    assert!(one_kernel_source(&named.replace("kernel()", "1")).is_err());
    assert!(run_bench_once(&path, &source.replace("return sum", "return nil"), "_bench").is_err());
}

#[test]
fn retained_churn_world_survives_collection_until_bench_is_dropped() {
    let bench = runtime_source(
        include_str!("../../../bench/gc_retained_churn.lua"),
        "for i = 1, 30 do _bench() end",
        r#"print("bench/gc_retained_churn: true")"#,
    )
    .expect("verdict footer");
    let hotpath = runtime_source(
        include_str!("../../../examples/alloc/gc_retained_churn.lua"),
        "for i = 1, 400 do _bench() end",
        r#"print("alloc/gc_retained_churn: " .. tostring(_bench()) .. ": true")"#,
    )
    .expect("profiling footer");
    for source in [one_kernel_source(&bench).expect("scaled wrapper"), hotpath] {
        let mut state = State::new();
        support::run(&mut state, source);
        for _ in 0..2 {
            state.gc_collect();
            support::run(
                &mut state,
                "if _bench() ~= 40402 then error('world lost') end",
            );
        }
        state.gc_collect();
        let live = state.object_count();
        support::run(&mut state, "_bench = nil");
        state.gc_collect();
        // Outer table, 200 nodes and their 200 child tables, plus closures.
        assert!(live >= state.object_count() + 401);
    }
}

fn run_bench_scripts(scripts: &[(PathBuf, String)], bench_function: &str) -> Vec<String> {
    support::parallel_failures(scripts, BENCH_SCRIPT_WORKERS, |(path, source)| {
        run_bench_once(path, source, bench_function).err()
    })
}

fn scope<'a>(analysis: &'a dellingr::CostAnalysis, name: &str) -> &'a ScopeCost {
    analysis
        .root()
        .nested()
        .iter()
        .find(|scope| scope.name() == name)
        .unwrap_or_else(|| panic!("cost analysis has no top-level function {name}"))
}

fn shared_helper_fingerprints(
    analysis: &dellingr::CostAnalysis,
    excluded_names: &[&str],
) -> std::collections::BTreeMap<String, CostFingerprint> {
    analysis
        .root()
        .nested()
        .iter()
        .filter(|scope| !excluded_names.contains(&scope.name()))
        .map(|scope| (scope.name().to_owned(), cost_fingerprint(scope)))
        .collect()
}

// The listing of top-level function `function_index` and every function nested
// in it. Source lines, function names and the start function's parent binding
// slots are dropped, since the verdict wrapper changes those; operands, literal
// pools, cache slot counts and nested function bodies are kept.
fn kernel_listing(source: &str, function_index: usize) -> String {
    let program = Program::compile(source, None).expect("workload must compile");
    let listing = program.disassemble().to_string();
    let blocks = listing.split("\nfunction main/").collect::<Vec<_>>();
    let path = function_index.to_string();
    let child_prefix = format!("{path}/");
    let child_reference = format!("main/{path}/");
    let start = blocks
        .iter()
        .position(|block| block.split_whitespace().next() == Some(path.as_str()))
        .unwrap_or_else(|| panic!("listing has no function main/{function_index}"));
    let mut result = Vec::new();
    for (index, block) in blocks.iter().enumerate().skip(start) {
        let (header, body) = block.split_once('\n').expect("function header line");
        let block_path = header.split_whitespace().next().expect("function path");
        if index != start && !block_path.starts_with(&child_prefix) {
            break;
        }
        result.push(
            header
                .split_once(" params=")
                .expect("function header carries params")
                .1
                .to_owned(),
        );
        let mut in_code = false;
        for line in body.lines().filter(|line| !line.trim().is_empty()) {
            if line == "  code:" {
                in_code = true;
                result.push(line.to_owned());
            } else if in_code {
                let (pc, located) = line
                    .split_once(" line ")
                    .expect("code row carries a source line");
                let (_, instruction) = located
                    .split_once("  ")
                    .expect("code row separates line and instruction");
                result.push(format!("{pc}  {instruction}").replace(&child_reference, "child/"));
            } else if index == start
                && (line.contains(" parent local ")
                    || line.contains(" parent value ")
                    || line.contains(" parent upvalue "))
            {
                result.push(line.rsplit_once(' ').expect("parent binding").0.to_owned());
            } else {
                result.push(line.to_owned());
            }
        }
    }
    result.join("\n")
}

// Position of the top-level function `name`; the pair checks look helpers up
// by name, so a repeated name would silently compare the wrong bodies.
fn top_level_function_index(analysis: &dellingr::CostAnalysis, name: &str) -> usize {
    let mut positions = analysis
        .root()
        .nested()
        .iter()
        .enumerate()
        .filter(|(_, scope)| scope.name() == name)
        .map(|(index, _)| index);
    let index = positions
        .next()
        .unwrap_or_else(|| panic!("cost analysis has no top-level function {name}"));
    assert!(
        positions.next().is_none(),
        "top-level function name {name} is not unique"
    );
    index
}

#[test]
fn kernel_listing_compares_bounds_and_nested_literals() {
    let kernel = "function _bench() for i = 1, 10 do end return function() return 3 end end";
    let baseline = kernel_listing(kernel, 0);
    assert_ne!(baseline, kernel_listing(&kernel.replace("10", "20"), 0));
    assert_ne!(
        baseline,
        kernel_listing(&kernel.replace("return 3", "return 4"), 0)
    );
    assert_eq!(
        baseline,
        kernel_listing(&format!("\n-- location changes\n{kernel}"), 0)
    );
    assert_eq!(
        kernel_listing("local x = 1\nlocal function kernel() return x end", 0),
        kernel_listing("local y, x = 1, 2\nlocal function kernel() return x end", 0),
        "parent binding slots are wrapper detail"
    );
}

#[test]
fn registered_hotpath_headers_classify_the_measured_path() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for pair in workload_pairs() {
        let source = fs::read_to_string(root.join(&pair.hotpath_file))
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", pair.hotpath_file));
        assert!(
            ["-- Probe:", "-- Historical probe:", "-- Workload:"]
                .iter()
                .any(|prefix| source.starts_with(prefix)),
            "{} must open with a measured-path classification",
            pair.hotpath_file
        );
    }
}

#[test]
fn registered_workload_file_digests_match_brokkr_pins() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pairs = workload_pairs();
    // Every drifted pin is named at once, so a registration that adds several
    // files is re-pinned in one pass.
    let mut drifted = Vec::new();

    for pair in pairs {
        let workload_name = pair.name.as_str();
        for (scale, file, expected) in [
            ("bench", pair.file.as_str(), pair.xxh128.as_str()),
            (
                "hotpath",
                pair.hotpath_file.as_str(),
                pair.hotpath_xxh128.as_str(),
            ),
        ] {
            let path = root.join(file);
            let bytes = fs::read(&path).unwrap_or_else(|error| {
                panic!(
                    "cannot read workload registration [data.workloads.{scale}.{workload_name}] pinned file {file}: {error}"
                )
            });
            let actual = format!("{:032x}", xxh3_128(&bytes));
            assert_eq!(scenario_kind(&bytes), Ok(None), "{file} must be a workload");
            let records = workload_name == "host_records";
            assert_eq!(scenario::wants_host_records(&bytes), records, "{file}");
            if records {
                assert!(
                    bytes.split(|&b| b == b'\n').any(|line| {
                        line.trim_ascii_end()
                            == b"-- Host operation: records_batch_v1 (one State::raw_fields call)"
                    }),
                    "{file} must pin the batch callback version"
                );
            }
            if actual != expected {
                drifted.push(format!(
                    "[data.workloads.{scale}.{workload_name}] {file}: expected {expected}, actual {actual}"
                ));
            }
        }
    }
    assert!(
        drifted.is_empty(),
        "workload pins in brokkr.d/bench.toml drifted. Editing a pinned file means re-registering its pin, which cuts its stored benchmark history.\n{}",
        drifted.join("\n")
    );
}

#[test]
fn registered_workload_files_cover_bench_scripts() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pairs = workload_pairs();
    let bench_dir = root.join("bench");
    let mut expected_files = bench_scripts(&bench_dir)
        .iter()
        .map(|path| {
            path.strip_prefix(&root)
                .unwrap_or_else(|error| {
                    panic!("{} is outside the repository: {error}", path.display())
                })
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect::<std::collections::BTreeSet<_>>();

    for &(workload, file) in SAME_FILE_WORKLOAD_ALLOWLIST {
        assert!(
            expected_files.insert(file.to_owned()),
            "workload {workload} exception overlaps a bench file: {file}"
        );
        let pair = pairs
            .iter()
            .find(|pair| pair.name == workload)
            .unwrap_or_else(|| panic!("workload {workload} is missing from brokkr.d/bench.toml"));
        assert_eq!(
            pair.file, file,
            "workload {workload} must use its listed non-bench file"
        );
    }

    let registered_files = pairs
        .iter()
        .map(|pair| pair.file.clone())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        registered_files, expected_files,
        "registered workload file values must cover every bench Lua file, with only listed non-bench files"
    );
}

#[test]
fn bench_scripts_parse_and_follow_the_standalone_footer_contract() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let bench_dir = root.join("bench");
    let scripts = bench_scripts(&bench_dir);
    assert!(!scripts.is_empty(), "bench/ contains no Lua scripts");

    // Validate the standalone footer textually. The harness runs it
    // during SETUP. Here we remove it and call the real wrapper once
    // with one kernel iteration, including the workload's host bindings.
    let bench_function = hotpath_bench_function();
    let expected_loop = format!("for i = 1, 30 do {bench_function}() end");
    let mut scripts_to_execute = Vec::with_capacity(scripts.len());

    for script_path in scripts {
        let relative_path = script_path.strip_prefix(&root).unwrap_or_else(|error| {
            panic!(
                "{} is outside the repository: {error}",
                script_path.display()
            )
        });
        let source = fs::read_to_string(&script_path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", script_path.display()));

        let expected_declaration = format!("function {bench_function}()");
        assert_eq!(
            source
                .lines()
                .map(str::trim)
                .filter(|line| *line == expected_declaration.as_str())
                .count(),
            1,
            "{} must define {bench_function} exactly once",
            script_path.display()
        );

        // The success line names the script without its `.lua` extension.
        let display_stem = relative_path
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/");
        let expected_print = format!("print(\"{display_stem}: true\")");
        let success_lines = source
            .lines()
            .map(str::trim)
            .filter(|line| line.contains(": true"))
            .collect::<Vec<_>>();
        assert_eq!(
            success_lines.len(),
            1,
            "{} must contain exactly one success line",
            script_path.display()
        );
        assert_eq!(
            success_lines[0],
            expected_print.as_str(),
            "{}",
            script_path.display()
        );

        let nonempty_lines = source
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert!(
            nonempty_lines.len() >= 2,
            "{} is missing its standalone footer",
            script_path.display()
        );
        assert_eq!(
            nonempty_lines[nonempty_lines.len() - 2],
            expected_loop.as_str(),
            "{} must run its bench 30 times at the end",
            script_path.display()
        );
        assert_eq!(
            nonempty_lines[nonempty_lines.len() - 1],
            expected_print.as_str(),
            "{} must print its success line last",
            script_path.display()
        );

        scripts_to_execute.push((script_path, source));
    }

    let failures = run_bench_scripts(&scripts_to_execute, bench_function);
    assert!(
        failures.is_empty(),
        "bench scripts failed runtime validation:\n{}",
        failures.join("\n")
    );
}

#[test]
fn registered_workload_pairs_keep_kernel_cost_fingerprints_aligned() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pairs = workload_pairs();

    for pair in pairs {
        if pair.file == pair.hotpath_file {
            assert!(
                SAME_FILE_WORKLOAD_ALLOWLIST.iter().any(|(name, file)| {
                    *name == pair.name.as_str() && *file == pair.file.as_str()
                }),
                "workload {} uses the same file for file and hotpath_file without an explicit exception: {}",
                pair.name,
                pair.file
            );
            continue;
        }

        let bench_path = root.join(&pair.file);
        let hotpath_path = root.join(&pair.hotpath_file);
        assert!(
            bench_path.is_file(),
            "workload {} file does not exist: {}",
            pair.name,
            pair.file
        );
        assert!(
            hotpath_path.is_file(),
            "workload {} hotpath_file does not exist: {}",
            pair.name,
            pair.hotpath_file
        );

        let bench_source = fs::read_to_string(&bench_path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", bench_path.display()));
        let hotpath_source = fs::read_to_string(&hotpath_path)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", hotpath_path.display()));
        let bench_analysis = Program::compile(&bench_source, None)
            .unwrap_or_else(|error| panic!("{} does not parse: {error}", bench_path.display()))
            .analyze_cost();
        let hotpath_analysis = Program::compile(&hotpath_source, None)
            .unwrap_or_else(|error| panic!("{} does not parse: {error}", hotpath_path.display()))
            .analyze_cost();

        // Verdict files usually put the kernel in `kernel()` and call it from
        // `_bench()` K times. Hotpath examples put that same body directly in
        // `_bench()`. A verdict file without a `kernel()` helper is compared
        // `_bench()` to `_bench()`, so prefer the helper only when it exists.
        let bench_kernel_name = if bench_analysis
            .root()
            .nested()
            .iter()
            .any(|scope| scope.name() == "kernel")
        {
            "kernel"
        } else {
            "_bench"
        };
        let bench_kernel = scope(&bench_analysis, bench_kernel_name);
        let hotpath_kernel = scope(&hotpath_analysis, "_bench");
        assert_eq!(
            kernel_listing(
                &bench_source,
                top_level_function_index(&bench_analysis, bench_kernel_name)
            ),
            kernel_listing(
                &hotpath_source,
                top_level_function_index(&hotpath_analysis, "_bench")
            ),
            "workload {} kernel bytecode or literals differ between {} and {}",
            pair.name,
            pair.file,
            pair.hotpath_file
        );
        let bench_helper_names = bench_analysis
            .root()
            .nested()
            .iter()
            .filter(|scope| !["_bench", "kernel"].contains(&scope.name()))
            .map(|scope| scope.name().to_owned())
            .collect::<std::collections::BTreeSet<_>>();
        // Only the verdict side uses kernel as the measured body. A
        // profiling helper with that name must still pair like any other.
        let hotpath_helper_names = hotpath_analysis
            .root()
            .nested()
            .iter()
            .filter(|scope| scope.name() != "_bench")
            .map(|scope| scope.name().to_owned())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            bench_helper_names, hotpath_helper_names,
            "workload {} helper functions changed between {} and {}",
            pair.name, pair.file, pair.hotpath_file
        );
        for helper in bench_analysis
            .root()
            .nested()
            .iter()
            .filter(|scope| !["_bench", "kernel"].contains(&scope.name()))
        {
            assert_eq!(
                kernel_listing(
                    &bench_source,
                    top_level_function_index(&bench_analysis, helper.name())
                ),
                kernel_listing(
                    &hotpath_source,
                    top_level_function_index(&hotpath_analysis, helper.name())
                ),
                "workload {} helper {} bytecode or literals differ between {} and {}",
                pair.name,
                helper.name(),
                pair.file,
                pair.hotpath_file
            );
        }
        assert_eq!(
            cost_fingerprint(bench_kernel),
            cost_fingerprint(hotpath_kernel),
            "workload {} kernel changed between {} and {}",
            pair.name,
            pair.file,
            pair.hotpath_file
        );

        assert_eq!(
            shared_helper_fingerprints(&bench_analysis, &["_bench", "kernel"]),
            shared_helper_fingerprints(&hotpath_analysis, &["_bench"]),
            "workload {} helper functions changed between {} and {}",
            pair.name,
            pair.file,
            pair.hotpath_file
        );
    }
}

#[path = "../../../bench/scenario.rs"]
mod scenario;

use scenario::{Prepared, ScenarioKind, preflight, scenario_kind};

/// One Rust-driven scenario registration at both scales.
#[derive(Debug)]
struct ScenarioPair {
    family: &'static str,
    name: String,
    files: [(String, String, i64); 2],
}

/// Every scenario registered in brokkr.d/bench.toml: `data.scenarios` (built
/// without the snapshot feature) and `data.snapshot_scenarios` (built with
/// it), each at the `bench` and `hotpath` scales with the same names.
fn scenario_pairs() -> Vec<ScenarioPair> {
    let config = support::bench_config();
    let mut pairs = Vec::new();
    for family in ["scenarios", "snapshot_scenarios"] {
        let scale = |scale: &str| {
            config
                .get("data")
                .and_then(|data| data.get(family))
                .and_then(|scenarios| scenarios.get(scale))
                .and_then(toml::Value::as_table)
                .unwrap_or_else(|| {
                    panic!("brokkr.d/bench.toml has no [data.{family}.{scale}] table")
                })
        };
        let bench = scale("bench");
        let hotpath = scale("hotpath");
        assert_eq!(
            bench.keys().collect::<Vec<_>>(),
            hotpath.keys().collect::<Vec<_>>(),
            "data.{family}.bench and data.{family}.hotpath must register the same names"
        );
        for (name, registration) in bench {
            let files = [("bench", registration), ("hotpath", &hotpath[name])].map(
                |(scale, registration)| {
                    (
                        workload_string(registration, "file", scale, name),
                        workload_string(registration, "xxhash", scale, name),
                        registration["count"]
                            .as_integer()
                            .expect("each registration mirrors its fixture count"),
                    )
                },
            );
            pairs.push(ScenarioPair {
                family,
                name: name.clone(),
                files,
            });
        }
    }
    pairs
}

#[test]
fn scenario_preflight_rejects_invalid_driver_inputs() {
    for (kind, source) in [
        (ScenarioKind::StateNew, "count = 100000001"),
        (ScenarioKind::StateNew, "count = 1 verify = false"),
        (ScenarioKind::Compile, "count = 1"),
        (ScenarioKind::InvokeStack, "count = 1 step = 42"),
        (ScenarioKind::InvokeTyped, "count = 1"),
        (ScenarioKind::ManyChunks, "count = 1 chunks = 1"),
        (
            ScenarioKind::ManyChunks,
            "count = 1 chunks = 100000001 chunk_source = ''",
        ),
        (ScenarioKind::Records, "count = 1 function step() end"),
    ] {
        assert!(
            preflight(
                kind,
                &mut State::new(),
                source.as_bytes(),
                Path::new("fixture.lua"),
            )
            .is_err(),
            "{kind:?} accepted {source}"
        );
    }
}

fn check_prepared(kind: ScenarioKind, state: &mut State, fixture: &Prepared) {
    match fixture {
        Prepared::StateNew => assert_eq!(kind, ScenarioKind::StateNew),
        Prepared::Compile(source) => {
            Program::compile(source, Some(b"scenario source"))
                .expect("the generated source compiles");
        }
        Prepared::ManyChunks(chunks) => assert!(*chunks > 0),
        Prepared::Invoke {
            step,
            height,
            kind: actual,
        } => {
            assert_eq!(*actual, kind);
            let (value,): (f64,) = state.invoke(step, (0.0, 0.5)).expect("first step succeeds");
            assert!(value.is_finite());
            assert_eq!(state.get_top(), *height);
        }
        #[cfg(not(feature = "snapshot"))]
        Prepared::SnapshotFixture => assert!(kind.needs_snapshot()),
        #[cfg(feature = "snapshot")]
        Prepared::Snapshot {
            bytes,
            verify,
            save,
        } => {
            assert!(!bytes.is_empty());
            assert!(
                *verify,
                "registered snapshot fixtures check their round trip"
            );
            assert_eq!(*save, kind == ScenarioKind::SnapshotSave);
        }
    }
}

/// The scenario contract the harness and brokkr.d/host.lua rely on: pins
/// match, each file sits where its scale puts it and is named for its key
/// (the success line names the file stem), each declares one kind the
/// harness knows, matching its key and its feature family, and the setup
/// passes driver preparation. The two invoke forms run the
/// same Lua apart from their header, so their cells do the same work.
#[test]
fn registered_scenarios_are_pinned_named_and_runnable() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pairs = scenario_pairs();
    assert!(
        !pairs.is_empty(),
        "brokkr.d/bench.toml registers no scenarios"
    );
    let mut registered = std::collections::BTreeSet::new();
    let mut bodies = std::collections::BTreeMap::new();
    let mut drifted = Vec::new();
    for pair in &pairs {
        for ((file, expected, scale), dir) in
            pair.files.iter().zip(["bench/host/", "bench/host/small/"])
        {
            assert_eq!(
                file,
                &format!("{dir}{}.lua", pair.name),
                "scenario {} must live at its scale's path and carry its key as its name",
                pair.name
            );
            registered.insert(file.clone());
            let bytes = fs::read(root.join(file))
                .unwrap_or_else(|error| panic!("cannot read {file}: {error}"));
            let actual = format!("{:032x}", xxh3_128(&bytes));
            if &actual != expected {
                drifted.push(format!(
                    "scenario {} {file}: expected {expected}, actual {actual}",
                    pair.name
                ));
            }
            let source = String::from_utf8(bytes).expect("scenario files are UTF-8");
            let kind = scenario_kind(source.as_bytes())
                .unwrap_or_else(|error| panic!("{file}: {error}"))
                .unwrap_or_else(|| panic!("{file} declares no scenario"));
            assert_eq!(kind.name(), pair.name, "{file}: name the file for its kind");
            assert_eq!(
                kind.needs_snapshot(),
                pair.family == "snapshot_scenarios",
                "{file}: snapshot kinds and only they register under data.snapshot_scenarios"
            );

            let mut state = State::new();
            let (count, fixture) = preflight(kind, &mut state, source.as_bytes(), Path::new(file))
                .unwrap_or_else(|error| panic!("{file} preparation failed: {error}"));
            assert_eq!(i64::from(count), *scale, "{file}: registered count differs");
            check_prepared(kind, &mut state, &fixture);

            let body = source
                .lines()
                .skip_while(|line| line.starts_with("--"))
                .collect::<Vec<_>>()
                .join("\n");
            bodies.insert(file.clone(), body);
        }
    }
    assert!(
        drifted.is_empty(),
        "scenario pins in brokkr.d/bench.toml drifted:\n{}",
        drifted.join("\n")
    );
    for dir in ["bench/host/", "bench/host/small/"] {
        assert_eq!(
            bodies[&format!("{dir}invoke_typed_v2.lua")],
            bodies[&format!("{dir}invoke_stack_v2.lua")],
            "the two invoke forms must call the same step the same number of times"
        );
    }

    let mut on_disk = std::collections::BTreeSet::new();
    for dir in ["bench/host", "bench/host/small"] {
        for entry in fs::read_dir(root.join(dir)).expect("reads the scenario directory") {
            let path = entry.expect("reads an entry").path();
            if path.is_file() {
                on_disk.insert(
                    path.strip_prefix(&root)
                        .expect("inside the repository")
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    assert_eq!(
        on_disk, registered,
        "every file under bench/host/ is a registered scenario"
    );
}
