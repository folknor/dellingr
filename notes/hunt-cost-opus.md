# Cost machinery: performance hunt (opus)

Scope: `src/cost_meter.rs`, `src/cost_model.rs`, the dispatch batch in `src/vm/frame.rs`, charge accounting in `src/vm/numeric_loop.rs` and `src/vm/leaf.rs`, plus the meter consumers they feed (`patterns/luapat.rs`, `lua_std/string.rs`, `vm/string_arg.rs`). Read from code only.

## Verdict

The meter is built around two counters that have to be reconciled: an invocation-local `pending` batch, and the State's `used`/`limit`/`flush_at`. On top of that sits a fixed `COST_CHECK_INTERVAL = 64` that settles the batch every 64 units even when no budget edge is near. Most of the overhead in scope comes from that split and from the interval, not from the arithmetic of any one charge. The interval protects nothing in the contract: every reader of the meter flushes first, and a finite threshold is already capped at the room left.

The right move is a rewrite, and I hold it with high conviction: **one live fuel counter in `State`, charged in place, with no batch and no interval**. Native kernels (matcher, scans, typed regions) then take a local **lease** of admissible units, so their per-event accounting is a register decrement. Everything below is either part of that rewrite or a local change that matters less.

## 1. (Rewrite, high conviction) Delete the interval; the threshold is the room

**The bottleneck.** `flush_threshold` is `min(64, room)` for a finite budget and plain `64` without one. So:

- Dispatch takes the cold `settle_cost` path once every 64 units of charge, even for a count-only State whose budget can never refuse. Each settle goes `charge_cost` -> `cost_meter()` (match on `Costing`, match on `limit`) -> `consume` -> `room` (`try_from` plus `saturating_sub`) -> `flush_threshold` recomputed (`room` again, plus `min`). That is a full outlined call chain every 64 opcodes.
- **The typed regions are throttled by it, and this is the big one.** `run_passes` picks its fast pass with `weight < flush_at - local_cost`. With `flush_at <= 64`:
  - A body whose pass weight (body plus called leaves) is 64 or more is never fast. Every pass then goes per operation through `charge_dispatch`/`accrue`, and settles repeatedly.
  - A body of weight W runs about `64/W` fast passes, then one slow per-op pass to settle, and so on. At W = 10, every sixth or seventh pass is a slow pass.
  - `run_control_region`'s segment bound (around line 3197) and the method-leaf bound (around line 3430) have the same cap.
  - The inline leaf region (around line 4282) *declines outright*, falling back to canonical dispatch, whenever `body.weight >= flush_at - local_cost`. A leaf of weight 20 declines about a third of the time, purely according to where the batch counter happens to sit.
  - The cost-model-9 rework moved more charge into loops (the `for` step is an Add, joins, matcher steps). That pushed pass weights up, so more regions now cross the 64 cliff. This is a plausible direct cause of the matched regressions.
- `admits_charges` and the leaf `enter_leaf_events` decline path are likewise reasoning about a threshold that is artificially small.

**Why it exists.** It looks like a remnant of an older design where pending cost had to be published periodically. Today:
- `Frame::run` settles on every exit.
- `flush_local_cost` runs before anything outside the loop can read the meter.
- A finite threshold is already `<= room`, so batching cannot hide exhaustion.

The only remaining consumer of the interval is the `cost-check-interval` test feature.

**Redesign.** Set the threshold to `room` for a finite budget, and to a huge sentinel (for example `1 << 62`) for count-only and off.
- Overflow cannot happen: pending stays below room, which is at most `i64::MAX`, and a weight is at most `u32::MAX`.
- `cost_used`, the refusal point and the error are unchanged by construction. This is the same argument `accrue`'s own comment makes for the interval not mattering.
- Regions then take the fast path on every pass except the very last ones before a real budget edge, and the leaf region stops declining spuriously.

On its own this is a small diff (`flush_threshold`, `batch_interval`, `tuning::COST_CHECK_INTERVAL`), with the largest payoff per line in this scope. It is also the first step of section 2.

**Payoff.** Region-heavy workloads (numeric loops, ipairs regions, inline leaf calls) and the closure/arithmetic loops get back their batched fast path. For unbudgeted runs the per-64 settle disappears entirely.

