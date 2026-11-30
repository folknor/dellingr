# Hunt: literal arithmetic without folding

Scope: how literal-only arithmetic and negative numerals compile and run now that nothing is folded. Workload: `examples/numerics/constants.lua` (seconds-scale twin `bench/constants.lua`). Nothing was benchmarked for this report. Every claim comes from reading the code and from the bytecode listing (`--dump-bytecode`).

## What actually runs

`_bench`'s loop body compiles to 16 instructions per iteration, plus `FOR_LOOP`:

```
LOAD_NUM 5 k60;   MUL_RK 5 5 k1000; ADD_RR 0 0 5
LOAD_NUM 5 k24;   MUL_RK 5 5 k60;   SUB_RR 0 0 5
LOAD_NUM 5 k5;    UNM 5 5;          ADD_RR 0 0 5
LOAD_NUM 5 k2;    MUL_RK 5 5 k3;    MUL_RK 5 5 k7;  ADD_RR 0 0 5
LOAD_NUM 5 k1024; DIV_RK 5 5 k4;    ADD_RR 0 0 5
```

Under folding the body was 5 `*_RK` ops. `LOAD_NUM` and `MOVE` are free. The rest are charged: 11 charges plus `FOR_LOOP`'s `Add`.

The loop is a typed region. Every opcode above is admitted by `Layout::scan`, using 6 register slots and 9 constant slots out of 32. So canonical dispatch (`frame.rs`) is **not** the hot path for this workload. The hot path is the fast branch of `State::run_passes::<false, false>` in `numeric_loop.rs`:

```rust
for op in &body.ops {
    x[at(op.a)] = eval(op, &x);
    written |= 1 << op.a;
}
```

That branch adds `body.weight` once per pass. It then walks all 16 `LoopOp`s through `eval`'s `match op.kind`. In other words, it is an interpreter inside the interpreter.

The 3.2x growth in body ops (5 to 16) is the regression. The cost work is already amortized: one add per pass. The pass's run time is now 16 serialized load, match, store round trips through the `x` array, where it used to be 5. Ten of those 16 ops compute values that are the same on every iteration of every call.

The key fact is that **the region already separates "what is charged" from "what is computed"** in its fast path. Charging is `*local_cost += weight`. The ops list matters only for the values it leaves in the mirror. That makes the fix nearly free on the contract side.

## 1. High conviction, architectural: a region optimizer with two op lists (exact and fast)

**Bottleneck.** `Body` has one `ops` list. Three paths execute it verbatim:
- the per-operation charging path, which needs a cursor per canonical instruction so that refusal is exact;
- the fast path, which needs nothing but the pass-end mirror state;
- `NumericLeaf::eval`.

Because the fast path is tied to the exact path's instruction granularity, it re-evaluates loop-invariant literal arithmetic on every pass.

**Why the structure causes it.** The recognizer is a one-to-one translator from canonical instructions to `LoopOp`s. Its own docs say it handles the layout of `Copy`, fused field pairs and similar, but it never treats the body as a program it may rewrite.

**Redesign.** After `Layout::finish`, run an optimization pass that produces a second list, `fast_ops`, plus a static `write_mask` and an entry seed list. Keep `ops` and `charges` untouched for the per-operation path, so refusal points, cursors and the `cost-check-interval` trace are unchanged by construction. Use `fast_ops` only where `run_passes` and `run_control_region` already take their `fast` branch. The pass would do the following:

1. **Constant evaluation.** An `Arith` or `Unm` op whose operands are all `Constant::Number` slots (after propagation) is evaluated at recognition. It uses the same `lua_add`/`lua_mul`/`lua_div`/`lua_modulo`/`crmath::pow` functions on the same `f64`s, so the result is bit-identical, NaN and -0 included. The result goes into a new constant slot. `Copy` from a constant slot propagates.
2. **Dead-write elimination within a segment.** A segment runs between exit points (`Call`, `Index`, `Record*`, `Bind`, `Branch`/`Jump` targets, `Prep`/`Step`, and the pass end). Within a segment, drop a register write that a later write in the same segment overwrites with no read in between. `R5` is written 11 times per pass and only the last write is live at the pass end.
3. **Invariant materialization.** Take a register whose last write in the pass stores a constant-slot value, which is not guarded (that is, written before it is read in the pass), and which no exit point observes mid-pass. Seed it once in `x` at entry, drop its op, and let `write_mask` publish it as today.

