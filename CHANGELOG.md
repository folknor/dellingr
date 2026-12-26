# Changelog

All notable changes to dellingr are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/) and the project adheres to
[Semantic Versioning](https://semver.org/) once 1.0 lands.

## [Unreleased]

Saves from 0.8.x do not load: snapshot `FORMAT_VERSION` is 16.
`COST_MODEL_VERSION` is 10 (was 9).

### Changed (breaking)

- **Replay-visible:** a math function called with a bad argument costs
  nothing and reports the argument error even at a spent budget, as
  `docs/budget.md` promised. Successful calls cost what they did.
- **Replay-visible (saves):** a save keeps the initialization names of a
  library table that `State::open_libs` later replaced, so a field the script
  no longer has does not come back on load.
- **Replay-visible:** `rawset` and the pattern functions check their arguments
  before charging, and a number `table.concat` or `string.gsub` renders is
  charged even when appending it exceeds the string size limit. Failed calls
  cost, and report, what `docs/budget.md` says.
- **Replay-visible:** a raw `table.insert`, `table.remove` or `table.move`
  that fails partway pays for the writes it reached, not for the ones after.
  `table.concat` checks its indices before charging for a numeric separator,
  and `table.sort` is charged before it copies the array.
- **Replay-visible (saves):** a failed assignment names the line of its
  target, not the end of the right-hand side. An invalid character is reported
  at its first byte, and a jump that is too far at its own branch. Saved line
  tables change with multiline assignments.
- **Replay-visible (saves):** loading a save no longer revives the `%p` id of
  a string the original had already collected, through setup code the load
  discards. Rendered ids, collection timing and later save bytes can change.
- `State::open_libs` is refused while the setup of a raw save runs
  (`ErrorKind::OpenLibsInRawLoadSetup`): the save decides which environment is
  restored. It works as before once the load has returned.
- Loading rejects a save with a zero `%p` id or counter, or a hash part past
  the inline size without its marker. The writer never produces these; only
  edited saves are affected.

### Changed

- The default `table.sort` is about 30 percent faster on a mixed workload,
  and faster still on strings that all share one long prefix. A large table
  of names that share a prefix only within groups sorts about as fast as
  before. Order, cost and errors are unchanged.
- `Error::is_recoverable` is true for input that ends in `~`, or in a `.` or
  `..` where an expression or a vararg parameter is expected.
- **Replay-visible (at the stack cap only):** `State::open_libs` needs two free
  stack slots instead of four, and `getmetatable`, `setmetatable`, `rawget` and
  `string.gmatch` steps no longer push a value they do not use, so they succeed
  closer to the cap.
- `cargo run` runs the `dellingr` CLI without naming it, and `--analyze` and
  `--dump-bytecode` write their output as it is formatted.

### Fixed

- A string library argument that is missing is reported as `got no value`, not
  as a supplied nil, and an argument error from `State::to_bytes` and its
  relatives names the running function.
- `State::current_source` is `None` once a panic has poisoned the State.
- **Replay-visible:** decimal literals and numeric string conversions whose
  large exponent cancels a long mantissa convert to the right value.
- **Replay-visible (saves):** bytecode listings and interrupted-loop errors
  name the line of the loop, not an unrelated statement. Saved line tables
  change with it. A register-limit error carries its column.
- **Replay-visible (edited saves only):** an `ipairs` step refused by the
  budget no longer overwrites loop variables a closure still captures.
- **Replay-visible:** a zero key that is deleted and added again takes the sign
  it is added with. A table past four hash keys could keep the deleted key's
  sign.
- **Replay-visible:** `table.insert` just below a moving last element gives
  dead array storage back, as an append does. The storage grew without bound.
  Collection timing can move.
- The accurate paths of `math.atan2`, two-argument `math.atan`, `math.log` and
  `^` round their wide intermediates correctly. No input with a changed result
  is known.
- An error a host callback returns with its own line keeps it, without the
  calling chunk's name beside it. A compile refusal for an unsupported
  floating-point environment keeps its missing location. An error returned a
  second time keeps the context of its first report.
- A corrupt save's error names the table field, runtime record or chunk cycle
  that is wrong.
- **Replay-visible (edited saves only):** a closure that captures its own
  destination more than once gets itself in every such capture.
- A string `__index` handler whose strings cannot be indexed reports the type
  error at the metamethod depth limit too, not the depth error.
- A plain substring search notices an `Interrupt` before each stretch it
  skips, not only at a possible match.
- Loading a save whose table array cannot be allocated returns
  `TableRestoreFailure::GrowthFailed` instead of aborting.
- Marking anchors scales with the anchors held, not the most ever held, and
  handles that outlive their `State` no longer keep its release buffer.
- Compiling a source with an oversized name list, concatenation or table
  constructor no longer keeps the excess in memory.
- Argument errors number the arguments as written for calls through `__call`,
  chained and method calls included. A failure on a callable value the call
  inserted reads `bad __call receiver #N`. `ArgError::arg_number` is
  unchanged.
- Generic code over the `InvokeArg`, `InvokeArgs`, `InvokeResult` and
  `InvokeResults` bounds can no longer push past the stack cap or read values
  outside the current callback's frame.
- A host error discarded after a swallowed panic is dropped before the unwind
  starts, so its destructor cannot turn the panic into an abort.
- An `Interrupt` is no longer held up by a `table.insert` or `table.remove`
  that the budget stops partway through a sparse array.
- Creating a function with many repeated captured field accesses, or a long
  condition chain, no longer does cubic or quadratic planning work.

## [0.8.0] - 2026-12-01

Saves from 0.7.x do not load: snapshot `FORMAT_VERSION` is 15.
`COST_MODEL_VERSION` is 9 (was 8): re-measure tick budgets and re-record
replays.

### Changed (breaking)

- `limits::PATTERN_CACHE_BYTES` now bounds the compiled programs' retained
  size rather than the pattern strings' length, so the cache holds what it
  claims to bound; a program too large for it alone bypasses the cache. No
  cost or result changes.
- `limits::COST_CHECK_INTERVAL` is gone: the dispatch loop no longer batches
  opcode charges. Every charge is debited from one live balance as it is
  made, so costs, refusal points and errors are unchanged and the meter read
  from a callback is exact as before.
- **Replay-visible:** costs follow one rule, the same work costs the same
  however it is spelled (docs/budget.md, "The event schedule"). The budget
  prices primitive events every spelling charges identically: the numeric
  `for` step and the `ipairs` index advance are adds; global stores are
  table writes; `..` pays one join per boundary and one number-to-text
  conversion per number operand, as do `tostring(n)`, `print(n)`, numeric
  `string.format` directives and number arguments to the string library;
  `tonumber` of a string pays a text-to-number conversion; `string.format`,
  `table.concat` and `string.gsub` pay their joins (a `gsub` template's
  position captures pay their rendering as they are written); `table.insert`, `table.remove`,
  `table.pack` and `table.move` pay per write and element; `math.abs` pays a
  negation only when it negates, and `math.min`/`math.max` are free.
  Nothing is constant-folded, so `60 * 1000` and `-5` are charged. Bytes read
  or produced are free, except that `string.upper`, `lower` and `reverse`
  pay one unit per input byte (an empty string costs nothing); pattern
  matching pays per matcher step or substring-scan comparison under one
  shared charge, whichever function runs it, and an empty pattern or needle
  pays one step per match. The `Charge` registry changed accordingly (`Rawset`, `MathAbs`,
  `MathMin`, `MathMax`, `StringSub`, `StringFormat`, `TableConcat`,
  `TableInsert`, `TableMove`, `TablePack` and `TableRemove` are gone; `Join`,
  `NumberToText`, `TextToNumber`, `NumberToByte`, `Substring`, `MatchStep`,
  `ScanCompare` and `FormatQuote` are new), and with it the saved costing
  record.
- **Replay-visible:** automatic garbage collection paces by a score that
  counts resident table backing and string bytes, not just object and string
  counts, and also runs at backward jumps, Lua calls and inside `table.move`
  (docs/limits.md, "Garbage collection policy"). Table backing is weighed at
  fixed per-slot sizes, so pacing does not vary across targets. Automatic
  thresholds are in the new `State::gc_score` units. Collection timing, `%p`
  ids, `object_count` and snapshot contents move.
- **Replay-visible:** the compiler emits fewer instructions (conditions
  branch on operands and literals in place, `t["k"]` uses the field cache,
  generic `for` has one fewer instruction per step, adjacent nil loads
  merge). Costs and results are unchanged; frame sizes, collection timing
  and save bytes change, and old binaries reject the new opcodes.
- **Replay-visible:** `string.gmatch` iterators are their own heap object
  instead of a Lua closure. They no longer take a native call level from
  Lua, and an iterator that found no match stays exhausted instead of
  rescanning. Collection timing and save bytes change.
  `LibraryError::InvalidGmatchState`, `error::GmatchStateFault`,
  `snapshot::GmatchCorruption` and `CorruptionReason::Gmatch` are removed.
- **Replay-visible:** `string.gsub`, `upper`, `lower` and `tostring` return
  an unchanged string as the same value, and `table.sort` through
  metamethods sorts in a VM-owned buffer instead of a scratch table. Both
  remove allocations, so collection timing can move.
- `State` is unsized and owned as `Box<State>`: `State::new`, `State::raw`,
  `StateBuilder::build` and `State::load_state` return `Box<State>`, and
  `Default for State` is gone.
- `State::push_string` takes `&str` and `State::push_bytes` takes `&[u8]`
  instead of `impl AsRef`.
- `RawField` is `RawField<'s>`, and `State::raw_field` can read borrowed
  `&str` and `&[u8]`. Its name argument is `impl FieldKey`: a `&str`, or a
  `&FieldName` whose slot hint skips the lookup.
- Stack methods that only move values no longer read the floating-point
  control register (a host call built from them is about 27% faster); the
  environment is still checked before any Lua runs.
- `State::load_state` is documented as trusted-input only: authenticate saves
  from untrusted parties before loading.
- **Replay-visible (saves):** a closure capturing a local that no code writes
  after its declaration copies the value into a cell of its own when it is
  created, instead of sharing an open cell with the enclosing frame. Saved
  bytecode carries a new upvalue descriptor kind, and sibling closures that
  capture the same never-written local no longer share one saved cell.
  Results, costs, errors and collection points are unchanged.

### Added

- `State::raw_fields(arg, keys)` reads up to eight fields of one table
  argument in one call.
- `dellingr-bench` runs Rust-driven host and snapshot scenarios.
- `dellingr-bench --meter finite` (the `--meter` param of the harness
  benches) runs under a finite budget that is never reached, so a bench can
  measure the budgeted meter path a game runs; the default stays count-only.

### Fixed

- **Replay-visible:** a `pairs` loop whose cursor sat on an integer key that
  had since moved into the array part skipped the array keys after it.
- Soundness: a callback could `mem::swap` the State out from under suspended
  Lua frames and send it to another thread, racing on inline caches. This no
  longer compiles.
- **Replay-visible to hosts:** NaNs reach the host as one canonical quiet
  NaN.
- **Replay-visible:** the `ipairs` iterator rejects a non-integer or
  out-of-range control instead of visiting fractional keys.
- **Replay-visible:** an exhausted `string.gmatch` iterator returns no values
  instead of one nil.
- **Replay-visible:** a compile error returned through Lua by a Rust callback
  reports the rejected source's location, not the caller's.
- **Replay-visible:** a nested function's string literal keeps its `%p` id
  across save and load.
- A malformed escape at the end of the source reports the escape error
  instead of a recoverable `unfinished string`.
- Integer `math.random` polls the host interrupt in its rejection loop.
- Upvalue pool references no longer wrap after 2^32 captures.
- Host `get_table` and `set_table` keep their operands when an interrupt
  refuses a Rust metamethod before it runs, so the call can be retried.
- A save whose closure captures the `string.gmatch` step function loads.
- Load refuses a save that stores the same string twice.

### Performance

- Typed loop regions: numeric `for` and `ipairs` loops whose bodies do number
  arithmetic, field reads and updates on records, comparisons, truth tests of
  fields, calls to simple numeric functions and methods, captured-number
  reads and writes, and tests of values the loop never changes run without
  per-instruction dispatch. Anything the region cannot handle hands back to
  ordinary dispatch at that instruction.
- A direct call to a small numeric function that reads captured numbers
  (`function(y) return x + y end`) runs without an activation, and creating
  a closure over never-written locals opens and closes no shared cell.
  Typed loop regions call such functions too, including ones that also read
  or update fields (`return t.x * k`, `s.c = k * y`).
- Lua values are eight bytes, halving stack and table storage.
- Field reads check the key's last-known position before a full lookup, and
  multi-level `__index` routes are cached. A field site remembers up to four
  positions for receivers of different layouts.
- Standard library leaf functions (`math.*`, `type`, `rawget`, `select`,
  `table.insert`, ...) run in the dispatch loop without a Rust callback.
- Table constructors with many named fields store them in one step.
- Faster `string.gmatch`, pattern matching runs, `table.sort` through
  metamethods, GC marking, and snapshot save and load.
- `string.gsub` with a function or table replacement takes less native
  stack per nesting level.
- Newer CORE-MATH port: faster `math.cos` and `math.log`, still correctly
  rounded.
- `memchr` is a new dependency for byte searches.
- Collections give back unused closure and `string.gmatch` iterator storage.

## [0.7.1] - 2026-11-06

Saves from 0.7.0 load: snapshot `FORMAT_VERSION` is 14 (unchanged).
`COST_MODEL_VERSION` is 8 (unchanged). Compiled bytecode and costs are
unchanged, and so is everything a save holds after its engine label. Nothing
is replay-visible.

### Added

- `Program::globals()`: every free identifier in the source that names a
  global, as `GlobalAccess { name, line, column, kind }` with
  `AccessKind::Read` or `Write`, one record per occurrence in lexical source
  order. The parser records them as it resolves names, so a write carries its
  identifier's own line and column, and code that can never run is listed.
  Builtin-slot names (`print`, `_G`, ...) are listed like any other. Only a
  bare whole assignment target is a write; the table of `x.f = v` is a read.
  The records are source metadata kept beside the bytecode, not in it.
- `docs/budget.md`, "When the budget runs out": the host contract for a
  killed callback (the `BudgetExceeded` error, which effects persist, a spent
  budget staying spent until `set_cost_budget`, swallowed nested errors, and
  exposing `cost_remaining()` to scripts through a host function). Behaviour
  is unchanged.
- `State::invoke(&anchor, args) -> Result<R>`: a typed host call. `args` is
  `()` or a tuple of up to eight `f64`, `bool`, `i32` or `u32`; `R` is `()`
  or a tuple of up to eight owned result types (the `raw_field` conversions:
  numbers, integers, `bool`, `String`, `Vec<u8>`, one `Option` layer). The
  call behaves like `call_anchor` with fixed counts, but checks the State
  once instead of per stack operation, places the callee without inserting
  it below the arguments, and leaves the stack at its entry height on every
  ordinary exit, including a result that fails to convert. That failure is
  the new `ErrorKind::ResultConversion { index, detail, expected, received }`,
  rendered `result #2: number expected, got string` and not reported to
  `on_error`. A NaN result leaves as the canonical NaN. The `set_user_data`
  docs now describe keeping a borrowed per-tick context in a host-scoped
  thread-local instead of in the State.

## [0.7.0] - 2026-11-05

Saves from 0.6.0 do not load: snapshot `FORMAT_VERSION` is 14.
`COST_MODEL_VERSION` is 8 (unchanged) and default costs are unchanged, but the
version now also covers which charge work is attributed to and how a charge is
admitted, under every cost model. Several changes are replay-visible;
re-record replays.

### Added

- Configurable costs. Every costed operation is a `Charge` with an integer
  weight in a `CostModel`: `default()` weighs everything 1, `zero()` makes
  every registered charge free. `Costing::Metered(model)` or `Costing::Off` is
  chosen when the State is built; `Off` counts nothing and refuses a budget
  with `ErrorKind::CostingOff`. Snapshots save the costing, which is
  replay-visible: record it with replays.
- `State::builder()` with `costing`, `callbacks`, `gc_policy`, `raw` and
  `interrupt`.
- `Program::analyze_cost_with(&model)`, `ScopeCost::units(charge)` and
  `CostAnalysis::model`.
- Host interrupts. `Interrupt` is a shareable flag a host triggers from any
  thread or a signal handler, installed with `StateBuilder::interrupt` or
  `State::set_interrupt`. Running Lua fails with `ErrorKind::Interrupted` at
  its next safepoint: backward jumps, calls, Rust callback entry and every
  library loop that could otherwise run without bound. The flag is sticky
  until reset, charges nothing and is not saved. See `docs/budget.md`. The
  polls cost 0.5 to 2.4 percent wall time on the benchmark workloads.
- `State::set_table(i)`: a host store that honours `__newindex`, the
  counterpart of `get_table`. Charges nothing.
- `State::raw_field::<T>(table_arg, name)`: typed raw reads of an options
  table's fields for host functions (`f64`, integers, `bool`, `String`,
  `Vec<u8>`, `Option<_>`). Failures are argument errors naming the field, with
  the new `ArgDetail::ValueOutOfRange` and `ArgDetail::InvalidUtf8`.
