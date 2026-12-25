# Benchmark, check, CLI and script defects

1. An entry is removed entirely when completely resolved. No historical record
   stays here.
2. Stable IDs never change and are never reused; removal leaves a gap.
3. An entry adjudicated against, verified incorrect, or whose outcome is that no
   action is taken owes comments at the code sites it names - and, where the
   claim touches a documented contract, the relevant `reference/` or `docs/`
   page - before the entry is removed, so the finding is not hunted again.
4. Once all findings are resolved, the file gets deleted.
5. Finding IDs are never written into the code or other documents. They are
   stable only until this document is drained; the next hunt writes new ones,
   and they are never deduplicated through git history. Carry the context
   inline instead.

The hunters read the source at bb6b4c9 and did not build or run the VM, its
tests or its benchmarks. Every reproduction and expected value is derived from
the code unless an entry says otherwise. An entry reported from several scopes
carries each hunter's account.

The tooling hunter also ran the Python checkers on synthetic source strings and
the two Lua bench drivers with in-memory substitutes; entries say where.

## TOOL-001 - The benchmark driver accepts a false result as a verdict

Scopes: `tooling`; in the performance hunt, `host-boundary`.

### Account from `tooling`

`brokkr.d/bench.lua` promises to return the workload's success line and fail if there is none. Its final pattern requires only a colon and a space on the last line. I supplied `tables/sort: 39: false` on stdout and `warm_avg_cost=123` on stderr for the wall sort registration. The driver returned the false line normally. Even `warning: incomplete` qualifies. Iteration agreement will accept a stable failure. This matters for actual registered examples including sort, sort_proxy, queue and deep_stack. They print a computed boolean and can exit zero with false. The corpus explicitly rejects this result, but a benchmark can run an older commit independently of that gate.

Require the expected workload label and a final true field, reject explicit false lines, and preserve the intermediate result in the verdict. Add failing fixtures for false, an unrelated colon line and a wrong workload. Keep the special label for the shared large_source file. The negative fixture today omits the colon entirely.

Two related limitations have different contracts.

* `versus.lua` expressly judges exit status alone. It will also time a false result or a process that prints nothing and exits zero. That is consistent with its header, but the README ratios then give no evidence both implementations finished the intended work. Check the workload's success flag independently of implementation-specific number rendering. The external runs also inherit any Lua startup configuration the launcher passes along. The corpus deliberately supplies `-E` to both reference Luas.
* The seconds-scale footers print constant true and discard all results. The harness requests zero returns from cold and warm calls too. A wrong numeric result in the measured kernel will generally leave a perfectly stable verdict. This is a limitation of the current success criterion. A result from an existing call, verified outside the timed loop, would give the verdict meaning beyond completion.

### Account from `host-boundary` (performance hunt)

**Measurement blind spot.** The record script sums the callback results but the outer loop discards the sums and prints a constant success line. The invoke fixtures do verify the sum. Give a new record scenario a checked aggregate, field writeback checksum and post-error prefix checks. The existing harness and functions are enough to demonstrate the path, not the game-wide share of time.

## TOOL-002 - Snapshot save skips the fixture's verifier and compares only endpoints

Scopes: `tooling`; in the performance hunt, `snapshot`.

### Account from `tooling`

The module contract in `src/bin/dellingr-bench.rs` says the driver calls the optional verifier and a verifier error fails the run. Both registered snapshot_save files define one. `scenario_loop` returns `snapshot_save_loop` directly. That function never calls `run_verify`. A saveable fixture with `count = 2` and `function verify() error("bad graph") end` still gets a true verdict. The unit test named `snapshot_scenario_drivers_run_and_verify` tries a failing verifier only for load.

There is a second independent gap. The files say every save of the unchanged State must be byte-identical. Only the first and last buffers survive to the comparison. For three saves A, B, A the run passes, even if B was empty. The same hole exists for the interior of the registered 20 and 2000 saves. Compare every result with a retained reference and run the verifier outside the measured work. The fixture describes the restored graph, so checking a round trip of the saved bytes would also catch a consistently wrong encoding. For load, remember before saving whether verification is required. Looking up an optional verifier only on the restored State silently accepts a restore that loses the verifier itself.

