# Performance hunt: charging inside string and pattern work

Scope: `src/lua_std/string.rs`, `src/lua_std/string_format.rs`, `src/patterns/`,
and how they reach the meter (`src/cost_meter.rs`, `src/vm/string_arg.rs`).
Workloads: `examples/strings/gsub_replace.lua` (about 15% slower after the
cost model 9 rework), `examples/strings/patterns.lua` (about 8% slower).
I read only the code, as the brief asked.

## Summary verdict

The regression is not about how much work the matcher does. It comes from how
each charge reaches the counter. Every event (matcher step, piece join, inline
position rendering, scan comparison) is a separate read-modify-write of the
same `u64`. The write goes through `&mut CostMeter` to an enum, then to
`&mut u64`, and recomputes `flush_at` on a finite budget. The rework added
about 2 to 5 such events per match on top of the matcher's own. With
count-only metering they form a serial store-to-load chain through one memory
word. On a finite budget, the real game configuration, they also cost an
integer division and a `flush_threshold` store each.

The right move is a **big rewrite**: string kernels should charge against a
register-resident, exact "lease" on the budget instead of the shared meter. It
should be paired with a **persistent per-scan matcher**, so one search state
serves every match of a `gsub`/`gmatch`/`find` and is not rebuilt (768 bytes of
capture slots initialised, then copied out) for every match. Both keep every
unit and every refusal point identical. Neither depends on a feature flag.

Ranked:

1. High conviction, cross-scope rewrite: exact budget lease (meter change, sibling scope) plus lease-based kernels (this scope).
2. High conviction, architectural rewrite in `patterns/`: one `Scanner` per scan, captures read in place, no per-search init or publish copy.
3. Medium, local: compile a `gsub` string replacement once per call into a plan with precomputed per-application events, admitted in one comparison.
4. Medium, local: `find`/`match` per-call setup (Arc clone and drop, two 768-byte slot arrays, a publish copy).
5. Local, in the meter, production only: `consume_units` divides on every call on a finite budget, and the bench never measures that path.

---

## 1. Exact budget lease for native kernels (high conviction; unlocks everything else)

### Bottleneck

Every charge inside a scan is a call like `meter.consume(weight)` or
`meter.consume_units(n)` on a `&mut CostMeter<'_>`:

- `CostMeter` is an enum (`Off` / `CountOnly { used: &mut u64, unit }` /
  `FiniteBudget { limit, used: &mut u64, flush_at: &mut u64, unit }`). Each
  charge dereferences the meter reference, branches on the tag, dereferences
  `used`, loads it, saturating-adds, and stores it back. All of these are
  RMWs of the same word. The matcher's `match_at` is recursive and out of
  line, and `matches_bytes_from` / `search_captures` are separate calls, so
  the compiler cannot keep `used` in a register across them. The chain is
  serialised through store forwarding, about 4 to 5 cycles per event at best.
- On `FiniteBudget`, `consume_units` computes `room.div_ceil(*unit)` on
  **every** call, including the `n == 1` per-step call from
  `MatchState::charge` and `empty_match_step`. It also recomputes
  `flush_threshold` and stores `flush_at`. `admissible_units` divides again at
  each kernel entry (`one_run`, `max_expand`, `match_balance`, the backref
  kernel, `skip_starts`). `consume` recomputes and stores `flush_at` per event.
- `gsub` string-replacement scans charge their events in a loop of individual
  `admit_raw(meter, weights.join)` calls (`for _ in 1..pieces`), plus one per
  preceding run and one per replacement through `GsubPieces`. Callback paths
  and `finish_gsub` charge joins through `State::charge_units`, which goes
  `check_usable`, builds a `charge_meter`, then runs `consume_units` with its
  division on a finite budget.

For `gsub(line, "(%w+)=(%w+)", "%2:%1")`, each match pays its matcher's
charges plus 4 more meter events: the run before it, the replacement piece,
and 2 template joins. For `gsub(line, "%d+", "#")` the extra is 2 per match.
That fits a regression of about 15% on a probe whose per-match work is small
by design.

There is also a structural smell. One meter holds a `unit` for one charge
kind (`MatchStep` or `ScanCompare`), and kernels admit other kinds on it "raw"
(`admit_raw`, `GsubWeights`) so they compete in order. Weight is a property
of the event, not of the meter.

### Why this is legal

The contract on refusal is simple and local. `consume(cost)` refuses exactly
when `cost > 0` and `used >= limit` before the charge. Over a sequence of
events starting from `used0`, event *k* is admitted iff
`spent_before_k < room0`, where `room0 = limit - used0` (clamped), or it
weighs 0. That is exact. It needs no replay and no reading of `used` mid-scan.
Nothing observes `used` during a native scan: `budget_exceeded_error` reads it
only after the scan has returned, and dispatch reads `flush_at` only when it
resumes. So the counter can live in a local and be written back once.

