// hotpath through 0.14 installed CountingAllocator internally under
// hotpath-alloc; from 0.16 onward it is a plain generic type the consumer must
// declare as #[global_allocator] themselves - the crate no longer wires it up
// on its own. Without this, hotpath-alloc builds fall back to the system
// allocator and track_alloc/track_dealloc never fire, so every function
// silently reports 0 bytes.
#[cfg(feature = "hotpath-alloc")]
#[global_allocator]
static ALLOC: hotpath::CountingAllocator = hotpath::CountingAllocator::new();

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs;
use std::io::{self, Read, Write};
use std::panic::resume_unwind;
use std::process::exit;

use dellingr::cli::ANALYSIS_WARNING_PREFIX;
use dellingr::{ArgCount, CostAnalysis, HostCallbacks, Program, RetCount, State};

const ERROR_PREFIX: &str = "Error: ";
const COST_USED_PREFIX: &str = "Cost used: ";
// Twice the documented dev envelope and four times the release envelope.
const CLI_STACK_SIZE: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
enum OptionKind {
    Limit,
    Analyze,
    DumpBytecode,
    Quiet,
    Help,
}

struct OptionSpec {
    short: Option<&'static str>,
    long: &'static str,
    value: Option<&'static str>,
    description: &'static str,
    kind: OptionKind,
}

const OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        short: Some("-l"),
        long: "--limit",
        value: Some("N"),
        description: "Set cost budget limit",
        kind: OptionKind::Limit,
    },
    OptionSpec {
        short: Some("-a"),
        long: "--analyze",
        value: None,
        description: "Analyze cost without executing",
        kind: OptionKind::Analyze,
    },
    OptionSpec {
        short: None,
        long: "--dump-bytecode",
        value: None,
        description: "Print the compiled bytecode without executing",
        kind: OptionKind::DumpBytecode,
    },
    OptionSpec {
        short: Some("-q"),
        long: "--quiet",
        value: None,
        description: "Suppress cost summary output",
        kind: OptionKind::Quiet,
    },
    OptionSpec {
        short: Some("-h"),
        long: "--help",
        value: None,
        description: "Show this help message",
        kind: OptionKind::Help,
    },
];

/// Where the script comes from. `-` names stdin, as in reference Lua, even
/// after `--`; a file literally named `-` is reachable as `./-`.
enum Input {
    Stdin,
    File(OsString),
}

impl Input {
    fn from_arg(arg: OsString) -> Self {
        if arg == OsStr::new("-") {
            Self::Stdin
        } else {
            Self::File(arg)
        }
    }

    /// The chunk name that tracebacks and `print` locations show: `stdin`, or
    /// the path exactly as given, as its OS-encoded bytes
    /// (`OsStr::as_encoded_bytes`). On Unix those are the path's own bytes,
    /// so a non-UTF-8 path is named exactly; elsewhere they are the
    /// platform's encoding (WTF-8 on Windows), which is UTF-8 for any path
    /// that is valid Unicode.
    fn chunk_name(&self) -> &[u8] {
        match self {
            Self::Stdin => b"stdin",
            Self::File(path) => path.as_encoded_bytes(),
        }
    }

    /// The script's bytes. Lua source is bytes, so no encoding is required.
    fn read(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Stdin => {
                read_source(io::stdin().lock()).map_err(|error| format!("reading stdin: {error}"))
            }
            Self::File(path) => {
                let file = fs::File::open(path)
                    .map_err(|error| format!("reading {}: {error}", path.display()))?;
                read_source(file).map_err(|error| format!("reading {}: {error}", path.display()))
            }
        }
    }
}

fn read_source(reader: impl Read) -> io::Result<Vec<u8>> {
    // Bound the bytes handed to the compiler. StdinLock can read ahead
    // into its own buffer underneath Take.
    let read_limit = u64::try_from(dellingr::limits::MAX_SOURCE_BYTES + 1)
        .map_err(|_| io::Error::other("the source size limit does not fit in u64"))?;
    let mut source = Vec::new();
    reader.take(read_limit).read_to_end(&mut source)?;
    Ok(source)
}

