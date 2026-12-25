//! The example corpus gate: one test per example, in `standalone`, expanded
//! from the checked-in list `tests/common/examples.rs`. Each example runs
//! through the CLI once and must pass the example conventions
//! (`check_cli_run`), and the `Cost used: N` it reports must match the corpus
//! cost golden (`check_corpus_cost`). Every example then has one oracle
//! independent of its own run (`Oracle`): an unmarked example is run by
//! reference Lua 5.2 and 5.4 and compared with the CLI's output in memory
//! (`compare_with_references`), and a `-- DIFF:` example, which by
//! definition no reference can judge, must print exactly the transcript its
//! `-- EXPECT:` lines spell (`check_transcript`). `brokkr test
//! standalone::calls_global` runs one example.
//!
//! A DIFF marker may declare only a divergence the pinned reference releases
//! themselves determine (a parse rejection, a missing or extra library
//! function, a raised error); `scripts/check_tools.py` pins those releases,
//! which is what makes the stale-marker check sound. Host-dependent behaviour,
//! such as C Lua's NaN sign or the last bit of a libm result, is a dellingr
//! contract tested in Rust, not in the corpus. There is no way to exempt an
//! example from both oracles: an example that cannot run under the references
//! at all (a limit test, a resource probe) belongs in a Rust test.
//!
//! `brokkr check` runs the standalone tests in their own lane per feature
//! shape: the default and snapshot sweeps skip them, and a sibling sweep of
//! each shape runs them, several at a time (`parallel` in `brokkr.toml`),
//! together with the numeric-loop budget sweeps, which are in-process compute
//! with small memory. The corpus tests spend their time in child processes,
//! so both overlap well, while the rest of the crate, at-cap memory tests
//! included, stays serial.
//! `standalone_tests_run_in_one_parallel_lane_per_shape` holds `brokkr.toml`
//! to that partition.
//!
//! The comparison is compiled out under the `hotpath` feature: it instruments
//! every call in the CLI binary, and output equivalence says nothing about
//! instrumentation. The pass rules still apply there.

use std::fs;
use std::path::Path;
use std::time::Duration;

use dellingr::COST_MODEL_VERSION;

use super::{check_list, require_build};
use crate::support::corpus_cost_golden as corpus_cost;
#[cfg(not(feature = "hotpath"))]
use crate::support::process::ReferenceLua;
use crate::support::process::{self, Cut, Deadline, End};
use crate::support::{self, examples};

/// The limit on one process's stdout and stderr together.
const OUTPUT_LIMIT_BYTES: usize = 1024 * 1024;
/// brokkr's hard per-test wall-time cap (`brokkr man hygiene`). brokkr does
/// not export it, so this restates it, and the assertion below only relates
/// the two local constants.
const BROKKR_PER_TEST_CAP: Duration = Duration::from_secs(20);
/// The processes of one example share this deadline, measured from the start
/// of its test: none starts after it, and one still running at it is killed.
/// A test that passes brokkr's cap stops the whole `brokkr check` run, every
/// other example's verdict with it; a hang inside the deadline is that
/// example's own failure, naming the process. It bounds child execution and
/// output capture, not the in-process compile or a child the kernel will not
/// reap, which brokkr's watchdog still covers. `brokkr test --timeout` raises
/// brokkr's cap but not this deadline.
const EXAMPLE_DEADLINE: Duration = Duration::from_secs(15);
const _: () = assert!(EXAMPLE_DEADLINE.as_secs() + 5 <= BROKKR_PER_TEST_CAP.as_secs());

/// One test per listed example. The module holds the expansion and nothing
/// else, so its path is exactly the selector of the corpus lanes.
mod standalone {
    /// This module's path, from which the lane selector is derived.
    pub(super) const MODULE: &str = module_path!();

    macro_rules! examples {
        ($($name:ident: $path:literal,)*) => {
            $(
                #[test]
                fn $name() {
                    super::run_example($path, concat!(env!("CARGO_MANIFEST_DIR"), "/", $path));
                }
            )*
        };
    }

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/common/examples.rs"
    ));
}

/// The libtest filter that selects exactly the standalone tests.
fn standalone_selector() -> String {
    let (_crate, module) = standalone::MODULE
        .split_once("::")
        .expect("a module path starts with its crate");
    format!("{module}::")
}

fn run_example(relative: &str, path: &str) {
    let deadline = Deadline::after(EXAMPLE_DEADLINE);
    if let Err(failure) = check_example(relative, Path::new(path), deadline) {
        panic!("{failure}");
    }
}

#[test]
fn run_feature_test_extended_in_process() {
    let feature_test = examples::find("examples/feature_test_extended.lua").path;
    let source =
        fs::read_to_string(feature_test).expect("Failed to read feature_test_extended.lua");
    let (mut state, recorder) = support::Recorder::state();
    support::run(&mut state, &source);

    let prints = recorder.prints();
    let failure_lines = prints
        .iter()
        .filter(|line| line.starts_with(b"[FAIL]"))
        .map(|line| String::from_utf8_lossy(line))
        .collect::<Vec<_>>();
    assert!(
        failure_lines.is_empty(),
        "feature_test_extended.lua reported failures: {failure_lines:?}"
    );

    let expected_passes = source
        .lines()
        .filter(|line| line.trim_start().starts_with("test("))
        .count();
    let actual_passes = prints
        .iter()
        .filter(|line| line.starts_with(b"[PASS]"))
        .count();
    assert!(expected_passes > 0, "the example must contain test cases");
    assert_eq!(
        actual_passes, expected_passes,
        "feature_test_extended.lua must report every test case as passing"
    );
    assert!(
        prints
            .iter()
            .any(|line| line.as_slice() == b"\n=== All extended tests passed! ==="),
        "feature_test_extended.lua must print its completion marker"
    );
}