For `constants.lua`, `fast_ops` becomes `ADD 0 0 Kc1; SUB 0 0 Kc2; ADD 0 0 Kc3; ADD 0 0 Kc4; ADD 0 0 Kc5`. That is the pre-rework shape, charged exactly as the source is written, because the charge is `body.weight`, which still sums all 11 charges plus `FOR_LOOP`.

**Why this is legal under the contract:**
- In the `!CALLS` straight-line fast path, nothing exits mid-pass. The only observable point is the pass end (checkpoint publication and exit publication).
- Where mid-pass exits exist (calls, indexed reads, records), the segment rule keeps every register's value at every exit point identical. Canonical dispatch therefore resumes on exactly the state it would have had.
- Stale-root and collection-timing equality holds because every register the pass writes is still published as a number.
- Refusal is unaffected, because a pass that might refuse never uses `fast_ops`.

**Why the payoff is plausible.** The fast path covers every pass except about one per flush interval. For this workload it removes 11 of 16 eval dispatches per iteration. That should recover the 40% and leave headroom. The same pass applies to `NumericLeaf` bodies (`NumericLeaf::eval` builds `y` and runs `run_pure`). Leaves charge statically (`body.weight` or path weights), so their fast form is free to optimize in the same way.

**Afterwards, if this works.** The same pass is the natural place for:
- copy propagation of `MOVE`;
- CSE of identical pure ops on identical slots (no reassociation, so results stay exact);
- superinstructions such as `AccAdd slot, Kslot`.

These generalize the win to `numerics/arithmetic` and other bodies.

**Risks:**
- **Mirror slot pressure (`MIRROR_SLOTS = 32`).** Folded results need new constant slots. Compact unused literal slots afterwards, and skip a fold when the layout is full instead of declining the region.
- **Segment boundaries in control regions** need care around branch targets. A jump target must count as a segment start, so no write is dropped that one incoming edge needs.
- **The `written` mask.** In a control region, `written` is updated per executed op. A precomputed mask is valid only per straight-line segment, so in control bodies keep the per-op OR or use per-segment masks.
- **Guarded registers.** A guarded register must never be entry-seeded, because seeding would clobber the value the guard read.
- **Test surface.** Region tests in `numeric_loop.rs` cover recognition but not optimized execution. They need a differential check of the fast-path pass-end mirror state against `ops` over random literal bodies, including NaN and -0 cases.

## 2. High conviction, end to end: fold values in codegen, keep the charges ("charged constants")

**Bottleneck.** Outside typed regions, every literal operation costs extra canonical dispatches:
- `60 * 1000` is `LOAD_NUM` plus `MUL_RK`;
- `-5` is `LOAD_NUM` plus `UNM`;
- `2 * 3 * 7` is three instructions.

Typed regions are a narrow net. They cover numeric `for` and `ipairs` bodies that pass recognition, and numeric leaves. While loops, ordinary function bodies, bodies with a non-leaf call, string work and table construction all go through `Frame::run_frame`, where each of these costs a full dispatch iteration plus a `fixed_cost!` accrue.

