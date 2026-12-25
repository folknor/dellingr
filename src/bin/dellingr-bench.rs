//! Bench harness for dellingr: the binary `brokkr bench` runs for the
//! `wall`, `kernel` and `alloc` benches (brokkr.d/bench.toml). Built only
//! under the `bench-harness` feature, so `cargo install` skips it.
//!
//! Loads a bench script that must define a global `_bench` function, then
//! runs phases on one `State`:
//!   - parse   `Program::compile` plus `State::load` (parser and codegen)
//!   - setup   top-level chunk run (registers `_bench`, builds fixtures)
//!   - post_setup   one host call of `_bench`, including result delivery.
//!     The setup footer may already have called it many times.
//!     Its finite numeric result is validated after POST_SETUP and reported as
//!     `post_setup_result` for comparison across iterations and commits.
//!   - warm    N further invocations on the same State, controlled by
//!     `--iterations N`
//!
//! A script carrying the line `-- Harness host: records` gets the host
//! function `_host_decode` installed as a global before the parse phase, so
//! a workload can drive host callbacks reading its tables.
//!
//! `--meter finite` gives the measured State a finite budget it never
//! reaches, so the run takes the production meter path a game's budgeted
//! State takes; the default `--meter count` is the count-only meter of a
//! budget-free State. The choice is reported as the `meter` KV. Workloads
//! and scenarios take it alike (`Meter` says what it covers).
//!
//! A file carrying `-- Harness scenario: <kind>` is a Rust-driven scenario
//! instead (the `host` and `snapshot` benches): no `_bench`; its top level
//! runs once as the fixture and sets a `count` global, then the kind's
//! driver performs `count` host operations (`ScenarioKind` lists them),
//! calls the file's `verify` when present, and prints KVs and a
//! `host/<stem>: <count>: true` line. The records driver installs `_update`
//! before setup and requires a verifier for its sum and field writes.
//!
//! A script path is required and is resolved from the caller's working
//! directory. Arguments must be UTF-8 without CR or LF for the line-based
//! report. brokkr passes the bound workload's pinned file path.
//!
//! Output:
//!   - KV pairs on stderr for phase timings and heap/object brackets, which
//!     brokkr.d/bench.lua stores as the iteration's record.
//!   - Optionally, the brokkr sidecar stream: when `BROKKR_MARKER_FIFO`
//!     names a writable FIFO, phase markers (`PARSE_START`/`PARSE_END`,
//!     `SETUP_*`, `POST_SETUP_*`, `WARM_*`, plus batched `WARM_BLOCK_*` sub-spans)
//!     and `@name=value` counters are written to it. Without the env var,
//!     every emit is a no-op. Open or write failures are reported and fail
//!     the run so brokkr cannot record an incomplete marker stream.
//!
//! Wall time is the benchmarking metric. The cost KVs ride along as a
//! workload fingerprint. Keep warm_total_cost and warm_iterations together
//! so calls with different costs retain the remainder. Cost is deterministic,
//! so a cost change between runs of the "same" bench means the workload or
//! the compiler changed, not the VM's speed.
//!
//! Run through `brokkr bench <bench> --workload <name>`, which resolves the
//! `[data.workloads.*]` registration to the script path this harness
//! requires.

#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "A benchmark harness is a host process: it legitimately reads its own command line, the marker FIFO from the environment, and wall-clock time, and writes its KV report to stderr. The clippy.toml bans on those guard the deterministic library, not this."
)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
// Exit status is 1 for a failed run and 2 for a usage error. The process
// status lets the harness caller distinguish a complete run from a failure.
use std::process::exit;
use std::time::{Duration, Instant};

use dellingr::{ArgCount, LuaType, Program, RetCount, State};

#[path = "../../bench/scenario.rs"]
mod scenario;
#[cfg(feature = "snapshot")]
use scenario::save_bytes;
use scenario::{
    Prepared, ScenarioKind, chunk_name, install_host_records, preflight, scenario_kind,
    wants_host_records,
};

// Install the counting allocator in this instrumented binary so
// hotpath-alloc runs observe allocation traffic. Without it, allocations use
// the system allocator and the per-function allocation counters stay empty.
#[cfg(feature = "hotpath-alloc")]
#[global_allocator]
static ALLOC: hotpath::CountingAllocator = hotpath::CountingAllocator::new();

const DEFAULT_ITERATIONS: u32 = 20;
const BENCH_FUNCTION: &str = "_bench";
/// Upper bound on `WARM_BLOCK` marker pairs per run; keeps the sidecar
/// stream at tens of spans regardless of the iteration count.
const MAX_WARM_BLOCKS: u32 = 32;
/// Maximum time to wait for room in the marker FIFO for one line.
const FIFO_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

// Linux reports process creation in boot-clock ticks. The command name
// may contain spaces, ')' and non-UTF-8 bytes. Field 3 follows the final
// ')', so field 22 (starttime) is token 19 of that suffix, zero based.
#[cfg(target_os = "linux")]
fn process_start_us(stat: &[u8], hz: libc::c_long) -> io::Result<u128> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid process start time");
    let end = stat
        .iter()
        .rposition(|&byte| byte == b')')
        .ok_or_else(invalid)?;
    let ticks = std::str::from_utf8(&stat[end + 1..])
        .map_err(|_| invalid())?
        .split_ascii_whitespace()
        .nth(19)
        .ok_or_else(invalid)?
        .parse::<u64>()
        .map_err(|_| invalid())?;
    (u128::from(ticks) * 1_000_000)
        .checked_div(u128::try_from(hz).map_err(|_| invalid())?)
        .ok_or_else(invalid)
}

// brokkr samples on CLOCK_BOOTTIME, including suspend. Alignment is
// approximate by the procfs tick resolution and pre-spawn launch overhead.
#[cfg(target_os = "linux")]
fn marker_us() -> io::Result<u128> {
    static START: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let start = if let Some(&start) = START.get() {
        start
    } else {
        // SAFETY: _SC_CLK_TCK is a valid sysconf selector with no pointer arguments.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let start = process_start_us(&fs::read("/proc/self/stat")?, hz)?;
        *START.get_or_init(|| start)
    };
    let mut now = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: now is writable for the duration of clock_gettime.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, now.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful clock_gettime initialized the timespec.
    let now = unsafe { now.assume_init() };
    let us = i128::from(now.tv_sec) * 1_000_000 + i128::from(now.tv_nsec) / 1_000;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "boot time before process start");
    u128::try_from(us)
        .map_err(|_| invalid())?
        .checked_sub(start)
        .ok_or_else(invalid)
}

// Other Unix hosts retain the main-entry approximation, which excludes
// launch and loader time and may stop during suspend.
#[cfg(not(target_os = "linux"))]
static MAIN_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