### Account from `snapshot` (performance hunt)

**The benchmark has a coverage gap.** The save driver reports a repeated-save mismatch only if first and last differ. The load driver does not exercise sibling isolation, mutation, per-restore callback execution or large closure populations. These are test and measurement observations, not VM bugs.

## TOOL-003 - WARM reports different work from measured_us

Scope: `tooling`.

`brokkr.d/host.lua` explicitly recommends either the WARM phase or measured_us for attributing a change to the operation itself. `run_scenario` puts the markers around all of `scenario_loop`. Each arm starts and stops its own clock inside that interval. For example:

* many_chunks includes compiling, loading and executing 1000 programs, a settling collection and the Lua verifier in WARM. Only the following collections count towards measured_us. The small profile requests only 200 collections after that same 1000-program build.
* snapshot_load includes a full collection, making the input save, verifying the last restored State and dropping it. The timer excludes all of those. snapshot_save includes the preliminary collection and final comparison in WARM.
* compile includes copying the generated source in WARM. The invoke forms include anchoring, stack checks and validation.

The SETUP duration likewise ends before driver-specific preparation. A compilation change can appear in the GC phase and a save change in the load phase. Whole-process walls still mean what the drivers say. The historical wall comparisons in `reference/performance.md` do not become loop-only measurements through division by count.

Split each driver into preparation, timed work and validation. Have one shared timing function own both markers and the clock, with FIFO writes outside the clock. Test event order with an in-memory marker sink. The process-wide hotpath guard also includes preparation and validation, so its distribution needs separate interpretation even after correcting the markers.

## TOOL-004 - Snapshot load times count loads and count minus one drops

Scope: `tooling`.

`ScenarioKind::SnapshotLoad` and both snapshot_load fixtures say each restored State is dropped with teardown included. The assignment to `restored` drops only its predecessor, after constructing the next State. The final State lives past `start.elapsed()`. At count one there is no timed teardown. At the small scale there are 19 for 20 loads. Two restored heaps coexist during replacement. The outer wall includes the last drop. Drop each result in the loop and perform an independent validation load outside it, or explicitly time the final teardown separately. Snapshot save also times a one-off full clone of the first output and excludes disposal of its final buffers. Keep validation bookkeeping separate when defining the replacement measurements. Use new scenario names for changed drivers so old and new work cannot pair.

## TOOL-005 - The same pinned host_records file selects different host operations across commits

Scope: `tooling`.

The commit-floor comment in `brokkr.d/bench.toml` promises refusal when an old harness cannot measure the specified work. Both host_records entries admit 221a609. At that commit `host_decode` issues eight separate `State::raw_field` calls. The diff at 8db1c49 switches to one `State::raw_fields` batch. The current driver passes the same file to either commit, the host directive is recognized by both, and the sum and Lua verdict agree. Neither the preflight nor a result key distinguishes these operations. An unbound comparison can therefore attribute a change in the Rust caller to the VM. The batch experiment in the performance record explicitly identifies the two callers and is a valid intentional comparison. The problem is automatic pairing across that change. The hotpath example's header still names the old singular API.

Give the host operation a versioned identity just as host scenarios have. Set the batch floor to 8db1c49 and split the stored identity for the current callback, preserving a distinct scalar workload if desired. A floor alone does not invalidate old stored records.

## TOOL-006 - COLD is already warm, and the warm average discards a remainder

Scope: `tooling`.

The harness module and phase comment call COLD the first invocation. The same State just ran the entire top level. In bench/arithmetic.lua the reported cold call is invocation 31. In examples/tables/sort.lua it follows 20 loop calls and one call inside print. Cache state, allocations and mutations survive. It is the first host call after the footer. Rename the phase and metrics accordingly or explicitly measure the first invocation separately. Removing the footer would change the defined wall workload.