- The `bench-harness` feature builds the `dellingr-bench` benchmark harness,
  formerly the `hotpath` example. `cargo install dellingr` still installs only
  the CLI.

### Changed (breaking)

- Proper tail calls. `return f(...)` replaces the calling frame (the new
  `OP_TAILCALL`), so tail recursion runs at constant depth instead of failing
  with `CallDepthExceeded`. Replay-visible for scripts that died there.
  Tracebacks print `(...tail calls...)` (`StackFrame::tail_called`), and
  `error(msg, 2)` in a tail-called helper blames the surviving caller. Costs
  are unchanged.
- `goto` is a reserved word: any use raises `SyntaxError::UnsupportedGoto`.
- A numeral glued to dots is a malformed number: `1...2` no longer
  concatenates to `12`. Every malformed numeral reports `malformed number` at
  its first column.
- `State::set_cost_budget` returns `Result<()>`.
- The constructors that took callbacks or a GC policy are replaced by
  `State::builder()`. `State::new` and `State::raw` remain.
- `add_rust_fn(name, f)` and `register_rust_fn(id, name, f)` take a diagnostic
  name, which argument errors render. Before, the name was looked up in the
  globals at error time, so rendered names change for aliased and id-only
  functions, and functions reached through tables no longer show as
  `<anonymous>` (dellingr#5).
- `ScopeCost`'s per-category counters are replaced by `units(charge)`;
  `ScopeCost` and `CostAnalysis` are read-only, with accessor methods. The
  `--analyze` report names its cost model and lists costs per charge
  (`+: 3 x 1 = 3`).
- A library function's weight covers everything it charges, including its
  matcher and substring-scan work.
- Snapshots save the library tables (`math`, `string`, `table`, and the global
  and string metatables) whole and restore them by the global table's rule:
  the save is authoritative, and load setup adds only string keys the save
  never mentions. Replay-visible: save bytes change, and a setup override of a
  stock field no longer survives a load.
- Library tables follow the global table's slot policy until `seal_globals`,
  so a key cleared and set again keeps its `pairs` position (replay-visible).
- Snapshot error enums lose the delta-only variants (`EnvironmentCorruption`,
  `TableRestoreStep` and others); the global-pin variants become `InvalidPin`
  and `Pin`.
- Bytecode admission refuses a loop exit that jumps backward
  (`ValidationReason::BackwardLoopExit`) and no longer requires UTF-8 global
  names (`GlobalNameNotUtf8` is removed). Only edited snapshots are affected.
- `State::set_global_named_rust_fn` inside `with_restricted_env` is refused
  with `ErrorKind::SetGlobalNamedRustFnInRestrictedEnv`.
- A function's defined line is the line of its `function` keyword, so saves
  of functions whose `(` starts a later line change bytes.

### Fixed

- Error and traceback display no longer invent locations (`[C]:3:`, `3:0:`,
  `0:0:`).
- Syntax errors for `break` outside a loop and `...` outside a vararg function
  point at the offending token.
- `Error::is_recoverable` recognises a string or numeral cut off by the end of
  the source (`SyntaxError::UnfinishedString`, `UnfinishedNumber`).
- `select("#n", ...)` returns the argument count.
- A backward jump of exactly 2^23 instructions is rejected with `JumpTooFar`.
- `unpack` refuses a range over `MAX_RESULTS` before checking its keys.
- A saturated automatic GC threshold stays automatic.
- Snapshots: a rejected table restore leaves the table unchanged; pointer
  identities save in id order, so a reloaded State saves the same bytes as
  the run it came from; pins with equal strings under different ids are
  rejected; forged `FOR_LOOP` controls return an error instead of panicking.
- Marking a swept upvalue slot panics in release builds too, instead of
  corrupting the free list.
- CLI: reads at most `MAX_SOURCE_BYTES + 1` bytes of input, runs scripts on an
  explicit 8 MiB stack, and labels every compile failure `compiling source:`.
- The `--analyze` breakdown shows the counts of zero-weight operations.

### Changed

- The table library reads `__len`, `__index` and `__newindex` straight from
  the metatable, so a call refused at the stack cap only for its lookup slots
  now runs.
- Dependencies: dev-only `object` 0.40, optional `hotpath` 0.31.

## [0.6.0] - 2026-10-25

Saves and replays from 0.5.0 do not carry over: snapshot `FORMAT_VERSION` is
13 (was 7), with no migration, and `COST_MODEL_VERSION` is 8 (was 5).
Re-measure tick budgets and re-record replays.

### Changed (breaking): execution

- Register VM. The compiler builds a syntax tree per function and emits 64-bit
  register bytecode in place of the 32-bit stack bytecode. Results, evaluation
  order, `pairs` order, rendered values, RNG draws and `cost_used` are
  unchanged for every run that never reaches `MAX_STACK_SIZE`.
  - A Lua call reserves its whole register frame plus four slots of headroom
    when admitted, so a run that reaches the cap fails at the call that cannot
    reserve its frame, four slots earlier than before; in return an admitted
    function's own instructions never fail the cap. Runs that reach the cap
    end in a different state.
  - A register keeps its last value reachable until overwritten or returned,
    which can move when a collection reclaims it.
  - `JumpTooFar` now means a span of 2^23 instructions (was 2^15);
    `limits::MAX_VERIFIER_MARKER_DEPTH` is removed.
- Lua-to-Lua calls no longer recurse on the native stack, so `MAX_CALL_DEPTH`
  needs no native stack per level. Calls made from Rust (host `call`,
  metamethod handlers, generic-`for` iterators, `table.sort` comparators,
  `gsub` replacement functions) are bounded by the new
  `limits::MAX_NATIVE_CALL_DEPTH` (150) and raise
  `ErrorKind::NativeCallDepthExceeded`. A script recursing deeper than 150
  through such calls now fails there.
- The native-stack envelope is 2 MiB in release builds and 4 MiB in debug
  builds (was 2 MiB for both). A debug-build host running scripts on its own
  threads should give them 4 MiB. See docs/limits.md, "Envelope".
- `math.sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `exp`, `log` and
  `^` are in-crate ports of CORE-MATH's correctly rounded functions instead of
  the platform libm: results are the same on every host, and can differ in the
  last place from before and from reference Lua. Building for 32-bit x86
  without SSE2 is a compile error.
- The floating-point environment is enforced: host calls into a `State`,
  `Program::compile`, `save_state` and `load_state` refuse flush-to-zero,
  denormals-are-zero, directed rounding and unmasked exceptions with
  `ErrorKind::UnsupportedFloatEnvironment` (and its `SaveError`/`LoadError`
  twins), carrying a decoded `FloatEnvironment`. A callback that returns with
  the environment changed fails at its return. See docs/determinism.md.
- `_G` is the global table itself, not a proxy. `pairs(_G)` yields the globals
  in binding order, `rawget`/`rawset` on `_G` read and define globals, and
  `with_restricted_env` swaps the table's contents. `State::raw` has a global
  table too, without a `_G` binding. `getmetatable(_G)` stays `false`.
- `__index` and `__newindex` count metamethod depth by one rule: a handler
  table that answers from its own contents takes no unit, a table continuing
  to its own handler takes one, a function handler takes one (docs/limits.md).
  Results at the depth limit no longer depend on the lookup site's history or
  spelling. Chains of tables need no native stack or value-stack slot per
  step.
- A panic unwinding through a State's execution poisons it: later fallible
  methods return `ErrorKind::StatePoisoned` (and its `SaveError`/`LoadError`
  twins), `gc_collect` does nothing, and `State::is_poisoned` reports it.
- A `RustFunc` returning `Ok(n)` with fewer than `n` values fails with
  `ErrorKind::ResultCountExceedsStack` instead of padding with nil.
- `table.insert` and `table.remove` through sequence metamethods refuse a
  shift of `limits::TABLE_SORT_MAX_LEN` elements or more
  (`LibraryError::SequenceShiftTooLarge`).
- Any variable use of `_ENV` is a syntax error
  (`SyntaxError::UnsupportedEnvironmentName`).
- An assignment takes at most `limits::MAX_ASSIGNMENT_TARGETS` (255) targets
  (`TooManyAssignmentTargets`), and a function needing more registers than
  bytecode can name fails with `TooManyRegisters`.

### Changed (breaking): replay-visible details

- Cost: `rawset` charges 1, like a table write; `string.gsub` rejects an invalid
  replacement before charging; a leading-`^` `gmatch` pattern charges one unit
  less.
- Lines: operators record their operator's line, `function` statements and
  expressions their `function` keyword's, and `...` its own; other
  instructions take the last token consumed. Errors raised through a `gmatch`
  iterator are located at the calling line. Error locations, tracebacks and
  snapshot bytes change accordingly.
- Identities and collection timing: metamethod event names are interned once
  per State; registers keep values alive until overwritten; a cleared hash key
  stays alive, and a valid `next` control, until its slot compacts; a dropped
  `Anchor` releases its value. Each can move collections and with them
  `%p`/`tostring` ids. `string.find`, `match`, `gsub` and `gmatch` read a
  string subject and pattern in place instead of copying them (on a 64 KB
  subject a call that matches only a few bytes takes half the time): `gmatch`
  construction and `gsub` with a limit of 0 no longer re-intern a string
  argument, which removes an allocation point, and `find`, `match` and
  `gmatch` keep a string subject rooted in its argument slot until their
  results or iterator hold what they need, so a collection during that window
  no longer frees and rebuilds it.
- Global `unpack` and `table.unpack` are distinct functions in every build
  (release LTO used to merge them), and one host function registered under two
  ids is two functions.
- Invalid UTF-8 in printed text and error values reaches the host as bytes, not
  U+FFFD.
- `x ^ y` with `|y| >= 2^1014` returns the overflowed or underflowed result
  directly.
- A `gmatch` iterator whose result push is refused no longer skips the match.
- Snapshot contents: the global table is saved whole with its pins and rebuilt
  in saved order; tables save their logical array length and live window plus
  their hash-slot history; `%p` ids of string literals, environment objects
  and setup-rendered values survive a load; string-literal ids follow the
  save's function order, so saves are byte-stable; functions record their
  definition line; bytecode drops unneeded upvalue closes.

### Changed (breaking): host API

- One compile path: `Program::compile(source, name)` takes bytes for both and
  is the only way to compile. `Engine` is removed (`new_state` becomes
  `State::new`/`with_callbacks`, `raw` becomes `State::raw`, and
  `State::raw_with_callbacks` is new); `load_string`/`load_string_named` are
  removed (compile, then `State::load`); `analyze_cost` becomes
  `Program::analyze_cost`; `State::empty` is `State::raw`.
- Chunk names are bytes: `Program::source_name`, `Error::source_name` and
  `State::current_source` return `Option<&[u8]>`. `HostCallbacks::on_print`
  receives `source: Option<&[u8]>` and `message: &[u8]` exactly, and has no
  default body. `HostCallbacks::on_error` takes only the error.
  `StackFrame::source` is `Option<Arc<[u8]>>` and function names are
  `Option<Arc<str>>`. Source names over `limits::MAX_SOURCE_NAME_BYTES` are
  rejected; long diagnostic function names are truncated.
- Rust functions are State-owned table entries, never code addresses.
  `add_rust_fn` and `register_rust_fn` return a State-bound `RustFnHandle`
  that `push_rust_fn` takes; `push_named_rust_fn` is removed;
  `registered_rust_fn` looks a handle up by id. Registering an id the State
  already has always fails.
- `register_rust_fn` and `set_global_named_rust_fn` return the crate's
  `Result`: a duplicate id is `ErrorKind::DuplicateFunctionRegistration`, an
  over-long id the new `FunctionIdSizeExceeded`, a full table
  `RustFunctionLimit`.
- `Anchor` is an owned handle: not `Copy`/`Clone`, released on drop;
  `release_anchor` consumes it, and `push_anchor`, `call_anchor` and
  `anchor_type` take `&Anchor`.
- `State::with_restricted_env` returns `Result<R>`.
- `State::bytes_with_tostring_meta` is renamed `tostring_bytes`.
- `State::gc_set_threshold` installs a fixed threshold; `gc_set_auto_threshold`
  resumes adaptive collection.
- `State::open_libs` inside `with_restricted_env` is refused
  (`ErrorKind::OpenLibsInRestrictedEnv`).
- `State::gmatch_pattern_compilations` is removed.
- `ScopeCost` category counts are methods.
- The root re-export `MAX_STRING_BYTES` and `error::MAX_RESULTS` are removed;
  use `dellingr::limits`. `limits::GMATCH_PATTERN_CACHE_*` are renamed
  `limits::PATTERN_CACHE_*`.
- The `debug_parser`, `debug_vm` and `debug_gc` cargo features are removed.

### Changed (breaking): errors and diagnostics

- Errors are typed throughout; no error carries text describing what went
  wrong.
  - `ErrorKind::ScriptError { value: ErrorValue, prefix }` carries the raised
    value (exact string bytes, or a table's or function's rendering).
  - Library failures are `ErrorKind::LibraryError(LibraryError)`;
    `RuntimeError(String)` is gone. `ErrorKind::HostError(Box<dyn Error>)` is a
    `RustFunc`'s own failure, and `Error` implements `std::error::Error`.
  - `ErrorKind::InternalError` always means a dellingr bug; `ArgCount::Dynamic`
    passed to `call` is `DynamicArgumentsUnsupported`.
  - Snapshot errors live in the new `dellingr::snapshot` module with typed
    reasons; `LoadError` is `Setup`, `StatePoisoned` or
    `Snapshot(SnapshotError)`. `CorruptArena` names its location; other load
    messages are unchanged.
  - `Error` and `ArgError` fields are private, read through accessors, and the
    error enums are `#[non_exhaustive]`.
  - Removed: `ErrorKind::InvalidJump`, `ArgDetail::Custom` and `OutOfBounds`,
    `SyntaxError::UnexpectedTok` and `AssignmentOffsetTooLarge`,
    `LibraryFunction::Other`.
- `error(v)` adds the `chunk:line:` prefix only to strings, as Lua 5.4 does,
  and `error()` raises nil.
- Method calls number arguments as written: `s:sub(1.5)` is `bad argument #1`,
  and a bad receiver is `calling 'sub' on bad self`.
- Syntax errors use reference Lua's wording: `unexpected symbol near ')'`,
  `syntax error near '='`, `'=' or 'in' expected`, `function arguments
  expected`. No program changes between accepted and rejected.
