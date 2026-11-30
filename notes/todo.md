# todo.md

Forward-looking feature/refactor ideas. Not optimizations - those live in
[optimizations.md](optimizations.md). This is a working backlog; entries
get deleted as they ship or stop being worth tracking.

## Next up

### String cost model 9 is not yet approved (review before the next release)

The commit "One rule for string costs: cost model 9" (2026-11-14) replaced
the per-function string charges with one rule and bumped
`COST_MODEL_VERSION` to 9. The user has not approved it. Nothing is released,
so it can still change or be reverted, folded into the same unreleased bump.

What shipped (`docs/budget.md`, "String costs"): a string library call costs
1, `string.format` 1 per directive (at least 1), pattern matching 1 per
matcher step or substring-scan comparison; bytes read and produced are free,
as for `..`; `table.concat` costs a flat 1. The 2026-11-05 leaning had kept
examination charges and dropped only output charges, and said to ask before
implementing; the implementer read "I thought we already ruled on strings" as
consent and went past the leaning on its codex partner's argument.

Rulings from the user, 2026-11-30:

- `string.rep`, `string.byte` and `string.char` are excluded because with
  them a player could implement maths for free. The budget prices arithmetic,
  and these turn strings into a free calculator (unary arithmetic through
  `rep` and `#`, lookup tables through `byte` and `char`). The README line
  gives no reason today; its May 2026 wording ("work around restrictions the
  game wants to put on the user") was removed on 2026-10-21.
- The model 9 commit wrote into `docs/budget.md` that free code reading
  strings through `<` and negating numbers through `tostring`/`tonumber` was
  accepted "by decision". The user never accepted it; that bullet is removed.
- The governing principle: the same work costs the same however it is
  spelled. Verbose code (a Java student's GenericObjectFactoryClassInstanceFactory)
  must not cost more than terse code, and obscure code (a brainfuck
  programmer's Lua) must not cost less. Any operation may be priced, at any
  price, as long as every spelling of the same work pays the same. Neither
  "keep everything free and accept free maths" nor "price conversions" was
  accepted as such; a rule a player cannot predict from ordinary code (such as
  `..` being free except with a number operand) is wrong.

The audit (2026-11-30, checked against the tree at e468e8a). Default-model
units; the first two rows were run, the rest read from code.

Where two spellings of the same operation disagree today:

- Addition: `i = i + 1` costs 1; the numeric `for` step costs 0
  (`for i = 3, 1e308, 4` with a break on the second pass yields 7 at
  `Cost used: 0`; `OP_FOR_LOOP` is `Free`). The `ipairs` iterator also
  computes `control + 1` for free, and a direct call
  (`local step = ipairs(t); step(t, 41)`) returns 42 when `t[42]` exists.
- Number to text: `tostring(n)`, `"" .. n`, `print(n)` and `string.len(n)`
  cost 0; `string.format("%d", n)` costs 1; `string.sub(n, 1)` and
  `upper`/`lower`/`reverse` of a number cost 1 through their flat call
  charge; `table.concat` renders number elements under its flat 1.
- Text to number: `tonumber(s)` costs 0; a `string.format` numeric
  directive given a numeral string parses it for 1.
- Table write: `x = v` (`SET_GLOBAL`) costs 0; `_G.x = v` costs 1, and `_G`
  is an ordinary table. `t[#t + 1] = v` costs 2; `table.insert(t, v)` 1;
  a hand-written front shift about n; `table.insert(t, 1, v)` 1.
  `{a, b, c}` costs 4; `table.pack(a, b, c)` 1.
- Selection: `math.min`/`math.max` cost 1; compare and branch cost 0.
  `math.abs` costs 1; `x < 0 and -x or x` costs 1 only when negative.
- Folding: `60 * 1000` costs 0; `local k = 60; k * 1000` costs 1 (the one
  documented exception in `docs/budget.md`).
- Counts and positions with no charged event: `string.find(s, "", i, true)`
  returns a normalised start without a scan comparison; `gsub` with an empty
  pattern counts boundaries; position captures; `#t`, `#s`,
  `select("#", ...)`.

Free maths built from these (predates model 9, all at cost 0): negation as
`tonumber("-" .. tostring(x))`; floor, truncation and digit-wise addition by
reading `tostring(x)` against known prefixes and rebuilding with `..` and
`tonumber`; unary counting by appending `"x"` and taking `#`; byte reading
by comparing against prefixes.

What the principle can reach (agreed in the spar): "same work" has to mean
the same specified operations, not the same answer. A branch tree can return
the sum of two input bytes using only comparisons and literal returns, and a
prebuilt successor table read by `pairs` or indexing does addition by lookup.
If equivalence meant every algorithm with the same result, no price list
closes it while comparison, branching and reads stay free, and every
candidate below fails. The proposal assumes the specified-operations reading;
the user rules on that first.

Proposal for ruling (recommended). One schedule of primitive events, each
weight 1 by default, charged identically by every spelling that performs it
(opcode, library call, leaf, typed region):

- Arithmetic result: the operators, and the hidden adds: the numeric `for`
  step on every `FOR_LOOP` execution (a `while` loop with `i = i + 1` also
  adds on its exiting pass), and the `ipairs` index advance in every path,
  including a final advance that finds nil. Folded literal arithmetic keeps
  the folding for speed but charges the operations it folded, so
  `60 * 1000` costs 1 like `k * 1000`.
- Table write: constructor fields, indexed stores, `rawset` and global
  stores (`SET_GLOBAL`, `SET_BUILTIN`) share one event.
- New table and array element, as today.
- Number to text, wherever a number is rendered: `tostring(n)`, each number
  operand of `..`, numeric `string.format` directives, number arguments to
  the string library (`string.len(n)` included), number elements of
  `table.concat`, `print(n)` (host output stays free; the rendering is
  charged, so `print(n)` and `print(tostring(n))` agree), and a number
  returned by `__tostring`. The rule attaches to the conversion, not to the
  operator: `..` always pays its joins, and pays a conversion per number
  operand, so `"x=" .. n` and `"x=" .. tostring(n)` both cost 2 and
  `"x=" .. s` costs 1. The cost of `"x=" .. value` depends on the runtime
  type, by one rule.
- Text to number: `tonumber` of a string; a numeric `format` directive given
  a numeral string pays the parse and the render as two events.
  `tonumber` of a number stays free.
- Join: each boundary between pieces, explicit empty pieces included, so a
  `..` chain of k operands pays k - 1, `"" .. s` pays 1, a `format` template
  pays pieces - 1 by its grammar (`format("%s", s)` pays nothing), and
  `table.concat` pays pieces - 1 with separators counted as pieces.
- Substring extraction (`sub`), and `%c` as number-to-byte encoding.
- Library functions get a published event schedule, not a derived price.
  "Costs what its cheapest Lua spelling costs" was considered and dropped:
  the minimum over all spellings is not computable (lookup code,
  input-specific branches, libraries defined through each other), and the
  obvious expansions do not preserve the domain (`x - x % 1` is NaN on
  infinity where `math.floor` is not). The schedule names the events a call
  performs: `math.min`/`max` a comparison (free), `math.abs` a negation only
  when it negates, `table.insert` append a length read plus an add plus a
  write (2, matching `t[#t + 1] = v`), insert and remove at a position 1
  plus one write per shifted element, `table.pack` a new table plus one
  element per value plus the `n` write. These reverse the 2026-10-14 flat
  charges ("the budget is a game-design instrument"), which the 2026-11-30
  principle supersedes if ruled so.
- Counts and positions an API promises (empty-needle `find`, empty-pattern
  `gsub` counts, position captures): each needs a named event or an explicit
  free ruling; the proposal does not price them.

Free under the proposal: reads, moves, comparisons (string `<` and `==`
included), `#`, `select("#", ...)`, calls, control flow, `tostring` and
`format("%s")` of a string, host output. With it, unary counting costs 1 per
step like `i = i + 1`, string negation costs 3 against `-x` at 1, and digit
reading pays a conversion and every rebuild pays joins and a parse.

Residue the proposal leaves, for the user to accept or close: comparing a
string against constant prefixes identifies its first byte for free
(`sub(s, 1, 1)` costs 1); branch trees and lookup tables compute anything
for free, per the ruling above.

Alternatives considered:

- Strict `..`: reject number operands, so every conversion is an explicit
  `tostring` and `..` has one price. Removes the runtime-type dependency;
  breaks `"x=" .. n` in every script and changes the language surface.
- Price one link only (`tonumber` of a string): leaves the free `for` step,
  unary counting through `#`, and the `tostring`/`format` disagreement.
- Price string comparison and `#` instead of conversions: closes byte
  reading at the root but charges every `if`, and leaves the numeric
  shortcuts (the `for` step, folding, `ipairs`) untouched.
- Accept the residue and document free maths: already ruled out.

Model 9 re-checked against the same rule: its flat 1 for `upper`, `lower`
and `reverse` is a published schedule, not an equivalence, and stands or
falls with the schedule ruling (a per-byte price would match a
`gsub("%l", map)` spelling); `string.format`'s minimum of 1 has no event
behind it under the join rule; `table.concat`'s flat 1 becomes joins plus
conversions. Bytes read by matching stay priced by matcher steps and scan
comparisons, which a hand scan over free comparisons undercuts only through
the first-byte residue above, since any later byte needs a `sub` or a join.

Implementation notes for whatever is ruled: `OpcodeCharge` has no
operand-dependent variant, so per-conversion `..` and a per-join `CONCAT`
charge live at runtime and `analyze_cost` sees only the static part;
`src/vm/numeric_loop.rs` reads the `FOR_LOOP`/`TFOR_LOOP` charge from the
declaration, but asserts `CALL`, `GET_UPVAL`, `GET_FIELD`, `GET_TABLE`,
`SELF`, `TEST_*` and `SET_UPVAL` are free; a new `Charge` entry moves the
snapshot costing record and the pinned order test; `docs/budget.md` "Runaway
loops" ("loops stay free under every model") and "Free by design" change
with a priced `for` step.

Also open, from before:

- `string.format('%c', n)` produces any byte from a number, half of
  `string.char`. It costs 1 per directive, the price of one math call, and
  the reverse direction (byte to number) is already free through
  comparisons. `examples/strings/class_membership.lua` uses it as a
  `string.char` substitute, and `string_format.rs` and `string_bytes.rs` test
  it. Keep it (and say in the README why `char` is excluded while `%c` is
  not) or refuse it.
- A flat 1 for `sub`, `upper`, `lower` and `reverse` however long the string.
- Under model 9 a `find` that misses, or matches late, in a 10 KB string
  still costs about one unit per start position; the up-front subject charge
  model 8 had mainly mattered for anchored and early matches
  (`strings/large_subject` 70963442 to 14438 in `corpus_cost.txt`).
- Other "What the rule leaves open" bullets in `docs/budget.md` (a call
  standing in for several priced operations; strings as a table substitute,
  "Accepted.") were also written by the model 9 commit with no recorded
  ruling.

Stale text to fix with whatever lands: the `str_match` comment in
`src/patterns/luapat.rs` still says callers charge the pattern and subject
lengths; the CHANGELOG string entry omits substring-scan comparisons and
format's minimum of 1.

What a change of mind costs: the code and docs of the model 9 commit, the
regenerated `cost_golden.txt`, `corpus_cost.txt`, error-boundary transcript
and save golden, and the CHANGELOG entry. `GmatchIter` has no
compile-charged flag, which a return to a compile charge would need added,
with its saved form.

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

- `table.insert` and `table.remove` charge their flat 1 before validating
  their arguments, so an argument error still costs 1. Since cost model 9,
  `table.concat` and `string.gsub` admit their charge after argument checks,
  so the table library is split on this.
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