`warm_avg_cost` uses unsigned integer division, while cost_per_us uses the full total. A stateful function alternating two costs one unit apart can average 0.5 units above what is recorded. The metric test itself supplies 123 over 20 and expects 6. This is a lossy fingerprint, especially when the driver requires only that key. Label it as floor or use total and iteration count as the exact fingerprint. The total is already emitted.

## TOOL-007 - The bench drivers trust malformed or mismatched records

Scope: `tooling`.

Both Lua readers accept any matching key, keep the last duplicate and treat failed number conversions as text. `warm_avg_cost=unknown` passes the presence check. In host.lua, `measured_us=unknown\ncount=42\n` paired with `host/compile: 42: true` returned the compile verdict normally when I supplied the state_new file. The scenario KV can be absent or disagree, and neither script checks the target against the bound file. The count comparison protects only agreement between two reported fields. This undercuts the stated protection against mismatched harnesses and incomplete reports. Require typed, unique mandatory fields and tie the verdict and reported identity to the selected registration. Spell out precisely which older schemas remain admissible. The existing exception for an unbound missing meter is intentional.

The producer also writes the target path verbatim into a line protocol. A legal Unix path containing LF splits the target and can supply additional keys. A non-UTF-8 path panics earlier in `env::args()`, despite the stated usage and run failure statuses and the use of OS bytes for the chunk name. Reject unrepresentable arguments explicitly or use an escaped path representation. This is a harness issue, separate from the ordinary CLI's OS-string parsing.

## TOOL-008 - The marker FIFO writer can overwrite an ordinary file and claim success

Scope: `tooling`.

`write_fifo` opens any existing writable path with O_NONBLOCK and writes from offset zero. An ordinary file accidentally configured as BROKKR_MARKER_FIFO loses its prefix, may retain a stale tail, and gives a successful run with no sidecar reader. A sink that discards all bytes also succeeds. The claimed failure for an unusable configured FIFO needs a check of the opened handle's file type before the first write. For a real FIFO, timestamps are taken before writes that can wait for room. Stalls on START can appear inside a sidecar interval even though the inner timer excludes them. The clock origin is entry to Rust main, so loader and process startup time before main is absent when aligning with external process samples.

## TOOL-009 - Malformed scenario declarations can disappear

Scope: `tooling`.

`scenario_kind` promises errors for malformed and repeated directives. It trims the end before matching a prefix ending in a space. A line containing only `-- Harness scenario:` or the same line with trailing spaces is ignored. Put it next to a valid directive and the pair is accepted. Put it in a file with a normal _bench and the workload path runs. The corpus helper `scenario_kind_of` repeats the mistake. Recognize the reserved marker first and then validate its complete payload. The scenario registration test also accepts count 100000001, which the harness refuses, and checks setup alone, so a missing step or source can pass its runnable check. Share the parser and fixture preflight with the harness.

## TOOL-010 - Snapshot bench input depends on the path of the checkout

Scope: `tooling`.

The driver tests show absolute file arguments. `run_scenario_setup` uses that path for the chunk name. The saved world.step and verify closures retain source names, which `src/vm/save_state.rs` writes into bytecode. Consequently identical pinned fixture contents under different roots can change save_bytes and the load input. Clearing count does not strip this metadata. This is a measurement dependency, not a VM replay discrepancy. A stable logical chunk name would remove it in a new scenario version.

## TOOL-011 - The safepoint check accepts loops with no poll or decision

Scope: `tooling`.

I exercised all three of these against `safepoint_loops.check_sources` as bodies in a scoped library file. Each returned an empty problem list.

```rust
for Line { a } in xs { work(a); }
loop { let probe = || state.poll_interrupt(); }
loop { for i in 0..0 { state.poll_interrupt()?; } }
```