**Why the structure causes it.** `Generator::arith` in `codegen.rs` deliberately materializes the left literal (`next_reg(Val::Num(lhs))`), and `ExprKind::Neg` always emits `UNM` on a register. Removing folding removed the *value* fold, because charges were derived from opcodes. Two things were conflated: what a script is charged (the source's events) and how the VM gets the value.

**Redesign.** One opcode, `LOAD_FOLDED a k bundle`:
- The compiler evaluates the literal subtree with the runtime's own functions and puts the result in the number pool.
- The instruction carries the sequence of charges the subtree's operations make, in source order. Each `Charge` fits in a few bits, so the 24 spare bits of the 64-bit instruction hold about 4 inline, with a per-chunk bundle table for longer chains.
- Dispatch charges each element through `Frame::accrue`, in order, so a refusal leaves the same charged prefix, then writes the register.
- Fold only within one source line, or split the bundle at line changes, so a refusal's reported location is the line canonical execution would report.

Further changes this needs:
- `Instr::charging` gains an `OpcodeCharge::Bundle`, so `static_units` and `analyze_cost` report the same multiset of charges.
- The verifier admits the new pool. Bump `FORMAT_VERSION`, which is free between releases.
- The region recognizer treats `LOAD_FOLDED` as `Copy` from a constant slot, with its bundle's summed weight as that op's charge. For straight literal subtrees this makes opportunity 1 nearly automatic. Opportunity 1 is still needed for literals mixed with invariants, CSE, and dead writes.

A sibling form for literal operands of an op with a register: `sum + -5` and `x * (60*1000)` become `ADD_RK` with a folded constant and a two-charge bundle (`Negate`, `Add`). That is the one place a folded literal meets a register.

**Payoff.** Canonical dispatch of literal chains drops from n+1 dispatches to 1. This benefits every script shape, not only those the region recognizer admits. It also simplifies the region scan (fewer ops, fewer constant slots).

**Risks:**
- **Exactness of refusal across a bundle.** The charges must go through the same `accrue`, one by one. The total weight cannot be summed blindly, because a settle inside the bundle must refuse at the same element. With the cursor per element being the same instruction, the only observable is the line, hence the per-line split.
- **The `cost-check-interval` trace** records `(ip, units)` per charge. A bundle reports several charges at one ip where canonical execution reported several ips. That harness's comparison rules will need a bundle-aware mapping. This is a test-infrastructure change, not a contract change.
- **Number-pool overflow** (a u16 index) has to fall back to unfolded emission.
- **The `FOR_PREP` pinned-write peek** in `template_init_run`, which matches `OP_LOAD_NUM`, would need to accept the new opcode too, or constructors with folded literals lose that path.

## 3. Medium, local: the region fast path's per-op bookkeeping

- In the `!CALLS` straight-line fast branch, `written |= 1 << op.a` per op is a loop-carried dependency on a register that is a pure function of the body. Precompute `body.write_mask` and OR it once per pass. Control bodies need per-path masks, so keep the per-op OR there.
- `eval` reads `x[at(op.c)]` for `Unm` and `Copy` too, a wasted load from slot 0. Splitting `OpKind` so that `Copy` and `Unm` are their own arms of the fast-loop match (rather than falling to `lhs` at the bottom) is minor but free.
- The fast test `weight < cost_flush_at() - local_cost` turns about one pass per flush interval into the per-operation path. That is cheap here (12 units against a large interval) but structural elsewhere. See the meter request below.

## What I want from the cost machinery (sibling scope)

- **A bulk-settle primitive for regions.** Taking the per-operation path whenever the next pass would cross the flush threshold exists only because `accrue` settles at a threshold. `CostState::admits_charges(pending, weight)` already proves that a whole sequence of charges succeeds when the total is strictly below what is left. I want an API that settles `pending + weight` in one step when `admits_charges` holds. The region's fast test would become `admits_charges` instead of "below the flush threshold", and the per-operation path would run only when a refusal is actually possible, not once per interval. This unlocks opportunity 1 fully: `fast_ops` would be the only list run in practice, and `ops` would become a cold fallback.
- **A bundle charge entry point** (`charge_sequence(&[(Charge, units)])` with the exact per-element settle rule) for opportunity 2's `LOAD_FOLDED` dispatch arm, written once beside `accrue`, so the batching rule stays in one place.

## Lateral findings

- `codegen.rs` `Generator::arith` returns `ParserFault::FoldedLiteralOutOfRange` for a non-register rhs in the reg-reg arm. The name is stale now that nothing folds, and that arm is effectively an "rhs was not a register" invariant.
- The `examples/numerics/constants.lua` header calls it a "Historical probe" measuring "dispatch of literal operand loads and arithmetic". In fact it measures the typed region's inner `eval` loop, not canonical dispatch, because the whole loop is a region. Anyone reading a profile of it expecting `run_frame` arms will be misled. A non-region twin (a `while` loop) would be needed to measure what the header describes.
- `NumericLeaf::eval` rebuilds the constant part of its `y` mirror from `body.constants` on every call (a loop over constants per leaf call). Those constants are fixed per State, so a prebuilt template array copied in one go (or reused) would save the per-call loop on hot leaf calls.
