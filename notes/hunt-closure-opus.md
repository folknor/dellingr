# Closure workload: where the time goes, the regression, the opportunities

Scope: `examples/alloc/closure.lua` / `bench/closure.lua`. Read from code only
(HEAD cde2246; the rework range f4ffa82~1..HEAD diffed for `src/`). Nothing
was measured or built for this report; every cost estimate below is a
hypothesis to be checked with `brokkr bench`.

## 1. The kernel, instruction by instruction

Per inner iteration (`local x = i; local f = function(y) return x + y end;
total = total + f(1)`), the path is:

| Step | Code | Charged? |
|---|---|---|
| `x = i` | `OP_MOVE` | free |
| closure | `OP_CLOSURE` -> `State::reg_closure` (`vm/registers.rs`) | free |
| arg setup | `MOVE`/`LOAD_NUM` | free |
| call | `OP_CALL` -> `record_call_site`, `call_window`, `call_from_lua` (`vm/eval.rs`) | free |
| callee | `GET_UPVAL`, `ADD_RR`, `RETURN` | `Add` |
| return | `Frame::eval_batched` -> `State::return_to_caller` | free |
| `total + ...` | `ADD_RR` | `Add` |
| block exit | `OP_CLOSE` (x is captured) -> `close_upvalues` | free |
| back edge | `OP_FOR_LOOP` -> `instr_for_loop` | **`Add` (new in cost model 9)** |

Host work hidden behind those free opcodes, per iteration:

- `reg_closure`: `resolve_bytecode_runtime` (a det-hash `IndexMap` lookup in
  `bytecode_caches` keyed by `Arc<Bytecode>` address, then `Arc::clone` of the
  `BytecodeRuntime`: atomic RMW #1), `find_or_create_upvalue` (binary search
  of `in_flight.open_upvalues`, `UpvaluePool::alloc` from the free list, a
  `Vec::insert`), `alloc_closure` (push/pop of
  `in_flight.pending_bytecode_caches`, the allocator's collection check, a
  24-byte arena slot).