/// The oracle an example is judged by, beyond the pass rules, read from its
/// marker lines.
enum Oracle {
    /// Unmarked: the output must match at least one reference.
    References,
    /// `-- DIFF: <reason>`: stdout must equal this transcript, and the output
    /// must match neither reference (a match means the marker is stale).
    Transcript(Vec<u8>),
}

/// The marker that spells one line of a DIFF example's expected stdout.
const EXPECT_MARKER: &str = "-- EXPECT:";

/// Reads the oracle of `source`.
///
/// Every DIFF marker needs a reason; whitespace is `str::trim_ascii`'s set,
/// the same one the `diff-marker-needs-reason` textlint rule in `brokkr.toml`
/// uses, which reports the same mistake before anything compiles.
///
/// The transcript is the file's `-- EXPECT:` lines, which must form one
/// contiguous run inside the leading comment header (the lines before the
/// first one that does not start with `--`, a block comment's `--[` ending
/// it too), so a marker-shaped line in a string or block comment is refused
/// rather than read. `-- EXPECT:` alone is an empty output line;
/// `-- EXPECT: ` drops exactly that one space and keeps the rest byte for
/// byte, trailing whitespace included, and is read once, never recursively.
/// Source lines end in LF or CRLF; the transcript joins its lines with LF
/// and ends in LF, so it cannot spell output without a final newline, nor
/// empty output. A DIFF file must have a transcript, and an unmarked file
/// may not: each example has exactly one oracle.
fn oracle(source: &str) -> Result<Oracle, String> {
    let lines: Vec<&str> = source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let header_len = lines
        .iter()
        .position(|line| !line.starts_with("--") || line.starts_with("--["))
        .unwrap_or(lines.len());

    let mut diverges = false;
    let mut without_reason = Vec::new();
    let mut expect_lines = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(reason) = line.strip_prefix("-- DIFF:") {
            diverges = true;
            if reason.trim_ascii().is_empty() {
                without_reason.push((index + 1).to_string());
            }
        }
        if line.trim_start().starts_with("-- EXPECT") {
            expect_lines.push(index);
        }
    }
    if !without_reason.is_empty() {
        return Err(format!(
            "DIFF markers need a reason (line {})",
            without_reason.join(", ")
        ));
    }

    let mut transcript = Vec::new();
    for (position, &index) in expect_lines.iter().enumerate() {
        let line_number = index + 1;
        if index >= header_len {
            return Err(format!(
                "line {line_number}: {EXPECT_MARKER} lines belong in the leading comment header"
            ));
        }
        if position > 0 && expect_lines[position - 1] + 1 != index {
            return Err(format!(
                "line {line_number}: {EXPECT_MARKER} lines must form one contiguous run"
            ));
        }
        let line = lines[index];
        let payload = if line == EXPECT_MARKER {
            ""
        } else if let Some(payload) = line
            .strip_prefix(EXPECT_MARKER)
            .and_then(|rest| rest.strip_prefix(' '))
        {
            payload
        } else {
            return Err(format!(
                "line {line_number}: an expected line is `{EXPECT_MARKER}` alone or \
                 `{EXPECT_MARKER} ` followed by the output line"
            ));
        };
        transcript.extend_from_slice(payload.as_bytes());
        transcript.push(b'\n');
    }

    match (diverges, expect_lines.is_empty()) {
        (true, false) => Ok(Oracle::Transcript(transcript)),
        (true, true) => Err(format!(
            "a DIFF example needs its expected stdout as {EXPECT_MARKER} lines, since no \
             reference can judge it"
        )),
        (false, false) => Err(format!(
            "{EXPECT_MARKER} lines are only for DIFF examples; an unmarked example is judged \
             by the references"
        )),
        (false, true) => Ok(Oracle::References),
    }
}

/// A DIFF example prints exactly its transcript, compared as bytes. This runs
/// in every build, the `hotpath` ones included: it is the example's only
/// oracle.
fn check_transcript(display: &str, oracle: &Oracle, stdout: &[u8]) -> Result<(), String> {
    match oracle {
        Oracle::Transcript(expected) if stdout != expected.as_slice() => Err(format!(
            "{display}: stdout differs from its {EXPECT_MARKER} transcript{}",
            first_difference("expected", stdout, expected)
        )),
        _ => Ok(()),
    }
}

