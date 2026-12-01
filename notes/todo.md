# todo.md

The working backlog: features, refactors, test gaps and optimizations.
Entries get deleted as they ship or stop being worth tracking. Performance
entries say what, sketch, why-not-yet, and the signal that would change the
calculus.

## Next up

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
  units remain per call for `find`, `match`, `gmatch` and `gsub`, per byte
  for `upper`, `lower` and `reverse`, and for `%q` of a string
  (`FormatQuote`), the math functions but `abs`, `min` and `max`, and
  `table.sort`.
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
  does). Crossing-point order relative to other code (a fused `..` charging
  its conversion after every operand is evaluated, unlike an explicit
  `tostring`) differs by construction and is not priced.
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
  a string replacement. Its header also calls `replace` "pattern escaping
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
- `bench/host/many_chunks.lua` says the runtime-cache prune falls on every
  65,536th collection; name `CACHE_PRUNE_INTERVAL` instead of a number.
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

## Performance

Measured numbers carry commit and host. Entries tagged B-O1 came in through
the 2026-07-24 corner audits.

### Per-instruction weight of the register dispatch loop (re-measured 2026-11-25)

Measured on bygg (Zen 5, 9950X3D2) at 4495fca with the 8-byte `Val`.
`bench/closed_mode` (canonical dispatch of upvalue, arithmetic and branch
ops): about 55 machine instructions and 9 cycles per VM op at an IPC near 6,
branch misses negligible. The loop is issue-bound, so retired instructions
translate into cycles.

Residue: the code slice's pointer and length are still reloaded from spill
slots at the dispatch head; nothing shown recovers them. The other weight
sources: register bounds checks have their own entry below; the pending
cost batch is gone (every charge debits one live balance in `State`,
`Frame::charge_at`); `GET_UPVAL` indirection is settled (capture slice
selected once per activation in `run_frame`, closed-cell fast path refused
at `State::upvalue_value`; region captured-leaf calls on captured numbers
and bodies that write an upvalue and call are refused at `Layout::load` and
`Layout::finish`).

### Register access bounds checks

Measured 2026-11-25 on bygg, 4495fca, matched interleaved `--commit` pairs,
3 rounds: making every value-stack index unchecked (throwaway newtype over
`State.stack`) took closed_mode 4364 to 3782 ms (-13%), the composite
`benchmark` -4%, wide_sweep -6%, key_sweep -5%, each 3 of 3; arithmetic flat
(its hot loop is a typed region). Instructions on closed_mode 86.1e9 to
72.6e9. This overturns the 2026-10 Zen 3 refusal.

`unsafe` unchecked access is refused: the verifier would become a
memory-safety boundary for snapshot files. A padded stack with fixed register
windows was tried and lost. Untried safe shapes, each judged only by a
matched A/B against the plain `Vec`: a single checked maximum-index guard on
a multi-operand fast path (`SET_TABLE`, `GET_TABLE`) with safe indexing of
the same slice, adopted only if release asm drops the subordinate checks;
and a register borrow kept across heap-only fast paths (a raw `GET_TABLE`
hit writing its result through the borrow that read its inputs). Medium
each; check the asm first.

### Call path after the frame-stack flattening (B-O1 remainder)