#[cfg(not(target_os = "linux"))]
fn marker_us() -> io::Result<u128> {
    Ok(MAIN_START.get_or_init(Instant::now).elapsed().as_micros())
}

/// Emit a named phase marker to the brokkr sidecar (if active).
///
/// Protocol: `<timestamp_us> <name>\n` on the FIFO named by
/// `BROKKR_MARKER_FIFO`, timestamped in microseconds since estimated
/// process start (`marker_us`).
/// Counters use `<timestamp_us> @name=value\n`. The parser lives in brokkr (a
/// separate repository); the line format is tiny and stable, and a shared
/// protocol crate for two one-line formats would cost more than it protects.
fn emit_marker(name: &str) {
    write_fifo(name.ends_with("_START"), |us| format!("{us} {name}\n"));
}

/// Emit a named counter value to the brokkr sidecar (if active).
///
/// Protocol: `<timestamp_us> @<name>=<value>\n`.
fn emit_counter(name: &str, value: i64) {
    write_fifo(false, |us| format!("{us} @{name}={value}\n"));
}

#[cfg(unix)]
fn require_fifo(file: fs::File) -> io::Result<fs::File> {
    use std::os::unix::fs::FileTypeExt;

    // Check the opened handle so a path replacement cannot redirect a write.
    if file.metadata()?.file_type().is_fifo() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a FIFO",
        ))
    }
}

/// Shared FIFO write logic for markers and counters. No-op when
/// `BROKKR_MARKER_FIFO` is unset. A configured but unusable FIFO fails the run;
/// a full FIFO is retried for at most `FIFO_WRITE_TIMEOUT`.
fn write_fifo(start: bool, line: impl Fn(u128) -> String) {
    use std::sync::OnceLock;

    static STATE: OnceLock<Option<std::fs::File>> = OnceLock::new();

    let state = STATE.get_or_init(|| {
        let path = env::var_os("BROKKR_MARKER_FIFO")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
                .and_then(require_fifo)
            {
                Ok(file) => Some(file),
                Err(error) => {
                    eprintln!(
                        "Failed to open BROKKR_MARKER_FIFO {}: {error}",
                        PathBuf::from(&path).display()
                    );
                    exit(1);
                }
            }
        }
        #[cfg(not(unix))]
        {
            eprintln!(
                "BROKKR_MARKER_FIFO is unsupported on this platform: {}",
                PathBuf::from(&path).display()
            );
            exit(1);
        }
    });

    if let Some(mut file) = state.as_ref()
        && let Err(error) = write_fifo_line(&mut file, start, || marker_us().map(&line))
    {
        eprintln!("Failed to write BROKKR_MARKER_FIFO: {error}");
        exit(1);
    }
}

// START describes work still to come, so refresh it after backpressure.
// END and counters describe work already done and keep the original stamp.
// One short line per atomic write (POSIX guarantees PIPE_BUF >= 512).
fn write_fifo_line(
    writer: &mut impl Write,
    start: bool,
    mut render: impl FnMut() -> io::Result<String>,
) -> io::Result<()> {
    let deadline = Instant::now() + FIFO_WRITE_TIMEOUT;
    let mut line = render()?;
    loop {
        if line.len() > 512 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "oversized marker",
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for marker FIFO space",
            ));
        }
        match writer.write(line.as_bytes()) {
            Ok(count) if count == line.len() => return Ok(()),
            Ok(_) => return Err(io::ErrorKind::WriteZero.into()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1).min(remaining));
            }
            Err(error) => return Err(error),
        }
        if start {
            line = render()?;
        }
    }
}

/// Convert a metric to the sidecar's signed counter type. A value past
/// `i64::MAX` fails the run: storing a clamped counter would record a
/// plausible-looking but wrong number.
fn counter_value(name: &str, v: u64) -> i64 {
    match i64::try_from(v) {
        Ok(value) => value,
        Err(_) => {
            eprintln!("Benchmark counter {name}={v} does not fit the sidecar's i64 counter");
            exit(1);
        }
    }
}

const USAGE: &str = "usage: dellingr-bench <script-path> [--iterations N] [--meter count|finite]";

/// Which cost meter the measured State runs. The game always runs a finite
/// budget, so `Finite` measures the production meter path (room checks,
/// threshold stores and admission against the room left); `Count` is the
/// count-only meter a plain `State::new()` gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meter {
    Count,
    /// `set_cost_budget(i64::MAX)` on the fresh State. That is a finite
    /// budget (it does not return the State to count-only), never reached:
    /// the meter's room arithmetic saturates, and every folded sequence
    /// fits as it does for a real budget far from exhaustion. A smaller "large" budget would risk running out, because
    /// setup, post-setup and warm calls share the one budget.
    Finite,
}

impl Meter {
    fn name(self) -> &'static str {
        match self {
            Meter::Count => "count",
            Meter::Finite => "finite",
        }
    }

    /// Configures a fresh State. Called before any Lua runs, so the reset
    /// of `cost_used` that `set_cost_budget` performs discards nothing.
    fn configure(self, state: &mut State) -> Result<(), String> {
        match self {
            Meter::Count => Ok(()),
            Meter::Finite => state
                .set_cost_budget(i64::MAX)
                .map_err(|e| format!("cannot set a finite budget: {e}")),
        }
    }
}

struct Args {
    script_path: PathBuf,
    /// Display name for the `target=` KV.
    target: String,
    iterations: u32,
    meter: Meter,
}

fn parse_args_from(
    args: impl IntoIterator<Item = impl Into<std::ffi::OsString>>,
) -> Result<Args, String> {
    let mut positional: Option<String> = None;
    let mut iterations = DEFAULT_ITERATIONS;
    let mut meter = Meter::Count;

    let mut args = args.into_iter().map(|arg| {
        let arg = arg
            .into()
            .into_string()
            .map_err(|_| "arguments must be UTF-8")?;
        if arg.contains(['\r', '\n']) {
            return Err("arguments cannot contain line breaks");
        }
        Ok(arg)
    });
    while let Some(arg) = args.next().transpose()? {
        if arg == "--iterations" {
            match args.next().transpose()?.map(|v| v.parse::<u32>()) {
                Some(Ok(n)) if n > 0 => iterations = n,
                _ => return Err("--iterations requires a positive integer".to_owned()),
            }
        } else if arg == "--meter" {
            meter = match args.next().transpose()?.as_deref() {
                Some("count") => Meter::Count,
                Some("finite") => Meter::Finite,
                _ => return Err("--meter requires `count` or `finite`".to_owned()),
            };
        } else if positional.is_none() {
            positional = Some(arg);
        } else {
            return Err(format!("unexpected argument: {arg}"));
        }
    }

    let raw = positional.ok_or_else(|| USAGE.to_owned())?;
    Ok(Args {
        script_path: PathBuf::from(&raw),
        target: raw,
        iterations,
        meter,
    })
}