- Tracebacks name an unnamed function `function <source:line>`;
  `StackFrame::defined_line` is new.
- `table.move` limit errors are argument errors (`bad argument #3 to 'move'`).
- A non-numeric numeric-`for` control and a bad metatable raise their own
  `TypeError` variants.
- A call whose callee frame cannot be reserved reports `StackOverflow` at the
  caller.
- `Error`'s `Display` no longer ends with a newline.

### Added

- `State::seal_globals` and `globals_sealed`: after sealing, globals set to nil
  are reclaimed, so computed names written through `_G` stay bounded. Saves
  record the phase and pins (docs/save-state.md).
- `Program::disassemble` and the CLI flag `--dump-bytecode`.
- Per-State GC policy: `State::with_gc_policy`,
  `with_callbacks_and_gc_policy`, `gc_set_policy`, `gc_set_auto_threshold`.
- `State::try_to_boolean`, `try_typ` and `try_raw_equal` report an invalid
  stack index.
- Snapshot byte limits and reference-pinned library limits are public in
  `limits`.
- `Error::library_function` and `Error::pattern_function` name the failing
  library function.
- The CLI reads the script from stdin when the input is `-`.

### Changed

- The `hotpath` profiler is an optional dependency, so a default build no
  longer compiles it.
- The published package ships the runtime sources, docs, README, license and
  lockfile only.