struct CliArgs {
    input: Input,
    limit: Option<i64>,
    analyze: bool,
    dump_bytecode: bool,
    quiet: bool,
}

fn usage_line() -> String {
    let options = OPTIONS
        .iter()
        .map(|option| {
            let value = option
                .value
                .map_or_else(String::new, |value| format!(" {value}"));
            format!("[{}{value}]", option.long)
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("Usage: dellingr {options} [--] <file.lua | ->")
}

fn help_text() -> String {
    let options = OPTIONS
        .iter()
        .map(|option| {
            let short = option
                .short
                .map_or_else(String::new, |short| format!("{short}, "));
            let value = option
                .value
                .map_or_else(String::new, |value| format!(" {value}"));
            format!("  {short}{}{value}\t{}", option.long, option.description)
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("{}\n\nOptions:\n{options}\n", usage_line())
}

fn find_option(arg: &OsStr) -> Option<&'static OptionSpec> {
    OPTIONS.iter().find(|option| {
        arg == OsStr::new(option.long) || option.short.is_some_and(|short| arg == OsStr::new(short))
    })
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<CliArgs>, String> {
    let mut args = args.into_iter();
    let mut filename = None;
    let mut limit = None;
    let mut analyze = false;
    let mut dump_bytecode = false;
    let mut quiet = false;
    let mut options_ended = false;

    while let Some(arg) = args.next() {
        if !options_ended && arg == OsStr::new("--") {
            options_ended = true;
            continue;
        }

        if !options_ended {
            if let Some(option) = find_option(&arg) {
                match option.kind {
                    OptionKind::Limit => {
                        let value = args
                            .next()
                            .ok_or_else(|| "--limit requires a value".to_owned())?;
                        let value_text = value.to_str().ok_or_else(|| {
                            format!(
                                "invalid --limit value '{}': expected a signed 64-bit integer",
                                value.to_string_lossy()
                            )
                        })?;
                        limit = Some(value_text.parse::<i64>().map_err(|_| {
                            format!(
                                "invalid --limit value '{value_text}': expected a signed 64-bit integer"
                            )
                        })?);
                    }
                    OptionKind::Analyze => analyze = true,
                    OptionKind::DumpBytecode => dump_bytecode = true,
                    OptionKind::Quiet => quiet = true,
                    OptionKind::Help => return Ok(None),
                }
                continue;
            }

            // A lone `-` is the stdin input, not an option.
            if arg != OsStr::new("-") && arg.to_string_lossy().starts_with('-') {
                return Err(format!("unknown option '{}'", arg.to_string_lossy()));
            }
        }

        if filename.is_some() {
            return Err(format!(
                "only one input file may be specified (received '{}')",
                arg.to_string_lossy()
            ));
        }
        filename = Some(arg);
    }

    if analyze && limit.is_some() {
        return Err("--limit cannot be used with --analyze".to_owned());
    }
    if dump_bytecode && limit.is_some() {
        return Err("--limit cannot be used with --dump-bytecode".to_owned());
    }
    if dump_bytecode && analyze {
        return Err("--analyze cannot be used with --dump-bytecode".to_owned());
    }

    let filename = filename.ok_or_else(|| "an input file is required".to_owned())?;
    Ok(Some(CliArgs {
        input: Input::from_arg(filename),
        limit,
        analyze,
        dump_bytecode,
        quiet,
    }))
}

// The CLI's handled input, parse and runtime failures exit 1. A broken stdout
// pipe exits quietly with status 0 because there is no reader for additional
// output. Unhandled panics and process aborts are outside this exit policy.
fn report_error(error: impl Display) -> ! {
    write_stderr(&format!("{ERROR_PREFIX}{error}\n"));
    exit(1);
}

fn report_usage_error(error: &str) -> ! {
    write_stderr(&format!("{ERROR_PREFIX}{error}\n{}\n", usage_line()));
    exit(1);
}

// Stream reports so a failed write stops even a large listing mid-format.
fn write_stdout<T: Display + ?Sized>(stdout: &mut impl Write, output: &T) -> io::Result<()> {
    write!(stdout, "{output}")?;
    stdout.flush()
}

#[expect(
    clippy::disallowed_methods,
    reason = "The CLI is the host process; printing is its job."
)]
fn write_stdout_or_exit<T: Display + ?Sized>(output: &T) {
    // Stdout flushes at every newline, which would make a listing one write
    // per line.
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    if let Err(error) = write_stdout(&mut stdout, output) {
        exit_for_stdout_error(&error);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "The CLI is the host process; printing the script's output is its job."
)]
fn write_stdout_line_or_exit(line: &[u8]) {
    let mut stdout = io::stdout().lock();
    if let Err(error) = stdout
        .write_all(line)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
    {
        exit_for_stdout_error(&error);
    }
}

fn exit_for_stdout_error(error: &io::Error) -> ! {
    if error.kind() == io::ErrorKind::BrokenPipe {
        exit(0);
    }
    // In on_print this exits before State::call returns, so main cannot print
    // the cost summary after a failed script-output write.
    report_error(format!("writing stdout: {error}"));
}

/// Writes diagnostics to stderr. A failure here is deliberately discarded:
/// stderr is the last channel the CLI has, so there is nowhere to report it.
#[expect(
    clippy::disallowed_methods,
    reason = "The CLI is the host process; writing its diagnostics is its job."
)]
fn write_stderr(output: &str) {
    let mut stderr = io::stderr().lock();
    drop(
        stderr
            .write_all(output.as_bytes())
            .and_then(|()| stderr.flush()),
    );
}