Lua-to-Lua calls run in one dispatch loop over a per-invocation frame stack
since 27ee714. `CallInfo` names its code by runtime-cache key and admission
copies the callee's layout instead of cloning an `Arc`, so a Lua call keeps
one `Arc` pair (the frame's runtime); the `CallInfo`/frame merge is not a
standalone item any more (reasoning in the `Frame` doc). What is still open:

- Continuations for `__index`/`__newindex`/`__len` function handlers
  (`index_call`, `newindex_call`, `len_call` in `registers.rs`) and the
  generic-for Lua iterator (`instr_tfor_call`): probed, not built. Sort
  comparisons and `gsub` replacements were refused earlier (`table_sort`;
  gsub as replay-visible). The probe pair `handler_reentry` / `handler_plain`
  (registered at both scales; six calls per trip, equal charged cost) ran
  34.6 against 28.9 ms per warm run on bygg at 01a96ff, best of 3: about
  6 ns of about 38 ns per call on a loop of nothing else, about 2 percent of
  `rust_boundary` if the gap transfers. The two programs differ in
  dispatch shape (operand staging, `while` against fused `TFOR_LOOP`), so
  this is an estimate, not a bound either way. Reopen by building the shape
  below and measuring it against the nested build on the same two probes,
  then plain-call workloads and `rust_boundary` in a matched A/B; a
  proxy- or iterator-heavy game script is the case it would serve.
  Shape (2026-11-25 spars): `eval_batched` returns to Rust when
  `frames.len()` reaches a per-invocation return boundary instead of the
  constant 1, so ordinary returns keep `return_to_caller` and its
  `OP_CALL` decode untouched (watch the codegen of a loaded boundary in
  `Frame::run`). A handler pushes its frame on the same vector; a
  continuation record holds the previous boundary, the destination (decoded
  per caller opcode: `GET_*`/`LEN`/`SELF` write the first result or nil to
  `R[A]`, `SELF` without replaying `R[A+1]`, `SET_*` discard, `TFOR_CALL`
  projects from `R[A+3]` and keeps the real `TFOR_LOOP` back-edge poll),
  the resolver's metamethod units and the logical native-depth increment
  (replay-visible, must stay). Tail calls replace the frame at the
  boundary depth, so the record survives them, unlike `CallInfo.chain`,
  which `tail_call_from_lua` releases first. Completion keeps today's exit
  order: validate the full count while the callee is
  live, close its upvalues, then write caller slots; a refused admission is
  reported at the caller opcode after the temporary window is cleared.
  Errors unwind across continuation boundaries in today's order. Keep the
  temporary call window and admission order (reusing destination registers
  could change what fits the stack cap).

The 2026-11-30 performance hunt's closure hunters (source-only) add, for
calls to real closures: a Lua call reads the same closure three times
(`call_from_lua`'s leaf probe, `classify_callee`, `admitted_frame`), writes
`CallInfo` and `Frame` into two vectors, takes atomic refcounts on the
`BytecodeRuntime` per call and per closure creation and death, and the
return re-decodes the caller's `OP_CALL` for its result count. Opus proposes
State-owned runtimes addressed by id (reclaimed only with no live
invocation), one activation record carrying the expected result count, and
one classification per call, with a weaker variant if `unsafe` for a
stable-address store is refused (frames borrow the runtime from the closure
their function slot already roots). Codex proposes the same direction:
resolve the callee once, state-owned executable ids valid across
collection, results written straight to the continuation's destination,
explicit logical stack accounting, and interpreter continuations so the
dispatch loop can release its frame borrow before re-entry. Both flag native
frame size, GC rooting, snapshot rebuild and tail calls. The 2026-11-17
hunt's calls hunter proposed the same single activation record and
VM-owned continuations.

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

### Per-kind arenas keep their high-water storage (2026-11-26)

A State that peaks in one object arena keeps that arena's slot vectors
after the peak dies. The closure arena can empty in a State that runs
chunks on demand and keeps no Lua function alive between jobs. When a
sweep leaves the closure or gmatch arena empty, that arena could be reset
to its fresh state behind a byte threshold. That reset is sound with
today's cleanup, as `Occupancy::sweep`'s doc records. It would change the
high-water promise in `docs/limits.md` "State-local growth". Restarted
generations would also let a stale handle alias at once rather than after
2^15 reuses. Promote on a host workload with a large closure batch
followed by a long quiet phase. The empty-arena sweep early-out was
refused, and the reasons are at the same doc.

### The table slot's array window is always resident (2026-11-26)

The table arena slot is 168 bytes in release (pinned in `object.rs`). The
inline hash pairs are not the lever: the map variant overlaps them, so
dropping inline storage recovers one word (measured; reasoning at
`TableStorage`). The array part's state is: the `Vec` plus `base`, `vlen`,
`lead` and `array_live`, 56 bytes on x86_64, carried by every record that
never has an array part. Moving it behind an optional handle would shrink
record slots by about a third, at a dependent load on array access. The
correctness condition: absence must represent the complete default array
state, and dropping an empty backing block must keep the logical window
and the capacity-based resident charge (replay-visible GC pacing) as they
are. Promote on a memory profile or a workload where table slot size shows.
The array window's other problem, sparse stragglers pinning it wide, is
"Sparse storage for the array part's stragglers" below.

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
game throughput.

### Field-site position hints: residue

GET_FIELD and SELF read the site's cached position in any table receiver as
a key-checked hint (`State::get_current_cached_field`, `Table::string_value_at`;
the measurements and the refused shape-id IC are recorded there). What is
left is one position per site. A site whose receivers alternate between
layouts that hold the key at different positions misses on every switch and
refills from the keyed lookup. N positions per site cover the same hits a
per-site set of N shape guards would, with no table field; each failed
guess reads another slot of the receiver, where a shape guard would compare
an already-loaded id. The same alternating shape is the only one where a
`GET_FIELD`/`SET_FIELD` pair on one receiver and key would gain from
sharing a cell (the read's refill would warm the store); the reasoning is at
`Bytecode::assign_cache_slots`. No registered workload has it: promote
either on one with persistent alternating-offset misses. A cross-receiver
store hint is refused on cost, not soundness (reasoning at
`State::store_field`).

### Branching leaves: field sites resolved on every path (2026-11-25)

Every field site of a leaf is resolved before it runs, so a leaf whose
skipped path reads a field the receiver lacks declines the call. A leaf
runs whole or not at all, so only sites that every path reaches before
its first store can be resolved lazily: mark a failed one unavailable and
fail the leaf at the `CALL` when a run reaches it, its result, path and
charges discarded. No workload has such a leaf. (Admission by the weight of
the path taken is a separate matter and has landed, for pure leaves only;
field leaves keep the whole-weight test.)

### Shared record layouts: the storage side

Residue after the shared template index landed (constructor-template tables
share their prototype's position index copy-on-write, each still charged the
full index, so pacing and snapshots did not move; `hash_slots::Index`).

Still per instance: the slot vector with its keys. A shape-owned key list
beside a dense value block would drop the key copies, but the key-checked
field hit (`Table::string_value_at`) would then read key and value from two
allocations instead of one slot; it reopens only with a measured win on a
field-read workload as well as on `record_tables`. Fusing pinned writes after
a dynamic value was built and measured inconclusive (reasoning at
`Frame::template_init_run`).

### Method IC: three or more receiver metatables at one canonical site

Each allocated GET_FIELD or SELF slot holds two one-level method entries
(two-way LRU, keyed by receiver metatable identity) beside the field, route
and string-method cells. The SELF-only family split is refused (reason at
`FieldLookupCacheSlot`). The registered method kernels (`method`,
`method_polymorphic`) now run in typed loop regions, whose per-run cache
keys up to eight metatables, so they no longer exercise this IC; no
registered workload has a canonical site cycling three or more one-level
receiver metatables.

The case that would: a canonical site (a host callback `tick(obj)` doing
`obj:step()`, or a shared accessor for a prototype default) cycling three
or more metatables, including per-instance metatables that share one
`__index` table, which exhaust identity-keyed entries though the route is
the same. First shape to try: a hit-only key-checked position pair after the
receiver's raw miss (the remembered `__index` position on the live
metatable still holds `__index`, its value is a table, and the remembered
position there still holds the site's key with a non-nil value; any failed
check falls through), the cross-receiver own-field hint applied twice. If
positions are stable but incompatible, a bounded overflow consulted only
after the inline entries miss. A State-global (metatable, key) backstop is
untested, not refused.

Signal: a workload of that kind with measured replacement misses, or a
memory profile where field cache slots matter.

Note: caching misses was tried and dropped. An exact absence proof (no hash
slot for the key, unchanged version and slot count) is sound but validating
it reads as many tables as the uncached miss, so it saved nothing on
`bench/method_chain.lua`. The repeated direct attempt that cost it its time
is gone since the register-native rewrite (each table read once per
lookup; 85.3 to 64.7 ms warm, plantasjen, df80d81 against the rewrite).

### `ipairs` regions: eager record bind (2026-11-25)

A typed `ipairs` region whose body uses the value as a record binds it at
the pass's first operation (`OpKind::Bind`), so a value that is no table
hands the rest of the loop back even on a pass whose path never touches
it (`if active[i] ~= 0 then s = s + u.x end` over records mixed with
`false`), and the key-1 entry rule means no retry. The per-path fact a
lazy bind needs exists: `Facts.rmust`. A bind at each consumer reached
without it also needs the yielded register's stack value to be the
step's (refuse intervening writes or call clears), must exit at the
consumer's first instruction before its charge (not at the body start,
which would replay the prefix), and must sit at branch targets that land
on a consumer. The self-guarded tombstone idiom (`if e then ... e.x end`)
additionally needs a region op for a bare `TEST` of a register, which no
region admits today. No workload holds such an array.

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
  GET_TABLE key-position hints. On bdac62a (bygg) `key_sweep` ran its
  kernel about 5% faster than `column_key`, its numeric-`for` twin whose
  inner loop is a region (a full-kernel comparison; notes/performance.md
  has the numbers). A region for either form owes its own head and tail:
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

### Snapshot path

Benched by the `snapshot` scenarios (`brokkr bench snapshot --scenario
snapshot_save` or `snapshot_load`). The first profile (perf, bygg,
2026-11-25) put about a quarter of save in a reachability set that repeated
the id maps, and about a third of load in per-table duplicate-key sets built
from copied string bytes, run twice. Both were removed, and save now takes
about 0.8 ms and load about 1.5 ms of a 2000-unit world (teardown included).
What a perf profile of that build still shows, none of it measured as a
change yet:

- **Save:** after the pending-slot conversion pass and the id-map regrowth
  were removed (a later profile, same day), `run_tasks` itself is about a
  third, `SavedVal::encode` 10%, `object_ids` probes 6%, the placeholder
  fill of each table's entry vector 6%, `Table::snapshot_entries` and its
  per-table `Vec` 10% together, `string_id` 4%. Building the saved pairs
  straight from `snapshot_entries` instead of a placeholder vector filled
  by tasks would cut two of those, but the task stack is what gives ids
  their DFS order, so it must not change which value is encoded when.
  Perf symbol names here are unreliable: identical code folding gives one
  `reserve_rehash` body every map instantiation with the same bucket
  layout, which is why the old profile named `bytecode_caches`.
  Unverified: the earlier profile, whose call stacks were unreliable, put
  about 7% on building a `BTreeMap<ObjectPtr, String>`, probably
  `build_env_reverse` run once per save in `SaveBuilder::new`. Confirm it
  in a profile with reliable stacks before acting on it.
- **Load:** the time is spread out. Decode of `SavedVal` and `SavedObject`
  is about 17%, `rebuild_from_snapshot` 5%, `validate_table_shape` 5%, and
  the remaining duplicate-key sets of tables past eight hash keys under 4%
  each. No single site dominates.

### `string.format` cached plan (deferred, 2026-11-24)

`perf record` of release `bench/format_literals.lua` (bygg, b85864e) put
about half of `format`'s own samples (about 10% of the run) on the bytewise
scan for the next `%`, directive parsing a few percent of `format`, and
about 15% of the run in allocator growth of the output. The original
word-at-a-time scan and a bounded capacity hint on the first literal run cut
about 25% of the cycles in the same profile, and `format`'s own time had no
hot spot left (wall, bygg, two matched `--commit` pairs in both orders
against b85864e: 646, 643 to 524, 520 ms; measured with the word scan,
before `memchr` replaced it unmeasured). Re-argued and refused again on
2026-11-25: a plan cannot size `%s` output before its `__tostring` runs, so
it cannot remove the output buffer, and that buffer is now the State's
reusable result buffer anyway. A plan cache keyed by template identity would
now save only the parse and the per-run scans. Reopen only if a warm,
directive-dense workload with cheap arguments profiles the parse as
meaningful; `--hotpath kernel` cannot answer it (`format` and
`format_argument` are native-call inventory entries and carry no
measurement site), so use `perf`.

Constraints on a plan: a byte bound on construction (a 16 MiB `%%` template
is about eight million escape events, and a malformed suffix must not change
the error a call raises); invalidation on collection (a `StringPtr` is
reused; the pattern cache is the precedent) without extending the interned
template's life; survival of nested `__tostring` calls that can evict it;
and today's event order (missing argument before parse, parse and
validation before the charge, charge before rendering, a poll per `%`, a
bad spec reported only after the preceding literal append, so
`string.format("%z")` reports the missing argument). `%s` may run
`__tostring`, `%p` assigns an identity, some numeric conversions read and
charge numerals, and joins follow construction. The 2026-11-17 hunt's
variant executes a predecoded template in segments (literal spans and
directives, ordinary conversions through split State access) rather than
parsing every call. Residual allocation: `%s` of a non-string without a
string-returning handler (`TostringRendering::Bytes`).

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