fn parse_args() -> Result<Args, String> {
    parse_args_from(env::args_os().skip(1))
}

struct Metric {
    name: &'static str,
    value: String,
    sidecar_counter: Option<i64>,
}

fn text_metric(name: &'static str, value: String) -> Metric {
    Metric {
        name,
        value,
        sidecar_counter: None,
    }
}

fn integer_metric(name: &'static str, value: u128, sidecar_counter: Option<i64>) -> Metric {
    Metric {
        name,
        value: value.to_string(),
        sidecar_counter,
    }
}

struct RunMetrics<'a> {
    target: &'a str,
    meter: Meter,
    state_new_us: u128,
    parse_us: u128,
    post_setup_call_us: u128,
    post_setup_cost: u64,
    post_setup_result: f64,
    warm_iterations: u32,
    warm_avg_us: f64,
    warm_total_cost: u64,
    cost_per_us: f64,
    setup_heap_bytes: usize,
    setup_object_count: usize,
    final_heap_bytes: usize,
    final_object_count: usize,
}

fn run_metrics(run: &RunMetrics<'_>) -> Vec<Metric> {
    vec![
        text_metric("target", run.target.to_owned()),
        text_metric("meter", run.meter.name().to_owned()),
        integer_metric("state_new_us", run.state_new_us, None),
        integer_metric("parse_us", run.parse_us, None),
        integer_metric("post_setup_call_us", run.post_setup_call_us, None),
        integer_metric("post_setup_cost", u128::from(run.post_setup_cost), None),
        text_metric("post_setup_result", run.post_setup_result.to_string()),
        integer_metric(
            "warm_iterations",
            u128::from(run.warm_iterations),
            Some(i64::from(run.warm_iterations)),
        ),
        // brokkr parses decimal key-value metrics as f64.
        text_metric("warm_avg_us", format!("{:.3}", run.warm_avg_us)),
        integer_metric(
            "warm_total_cost",
            u128::from(run.warm_total_cost),
            Some(counter_value("warm_total_cost", run.warm_total_cost)),
        ),
        text_metric("cost_per_us", format!("{:.2}", run.cost_per_us)),
        integer_metric(
            "setup_heap_bytes",
            run.setup_heap_bytes as u128,
            Some(counter_value(
                "setup_heap_bytes",
                run.setup_heap_bytes as u64,
            )),
        ),
        integer_metric(
            "setup_object_count",
            run.setup_object_count as u128,
            Some(counter_value(
                "setup_object_count",
                run.setup_object_count as u64,
            )),
        ),
        integer_metric(
            "final_heap_bytes",
            run.final_heap_bytes as u128,
            Some(counter_value(
                "final_heap_bytes",
                run.final_heap_bytes as u64,
            )),
        ),
        integer_metric(
            "final_object_count",
            run.final_object_count as u128,
            Some(counter_value(
                "final_object_count",
                run.final_object_count as u64,
            )),
        ),
    ]
}

fn write_kvs(writer: &mut impl Write, metrics: &[Metric]) -> io::Result<()> {
    for metric in metrics {
        writeln!(writer, "{}={}", metric.name, metric.value)?;
    }
    Ok(())
}

fn emit_metrics(metrics: &[Metric]) {
    let stderr = io::stderr();
    let mut output = stderr.lock();
    let result = write_kvs(&mut output, metrics);
    drop(output);

    if let Err(error) = result {
        eprintln!("Failed to write benchmark metrics to stderr: {error}");
        exit(1);
    }

    for metric in metrics {
        if let Some(value) = metric.sidecar_counter {
            emit_counter(metric.name, value);
        }
    }
}

fn find_bench(state: &mut State, script_path: &std::path::Path, phase: &str) -> Result<(), String> {
    state.get_global(BENCH_FUNCTION).map_err(|error| {
        format!(
            "Failed to look up `{BENCH_FUNCTION}` before the {phase} call in {}: {error}",
            script_path.display()
        )
    })?;
    let actual_type = state.typ(-1);
    if actual_type != LuaType::Function {
        return Err(format!(
            "Script {} must define a global `{BENCH_FUNCTION}` function; found {actual_type}",
            script_path.display()
        ));
    }
    Ok(())
}

fn require_bench(state: &mut State, script_path: &std::path::Path, phase: &str) {
    if let Err(error) = find_bench(state, script_path, phase) {
        eprintln!("{error}");
        exit(1);
    }
}

/// Runs `n` warm calls of the cached bench function on top of the stack and
/// returns the time spent in the calls alone.
fn run_warm_block(
    state: &mut State,
    script_path: &std::path::Path,
    n: u32,
) -> Result<Duration, String> {
    let block_start = Instant::now();
    for _ in 0..n {
        // Keep the resolved function rooted and copy it for each call.
        state.push_value(-1).map_err(|error| {
            format!(
                "Failed to copy cached `{BENCH_FUNCTION}` for a warm call in {}: {error}",
                script_path.display()
            )
        })?;
        state
            .call(ArgCount::Fixed(0), RetCount::Fixed(0))
            .map_err(|error| {
                format!(
                    "Warm `{BENCH_FUNCTION}` call error in {}: {error}",
                    script_path.display()
                )
            })?;
    }
    Ok(block_start.elapsed())
}

/// Calls the file's `verify` function when it defines one, after setting
/// the global `result` the driver computed (nil when it computed none). A
/// verify that errors fails the run. A restore must retain a verifier
/// that was present on the original fixture.
fn run_verify(state: &mut State, result: Option<f64>, required: bool) -> Result<(), String> {
    match result {
        Some(value) => state.push_number(value),
        None => state.push_nil(),
    }
    .map_err(|e| e.to_string())?;
    state.set_global("result").map_err(|e| e.to_string())?;
    state.get_global("verify").map_err(|e| e.to_string())?;
    if state.typ(-1) == LuaType::Nil {
        state.pop(1).map_err(|e| e.to_string())?;
        if required {
            return Err("missing fixture verifier".to_owned());
        }
        return Ok(());
    }
    state
        .call(ArgCount::Fixed(0), RetCount::Fixed(0))
        .map_err(|e| format!("verify failed: {e}"))
}