- `string.gsub`'s bad capture names it: `invalid capture index %2`.
- `--analyze` and `CostAnalysis::caveat()` say that native library charges are
  left out, and label a scope with no static cost `cost 0 (static)`.

### Fixed

- `on_error` fires for every execution error before host code sees it, also
  inside a Rust callback that handles the error itself.
- A table used as a FIFO no longer grows with its history, and an array
  cleared in any order releases its storage.
- Inline caches could return or overwrite the wrong field after billions of
  reuses of one heap slot.
- Array growth or a `table.sort` copy that cannot be reserved raises
  `ErrorKind::TableGrowthFailed` instead of panicking or aborting.
- An explicit nil optional argument takes its default (`error(msg, nil)`,
  `math.atan(y, nil)`, `math.log(x, nil)`).
- `table.concat` accepts a number separator.
- `string.gsub` checks subject and pattern before the replacement.
- `table.move` charges identically with and without a budget, and accepts an
  exact singleton key above 2^53.
- A reachable `ipairs` iterator can be saved.
- Host `get_table` keeps its key when an `__index` handler is refused before
  it runs; a refused `...` leaves live registers untouched.
- An unfinished short string reports the end of the line it broke off on.
- Snapshot decoding caps reservations by input size, and rejects impossible
  cost counters and malformed `gmatch` state.