These are lexer fixtures, with the types and surrounding functions omitted. The first opening brace is taken as the loop body. The struct pattern therefore ends the scan before the word in and the checker skips the for as a non-loop. The other examples contain a lexical poll in a closure never invoked or an inner loop never entered. The outer loop can run forever without polling. A multiline while condition with a block can similarly be mistaken for the body. The checker disclaims proving execution bounds, but even the direct-body syntactic rule fails here. Parse the actual loop nodes, and require a separate decision for polls delegated to nested loops or closures. This preserves the documented escape hatch for a reviewed callee.

## TOOL-012 - Public State methods taking host code can miss the poison guard check

Scope: `tooling`.

`reference/error-reporting.md` explicitly includes fn pointers and closure bounds taking a mutable State. Using the checker fixture convention of empty review lists, I passed these two methods separately to `poison_contract.check_sources` and got no problems.

```rust
pub fn execute(&mut self, f: fn(&mut crate::State)) -> Result<()> {
    self.check_usable()?;
    f(self);
    Ok(())
}
pub fn execute(&mut self, f: impl FnOnce((), &mut State)) -> Result<()> {
    self.check_usable()?;
    f((), self);
    Ok(())
}
```

MUT_STATE requires the bare name immediately after mut. STATE_CALLABLE stops at the first nested parenthesis. Both methods can execute host code with the State and lack the whole-body guard. Neither uses the documented generic or external-trait exception. Also, `returns_result` recognizes only an outer type literally named Result. A reviewed infallible method changing to a fallible alias can keep its exemption. Check type paths and nested arguments structurally, and require positive identification of the reviewed infallible signature.

## TOOL-013 - The shared Rust scanner can hang on incomplete source

Scope: `tooling`.

In `native_calls.sanitize`, a missing raw string terminator returns -1 from find. With zero hashes the computed next position is zero. A source beginning with an unterminated raw string repeats forever. The escaped character-literal branch likewise resets to zero when its closing quote is missing. This affects native_calls, poison_contract and safepoint_loops. The gate can stall while trying to diagnose an ordinary incomplete edit. This follows directly from the index arithmetic. I did not run a hanging case. Reject missing delimiters with an offset and enforce forward progress in every branch. The 24-character prefix slice also misses valid raw strings with sufficiently many hashes, exposing their contents to the code scanner.

## TOOL-014 - Native inventory evidence can be lexical coincidence

Scope: `tooling`.

* `Source.calls` requires the method name right against the dot or separator. I confirmed that `self. call_unguarded()` inside an impl State method yields no caller in the computed closure. A comment after the dot has the same effect after sanitization. The token is classified as a free call. The independent textlint can catch an unmarked occurrence on an ordinary line, so this is specifically a hole in caller derivation and poison checking. A method turbofish containing parentheses such as `state.invoke::<_, ()>(...)` also exceeds CALL's pattern. Textlint and the graph use different generic argument patterns.
* `check_root` accepts an unrelated local binding named after a callback as evidence of value use. The regex sees the identifier in `let callback_name = 0;`. It does not connect that occurrence to the function. For lib: roots it returns without checking any registration beyond the tuple-like shape recovered by closure_callbacks. Runtime tracing is useful independent evidence for covered edges.
* `scan_test_lists` silently skips a direct entry whose name uses a constant or a raw string instead of an ordinary quoted literal. It never requires one parsed name per entry. For a newly added scenario that can hide an inventory omission from this lexical check. The separate native-stack registration and trace tests constrain what can survive the whole gate.
* `source_files` drops src/bin before the legacy-marker check. The reference promises stray legacy comments are rejected anywhere under src, including tests. Excluding host binaries from the VM call graph is intentional. It also excludes them from this separate assertion. The reference statement that only main.rs calls guarded methods likewise needs the host-binary qualification already present in brokkr.toml.

There are now separate Rust tokenizers in native_calls, test_tree_anchor and test_conventions, plus textlint patterns. I would replace the handwritten Rust scanners with a shared syntax-tree pass over modules, attributes, signatures, call expressions and loop bodies. Preserve explicit conventions for unresolved receivers, macros and callback roots. Reject unsupported forms in claimed inventories instead of dropping entries. Keep trace evidence as an independent test of actual execution.

