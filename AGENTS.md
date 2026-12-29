# What this is

`dellingr` is an embeddable, deterministic, pure-Rust Lua VM with per-opcode instruction-cost accounting. It is the script host for a game project; the README's "Won't implement" section is load-bearing - `pcall`/`xpcall`, `assert`, coroutines, `io`/`os`/`debug`, `goto`, integer division, bitwise ops, long strings, `string.rep`/`byte`/`char`, and arithmetic/comparison/concat metamethods are deliberately absent. Don't add them without asking. Errors kill the callback by design.

- **No instruction-count or time limit on a call.** Runaway loops hang only the local harness that loaded the script. `docs/budget.md` ("Runaway loops are not the VM's problem") has the reasoning and the counterarguments already considered. Don't propose a step limit or time limit. A host stops a script on demand with an `Interrupt` (`docs/budget.md`, "Stopping a script from the host"); a new loop, call path or library loop that can run without bound needs a safepoint (`vm/interrupt.rs` lists them). The `safepoint-loops` script check makes every loop in native library code poll or carry a `// bounded: <why>` or `// safepoint: <where>` comment.

Ground rules that are easy to get wrong (the `docs/` pages have the detail):

- **The cost budget is a game-design instrument, not a CPU meter** (`docs/budget.md`). Charges are design decisions, under one rule: the same work costs the same however it is spelled. The budget prices a schedule of primitive events that every spelling of an operation charges identically (`docs/budget.md`, "The event schedule"); reads, comparisons, calls and control flow are free on purpose, and nothing is constant-folded. Host work that is out of proportion to its charge is a performance concern, not a cost-model defect.
- **Deliberate divergences from reference Lua** are listed in `docs/compatibility.md`. Check there before treating a difference from lua5.2/lua5.4 as a bug.
- **Matching reference Lua is not a goal in itself.** A difference is a defect only when it hurts determinism, the cost model, or the script author (wrong results, a misleading message, a surprising behaviour). Don't report or "fix" a difference because it differs, and don't justify a change by "matches lua5.4" alone; error wording that already says what went wrong is fine as it is.
- **Replay-visible changes must be called out**, never slipped in: `pairs` order, rendered numbers and strings, the RNG draw sequence, and snapshot contents all feed game replays.
- **Determinism is a product requirement**, not a style preference - game replays depend on it.
- Lua written for tests and examples has no `assert`; use `if not cond then error(...) end`.

The crate ships a library (`Program`, `State`, `HostCallbacks`, `RustFunc`, `Program::analyze_cost`, `ArgCount`, `RetCount`) and a thin CLI binary (`src/main.rs`). The public API is pre-1.0 and not stable. MSRV is the `rust-version` in `Cargo.toml`; edition 2024.

## Rules

- Don't use gremlins! Em-dash, en-dash, strange quotes, whatever - they're all verboten.
- Don't remind the user of the rules. They wrote them, so they know them.
- The user can exempt you from any rule at any time.
- Never read or write from `/tmp`. All data lives in the project.
- Never run raw `cargo`, `curl`, `pkill`. Use `brokkr`.
- Fix the code before suppressing a lint; the `clippy.toml` bans name their replacements. A suppression is for a site where the diagnostic does not warrant the change (a host process printing, an exact float comparison that is the algorithm, a deliberate layout tradeoff): `#[expect(lint, reason = "...")]` on the narrowest item or statement, the reason saying why. `allow` and reasonless suppressions fail the gate. An `.expect("...")` string explains the invariant, not the call.

## Commands

`brokkr check` runs a gremlins scan (banned Unicode; the ones with a built-in replacement are rewritten in place), then clippy (warnings denied, so a failure short-circuits), then tests. `brokkr --help` and `brokkr test --help` cover the flags.

```sh
brokkr check                       # gremlins + clippy + every check shape and test
brokkr test <NAME>                 # focused run: case-sensitive substring, unit and integration
brokkr run --release -- script.lua                 # run a script
brokkr run --release -- --analyze script.lua       # static cost analysis, no execution
brokkr run --release -- --limit 100000 script.lua  # run with a cost budget
brokkr run --release -- --dump-bytecode script.lua # bytecode listing (Program::disassemble)
```