/// The transcript format: one space dropped and the rest kept byte for byte,
/// a bare marker as an empty line, LF and CRLF source alike, a payload that
/// itself spells the marker read once, and every misplaced or malformed
/// marker refused.
#[test]
fn diff_transcripts_parse_exactly() {
    let transcript = |source: &str| match oracle(source) {
        Ok(Oracle::Transcript(bytes)) => String::from_utf8(bytes).expect("ASCII fixture"),
        Ok(Oracle::References) => panic!("expected a transcript for {source:?}"),
        Err(error) => panic!("expected a transcript for {source:?}: {error}"),
    };
    assert_eq!(
        transcript(
            "-- DIFF: r\n-- EXPECT: a: true \t\n-- EXPECT:\n-- EXPECT: -- EXPECT: b\nprint()\n"
        ),
        "a: true \t\n\n-- EXPECT: b\n"
    );
    assert_eq!(
        transcript("-- DIFF: r\r\n-- EXPECT: a\r\n-- EXPECT: b\r\n"),
        "a\nb\n"
    );
    assert!(matches!(oracle("print(1)\n"), Ok(Oracle::References)));

    let refused = |source: &str, needle: &str| match oracle(source) {
        Err(error) => assert!(error.contains(needle), "{source:?}: {error}"),
        Ok(_) => panic!("{source:?} should be refused"),
    };
    refused("-- DIFF: r\nprint(1)\n", "needs its expected stdout");
    refused("-- EXPECT: a\nprint(1)\n", "only for DIFF examples");
    refused("-- DIFF:\n-- EXPECT: a\n", "need a reason");
    refused("-- DIFF: r\n-- EXPECT:a\n", "alone or");
    refused(
        "-- DIFF: r\n-- EXPECT: a\n-- note\n-- EXPECT: b\n",
        "contiguous",
    );
    refused(
        "-- DIFF: r\n-- EXPECT: a\nlocal x = 1\n-- EXPECT: b\n",
        "leading comment header",
    );
    refused(
        "-- DIFF: r\n--[[\n-- EXPECT: a\n]]\n",
        "leading comment header",
    );
}

/// The manual comparison, `scripts/diff_test.py`, reads transcripts with its
/// own Python port of `oracle`; `scripts/test_manual_tools.py` runs it over
/// the same cases, so neither reader can drift from the other on them.
#[test]
fn shared_transcript_cases_read_alike_in_both_tools() {
    let cases = include_str!("../../../examples/tools/transcripts.toml")
        .parse::<toml::Table>()
        .expect("examples/tools/transcripts.toml is valid TOML");
    let section = |name: &str| {
        let table = cases[name].as_table().expect("each section is a table");
        assert!(!table.is_empty(), "no {name} cases");
        table
    };
    for (source, expected) in section("valid") {
        let expected = expected.as_str().expect("a transcript is a string");
        match oracle(source) {
            Ok(Oracle::Transcript(bytes)) => assert_eq!(bytes, expected.as_bytes(), "{source:?}"),
            Ok(Oracle::References) => panic!("expected a transcript for {source:?}"),
            Err(error) => panic!("expected a transcript for {source:?}: {error}"),
        }
    }
    for (name, source) in section("unmarked") {
        let source = source.as_str().expect("a source is a string");
        assert!(matches!(oracle(source), Ok(Oracle::References)), "{name}");
    }
    for (name, source) in section("invalid") {
        let source = source.as_str().expect("a source is a string");
        assert!(oracle(source).is_err(), "{name} should be refused");
    }
}

/// Runs one example through the CLI and through both references, and judges
/// it. `display` is its repository-relative path. Every process is started
/// only while the deadline has not passed.
fn check_example(display: &str, path: &Path, deadline: Deadline) -> Result<(), String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("{display}: could not read source: {error}"))?;
    let verdict = judge_example(display, path, deadline, &source);
    // Each interpreter opens the path independently. Diagnose a concurrent
    // edit even if it already caused a cost or transcript mismatch. An edit
    // reverted before this read is invisible to this check.
    let after =
        fs::read(path).map_err(|error| format!("{display}: could not reread source: {error}"))?;
    if after != source.as_bytes() {
        return Err(format!("{display}: source changed during the corpus run"));
    }
    verdict
}

fn judge_example(
    display: &str,
    path: &Path,
    deadline: Deadline,
    source: &str,
) -> Result<(), String> {
    let oracle = oracle(source).map_err(|error| format!("{display}: {error}"))?;

    // `capture` starts nothing once the deadline has passed. Without `--quiet`
    // the CLI reports `Cost used: N` on stderr, which the corpus cost golden
    // reads.
    let run = process::capture(
        process::limited_command().arg(path),
        OUTPUT_LIMIT_BYTES,
        deadline,
    )
    .map_err(|error| {
        format!(
            "{display}: dellingr (example deadline {}s): {error}",
            EXAMPLE_DEADLINE.as_secs()
        )
    })?;
    let cost = check_cli_run(display, &run)?;
    check_corpus_cost(display, source.as_bytes(), cost)?;
    check_transcript(display, &oracle, &run.stdout)?;
    check_bench_footer(display, source, &run.stdout)?;
    compare_with_references(path, display, &oracle, &run.stdout, deadline)
}