- The CLI exits quietly when stdout is a closed pipe.

## [0.5.0] - 2026-10-14

Saves and replays from 0.4.0 do not carry over. Re-measure tick budgets and
re-record replays.

### Changed (breaking)

- `COST_MODEL_VERSION` is 5. Literal arithmetic is constant-folded and free,
  except `^`. `string.gmatch` charges pattern compilation once per iterator.
  `cost_used` includes cost pending when a runtime error ends a frame.
- Snapshot `FORMAT_VERSION` is 7; older saves are rejected. Loading also
  rejects duplicate globals, duplicate template keys, non-table metatables and
  out-of-range pointer ids.
- Tables have an array part. `pairs` visits keys `1..n` first, then the rest in
  insertion order. Constructors keep nil slots: `#{1, nil, 3}` is 3.
- Numbers print with `%.14g`: `0.1 + 0.2` is `0.3`, `1e15` is `1e+15`, NaN is
  `nan`, negative zero is `-0`. `%q` prints integral numbers in decimal.
- Snapshots save every NaN as one canonical value.
- `math.random` uses rejection sampling; the stream differs at rejected draws.
- `string.gsub` and `string.gmatch` follow Lua 5.4's empty-match rule.
- A field miss on a plain table returns nil. `t:insert(...)` no longer reaches
  `table.insert`.
- Strings share a metatable. `getmetatable("")` returns it; methods resolve
  through its `__index`, not the global `string`. Its `__call` and
  `__tostring` are honoured.
- Rust functions render as `function: 0x<id>`, stable across save and load.
- Stdlib integer arguments reject non-integral numbers instead of truncating.
- `getmetatable(_G)` returns `false`; `setmetatable(_G, ...)` errors.
- Bad-argument messages name the function: `bad argument #1 to 'sin' (...)`.
- Host API:
  - `State::set_global` returns `Result<()>`.
  - `State::call` rejects `ArgCount::Dynamic`.
  - `State::cost_remaining()` returns `i64::MAX` with no budget set.
  - `State::table_len` and `State::table_sort` are crate-internal; use
    `State::raw_len` and call `table.sort` through the stack.
  - `State::table_remove_at` rejects positions outside `table.remove`'s range.
  - `State::to_string` and `to_string_with_meta` reject output over
    `MAX_STRING_BYTES`; `to_string_with_meta` honours a string `__tostring`.
  - The `load_state` setup closure returns `Result<(), E>`, surfaced as
    `LoadError::Setup(E)`.
  - `save_state` fails with `NotQuiescent` inside a Rust callback.
  - `HostCallbacks` boxes drop `+ Send`.
  - `ArgError` has a required `detail: ArgDetail` field.
- Error types: new `SourceSizeExceeded`, `PatternError`,
  `DuplicateFunctionRegistration`, `TooManyArguments`, `TooManyResults` and
  `SyntaxError::UnfinishedLongComment`. `SyntaxError::LParenLineStart` is
  removed. Limit errors carry `limit`; version errors carry `found` and
  `expected`; `CorruptArena` carries `reason`; `SaveError` gains `Internal`
  and `TooLarge`.
- `on_error` fires once for every error after a call dispatches. Host misuse
  rejected before dispatch returns an error without notifying.
- `State::current_source()` and the `source` passed to `on_print` / `on_error`
  name the running frame's chunk.
- A `(` on a new line continues the previous expression as a call.
- Pattern errors are raised only when matching reaches the malformed part.
- MSRV is Rust 1.99.
- CLI: `Cost used` and the `--analyze` caveat go to stderr; unknown options,
  extra input files and `--limit` with `--analyze` are usage errors.

### Added

- `State::raw_len` and `State::bytes_with_tostring_meta`.
- `dellingr::limits` exposes the runtime, compiler and pattern-cache caps.
- `string.gmatch` accepts Lua 5.4's `init` argument.

### Changed

- The table library, `table.sort` included, honours `__len`, `__index` and
  `__newindex` as in Lua 5.4. `table.sort` reads all elements before writing
  any back, so handlers see a different call order than in reference Lua.
- `elseif` and expression suffix chains no longer count against the
  syntax-depth limit.