## TOOL-015 - The native-stack inventory does not list every path

Scope: `dispatch`.

Severity: low (an overclaim; the thread sizes are not in danger). Confidence:
high that the path is unlisted, moderate on its size.

Claims broken:

- `docs/limits.md`, "Envelope": "the unit of coverage is the path, not the
  call site. Every path that can call back into Lua is listed, with its edges,
  in `reference/native-calls.toml`".
- `reference/native-calls.md`: "The largest recurring cycle is `callable_rust`
  in dev".
- `docs/limits.md` then derives the bound on recurring stack from "the largest
  cycle in that table".

What is actually listed: the library callback bodies are all entered through
the plain call prefix (`@rust`: `run_frame->call_from_lua->begin_call->
invoke_rust_fn`). The other ways into a Rust callback are each paired with one
or two bodies:

| Entry | Bodies run |
|---|---|
| `__call` handler (`begin_callable_call`) | `table.sort` |
| tail call (`tail_call_from_lua`) | a host function calling `State::call` |
| tail call to a `__call` handler | the same host function |
| generic `for` iterator | `ipairs`, the same host function |
| `__index`, `__newindex` handler | the same host function |

So `return table.sort(t, cmp)`, `return string.gsub(s, "%a", f)` and
`return setmetatable({2, 1}, {__call = table.sort})(cmp)` are compiled caller
paths that no scenario names. The edges are all covered, which is what
`scripts/native_calls.py` checks; the paths are not. The script cannot notice,
because an edge into `invoke_rust_fn` may be followed by an edge out of any
callback root.

This is not the "mixtures" case the doc argues away. That argument is about
different levels of one stack taking different listed paths. Here a single
level takes an unlisted one.

Estimate from the published dev table: `tail_rust` is 128 bytes above
`host_call`, `tail_callable_rust` is 192 above `tail_rust`, and
`callable_rust` is 192 above `sort_comparator`. A tail call to a callable whose
handler is `table.sort` would then be about 10,400 + 128 + 192 = 10,720 bytes,
above the 10,592 the table calls the largest. The host functions behind
`host_call` and `tail_rust` are different test callbacks, so the 128 is not
clean. In release `tail_rust` is smaller than `host_call`, so no such ordering
follows there.

At 150 levels that is about 1.6 MB of the 4 MB dev thread, so nothing
overflows. What fails is the reasoning that the measured set contains the
worst path.

Either state the coverage as it is (every edge, and every callback body under
the plain call prefix, with each other entry prefix measured on a
representative body), or generate the scenarios as entry prefix times callback
body. Every scenario step is already a string with one call in it, so a prefix
could be a transformation of the step. The cheap version is one more scenario:
the tail call to a callable `table.sort`.

## TOOL-016 - The external test-tree anchor can pass when its checks are gone

Scope: `tooling`.

`scripts/test_tree_anchor.py` claims to detect a deleted declaration or ignored check. In the two declaring files it retains literal contents. Replacing the real declaration with a multiline raw string containing a line ending in a semicolon followed by a line reading `mod test_conventions;` satisfies both the line and predecessor checks. The checker file can then exist on disk without being compiled. More simply, deleting the complete reachability test and leaving the other tests passes the one-any-test check. A split attribute with `#[` and `ignore]` on successive lines escapes the substring check. The integration suite cannot establish its own presence. Check actual top-level module items and require the named convention tests in the built test list.

## TOOL-017 - Feature and lane checks prove less than their names suggest

Scope: `tooling`.

In `curated_check_filters_select_existing_feature_gated_tests`, existence is a substring hit on all source declarations in selected targets before testing whether the declaration is enabled. A snapshot-only test can satisfy the existence assertion in a shape without snapshot. All src files, including the two binary roots, are treated as library tests. The set of required feature families is inferred only from what filters already select. Removing the last filter for a family loses the obligation along with it. For example, replacing the cost-fold filters with the ungated one-at-a-time reference test in the same module leaves a real runnable match and an empty selected feature set. Neither differential need run. An external rejection of empty filters would not catch this case.