### What I want from the meter (sibling scope, the unlocking change)

A lease type, created from `CostState`, with settle-on-drop:

```rust
struct Lease<'a> { room: u64, spent: u64, cost: &'a mut CostState }
// room = limit - used clamped (u64::MAX when count-only); Off is the
// zero model, so every weight is 0 and nothing is ever refused.
#[inline(always)] fn admit(&mut self, w: u64) -> bool {
    if w != 0 && self.spent >= self.room { return false; }
    self.spent = self.spent.saturating_add(w); true
}
// n units of weight w: all admitted iff spent + (n-1)*w < room,
// a multiply and a compare; divide only on the crossing batch.
fn admit_units(&mut self, n: u64, w: u64) -> u64
fn admissible(&self, w: u64) -> u64    // for kernels that need the cap
impl Drop: used = used.saturating_add(spent); flush_at recomputed once.
```

Weights are explicit per call, read once per scan from `CostModel` the way
`GsubWeights` already does. `CostMeter`'s `unit` field and the raw/unit split
go away. Count-only and off become the same code path with `room == u64::MAX`,
so the enum match per event disappears. The existing
`consume_units_matches_the_unit_at_a_time_loop_exactly` test and the
`find_subslice_matches_the_naive_scan_at_every_budget` test become the
equivalence oracle for the lease.

### Redesign in this scope

- `MatchState` holds `room` and `spent` inline instead of `&mut CostMeter`.
  The lease is copied in when the search starts and written back when it ends
  (or once per scan, see section 2). `charge()` becomes a poll, a compare and
  an add on `self`. One indirection and the tag branch are gone, and the
  division leaves the per-step path.
- Kernels switch to **scan first, admit after**. Every kernel is a pure scan
  over the subject, so it can run to its natural end (`class_run`, the balance
  scan, the backref compare, the start skip), add `run + 1` steps against the
  lease in one comparison, and compute the exact admitted prefix only when that
  comparison fails. The exact prefix then sets the position and the refusal
  where the scalar steps would. Bytes examined beyond the admitted prefix
  are unobservable: the scan is pure, and interrupt granularity is not part of
  the contract. This removes `admissible()` (a division on a finite budget)
  from every kernel entry. Risk: a kernel that runs past the budget scans up
  to one extra subject pass of host time. That is bounded by the subject
  length, and only on the call that is about to fail anyway.
- `scan_subslice`, `gsub_*_with_string`, `empty_match_step` and `gmatch_step`
  take the lease. A string-replacement `gsub` takes one lease for the whole
  call, because no Lua runs inside it, and `finish_gsub`'s tail join is
  admitted on the same lease instead of through `State::charge_units`.
- Callback paths (`gsub_lua_pattern`, `gsub_plain_pattern`,
  `gsub_empty_pattern`, `format` around `%s`) take a lease per segment between
  re-entries. The lease must be dropped (settled) before `call_unguarded`,
  because the nested dispatch reads `used`/`flush_at`. The borrow checker
  enforces this for free, since the lease borrows `CostState` mutably.

### Payoff

This removes the serial memory chain from every event. On a finite budget it
also removes a division and a `flush_at` store per event, and those per-event
costs are the ones the rework multiplied. I expect most of the 15% and 8% to
come back. The production (budgeted) configuration should end up faster than
before the rework, because the matcher's per-step `consume_units(1)` division
is pre-existing.

### Risks

- Exactness at the edge: units admitted one at a time, with the crossing unit
  admitted. The lease formula above matches it, and the existing per-budget
  sweep tests check it directly. `saturating_add` on `spent`, then
  `used.saturating_add(spent)` at settle, equals per-event saturation because
  every addend is nonnegative.
- Forgetting to settle before re-entry. Making `Lease` borrow `CostState`
  turns that into a compile error.
- `analyze_cost` is unaffected (native calls are opaque to it).

---

## 2. One scanner per scan (high conviction rewrite of the `patterns` driver)

### Bottleneck

Every search builds a fresh `MatchState` in `str_match`:

- `captures: CaptureSlots::new().0` initialises `LUA_MAXCAPTURES` (32)
  `Capture`s of 24 bytes each (`usize` plus a `CapLen` enum carrying a
  `usize`). That is **768 bytes written per search**. The comment on
  `MatchState::captures` already proves that no slot needs initialising: every
  slot a path reads, that path wrote first.
- On success, `publish` copies the program's captures out, into `LuaPattern`
  (`CaptureSlots::publish`) or into a `Vec<LuaCapture>` (`search_captures`,
  converting each with `to_lua`).
- `LuaPattern::capture` asserts `i < n_match` on every capture read, and
  `range()` asserts too. A string replacement reads captures this way per
  `%N` per match.