/// The inner timer excludes marker traffic. START retries refresh the
/// sidecar stamp, but the successful write still falls inside that span.
fn timed_phase<T>(
    marker: &mut impl FnMut(&'static str),
    (start, end): (&'static str, &'static str),
    work: impl FnOnce() -> Result<T, String>,
) -> Result<(Duration, T), String> {
    marker(start);
    let clock = Instant::now();
    let result = work();
    let elapsed = clock.elapsed();
    marker(end);
    result.map(|value| (elapsed, value))
}

const SETUP: (&str, &str) = ("SETUP_START", "SETUP_END");
const WARM: (&str, &str) = ("WARM_START", "WARM_END");

#[cfg(feature = "snapshot")]
fn restore(bytes: &[u8]) -> Result<Box<State>, String> {
    State::load_state(
        bytes,
        Box::new(dellingr::DefaultCallbacks),
        |_: &mut State| Ok::<(), std::convert::Infallible>(()),
    )
    .map_err(|e| format!("load failed: {e}"))
}

/// Bound the number of live outputs independently of count. Compare and
/// release each batch outside WARM, always against the same setup save.
#[cfg(feature = "snapshot")]
fn measure_saves(
    marker: &mut impl FnMut(&'static str),
    reference: &[u8],
    mut count: u32,
    mut save: impl FnMut() -> Result<Vec<u8>, String>,
) -> Result<Duration, String> {
    const BATCH: u32 = 32;
    let mut outputs = Vec::with_capacity(BATCH as usize);
    let mut measured = Duration::ZERO;
    while count > 0 {
        let n = count.min(BATCH);
        let (elapsed, ()) = timed_phase(marker, WARM, || {
            for _ in 0..n {
                outputs.push(save()?);
            }
            Ok(())
        })?;
        measured += elapsed;
        if outputs.iter().any(|bytes| bytes != reference) {
            return Err("repeated saves of an unchanged State differ".to_owned());
        }
        outputs.clear();
        count -= n;
    }
    Ok(measured)
}

/// Operations with disposable results include teardown, even at count one.
/// Never keep a predecessor alive while constructing the next result.
fn measure_repeated<T>(
    marker: &mut impl FnMut(&'static str),
    count: u32,
    mut operation: impl FnMut() -> Result<T, String>,
) -> Result<Duration, String> {
    let (elapsed, ()) = timed_phase(marker, WARM, || {
        for _ in 0..count {
            drop(operation()?);
        }
        Ok(())
    })?;
    Ok(elapsed)
}

struct ScenarioOutcome {
    measured: Duration,
    extra: Vec<Metric>,
}

/// Exercise the same callback with a malformed record outside WARM.
/// The host must recover the exact caller prefix before running verify.
fn check_record_error(state: &mut State) -> Result<(), String> {
    let height = state.get_top();
    state.push_string("prefix").map_err(|e| e.to_string())?;
    state.push_number(42.0).map_err(|e| e.to_string())?;
    state.get_global("_update").map_err(|e| e.to_string())?;
    state.new_table().map_err(|e| e.to_string())?;
    let Err(error) = state.call(ArgCount::Fixed(1), RetCount::Fixed(1)) else {
        return Err("the record callback accepted an empty record".to_owned());
    };
    if !matches!(error.kind(), dellingr::error::ErrorKind::ArgError(arg) if arg.field() == Some("x"))
        || state.get_top() != height + 2
        || state.to_bytes(-2).ok() != Some(b"prefix".as_slice())
        || state.to_number(-1).ok() != Some(42.0)
    {
        return Err(format!(
            "unexpected record failure or damaged prefix: {error}"
        ));
    }
    state.pop(2).map_err(|e| e.to_string())
}

fn scenario_loop(
    prepared: &Prepared,
    state: &mut State,
    count: u32,
    marker: &mut impl FnMut(&'static str),
) -> Result<ScenarioOutcome, String> {
    let mut extra = Vec::new();
    let mut result = None;
    let measured = match prepared {
        Prepared::StateNew => {
            measure_repeated(marker, count, || Ok(std::hint::black_box(State::new())))?
        }
        Prepared::Compile(source) => {
            extra.push(integer_metric("source_bytes", source.len() as u128, None));
            measure_repeated(marker, count, || {
                Program::compile(source, Some(b"scenario source"))
                    .map(std::hint::black_box)
                    .map_err(|e| format!("the scenario source does not compile: {e}"))
            })?
        }
        Prepared::ManyChunks(chunks) => {
            extra.push(integer_metric("chunks", u128::from(*chunks), None));
            measure_repeated(marker, count, || {
                state.gc_collect();
                Ok(())
            })?
        }
        Prepared::Invoke { step, height, kind } => {
            let (elapsed, sum) = timed_phase(marker, WARM, || {
                let mut sum = 0.0;
                if *kind != ScenarioKind::InvokeStack {
                    for i in 0..count {
                        let (r,): (f64,) = state
                            .invoke(step, (f64::from(i), 0.5))
                            .map_err(|e| format!("step failed: {e}"))?;
                        sum += r;
                    }
                } else {
                    for i in 0..count {
                        let call = |state: &mut State| -> dellingr::Result<f64> {
                            state.push_number(f64::from(i))?;
                            state.push_number(0.5)?;
                            state.call_anchor(step, ArgCount::Fixed(2), RetCount::Fixed(1))?;
                            let r = state.to_number(-1)?;
                            state.pop(1)?;
                            Ok(r)
                        };
                        sum += call(state).map_err(|e| format!("step failed: {e}"))?;
                    }
                }
                Ok(sum)
            })?;
            if state.get_top() != *height {
                return Err("the call sequence left the stack at a different height".to_owned());
            }
            if *kind == ScenarioKind::Records {
                check_record_error(state)?;
            }
            result = Some(sum);
            elapsed
        }
        #[cfg(not(feature = "snapshot"))]
        Prepared::SnapshotFixture => unreachable!("snapshot kinds require the snapshot build"),
        #[cfg(feature = "snapshot")]
        Prepared::Snapshot {
            bytes,
            verify,
            save,
        } => {
            let measured = if *save {
                measure_saves(marker, bytes, count, || save_bytes(state))?
            } else {
                measure_repeated(marker, count, || restore(bytes))?
            };
            // Independent validation keeps every measured load's teardown
            // in WARM and checks the save fixture on an actual round trip.
            let mut restored = restore(bytes)?;
            run_verify(&mut restored, None, *verify).map_err(|e| format!("restored State: {e}"))?;
            extra.push(integer_metric("save_bytes", bytes.len() as u128, None));
            extra.push(text_metric(
                "snapshot_source",
                scenario::SNAPSHOT_SOURCE.to_owned(),
            ));
            return Ok(ScenarioOutcome { measured, extra });
        }
    };
    let required = matches!(
        prepared,
        Prepared::Invoke {
            kind: ScenarioKind::Records,
            ..
        }
    );
    run_verify(state, result, required)?;
    if matches!(prepared, Prepared::ManyChunks(_)) {
        extra.push(integer_metric(
            "final_object_count",
            state.object_count() as u128,
            None,
        ));
    }
    Ok(ScenarioOutcome { measured, extra })
}

fn scenario_phases(
    kind: ScenarioKind,
    state: &mut State,
    source: &[u8],
    path: &Path,
    marker: &mut impl FnMut(&'static str),
) -> Result<(Duration, u32, ScenarioOutcome), String> {
    let (setup, (count, prepared)) =
        timed_phase(marker, SETUP, || preflight(kind, state, source, path))?;
    let outcome = scenario_loop(&prepared, state, count, marker)?;
    Ok((setup, count, outcome))
}

/// The scenario's success line: `host/<file stem>: <count>: true`.
fn scenario_verdict(script_path: &Path, count: u32) -> String {
    let stem = script_path
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    format!("host/{stem}: {count}: true")
}

/// Runs the fixture and driver preparation (SETUP), then the kind's
/// driver for `count` operations (WARM), then the file's `verify`. Writes
/// its KVs to stderr and its success line to stdout.
fn run_scenario(kind: ScenarioKind, args: &Args, source: &[u8]) -> Result<(), String> {
    if kind.needs_snapshot() && !cfg!(feature = "snapshot") {
        return Err(format!(
            "scenario kind `{}` needs a build with the snapshot feature",
            kind.name()
        ));
    }
    let mut state = State::new();
    // The meter of the fixture State, set before setup. A driver that runs
    // Lua on it (the invoke kinds) runs under that meter; one that builds
    // States of its own (`state_new_v2`) or compiles or collects keeps its
    // timed operation unchanged; the snapshot kinds save and restore a
    // State carrying that budget.
    args.meter.configure(&mut state)?;
    let (setup, count, outcome) = scenario_phases(
        kind,
        &mut state,
        source,
        &args.script_path,
        &mut emit_marker,
    )?;
    let setup_us = setup.as_micros();
    let measured_us = outcome.measured.as_micros();
    let per_op_ns = outcome.measured.as_secs_f64() * 1e9 / f64::from(count);
    let mut metrics = vec![
        text_metric("target", args.target.clone()),
        text_metric("scenario", kind.name().to_owned()),
        text_metric("meter", args.meter.name().to_owned()),
        integer_metric("count", u128::from(count), Some(i64::from(count))),
        integer_metric("setup_us", setup_us, None),
        integer_metric("measured_us", measured_us, None),
        text_metric("per_op_ns", format!("{per_op_ns:.1}")),
    ];
    metrics.extend(outcome.extra);
    emit_metrics(&metrics);
    println!("{}", scenario_verdict(&args.script_path, count));
    Ok(())
}

fn take_result(state: &mut State) -> Result<f64, String> {
    let value = state.to_number(-1).map_err(|e| e.to_string())?;
    state.pop(1).map_err(|e| e.to_string())?;
    if !value.is_finite() {
        return Err("expected a finite number".to_owned());
    }
    Ok(value)
}

fn main() {
    #[cfg(not(target_os = "linux"))]
    MAIN_START.get_or_init(Instant::now);

    #[cfg(feature = "hotpath")]
    let _guard = hotpath::HotpathGuardBuilder::new("dellingr::hotpath")
        .percentiles(&[50.0, 95.0, 99.0])
        .functions_limit(0)
        .build();

    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            exit(2);
        }
    };
    let target = &args.target;

    let source = match fs::read(&args.script_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to read {}: {e}", args.script_path.display());
            exit(1);
        }
    };

    match scenario_kind(&source) {
        Ok(None) => {}
        Ok(Some(kind)) => {
            if let Err(error) = run_scenario(kind, &args, &source) {
                eprintln!(
                    "Scenario `{}` failed in {}: {error}",
                    kind.name(),
                    args.script_path.display()
                );
                exit(1);
            }
            return;
        }
        Err(error) => {
            eprintln!("{}: {error}", args.script_path.display());
            exit(1);
        }
    }

    let state_start = Instant::now();
    let mut state = State::new();
    let state_new_us = state_start.elapsed().as_micros();
    if let Err(e) = args.meter.configure(&mut state) {
        eprintln!("{e}");
        exit(1);
    }
    if wants_host_records(&source)
        && let Err(e) = install_host_records(&mut state)
    {
        eprintln!("Failed to install host functions: {e}");
        exit(1);
    }

    // Phase 1: parse + codegen.
    emit_marker("PARSE_START");
    let parse_start = Instant::now();
    if let Err(e) = Program::compile(&source, Some(chunk_name(&args.script_path)))
        .and_then(|program| state.load(&program))
    {
        eprintln!("Parse error in {}: {e}", args.script_path.display());
        exit(1);
    }
    let parse_us = parse_start.elapsed().as_micros();
    emit_marker("PARSE_END");

    // Phase 2: run the chunk to register `_bench` (and any per-script setup).
    // This runs the script's whole top level, including its standalone footer
    // (`for i = 1, N do _bench() end`). That footer is deliberate: it is what
    // `brokkr bench` measures. The stored wall is the whole process, so for
    // a seconds-scale bench/ file the footer is most of the verdict wall, and
    // under `brokkr bench --hotpath` the examples/ footer supplies most
    // of the profiled events next to the few warm iterations below. Do not
    // treat it as untimed warm-up overhead to trim.
    emit_marker("SETUP_START");
    if let Err(e) = state.call(ArgCount::Fixed(0), RetCount::Fixed(0)) {
        eprintln!("Chunk run error in {}: {e}", args.script_path.display());
        exit(1);
    }
    emit_marker("SETUP_END");
    let setup_cost = state.cost_used();
    let setup_heap_bytes = state.heap_size();
    let setup_object_count = state.object_count();

    // Retain the result of the first post-footer call. Its round-trip
    // decimal gives scripts with constant success lines a comparable verdict
    // without another invocation or a change to the warm loop.
    require_bench(&mut state, &args.script_path, "post-setup");

    emit_marker("POST_SETUP_START");
    let post_setup_start = Instant::now();
    if let Err(e) = state.call(ArgCount::Fixed(0), RetCount::Fixed(1)) {
        eprintln!(
            "Post-setup `{BENCH_FUNCTION}` call error in {}: {e}",
            args.script_path.display()
        );
        exit(1);
    }
    let post_setup_call_us = post_setup_start.elapsed().as_micros();
    emit_marker("POST_SETUP_END");
    let post_setup_cost = state.cost_used() - setup_cost;
    let post_setup_result = match take_result(&mut state) {
        Ok(value) => value,
        Err(error) => {
            eprintln!(
                "Invalid post-setup result in {}: {error}",
                args.script_path.display()
            );
            exit(1);
        }
    };

    // Phase 4: warm calls, batched into at most MAX_WARM_BLOCKS sub-spans so
    // the sidecar sees within-process spread without flooding the FIFO.
    let iterations = args.iterations;
    require_bench(&mut state, &args.script_path, "warm");
    let block_size = iterations.div_ceil(MAX_WARM_BLOCKS);
    emit_marker("WARM_START");
    let mut warm_elapsed = Duration::ZERO;
    let mut done = 0u32;
    while done < iterations {
        let n = block_size.min(iterations - done);
        emit_marker("WARM_BLOCK_START");
        // Measure only the calls. FIFO writes can wait on the reader, so their
        // time stays outside the summed warm duration.
        match run_warm_block(&mut state, &args.script_path, n) {
            Ok(elapsed) => warm_elapsed += elapsed,
            Err(error) => {
                eprintln!("{error}");
                exit(1);
            }
        }
        emit_marker("WARM_BLOCK_END");
        done += n;
    }
    let warm_total_us = warm_elapsed.as_secs_f64() * 1_000_000.0;
    if let Err(error) = state.pop(1) {
        eprintln!(
            "Failed to release cached `{BENCH_FUNCTION}` after warm calls in {}: {error}",
            args.script_path.display()
        );
        exit(1);
    }
    emit_marker("WARM_END");
    let warm_avg_us = warm_total_us / f64::from(iterations);
    let warm_total_cost = state.cost_used() - setup_cost - post_setup_cost;

    let cost_per_us = if warm_avg_us > 0.0 {
        warm_total_cost as f64 / f64::from(iterations) / warm_avg_us
    } else {
        0.0
    };

    let final_heap_bytes = state.heap_size();
    let final_object_count = state.object_count();
    let metrics = run_metrics(&RunMetrics {
        target,
        meter: args.meter,
        state_new_us,
        parse_us,
        post_setup_call_us,
        post_setup_cost,
        post_setup_result,
        warm_iterations: iterations,
        warm_avg_us,
        warm_total_cost,
        cost_per_us,
        setup_heap_bytes,
        setup_object_count,
        final_heap_bytes,
        final_object_count,
    });
    emit_metrics(&metrics);
}

#[cfg(test)]
mod tests {
    use super::{
        Meter, RunMetrics, ScenarioKind, chunk_name, find_bench, install_host_records,
        parse_args_from, run_metrics, scenario_kind, scenario_phases, wants_host_records,
        write_kvs,
    };
    use dellingr::State;
    use std::path::PathBuf;

    #[cfg(target_os = "linux")]
    #[test]
    fn marker_origin_uses_starttime_after_the_whole_command_name() {
        let stat = b"123 (a ) b\xff) R 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 1234 23";
        assert_eq!(
            super::process_start_us(stat, 100).expect("valid stat"),
            12_340_000
        );
        assert!(super::process_start_us(stat, 0).is_err());
        assert!(super::process_start_us(b"123 (a) R", 100).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn marker_destination_must_be_a_pipe() {
        use std::os::fd::OwnedFd;

        for path in [
            concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
            "/dev/null",
        ] {
            let file = std::fs::File::open(path).expect("fixture is readable");
            assert_eq!(
                super::require_fifo(file).expect_err("non-pipe").kind(),
                std::io::ErrorKind::InvalidInput
            );
        }
        let (_reader, writer) = std::io::pipe().expect("anonymous pipe is available");
        assert!(super::require_fifo(OwnedFd::from(writer).into()).is_ok());
    }

    #[test]
    fn only_start_markers_move_after_backpressure() {
        use std::io::{self, Write};

        #[derive(Default)]
        struct BusyOnce(Vec<u8>);

        impl Write for BusyOnce {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.extend_from_slice(bytes);
                if self.0.len() == bytes.len() {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        for start in [true, false] {
            let mut writer = BusyOnce::default();
            let mut stamp = 0;
            super::write_fifo_line(&mut writer, start, || {
                stamp += 1;
                Ok(stamp.to_string())
            })
            .expect("the second write accepts the complete line");
            assert_eq!(writer.0.as_slice(), if start { b"12" } else { b"11" });
        }
    }

    #[test]
    fn dellingr_bench_requires_a_script_path() {
        assert_eq!(
            parse_args_from(Vec::<String>::new()).err().as_deref(),
            Some("usage: dellingr-bench <script-path> [--iterations N] [--meter count|finite]")
        );
    }

    #[test]
    fn report_arguments_are_single_line_utf8() {
        for path in ["a\nb.lua", "a\rc.lua", "x\ncount=2"] {
            assert!(parse_args_from([path]).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let invalid = std::ffi::OsString::from_vec(vec![0xff]);
            assert!(parse_args_from([invalid]).is_err());
        }
    }

    #[test]
    fn post_setup_results_must_be_finite_numbers() {
        let mut state = State::new();
        state.push_number(-32.5).expect("empty stack");
        assert_eq!(super::take_result(&mut state).ok(), Some(-32.5));
        assert_eq!(state.get_top(), 0);
        state.push_number(f64::INFINITY).expect("empty stack");
        assert!(super::take_result(&mut state).is_err());
        state.push_boolean(false).expect("empty stack");
        assert!(super::take_result(&mut state).is_err());
    }

    #[test]
    fn meter_defaults_to_count_and_finite_sets_a_budget() {
        let parse = |extra: &[&str]| {
            let mut args = vec!["x.lua".to_owned()];
            args.extend(extra.iter().map(|s| (*s).to_owned()));
            parse_args_from(args)
        };
        assert_eq!(parse(&[]).expect("parses").meter, Meter::Count);
        assert_eq!(
            parse(&["--meter", "count"]).expect("parses").meter,
            Meter::Count
        );
        assert_eq!(
            parse(&["--meter", "finite"]).expect("parses").meter,
            Meter::Finite
        );
        assert!(parse(&["--meter"]).is_err());
        assert!(parse(&["--meter", "off"]).is_err());

        let mut state = State::new();
        Meter::Count.configure(&mut state).expect("count");
        assert_eq!(state.cost_remaining(), i64::MAX, "count-only has no budget");
        Meter::Finite.configure(&mut state).expect("finite");
        let program =
            dellingr::Program::compile(b"local x = 0 for i = 1, 10 do x = x + i end", None)
                .expect("compiles");
        state.load(&program).expect("loads");
        state
            .call(dellingr::ArgCount::Fixed(0), dellingr::RetCount::Fixed(0))
            .expect("runs");
        assert!(state.cost_used() > 0);
        assert_eq!(
            state.cost_remaining(),
            i64::MAX - i64::try_from(state.cost_used()).expect("small"),
            "a finite budget counts down"
        );
    }

    #[test]
    fn dellingr_bench_keeps_the_callers_script_path() {
        let args = parse_args_from(["examples/numerics/arithmetic.lua".to_owned()])
            .expect("script path parses");
        assert_eq!(
            args.script_path,
            PathBuf::from("examples/numerics/arithmetic.lua")
        );
    }

    #[test]
    fn dellingr_bench_chunk_name_uses_the_path_without_a_reference_lua_prefix() {
        assert_eq!(
            chunk_name(std::path::Path::new("bench/arithmetic.lua")),
            b"bench/arithmetic.lua"
        );
    }

    #[test]
    fn host_records_directive_must_be_a_whole_line() {
        assert!(wants_host_records(
            b"-- Probe: x\n-- Harness host: records\nlocal a = 1\n"
        ));
        assert!(wants_host_records(b"-- Harness host: records\r\n"));
        assert!(!wants_host_records(b"-- Probe: x\nlocal a = 1\n"));
        assert!(!wants_host_records(b"-- see -- Harness host: records\n"));
    }

    #[test]
    fn host_decode_matches_the_lua_fallback() {
        let mut state = State::new();
        install_host_records(&mut state).expect("host functions install");
        let program = dellingr::Program::compile(
            br#"local e = {x = 1, y = 2, vx = 1, vy = -1, hp = 100, player = 3, kind = "unit", alive = true}
            result = _host_decode(e)"#,
            None,
        )
        .expect("compiles");
        state.load(&program).expect("loads");
        state
            .call(dellingr::ArgCount::Fixed(0), dellingr::RetCount::Fixed(0))
            .expect("runs");
        state.get_global("result").expect("reads the result");
        assert_eq!(state.to_number(-1).expect("a number"), 111.0);
    }

    #[test]
    fn scenario_directive_names_one_known_kind_exactly() {
        assert_eq!(scenario_kind(b"-- Probe: x\nlocal a = 1\n"), Ok(None));
        assert_eq!(
            scenario_kind(b"-- Harness scenario: compile_v2\r\ncount = 1\n"),
            Ok(Some(ScenarioKind::Compile))
        );
        assert!(scenario_kind(b"-- Harness scenario: compile\n").is_err());
        assert!(scenario_kind(b"-- Harness scenario: compile_v2 \n").is_ok());
        assert!(
            scenario_kind(b"-- Harness scenario: compile_v2\n-- Harness scenario: compile_v2\n")
                .is_err()
        );
        for payload in [
            "",
            "  ",
            "\t",
            "compile_v2",
            "  compile_v2",
            " compile_v2 extra",
        ] {
            let bad = format!("-- Harness scenario:{payload}\nfunction _bench() end");
            let valid = "-- Harness scenario: compile_v2";
            assert!(scenario_kind(bad.as_bytes()).is_err());
            assert!(scenario_kind(format!("{valid}\n{bad}").as_bytes()).is_err());
            assert!(scenario_kind(format!("{bad}\n{valid}").as_bytes()).is_err());
        }
        for (name, kind) in super::scenario::SCENARIO_KINDS {
            assert_eq!(kind.name(), *name);
        }
    }

    fn run_tiny(kind: ScenarioKind, source: &str) -> Result<(), String> {
        let mut state = State::new();
        let height = state.get_top();
        scenario_phases(
            kind,
            &mut state,
            source.as_bytes(),
            std::path::Path::new("tiny.lua"),
            &mut |_| {},
        )?;
        state.get_global("count").map_err(|e| e.to_string())?;
        assert_eq!(state.typ(-1), dellingr::LuaType::Nil, "count is cleared");
        state.pop(1).map_err(|e| e.to_string())?;
        assert_eq!(state.get_top(), height, "the driver keeps the stack height");
        Ok(())
    }

    #[test]
    fn scenario_markers_bracket_preparation_work_and_verification() {
        use std::sync::{Arc, Mutex, PoisonError};

        type Events = Arc<Mutex<Vec<&'static str>>>;
        fn note(state: &mut State) -> dellingr::Result<u8> {
            let events = state
                .user_data::<Events>()
                .expect("fixture has an event log");
            let event = match state.to_number(1)? as i32 {
                1 => "fixture",
                2 => "prepare",
                3 => "step",
                _ => "verify",
            };
            events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event);
            Ok(0)
        }

        for (kind, source, expected) in [
            (
                ScenarioKind::ManyChunks,
                "note(1) count = 1 chunks = 1 chunk_source = 'note(2)'",
                [
                    "SETUP_START",
                    "fixture",
                    "prepare",
                    "SETUP_END",
                    "WARM_START",
                    "WARM_END",
                    "verify",
                ],
            ),
            (
                ScenarioKind::InvokeStack,
                "note(1) count = 1 function step() note(3) return 1 end",
                [
                    "SETUP_START",
                    "fixture",
                    "SETUP_END",
                    "WARM_START",
                    "step",
                    "WARM_END",
                    "verify",
                ],
            ),
        ] {
            let mut state = State::new();
            let events = Events::default();
            state.set_user_data(Arc::clone(&events));
            let handle = state.add_rust_fn("note", note).expect("fresh registry");
            state.push_rust_fn(handle).expect("empty stack");
            state.set_global("note").expect("note is on the stack");
            let source = format!("{source} function verify() note(4) end");
            scenario_phases(
                kind,
                &mut state,
                source.as_bytes(),
                std::path::Path::new("events.lua"),
                &mut |name| events.lock().expect("single writer").push(name),
            )
            .expect("the fixture and verifier succeed");
            assert_eq!(*events.lock().expect("single writer"), expected);
        }
    }

    const VERIFY_INVOKE: &str = "count = 3
function step(a, b) return a * 2 + b end
function verify() if result ~= 7.5 then error(\"sum \" .. tostring(result)) end end";

    #[test]
    fn records_check_the_sum_writeback_and_error_prefix() {
        let source = "count = 2
            local t = {x=1, y=2, vx=1, vy=-1, hp=100, player=1, kind='unit', alive=true}
            function step() return _update(t) end
            function verify()
                if result ~= 219 then error('wrong sum') end
                if t.x ~= 3 then error('wrong write') end
            end";
        run_tiny(ScenarioKind::Records, source)
            .expect("two updates and an error preserve the prefix");
        for bad in [source.replace("219", "220"), source.replace("~= 3", "~= 4")] {
            assert!(run_tiny(ScenarioKind::Records, &bad).is_err());
        }
    }

    #[test]
    fn scenario_drivers_run_and_verify() {
        run_tiny(ScenarioKind::StateNew, "count = 2").expect("state_new");
        run_tiny(
            ScenarioKind::Compile,
            "count = 2 source = \"local x = 1 return x\"",
        )
        .expect("compile");
        run_tiny(
            ScenarioKind::ManyChunks,
            "count = 2 chunks = 3 retained = {}
            chunk_source = \"local t = {a = 1} local function f() return t.a end f() retained[#retained + 1] = f\"
            function verify() if #retained ~= 3 then error(\"retained \" .. #retained) end end",
        )
        .expect("many_chunks");
        run_tiny(ScenarioKind::InvokeTyped, VERIFY_INVOKE).expect("invoke_typed");
        run_tiny(ScenarioKind::InvokeStack, VERIFY_INVOKE).expect("invoke_stack");
        assert!(
            run_tiny(
                ScenarioKind::InvokeTyped,
                &VERIFY_INVOKE.replace("7.5", "8")
            )
            .is_err(),
            "a failing verify fails the run"
        );
        assert!(run_tiny(ScenarioKind::StateNew, "count = 0").is_err());
        assert!(run_tiny(ScenarioKind::StateNew, "count = 1.5").is_err());
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_scenario_drivers_run_and_verify() {
        let graph = "count = 2 world = {name = \"w\", list = {1, 2, 3}}
            function verify() if world.list[3] ~= 3 then error(\"lost the graph\") end end";
        for kind in [ScenarioKind::SnapshotSave, ScenarioKind::SnapshotLoad] {
            run_tiny(kind, graph).expect("the graph survives a round trip");
            run_tiny(kind, "count = 1").expect("the verifier is optional");
            let error = run_tiny(kind, &graph.replace("~= 3", "~= 4"))
                .expect_err("the restored graph fails verification");
            assert!(error.contains("lost the graph"), "{error}");
        }
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn snapshot_inputs_are_identical_across_checkout_roots() {
        for kind in [ScenarioKind::SnapshotSave, ScenarioKind::SnapshotLoad] {
            let prepare = |path: &str| {
                let (_, prepared) = super::preflight(
                    kind,
                    &mut State::new(),
                    b"count = 1 world = {} function world.step() end function verify() end",
                    std::path::Path::new(path),
                )
                .expect("the fixture has two serializable closures");
                let super::Prepared::Snapshot { bytes, .. } = prepared else {
                    panic!("both snapshot drivers prepare a reference save");
                };
                bytes
            };
            assert_eq!(prepare("/a/test.lua"), prepare("/longer/root/test.lua"));
        }
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn restore_cannot_lose_a_required_verifier() {
        let mut state = State::new();
        let (_, mut prepared) = super::preflight(
            ScenarioKind::SnapshotLoad,
            &mut state,
            b"count = 1 function verify() end",
            std::path::Path::new("verify.lua"),
        )
        .expect("the fixture supplies a verifier");
        let super::Prepared::Snapshot { bytes, .. } = &mut prepared else {
            panic!("snapshot load prepares a save");
        };
        *bytes = super::save_bytes(&State::new()).expect("a fresh State has no verifier");
        let result = super::scenario_loop(&prepared, &mut state, 1, &mut |_| {});
        assert!(matches!(result, Err(e) if e.contains("missing fixture verifier")));
    }

    #[cfg(feature = "snapshot")]
    #[test]
    fn every_save_must_match_even_between_equal_endpoints() {
        for middle in [b"B".as_slice(), b""] {
            let mut outputs = [b"A".as_slice(), middle, b"A"].into_iter();
            let result = super::measure_saves(&mut |_| {}, b"A", 3, || {
                Ok(outputs.next().expect("three outputs").to_vec())
            });
            assert!(matches!(result, Err(e) if e.contains("differ")));
        }
        let mut markers = Vec::new();
        let mut calls = 0;
        super::measure_saves(&mut |name| markers.push(name), b"A", 33, || {
            calls += 1;
            Ok(vec![b'A'])
        })
        .expect("the partial last batch matches too");
        assert_eq!(calls, 33);
        assert_eq!(
            markers,
            ["WARM_START", "WARM_END", "WARM_START", "WARM_END"]
        );
    }

    #[test]
    fn every_load_drops_before_the_next_load_and_warm_end() {
        use std::cell::RefCell;

        struct Loaded<'a>(&'a RefCell<Vec<&'static str>>);
        impl Drop for Loaded<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().push("drop");
            }
        }

        for count in [1, 20] {
            let events = RefCell::new(Vec::new());
            super::measure_repeated(&mut |name| events.borrow_mut().push(name), count, || {
                events.borrow_mut().push("load");
                Ok(Loaded(&events))
            })
            .expect("all loads succeed");
            let mut expected = vec!["WARM_START"];
            for _ in 0..count {
                expected.extend(["load", "drop"]);
            }
            expected.push("WARM_END");
            assert_eq!(events.into_inner(), expected);
        }
    }

    #[test]
    fn missing_bench_function_is_an_error() {
        let mut state = State::new();
        let path = std::path::Path::new("no_bench.lua");
        assert!(find_bench(&mut state, path, "post-setup").is_err());
    }

    #[test]
    fn stderr_metrics_have_the_expected_key_set() {
        let run = RunMetrics {
            target: "examples/numerics/arithmetic.lua",
            meter: Meter::Finite,
            state_new_us: 1,
            parse_us: 2,
            post_setup_call_us: 3,
            post_setup_cost: 4,
            post_setup_result: -32.5,
            warm_iterations: 20,
            warm_avg_us: 5.5,
            warm_total_cost: 123,
            cost_per_us: 1.12,
            setup_heap_bytes: 7,
            setup_object_count: 8,
            final_heap_bytes: 9,
            final_object_count: 10,
        };
        let metrics = run_metrics(&run);
        for (name, expected) in [("warm_iterations", 20), ("warm_total_cost", 123)] {
            let counter = metrics
                .iter()
                .find(|metric| metric.name == name)
                .and_then(|metric| metric.sidecar_counter);
            assert_eq!(counter, Some(expected), "{name}");
        }
        let mut stderr = Vec::new();
        write_kvs(&mut stderr, &metrics).expect("metric output is writable");
        let output = String::from_utf8(stderr).expect("metric output is UTF-8");
        let keys = output
            .lines()
            .map(|line| {
                line.split_once('=')
                    .expect("each metric line has a key separator")
                    .0
            })
            .collect::<Vec<_>>();
        assert_eq!(
            keys.as_slice(),
            &[
                "target",
                "meter",
                "state_new_us",
                "parse_us",
                "post_setup_call_us",
                "post_setup_cost",
                "post_setup_result",
                "warm_iterations",
                "warm_avg_us",
                "warm_total_cost",
                "cost_per_us",
                "setup_heap_bytes",
                "setup_object_count",
                "final_heap_bytes",
                "final_object_count",
            ]
        );
        assert!(output.contains("meter=finite\n"));
        assert!(output.contains("post_setup_result=-32.5\n"));
        assert!(output.contains("warm_iterations=20\n"));
        assert!(output.contains("warm_total_cost=123\n"));
        assert!(output.contains("cost_per_us=1.12\n"));
    }
}