Similarly, `standalone_tests_run_in_one_parallel_lane_per_shape` checks names, matching shapes and partitions but never requires release-corpus to be release or the snapshot pair to enable snapshot. Changing release-corpus to dev while keeping its explicit integration target and distinct feature set passes the pairing logic. Require the named lanes' semantic features and profiles independently of pair equality. Compare required families against the compiled test list per target and feature shape.

`process_global_constructs_are_marked` accepts the marker substring in a string literal or an empty marker without a reason. It checks raw source lines for the justification, even though it checks code-only tokens for the construct. Require an actual comment with text.

## TOOL-018 - A malformed release declaration can unfreeze the cost golden

Scope: `tooling`.

`tests/common/corpus_cost_golden.rs` promises a malformed declaration is an error and that a lost marker cannot make a released cost model writable. `declarations` accepts the leading run of digits, so changing the current dated marker from 9 to 8oops parses as 8. The existing real-file assertion checks that 8 is present. It does not require 9. More subtly, demoting the 0.8.0 heading from two hashes to three merges its declaration into Unreleased. The parser accepts multiple unreleased declarations and loses 9 from released while 8 remains. `examples/regenerate_corpus_cost.rs` then takes the unrestricted write branch for version 9. The cost fixture still checks the current run, but the automatic refusal to bless drift is gone. Validate complete version tokens and section structure, and pin the released model history independently of prose editing.

The regenerator also reads each source twice, once for the digest and once in cost_of. A concurrent change can pair the digest of A with the cost of B. Read once and pass those bytes through both operations. The corpus test likewise reads the file for the digest and markers before three independent process opens. A concurrent edit can give the oracles different inputs. A final digest check would diagnose ordinary edits during the run.

## TOOL-019 - Workload tests omit the path their comments say they run

Scope: `tooling`.

The standalone-footer test says the suite pays for the 30-call footer. In fact `runtime_source` removes both footer lines, `one_kernel_source` scales K to one, and for literal-bound wrappers `run_bench_once` calls a synthetic probe directly on kernel. For bench/host_records.lua it additionally uses a plain State, taking the Lua fallback. A broken wrapper in one of these files can pass runtime validation. A zero K is accepted and replaced with one, so the test can execute the very work the benchmark skips. The pair test deliberately excludes the wrapper and setup, as bench.toml acknowledges. It cannot rescue this validation. Keep fast scaled smoke tests but run the real wrapper with a validated positive scale and harness-specific host functions, and describe footer validation as textual where that is all it does.

The pairing comparison excludes any hotpath helper named kernel from both helper inventories, even when the hotpath _bench calls it. The global-bench detector also relies on the source containing the literal substring _bench and a root SET_GLOBAL. A root assignment through `_G["_bench"]` uses a table store and evades the success-line obligation. The computed-result check accepts a matching print line in a dead branch plus a different live constant success line. These are narrower checks than the statements about a global bench and its printed result. A stronger design is to generate both scales around one kernel and a common result protocol. This would remove most disassembly-text normalization and source surgery.

## TOOL-020 - Example enumeration and reference fingerprinting have gaps

Scope: `tooling`.

`scripts/example_list.py` promises to reject any nonregular .lua entry. It checks symlinks in both directory and file lists but checks the suffix and regular-file status only in files. An empty directory named extra.lua is silently accepted. Also, read_text normalizes CRLF and bare CR before comparing the supposedly exact generated text. Bare CR can satisfy the comparison even though the Rust source may be rejected. Compare generated bytes and check directory suffixes explicitly.

`scripts/check_tools.py` pins releases and the presence of eight globals. It claims a host whose reference prints differently fails there. A Lua build of the same release with a different number width or formatting and the same global types passes that fingerprint. The corpus remains the first check of actual numeric output. Either narrow the statement or add representative rendering and precision probes. The script's Python minimum diagnostic itself uses syntax requiring a reasonably recent Python, so sufficiently old interpreters can fail before that diagnostic.