- `analyze_cost` reports `Call instructions` per scope.

### Fixed

- `break` inside a nested function no longer binds to the enclosing loop.
- Unterminated long comments are an error, not a silent end of file.
- CR LF CR counts as two line breaks.
- Cyclic `__call` chains no longer abort the process.
- `open_libs` with a conflicting function registration changes nothing.
- `_G` keys are byte-exact; non-UTF-8 keys no longer alias.
- Assigning nil to an unknown global creates no entry.
- Forged snapshot bytecode can no longer underflow a table's tombstone count.
- Host table methods keep their operands when they reject a call, and return
  `InvalidStackIndex` instead of panicking on bad indices.
- `State::get_table` on a string follows the string metatable.
- `State::call_anchor` validates its argument count before touching the stack.
- `print` and `error` reject oversized lossy UTF-8 output before building it.
- `tostring` keeps non-UTF-8 bytes returned by `__tostring`.
- `#` passes two operands to `__len`.
- Table-library ranges beyond +/-2^53 are rejected.
- `table.remove` on an empty sequence returns and clears `t[0]`.
- `table.concat` reports the reference invalid-value message.
- `string.find` no longer treats patterns containing `)` as plain text.
- `tonumber(s, base)` trims vertical tab.
- The upvalue pool and `%p` id map no longer grow without bound.
- Hash maps use a fixed seed instead of the OS-seeded `RandomState`.

### Performance

- `table.remove(t, 1)` and the `table.sort` writeback are linear, not
  quadratic.
- Re-adding a deleted hash key is O(1).
- Snapshot environment-delta encoding is no longer quadratic.
- Conditions compile to fused compare-and-branch opcodes.
- foldhash replaces SipHash on the table hash part.

## [0.4.0] - 2026-07-27

The bulk of this release is hardening. Roughly a dozen defects could abort the
host process from ordinary script input; all are closed, and the classes they
came from (unbounded recursion, unrooted values, untrusted save data) are now
covered structurally rather than case by case.

### Changed (breaking)

- **Cost model.** Data-dependent native work in the string, pattern, and
  `table.concat` libraries is now charged; it was previously free. There is no
  conversion formula - the increase depends on string lengths, output
  expansion, match success, captures, and backtracking shape. **Every embedder
  must re-measure its tick budgets.** `COST_MODEL_VERSION` is exported so hosts
  can identify the accounting model independently of the crate version.
- **Stack API.** `MAX_STACK_SIZE` is now a real global cap on the shared
  Lua/Rust value stack, not just a check when preparing Lua frames - previously
  a host `RustFunc` pushing in a loop never met it. Consequently `push_nil`,
  `push_number`, `push_boolean`, `push_rust_fn`, `push_bytes`, `push_string`,
  `new_table`, `get_global`, `open_libs`, `set_top` and `pop` all return
  `Result<()>`, and `State::to_string` takes `&mut self`. Exceeding the cap is a
  catchable `StackOverflow`; a rejected operation leaves the stack, string pool
  and function registry unchanged. Enforcement charges no cost.
- **String size limit.** Lua strings are capped at 16 MiB
  (`MAX_STRING_BYTES`, inclusive) with a dedicated
  `ErrorKind::StringSizeExceeded { size, limit }`, so hosts need not parse error
  text to recognise a resource-limit termination.
- **Save format.** Bumped v2 to v6; existing saves are rejected with
  `UnsupportedVersion` under a strict equality gate, with no fallback parsing.
  The intervening versions added the cost-budget-configured flag, the
  environment delta, the object-identity registry, the widened literal pools,
  and `COST_MODEL_VERSION`.
- **RNG stream.** The VM RNG is an in-crate SplitMix64 (`VmRng`) and the `rand`
  dependency is gone, so `math.random` output shifts for every build, not just
  `snapshot`. A test pins the exact stream per seed. Its single-`u64` state is
  what lets it round-trip exactly in a save.
- **Error taxonomy.** New `ErrorKind::ScriptError`: a script-raised `error()` is
  no longer reported as `InternalError`, which is documented as "corrupt
  bytecode or VM bug" - embedders filtering that for crash reporting were
  collecting ordinary script errors.
- **`tostring` output.** Heap objects render `table: 0x1` / `function: 0x2`
  instead of the slotmap key's Rust `Debug` form (whose type word was wrong for
  every object), and Rust functions render a constant `<function>` instead of a
  real pointer, which ASLR changed between runs - a replay-visible determinism
  break, since scripts can branch on the string. `Display for ObjectPtr` and
  `Display for Val` are deleted rather than left as traps.

### Added

- **Optional `snapshot` feature:** `State::save_state()` / `State::load_state()`
  snapshot and restore the persistent world of a *quiescent* VM - globals, the
  reachable table/closure/upvalue/string graph (cycles and shared upvalues
  preserved), the RNG stream, cost counters, and object identities - through an
  in-crate deterministic binary codec (no `serde`/`bincode`). It is a data
  snapshot, not a continuation: no call stack, PC, anchor, callback or host
  user-data survives a load. Reachable `RustFunc`s must carry a stable id or the
  save fails fast with `SaveError::UnregisteredFunction`. Mutations to stdlib
  tables (`math.myconst = 42`, a deleted stock entry) persist as a delta against
  the pristine environment, so extending a library table no longer silently
  loses data.
- **Source limits**, bounded and documented in the README: parser recursion caps
  at 200 levels (`TooManySyntaxLevels`) and upvalues at 255 per function
  (`TooManyUpvalues`). Previously deep nesting overflowed the native stack - an
  abort, not a returnable `SyntaxError` - and the 256th upvalue silently got
  index 0 and read the wrong variable. One accepted divergence: a paren costs
  two depth ticks, so parens nest ~99 deep against reference Lua's ~200.
- `error(msg, level)`: `0` suppresses the location prefix, `N` blames the caller
  `N-1` frames up, out-of-range renders no prefix.
- Hex-float literals (`0x1.8p+0`, `0x.8`, `0x1p-2`), which makes numeric
  `string.format("%q")` output re-parseable by dellingr itself.
- Leveled long comments (`--[=[ ... ]=]`). Long *strings* remain rejected.
- Clearing the field a `pairs` traversal is sitting on - the filter-in-place
  idiom reference Lua permits - via tombstoned removal that preserves iteration
  order and cannot resurrect a deleted field through a warm `SET_FIELD` cache.
  Costs ~2.5% on `iter/pairs`.

### Changed

- The Lua pattern matcher is rewritten as a one-pass compiler plus a safe
  index-based matcher, replacing a raw-pointer transliteration of the reference
  C. Every atom is an interned 256-bit byte class, so matching is one bitset test
  with no branch on atom kind. Compilation is infallible; malformed pattern
  parts raise from `matches_bytes_from` only when reached, and unfinished
  captures are rejected when a library function reads them.
- `table.sort` is an iterative heap sort with a fallible comparator, replacing a
  bubble sort that always performed exactly `N(N-1)/2` comparator calls. Heap
  sort specifically because a script-controlled comparator may be inconsistent:
  every index derives from fixed heap bounds, so a comparator that always
  returns true yields a wrong-but-safe permutation rather than an
  out-of-bounds access.
- Per-function capacity ceilings are lifted: literal pools move from 8-bit to
  16-bit ids, so 300 constructor fields or 300 distinct number literals now
  compile where reference Lua accepts them. Inline-cache slots narrow to 8 bits
  with 255 meaning "uncached", so cached sites cap at 255 per function and the
  rest take the slow path - the most field-heavy example in the repo has 83.
- The `string` library accepts numbers wherever it accepts strings, matching
  `luaL_checklstring`. Arithmetic stays strict (`"10" + 1` is still an error) and
  that is now documented under "Won't implement" rather than being an
  undocumented divergence.
