# performance.md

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

Findings of the 2026-11-17 performance hunt: ten codex hunters
(`write-sol-high`), one per scope (dispatch, cost charging, calls, table
representation, lookup paths, heap/GC, strings and patterns, table/math/basic
libraries, codegen output, host boundary). Every account is source-only: no
hunter built, ran or measured anything, and every payoff below is a
hypothesis. Where a mechanism already had an entry in `optimizations.md` or
`todo.md`, this hunt's account was added there instead of here; those entries
are listed at the end.

"Rewrite" and "local" are the hunters' own classifications.

---

## PERF-002 - Fused execution ops with intermediates in native locals

Raised by the dispatch hunter (its lead rewrite) and the codegen hunter
(typed numeric execution inside its whole-function optimizer, refused as a
compiler pass; the reasoning is at the `codegen.rs` header).

**Bottleneck:** every arithmetic instruction independently fetches, selects a
handler, addresses operands, checks types and writes a tagged result to
`State.stack` (`frame.rs` arithmetic handlers and dispatch loop). For
`sum = sum + i * 2 - 1` the codegen already uses constant operands and writes
the result straight to `sum`, so no move problem is left: what remains is
three dispatches, repeated tag handling and intermediate stack writes. For
`total = total + entity.health`, `reg_get_field` writes the field into a
register and the add reads it back.

**Redesign:** a lowered execution ISA with a finite family of fused handlers
(arithmetic chains, field-read-and-add, field updates, indexed read then
arithmetic), keeping intermediates as `f64` locals and composing existing
primitives such as the own-field cache probe (`eval_index.rs`). Needs a real
lowering pass with control-flow targets, operand dependencies, capture
information and temporary liveness. A vector of decoded micro-ops interpreted
one by one would keep the bottleneck. The codegen hunter adds that a compiler
can prove the induction value and an accumulator numeric through a loop, so
the fused forms can skip tag tests.

A separate unsaved execution stream (derived from verified bytecode, for
fresh compiles and snapshot loads alike) is this entry's to build, not a
prerequisite landed ahead of it: the comment on `BytecodeRuntime` in
`src/vm.rs` records why. Its case here is that fused forms stay out of the
persisted opcode set and out of what snapshot admission must accept. It owes
what the hunt named as constraints: admission keeps the logical frame
reservation and refusal point (`eval.rs` call admission plus
`FRAME_HEADROOM`); values held only in native locals or in a shorter-lived
register change GC roots and so later `%p` rendering; and a fused op that can
fail or run out of budget at either constituent must identify the
constituent reached and its charged prefix. `CallInfo.ip` can stay canonical
if the executor records the canonical call site at the boundary. Region
accounting need not wait on such a stream: proof
metadata keyed by canonical pc, an IR emitting existing opcodes, or canonical
block boundaries priced per State are each candidate shapes for it.

**Landed part** (`src/vm/numeric_loop.rs`, reasoning in its module comment
and at `State::try_numeric_leaf`; numbers in `reference/performance.md`):
- Numeric-for loop regions over an `f64` mirror, keyed by the canonical
  `FOR_PREP` pc and selected by an entry guard on every register read before
  written. Their bodies take arithmetic, `UNM`, `MOVE`, `LOAD_NUM` and
  loop-invariant field reads (`GET_UPVAL r; GET_FIELD r r k`, and `GET_FIELD`
  on a register the body never writes), each field read once at entry as a
  raw present number.
- Numeric leaves: a function whose code up to its first `RETURN` is that
  arithmetic over its parameters, returning one value or none, runs inside
  `call_from_lua` without an activation when its arguments are numbers.
  Every admission check is made first and declines rather than fails. This
  was the argument-guarded specialization the call-site hunt asked for; the
  tag test it named was never the cost, the activation was.
- Loop regions calling numeric leaves through a global or upvalue
  (`GET_GLOBAL`/`GET_UPVAL r`, then `CALL r` with fixed arguments and one
  result). The callee is read once at entry: the per-iteration identity
  check this entry once asked for is unnecessary, since nothing the region
  or a leaf runs can rebind it. Each call polls as its admission would and
  hands off to canonical dispatch on a set flag or a possibly refused leaf
  charge.
