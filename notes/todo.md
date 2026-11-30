# todo.md

Forward-looking feature/refactor ideas. Not optimizations - those live in
[optimizations.md](optimizations.md). This is a working backlog; entries
get deleted as they ship or stop being worth tracking.

## Next up

### Typed-region mirror state versus canonical register bits

Found while arguing the literal value program (codex spar 01a22e10). Neither
is known to be Lua-visible; both are gaps between the module doc's claim
and exact canonical register contents.

- **Raw NaN in the mirror.** Dispatch wraps each arithmetic result in
  `Val::num`, canonicalizing NaN per write; `eval` in `vm/numeric_loop.rs`
  keeps the raw result, so `n = 0/0; m = -n` holds two NaNs of opposite
  sign in the mirror. Publication canonicalizes, so only a later operation
  that depends on the NaN sign or payload could differ. Check whether any
  does (`math` functions, rendering, comparisons) before treating it as
  harmless.
- **Open capture written only at exit.** A region writing an upvalue whose
  cell is still open on an enclosing frame's register publishes it at exit
  (`publish_captures`), while the first-checkpoint flush covers only this
  frame's registers. A collection at a back edge sees the old number there.
  Heap roots are identical (numbers either way); exact register contents
  are not.

### Cost model 9: choices to confirm before the next release

The ruled event schedule (2026-11-30: "the same work costs the same however
it is spelled", same specified operations, number-to-text charged per
conversion) is implemented inside the unreleased `COST_MODEL_VERSION` 9;
`docs/budget.md` ("The event schedule", "Native charges") is the contract.
Choices the implementation made where the ruling left a gap, each argued in
a codex spar, for the user to confirm or overturn:

- **Folding removed, not kept.** The ruling said folded literal arithmetic
  "keeps the folding for speed but charges the operations it folded". A
  charged fold needs a runtime charge site per folded operation (a charged
  load with a per-site plan, a new persisted opcode), which cannot serve the
  constant operand of `ADD_RK` and the like and saves at most a dispatch on
  literal-only subexpressions, so the parser no longer folds at all. Every
  negative numeral (`-1`, `t[-1]`, `for i = 10, 1, -1`) is a charged
  negation. The speed half now lives in the runtime: straight-line typed
  loop regions compute literal values once per entry and still charge
  every operation per pass (`FastPass` in `vm/numeric_loop.rs`), so
  `examples/numerics/constants.lua` measures that value program, not
  literal dispatch.
- **The registry is an event registry.** So two spellings pay the same under
  any weights, library work charges the primitive charge (`rawset`,
  `table.insert`, `table.move` copies and `table.pack`'s `n` are
  `TableWrite`; `math.abs` is `Negate`; matcher steps and scan comparisons
  are `MatchStep` and `ScanCompare` whichever function runs them). Published
  units remain for `find`, `match`, `gmatch`, `gsub`, `upper`, `lower`,
  `reverse`, `%q` of a string (`FormatQuote`), the math functions but `abs`,
  `min` and `max`, and `table.sort`.
- **Smaller calls:** `%c` is its own `NumberToByte` event; `%s` with a
  precision is a `Substring`; `math.abs` negates on a set sign bit (so -0
  pays); `table.concat` counts a given separator, an explicit `""`
  included, as a piece; `table.remove` always pays its final clear (it
  writes `t[0]` on an empty sequence); `table.move`'s empty-range minimum of
  1 is gone; `error(obj)` pays a number its `__tostring` returns; host
  rendering APIs (`State::tostring_bytes`, `to_string_with_meta`,
  `State::concat`) charge nothing.
- **Admission:** multi-event sites admit one unit at a time in the order the
  explicit spellings would; `string.format` and `table.concat` charge their
  joins once the result is built, so a size-cap failure pays no joins where
  the split `..` would have paid the ones before it (`gsub` admits its
  renderings and joins per match, as its function-replacement spelling
  does). Crossing-point
  order relative to other code (a fused `..` charging its conversion after
  every operand is evaluated, unlike an explicit `tostring`) differs by
  construction and is not priced.

- **Empty matches and transforms (resolving the old "still open" list
  under the principle):** a match is never free, so an empty pattern or
  needle (plain or not) is one `MatchStep` per match, `n + 1` for an
  empty-pattern `gsub` or `gmatch` over `n` bytes (the next search starts
  at the next boundary); counts and positions are backed by their search,
  counting itself is no event. `upper`, `lower` and `reverse` pay their own
  unit per input byte (an empty string 0): it scales as a per-byte
  spelling does but is not equal to any one spelling under every weighting,
  since those spellings differ from each other.