- `analyze_cost` reports lower `ScopeCost::instructions` for unchanged source:
  finalization strips retired call marks and no-op `CloseUpvalues`. Charged cost
  is unaffected - `own_cost`, `total_cost` and `cost_used` are identical, since
  the stripped instructions were free. Only embedders comparing raw instruction
  counts against stored baselines will see a difference.
- `math.log` special-cases base 10, so `math.log(1000, 10)` is exactly `3`. Base
  2 is deliberately left matching 5.2.
- The CLI's static-analysis line is relabeled from `Minimum cost` to `Static cost
  estimate`; `analyze_cost` is a structural estimate, not a runtime bound in
  either direction, so the old label was wrong.
- `break` is no longer terminal (`while true do break; end` compiles), and
  numerals glued to identifiers are rejected (`3or 4`), tracking 5.4.
- Zero-step numeric `for` is documented as a deliberate divergence: dellingr
  skips in both directions, where 5.2 skips ascending but loops forever
  descending and 5.4 errors.
- `rust-version` returns to the documented 1.92; the manifest had claimed 1.97,
  which arrived alongside an unrelated bump. Bumped `hotpath` 0.15 to 0.21.1.

### Fixed

- **Aborts reachable from a script.** The GC marked the heap recursively
  (~5 native frames per nesting level, unbounded); `save_state()` walked the
  object graph recursively; the lexer tail-recursed over comment runs. All three
  are now iterative, with save output byte-identical and pinned by a golden
  fixture. Four GC root holes - frame varargs, `#t` with a `__len` metatable,
  `table.sort`'s array copy, and `with_restricted_env`'s swapped globals - each
  held a live `Val` across an operation that can collect; a `TransientRoots`
  registry now covers them and `validate_quiescent` requires it to be empty.
  `next(t, 0/0)` hit an `IndexMap` hash assert that fires in release. Pattern
  backreferences infinite-looped in the validator and wrote through a
  `*const`-to-`*mut` cast; the compile-time validator also read past the pattern
  end on inputs reachable straight from `find`/`match`/`gsub`/`gmatch`. Verified
  UB-free under Miri.
- **Untrusted save data.** Save files are user-editable and the bytecode inside
  them was previously trusted completely. A verifier behind a
  `VerifiedSavePayload` (no unchecked constructor) now checks graph and chunk
  invariants, every operand used as an index, jump targets, closure capture
  arity, and acyclicity, plus operand-stack discipline - a forged save whose
  chunk began with `OP_POP` or `OP_SWAP` previously passed every structural check
  and panicked the host on load. Rejections raise `LoadError::InvalidBytecode`.
  The same checks run on compiler output as a debug assertion, so the test corpus
  continuously proves the compiler emits only what the loader accepts. Two
  save-corruption bugs in the writer were exposed by this: both the bytecode and
  upvalue arenas assigned an id before pushing the entry, so a first-seen parent
  and child received the same id and a closure could silently restore the wrong
  program.
- **Unbounded string allocation.** `OP_CONCAT` charged nothing while
  `concat_helper` did `O(total bytes)` of work, and the surrounding loop is
  deliberately free, so building a 1 MiB string reported `Cost used: 0` and
  completed under `--limit 100` - a host could not defend by lowering the budget,
  because the cost was zero at any budget. Closed by the 16 MiB cap above,
  enforced both at interner admission and in every expanding producer (concat,
  `table.concat`, `string.format`, all three `gsub` branches, `gmatch`'s
  leading-`^` rewrite, `print`, host `push_bytes`/`push_string`, compiled
  literals). Checking only at intern time is too late - the dangerous `Vec`
  already exists by then.
- **Call dispatch.** A method or function call whose callee was not a plain name
  and which had a call as an argument dispatched the receiver instead of the
  method: `("ab"):find(id("b"))` raised "attempt to call a string value".
  `OP_MARK_CALL_BASE` was emitted before the callee was evaluated, so it had to
  guess how many values the callee had left on the stack, and the guess covered
  exactly two shapes. The marker now comes after, where the answer is invariant.
- **Cost accounting.** Budgets are enforced at the exact operation boundary
  rather than in batches of 64, so a script can no longer run dozens of ops past
  an exhausted budget; pending cost flushes before any reentrant call.
  `table.move` and `table.insert` charge per element instead of a flat 1
  (`table.move({}, 1, 2^30, 1)` was ~10^9 operations for cost 1). `table.sort`
  charges before sorting, not after. `consume_cost` saturates instead of wrapping
  a `u64` charge through `i64` and *raising* the budget.
- **Table operations.** `table.insert` at a position used `shift_remove` +
  `insert` per element, making one `table.insert(t, 1, v)` on a 50k array roughly
  10^9 memmoves, and left `pairs` order reversed; it now carries a value forward
  in place. `table.sort`'s default comparator silently accepted incomparable
  operands where reference raises a type error.
- **Multi-value rules.** A tail `...` now expands in non-local assignment and
  generic-`for` setup. Table constructors follow Lua's rules - only the final
  list field expands (`#{7, f()}` was 2, now 4) - via a `NewTableTracked` opcode
  recording the table's exact stack base, fixing crashes on nested constructors.
  Call boundaries enforce the 255 argument/result ceiling instead of wrapping a
  `u8` count.
- **Closures.** The compiler omitted `CloseUpvalues` when leaving a `do`/`if`
  block, at each `for` iteration, and on `break`, so a captured local's slot
  could be reused and observed with a later value.
- **Errors and tracebacks.** Errors carried no position, rendering `0:0:
  internal error: oops` where reference gives `input:1: oops`. Only `OP_CALL`
  refreshed `CallInfo.ip`, so tracebacks blamed the wrong caller line for errors
  inside iterators and metamethods. Multi-line calls were attributed to their
  closing line. `line_info` drifted out of alignment with `code` on essentially
  any real script, corrupting stack traces and the serialized line table.
- **Pattern conformance.** `matchdepth` leaked a level on six tail-call
  continuations and never reset between anchor positions, so a 250-byte subject
  died on its first `find`. `%f` treated slice-start as string-start, so
  `("abcd"):gsub("%f[%w]%w", "X")` gave `"XXXX"` instead of `"Xbcd"`. Position
  captures returned an empty string or panicked; escaped uppercase classes
  matched the wrong character (`%E` matched `"e"`); `%s` missed vertical tab;
  patterns ending in `%%` were rejected; character classes now close with
  reference's do-while, so `[]]` contains `]`. `gsub` no longer re-anchors a
  leading `^` to every remainder, and `gmatch` treats it as a literal caret.
- **Stdlib validation.** Optional arguments treat an explicit `nil` as absent
  like both references, so `("a.b"):find(".", nil, true)` no longer raises.
  `tonumber` parses the Lua number grammar including hex floats at the extremes
  (bit-exact against lua5.2/5.4), `getmetatable`/`setmetatable` honor
  `__metatable`, and `pairs` uses the builtin `next` so rebinding global `next`
  no longer breaks it. `string.format` is rewritten to Lua 5.4's error contract
  and full conversion set with reference-exact payloads.
- **Lexer conformance.** `skip_comment` recognised only `--[[`, so a `--[=[`
  body was lexed as live source - silent execution when the body was valid Lua.
  Bare CR was mishandled throughout. String literals now decode `\ddd`, `\xXX`
  and `\z`, and unknown escapes are a syntax error.
- **Semantics vs 5.4.** `for` control expressions evaluate in the enclosing
  scope, so `local i = 5; for i = i, 7 do` prints `5 6 7`. NaN ordered
  comparisons return false (`partial_cmp`'s `None` mapped to `Equal`, so `<=` and
  `>=` both returned true). `1 % math.huge` is `1.0`, `math.modf(inf)` has a zero
  fractional part.
