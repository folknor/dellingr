# Calls back into Lua: the native-stack guard

Every call made from Rust into a function runs on the native stack and
counts against `MAX_NATIVE_CALL_DEPTH`. What one such level costs is the sum
of the fixed frames on the compiled path that made the call: the dispatch
loop, the opcode handler, the metamethod or library code between them, and
`call_unguarded`. docs/limits.md, "Envelope", promises that every limit at
once fits a stated thread size, and `tests/native_stack.rs` backs that
promise by running representative paths to the limit. The guard tracks
individual call sites and the ordered paths chosen for the tests:

- `reference/native-calls.toml` is the inventory: every function that can
  reach a call back into Lua, every call site between them (an edge), and
  every scenario of the test with the ordered edges of its path.
- Every call to an inventoried function in `src/` carries a
  `native_call!("<edge-id>", call)` wrapper naming its edge.
- `scripts/native_calls.py` checks the inventory against the source and the
  test and prints `ok` when they agree; `brokkr check` runs it as the
  `native-call-inventory` script check. Fixture tests for the lexical model
  run through `scripts/test_native_calls.py` as a separate script check.
- The `native-call-marker` textlint rule in `brokkr.toml` flags any call to
  an inventoried name without a marker, so an editor or a plain
  `brokkr check` points at the line before the script's report is read.
- The `native-call-method-value` textlint rule flags qualified method values
  on `State`, `Self` and `Frame` using the same inventoried names. The script
  checks that its alternation stays current too, and that it scans the same
  files and regions as the call rule. This is a tripwire for
  turning a direct method call into an invisible function-pointer call.

With `native-call-trace` disabled, the marker macro expands to exactly the
original call expression. It introduces no block, local, closure or guard:
frames that stay live across a native re-entry are size-sensitive (docs/limits.md,
"Native stack"), and `brokkr test native_bytes_per_level` in the dev and
release profiles must report the same numbers before and after.

The debug-only `native-call-trace` feature records each executed marker in a
thread-local union while an observer is active, and keeps a stack of live
markers using guards around the call expressions. Only `record` constructs
a guard. It belongs to the recording thread and checks reverse drop order
by stack slot, since recursive calls can repeat a marker name. The guard
is established before Rust evaluates the wrapped call expression, including
its arguments.
Arguments to a wrapper must not call back into Lua, or a re-entry during
argument evaluation will be attributed to that edge. The lexical inventory
check cannot prove this effect property: tracing whether arbitrary Rust
expressions can reach Lua requires following calls and callbacks, while a
syntax ban on calls in arguments would also reject harmless helpers. Review
argument effects when adding a wrapper. No State field or snapshot data is
added. The feature requires debug assertions. The curated
`native-call-coverage` check shape runs only `native_call_edge_coverage`.
It checks guard order, then executes every scenario with all chains and
leaves. At each run's first scenario descent witness, before further
cycles, chains or leaves run, it checks that the live marker stack
contains the expanded inventory path in order.
Completed calls cannot satisfy that assertion. Separately, the whole-run
union must contain every non-excluded edge. Its enlarged test stack
is for observation, not evidence for the shipped envelope.

## The inventory

The functions are the caller closure of the two execution boundaries:
`State::call_unguarded`, which every call made from Rust goes through, and
`State::invoke_rust_fn`, which runs every Rust callback. The closure stops
only at roots, functions that are also entered from outside the lexical call
graph, each listed with its kind and the evidence for it:

- `callback`: a library callback, entered through a function pointer by
  `invoke_rust_fn`. A callback written as a closure in a registration list
  (`("name", |state| { ... })` or `add!("name", |state| { ... })`) is a
  function of its own named `lib:name`, prefixed with its library
  (`lib:table.sort`; the base library has no prefix, `lib:print`).
- `host-api`: a `pub fn` on `State` that a host, or a host callback, calls.
- `binary`: the CLI's `main`.

Both kinds of entry poll the host interrupt: Lua call admission, and Rust
callback entry at the top of `invoke_rust_fn`, before any
callback bookkeeping changes. A refusal there propagates to the existing call
boundary or dispatch unwind without invoking the callback, so the poll adds
no native call edge or callback frame. What the polls and the library's own
safepoints bound is stated once, in docs/budget.md, "Stopping a script from
the host" (mirrored in `vm/interrupt.rs`).

An edge id is `caller->callee`, with a `:tag` when one caller calls one
callee from several sites (`run_frame->reg_get_field:field` and `...:self`).
Each edge is either covered or excluded:

- covered by the scenarios whose path runs it, or by the `chains` or
  `leaves` it names (the metamethod chain kinds and deepest-point work in
  `tests/native_stack.rs`, for edges that only those reach);