struct CliCallbacks;

impl HostCallbacks for CliCallbacks {
    /// Pass the original bytes to stdout. Windows consoles interpret them as UTF-8.
    fn on_print(&mut self, _source: Option<&[u8]>, _line: u32, message: &[u8]) {
        write_stdout_line_or_exit(message);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "The CLI is the host process, so reading its own command line is the point; the ban on process arguments guards the library."
)]
fn main() {
    // Internal harness handshake, deliberately absent from user help. Keep the
    // response limited to the feature that changes the ordinary CLI semantics.
    if env::args_os()
        .skip(1)
        .eq([OsString::from("--internal-snapshot-shape")])
    {
        write_stdout_or_exit(if cfg!(feature = "snapshot") {
            "snapshot=1\n"
        } else {
            "snapshot=0\n"
        });
        return;
    }
    let args = match parse_args(env::args_os().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            write_stdout_or_exit(&help_text());
            return;
        }
        Err(error) => report_usage_error(&error),
    };

    let worker = std::thread::Builder::new()
        .stack_size(CLI_STACK_SIZE)
        .spawn(move || dellingr::native_call!("main->run_cli", run_cli(&args)))
        .unwrap_or_else(|error| report_error(format!("starting CLI worker thread: {error}")));
    if let Err(payload) = worker.join() {
        resume_unwind(payload);
    }
}

fn run_cli(args: &CliArgs) {
    let source = match args.input.read() {
        Ok(source) => source,
        Err(error) => report_error(error),
    };

    let program = match Program::compile(&source, Some(args.input.chunk_name())) {
        Ok(program) => program,
        Err(error) => report_error(format!("compiling source: {error}")),
    };

    if args.analyze {
        write_stdout_or_exit(&program.analyze_cost());
        write_stderr(&format!(
            "{ANALYSIS_WARNING_PREFIX}{}\n",
            CostAnalysis::caveat()
        ));
        return;
    }

    if args.dump_bytecode {
        write_stdout_or_exit(&program.disassemble());
        return;
    }

    let mut state = State::builder().callbacks(Box::new(CliCallbacks)).build();
    if let Some(limit) = args.limit {
        state
            .set_cost_budget(limit)
            .expect("the CLI State is metered, so a budget is accepted");
    }

    let result = state.load(&program).and_then(|()| {
        dellingr::native_call!(
            "run_cli->call",
            state.call(ArgCount::Fixed(0), RetCount::Fixed(0))
        )
    });

    if !args.quiet {
        write_stderr(&format!("{COST_USED_PREFIX}{}\n", state.cost_used()));
    }

    if let Err(error) = result {
        report_error(error);
    }
}

