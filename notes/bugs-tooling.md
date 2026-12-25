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

## TOOL-028 - The records_v2 scenario's counts are not calibrated

Scope: `tooling`.

`bench/host/records_v2.lua` and its `small/` partner were written without a measurement. Set each `count` from a run, seconds scale for the first and milliseconds scale for the second, before the first stored result: changing a count afterwards re-pins the file and cuts its history. The registration in `brokkr.d/bench.toml` mirrors the count and its hash.

## TOOL-008 - The marker FIFO writer can overwrite an ordinary file and claim success

Scope: `tooling`.

`write_fifo` opens any existing writable path with O_NONBLOCK and writes from offset zero. An ordinary file accidentally configured as BROKKR_MARKER_FIFO loses its prefix, may retain a stale tail, and gives a successful run with no sidecar reader. A sink that discards all bytes also succeeds. The claimed failure for an unusable configured FIFO needs a check of the opened handle's file type before the first write. For a real FIFO, timestamps are taken before writes that can wait for room. Stalls on START can appear inside a sidecar interval even though the inner timer excludes them. The clock origin is entry to Rust main, so loader and process startup time before main is absent when aligning with external process samples.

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

* `native_calls.py` finds library callbacks by the literal `("id", |state| {` shape. The math functions are registered through a macro in `src/lua_std/math.rs`, so the script no longer sees them. None of them calls back into Lua today; one that did could be missed.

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

## TOOL-024 - CLI invocation, input-cap, console and handshake details

Scope: `tooling`.

I found no evidence of a wrong VM charge, wrong option combination for ordinary runs, or changed Lua output on ordinary Unix file and pipe paths. The following narrower issues affect what is promised or tested.

* The README's standalone examples rely on an implicit Cargo run target. Cargo.toml has the auto-discovered dellingr binary and an explicit dellingr-bench binary, with no package default-run. The second target has required features. At least when bench-harness is enabled, both targets are eligible and the unqualified command is ambiguous. Set the default run target or name the CLI explicitly. This is a source review of the invocation, not a command I ran.
* The documented input cap is exactly what reaches compile. For stdin the Take adapter is outside the buffered StdinLock. An underlying refill can consume additional bytes from a shared descriptor on the final short read. The oversized test checks the compiler's observed length only. Qualify the statement if it is intended as a buffer bound. The file path uses a plain File.
* Windows console handles through Rust standard input and output are Unicode-oriented. Invalid UTF-8 output to an attached console can fail, even though the byte contract works with redirected binary streams. docs/cli.md makes the unchanged-byte promise without this qualification. docs/determinism.md describes the bench harness as unbuildable on Windows, while the harness explicitly cfg-gates the Unix open and refuses a configured FIFO at runtime on other platforms. I did not cross-build.
* The internal shape handshake deliberately succeeds with no script. Help short-circuits the rest of argument validation. These explain exceptions to the one-file rule and are intentional, not ordinary parser defects.
* Analysis and disassembly build the entire diagnostic String before attempting stdout. A very large listing pays the full allocation and formatting cost even for a reader that closes immediately. Streaming the existing Display implementations through the checked writer would reduce peak memory and reach the documented pipe behavior earlier.