- or `excluded`, with the reason the call can never reach Lua from that site
  (the default sort comparison, a raw `table.move` copy)
  or why it lies outside the envelope (the CLI's own call).

A scenario's path is one recursion cycle: it starts at an edge out of
`call_unguarded` and ends with an edge into it. Consecutive edges must
connect, except that an edge into `invoke_rust_fn` may be followed by an
edge out of a `callback` or `host-api` root, the function pointer the
callback was entered through. Named `[segment]` runs of edges keep shared
prefixes in one place; `@name` in a path expands one. A cycle can take
several native levels: its number of edges into `call_unguarded` must
equal the scenario's `native` field in `tests/native_stack.rs`.

The scenarios cover edges across the function pointer boundary by sampling
combinations. For example, ordinary calls, callable tables, tail calls and
tail calls to callable tables all exercise the same sort comparator. The
pattern replacement function runs under both ordinary and tail calls.
Generic-for dispatch runs the `ipairs` iterator and a host callback.
Even within a callback, scenarios can split coverage across registrations.
For example, `table.unpack` exercises length and global `unpack` exercises
an indexed read. A new pairing of entry and body can change the frames live
within one level without adding any edge. Repeating or mixing listed cycles
cannot establish the size of that pairing. Review such combinations when
changing call dispatch or a callback with a large frame.

## What the script checks

- The inventoried functions are exactly the computed caller closure, and a
  function without callers in `src/` is a classified root. The script checks
  that `evidence` is present and leaves its text to review. For named
  callbacks it checks the `RustFunc` signature and a use as a value.
  Registration closures (`lib:` roots) skip those two checks. A
  host-api root is a `pub fn` on `State`, a binary root is `src/main.rs`'s
  `main`. Conversely every `pub fn` on `State` in the closure is a host-api
  root, whether or not it has callers. These are the Lua-reaching entries
  `scripts/poison_contract.py` holds to the `State::guarded` shape
  (`reference/error-reporting.md`, "Panics and poisoning").
- No function in that closure, either execution boundary, `run_invocation`
  or `Frame::run` carries `hotpath::measure`, bare or under the
  `cfg_attr(feature = "hotpath", ...)` form measurement sites use. Its guard
  would remain live across native re-entry and include the nested script's
  work in its time.
- Every call to an inventoried function has exactly one `native_call!`
  wrapper, and the wrapper's caller and callee are the enclosing function and
  the called one. Every wrapper contains exactly one inventoried call, every
  edge id marks exactly one call, and every call site of one pair is tagged
  when there are several. A stray `// native-call:` comment anywhere under
  `src/`, including test-only source files, is an error.
- Every edge is covered or excluded, never both; every chain and leaf an
  edge names exists; every scenario path connects and its native count agrees with the test.
- The scenarios in the inventory are exactly the `SCENARIOS` list of
  `tests/native_stack.rs`, and the chain and leaf names exist in its
  `CHAINS` and `LEAVES` lists.
  Names are read only from direct entry fields in active source text;
  commented-out entries and nested fields do not supply coverage. This is a
  lexical check; the `native-call-coverage` tracing check supplies the
  execution evidence.
- The textlint rule's pattern and `except` equal the inventory's names, and
  nothing outside the rule's `exclude` matches the pattern without being a
  call to an inventoried function. `src/compiler/` is excluded because it
  holds no State and its `Instr::call`, `get_table` and `set_table`
  constructors share names with inventoried functions; a call into an
  inventoried function from an excluded file is reported.

## The lexical model and the direct-call convention

The script reads source text, not a compiler call graph. It finds `fn`
items and their bodies, skips `#[cfg(test)]` items and out-of-line module
subtrees declared under `cfg(test)` or `cfg(all(test, ...))`, and
attributes a closure's body to the function that contains it, so a call
inside `self.guarded(|state| ...)` or `self.with_sort_segment(|state, base| ...)`
belongs to the enclosing function. Higher-order helpers that only invoke
such a closure (`guarded`, `with_sort_segment`, `with_rooted_values`)
can contribute frames to the measured path without their own inventory edges.
Test-like filenames alone never exclude a source file from scanning.

A call resolves by name and receiver. That is the convention re-entering
functions are called by, and new code should keep to it:

- `self.f(...)` inside `impl T`, and `Self::f(...)`, resolve to `T::f`;
- `state.f(...)` resolves to `State::f`, so a `&mut State` parameter is
  named `state`;
- `T::f(...)` resolves to `T::f`;
- a bare or module-path `f(...)` resolves to a free function;
- any other receiver resolves to every method named `f`, which is safe but
  may ask for markers on calls that cannot re-enter.

Method chains split over lines keep the name and its `(` on one line, as
rustfmt writes them. A wrapper that does not fit on one line is laid out by
rustfmt as `native_call!(`, the edge id and the call on three lines, so the
textlint tripwire accepts `native_call!` on the call's line or up to two
lines above it. The script checks wrapper containment exactly.

Calls through function pointers, closures and trait objects are invisible to
a lexical model, so each kind has a fixed answer. Rust callbacks are entered
only through `invoke_rust_fn`, which is a boundary. A closure handed to a
helper is attributed to the function that wrote it. A host closure
(`with_restricted_env`, the snapshot loader's setup) is host code, which
reaches Lua through the `host-api` roots. The table sort's heap runs over a
`HeapSortOps` trait whose `heap_less` is called through a generic receiver,
so the script resolves `ops.heap_less(` to every method of that name; only
`LuaSortOps::heap_less` reaches Lua, and the number and string backends'
methods of the same name never do. The `TableSortAccess` implementations
under `LuaSortOps` read and write raw. A new indirect call
that can reach Lua needs this guard extended before it lands.

A blanket ban on inventoried names used as values would reject the callback
registrations the inventory explicitly requires: the base ipairs iterator,
the base and table unpack callbacks, and string format. The method-value
tripwire therefore leaves free functions and other qualified owners to
review. Aliased owners, wrapped paths and new trait-object entry paths also
need review; this lexical rule is not a compiler call graph.

## Adding a path

When a change adds a call that can reach Lua, `brokkr check` reports the
unmarked call (textlint and script) and, for a new re-entering function,
that it is not listed. Then:

1. Add the function to `[[function]]` (with its `root` kind and evidence if
   it is entered from outside), the call site to `[[edge]]`, and wrap the
   call in `crate::native_call!("<edge-id>", call)`. Keep the argument
   expressions free of calls that can re-enter Lua, since the tracing guard
   is live while those expressions are evaluated.
2. If the edge opens a new path, add a `Scenario` to `tests/native_stack.rs`
   that recurses through it (its `native` and `meta` per cycle, a `DESCEND`
   inside the handler the path calls, and Lua checks of any returned value),
   its name in the `scenario_tests!` list there (one test per scenario), and
   a `[[scenario]]` with the same name and its path. If only a chain
   kind or a deepest-point item reaches it, name those on the edge instead.
3. If the call can never reach Lua, or is outside the envelope, mark the
   edge `excluded` with the reason.
4. Run `brokkr test native_bytes_per_level`, whose sweeps cover both
   profiles, to see the new path's bytes per level, and `brokkr check`, which runs the
   envelope in both profiles. Add the new row to the table below when you
   re-measure it (see "Current native bytes per level").

A path that leaves a dispatch arm (`run_frame->...`) must also record the
instruction as the activation's call site before anything on it can call,
or tracebacks and `print` locations name a stale line. The arms do not
record on every execution: `State::record_call_site` explains where each
existing path records, which for the table and length instructions is the
first line of their outlined handler-call function (`index_call`,
`newindex_call`, `len_call`). The resolvers before those calls
(`State::resolve_index`, `store_field`, `resolve_newindex`,
`resolve_length`) call nothing and have returned before the handler runs,
so they are not inventoried and add no frame to a path.

`python3 scripts/native_calls.py sites` lists every call site with its
marker, which is the quickest way to see what a change touched.

## Current native bytes per level

Run the on-demand probe `brokkr test native_bytes_per_level` for current
figures. The table below is historical. It predates changes to dispatch
and library frames and the addition of `tail_sort`, `tail_callable_sort`
and `tail_gsub_pattern_function`. It records the recurring stack of the
cycles measured at 7f8f5ae on bygg (x86-64 Linux)
with `rustc 1.102.0-nightly (65ce8611f 2026-11-18)` and that host's global
Cargo configuration. Release is Cargo's default release profile (the
repository sets no overrides). Dev's default and snapshot builds agree in
every row.

These are compiler-dependent measurements of one build, not limits and not
assertions of headroom for another build; a different compiler version or
flag set can move them. docs/limits.md, "Envelope", states what they are
checked against. Re-measure and replace the table (commit, host, `rustc -V`
together) when a change moves a frame on these paths; the measurement history
that led here is in [performance.md](performance.md).

A row can move with code off its source path (a release row has grown 144
bytes on a change confined to the string library), so a before/after delta
in one row does not by itself say the change grew a frame on that path.
Attributing one means disassembling the recurring path, shared callers
included: `scripts/frame_sizes.py` (`--calls` for call targets, `--body` to diff
two builds) reads static frame sizes on x86-64, but its prologue scan misses
dynamic frames and looped stack probes, and a frame-size diff locates a
change without explaining the compiler's choice.

Cells are bytes per scenario cycle. `index_rust` and `newindex_rust` take two
native levels per cycle; the others take one. The two `chain_` rows measure a
single metamethod table step and cost no native stack. Transient
deepest-point work is excluded; the full-depth envelope tests cover it
separately.

| Scenario | Dev, also snapshot | Release | Release + snapshot |
|---|---|---|---|
| `index_field` | 7120 | 528 | 560 |
| `index_method` | 7120 | 528 | 560 |
| `index_key` | 7200 | 656 | 688 |
| `index_rust` | 9376 | 1008 | 1040 |
| `newindex_field` | 7456 | 528 | 560 |
| `newindex_key` | 7088 | 528 | 560 |
| `newindex_rust` | 9712 | 1008 | 1040 |
| `length` | 6992 | 592 | 624 |
| `string_index_field` | 7120 | 528 | 560 |
| `string_index_key` | 7200 | 656 | 688 |
| `index_string_handler` | 7120 | 528 | 560 |
| `string_library_index` | 7120 | 528 | 560 |
| `host_get_table` | 8912 | 976 | 1008 |
| `host_get_table_string` | 8912 | 976 | 1008 |
| `host_set_table` | 8880 | 976 | 1008 |
| `host_call` | 8608 | 960 | 992 |
| `host_anchor` | 9184 | 1120 | 1152 |
| `host_invoke` | 9120 | 976 | 1008 |
| `host_tostring_bytes` | 9728 | 1328 | 1360 |
| `host_to_string_with_meta` | 9904 | 1376 | 1408 |
| `tostring` | 8864 | 1152 | 1184 |
| `print` | 9376 | 1328 | 1360 |
| `format` | 10464 | 1376 | 1392 |
| `error_tostring` | 9536 | 1440 | 1488 |
| `sort_comparator` | 10400 | 1424 | 1440 |
| `sort_comparator_right` | 10400 | 1424 | 1440 |
| `sort_comparator_sortdown` | 10400 | 1424 | 1440 |
| `callable_rust` | 10592 | 1504 | 1520 |
| `tail_rust` | 8736 | 944 | 976 |
| `tail_callable_rust` | 8928 | 1024 | 1056 |
| `sort_metamethods_comparator` | 10128 | 1520 | 1552 |
| `sort_metamethods_length` | 8624 | 1152 | 1184 |
| `sort_metamethods_read` | 9648 | 1264 | 1296 |
| `sort_metamethods_write` | 9616 | 1264 | 1296 |
| `insert_length` | 9040 | 1216 | 1248 |
| `insert_shift_read` | 9152 | 1168 | 1200 |
| `insert_shift_write` | 9136 | 1168 | 1200 |
| `insert_value` | 9136 | 1168 | 1200 |
| `remove_length` | 8992 | 1152 | 1184 |
| `remove_read` | 9104 | 1104 | 1136 |
| `remove_shift_read` | 9104 | 1104 | 1136 |
| `remove_shift_write` | 9088 | 1104 | 1136 |
| `remove_clear` | 9088 | 1104 | 1136 |
| `concat_length` | 9520 | 1200 | 1232 |
| `concat_read` | 9632 | 1152 | 1184 |
| `move_read` | 9200 | 1200 | 1232 |
| `move_write` | 9184 | 1056 | 1088 |
| `unpack_length` | 8784 | 1088 | 1120 |
| `unpack_read` | 8896 | 1040 | 1072 |
| `gsub_empty_function` | 9824 | 1680 | 1712 |
| `gsub_plain_function` | 9648 | 1632 | 1664 |
| `gsub_pattern_function` | 9888 | 1856 | 1824 |
| `gsub_pattern_captures` | 9888 | 1856 | 1824 |
| `gsub_empty_table` | 9792 | 1536 | 1568 |
| `gsub_plain_table` | 9616 | 1488 | 1520 |
| `gsub_pattern_table` | 9856 | 1712 | 1680 |
| `tfor_lua` | 7040 | 640 | 672 |
| `tfor_ipairs` | 8672 | 992 | 1024 |
| `tfor_host_iterator` | 8672 | 928 | 960 |
| `chain_index` | 0 | 0 | 0 |
| `chain_newindex` | 0 | 0 | 0 |

Among those measurements the largest recurring cycle was `callable_rust` in dev and
`gsub_pattern_function` (and its equal `gsub_pattern_captures`) in both
release columns. Both chain steps measured zero in those builds.
