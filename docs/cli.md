# CLI

```
dellingr [--limit N] [--analyze] [--dump-bytecode] [--quiet] [--help] [--] <file.lua | ->
```

Short forms: `-l`, `-a`, `-q`, `-h`. `--dump-bytecode` has none.

`--dump-bytecode` compiles the script and prints its bytecode listing
(`Program::disassemble`) without executing it, so it prints no cost summary.
The listing is the finalized bytecode that would run: each function (`main`,
then nested functions as `main/0`, `main/0/1`, ... by `Closure` index) with
its literal pools, cache-slot counts and one line per instruction (pc, source
line, opcode and operands, plus annotations naming literals, cache slots and
jump targets). Names and strings are quoted with byte escapes. The format is
diagnostic and may change between versions.

## Output streams

- stdout carries script output (`print`), the `--analyze` report and the
  `--dump-bytecode` listing. The CLI formats both reports directly to stdout.
  On files and pipes, `print` preserves even invalid UTF-8 bytes and appends
  a newline.
- stderr: the `Cost used: N` summary, the `--analyze` caveat and all errors.
  `--quiet` suppresses the cost summary. Error text is diagnostic and
  renders invalid UTF-8 (in an error value or a chunk name) as U+FFFD; the
  library hands hosts the exact bytes.

On Windows, Rust treats attached console input and output as Unicode.
Use a script file or redirected stdin for arbitrary source bytes and
redirect stdout to a file or pipe to preserve arbitrary output bytes.

If a CLI stdout write for help, `--analyze`, `--dump-bytecode` or script `print()` encounters a
closed pipe, the CLI stops quietly with status 0. Library users of
`DefaultCallbacks` get nonpanicking writes; that infallible callback ignores
write errors. Other stdout write failures are reported immediately with
status 1. If one happens during script `print()`, the callback exits before
the script finishes and before the cost summary can be printed. Stderr write
failures do not panic; the command retains its normal result.

The `--analyze` report is the `Display` of `Program::analyze_cost`, always
under the default cost model, which its `Cost model:` line names
(`docs/budget.md`, "Static analysis", describes the report). The warning uses
`CostAnalysis::caveat()` and the shared `cli::ANALYSIS_WARNING_PREFIX`.
Library hosts can use the same caveat when presenting an analysis.

## Arguments

- `--` ends option parsing. A script whose name starts with `-` can be run as
  `dellingr -- -name.lua`.
- When parsed as an option, `--help` or `-h` prints help immediately, skipping
  later arguments and the final checks for conflicting options and input.
  Earlier argument errors still fail. The test harness also has a private
  snapshot feature probe that runs only as the sole argument.
- Execution, analysis and disassembly each require exactly one input.
  `-` reads the script from stdin, as in
  reference Lua, also after `--`; a file named `-` is run as `dellingr ./-`.
  A script read from stdin is named `stdin` in error messages and
  `--dump-bytecode` output. A script file is named by its path exactly as
  given, as the path's OS-encoded bytes (`OsStr::as_encoded_bytes`): the
  path's own bytes on Unix, so a non-UTF-8 path keeps its exact name;
  another platform's encoding (WTF-8 on Windows) elsewhere. Error text on
  stderr renders a non-UTF-8 name with U+FFFD.
- Lua source need not be valid UTF-8. String literals keep the bytes they contain.
- The CLI passes at most `MAX_SOURCE_BYTES + 1` bytes from either input to
  `Program::compile`. The extra byte triggers the usual source-size error
  before tokenising. The CLI exits 1 without a cost summary. Buffered stdin
  can read ahead beyond this bound, advancing a shared descriptor further.
- A leading `#` shebang line is not stripped. It is parsed as Lua source and
  rejected at the `#`, unlike `lua script.lua`.
- `--limit` takes a signed 64-bit integer and cannot be combined with
  `--analyze` or `--dump-bytecode`.
- `--analyze` and `--dump-bytecode` cannot be combined. `--quiet` is accepted
  with either and has nothing to suppress.
- Unknown options are errors.

## Exit status

Bad arguments, unreadable files, compilation errors, runtime errors and budget
exhaustion exit 1. Compilation errors are reported before execution and do not
produce a cost summary. After the VM call returns, the cost summary is still
attempted before an execution error is reported. A non-pipe stdout write
failure during script output exits from the callback immediately, before the
VM call returns, so it does not produce a cost summary. A closed stdout pipe
during CLI output exits quietly with status 0. The CLI's handled exit paths
use 0 or 1, never 124, which `timeout(1)` uses for a timeout. Unhandled panics
and process aborts can produce other statuses. The CLI is a development tool;
hosts embed the library and see typed errors through the API.