- **`gsub` output pays joins:** each nonempty unreplaced run and each
  replacement is a piece, every piece but the first paying one `Join` once
  built, plus each template application's own pieces minus one; library
  index arithmetic (negative indices, `find`'s end bound, shift keys) is
  part of each call's specified operation and charges no arithmetic event
  (`docs/budget.md`, "The event schedule").

### Housekeeping left from the `_G`-as-real-table change (2026-10-23)

- Several `bench/` verdict headers (arithmetic, pairs, fill, queue, mixed,
  patterns, literal_find, closure, record_tables) still say "see that file
  for the probe rationale", while their `examples/` partners are now
  `-- Workload:`. Rewording them re-pins the verdict files and cuts their
  stored history; do it the next time those workloads are re-pinned anyway.
- Strict-mode globals (`setmetatable(_G, {__index = ..., __newindex = ...})`)
  remain unavailable: `_G`'s metatable is protected and bare global access is
  raw. Supporting it would mean GET/SET_GLOBAL honouring `__index` and
  `__newindex`, a feature decision rather than a fix.

### Left from the configurable-costs, raw_field and naming work (2026-11-01)

Known laterals, pre-existing and deliberate (record, don't "fix" without a
cost-model decision):

- `load_state` discards whatever setup charged or budgeted when it restores
  the saved counters; a host that wants a budget after loading sets it again.
- `State::raw_field` reads own fields only, so option tables built on an
  `__index` defaults metatable read their inherited fields as absent. A
  metamethod-honouring variant would be a separate operation with a
  native-call inventory entry; add it only if an embedder needs it.
- Argument errors from a plain Rust helper called directly by a callback
  (not dispatched through the VM) are attributed to that callback.

Cosmetic:

- Tracker comments with quoting damage that `bz` cannot edit: dellingr#3
  opens with "Won`t" and dellingr#6 writes `Send + static` for
  `Send + 'static`.
- dellingr#7's close comment and commit 5b324b1 say `raw_field` takes "any
  fixed-width integer"; the trait doc now lists the actual set (8- to 64-bit,
  signed and unsigned).

### `State::invoke` result-type errors are tested only for strings (2026-11-25)

Only one test checks the "received" type a failed `State::invoke` result
reports, and only for a string result. Nothing pins the reported type for a
table, Lua function or gmatch iterator result, the cases whose type is read
through the heap. Found while landing the error-path-only type
classification in `decode_with`.

### Patterns example replacement label (2026-11-25)

At the next re-pin of `examples/strings/patterns.lua`, label
`string.gsub(log, "%d+", "<NUM>")` as a string replacement.

### Stale workload-file headers (2026-11-25)

Every file here is pinned in `brokkr.d/bench.toml`, so fix the wording at
its next re-pin, not on its own.

- `examples/fields/polymorphic.lua` (which `bench/polymorphic.lua` defers
  to) says it iterates "a fresh table at each step, so per-callsite IC never
  hits". Its kernel (two fields, a numeric `for`) now runs in a typed loop
  region, and the
  dispatch field site reads the cached position in any receiver anyway;
  `wide_sweep` is the workload for that hint. `examples/fields/same_obj_read.lua`
  repeats the description when it points at `fields/polymorphic.lua`.
- `examples/calls/method_polymorphic.lua` says the classes outnumber the
  method cache's two entries per site; its kernel runs in typed loop
  regions, whose per-run cache keys up to eight metatables.
- `bench/host/many_chunks.lua` says the runtime-cache prune falls on every
  65,536th collection; `CACHE_PRUNE_INTERVAL` is `1 << 14` since 63d34b0
  (the 70,000 timed collections still cross it). The
  "Collections over many retained runtimes" section of
  `reference/performance.md` repeats the old interval as history.