## TOOL-021 - A cached probe does not pin the CLI executable

Scope: `tooling`.

`tests/integration/support/mod.rs::dellingr_bin` explicitly addresses another build overwriting Cargo's uplifted binary. OnceLock caches the first probe result and returns the same pathname thereafter. If the pathname is replaced after that probe, subsequent spawns run the replacement without checking it. The dev symbol test opens the path again, and the separate release symbol target never probes at all. Even an immediate separate probe leaves a gap before execution. A concurrent feature build can silently turn a lane into a mix of two CLIs. Prefer a build-specific immutable artifact supplied to the suite, or pin an opened executable identity for probing, execution and symbol reading. A matching snapshot bit by itself cannot identify a different revision or profile.

## TOOL-022 - Process capture loses ownership on partial startup and can accept late exits

Scope: `tooling`.

`tests/integration/support/process.rs::capture` promises reaping on every path. After spawning the process it uses infallible thread::spawn twice. If thread creation fails under resource pressure, spawn panics. Dropping Child does not kill or wait, and any already started reader is detached. A free loop without output can remain alive. Separately, stop returns immediately on most kill errors without attempting a wait or checking for a raced exit. Use a child owner installed immediately after spawn, fallible reader creation and explicit cleanup on partial construction. Keep unrecoverable OS failures visible.

After both readers finish, wait accepts a successful try_wait before checking the deadline. A child can close both pipes, remain live at the deadline and exit during the last one-millisecond sleep. The next poll reports Exited. Scheduler delay can widen the interval. The last reader event can also be processed after the deadline. This violates the example runner's strict deadline description. Bound sleeps by remaining time and decide whether the contract is observed completion by the deadline or a best-effort watchdog. There is no VM execution-limit implication.

The ordinary CLI helpers run and run_stdin do not use capture's deadline or output cap. In the closed-pipe test the parent closes its read end only after spawning and writing. Help or the short stderr diagnostic may finish before that close, so success can be observed without any failed write. The large print case checks only status zero. A callback ignoring EPIPE and finishing normally also passes. Use a pipe without readers from launch, and put a deliberate Lua error after sufficient output so continued execution has a distinct status. The test for a one-unit summary also uses substring containment, accepting 10 or 100.

## TOOL-023 - Zero parallel workers means zero checks

Scope: `tooling`.

`parallel_map` accepts a usize maximum. With nonempty items and maximum zero it constructs no workers and returns an empty vector. `parallel_failures` then reports no failures without calling the supplied check. Existing benchmark smoke tests use eight. Make the maximum nonzero by type or reject zero and assert result cardinality.

## TOOL-024 - CLI invocation, input-cap, console and handshake details

Scope: `tooling`.

I found no evidence of a wrong VM charge, wrong option combination for ordinary runs, or changed Lua output on ordinary Unix file and pipe paths. The following narrower issues affect what is promised or tested.

* The README's standalone examples rely on an implicit Cargo run target. Cargo.toml has the auto-discovered dellingr binary and an explicit dellingr-bench binary, with no package default-run. The second target has required features. At least when bench-harness is enabled, both targets are eligible and the unqualified command is ambiguous. Set the default run target or name the CLI explicitly. This is a source review of the invocation, not a command I ran.
* The documented input cap is exactly what reaches compile. For stdin the Take adapter is outside the buffered StdinLock. An underlying refill can consume additional bytes from a shared descriptor on the final short read. The oversized test checks the compiler's observed length only. Qualify the statement if it is intended as a buffer bound. The file path uses a plain File.
* Windows console handles through Rust standard input and output are Unicode-oriented. Invalid UTF-8 output to an attached console can fail, even though the byte contract works with redirected binary streams. docs/cli.md makes the unchanged-byte promise without this qualification. docs/determinism.md describes the bench harness as unbuildable on Windows, while the harness explicitly cfg-gates the Unix open and refuses a configured FIFO at runtime on other platforms. I did not cross-build.
* The internal shape handshake deliberately succeeds with no script. Help short-circuits the rest of argument validation. These explain exceptions to the one-file rule and are intentional, not ordinary parser defects.
* Analysis and disassembly build the entire diagnostic String before attempting stdout. A very large listing pays the full allocation and formatting cost even for a reader that closes immediately. Streaming the existing Display implementations through the checked writer would reduce peak memory and reach the documented pipe behavior earlier.