- Field leaves: a leaf body may also read and store string-keyed fields of
  a table parameter or an upvalue table and may return nothing (the method
  shape `self.count = self.count + n`), resolved to live slots at entry
  (`State::resolve_sites`). bench/method 3.1 s to 1.7 s. Fusing
  `GET_FIELD; ADD; SET_FIELD` in the dispatch loop or as a persisted opcode
  was weighed and passed over: both keep the activation, which is the cost.
- Branches and indexed reads in regions without calls: forward number
  compare-branches and `JMP`s, and raw element reads of a table read once
  at entry, exiting to canonical dispatch at a non-number element
  (`State::run_control_region`). bench/cull 1.28 s to 0.77 s.
- Method calls and field leaves in straight-line regions: `SELF` on a
  loop-invariant receiver, field leaves, calls keeping no result; method,
  route and field slots resolved once at entry, declined when a leaf store
  key meets a key the region resolved (`State::resolve_callees`).
  bench/method 1.6 s to 0.54 s, method_chain_counter 1.5 s to 0.57 s;
  global about 5% slower, read as layout (reference/performance.md).
- Records in regions without calls: a `GET_TABLE` whose destination is
  next used as a field receiver reads a table element per iteration, whose
  number fields the body reads and stores raw, each store resolving its
  live slot before its `TableWrite` charge and exiting to canonical
  dispatch when the key is not live; a site's slot is reused across
  records of one layout by key-checked position. bench/store_loop 4.2 s to
  1.7 s on bygg.
- Method calls on records, calls beside branches, nested loops and number
  upvalue reads in regions (`State::run_control_region`): bench/method_polymorphic
  2.1 s to 1.4 s, object_fields 3.4 s to 3.0 s, store_loop 1.7 s to 1.5 s;
  cull flat with its outer loop now a region (reference/performance.md).
- Truth tests of record fields (`if u.alive then`, `if not u.dead then`):
  `GET_FIELD d r k; TEST d` on a record runs as one region operation that
  writes the live value of any type to `d` on the stack and drops `d`'s
  mirror slot from publication until a number write (`Layout::record_test`);
  a key not live in the record exits at the `GET_FIELD`. bench/alive_update
  1482 to 1379 ms (3 of 3 matched pairs, bygg, 0288cac5 against the
  landing build); store_loop 1461 to 1484 ms in the same pairs with an
  unchanged executed path, read as layout.

What the landed work taught: canonical-pc metadata with the canonical
instructions as the fallback needs no position map or execution stream;
deferred register writes are exact once the first checkpoint has published
every written slot; free constituents let a fused read sit inside the
per-operation charge path with no refusal between its halves. The exact `i64`
countdown was not built: the f64 add and compare are not where the loop's time
went. After the NaN-boxed `Val`, a record region is only a few percent faster
than canonical dispatch of the same kernel (alive_update 7%): record-shape
residue is worth taking for loops that already run as regions, less as a
headline win on its own.