- `examples/calls/method.lua` opens "Probe: obj:method() desugars to a
  method lookup + call. Every c:inc misses on the instance and resolves
  through the metatable's __index." The hot loop now runs in a typed loop
  region that calls the method of a loop-invariant receiver, so the
  workload measures the region call, not a lookup per call
  (reference/performance.md, "Method calls and field leaves in typed loop
  regions").
- `bench/patterns.lua` says K is chosen "so one call is ~100ms and the
  standalone run takes a few seconds in a release build". The whole run now
  takes well under a second on bygg, so the sizing claim no longer holds.

## Deferred forward-looking ideas

### Execution trace hook for a stepping debugger

What: a host-installed hook the VM calls on each new source line (or
instruction) with the line and `cost_remaining()`, so a programming-game
client can let the player step through a tick and watch the budget drain.
Nothing like it exists today: the host's only way in mid-run is the
`Interrupt`, which kills rather than pauses.

Preferred shape: record, then replay. The hook only appends `(line,
cost_remaining)` to a buffer during a normal run: it never blocks, never
re-enters Lua (so no native-call inventory entry or re-entry hazards) and
charges nothing (so tracing never changes the traced run). The client scrubs
the trace forwards and backwards; to inspect values at step N it reloads the
start-of-tick snapshot and reruns to N, which determinism makes exact. The
alternative, a blocking hook whose call hosts the debugger UI, avoids
suspension too but fires inside comparators and metamethods and gives no
backwards stepping.

Open: the hot-path cost of the check (feature flag or a separate traced
dispatch loop), line versus instruction granularity, and how a trace marks
nested native invocations.

Why deferred: purely additive and not replay-visible if it charges nothing,
so it does not gate a release.

Signal: work starting on the AI game's debug client.

### Observable GC and cache diagnostics

What: a collection counter on `GcHeap`, exposed as `State::gc_cycles()`
(not replay-visible, useful to embedders as a diagnostic), plus cache
residency, pattern compilation counts and slot identity through one
test-infrastructure feature or `#[doc(hidden)]` accessor usable from both unit
and integration tests. Today `State::pattern_compilations` is a `cfg(test)`
field visible only to unit tests (and makes the unit-test `State` a different
layout from production).

Why it matters: several tests exist to prove "a collection at point X does
not free Y" or "the cache was hit/evicted" but cannot assert the precondition
happened: the GC-rooting tests in `gc_upvalues.rs`, `table_metamethods.rs`,
`table_sort_metamethods.rs`, `src/vm/tests.rs`'s deep-chain test and
`string_charges.rs`'s gsub test; the gmatch cache-eviction and cache-hit cost
tests in `budget_and_iterator_charges.rs` and `string_charges.rs`; and
`string_metatable`'s slot-reuse tests. Each could then assert its
precondition, or construct the collision directly in a `vm/` unit test.

Why deferred: a new public API surface, which is a feature decision rather
than a test fix.

Signal: an embedder asking for GC diagnostics, or a GC rooting bug that one of
those tests should have caught.

### Sparse storage for the array part's stragglers

What: a table's array part stores one contiguous window of its logical
array (`src/vm/table.rs`), which handles FIFOs and cleared prefixes but not
an id-keyed registry (`entities[next_id] = e`, entities dying in any order)
where one long-lived low id keeps every slot up to the newest id stored.
Reference Lua rehashes such a table into its hash part, which would change
`pairs` order here. An order-preserving fix keeps the logical array as it is
and stores keys outside a dense window in a sorted side structure, so
`pairs` still visits array keys ascending; the window could then drop a
mostly-dead prefix even past a live straggler.

Signal: a game script holding a sparse long-lived id map, or a heap profile
showing an array window far larger than its live count.

The 2026-11-17 performance hunt (table-representation scope) reached the same
pathology plus a second one, and proposed separating numeric payload storage
from the logical array boundary. Fill `1..N` and clear `2..N-1`: two live
entries pin an N-wide window that iteration and GC scan. And the append policy
(`table.rs`) places by the historical `vlen`, so keys past the next append
position go to the hash part even when dense: filling `2..N` before `1` builds
a dictionary, then `append_growth` probes the run and `migrate_from_hash`
probes it again while moving it. Keep `vlen` as semantic history; keep
contiguous storage for dense runs and add segmented storage with occupancy
metadata for sparse ranges; let integer entries live in numeric storage before
they join the logical array, their iteration position staying in hash-order
history until the append rules advance `vlen`; migration then changes logical
membership and leaves tombstones without moving payloads; iteration and GC
skip empty regions. Risks: physical placement must never decide `pairs`
order; `#t` keeps `array_len`'s exact binary-search answer; snapshots
reconstruct today's canonical array span including interior nils and the
logical hash history; segmented access can slow dense reads, so the contiguous
form stays. High confidence in the pathologies, medium in their weight on
game throughput. (Performance, but filed here beside the matching entry.)

### Typed `State<U>` for user-data

What: replace today's `Box<dyn Any + Send>` user-data slot with a
generic type parameter on `State`. `State<U>` carries a single `U:
Send + 'static` instead of erased `Any`, eliminating the downcast
on every access.

Sketch: `pub struct State<U = ()> { ..., user_data: U, ... }`.
`RustFunc<U> = fn(&mut State<U>) -> Result<u8>`. Stdlib functions
become generic (or stay tied to `State<()>`, with embedders writing
their own bridges).

Why deferred: it infects every signature that touches `&mut State`,
including `RustFunc`, the host-callback trait, and every stdlib
function. The win over `Box<dyn Any + Send>` is one downcast per
access, which is microseconds at most. Not worth the cascading
generic churn pre-1.0 unless a concrete embedder pushes on it.

Signal that would promote it: a profile showing user-data downcasts
on the hot path, or a 1.0 API pass that lands a coherent generic
story across `State` / `RustFunc` / stdlib. A borrowed per-tick
context is a different question, answered at `State::set_user_data`
(a host-scoped thread-local, not a VM feature).