**Risk.** The `cost-check-interval` feature and its tests (`with_cost_check_interval`, the per-charge `record` prefix) lose their meaning. Replace them with the real contract test: for each corpus example, sweep the budget from 0 to cost and compare the refusal site and `cost_used` against the unit-at-a-time reference. Nothing observable changes.

## 2. (Rewrite, high conviction) One fuel counter in `State`; no batch, no flushes

**The bottleneck.** The invocation-local `pending: u64` (a stack slot whose address escapes into every outlined helper; the comment at `accrue` documents this) is a second copy of the meter, so:

- **Every boundary flushes.** `flush_local_cost` runs before:
  - every Rust callee and every leaf,
  - every metamethod, iterator and table-helper fallback (sites in `metamethod.rs`, `table_ops.rs`, `registers.rs`, `eval.rs`, `eval_control.rs`, `eval_store.rs`).

  Each flush is a full `charge_cost` meter round trip, recomputing `flush_threshold`.
- **Leaves pay the meter twice.** A leaf pays the flush, then its own `enter_leaf_cost` -> `charge_cost`, which is a second round trip. The module docs in `leaf.rs` say a library charge cannot join the batch "or it would move a budget failure". That is false whenever `pending + c < flush_at`, which is exactly the rule `charge_concat` already uses. It holds only because of the two-counter design.
- **The batch is threaded everywhere.** `local_cost: &mut u64` goes through every numeric-loop entry point (49 mentions) and every table and register helper. That is an argument register, plus an escaped slot that each charge loads and stores. The comment at `accrue` records that moving it into a register spilled other `State` addresses instead.
- **Each charge is long.** A dispatch charge today is: load weight, test for zero, load `pending` from the slot, add, load `flush_at` from `State`, compare, store `pending`.

**Redesign.** `CostState` keeps a single `fuel: u64`, equal to the room left (finite) or a huge value (count-only and off), plus a base from which `used` is derived (`used = base - fuel`, with overshoot and saturation handled on the slow path). A charge of weight `w` becomes:

```text
if fuel > w { fuel -= w } else { cold_slow(w) }  // slow: w==0 ok; fuel==0 refuse; else cross (fuel=0, record overshoot)
```

- It is one load, compare, subtract and store at a fixed offset from the `state` pointer that is already in a register.
- The zero-weight branch goes away: `fuel > 0` holds for any `w = 0` unless the budget is spent, and that case goes to the slow path, which admits it.
- Off and count-only share the same fast path: off has zero weights and fuel at max.

What this removes:
- `pending`, `Frame::run`'s exit settle, `flush_local_cost` and all its call sites, `settle_cost`, `accrue` as a separate rule, `admits_charges`' `pending` argument, and the `local_cost` parameter from every helper.
- The meter is always current, so callbacks, leaves, metamethods and hosts read it with no prior flush.
- Leaf charges become the same inline check (`enter_leaf_events` just tests `fuel > cost`).
- `charge_concat` becomes "if fuel > total, subtract, else charge unit by unit".
- Snapshot fields are still derivable (`remaining`, `limit`, `configured`, `used`).

**Payoff.**
- Each charge drops one load and one branch.
- Every Rust call, leaf, metamethod and iterator boundary drops a meter round trip.
- `Frame::run` and its helpers lose an argument and an escaped slot. Measure that: native bytes per level should shrink.

The cost-model-9 rework multiplied the number of charged events (joins, conversions, for steps, matcher steps). The per-event constant is now what matters, and this rewrite targets exactly that constant.

**Risks.**
- The fuel lives in `State` memory, not a register. That is no worse than today's escaped slot, but measure `closed_mode`, `method` and `static_records`, the workloads that swung in the earlier slot experiment.
- Write ordering against errors must stay exact: a crossing charge completes, the next one refuses. Keep the slow path as the only writer of overshoot.
- `used` saturating at `u64::MAX` via host `consume_cost(u64::MAX)` needs the base-adjust slow path. The existing `count_only_charges_saturate_used_cost` test covers it.

## 3. (Rewrite of the native meter API) Leases instead of `CostMeter` per event

**The bottleneck.** `CostMeter` is an enum rebuilt for each operation (`charge_meter` matches `Costing` and `limit`). Per-unit consumers call it for every event:

