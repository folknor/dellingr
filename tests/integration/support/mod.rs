//! Helpers shared by the suites of this crate.
//!
//! The files under `tests/common/` are also compiled by another target (the
//! native-stack test, the release libm symbol test, the library's unit tests,
//! the golden-regeneration example), so they stay self-contained and are
//! included by path, here or by the suite that uses them.

#[path = "../../common/corpus_cost_golden.rs"]
pub(crate) mod corpus_cost_golden;
#[path = "../../common/error_boundary_cases.rs"]
pub(crate) mod error_boundary_cases;
mod lua;
pub(crate) mod process;
mod recorder;
#[cfg(feature = "snapshot")]
#[path = "../../common/save_golden_program.rs"]
pub(crate) mod save_golden_program;
#[path = "../../common/stack.rs"]
pub(crate) mod stack;

pub(crate) use lua::*;
pub(crate) use recorder::Recorder;

/// The example corpus, from the checked-in list `tests/common/examples.rs`
/// (which the library's unit tests read too). Suites that run every example
/// in one test iterate `EXAMPLES`; a suite with one test per example expands
/// the list with its own `examples!` macro.
pub(crate) mod examples {
    /// A listed example.
    pub(crate) struct Example {
        /// The test name the list gives it.
        pub(crate) name: &'static str,
        /// Its repository-relative path, which is also its chunk name.
        pub(crate) relative: &'static str,
        /// Its source path.
        pub(crate) path: &'static str,
    }

    macro_rules! examples {
        ($($name:ident: $path:literal,)*) => {
            /// Every listed example, in list order.
            pub(crate) const EXAMPLES: &[Example] = &[$(Example {
                name: stringify!($name),
                relative: $path,
                path: concat!(env!("CARGO_MANIFEST_DIR"), "/", $path),
            },)*];
        };
    }

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/common/examples.rs"
    ));

    /// The listed example at a repository-relative path.
    pub(crate) fn find(relative: &str) -> &'static Example {
        EXAMPLES
            .iter()
            .find(|example| example.relative == relative)
            .unwrap_or_else(|| panic!("{relative} is not in tests/common/examples.rs"))
    }
}

/// The `dellingr` binary Cargo built for this test run. Tests must use this
/// rather than a `target/` path, which may hold a stale binary from another
/// profile, checkout or commit. Cargo's uplifted path can also be overwritten
/// by another feature build, so refuse a mismatched snapshot shape here. The
/// probe runs once per test process, under its own deadline, and its verdict
/// is kept: concurrent corpus tests waiting on it all see the same failure at
/// once instead of each re-running a probe that hung.
pub(crate) fn dellingr_bin() -> &'static str {
    // Only the snapshot bit is checked, so a matching revision or profile
    // is not guaranteed. Later spawns and dev symbol reads reopen the path.
    // We assume no concurrent build replaces it during the run. Probing
    // again would still leave a gap before each open.
    // process-global: a write-once record of the shape probe's verdict.
    static PROBED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    let binary = env!("CARGO_BIN_EXE_dellingr");
    if let Err(failure) = PROBED.get_or_init(|| process::probe_snapshot_shape(binary)) {
        panic!("{failure}");
    }
    binary
}

/// The repository's `brokkr.toml`, parsed. Suites that check workload
/// registrations or check shapes read it through this one loader.
pub(crate) fn brokkr_config() -> toml::Table {
    config_file("brokkr.toml")
}

/// The benchmark config `brokkr.toml` includes: the `[bench.*]` tables and
/// the pinned `[data.workloads.*]` files they bind.
pub(crate) fn bench_config() -> toml::Table {
    config_file("brokkr.d/bench.toml")
}

fn config_file(relative: &str) -> toml::Table {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    // A whole document parses as a `Table`; `Value` parses a single TOML value.
    source
        .parse::<toml::Table>()
        .unwrap_or_else(|error| panic!("{relative} is not valid TOML: {error}"))
}

/// Run `check` over `items` on scoped worker threads, at most `max_workers`
/// and never more than the available parallelism or the item count, and
/// return every failure in item order, so the report does not depend on
/// scheduling.
pub(crate) fn parallel_failures<T: Sync>(
    items: &[T],
    max_workers: usize,
    check: impl Fn(&T) -> Option<String> + Sync,
) -> Vec<String> {
    parallel_map(items, max_workers, check)
        .into_iter()
        .flatten()
        .collect()
}

/// Run `map` over `items` on scoped worker threads, at most `max_workers`
/// and never more than the available parallelism or the item count, and
/// return the results in item order, so a report does not depend on
/// scheduling.
pub(crate) fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    max_workers: usize,
    map: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    assert!(
        max_workers > 0,
        "parallel checks require a positive worker limit"
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "The harness sizes workers to the host; results remain in item order."
    )]
    let available =
        std::thread::available_parallelism().map_or(max_workers, std::num::NonZeroUsize::get);
    let workers = available.min(max_workers).min(items.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let handles = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(index) else { break };
                        local.push((index, map(item)));
                    }
                    local
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("worker thread panicked"))
            .collect()
    });
    assert_eq!(results.len(), items.len(), "one result per input");
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[test]
#[should_panic(expected = "parallel checks require a positive worker limit")]
fn zero_workers_cannot_silently_pass_a_failing_check() {
    let failures = parallel_failures(&[1], 0, |_| Some("failed".to_string()));
    assert_eq!(failures.len(), 1);
}

#[test]
fn parallel_checks_preserve_cardinality_and_order() {
    let items = [4, 1, 4, 3];
    for workers in [1, 2, 8] {
        assert_eq!(parallel_map(&items, workers, |&item| item), items);
        assert!(parallel_map(&items[..0], workers, |&item| item).is_empty());
        let failures = parallel_failures(&items, workers, |item| {
            (item % 2 != 0).then(|| item.to_string())
        });
        assert_eq!(failures, ["1", "3"]);
    }
}