- `gsub_lua_with_string` calls `matches_bytes_from` once per match, so
  `gsub(line, "%d+", "#")` over the probe's line runs about 128 searches per
  call: about 100 KB of memset per call to initialise slots nobody reads,
  plus 128 publish copies.
- The empty-match `lastmatch` rule is written three times:
  `gsub_lua_with_string`, `gsub_lua_pattern` and `gmatch_step`.

### Redesign

Move the global-scan loop into `luapat`, so the matcher owns its loop:

```rust
pub(super) struct Scanner<'s> {
    subject: &'s [u8], program: &'s CompiledPattern,
    lease (room, spent), interrupt: &'s AtomicBool,
    captures: [Capture; LUA_MAXCAPTURES],   // written by paths, never reset
    pos: usize, lastmatch: Option<usize>,
}
impl Scanner<'_> {
    fn next(&mut self) -> MatchResult<Option<Range<usize>>>; // lastmatch rule inside
    fn capture(&self, i: usize) -> LuaCapture;               // read in place
}
```

- The slots are initialised once per scan, not once per search. Better, they
  are not initialised at all: shrink `Capture` to two `u32`s (offsets fit
  under the string size cap, if that cap is below 4 GiB; check
  `limits::MAX_STRING_SIZE`) with sentinel lengths for `Unfinished` and
  `Position`. Then a full init is 256 bytes, once per call.
- The string-replacement `gsub` drives `scanner.next()` and reads captures
  straight from the scanner, with no publish copy and no asserts. `find`,
  `match` and `gmatch_step` use the same scanner for one or two searches and
  copy out only the program's `captures` count.
- `str_match` keeps its start-skip loop. The scanner also carries the skip,
  which today is re-derived from `pattern.start_skip` per search (cheap, but
  it goes for free).

### Native stack constraint (the main risk)

`gsub_lua_pattern` (function or table replacement) deliberately keeps matcher
state out of its frame across the replacement call (`search_captures` is
`#[inline(never)]`, and `native_bytes_per_level` is measured). A scanner with
768 or even 256 bytes of slots live across `call_unguarded` grows every native
level. So:

- String replacement, `find`, `match`, `gmatch`: the scanner lives on the
  stack. No re-entry, no constraint.
- Callback `gsub`: keep a scanner per search, but with the shrunk `Capture`
  and no full-array init. Or put the scanner in a State-owned scratch slot
  that is taken and returned around the call, the way `take_result_buffer`
  works, so the frame holds one pointer. Check `native_bytes_per_level` in
  dev and release either way.

### Payoff

This removes a fixed cost per match (a 768-byte memset, a publish copy, an
out-of-line call, the asserts) that dominates many-short-matches workloads,
which is exactly what both probes are. It is independent of the cost rework,
so it is pure win on top of section 1. The lease fields living inside the
scanner for the whole scan is where section 1 pays off most.

### Risks

The `MatchState::captures` invariant has to hold across searches as well as
across start positions. It does, by the same argument: a new search retains
no prefix. The kernel-equivalence fingerprint test
(`kernels_keep_the_scalar_steps_at_every_budget`) covers steps, captures and
budgets. Extend it to drive multi-match scans through the scanner.

---

## 3. Compile the string replacement once per call (medium, local)

### Bottleneck

`apply_string_replacement` re-parses the template on every application. It
branches per byte on `%`, and `append_literal_run` makes two passes per
literal run (a measuring pass, then a copy with `memchr`). It counts `pieces`
as it goes and then admits `pieces - 1` joins one at a time. Yet the template
and the pattern are both fixed for the call, so the event sequence of one
application is a constant:

- which `%N` refer to `Position` captures (fixed by the program; a capture is
  a position capture or not statically), so the render count is fixed;
- the template join count is `pieces - 1`, fixed.

The only things that vary per match are the capture bytes, whether the run
before the match is empty (one join or none), and an `Unfinished` capture.

### Redesign

At the first match, compile the template into a small plan:
`[Literal(range in an unescaped copy) | Capture(idx) | Position(idx) | Fail(InvalidEscape | InvalidCapture(n))]`,
plus the precomputed weights of one application:
`app_cost = renders * w_render + (pieces - 1) * w_join + w_join` (the
replacement-piece join), and the prefix `app_cost - last_weight`. Per match:

- copy the literals and captures (no escape parsing);
- admit the whole application in **one** lease compare
  (`spent + app_cost - w_last < room`); only at the budget edge fall back to
  per-event admission in the exact order: renders as their digits are written,
  then the template joins, then the piece join;
- a `Fail` op keeps today's order: the output and charges before it happen,
  then the error. Output is discarded on error, so only the charge prefix
  matters, and the plan reproduces it.