- **Miscellany.** `_G` no longer stringifies keys, so `_G[1]` and `_G["1"]` are
  distinct. `Val::RustFn` has real value identity - `print == print` was false
  and host functions were unusable as table keys. A string `__index` handler
  chains instead of raising. Interned strings count toward the GC threshold, so a
  string-only workload no longer grows the heap unbounded. An explicit
  `gc_collect()` no longer re-enables automatic GC after `gc_disable_auto()`.
  `with_restricted_env` restores globals even if the closure panics. `on_error`
  fires for a host-direct `RustFunc` failure. The CLI rejects an invalid
  `--limit` instead of silently running unbudgeted.

### Performance

- `gmatch` no longer recopies its subject or recompiles its pattern every
  iteration, so a full scan is linear rather than quadratic:
  `examples/strings/patterns.lua` went 160ms to 60ms, more than absorbing the new
  per-primitive charging. Compiled patterns are cached under a bound on both
  entry count and total bytes, cleared on collection - without the bound a script
  using many distinct patterns grew host memory without limit.
- Closure upvalue lists are shared rather than cloned per call, literals are
  interned and inline caches shared once per `(State, Bytecode)`, global writes
  are cached per site, `pairs` iterates through a validated cursor, return values
  slide over the dead frame instead of round-tripping a `Vec`, and finalize
  strips dead instructions. Against 0.3.0 on the same host, `calls/many_literals`
  went 574ms to 57ms, `parse/large_source` 31ms to 8ms, `globals/write` 112ms to
  32ms and `fields/miss` 149ms to 77ms. `fields/same_obj_read` regressed 112ms to
  169ms; this is known and accepted for this release. See the README table for
  the full set.

## [0.3.0] - 2026-05-12

### Added

- Added `examples/strings/literal_find.lua` to track literal
  `string.find` performance through the examples and hotbench paths.
- Added `examples/alloc/record_tables.lua` to track larger record-shaped
  table constructor allocation and promotion costs.
- Added a `--quiet` / `-q` CLI flag to suppress the `Cost used` summary
  for harnesses that run many short-lived scripts.

### Fixed

- `table.move` now handles overlapping same-table moves that shift the
  source range to the right without clobbering unread values.
- `select` now handles negative indices by counting from the end and
  rejects zero or too-negative indices instead of returning all args.
- Global `unpack` now supports the optional `i, j` range arguments,
  matching the already-supported `table.unpack` behavior.
- `table.concat` now rejects non-string and non-number elements instead
  of coercing every Lua value with display-string semantics.
- `tonumber` now supports the optional base argument for bases 2 through
  36, including signed strings and invalid-digit nil results.
- Unparenthesized Lua calls with a literal string or table constructor
  argument now compile instead of panicking in the parser.
- `State::set_top` now accepts negative stack indices instead of
  panicking for otherwise valid relative-top operations.
- Table constructors now accept identifier-starting array entries like
  `{x}` and `{x.y}` instead of treating every identifier as `name =`.
- Empty string patterns now match Lua boundary behavior in `string.find`,
  `string.match`, `string.gmatch`, and `string.gsub`.
- Dotted method declarations like `function mod.sub:run()` now compile
  and bind the method on the final receiver table.

### Performance

- `string.find` now uses the plain substring path for patterns with no
  magic characters even when `plain` is omitted. The literal path also
  avoids copying the subject and pattern before searching.
- `string.sub` no longer copies the full source string before slicing;
  it copies only the returned byte range.
- Fresh `State` startup reserves the standard-library globals, string
  pool, and large library table capacities up front.
- String interning now uses an in-crate pinned chunked hash instead of
  `DefaultHasher`, reducing short-string hashing overhead and removing
  dependence on the standard library's unspecified hasher choice.
- `string.gsub` string replacements now append directly into the output
  buffer and patterned substitutions reuse capture storage across
  matches, reducing per-match allocation churn.
- `type`, `tonumber`, and already-string `tostring` avoid unnecessary
  Rust string allocations in common cases.
- Base standard-library Rust functions install directly into the global
  table instead of round-tripping through the Lua stack during fresh
  `State` startup.
- Standard-library module tables now register Rust functions and numeric
  constants through a direct string-key table path instead of pushing
  each key/value pair through the Lua stack.
- Table constructors with more than four static fields now emit
  `NewTablePresized`, allocating map-backed storage at the final
  constructor size instead of promoting after the inline table fills.
- Larger pure named-field table constructors now use bytecode-level
  key templates and pinned field initialization, reducing repeated
  key lookup work while preserving nil-removal behavior.

### Testing

- Split the Rust differential harness into smaller per-test buckets so
  `brokkr check` stays under its 20s per-test timeout. `diff_test.sh`
  now accepts explicit file or directory subsets while keeping its
  default full example sweep.
- The recursive example integration test now runs the already-built
  `dellingr` binary and splits hotpath examples into per-file tests,
  avoiding repeated `cargo run` invocations and the same per-test
  timeout pressure.
- The differential and recursive example harnesses now run `dellingr`
  with `--quiet`, avoiding one extra output line and filter pass per
  process.
- Rust differential test buckets now build the release `dellingr`
  binary once and reuse it, instead of invoking a release build from
  every bucket.
- Rust differential test buckets now rely on brokkr's per-test timeout
  instead of wrapping every `dellingr`, `lua5.2`, and `lua5.4` process in
  `timeout(1)`.
- `diff_test.sh` now uses process-unique temporary output files so
  parallel Rust differential buckets do not race on shared `.diff_test_*`
  paths.
- The hotpath benchmark harness now reports `state_new_us`, making fresh
  `State` startup cost visible alongside parse and call timings.
- Table constructor tests now cover templated nil-field removal and
  duplicate named-field fallback behavior.
- The hotpath benchmark harness now reports setup-only key/value output
  for scripts without a `_bench` function, and `hotbench.sh` preserves
  setup/final heap and object counters in its filtered output.

## [0.2.0] - 2026-05-07

### Added

- `Anchor`: retain Lua values across host calls without touching globals.
  See `State::anchor*`, `push_anchor`, `call_anchor`, `release_anchor`.
  ([6837ccb](https://github.com/folknor/dellingr/commit/6837ccb))
- `Engine` / `Program`: compile Lua source once, share the immutable
  `Program(Arc<Bytecode>)` across many `State`s. `State::load(&Program)`
  loads it as a callable closure.
  ([e0bef7b](https://github.com/folknor/dellingr/commit/e0bef7b))

### Changed (breaking)

- `State::set_table_raw` argument order now matches `lua_rawset`: value
  on top of the stack, key below. Previously reversed.
  ([eeeb4ad](https://github.com/folknor/dellingr/commit/eeeb4ad))
- `State` is now `Send` (not `Sync`). `HostCallbacks: Send` and the
  user-data slot is `Box<dyn Any + Send>` - any `Rc` / `RefCell` in
  callbacks or user data must become `Arc` / `Mutex`.
  ([e0bef7b](https://github.com/folknor/dellingr/commit/e0bef7b))

### Fixed

- Method-dispatch inline caches no longer survive a `string` (or other
  builtin) rebind or a `with_restricted_env` swap. The cached library
  pointer used to bypass the new binding for the lifetime of the cached
  closure - notably, a host could pre-warm a `s:method()` call site
  outside the sandbox and the cached method would still resolve inside.

### Performance

- String-heavy workloads ~2x faster: O(1) interner, chained `..` lowers
  to one `OP_CONCAT(n)`, concat buffer pre-sized.
- Inline caches now cover `obj:method()` and `s:method()` dispatch on
  top of field reads and writes.
- Numeric integer indexing fast path on hash-storage tables
  (`tables/numeric_index` 112ms -> 73ms).

## [0.1.0] - 2026-05-05

Initial release.