/// The example conventions for the CLI run: it exits 0 and writes nothing to
/// stderr but its one `Cost used: N` line, whose `N` is returned; no stdout
/// line ends in `: false`.
fn check_cli_run(display: &str, run: &process::Captured) -> Result<u64, String> {
    let status = match &run.end {
        End::Exited(status) => status,
        End::Cut(cut) => return Err(cut_failure(display, "dellingr", cut, run)),
    };
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    let cost = stderr
        .strip_prefix("Cost used: ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .map(str::parse::<u64>);
    if !status.success() {
        return Err(format!(
            "{display}: exit code {:?}\nstdout: {stdout}\nstderr: {stderr}",
            status.code()
        ));
    }
    let Some(Ok(cost)) = cost else {
        return Err(format!(
            "{display}: stderr should be exactly one `Cost used: N` line\nstdout: {stdout}\nstderr: {stderr}"
        ));
    };
    if stdout.lines().any(|line| line.ends_with(": false")) {
        return Err(format!(
            "{display}: test assertion failed\noutput: {stdout}"
        ));
    }
    Ok(cost)
}

/// An example whose code mentions `_bench` ends by printing that function's
/// result, and the CLI run printed that line last.
///
/// The print must be the file's last line and start at column one. No block,
/// comment or string can then still be open around it, so a run that reached
/// the end of the file executed it, and the run already made is the evidence:
/// executing the example again to look at its globals would double the
/// corpus's work outside the deadline that bounds the CLI run. Two evasions
/// are left open as too contrived to pay for: a name assembled so that
/// `_bench` never appears in the source, and an early return behind a forged
/// line.
fn check_bench_footer(display: &str, source: &str, stdout: &[u8]) -> Result<(), String> {
    let mentions_bench = source
        .lines()
        .any(|line| !line.trim_start().starts_with("--") && line.contains("_bench"));
    if !mentions_bench {
        return Ok(());
    }
    // The path below examples/, without `.lua`.
    let stem = display
        .split_once('/')
        .and_then(|(_, below)| below.strip_suffix(".lua"))
        .expect("listed examples are .lua files under examples/");
    let footer = format!("print(\"{stem}: \" .. tostring(_bench()) .. ");
    let printed = format!("{stem}: ");
    let ends_with_footer = source
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .is_some_and(|line| line.starts_with(&footer));
    let last_output = stdout
        .strip_suffix(b"\n")
        .and_then(|text| text.rsplit(|&byte| byte == b'\n').next())
        .unwrap_or_default();
    if ends_with_footer
        && last_output.starts_with(printed.as_bytes())
        && last_output.ends_with(b": true")
    {
        return Ok(());
    }
    Err(format!(
        "{display}: a _bench example must end with an unindented `{footer}...` line whose \
         output is the last line printed and ends in `: true`"
    ))
}

#[test]
fn bench_footer_must_be_the_live_last_line() {
    let check = |source: &str, stdout: &str| {
        check_bench_footer("examples/calls/probe.lua", source, stdout.as_bytes())
    };
    let define = "function _bench() return 7 end\n";
    let print = "print(\"calls/probe: \" .. tostring(_bench()) .. \": true\")\n";
    let output = "calls/probe: 7: true\n";
    check(&format!("{define}{print}"), output).expect("a live computed result passes");
    check(&format!("{define}{print}"), &format!("first\n{output}"))
        .expect("earlier output is allowed");
    check("-- like _bench elsewhere\nprint(1)\n", "1\n").expect("a comment defines nothing");

    for (source, stdout) in [
        // Dead, behind a constant line that prints the same text.
        (
            format!("{define}if false then\n{print}end\nprint('calls/probe: 7: true')\n"),
            output,
        ),
        (define.to_owned(), ""),
        ("_G[\"_bench\"] = print\n".to_owned(), ""),
        (format!("{define}{print}"), "calls/probe: 7: false\n"),
        (format!("{define}{print}"), "calls/other: 7: true\n"),
    ] {
        assert!(check(&source, stdout).is_err(), "{source:?}");
    }
}

/// The recorded corpus costs (`tests/common/corpus_cost_golden.rs` describes the
/// format and its verdicts).
const CORPUS_COST: &str = include_str!("../../fixtures/corpus_cost.txt");

fn corpus_cost_fixture() -> corpus_cost::Fixture {
    corpus_cost::parse(CORPUS_COST)
        .unwrap_or_else(|error| panic!("tests/fixtures/corpus_cost.txt: {error}"))
}

/// The corpus cost golden: the CLI's `cost_used` for an example matches the
/// row recorded for its source.
fn check_corpus_cost(display: &str, source: &[u8], cost: u64) -> Result<(), String> {
    corpus_cost_fixture().judge(
        COST_MODEL_VERSION,
        display,
        corpus_cost::source_digest(source),
        cost,
    )
}

/// The fixture has exactly one row per listed example, in list order, and is
/// in the form the regeneration tool writes, so a hand edit or a stale row
/// fails here rather than lingering.
#[test]
fn corpus_cost_fixture_rows_are_the_example_list() {
    let fixture = corpus_cost_fixture();
    let recorded: Vec<&str> = fixture.rows.iter().map(|row| row.path.as_str()).collect();
    let listed: Vec<&str> = examples::EXAMPLES
        .iter()
        .map(|example| example.relative)
        .collect();
    assert_eq!(
        recorded, listed,
        "tests/fixtures/corpus_cost.txt must list every example once, in list order; \
         regenerate it with `brokkr run --release regenerate_corpus_cost -- tests/fixtures/corpus_cost.txt`"
    );
    assert_eq!(
        corpus_cost::render(&fixture),
        CORPUS_COST,
        "tests/fixtures/corpus_cost.txt is not in the regeneration tool's form"
    );
}

/// The row comparison the regeneration tool applies to a released cost
/// model: a new cost for unchanged source under the same model is drift; a
/// changed source or a bumped model is not. (Whether the model is released is
/// `changelog_names_released_cost_models`'s subject.)
#[test]
fn corpus_cost_regeneration_refuses_unversioned_drift() {
    let fixture = corpus_cost_fixture();
    let row = &fixture.rows[0];
    let replacement = |cost_model, source, cost| corpus_cost::Fixture {
        cost_model,
        rows: vec![corpus_cost::Row {
            path: row.path.clone(),
            source,
            cost,
        }],
    };
    let model = fixture.cost_model;
    assert!(
        fixture
            .unversioned_changes(&replacement(model, row.source, row.cost))
            .is_empty()
    );
    assert_eq!(
        fixture
            .unversioned_changes(&replacement(model, row.source, row.cost + 1))
            .len(),
        1
    );
    assert!(
        fixture
            .unversioned_changes(&replacement(model, row.source ^ 1, row.cost + 1))
            .is_empty()
    );
    assert!(
        fixture
            .unversioned_changes(&replacement(model + 1, row.source, row.cost + 1))
            .is_empty()
    );
}

/// The regeneration tool reads which cost models are released from
/// CHANGELOG.md: the dated releases' declarations, never a section without
/// one, so a lost marker cannot unfreeze a released version.
#[test]
fn changelog_names_released_cost_models() {
    let changelog = include_str!("../../../CHANGELOG.md");
    let models = corpus_cost::changelog_cost_models(changelog)
        .expect("CHANGELOG.md declares its cost models");
    assert_eq!(models.unreleased, [COST_MODEL_VERSION]);
    assert_eq!(models.released, [9, 8, 8, 8, 5]);

    let shipped = "`COST_MODEL_VERSION` is 9 (was 8)";
    for (original, replacement) in [
        (shipped, "`COST_MODEL_VERSION` is 8oops"),
        (shipped, "`COST_MODEL_VERSION` is 9oops"),
        (shipped, "`COST_MODEL_VERSION` is 9.1"),
        (shipped, "`COST_MODEL_VERSION` is 8"),
        (shipped, "no declaration"),
        ("## [0.8.0]", "### [0.8.0]"),
        ("## [0.7.1]", "## [0.7.0]"),
        ("## [0.5.0]", "### [0.5.0]"),
        ("## [Unreleased]", "## [Unreleased]\n## [Unreleased]"),
        (
            "## [Unreleased]",
            "## [Unreleased]\n`COST_MODEL_VERSION` is 9.",
        ),
    ] {
        let edited = changelog.replacen(original, replacement, 1);
        assert!(
            changelog != edited,
            "missing changelog fragment {original:?}"
        );
        assert!(
            corpus_cost::changelog_cost_models(&edited).is_err(),
            "accepted {original:?} replaced with {replacement:?}"
        );
    }
}

/// The failure of a process whose capture was cut short.
fn cut_failure(display: &str, program: &str, cut: &Cut, run: &process::Captured) -> String {
    let output: String = [("stdout", &run.stdout), ("stderr", &run.stderr)]
        .into_iter()
        .filter(|(_, bytes)| !bytes.is_empty())
        .map(|(name, bytes)| format!("\n{name}: {}", String::from_utf8_lossy(bytes)))
        .collect();
    let deadline = EXAMPLE_DEADLINE.as_secs();
    match cut {
        Cut::OutputExceeded => format!(
            "{display}: {program}: stdout and stderr exceeded the combined output limit of {OUTPUT_LIMIT_BYTES} bytes"
        ),
        Cut::Unfinished => {
            format!(
                "{display}: {program} exit was not observed by the {deadline}s example deadline{output}"
            )
        }
        Cut::CaptureUnfinished(status) => format!(
            "{display}: {program} exited ({status}), but output capture was not confirmed complete \
             by the {deadline}s example deadline{output}"
        ),
    }
}

/// Compares the CLI's stdout with both references, run under the conditions
/// `process::reference_command` documents.
///
/// A reference matches when it exits 0, writes nothing to stderr and prints
/// exactly the CLI's stdout. The CLI has already passed with exit 0 and empty
/// stderr, so this compares everything both processes produced, stream by
/// stream. A reference that exits nonzero with an error message is ordinary
/// divergence (Lua 5.4 rejects a zero for-loop step that dellingr skips, for
/// instance). A reference that cannot be judged - it could not start, was
/// killed by a signal, overflowed its output or was cut by the deadline -
/// fails the example whatever the other reference did, so broken reference
/// infrastructure can neither validate a DIFF marker nor hide behind the
/// other reference's match.
///
/// Both references are accepted because dellingr is a Lua 5.2/5.4 hybrid
/// (the README's "Won't implement" list removes most of what separates the
/// two), and where they disagree, which one dellingr follows is a per-feature
/// decision rather than a global one. A file where both agree cannot hide a
/// regression, and a deliberate divergence is marked with `-- DIFF:`.
///
/// The references run live rather than being replaced by checked-in expected
/// output for every example. A per-example transcript would drop the
/// reference Luas from the gate's requirements and save repeating identical
/// reference runs in each corpus lane, but every changed example would need
/// its transcript refreshed through the references anyway, and the live run
/// keeps each check an actual comparison with reference Lua. Only DIFF
/// examples, which no reference can judge, carry a transcript (`Oracle`).
///
/// For a DIFF example any reference mismatch counts as divergence, including
/// one from an unrelated reference-only error, so a marker can outlive its
/// divergence unnoticed. That leaves a stale declaration, never a wrong
/// result: the example's transcript alone judges dellingr's output.
#[cfg(not(feature = "hotpath"))]
fn compare_with_references(
    path: &Path,
    display: &str,
    oracle: &Oracle,
    ours: &[u8],
    deadline: Deadline,
) -> Result<(), String> {
    let mut matched = Vec::new();
    let mut mismatches = Vec::new();
    for lua in ReferenceLua::ALL {
        let mut command =
            process::reference_command(lua, path).map_err(|error| format!("{display}: {error}"))?;
        // A start failure is usually a missing interpreter, so name the
        // executable. `capture` starts nothing once the deadline has passed.
        let run =
            process::capture(&mut command, OUTPUT_LIMIT_BYTES, deadline).map_err(|error| {
                format!(
                    "{display}: {} ({}, example deadline {}s, dellingr passed): {error}",
                    lua.label(),
                    lua.program(),
                    EXAMPLE_DEADLINE.as_secs()
                )
            })?;
        let status = match &run.end {
            End::Exited(status) => *status,
            End::Cut(cut) => return Err(cut_failure(display, lua.label(), cut, &run)),
        };
        let Some(code) = status.code() else {
            return Err(format!(
                "{display}: {} did not exit normally ({status})",
                lua.label()
            ));
        };
        if code == 0 && run.stderr.is_empty() && run.stdout == ours {
            matched.push(lua.label());
        } else {
            mismatches.push(describe_mismatch(lua.label(), code, &run, ours));
        }
    }
    match oracle {
        Oracle::References if matched.is_empty() => Err(format!(
            "{display}: output matches neither reference\n{}",
            mismatches.join("\n")
        )),
        Oracle::Transcript(_) if !matched.is_empty() => Err(format!(
            "{display}: stale DIFF marker; output matches {}",
            matched.join(" and ")
        )),
        _ => Ok(()),
    }
}

/// Without the comparison (see the module comment), the pass rules and a DIFF
/// example's transcript decide.
#[cfg(feature = "hotpath")]
fn compare_with_references(
    _path: &Path,
    _display: &str,
    _oracle: &Oracle,
    _ours: &[u8],
    _deadline: Deadline,
) -> Result<(), String> {
    Ok(())
}

/// How a reference's run differs from the CLI's: its exit code, its stderr
/// and the first stdout line that differs.
#[cfg(not(feature = "hotpath"))]
fn describe_mismatch(label: &str, code: i32, run: &process::Captured, ours: &[u8]) -> String {
    let mut text = format!("  {label}: exit code {code}");
    if !run.stderr.is_empty() {
        text.push_str(&format!(
            ", stderr: {}",
            String::from_utf8_lossy(&run.stderr).trim_end()
        ));
    }
    if run.stdout != ours {
        text.push_str(&first_difference(label, ours, &run.stdout));
    }
    text
}

/// The first stdout line at which `ours` (dellingr's) and `theirs` differ,
/// rendered for a failure message; bytes are decoded only for display.
fn first_difference(label: &str, ours: &[u8], theirs: &[u8]) -> String {
    let ours: Vec<&[u8]> = ours.split(|byte| *byte == b'\n').collect();
    let theirs: Vec<&[u8]> = theirs.split(|byte| *byte == b'\n').collect();
    let line = (0..ours.len().max(theirs.len()))
        .find(|&index| ours.get(index) != theirs.get(index))
        .unwrap_or(0);
    let show = |lines: &[&[u8]]| {
        lines.get(line).map_or_else(
            || "<end of output>".to_string(),
            |text| format!("{:?}", String::from_utf8_lossy(text)),
        )
    };
    format!(
        "\n    first difference at stdout line {}\n    dellingr: {}\n    {label}: {}",
        line + 1,
        show(&ours),
        show(&theirs)
    )
}

/// What decides which build a `[[check]]` entry tests: its features (as a
/// set), defaults, profile, test-target selection, environment, rustflags,
/// compilation target and feature unification as written. brokkr's `auto`
/// (an absent key) promotes a parallel sweep of the whole workspace to `workspace` under `brokkr check` but not under
/// `brokkr test` or `-p`, so only the same written mode builds the same thing
/// everywhere.
fn build_shape(check: &toml::Table) -> String {
    let mut features = check_list(check, "features").unwrap_or_default();
    features.sort_unstable();
    let unification = check
        .get("feature_unification")
        .and_then(toml::Value::as_str)
        .unwrap_or("auto");
    format!(
        "features {features:?}, unification {unification}, no_default_features {:?}, \
         profile {:?}, tests {:?}, lib_tests {:?}, env {:?}, rustflags {:?}, target {:?}",
        check
            .get("no_default_features")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        check.get("profile").and_then(toml::Value::as_str),
        check_list(check, "tests"),
        check.get("lib_tests").and_then(toml::Value::as_bool),
        check.get("env").map(ToString::to_string),
        check.get("rustflags").map(ToString::to_string),
        check.get("target").map(ToString::to_string),
    )
}

/// The tests a dev shape's parallel lane carries: the standalone corpus tests
/// and the numeric-loop budget sweeps (in-process compute, small memory; see
/// that module's doc).
fn parallel_lane_selectors() -> Vec<String> {
    let (_crate, numeric) = crate::runtime::numeric_loop_execution::MODULE
        .split_once("::")
        .expect("a module path starts with its crate");
    let mut selectors = vec![standalone_selector(), format!("{numeric}::")];
    selectors.sort_unstable();
    selectors
}

/// `brokkr check` runs the standalone tests once per feature shape, in a lane
/// of their own (see the module comment). Every sweep that runs the
/// integration crate without an `only` filter skips exactly the parallel-lane
/// selectors (`parallel_lane_selectors`); each such sweep has exactly one
/// sibling of the same build that runs only those selectors, in brokkr's
/// shared-process parallel lane, so the pair together runs the whole crate; a
/// build may also have a standalone lane without such a parent (the release
/// corpus), which runs the corpus selector alone, but never two lanes.
/// Only the dedicated numeric instrumentation sweep repeats numeric tests.
/// The selectors come from the modules' own paths, so renaming a module
/// fails here rather than moving its tests into the serial lane or out of
/// both. brokkr refuses a filter that selects no test, which covers either
/// family's expansion producing none.
#[test]
fn standalone_tests_run_in_one_parallel_lane_per_shape() {
    let selector = standalone_selector();
    let lane = parallel_lane_selectors();
    let numeric = lane
        .iter()
        .find(|candidate| **candidate != selector)
        .expect("the lane carries a selector beside the corpus")
        .clone();
    // Full names of the numeric module's tests, read from its source, so a
    // short filter that selects one of them by substring is caught as the
    // corpus names are.
    let numeric_source = include_str!("../runtime/numeric_loop_execution.rs");
    assert!(
        !numeric_source.contains("cfg_attr(")
            && numeric_source.matches("#[test").count()
                == numeric_source.matches("#[test]").count(),
        "the numeric-loop module registers tests only by a literal test attribute"
    );
    let numeric_tests: Vec<String> = numeric_source
        .split("#[test]")
        .skip(1)
        .map(|rest| {
            let name = rest
                .trim_start()
                .strip_prefix("fn ")
                .and_then(|name| Some(&name[..name.find('(')?]))
                .expect("each numeric-loop test attribute is directly followed by its fn");
            format!("{numeric}{name}")
        })
        .collect();
    assert!(
        !numeric_tests.is_empty(),
        "no tests found in the numeric-loop module source"
    );
    let sorted = |list: &[&str]| {
        let mut list: Vec<String> = list.iter().map(|item| (*item).to_owned()).collect();
        list.sort_unstable();
        list
    };
    let standalone_tests: Vec<String> = examples::EXAMPLES
        .iter()
        .map(|example| format!("{selector}{}", example.name))
        .collect();
    let config = support::brokkr_config();
    let checks = config
        .get("check")
        .and_then(toml::Value::as_array)
        .expect("brokkr.toml should list check shapes");

    let mut parents = Vec::new();
    let mut siblings = Vec::new();
    let mut instrumented = 0;
    for check in checks {
        let check = check
            .as_table()
            .expect("brokkr.toml [[check]] entries are tables");
        let name = check
            .get("name")
            .and_then(toml::Value::as_str)
            .expect("brokkr.toml [[check]] entries have names");
        match name {
            "default" | "default-corpus" => {
                require_build(check, "dev", &["bench-harness"]);
            }
            "snapshot" | "snapshot-corpus" => {
                require_build(check, "dev", &["bench-harness", "snapshot"]);
            }
            "release-corpus" => require_build(check, "release", &[]),
            _ => {}
        }
        let skip = check_list(check, "skip").unwrap_or_default();
        let only = check_list(check, "only");
        let doc_only = check.get("doc_only").and_then(toml::Value::as_bool) == Some(true);
        // Without `tests`, an entry runs every harness, unless `lib_tests`
        // narrows it to the library's.
        let runs_integration = !doc_only
            && match check_list(check, "tests") {
                Some(tests) => tests.contains(&"integration"),
                None => check.get("lib_tests").and_then(toml::Value::as_bool) != Some(true),
            };

        // The instrumented differential repeats only the numeric sweeps.
        // It has no serial parent and must never select the corpus.
        if name == "numeric-paths" {
            instrumented += 1;
            assert!(runs_integration && skip.is_empty());
            assert_eq!(only.as_deref(), Some([numeric.as_str()].as_slice()));
            assert!(check.get("parallel").is_some_and(toml::Value::is_table));
            continue;
        }

        if let Some(only) = only.as_deref()
            && only.contains(&selector.as_str())
        {
            let only = sorted(only);
            assert!(
                only == lane || only == [selector.clone()],
                "[[check]] {name} runs the standalone tests and must select exactly \
                 {lane:?} or the corpus selector alone, not {only:?}"
            );
            assert!(
                runs_integration,
                "[[check]] {name} selects the standalone tests but does not run the integration crate"
            );
            assert!(
                check.get("parallel").is_some_and(toml::Value::is_table),
                "[[check]] {name} runs the standalone tests and needs `parallel = {{}}`"
            );
            assert!(
                check
                    .get("harness")
                    .is_none_or(|harness| harness.as_str() == Some("libtest")),
                "[[check]] {name} must run the standalone tests in the shared-process libtest lane"
            );
            assert!(
                skip.is_empty(),
                "[[check]] {name} runs the standalone tests and skips nothing"
            );
            assert!(
                check
                    .get("feature_unification")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|mode| mode != "auto"),
                "[[check]] {name} must pin feature_unification, as its main sweep does: under \
                 auto, brokkr check promotes the parallel lane to workspace unification"
            );
            siblings.push((name, build_shape(check), only));
            continue;
        }
        let selects_standalone = |filter: &str| {
            standalone_tests
                .iter()
                .any(|test| test.contains(filter) || filter.contains(selector.as_str()))
                || numeric_tests
                    .iter()
                    .any(|test| test.contains(filter) || filter.contains(numeric.as_str()))
        };
        if runs_integration && only.is_none() {
            assert!(
                sorted(&skip) == lane,
                "[[check]] {name} runs the integration crate and must skip exactly {lane:?}, \
                 which its parallel sibling runs, not {skip:?}"
            );
            // The rest of the crate, at-cap memory tests included, runs one
            // test at a time in one process.
            assert!(
                check.get("parallel").is_none()
                    && check
                        .get("harness")
                        .is_none_or(|harness| harness.as_str() == Some("libtest")),
                "[[check]] {name} runs the integration crate and must stay in the serial libtest lane"
            );
            parents.push((name, build_shape(check)));
        } else {
            assert!(
                !skip.iter().any(|filter| selects_standalone(filter)),
                "[[check]] {name} names the standalone tests in skip"
            );
        }
        if runs_integration && let Some(only) = &only {
            assert!(
                !only.iter().any(|filter| selects_standalone(filter)),
                "[[check]] {name} selects standalone tests; only their own lanes may"
            );
        }
    }

    // The pairs that must exist, so deleting a whole pair (or the release
    // corpus lane) fails here rather than passing a check of what is left.
    assert_eq!(instrumented, 1, "numeric-paths differential lane");
    let mut parent_names: Vec<&str> = parents.iter().map(|(name, _)| *name).collect();
    parent_names.sort_unstable();
    assert_eq!(
        parent_names,
        ["default", "snapshot"],
        "the serial integration sweeps"
    );
    let mut sibling_names: Vec<&str> = siblings.iter().map(|(name, _, _)| *name).collect();
    sibling_names.sort_unstable();
    assert_eq!(
        sibling_names,
        ["default-corpus", "release-corpus", "snapshot-corpus"],
        "the parallel-lane sweeps"
    );
    let profiles = config
        .get("test")
        .and_then(|test| test.get("profiles"))
        .and_then(toml::Value::as_table);
    // A profile's key, as brokkr resolves it through `extends` (child wins).
    let resolved = |profile: &str, key: &str| -> Option<toml::Value> {
        let profiles = profiles?;
        let mut current = profile.to_owned();
        let mut seen = Vec::new();
        loop {
            let settings = profiles.get(&current)?.as_table()?;
            if let Some(value) = settings.get(key) {
                return Some(value.clone());
            }
            seen.push(current.clone());
            current = settings.get("extends")?.as_str()?.to_owned();
            if seen.contains(&current) {
                return None;
            }
        }
    };
    for profile in profiles.into_iter().flat_map(toml::Table::keys) {
        let sweeps_value = resolved(profile, "sweeps");
        let sweeps = sweeps_value
            .as_ref()
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .collect::<Vec<_>>();
        let threads = resolved(profile, "test_threads").and_then(|value| value.as_integer());
        assert!(
            threads.is_none_or(|threads| threads == 1)
                || !parents.iter().any(|(parent, _)| sweeps.contains(parent)),
            "profile {profile} runs a serial integration sweep with test_threads {threads:?}"
        );
    }
    for (parent, shape) in &parents {
        let matching: Vec<&str> = siblings
            .iter()
            .filter(|(_, sibling_shape, _)| sibling_shape == shape)
            .map(|(name, _, _)| *name)
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "[[check]] {parent} ({shape}) needs exactly one standalone sibling of the same build, found {matching:?}"
        );
    }
    // A build with no full serial sweep (the release corpus) still gets one
    // standalone lane at most, so no build runs the corpus twice. A sibling
    // with a parent runs exactly what the parent skips; one without runs the
    // corpus alone, since nothing else of that build is partitioned.
    for (sibling, shape, only) in &siblings {
        let parent_count = parents
            .iter()
            .filter(|(_, parent_shape)| parent_shape == shape)
            .count();
        assert!(
            parent_count <= 1,
            "standalone sweep {sibling} ({shape}) has more than one sweep of the same build that skips it"
        );
        if parent_count == 1 {
            assert_eq!(
                only, &lane,
                "standalone sweep {sibling} must run exactly what its serial parent skips"
            );
        } else {
            assert_eq!(
                only,
                std::slice::from_ref(&selector),
                "standalone sweep {sibling} has no serial parent and runs the corpus alone"
            );
        }
        assert_eq!(
            siblings
                .iter()
                .filter(|(_, other_shape, _)| other_shape == shape)
                .count(),
            1,
            "standalone sweep {sibling} ({shape}) shares its build with another standalone sweep"
        );
    }
}