- **Matcher steps** (`MatchState::charge` -> `settle(1)` -> `consume_units(1)`). On a finite budget each step runs:
  - the enum match and the `n == 0 || unit == 0` tests,
  - `room` (`try_from`, `saturating_sub`),
  - **a hardware divide** (`room.div_ceil(unit)`),
  - `min`, `saturating_mul`, `saturating_add`,
  - then `flush_threshold` recomputed (another `room` and `min`) and stored through a `&mut` into `State`.

  That is all on *every scalar matcher step*. Kernels amortize it through `admissible()`, but that is another divide per kernel entry, and scalar steps still pay the full price.
- **Substring scans** (`scan_subslice`'s `charge` closure, per candidate) take the same path.
- `string.rs` line 659 does `consume_units(1)`, and `table.rs` uses `consume_units_admitted`.

**Redesign.** `CostState::lease(charge) -> Lease { units: u64, unit: u64 }`:
- `units = ceil(fuel / unit)`, the crossing unit included, or `u64::MAX` when nothing can block.
- One divide, taken once.
- The kernel decrements `units` locally (`if units == 0 { refuse }; units -= 1`), with no memory traffic.
- `Lease::finish(taken)` writes back `fuel`/overshoot once. A refused lease writes back the same total. Exactness follows from the same identity `consume_units_admitted` already proves (`allowed = min(n, ceil(room/unit))`).
- Code that can call out (gsub replacement callbacks, sort comparators) finishes the lease before the call and re-leases after.
- `admissible()` becomes reading `units`.
- The interrupt poll per scalar step stays (it is a safepoint), but it could follow the same batching the kernels already use.

**Payoff.** Pattern matching and `find` were made more expensive by version 9 (matcher steps and scan comparisons are now charged), and these are the hottest per-event charges outside dispatch. Removing a divide and an enum dispatch per step is a large constant factor there.

**Risk.** The lease must be finished on every exit, including `MatchError` paths. A `Drop`-free design is preferable, with explicit settlement at the one `with_string_arg_slices` boundary, which already owns the meter's borrow.

## 4. (Local, medium) Typed regions: admit whole passes by count

Once section 1 or 2 is in, a region pass still re-tests `weight < fuel - pending`, adds, and stores every pass, plus the region code's per-pass `fast` branch. Instead:
- At entry, compute `k = (fuel - 1) / weight` passes, all strictly admitted.
- Run them with a plain down-counter and no meter access.
- Subtract `passes_run * weight + exit_prefix` once, at exit and before any poll that can error. The interrupt and GC checkpoint stays per pass, but on an interrupt the completed passes are charged first.
- Only the final pass before a real budget edge uses the per-op `charge_dispatch` path.

`prefix_weight` already gives the exact exit prefix. The gain is smaller than sections 1 and 2, but it takes the meter entirely out of the loop's dependency chain.

## 5. (Local, low to medium) Weighted lookups

- `state.cost.weight(charge)` is an L1 load from `effective.weights` per dispatch charge. That is cheap. Baking weights into shared `Bytecode` is not possible, because weights are per State and bytecode is `Arc`-shared.
- Monomorphizing `Frame::run` on "every weight is 1" would double the dispatch code and the native frame budget. I do not recommend it.
- Regions already bake weights into their plans, which is the right place.
- `charge_concat` computes two `saturating_mul`s per `..`. Fine as is; after section 2 it is one fast compare.

## Lateral findings

- `leaf.rs` module docs: "the cost flush before the call must stay (folding the library charge into the batched opcode cost would move a budget failure)". This is only true at the budget edge. Under the existing `charge_concat` rule (fold when `pending + c < flush_at`) it is exact, so dedicated library opcodes or folded leaf charges were rejected on a false premise. Worth revisiting after section 2, where the issue disappears.
- `CostMeter::consume` and `consume_units_admitted` recompute `flush_threshold` on every finite charge, including charges from native kernels that the dispatch loop will never observe before returning. That is a wasted store and a `min` on the matcher's hot path.
- `Frame::run`'s exit settle asserts `admitted` only under `debug_assert`. Release relies on the invariant silently, which is fine, but after section 2 it is dead code.
- The `cost-check-interval` feature verifies batching that, under section 1, no longer exists. Its replacement should be a budget-sweep differential against a unit-at-a-time reference meter. That tests the actual contract, refusal site and `cost_used` at every budget, rather than an internal schedule.
