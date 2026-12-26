# todo.md

The working backlog: features, refactors, test gaps and optimizations.
Entries get deleted as they ship or stop being worth tracking. Performance
entries say what, sketch, why-not-yet, and the signal that would change the
calculus.

## Fix at the next re-pin of a workload file

Every file here is pinned in `brokkr.d/bench.toml`, so fix the wording when
the file is re-pinned for another reason, not on its own (a re-pin cuts its
stored history).

- `bench/` verdict headers saying "see that file for the probe rationale"
  whose `examples/` partner is now a `-- Workload:` rather than a probe
  (arithmetic, pairs, fill, queue, mixed, patterns, literal_find, closure
  and record_tables among them; check each partner's first line).
- `examples/strings/patterns.lua`: the comment above
  `string.gsub(log, "%d+", "<NUM>")` calls it a function replacement; it is
  a string replacement. The kv-flip comment speaks of backreferences; its
  replacement string uses capture references. Its header also calls `replace` "pattern escaping
  + plain gsub", but the escaped needle carries `%`, so every call runs the
  matcher, never the plain substring scan.
- `examples/fields/polymorphic.lua` (which `bench/polymorphic.lua` defers
  to) says it iterates "a fresh table at each step, so per-callsite IC never
  hits". The items are built once outside `_bench`, the kernel runs in a
  typed loop region, and the dispatch field site reads the cached position
  in any receiver anyway; `wide_sweep` is the workload for that hint.
  `examples/fields/same_obj_read.lua` repeats the description.
- `examples/numerics/closed_mode.lua` says its string mode test makes a
  typed loop region decline the loop, and `closed_tally.lua` calls it "the
  same tally in a loop the region declines". A region now decides the test
  of the unwritten capture once per entry (`DecidedTest` in
  `src/vm/numeric_loop.rs`), so both loops run as regions and
  `closed_mode` measures the region with a decided branch, not
  per-instruction upvalue dispatch.
- `examples/calls/method_polymorphic.lua` says the classes outnumber the
  method cache's two entries per site; its kernel runs in typed loop
  regions, whose per-run cache keys up to eight metatables.
- `examples/calls/method.lua` opens "Probe: obj:method() desugars to a
  method lookup + call. Every c:inc misses on the instance and resolves
  through the metatable's __index." The hot loop now runs in a typed loop
  region that calls the method of a loop-invariant receiver, so the
  workload measures the region call, not a lookup per call
  (reference/performance.md, "Method calls and field leaves in typed loop
  regions").
- `examples/tables/nine_sort.lua` says its names are "one beyond the cached
  group limit". The string sort has no group limit any more; it samples the
  first keys and falls back to resolved slices when many repeat.
- `bench/patterns.lua` says K is chosen "so one call is ~100ms and the
  standalone run takes a few seconds in a release build". The whole run now
  takes well under a second on bygg.

## Known laterals and cosmetics

From the `_G`-as-real-table change (2026-10-23):

- Strict-mode globals (`setmetatable(_G, {__index = ..., __newindex = ...})`)
  remain unavailable: `_G`'s metatable is protected and bare global access is
  raw. Supporting it would mean GET/SET_GLOBAL honouring `__index` and
  `__newindex`, a feature decision rather than a fix.

From the configurable-costs, raw_field and naming work (2026-11-01).
Pre-existing and deliberate (record, don't "fix" without a cost-model
decision):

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
- `dellingr-bench` reports `setup_heap_bytes` and `final_heap_bytes`, but
  both come from `State::heap_size`, which counts allocations (objects plus
  strings), not bytes. Rename the keys to say counts (stored runs keep the
  old names, so a rename splits that history), or drop them beside
  `setup_object_count`/`final_object_count`. No key reports arena slot
  capacity, which a memory signal for the arena entries would need.
  (2026-12-01)

## Performance

Measured numbers carry commit and host. Entries tagged B-O1 came in through
the 2026-07-24 corner audits.

### Call path after the frame-stack flattening (B-O1 remainder)

A closure with two or more captures clones its shared capture list
(`Arc<[UpvalueRef]>`) into every frame, a second atomic pair per call next to
the runtime's. The frame must own it, because a Rust tail callee can collect
the retired caller's closure. No workload prices it. `closed_mode` and
`upvalue_bounce` call multi-capture closures, but each call runs a
2,000-iteration loop, which amortizes it. The missing workload is frequent,
short, non-leaf calls to multi-capture closures. If it shows a cost, the
safe owner to try is one counted descriptor per multi-capture closure that
holds both the runtime and the capture list. The closure and its frames each
hold one `Arc` to it, so admission clones one handle instead of two, and the
frame still hoists both slices. The descriptor can own the list storage
directly, so it adds no allocation, and it can hold an exact pair inline.
Owning the list of refs must not root the upvalue cells: closure tracing
marks those today. The 24-byte closure slot assertion and the `usize`
`UpvalueRef` constrain where the refs live, not whether they can move.

Measurement lesson worth keeping: on plantasjen (Zen 3) the first flattened
version moved frames and records by value and lost 14-22% to store-forwarding
stalls although callgrind instruction counts were within 1-4% of the
recursive path; check `vm/eval.rs` comments before moving a `Frame` or
`CallInfo` whole. Callgrind instruction-level counts plus objdump of the hot
function located those stalls. `perf` works on that host only after
`kernel.perf_event_paranoid` is lowered for the boot (the distribution
default blocks unprivileged sampling); with it, `perf record` cycles plus
`perf annotate` of `Frame::run` attribute stalls to instructions directly.

Native-stack follow-up: `MAX_NATIVE_CALL_DEPTH` is 150, not reference Lua's
200, because 200 did not fit the envelope of the time, 2 MiB in the dev
profile. Since the envelope split it is 4 MiB in dev and 2 MiB in release
(docs/limits.md), which 200 fits on the per-level sizes measured then
(about 11 KB dev, 2.3 KB release, plantasjen). What holds it at 150 now is
demand, not stack: raising it is replay-visible, so it waits for a script
that legitimately nests calls made from Rust past 150.

### Arena storage pinned by a high survivor, and in the table and string arenas

The closure and gmatch arenas give back a vacant tail past their highest
survivor (`Arena::trim_vacant_tail`), but one survivor high in a dead peak
pins it all, and the LIFO free stack hands out the highest freed slots
first, so closures made after a peak dies and before the next collection
land there. Serving scattered survivors needs a dense payload vector behind
stable slot metadata (a hop on every closure fetch) or survivor-low reuse
order. The table and string arenas keep their high-water slots: table
handles sit in runtime caches across collections, so their slots need
generation history kept (releasable payload pages), and the weak string
holders were not audited. Promote on a memory profile showing either.

### The table slot's array state: overlap only the cold window metadata

Every table carries the array state, 56 bytes of a 168-byte release slot.
Overlapping all of it with the hash part was built and declined on
2026-12-01 (numbers and reasons at the `Table` doc: `record_tables` and
`list_literals` 9-15% slower). The shape left open keeps both payload
headers, the `Vec` and `TableStorage`, inline and overlaps only the
metadata: a window that starts at key 1 and ends at `vlen` derives `base`
and `vlen` from the `Vec` length, and a separate window form carries them
after a re-anchor or a restored nil tail. It must keep `array_live` and the
`lead` hint exact and the capacity, so the resident charge, identical
across form changes. Promote on a memory profile or a workload where table
slot size shows.

### Sparse storage for the array part's stragglers

A table's array part stores one contiguous window of its logical array
(`src/vm/table.rs`). That handles FIFOs and cleared prefixes,
but one long-lived low key keeps every slot up to the newest key stored: an
id-keyed registry (`entities[next_id] = e`, entities dying in any order), or
`1..N` filled then `2..N-1` cleared, pins an N-wide window that `next` and
GC marking scan (`docs/limits.md`, "State-local growth", documents it). A
second shape: keys past the append position go to the hash part even when
dense, so filling `2..N` before `1` builds a dictionary and then migrates it
key by key (`append_growth` counts the run, `migrate_from_hash` moves it).

Signal: a game script holding a sparse long-lived id map, or a heap profile
showing an array window far larger than its live count. None exists yet.

Two problems, two designs (sparred 2026-12-01):

- Long `next` and mark scans with tolerable memory: an occupancy summary of
  nonempty blocks over the current window lets both skip nil runs while the
  `Vec`, its capacity, resident charges, restore and tagged indices stay as
  they are. No replay-visible change; it costs summary upkeep on every
  array write.
- Reclaiming the pinned memory: a second, sparse array representation
  (ordered pages with occupancy) beside the dense window, not a side list of
  stragglers. A side list was examined and rejected: a border can then live
  below the window, which `array_len`, `append_array_to` (sort copy),
  `overwrite_live_prefix` and the `table.insert`/`remove` shifts all assume
  cannot happen, and a window with no live slot no longer means an empty
  array. Obligations for the sparse arm: `#` keeps `array_len`'s exact
  answer, including borders outside the dense span; tagged array indices
  keep naming absolute keys; `next_with_index` classifies every key in
  `1..=vlen` as an array control; discovery of a reclaimable run is
  maintained or amortized, with a safepoint if unbounded; snapshots keep
  the canonical nil-filled span. And it needs an explicit replay ruling:
  giving capacity back moves the resident score, and a restored state
  rebuilds a plain window, so a continuous run and a restored one would
  reach automatic collection at different points unless the charge follows
  a virtual legacy capacity.

### Field leaves: the optional-field guard (2026-12-01)

`if self.target then ... end` on records whose constructor never created
`target` declines the whole leaf call on every instance without one (and a
region exits at the `CALL`): a truth test needs a raw-present key. Taking it
needs a proof that the canonical lookup answers nil without running code (no
`__index`, or a chain of table `__index` values all raw missing the key),
carried as a nil with no slot to commit; a store to the missing key still
declines. Lazy or transactional site resolution does not cover this (the
missing site is the one the run touches); the reasoning for both is at
`State::try_numeric_leaf`. Plausible in game scripts, but build it on a
registered workload with the shape; none has it.

### Shared record layouts: the storage side

Residue after the shared template index landed (constructor-template tables
share their prototype's position index copy-on-write; no index is charged
by its own size, so pacing and snapshots did not move; `hash_slots::Index`).

Still per instance: the slot vector with its keys. A shape-owned key list
beside a dense value block would drop the key copies. `record_tables` shows
the prototype copy (`HashSlots::copy_with_capacity` copies every key with
its nil) and the split-load cost, but its short-lived records give little
leverage on the rest of the case: a large persistent population of records
from a few constructors, its retained footprint, and `Table::mark_values`
tracing the same keys in every instance, where tracing each layout's keys
once per collection would pay. Promote on such a
workload with a prototype that also measures field reads, since the
key-checked hit (`Table::string_value_at` and the resolver's alternate
positions) would read key and value from two allocations. In c661ff1 an
array-state enum that put a second representation test on every hash access
made `record_tables` 9 to 14 percent slower across code-alignment recipes; a
design with one access path for owned and shared maps is not shown to pay
that, but owes the measurement. It owes: layout ownership once the constructor's runtime dies
(the collector must trace the keys from a reachable owner), deletes and
appends on one instance, `Table::compact_dead`, `next_with_index` and
`snapshot_hash_slots` keeping logical slot order and tombstones, and
resident accounting that keeps the collection schedule across save and
restore. Fusing pinned writes after a dynamic value was built and measured
inconclusive (reasoning at `Frame::template_init_run`).

### Method IC: a key-checked position pair for metatables beyond two

More identity entries are refused on measurement (reason at
`FieldLookupCacheSlot`): `calls/entity_tick` cycles four classes through one
canonical `e:step()` and four entries, every call a hit, bought about 1
percent there. What is
left is a different mechanism, a hit-only key-checked position pair: the
remembered `__index` position in the receiver's live metatable still holds
`__index`, its current value is a table, and the remembered position there
holds the site's key live; any failed check falls through to
`State::walk_index`. Its coverage is per-instance metatables sharing one
`__index` table (identity entries churn, one pair hits), and its hit could
cost less than an identity entry's on classes with compatible positions
(no identity scan, no cached-handler compare, a key check instead of the
version). `entity_tick` has the compatible-position shape (each class sets
`__index` then `step`), so it can measure the hit-cost question, bounded by
that 1 percent; no workload has per-instance metatables. Obligations at
`walk_index`: the
pair reads the current `__index` and follows it (a replaced handler table
with the key at the same position answers from the new one); an `__index`
replaced by a function, and a tombstoned key in the first handler table with
a deeper handler supplying it, both fall through to the walk, which owns call
setup and depth units.

### `column_key`'s region still trails canonical dispatch (2026-12-01)

On 8e74179 (bygg, `brokkr bench wall`, best of 3, dirty experiment) with
every numeric-`for` region turned off at `FOR_PREP`, `column_key` ran
2315 ms against 2636 ms with its inner `sum = sum + us[i][key]` loop as a
typed region; every other region workload won with regions on. Deferring
the per-pass mirror publication to checkpoints that service the poll flag
closed most of it (matched 2610 to 2417 ms), leaving the region about 4
percent behind canonical dispatch (unmatched). The body (record read,
keyed record read, one add) removes almost no work, so the remainder is
the control runner's per-operation and per-entry overhead: entry setup
(the mirror and per-site arrays zeroed, mirror load, key resolution, 60
entries per kernel) and per-pass `charges` walk and two `cost_fits` tests.
Carrying the segment's admission into the tail was measured and refused
(reasoning at the tail charge). A persistent record-slot hint and a
minimum trip count are refused (reasoning at `State::record_slot` and the
`FOR_PREP` region entry). What would close it: cheaper entry (only the
arrays a body shape uses) or a recognition rule that declines a body with
nothing to remove, which needs a work model, not a one-workload threshold.

### Typed region coverage: what still dispatches canonically (2026-12-01)

The typed regions and numeric leaves (`src/vm/numeric_loop.rs`) are the
fused-handler family with `f64` intermediates; a general lowered execution
stream for every function was refused (reasoning at the `BytecodeRuntime`
doc in `src/vm.rs`). What they do not take, each worth building only when
a registered workload spends time there:

- Loops that are not numeric `for` or `ipairs`. Worth building for a
  `while` or `repeat` loop whose body is the work a region removes most of:
  number and captured-number arithmetic (`closed_tally` runs in 3.8 s as a
  region against 6.8 s canonically), not record reads. The registered
  `while`/`repeat` workloads are the other kind and were written to stay
  canonical: `wide_sweep` and `key_sweep` probe the GET_FIELD and
  GET_TABLE key-position hints. A record-read body like theirs gains
  nothing as a region: `column_key`'s numeric-`for` region still trails
  canonical dispatch (numbers in the entry above). A region for either form owes its own head and tail:
  zero trips for `while`, the body before the test for `repeat`, and the
  real backward transfer's checkpoint and cursor, never a `FOR_LOOP` tail.
- Record stores, three separate gaps: a direct store to an invariant
  receiver (a field leaf store is already admitted; `same_obj_write`
  exercises the direct one), a dynamic-key `SET_TABLE`, and a non-number
  store to a live record field.
- Branches: a bare `TEST`, string or nil compare of a value the body
  changes (the `if e then ... e.x end` tombstone idiom on a per-pass
  record). Such tests of a value the region never changes are decided at
  entry (`DecidedTest`). A raw-present literal record field is
  truth-tested whatever its type; a missing or inherited one exits.
- Calls: `f(g(x))` declines even when both are leaves (the runner tracks
  one pending callee and an inner exit would have to restore the outer
  binding); a local-register callee is outside the region call shapes
  (it can still run activation-free through call dispatch when it has a
  leaf plan and passes the leaf guards); open arguments or results; a
  method that calls or returns early; an own-method hit on the record
  path (the invariant-receiver path accepts one); a method found through
  a function `__index`; more than eight receiver metatables at one record
  call site in one run.
- A number key on a record (`m[i][j]`); a register key must be an
  entry-checked string, so a string-producing read used as a key
  (`column_key`'s outer `cs[c]`) stops the region at that read.
- Three ordinary spellings of shapes a region does take, seen in bytecode:
  `total = total + rec:method()` on a record read in the loop (a `MOVE` sits
  between the record load and `SELF`), `x = upvalue.field` into an existing
  local (the `GET_FIELD` destination differs from the scratch register), and
  `upvalue_table[computed_key]` (the key is computed between `GET_UPVAL` and
  `GET_TABLE`). Each runs as a region once the value goes through a fresh
  local. `bench/method_polymorphic.lua` has the first shape, so check its
  bytecode before reading its numbers as a region's.
- Construction passes (`{}`, constructor calls, `SET_TABLE`), such as
  `object_fields`' first pass.
- Arithmetic chains in activated functions (fib's `n - 1`, `n - 2`, `+`):
  the chain crosses calls, the recursive call path is where the profile
  puts the time, and a pair fusion has little to combine.

Any extension owes what the regions owe now: the canonical root set at
every collection (a dead register still roots, so neither a deferred write
nor an object held only natively is free), the completed effects and
charged prefix at a refusal, canonical registers and captures restored
for the completed prefix at every partial exit back to dispatch,
evaluation order and rounding (no reassociation, no FMA), canonical fault
and call-site pcs, admission
and interrupt behaviour, and native-stack measurements for anything live
across a native re-entry. Gate a canonical-dispatch fusion on a profile
isolating the work it removes and a matched net win including guard
misses.

### Bracket class ranges in pattern compilation

`bracket_class` in `src/patterns/luapat.rs` sets a range one byte at a time,
up to 256 insertions for three pattern bytes, and the class is scanned twice.
Compilation runs without an interrupt poll, so a long pattern of distinct
classes is the longest stretch between polls (`docs/budget.md` documents it as
bounded). Filling a range with word masks removes most of that without
changing a result. Promote on a workload that compiles many such patterns.

### Snapshot path

Benched by the `snapshot` scenarios (`brokkr bench snapshot --scenario
snapshot_save` or `snapshot_load`). Save is done for now: the frame walker
(per-object frames reading tables through `Table::snapshot_view`, no
per-slot tasks or placeholders) takes save to about 0.5 ms of a 2000-unit
world (bygg). What is left is load, about 1.5 ms, and its time is spread
out (perf, bygg, 2026-12-01, on top of 5751e60): decode of `SavedVal` and
`SavedObject` about 17%, the per-table materialize closure 6%,
`validate_table_shape` 6%, `rebuild_from_snapshot` 5%, the content-ordered
string set of `validate_unique_strings` 4%, and the ordered duplicate-key
sets of the 2000-key names table about 8% across verify and materialize
(both checks prove different things, see `UniqueKeys`; neither can go). The
first thing to measure is how much of materialize and rebuild is the
temporary decoded-pair `Vec` built per table after verification; it can be
cut without touching either check or the verify-before-materialize
admission.


## Deferred forward-looking ideas

### An integrity check in the save format

What: a deterministic checksum in the save envelope, so a damaged save fails
to load instead of loading as a different valid world. Today the envelope
checks magic, versions, limits, consistency and trailing data, but a flipped
bit in the RNG state (every `u64` is accepted) or in a stored number gives a
structurally valid save with a different future. A structural verifier cannot
tell two valid worlds apart. Detecting replacement by another valid save is a
separate matter: that needs an expected identity the host keeps itself.

Why deferred: the project does not promise damage detection beyond structure,
so this is a new guarantee and a format change, not a fix.

Signal: a host that stores or transfers saves over something that can damage
them.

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