The CLI prints `Cost used: N` to stderr after each run; `--quiet` suppresses it.

`scripts/` holds the manual tools and the `brokkr check` script checks; each script's header says what it does. Shell scripts share `scripts/lib.sh`, which builds through `brokkr build`, so no script runs cargo or hard-codes a dellingr `target/` path. The ones worth knowing by name: `diff_test.sh` (manual diff against lua5.2/lua5.4), `frame_sizes.py`/`asm_diff.py` (native frame sizes from disassembly), `perf_hot_lines.py` (filters `perf annotate` output).

## Architecture

Pipeline: source bytes -> `compiler::compile` (the parser builds each function's tree, `codegen.rs` emits register bytecode, `verify.rs` admits it; the same verifier admits snapshot loads) -> `Chunk` -> executed by `State` in `vm::eval`. `Program::compile` is the one public entry.

- **`src/instr.rs`**: fixed-width 64-bit register instructions. Constant operands are separate opcodes (`ADD_RK`, ...), not an RK bit. `Builtin` gives well-known globals array-indexed access through a mirror instead of a hash lookup.
- **`src/vm.rs` + `src/vm/`**: the runtime. `State` owns the global environment (`_G` is an ordinary heap table, `vm/global_env.rs`), one shared value stack for Lua and Rust frames, the mark-and-sweep heap with interned strings (`vm/object.rs`), the cost meter (`cost_meter.rs`; the operation that crosses the budget completes, the next costed op fails), the execution-lifetime state in `in_flight` (`vm/inventory.rs`), host callbacks and user data, the seeded RNG, and the append-only Rust function table (`vm/rust_fn.rs`: a `Val::RustFn` is an index, never a code address).
- **`src/lua_std/`**: the standard library, opened by `open_libs` when `StateBuilder::build` makes a non-raw State. **`src/patterns/`**: the in-crate Lua-pattern matcher (callers pass the whole subject plus a start offset, never a re-slice, so `%f` keeps its left context).
- **Cost**: opcodes charge in the dispatch loop (`vm/frame.rs`); `analyze_cost` walks bytecode statically into a `ScopeCost` tree.

Invariants that are easy to break:

- **Calls do not recurse natively from Lua.** Lua-to-Lua calls push a frame onto the current dispatch loop's own frame stack. Only calls made from Rust (`call_unguarded`: host calls, metamethod handlers, iterators, library callbacks) start a nested invocation, counted by `limits::MAX_NATIVE_CALL_DEPTH`. Frames and records are written and dropped in place, never moved whole (store-forwarding; see `vm/eval.rs`). A new call path into Lua needs an entry in `reference/native-calls.toml` and a scenario in `tests/native_stack.rs` (`reference/native-calls.md` has the steps).
- **The stack cap is global.** Every path that grows `State.stack` is checked (`check_stack_slot`), preflighted (`check_stack_space(n)` before `push_unchecked`), or pops before it pushes. Never `self.stack.push(..)` directly. A rejected operation leaves the stack, string pool and function registry unchanged.
- **Error cleanup belongs to boundaries and resource owners.** Ordinary bodies propagate with `?`; `call_unguarded`, `get_table_unguarded` and `unwind_invocation` own the cleanup. A new host entry point that returns errors to continuing code defines and tests its own boundary.
- **GC roots have one source of truth**: `State::for_each_gc_root` destructures `State` without a rest pattern, so a new field does not compile until it is classified (`State::rest_state` does the same for lifetimes). Root an object with `GcHeap::mark`, never by pushing onto the worklist: a bare push traces the children but leaves the object unmarked, so sweep frees it.
- **Rust callbacks index the stack 1-based**; bytecode is 0-based.

## Tests

- `tests/integration/` is one crate of subject modules (`cli`, `compiler`, `corpus`, `cost`, `failures`, `host`, `library`, `runtime`, `snapshot`); `support` holds the shared helpers. Focus with `brokkr test snapshot::` or a file's module path. `tests/native_stack.rs` and `tests/libm_symbols.rs` are the only other targets; `corpus::test_conventions` enforces that shape. Unit tests live beside their modules.
- **Tests never write files** and spawn processes only through `tests/integration/support/process.rs` (textlint rules enforce both).
- **The example corpus** (`examples/`, listed in `tests/common/examples.rs`; regenerate the list with `python3 scripts/example_list.py --write`) is a gate: `corpus::run_examples` runs each example and compares it with lua5.2 and lua5.4. An example fails on a stdout line ending in `: false`, on stderr other than the cost line, or on a cost that differs from `tests/fixtures/corpus_cost.txt`. An intentional divergence carries `-- DIFF: <reason>` plus `-- EXPECT:` lines spelling its exact output; `run_examples.rs` has the rules. Examples are test surface: no throwaway scripts there.
- **Goldens are regenerated by explicit tools**, never by tests, and only after the change is reviewed:
  - `brokkr run --features snapshot regenerate_save_golden` (never the archived `save_released_v*.bin`)
  - `brokkr run --release regenerate_corpus_cost -- tests/fixtures/corpus_cost.txt`. Dating a release section in `CHANGELOG.md` needs a matching row in `RELEASES` in `tests/common/corpus_cost_golden.rs`, or the gate and this regenerator both refuse.
  - `brokkr run --debug regenerate_error_boundary -- tests/fixtures/error_boundary_transcript.txt`
  - `brokkr run --release regenerate_crmath_golden -- tests/fixtures/crmath_golden.txt` (needs `research/core-math`)
  - `python3 examples/parse/generate.py` for `examples/parse/large_source.lua`, `python3 scripts/crmath_tables.py --generate` (then `--check`) for the math tables
- The non-default test-infrastructure features are described beside their declarations in `Cargo.toml`.

## Benchmarks

Benchmarks are script benches in `brokkr.d/bench.toml` (included from `brokkr.toml`; `brokkr man bench-config`). Each workload name is registered at both scales: `[data.workloads.bench.<W>]` is the seconds-scale `bench/` file (wall-clock verdicts), `[data.workloads.hotpath.<W>]` its ms-scale `examples/` counterpart (profiling). `wall` binds the first, `kernel` and `alloc` the second; all three run `brokkr.d/bench.lua`, which drives the harness bin `dellingr-bench` (`src/bin/dellingr-bench.rs`, behind the `bench-harness` feature; it documents its phases and output), stores its KV report as the run's record and marks the call as the `harness` hotpath stage, so brokkr captures the profile under `--hotpath`. `brokkr man bench`, `brokkr results --help` and `brokkr sidecar --help` cover the rest.

```sh
brokkr bench wall --workload <W>                     # best of 3, stored
brokkr bench --hotpath kernel --workload <W>         # function-level timing
brokkr bench --hotpath alloc --workload <W>          # allocation tracking
brokkr bench --commit <ref> wall --workload <W>      # old VM, current workload file (floors: bench.toml header)
brokkr bench --iterations 5 wall --workload a,b      # one stored run per workload
brokkr bench host --scenario <S>                     # Rust-driven scenario, seconds scale
brokkr bench --hotpath host_kernel --scenario <S>    # the same scenario, ms scale
brokkr bench snapshot --scenario snapshot_save_v2    # snapshot scenarios (snapshot build)
brokkr bench wall --workload <W> --meter finite      # budgeted meter (the game's path)
brokkr bench --rounds 3 --versus meter wall --workload <W> --meter count,finite  # meter A/B
```

Without `--meter` a run is count-only (no budget) and pairs with the stored history; the game always runs a finite budget, so a change to the meter, admission or a native kernel's charging needs a `--meter finite` measurement too.

Host-side work a script cannot drive (State construction, compilation, collections over many loaded chunks, `State::invoke` against the stack call sequence, snapshot save and load) is a **scenario**: a pinned `bench/host/<S>.lua` (and `bench/host/small/<S>.lua`) carrying `-- Harness scenario: <kind>` and a `count`, registered under `data.scenarios` or `data.snapshot_scenarios` and run through `brokkr.d/host.lua`. A changed driver is a new kind name, never an edit under the old one (the `bench.toml` comment above the registrations says why).

- **Every measurement of dellingr's own performance goes through `brokkr bench`**: never hyperfine, `time` or a hand-rolled loop. Register a workload first. The README comparison table against other Lua implementations is `brokkr bench versus` (run on request; the command is in its `brokkr.d/bench.toml` comment).
- **Never run benchmark or profiling commands in parallel.**
- **A matched A/B builds both arms with `--commit`** (`brokkr bench --rounds N --commit A --commit B`; commit a variant locally first). A live-tree build is unmatched against a `--commit` build even when the tree is clean: one such pair showed a 3% slowdown that reversed once both arms were commits.
- **Interleave matched A/B cells** and compare medians with sign consistency across pairs; `--iterations N` is best-of-N within one cell and cannot cancel drift. With `--rounds`, the default is one iteration per cell; pass `--iterations 3` for best-of-three cells. A same-day matched pair beats any historical number.
- **Suspect code layout before mechanism**: binaries whose executed path is identical have measured about 11% apart. Run a five-launch same-binary control before trusting a small delta. `brokkr bench --rounds 3 --commit A --commit B layout --workload <W> --layout all` repeats a matched pair under each code-alignment recipe in `data.layouts`: a delta that flips with the recipe is sensitive to it, one that holds is robust across the tested recipes, and neither names a cause (`reference/performance.md`, "Code-alignment recipe sweeps").
- Never point instrumentation (`--hotpath`, any `--features hotpath` build) at a seconds-scale `bench/` file: its event queue is unbounded and backlogs tens of GB. `wall` declares no `hotpath_features`, so brokkr refuses `--hotpath` on it, and the profilable benches bind only `data.workloads.hotpath`; keep it that way.
- Read instrumented runs as distributions (call counts, % of total), never as absolute times. When a result's iteration walls disagree, don't read it as one number. Before calling a delta a regression, read `brokkr sidecar`: SETUP is the standalone footer, WARM is the verdict phase. A scenario may emit several WARM spans (`brokkr.d/host.lua`); `--durations --human` totals them, and `--phase WARM` covers all of them (`--occurrence N` picks one).
- A run of a tree with source changes is stored marked dirty and never compared.
- Performance numbers in markdown include commit hash and hostname.
- The paired files keep the same kernel in the same proportions (`corpus::bench_scripts` checks the bytecode). Editing a registered file means updating its `xxhash` pin in `brokkr.d/bench.toml` (`xxhsum -H2 <file>`), which deliberately cuts its stored history; brokkr refuses on hash drift.
- A registered hotpath-scale file opens with `-- Workload:`, `-- Probe:` or `-- Historical probe:`. Probes isolate one path on purpose; their ratios are not representative.
- New target: write `examples/{category}/{name}.lua` with `_bench()` and a footer printing `"{category}/{name}: " .. tostring(_bench()) ..`, then run `python3 scripts/example_list.py --write`. Register it at both scales in `brokkr.d/bench.toml` to make it a workload.
- Measurement sites use `#[cfg_attr(feature = "hotpath", hotpath::measure)]`. **Never put one on a function that stays live across a native re-entry** (`call_unguarded`, `run_invocation`, `Frame::run` and the helpers between them): it grows every native level. `scripts/native_calls.py` rejects it there. For anything touching `Frame::run`, measure `brokkr test native_bytes_per_level` (dev and `--release`) before and after.

## Conventions

- `.scratch/` is gitignored throwaway space, wiped by every `brokkr check`; nothing that must be kept goes there.
- `target/` may be a symlink to a shared cargo cache on some hosts; never hard-code a path under it.
- `notes/todo.md` is the working backlog (features, refactors and optimizations); items are deleted as they land.
- Some doc comments still mention `FleetCallbacks` etc. from the game project the crate was lifted out of.

## Document folders

| Folder | Contents | Rule |
|---|---|---|
| `reference/` | How the thing is built and why: architecture, invariants, contracts, `performance.md` (measured numbers over time) | Durable and binding: what it says must be true. |
| `docs/` | How the thing is used: guides, CLI, the consumer-facing API | Durable and binding. |
| `notes/` | Work items, plans, research, analysis: things that will die | No truth guarantee. Nothing durable cites it. |

Dependencies point one way: `notes/` may cite `docs/` and `reference/`, but nothing durable (code comments included) cites `notes/`, so a code comment carries its full context. Root-level convention files (`AGENTS.md`, `README.md`, `CHANGELOG.md`, ...) stay at the root. Don't cite source line numbers in any of these folders; they drift.