The plan is still built lazily, at the first match, so a call with no match
never looks at the replacement (the existing contract in the doc comment). A
`Fail` op sits where the reference would detect the error, the same trick
`Item::Fail` uses in the pattern compiler.

### Payoff and risk

This is moderate: per-match template work for `%2:%1` is small, but on
template-heavy replacements, and with section 1 in place, it turns 3 to 5
admissions per match into one compare. The risk is low, because the
per-budget sweep catches any ordering mistake. Do it after section 1.

---

## 4. `find`/`match`/`gmatch` per-call setup (medium, local)

Per call, `cached_pattern_matcher` clones the `Arc<CompiledPattern>` (an
atomic increment, and an atomic decrement on drop) and builds a `LuaPattern`
whose `CaptureSlots::new()` initialises another 768 bytes. `str_match` then
initialises its own 768 and publishes into the first. `patterns.lua` makes
about ten pattern calls per iteration on short subjects, so this fixed setup
is a sizeable share of its time.

Redesign: lend the compiled program by reference from the pattern cache inside
the same split borrow `with_string_arg_slices` already performs (it destructures
`State { stack, heap, cost, .. }`; add `patterns`), and run a stack `Scanner`
(section 2) over it. Copy only the program's `captures` count out before
pushing results. No `Arc` traffic, no `LuaPattern`, and no second slot array.
The `Arc` remains only for owners that outlive the call (gmatch iterators,
callback `gsub`).

Lateral: if nothing needs `Send`/`Sync` for `SharedPattern`, `Rc` would make
the remaining clones non-atomic. I have not checked whether the `State` must
be `Send`.

---

## 5. Meter fast paths on a finite budget (local, sibling scope, production only)

Even without the lease, `CostMeter::consume_units` pays
`room.div_ceil(*unit)` for every call with `n >= 1` on a finite budget. The
matcher calls it with `n = 1` on every scalar step. A fast path
`if n == 1 { if room == 0 { return 0 } used += unit; ... }`, or more generally
"all `n` admitted iff `(n - 1) * unit < room`", avoids the division except on
the crossing batch. `flush_threshold` is also recomputed and stored on every
admitted event. It could be computed once when a native scan ends, which the
lease does.

**Measurement gap to flag:** `dellingr-bench` runs scripts without a budget,
so every registered workload measures the `CountOnly` meter. The game runs
with a budget (`FiniteBudget`), where each matcher step pays the division and
the `flush_at` store. The bench therefore under-reports both the regression
and the payoff of sections 1 and 5 on the production path. I would register a
budgeted variant of `gsub_replace`/`patterns` (a large finite budget that is
never hit), or have the harness run under a budget.

---

## Smaller observations and lateral findings

- `gsub_empty_with_string` and `gsub_empty_pattern` append one subject byte at
  a time (`append_bytes(&mut result, &subject[i..=i])`, which means a
  `checked_string_growth` and a `reserve` per byte), and poll the interrupt
  twice per position (the loop's own poll, then `empty_match_step`'s). With a
  lease and a template plan, this path can copy the subject in runs between
  replacement applications. The event order per position is fixed, so it can
  be admitted per position in one compare.
- `map_ascii_case` reads `state.to_bytes(1)` twice on the unchanged-string
  path. That is trivial, but it is two stack-and-heap lookups.
- `string.format` re-fetches the template through `state.to_bytes(1)` for
  every `%` (a stack read plus a heap dereference) and charges each directive
  through `State::charge` (`check_usable`, then the meter enum). This is low
  priority and not on either workload. A lease per segment between `%s`
  `__tostring` calls would fold these, and the final `Join` batch would join
  the same lease.
- `scan_subslice` charges once per candidate via `consume_units(units)`, with
  a division per candidate on a finite budget. Section 1 removes the division.
  The Z-function idea in its doc comment remains pure host work, as stated.
- Long `gsub`/`format` results are adopted as the string's storage
  (`push_owned_bytes_returning`), so the next producer's
  `take_result_buffer` returns an empty `Vec`, and `reserve(s_len)` allocates
  every call on long subjects. That is inherent to adopting the buffer.
  Interning then hashes the whole result. Neither is in this scope, but on
  `gsub_replace`'s ~900-byte line they are a fixed per-call cost next to the
  match work.
- Callback-path joins go through `State::charge_units(Charge::Join, 1)`, while
  string-path joins go through `admit_raw`. The two are equivalent today
  (inside a call the State is always usable), but they are two spellings of
  one event, and the lease would collapse them into one.
- No correctness bugs found in the charge ordering. The string-replacement and
  callback paths admit the same events in the same order (run join, then
  application events, then the replacement join, then the tail join after the
  tail append), including the `Unfinished`, invalid-capture and invalid-escape
  stops.
