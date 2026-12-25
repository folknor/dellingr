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

## TOOL-029 - The native bytes per level have not been measured since the call path changed

Scope: `dispatch`.

`reference/native-calls.md` marks its table of native bytes per level as historical, measured at 7f8f5ae on bygg. Since then `invoke_rust_fn`, `begin_callable_call`, `Frame::run` and the math and table leaves changed shape, and three scenarios were added (`tail_sort`, `tail_callable_sort`, `tail_gsub_pattern_function`), so the largest cycle is not known. Run `brokkr test native_bytes_per_level` in dev and with `--release`, each with and without the snapshot feature, for every scenario and both chain steps. Replace the table with the commit, host and compiler version of the run, and check that `docs/limits.md` still holds for the largest cycle.

## TOOL-028 - The records_v2 scenario's counts are not calibrated

Scope: `tooling`.

`bench/host/records_v2.lua` and its `small/` partner were written without a measurement. Set each `count` from a run, seconds scale for the first and milliseconds scale for the second, before the first stored result: changing a count afterwards re-pins the file and cuts its history. The registration in `brokkr.d/bench.toml` mirrors the count and its hash.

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

## TOOL-014 - Native inventory evidence can be lexical coincidence

Scope: `tooling`.

* `Source.calls` requires the method name right against the dot or separator. I confirmed that `self. call_unguarded()` inside an impl State method yields no caller in the computed closure. A comment after the dot has the same effect after sanitization. The token is classified as a free call. The independent textlint can catch an unmarked occurrence on an ordinary line, so this is specifically a hole in caller derivation and poison checking. A method turbofish containing parentheses such as `state.invoke::<_, ()>(...)` also exceeds CALL's pattern. Textlint and the graph use different generic argument patterns.
* `check_root` accepts an unrelated local binding named after a callback as evidence of value use. The regex sees the identifier in `let callback_name = 0;`. It does not connect that occurrence to the function. For lib: roots it returns without checking any registration beyond the tuple-like shape recovered by closure_callbacks. Runtime tracing is useful independent evidence for covered edges.
* `scan_test_lists` silently skips a direct entry whose name uses a constant or a raw string instead of an ordinary quoted literal. It never requires one parsed name per entry. For a newly added scenario that can hide an inventory omission from this lexical check. The separate native-stack registration and trace tests constrain what can survive the whole gate.
* `source_files` drops src/bin before the legacy-marker check. The reference promises stray legacy comments are rejected anywhere under src, including tests. Excluding host binaries from the VM call graph is intentional. It also excludes them from this separate assertion. The reference statement that only main.rs calls guarded methods likewise needs the host-binary qualification already present in brokkr.toml.

* `native_calls.py` finds library callbacks by the literal `("id", |state| {` shape. The math functions are registered through a macro in `src/lua_std/math.rs`, so the script no longer sees them. None of them calls back into Lua today; one that did could be missed.

There are now separate Rust tokenizers in native_calls, test_tree_anchor and test_conventions, plus textlint patterns. I would replace the handwritten Rust scanners with a shared syntax-tree pass over modules, attributes, signatures, call expressions and loop bodies. Preserve explicit conventions for unresolved receivers, macros and callback roots. Reject unsupported forms in claimed inventories instead of dropping entries. Keep trace evidence as an independent test of actual execution.

## TOOL-021 - A cached probe does not pin the CLI executable

Scope: `tooling`.

`tests/integration/support/mod.rs::dellingr_bin` explicitly addresses another build overwriting Cargo's uplifted binary. OnceLock caches the first probe result and returns the same pathname thereafter. If the pathname is replaced after that probe, subsequent spawns run the replacement without checking it. The dev symbol test opens the path again, and the separate release symbol target never probes at all. Even an immediate separate probe leaves a gap before execution. A concurrent feature build can silently turn a lane into a mix of two CLIs. Prefer a build-specific immutable artifact supplied to the suite, or pin an opened executable identity for probing, execution and symbol reading. A matching snapshot bit by itself cannot identify a different revision or profile.