## TOOL-025 - The manual comparison can report ok after incomplete discovery or a failed diff

Scope: `tooling`.

`scripts/lib.sh::sorted_lua_files` sends newline-delimited find output to sort without pipefail. `scripts/diff_test.sh::append_lua_files` consumes the pipeline through process substitution without checking the producer status. An unreadable subtree plus one readable passing script yields a successful partial run. A newline in a legal filename splits the path. A symlink argument to a directory passes the shell directory test but find by default does not descend a command-line symlink. Discovery should be a checked, NUL-delimited operation, with an explicit symlink policy.

The DIFF stale-marker branch treats every nonzero diff status as different. A comparison error or missing diff therefore validates divergence if the independent transcript cmp passes. The ordinary branch can likewise mask an operational failure behind the other match. Distinguish status one from errors. grep failures become missing markers. Transcript truncation and append failures are unchecked, so a partial expected file can stand in for the true transcript. Concurrent wipe-scratch can remove live captures between comparisons. The documented declaration order protects fixtures within one check invocation only.

## TOOL-026 - The shell transcript is not byte-equivalent to the corpus oracle

Scope: `tooling`.

Bash read silently removes NUL bytes. A header payload containing A, NUL, B becomes AB in write_transcript. Rust read_to_string accepts NUL and the Rust oracle preserves it. This can reject the correct bytes or accept the wrong ones. C-locale space classes also differ from Rust trim_start for non-ASCII leading whitespace and from trim_ascii for vertical tab. Use one byte-oriented transcript reader and shared fixtures. The documented choice to combine streams and ignore reference exit codes for ordinary manual comparisons is separate and deliberate.

Manual paths are interpreted after changing to the repository root, including a relative --bin. Invoking from a subdirectory can compare a different existing file. The shell option terminator is consumed but dash-leading filenames are then passed unprotected to grep, the CLI and both Lua programs. A file named - may even redirect reading to stdin. Resolve explicit operands relative to the original working directory and pass absolute paths. Reference runs also omit the corpus's -E, so LUA_INIT can change output or make an otherwise stale DIFF look current despite the C locale.

## TOOL-027 - Small discrepancies in the manual tools

Scope: `tooling`.

* `test_limited.sh` claims a transparent exec wrapper. With no arguments exec succeeds without running anything. A command beginning with an exec option is parsed as wrapper behavior. The wrapper also fails if the inherited hard cap is already below its requested limit, whereas the Rust helper keeps the smaller cap. Check arity and use an option terminator.
* `frame_sizes.py` identifies the first transfer by prefixes call, ret and j. A loop instruction or a prefixed transfer such as rep ret is missed. Conversely every push-prefixed instruction is charged eight bytes, including a 16-bit push. The documented straight-line estimate can therefore be wrong even without looped stack probes. Its body address pattern retains addresses made entirely of hex letters, so rebuild noise can survive. These are limitations of the manual estimator, independent of native_bytes_per_level.
* `asm_diff.py` collapses displacements to RIPREL but leaves symbol annotations and does not normalize a bare (%rip). Its slot pattern omits indexed addressing. The output is a textual displacement inventory, not a count of independent live stack slots. `perf_hot_lines.py` maps unparseable lines to zero, so threshold zero prints non-instructions too. Negative context silently drops even hot lines.
* `scripts/write_if_changed.py` and the Rust regeneration helper in examples/tools/output.rs compare then truncate the destination in place. A short write or disk-full error can destroy the previous good artifact. Concurrent writers can also invalidate the comparison. A sibling temporary output and atomic replacement would preserve the previous version on write failure. For the released cost fixture the destination is itself the only drift baseline, making this especially important.