// Argument parsing takes an `OsString` iterator, so every path-shaped case is
// tested here with nothing on disk. End-to-end CLI tests feed Lua source on
// stdin instead of writing script files.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_output_stops_formatting_the_report() {
        let report = std::fmt::from_fn(|f| {
            f.write_str("first line\n")?;
            panic!("formatting continued after the writer ran out of space");
        });
        let mut empty: &mut [u8] = &mut [];
        let error = write_stdout(&mut empty, &report).expect_err("the writer has no capacity");
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
    }

    fn parse(args: &[&str]) -> Result<Option<CliArgs>, String> {
        parse_args(args.iter().map(OsString::from))
    }

    fn parsed(args: &[&str]) -> CliArgs {
        parse(args)
            .expect("arguments should parse")
            .expect("arguments should not ask for help")
    }

    fn parse_error(args: &[&str]) -> String {
        match parse(args) {
            Err(error) => error,
            Ok(_) => panic!("{args:?} should be rejected"),
        }
    }

    fn file_name(args: &CliArgs) -> &OsStr {
        match &args.input {
            Input::File(path) => path,
            Input::Stdin => panic!("expected a file input"),
        }
    }

    #[test]
    fn rejects_multiple_script_paths_instead_of_running_the_last() {
        let error = parse_error(&["first.lua", "second.lua"]);
        assert!(error.contains("only one input file"), "{error}");
        assert!(error.contains("second.lua"), "{error}");
    }

    #[test]
    fn terminator_allows_dash_paths() {
        let error = parse_error(&["-script.lua"]);
        assert!(error.contains("unknown option"), "{error}");

        let with_terminator = parsed(&["--", "-script.lua"]);
        assert_eq!(file_name(&with_terminator), OsStr::new("-script.lua"));
        assert_eq!(with_terminator.input.chunk_name(), b"-script.lua");
    }

    #[test]
    fn a_lone_dash_is_stdin_even_after_the_terminator() {
        for args in [["-"].as_slice(), ["--", "-"].as_slice()] {
            let parsed = parsed(args);
            assert!(matches!(parsed.input, Input::Stdin), "{args:?}");
            assert_eq!(parsed.input.chunk_name(), b"stdin");
        }
        // A file literally named `-` is reachable as `./-`.
        let dash_file = parsed(&["./-"]);
        assert_eq!(file_name(&dash_file), OsStr::new("./-"));
    }

    #[test]
    fn a_missing_input_is_reported() {
        assert_eq!(parse_error(&[]), "an input file is required");
        assert_eq!(parse_error(&["--quiet"]), "an input file is required");
    }

    #[test]
    fn a_missing_file_is_a_read_error_that_names_the_path() {
        let args = parsed(&["no-such-directory/missing.lua"]);
        let error = args
            .input
            .read()
            .expect_err("a path that does not exist cannot be read");
        assert!(
            error.starts_with("reading no-such-directory/missing.lua: "),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_script_paths_keep_their_exact_bytes_as_the_chunk_name() {
        use std::os::unix::ffi::OsStringExt;

        let path = OsString::from_vec(b"script-\xff.lua".to_vec());
        let parsed = parse_args([path.clone()])
            .expect("a non-UTF-8 path should parse")
            .expect("a path is not a request for help");
        assert_eq!(file_name(&parsed), path.as_os_str());
        // The chunk name is the path's exact bytes; only diagnostics render
        // it lossily.
        assert_eq!(parsed.input.chunk_name(), b"script-\xff.lua");
    }
}