**Residue:** loop bodies storing anything but a number into a live field
of a record (a store to an invariant receiver, a dynamic-key
`SET_TABLE`), a non-number branch (a truth test of anything but a record
field present raw in its record, so a field the record lacks or inherits
exits; a string or nil compare), a
call to anything but a numeric leaf (nested `f(g(x))`, open arguments or
results, a method that calls or returns early), a
method the record holds itself or finds through a function `__index`, or
more than eight classes at one site still run canonically. A string read
into a register used as a key (column_key's `cs[c]`) stops a region that
holds it at that read; the loop inside it, which reads `us[i][key]`, is a
region. A number key on a record (`m[i][j]`) still declines: the record
read by a key register takes only an entry-checked string. Straight-line chains in functions that
are not leaves (fib's `n - 1`, `n - 2`, `+` around its calls) still
dispatch per instruction. object_fields' remaining time is its
construction pass (`{}`, `new_unit` calls, `SET_TABLE`), which no region
takes.
One stable shape for a two-op fusion: after a handler, test the actual next
opcode and enter its body directly inside the dispatch loop. That is a
subset of what threaded dispatch was after (a predecessor-specific path for
one chosen successor), without its native-stack hazard (threading itself is
refused at `run_frame`). The
dispatch hunter's encoding note also lands here: redesign the 64-bit word
around fused handlers' operand needs rather than narrowing it first.

**Payoff:** removes dispatches, ip updates, operand decode, temporary
store/reload and repeated type checks together; the mixed workloads contain
arithmetic chains and field-read accumulations.

**Risks:** each constituent keeps its own charge and error position; no
upfront charging of a whole expression, no reassociation, no FMA. Failed
guards resume original semantics before effects commit; partial exits need
the intermediate state and original instruction position. Captured locals,
allocation and metamethod calls are materialization boundaries; values held
only in native locals are absent from the root inventory, so they must be
restored before allocation or re-entry. Backward-transfer interrupt polls stay
placed.

**Classification:** rewrite, dispatch hunter's highest conviction. Afterwards, if
it works, broader instruction-description machinery is a follow-up.

---

Findings of the 2026-11-30 performance hunt, which followed the cost model 9
event schedule (commits d549c6e, 10dfaaa, cde2246). A matched A/B against
f4ffa82 on bygg (invocation 58219568, three rounds) showed `constants` +40%,
`gsub_replace` +15%, `closure` +10% and `patterns` +8%. Eight hunters, two per
scope (Claude Opus 5.5 and codex `write-l3`), on four scopes: literal
arithmetic without folding, string and pattern charging, the closure
workload, and the cost machinery. Source-only: nothing was built or
measured, and every payoff is a hypothesis. "Rewrite" and "local" are the
hunters' own classifications. Where two hunters proposed different
redesigns for one bottleneck, the entry records both.

## PERF-003 - The 64-unit settlement interval and the two-counter meter

Raised by both cost-machinery hunters; the literal, strings and closure
hunters each asked the meter for the same thing.

**Bottleneck:** cost lives in two counters, the dispatch loop's
invocation-local `pending` batch (an escaped stack slot threaded as
`local_cost: &mut u64` through every region and helper) and `CostState`'s
`used`/limit/`flush_at`. `flush_threshold` is `min(COST_CHECK_INTERVAL = 64,
room)`, so dispatch settles through the full `charge_cost` chain every 64
units even with no budget. Every Rust call, leaf, metamethod, iterator and
table-helper fallback flushes first, and a leaf then charges its own event in
a second meter round trip. A charged opcode costs a weight load, a zero test,
a load and store of `pending` and a `flush_at` compare.

The interval also decides which executor runs. `run_passes` takes its fast
pass only while `weight < flush_at - local_cost`, so a body of pass weight W
drops to the per-operation path about once every 64/W passes and a body of 64
or more never runs fast. `run_control_region`'s segment bound and the method
leaf bound share the cap, and the inline numeric leaf declines outright when
`body.weight >= flush_at - local_cost`, even count-only. Model 9 raised pass
weights (every `for` step is an `Add`), so more regions hit the cap: the Opus
hunter names this a plausible direct cause of the matched regressions.

**Redesigns (two accounts, compatible):**

- Opus, staged. First, set the threshold to the room for a finite budget and
  a huge sentinel otherwise: every reader already flushes and a finite
  threshold is already at most the room, so the interval protects nothing.
  Then replace `pending` with one live fuel counter in `State` (`used` derived
  from a base): a charge is `if fuel > w { fuel -= w } else { cold(w) }`, the
  zero-weight branch disappears, off and count-only share the path, and
  `flush_local_cost`, `settle_cost`, `accrue` and the `local_cost` parameter
  go. Leaf charges become the same inline test.
- Codex. Execute weighted spans against the real budget: build metering into
  the executable plan at `BytecodeRuntime` construction (span totals,
  cumulative costs at exits, weighted blocks for branching regions), run as
  many passes as the budget proves admissible and settle from the count
  executed, drop the branching leaf's path bitmap and rescan, and enter
  precise execution only near refusal. Give dispatch and native code one
  live balance with separate off, count-only and finite kernels selected at
  entry and after a callback that can reset the budget.

**Admission rule both rely on:** an ordered sequence of positive charges is
fully admissible when the cost before its last positive event is strictly
below the room; the last may cross. `admits_charges` today requires the whole
total below the room, and the hot paths also require it below the interval.

**Payoff:** region-heavy and short-call workloads keep their fast paths;
every boundary loses a meter round trip; each charge loses a load and a
branch. Model 9 multiplied charged events, so the per-event constant is now
what matters.

**Risks:** the fuel lives in `State` memory, not a register; a recorded
experiment moving `pending` into a register displaced other dispatch state
and grew native frames, so judge by generated code and
`native_bytes_per_level` (measure `closed_mode`, `method`,
`static_records`). Crossing completes and the next positive event refuses;
keep the slow path the only writer of overshoot; saturation at `u64::MAX`
through host `consume_cost`. The `cost-check-interval` differential loses its
meaning; both hunters propose replacing it with a budget sweep against a
unit-at-a-time reference meter. Exact exit accounting at the `FOR_LOOP`
terminal step, the `ipairs` tail and a declined record store.

**Classification:** rewrite, high conviction (both).

## PERF-004 - Native kernels charge through the shared meter per event

Raised by the strings and cost-machinery hunters (both models).

**Bottleneck:** `CostMeter` is an enum rebuilt per operation; each matcher
step (`MatchState::charge` -> `consume_units(1)`), scan comparison, join and
inline rendering is a separate read-modify-write of `used` through the enum,
serialised through store forwarding because `match_at` and the search entry
points are out of line. On a finite budget `consume_units` divides
(`room.div_ceil(unit)`) on every call, `n == 1` included, and every admitted
event recomputes and stores `flush_at`; `admissible_units` divides again at
each kernel entry. One meter carries a `unit` for one charge kind and other
kinds are admitted "raw" beside it (`admit_raw`, `GsubWeights`).
Model 9 added two to five such events per `gsub` match.

**Redesigns:**

- Opus (strings) and Opus (cost): a lease. `CostState::lease` hands a kernel
  its room (or the count of admissible units); events are a compare and add
  on locals; settle once on exit and before any re-entry, which a borrow of
  `CostState` enforces. Weight is per event, read once per scan; the
  `unit`/raw split and the per-event enum match go. Kernels can scan first
  and admit after, computing the exact prefix only when the batch fails.
  `find_subslice_matches_the_naive_scan_at_every_budget` and the
  unit-at-a-time test become the oracle.
- Codex (cost and strings): a local cost cursor with weights resolved once,
  a direct single-event operation for scalar steps, `(n - 1) * weight < room`
  before any quotient, and mixed events debited in order on one balance
  across a callback-free scan; publish the prefix at errors and before user
  callbacks, and update the flush threshold only at publication.

**Payoff:** removes the serial memory chain from every string event and, on
a finite budget, a divide and a store per event. The Opus hunter expects most
of the `gsub_replace` and `patterns` loss back and the budgeted path to end
faster than before model 9.

**Risks:** exactness at the edge (the crossing unit is admitted, the next
refused; rounding each homogeneous run independently can lose the exact
balance when a different weight intervenes); settling before every
`call_unguarded`; a kernel scanning past the budget does up to one extra
subject pass on the failing call.

**Classification:** rewrite, high conviction.

## PERF-005 - Literal arithmetic re-evaluated every pass in typed regions

Raised by both literal hunters.

**Bottleneck:** `constants.lua`'s loop is a typed region, so the hot path is
`run_passes`' fast branch, not canonical dispatch. With folding gone its body
is 16 `LoopOp`s per pass instead of 5 (`LOAD_NUM` plus an `RK` op for each
literal pair, `LOAD_NUM` plus `UNM` for `-5`), and ten of them recompute the
same values every iteration. The recognizer translates canonical
instructions one to one and never rewrites the body; the fast path is tied
to the exact path's granularity although it charges only `body.weight` once
per pass.

**Redesigns (two accounts):**

- Opus: after `Layout::finish`, an optimization pass produces `fast_ops`, a
  static write mask and entry seeds, leaving `ops` and `charges` untouched
  for the exact path. It evaluates constant-operand ops with the runtime's
  own functions (bit-identical, NaN and -0 included), drops writes a later
  write in the same segment overwrites, and seeds loop-invariant constant
  registers once. `constants.lua` becomes five accumulator updates.
  `NumericLeaf::eval` can use the same pass. Afterwards: `MOVE` propagation,
  CSE without reassociation, superinstructions.
- Codex: two linked products from admitted bytecode, a value program
  (reaching numeric definitions, literal chains evaluated once, constants
  lowered before mirror slots are assigned so they stop consuming the
  32-slot limit) and a charge schedule keeping every original event in order
  with its cursor. Hand the one pass that can contain a refusal to canonical
  execution with exactly the preceding passes charged. Keep accumulator
  updates separate (merging them changes rounding and the refused states). A
  higher-ceiling follow-up: compile profitable regions to straight-line
  machine code with a real back edge, after benchmarking the first rewrite.

**Payoff:** removes 11 of 16 evaluated ops per pass here; generalizes to
literal chains (powers, modulo) in any region body.

**Risks:** mirror slot pressure (skip a fold when full); segment boundaries
at branch targets; the `written` mask in control regions; guarded registers
must not be seeded; state reconstruction at handoffs (register reuse, joins,
captures, clearing stale heap roots at the first taken back edge); the
literal interner shares a key for both zeros, so synthesized results need
their own; signed zero and canonical NaN.

**Classification:** rewrite, high conviction (both).

## PERF-006 - Literal chains cost extra dispatches in canonical execution

Raised by the Opus literal hunter (rewrite) and the codex literal hunter
(local).

**Bottleneck:** outside typed regions (while loops, ordinary bodies, bodies
with non-leaf calls, constructors) `60 * 1000` is `LOAD_NUM` plus `MUL_RK`,
`-5` is `LOAD_NUM` plus `UNM`, and `2 * 3 * 7` is three instructions, each a
full dispatch plus a fixed-cost accrue. Removing the value fold also removed
the dispatch saving because charges were derived from opcodes.

**Redesigns:**

- Opus: `LOAD_FOLDED a k bundle`. The compiler evaluates the literal subtree
  with the runtime's functions; the instruction carries the subtree's charges
  in source order (about four inline in the spare bits, a per-chunk table for
  longer chains); dispatch accrues each in order and writes the register.
  Split bundles at line changes so a refusal reports the same line. Needs an
  `OpcodeCharge::Bundle` for `analyze_cost`, a verifier change and a
  `FORMAT_VERSION` bump; a sibling `RK` form covers `sum + -5`.
- Codex: constant-constant arithmetic forms and a constant-source negate,
  as derived execution forms rather than persisted opcodes, removing the
  `LOAD_NUM` copies but not the per-pass computation.

**Risks:** exact refusal inside a bundle; the `cost-check-interval` trace
records charges per ip and would need a bundle-aware mapping; number-pool
overflow falls back to unfolded emission; the `FOR_PREP` pinned-write peek in
`template_init_run` matches `OP_LOAD_NUM` and must accept the new form.

**Classification:** Opus rewrite, high conviction; codex local.

## PERF-007 - The pattern matcher's per-search setup and scalar stepping

Raised by both strings hunters.

**Bottleneck:** every search builds a fresh `MatchState`: 32 capture slots of
24 bytes (768 bytes written), although the `MatchState::captures` invariant
proves no slot needs initialising; success publishes the captures by copy
into `LuaPattern` or a `Vec<LuaCapture>`; capture reads assert. A
string-replacement `gsub` searches once per match (about 128 searches per call
on the probe line), and `find`/`match` per call also clone the `Arc` of the
compiled pattern and initialise a second slot array. Short matches alternate
scalar item dispatch and tiny kernels: `Repeat::One` enters `one_run` for a
lone atom after the item step was already charged. The empty-match
`lastmatch` rule is written three times.

**Redesigns (two accounts):**

- Opus: one `Scanner` per scan in `luapat` (subject, program, lease,
  interrupt, captures never reset, position, `lastmatch`), with `next()` and
  in-place capture reads; shrink `Capture` to two `u32`s with sentinel
  lengths; lend the cached program by reference inside the existing split
  borrow so `find`/`match` take no `Arc` and build no `LuaPattern`.
- Codex: compile the pattern into an execution plan whose blocks carry both
  the transition and the step count of each outcome (a top-level `%d+` run of
  length L costs L + 3 today; a fixed-width chain bills from its first
  failing lane), fuse straight-line capture and atom operations, and use
  compact continuations only at real backtracking choices. An explicit stack
  running the same item loop would leave the hot work in place.

**Payoff:** removes a fixed per-match cost that dominates many-short-match
workloads, independent of the cost rework.

**Risks:** native stack: callback `gsub` keeps matcher state off its frame
across the replacement call (`search_captures` is `inline(never)`, measured by
`native_bytes_per_level`), so a scanner live there needs shrunk slots or a
State-owned scratch slot taken around the call. Preserve the order of depth
failure, deferred malformed items and interrupt polls relative to refusal;
bounded polling in scan and retry loops. Extend
`kernels_keep_the_scalar_steps_at_every_budget` to multi-match scans.

**Classification:** rewrite, high conviction (both).

## PERF-008 - `gsub` re-parses its string replacement per match

Raised by both strings hunters.

**Bottleneck:** `apply_string_replacement` re-parses the template on every
application (a branch per byte on `%`, `append_literal_run` measuring then
copying each literal run), counts pieces as it goes and admits the joins one
at a time. The plain path re-seeks per match, even for a one-byte separator.
The caller re-queries range and captures after the search published them.

**Redesigns:**

- Codex (rewrite): a streaming substitution executor owning the search
  cursor, capture workspace, output cursor and local meter through the final
  tail; the replacement compiled to literal runs, capture references and
  deferred errors, executed against the live match slots; a single-byte
  separator streamed from a bounded window.
- Opus (local): compile the template once per call at the first match into a
  plan with a `Fail` op where the error would be detected, and precompute one
  application's events so a match is admitted in one lease compare, falling
  back to per-event admission only at the budget edge.

**Risks:** keep each substitution's order: preceding run size-checked and
joined, position renderings charged after their append, template joins after
the completed template, the outer join before the next search; an empty
replacement still counts as a piece; a malformed replacement fails only when
a match uses it; rejected empty matches still pay steps and a size check;
result publication and interning order.

**Classification:** codex rewrite; Opus local, after PERF-004.

## PERF-009 - Closures created and called once per iteration

Raised by both closure hunters.

**Bottleneck:** each iteration of `closure.lua` resolves the child runtime
through a hash lookup and clones its `Arc`, opens a capture (binary search of
the open list, pool slot, vector insert), allocates the closure, runs a full
Lua call (three reads of the same closure, two records in two vectors,
atomic refcounts), returns through the caller's `OP_CALL` decode and a value
slide, then `CLOSE` copies `x` into the cell, and GC later sweeps both. The
work surrounds one upvalue read and one add. `x` is never written after its
declaration.

**Redesigns (several, compatible):**

- Codex (rewrite): lower closure creation and its direct calls into the loop
  as one derived plan: prove where the closure identity can be observed and
  which binding each capture refers to, pass `x` as an operand and evaluate
  the callee's add in the caller, removing both heap records, the
  open/close cycle and the activation. Extend the executable representation
  so a capture can be an operand and a locally created callee a known
  prototype; a generic `CLOSURE` arm that still builds the object misses the
  point.
- Opus (rewrite): capture immutable locals by value. The parser marks locals
  never assigned after declaration (nested writes included); their captures
  become `UpvalueDesc::Value`, copied at `CLOSURE`, read by their own opcode
  with no open/closed branch, and no `CLOSE` is emitted for a block whose
  captures are all values. Needs a `FORMAT_VERSION` bump. A speculative
  follow-up lowers never-escaping local closures to direct prototype calls.
- Both (local): admit numeric upvalue reads in numeric leaves (today a leaf's
  `GET_UPVAL` may only define a table receiver), so this callee and small
  accessor closures run as leaves.
- Codex (local): defer capture cells until sharing or escape needs one.

**Risks:** the never-assigned analysis must see every assignment form (a
miss is a silent semantic bug; the verifier should reject writes to value
captures); escaping, identity-observed and shared mutable captures keep their
semantics; snapshots record which nested runtimes were instantiated even when
the closure died, so eliminating the object cannot drop the child runtime's
first-use effects; allocation pressure moves collection points.

**Classification:** rewrite, high conviction (both, different shapes).

## PERF-010 - What made `closure` 10% slower

The two closure hunters disagree on attribution; neither measured.

- Codex: the only new charge on the path is `FOR_LOOP`'s `Add` (25.5 million
  more meter operations and about 400,000 more settlements per wall run), a
  credible contributor; the code cannot say how much of the delta it is.
- Opus: the extra charge is a few loads and a store against an iteration
  that allocates and calls, low single digits at most; no mechanism found
  explains 10%. It bets on code layout: model 9 changed three arms of the
  giant `Frame::run_frame` (`FOR_LOOP`, `CONCAT`, `TFOR_CALL`). Proposed
  settlement: a local commit with only `FOR_LOOP` free against HEAD, then a
  `layout --layout all` sweep on that pair, after a same-binary control.

## PERF-011 - Block-level charge batching in canonical dispatch

Raised by the Opus closure hunter.

**Bottleneck:** model 9 put several fixed charges in one straight-line block
(`ADD; CLOSE; FOR_LOOP`), each accrued separately.

**Redesign:** precompute each basic block's summed fixed weight at runtime
resolve (runtimes already take the cost model for `NumericLoops::new`); the
block leader charges once when it fits, falling back to per-op charges
otherwise, the rule the typed regions use. The `accrue` doc records this was
weighed for `fib` and found nothing to batch; model 9 changed that calculus
for loop bodies.

**Classification:** local, small gain here; worth it as part of a general
pass.

## PERF-012 - Benchmarks measure only the count-only meter

Raised by the strings hunters and the codex cost hunter.

`dellingr-bench` runs scripts with `State::new()` and no budget, so every
registered workload measures `CountOnly`. The game runs with a finite budget,
where each matcher step also pays a divide and a `flush_at` store and
admission paths run. The benches under-report both model 9's cost and the
payoff of PERF-003 and PERF-004 on the production path. Proposed: a budgeted
variant of `gsub_replace` and `patterns` (a large finite budget never hit),
or a harness option to run under a budget.

## PERF-013 - Local changes raised by this hunt

Medium or small, each the hunter's own:

- Region fast path: OR a precomputed write mask once per straight-line pass
  instead of `written |= 1 << op.a` per op (both literal hunters); split
  `Copy` and `Unm` into their own `eval` arms so they skip a wasted operand
  load (Opus literal).
- `CONCAT`: fuse `charge_concat`'s number count into `concat_values`' capacity
  pass, admitting before any type or size error (codex cost).
- Joins: debit contiguous template joins as one repeated-unit charge; let
  `insert`, `remove` and `pack` leaves decide from their ordered charges
  whether they can finish, keeping `pack`'s final atomic array-element
  charge (codex cost).
- Leaves: `Leaf::ToNumber` parses and several math leaves compute before
  `enter_leaf` polls and charges; move the work after admission (codex
  cost).
- Calls: read the closure once in `call_from_lua` and pass it through
  `begin_call` and admission (Opus closure); check the newest open upvalue
  before the binary search in `find_or_create_upvalue`; skip
  `close_upvalues` on return for frames that captured nothing (Opus
  closure).
- `NumericLeaf::eval` rebuilds the constant part of its mirror from
  `body.constants` on every call; copy a prebuilt template (Opus literal).
- Strings: `gmatch` builds an owning `LuaPattern` and stages slots per step;
  borrow the held program and return a minimal result (codex strings).
  `StringArg::Rendered` and the numeric format template copy `NumberText`
  through `.to_vec()`; keep it inline (codex strings). Case conversion can
  copy from the first changed byte and `reverse` write in final order (codex
  strings). Empty-pattern `gsub` appends one byte at a time with a growth
  check and reserve each and polls twice per position (Opus strings).
  `map_ascii_case` reads its argument twice on the unchanged path; `format`
  re-fetches its template per `%` (Opus strings).
- `string.format` templates could be compiled for reuse if formatting
  throughput warrants it, keeping deferred faults, `%s`'s `__tostring`, `%p`
  identity and end-of-build joins in order (codex strings).
- Plain substring search recomputes overlapping prefixes and computes a
  candidate's full prefix before admitting it; an extended Z scan could keep
  the comparison bill in candidate order with linear host work (both codex
  hunters; the code comment already names it).
- The compiled-pattern cache sizes entries by source bytes, while compiled
  programs hold item and class arrays and live iterators can retain evicted
  ones; track decoded size before adding execution plans (codex strings).
- `SharedPattern` clones are atomic; `Rc` would do if nothing needs `Send`
  (Opus strings, unchecked).

## PERF-014 - Lateral findings of this hunt

- `leaf.rs` module docs say folding a library charge into the batched opcode
  cost "would move a budget failure"; the Opus cost hunter says that holds
  only at the budget edge (the `charge_concat` rule folds exactly when
  `pending + c < flush_at`), so folded leaf charges were rejected on a false
  premise.
- `CostMeter::consume` and `consume_units_admitted` recompute `flush_at` on
  every finite charge, including native-kernel charges dispatch never sees
  before returning (Opus cost).
- `Frame::run`'s exit settle asserts `admitted` only under `debug_assert`
  (Opus cost).
- `ParserFault::FoldedLiteralOutOfRange` in `Generator::arith` is named for
  folding, which no longer exists; that arm is a "rhs was not a register"
  invariant (Opus literal).
- `examples/numerics/constants.lua` calls itself a probe of "dispatch of
  literal operand loads and arithmetic", but its whole loop is a typed region,
  so it measures the region's inner `eval` loop; a `while` twin would measure
  what the header says (Opus literal).
- The seconds-scale `constants` wrapper calls `kernel()` per outer
  iteration, and numeric leaf recognition declines bodies containing a
  numeric `for`, so each call takes a full activation before the typed inner
  loop; a whole-function numeric plan could remove that handoff (codex
  literal).
- Callback-path joins charge through `State::charge_units` and
  string-path joins through `admit_raw`: two spellings of one event (Opus
  strings).
- Long `gsub`/`format` results are adopted as string storage, so the next
  `take_result_buffer` is empty and long subjects reallocate every call
  (Opus strings).
- Plain search computes a candidate's full prefix before learning how much
  the budget admits (codex cost and strings).

## Accounts added to existing entries

This hunt's account of these mechanisms went into the entry already filed for
them:

- `optimizations.md` "Register access bounds checks": dispatch hunter's
  verified register window with explicit slow exits.
- `optimizations.md` "Cost accounting on every arithmetic op": cost-charging
  hunter's region accounting.
- `optimizations.md` "Call path after the frame-stack flattening": calls
  hunter's single activation record and VM-owned continuations, with the heap,
  host and codegen hunters' overlapping points.
- The heap hunter's compact value and typed arenas both landed; the table
  hunter's `TableStorage` footprint point was measured and declined (the
  inline pairs cost the slot one word; reasoning at `TableStorage`), its
  residue is `optimizations.md` "The table slot's array window is always
  resident", and
  `optimizations.md` "Per-kind arenas keep their high-water storage" is
  the arenas' follow-up.
- `optimizations.md` "Field-site position hints: residue": the lookup
  hunter's shared layouts (landed as GET_FIELD's key-checked position hint;
  the shape-id IC refused); the table hunter's shared layouts sit under
  "Shared record layouts: the storage side".
- `optimizations.md` "Shared record layouts: the storage side": codegen
  hunter's constructor plans (the leading static run landed as an
  execution-side fusion; the storage-side layouts remain).
- `optimizations.md` "`string.format` cached plan": strings hunter's
  cached format plan, deferred after the scan and capacity changes and
  refused again once the output buffer became reusable.
- `todo.md` "Sparse storage for the array part's stragglers": table hunter's
  numeric storage separated from the logical array boundary.
- `optimizations.md` "Call path after the frame-stack flattening": the
  2026-11-30 closure hunters' single activation record, State-owned runtime
  ids and one closure read per call.
- `optimizations.md` "Rust-to-Lua call forms": host hunter's note that the
  harness warm path exercises no Rust-to-Lua argument or result traffic; the
  `invoke_typed` and `invoke_stack` scenarios now carry it.