- `call_from_lua`: closure arena lookup #1 to read `runtime.numeric_leaf`
  (`None` here: a leaf's `GET_UPVAL` may only define a table receiver, so
  `x + y` over a numeric upvalue is not a leaf), a `RustFn` tag test,
  `begin_call` -> `classify_callee` (closure lookup #2, copying the layout
  fields), `admit_lua_call` (`poll_gc_checkpoint`, nil-fill `resize` to the
  callee's `max_stack`, `CallInfo` push onto `in_flight.call_stack`).
- `eval_batched` `Leave::Call` -> `admitted_frame` (closure lookup #3,
  `Arc::clone` of the runtime: atomic RMW #2, `Captures` clone), a `Frame`
  push onto a second vector.
- Return: `pending_call_results` decodes the caller's `OP_CALL` again,
  `results_count`, `close_upvalues` (nothing open for the callee),
  `truncate` + `drain` (memmove of the result), `pop_activation`,
  `frames.truncate` (Frame drop: `Arc` decrement, atomic RMW #3), nil-fill
  `resize` back to the caller's top.
- `OP_CLOSE`: pops the open upvalue, copies `x` into the pool slot as
  `Closed`.
- Later, at GC: the dead closure is swept (its `Arc<BytecodeRuntime>` drop,
  atomic RMW #4) and its upvalue slot is swept onto the pool free list.

So the kernel is call machinery plus allocation plus capture bookkeeping;
the two arithmetic ops are noise next to it. Three arena lookups of the same
closure, four atomic refcount operations on the same `BytecodeRuntime`, two
parallel activation stacks (`CallInfo` and `Frame`) and a full open/close
upvalue cycle for a local that is never written.

## 2. The regression

The only change the rework made to this kernel is `OP_FOR_LOOP` going from
`Free` to `Once(Add)` (`src/instr.rs`). The inner loop now makes 3 dispatch
charges per iteration instead of 2. That charge is `Frame::charge_fixed`
inlined in the arm: load the weight from `state.cost.effective`, add to the
pending batch (which lives in memory, its address escapes into outlined
helpers, per the `accrue` doc), load and compare `flush_at`, store; plus a
cold settle exit added to the arm. With no budget, settlement frequency rises
by half but stays one `charge_cost` per flush interval: negligible.

Nothing else changed on the path: `CLOSURE`, `CALL`, `RETURN`, `GET_UPVAL`,
`CLOSE` are still free; constant folding is irrelevant (no literal-literal
arithmetic in the kernel); the numeric-loop region and the leaf planner both
decline this loop and this callee before and after (CLOSURE is not region
material; the callee is not a leaf). `SET_GLOBAL` now charges, but `_bench`
is stored once.

Verdict: **no mechanism I can find explains 10%.** The extra charge is a
handful of loads and a store against an iteration that allocates a closure,
an upvalue cell and runs a full Lua call and return; I would expect it to
account for low single digits at most. The remainder most plausibly is code
shape: `Frame::run_frame` is one giant inlined function, and the rework
changed three of its arms (`FOR_LOOP` gained an inlined charge with an early
return, `CONCAT` gained an outlined `charge_concat` call, `TFOR_CALL` became a
three-way match with an inlined `Add` charge). Any of those can move register
allocation and block placement of the hot call/return arms, and the project
has already seen 11% between binaries with identical executed paths.

How to settle it (full changes, benchmarked, then reverted):

1. A local commit of HEAD with only `OP_FOR_LOOP` back to `Free` (deleting
   the arm's charge code), matched against HEAD with `--commit` pairs. If
   most of the 10% comes back, the arm is the cause; then
2. `brokkr bench --rounds 3 --commit <that> --commit HEAD layout --workload
   closure --layout all` to see whether the delta follows the alignment
   recipe (layout) or holds (real work).
3. A same-binary five-launch control first, as the project already requires.

I would bet on layout, with the charge being a real but small part.

## 3. Opportunities

### A. High conviction, architectural: capture immutable locals by value

The bottleneck: every capture of a local goes through the open-upvalue
protocol, even when nothing ever writes the local after its declaration. In
this kernel `x` is assigned once and never again, by anyone. The protocol
costs a sorted-vector binary search and insert at `CLOSURE`, a pool slot
allocation, an `Open`/`Closed` branch on every `GET_UPVAL`, an `OP_CLOSE`
instruction plus `close_upvalues` at block exit (and a no-op check on every
return), and a pool-slot sweep at GC.

Why the structure causes it: Lua's shared-cell semantics only matter when a
captured variable is written after capture (by the frame or by any closure).
The compiler already resolves every local and every upvalue reference, so it
can see the "assigned only by its declaration" property statically (the same
analysis reference Lua 5.4 uses for `<const>`, applied automatically).

Redesign: the parser marks locals that are never targets of an assignment
after declaration (including from nested functions). Captures of such a local
become a new upvalue descriptor kind, `UpvalueDesc::Value(reg)`, which copies
the `Val` into the closure at `CLOSURE` time. The closure holds a value list
alongside (or instead of) the cell refs; `GET_UPVAL` of a value capture reads
the frame's captured-value slice directly (its own opcode, `GET_UPVAL_VAL`, so
the hot arm has no `Open`/`Closed` branch); no `OP_CLOSE` is emitted for a
block whose captured locals are all value captures. For loops, the loop
variable copy (`local x = i` and the visible for variable) is the most common
capture in game scripts, and it is immutable in the large majority of code.

Payoff: for this kernel it removes `find_or_create_upvalue`, the `OP_CLOSE`
dispatch and its `close_upvalues`, the pool slot and its sweep, and the
indirection on the read. That is a sizable fraction of the non-call work in
the iteration. It generalizes to every callback/closure-heavy script (event
handlers capturing an entity id, iterators capturing a table).

Contract: cost is unchanged (`CLOSURE`, `GET_UPVAL`, `CLOSE` are all free,
and a dropped `CLOSE` was free), results are identical (no write can be
observed through a cell nobody writes). Snapshot contents change shape
(closures carry values rather than pool refs for these captures): a
`FORMAT_VERSION` bump, allowed between releases. Replay determinism is
unaffected; GC timing changes, which is not observable unless something
(a heap limit error, `collectgarbage("count")` if exposed) reports it; check
that.

Risks: the "never assigned" analysis must see through every assignment form
(multiple assignment, nested function writes, `for` variables the body
writes); a miss is a silent semantic bug, so the verifier should reject a
`SET_UPVAL` on a value capture and a write to its register after the
`CLOSURE`. The numeric-loop and leaf planners (`vm/numeric_loop.rs`) know
upvalues as cells (`Upvalue::Open` checks in `resolve_sites`); they gain a
simpler case (a value capture is a constant per call), and as a follow-up the
leaf planner could then accept `x + y` with `x` a numeric value capture,
which would turn this whole callee into a numeric leaf and skip admission
entirely.

### B. High conviction, architectural: one activation stack, one closure
read, no atomic refcounts on the call path

The bottleneck: a Lua call reads the closure from the arena three times
(`call_from_lua`'s leaf probe, `classify_callee`, `admitted_frame`), writes
two records into two vectors (`CallInfo` in `in_flight.call_stack`, `Frame`
in the invocation's `frames`), and does two atomic refcount operations on
`BytecodeRuntime` per call plus one per closure creation and one per closure
death. Returns re-decode the caller's `OP_CALL` to learn the expected count.

Why the structure causes it: the `Frame` owns an `Arc<BytecodeRuntime>`
because the dispatch loop holds `&Frame` across operations that can collect
(the comment on `struct Frame` says so); the split into `CallInfo` and
`Frame` exists because the loop holds `&Frame` into `frames` across native
re-entry. The leaf probe, the classification and the frame build each look
at the closure separately because they live in separate functions with
`&mut State` between them.

Redesign:

- Runtimes become State-owned, append-only during an invocation, addressed
  by a `RuntimeId(u32)`. Closures store the id (the closure shrinks), frames
  store the id plus a cached `&BytecodeRuntime`-equivalent obtained from a
  stable-address store (boxed entries in a vector that only grows while any
  invocation is live). Reclamation of dead runtimes moves out of mid-
  invocation GC to a point with no live invocation (the outermost host call's
  return, or a host-requested collection), where no frame can hold one. Since
  runtimes are per prototype, not per closure, deferring their reclamation is
  cheap. `CallInfo.code` is already a cache key, so the record side is half
  done. This removes all four atomic RMWs per iteration and the hashed
  `bytecode_caches` lookup in `reg_closure` (the nested child's id can be
  stored in the parent runtime at resolve time; the code comment found the
  hash itself flat, but the clone that comes with it is not).
- `OP_CALL` classifies the callee once: one closure read yields the leaf
  plan, the layout fields and the captures; admission writes one activation
  record that is the frame (code ref, captures, bottom, top, vararg start,
  chain units, pending result count copied from the `OP_CALL` operand so the
  return does not decode the caller's instruction). The diagnostic consumers
  of `CallInfo` read the same records.
- The record carries the expected result count, so `return_to_caller`
  becomes: close (skipped by a per-frame "opened any capture" bit, which A
  makes rare), move `min(keep, count)` values, pop one record.

Payoff: the call/return pair is the dominant cost of this workload and of
every function-call-heavy workload (`method`, recursion, callbacks). Removing
two vector pushes/pops, two closure reads and the atomics is the largest
available cut of host work per call that does not change semantics.

Risks: this crosses the documented native-stack invariants (records written
in place, `Frame::run`'s native frame size, `native_bytes_per_level`), the
GC root classification (`for_each_gc_root` must root runtimes via live
closures and records), and snapshot load (which rebuilds runtimes). It is a
real rewrite of `vm/eval.rs` admission/return and `vm/frame.rs`'s driver,
and needs `tests/native_stack.rs` coverage for any new call path. The
stable-address store either needs a small amount of `unsafe` or a vetted
append-only arena; the project avoids `unsafe` in dispatch, so this is the
decision point. If `unsafe` is off the table, a weaker variant still pays:
keep `Arc` in closures but give frames a borrowed `&BytecodeRuntime` from the
closure in the function slot, which the function slot already roots for the
activation's whole life (the closure cannot die while its slot holds it,
except the tail-call case the comment names, which can re-root it in the
record).

### C. Medium, local: fold the three closure reads into one

Without B, `call_from_lua` can still read the closure once and pass a
`LuaCallee` plus the leaf presence into `begin_call`, and `admit_lua_call`
can stash the `Captures` and runtime pointer it already had so
`admitted_frame` does not look again. Two arena reads per call removed, no
contract risk, small native-frame risk (check `native_bytes_per_level`).

### D. Medium, local: block-level charge batching in canonical dispatch

The new `FOR_LOOP` charge sits in a straight-line block with the caller's
`ADD` (`ADD; CLOSE; FOR_LOOP`). Precomputing, per basic block, the summed
fixed weight at runtime-resolve time (runtimes are State-local and already
take `&self.cost` for `NumericLoops::new`) lets the block leader charge once
when the sum fits below `flush_at - pending`, falling back to per-op charges
otherwise, the same rule the typed regions use. The refusal point stays exact
because the fallback runs whenever the block does not fit. The `accrue` doc
records that this was weighed for `fib` and found nothing to batch; for
loop bodies whose blocks now hold two or more charges (every numeric loop's
back edge now charges), the calculus changed with cost model 9. Expected
gain here is small (one charge per iteration); worth it only as part of a
general pass.

### E. Speculative: lower non-escaping local closures

`local f = function ... end` that is only ever called (never stored,
returned, passed or compared) could be compiled to a direct call of a
prototype with its captures passed as hidden arguments, eliminating the
allocation entirely. Cost is unchanged (CLOSURE free). This kernel is the
ideal case, but the pattern is narrower in real scripts than A; I would only
do it after A, and only if workload evidence shows such closures matter.

## 4. What I would want from the meter (sibling scope)

- A batch that lives in a register: the `accrue` doc measured that the escape
  into outlined helpers keeps `pending` in memory. Any redesign that lets the
  hot arms charge a register-resident counter and publish only at call-out
  points helps every charged opcode, the new `FOR_LOOP` one included.
- Weights as constants when the State uses the default model. Every charge
  loads its weight from `state.cost.effective`; a dispatch loop monomorphized
  on "default weights" would turn each `charge_fixed` into an add-immediate.
  A custom-weight State would run the generic instance. This doubles the
  dispatch loop's code, so measure it against layout effects.
- Per-block summed weights computed once per runtime (D), as an API on the
  meter side, so the canonical path and the typed regions share one rule.

## 5. Lateral observations

- `call_from_lua` probes `runtime.numeric_leaf` for every closure call
  before classification; for a closure with no leaf that is a wasted arena
  read on every call (C removes it).
- `return_to_caller` always calls `close_upvalues` through
  `collect_kept_returns`, even for frames that never captured anything; a
  per-frame "captured" bit (or comparing against the top open upvalue's
  index once, which is what it does, but after a call) is cheap; with A it
  becomes almost always skippable.
- `reg_closure`'s descriptor iteration calls `find_or_create_upvalue` with a
  binary search even for the common single-capture case where the newest
  open upvalue is the only candidate; a check of the last entry first would
  hit nearly always in loops like this one. Local, tiny.
- The leaf planner refuses a numeric upvalue read (`GET_UPVAL` in a leaf only
  defines a table receiver). Supporting a numeric upvalue read as a guarded
  input (open: read the stack slot; closed: read the cell) would make this
  callee, and many small accessor closures, leaves without waiting for A.
  Cost would be unchanged (`GET_UPVAL` is free).
