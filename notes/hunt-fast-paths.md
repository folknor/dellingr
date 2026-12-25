# Fast paths

Static inspection only. I traced the runners, their recognition and fallback rules, the dispatch and callback paths, and the tests. The examples below are deductions from those paths. I did not execute them or measure performance.

I found one observable disagreement between the typed runner and dispatch, one interrupt latency defect on fallback from library leaves, and two incorrect public descriptions of error and interrupt behavior. The most significant performance issue is cubic work during closure creation, even for a function that is never called.

## 1. A refused ipairs step can change a captured variable only on the dispatch path

**Impact.** A closure surviving an error can return a different value depending on whether the region ran. This requires verifier-admitted bytecode with an open capture of an iterator result register. I found no way to produce that overlap with ordinary source. The generic-for arm in `src/compiler/codegen.rs` emits the required `CLOSE` before the next step for captured locals. This matters for the project's explicit claim about admitted code, including user-edited saves.

**Claim.** The introduction to `src/vm/numeric_loop.rs` covers both runtime construction paths and promises the same completed prefix at refusal. The `TFOR_CALL` arm in `src/vm/frame.rs` specifically claims that the results written before a refused charge are unwound unread. The budget guide promises that completed side effects survive refusal and the refused operation does not run.

**Counterexample.** Use an admitted function with the catalog iterator, a plain one-element table and zero in R0 through R2. Before the loop, create a child closure with `UpvalueDesc::Local(3)` that returns its capture, and publish the closure as `peek`. Leave the cell open. Reserve enough registers for the child creation and the following body. Use a model with only Add weighted 1 and budget 1.

```text
        JMP step
body:   MOVE R4 R3
step:   TFOR_CALL R0 1
        TFOR_LOOP R0 body
        RETURN zero results
```

The label notation denotes ordinary relative branches. The verifier in `src/compiler/verify.rs` checks the register ranges and child descriptor. It does not require a close before `TFOR_CALL`. The call-window overlap check in `State::call_window` applies to ordinary calls. Iterator result delivery does not cut the frame or run that check.

1. Dispatch admits the first advance, delivers key 1 to R3, takes the back edge and copies 1 to R2. The budget is now spent. The move is free and qualifies for `NumericLoop::recognize_ipairs`.
2. In `State::run_control_region`, the next step finds exhaustion. `charge_tail` fails before `exhausted` is set. No nil is published to R3. The frame unwinds with R3 still 1.
3. With region entry disabled, `State::instr_tfor_call_ipairs` in `src/vm/eval_control.rs` calls `write_tfor_results` first, writing nil to R3. Only then does the dispatch arm receive `FastStep::Advanced` and refuse Add. A free `NOT` on a spare register in the body also forces this path for a test without a switch.
4. `State::unwind_invocation` in `src/vm/eval.rs` calls `close_upvalues` before truncating the frame. This reads exactly the slot the dispatch comment says is unread. After resetting the budget, `peek()` returns 1 from the region and nil from dispatch. With two elements it returns 1 versus 2. Capturing the second result can similarly change which object survives.

**Fix.** Use the existing `IpairsStep` as a pending result wherever the VM does the step itself. Resolve fallback first, admit Add at the iterator cursor, then deliver results. This also agrees with `base_ipairs_iter`, which charges before delivering anything. Keep the continuing back-edge poll after delivery and before the control move. Test both yield and exhaustion with open cells, both arities, and a crossing charge followed by a refusal. This changes reachable state after an error for affected saved programs, including what a subsequent save contains. The charge total itself is unchanged.

## 2. Partial raw shifts can ignore Interrupt for a logical range vastly larger than storage

**Impact.** A host trying to stop a callback can be stuck waiting for a loop over absent keys. The problem occurs specifically when a finite budget admits only part of a shift. A full raw shift uses the physical window.

**Claim.** The latency paragraph of `docs/budget.md` and the safepoint inventory in `src/vm/interrupt.rs` bound a library step by a linear pass over storage. The two partial-shift loops in `src/lua_std/table.rs` justify omitting polls by claiming the shift is bounded by the array part. The logical length can be enormous with a single stored slot, as documented in `docs/limits.md` and demonstrated by `snapshot_load_reaches_the_growth_limit` in `src/vm/table.rs`.

Take the same restored shape as that test, with logical length M and just key M live. Set the budget immediately before `table.remove(t, 1)` to M / 2 with unit write weight. On a 64-bit target M can be 2^53 - 2. No allocation proportional to M is required.

- `Table::array_len` returns M from the last live slot. `State::leaf_remove` cannot admit M writes together, so the callback runs.
- `charge_units_admitted` prepays M / 2 writes. The callback executes that many calls to `raw_sequence_move` in `src/vm/table_ops.rs` before returning the budget error. Every source and destination in this prefix lies below the window. Each operation copies nil over nil. There is no interrupt check in the loop or the helper.
- A trigger after callback entry cannot stop those roughly 4.5 quadrillion iterations. With M below the growth limit and room for one append, the top-down partial `table.insert(t, 1, v)` path has the same issue after moving the few live values. A compacted FIFO can produce the discrepancy between logical length and storage in ordinary execution too.

**Fix.** Give the table layer a partial shift operation that intersects the paid range with the window, including the destination one slot beyond its edge. Skip ranges proven to copy only nil onto nil. Preserve the full logical charge, overlap direction, growth errors, watched-table invalidation, window maintenance and the actual prefix's effects. If retaining a per-key replay loop, poll the host flag during it and specify the interruption semantics of prepaid writes. Adding a collecting checkpoint could change uninterrupted GC timing. A small sparse table and a deterministic trigger after the first copy suffice to test the polling version. For the window version, compare against individual writes on small holey shapes and count visited slots on a large logical gap.

This is distinct from the backlog's sparse storage proposal. Here almost the entire range is **already absent from storage**.

## 3. Invalid math calls spend cost and can report budget exhaustion instead

**Claim.** Under Native charges, `docs/budget.md` says math arguments are validated first and an argument error costs nothing. The earlier per-call pricing description and the code disagree with that sentence.

With a fresh meter, `return math.floor('x')` uses one MathFloor unit before raising its argument error. With budget zero it raises BudgetExceeded before validating the string. `math.random(0)` similarly charges MathRandom before reporting the empty interval, without advancing the random stream. A non-default positive weight is charged in full if admitted.

The guards in `State::call_leaf` and `leaf_random` decline these inputs without charging. Execution then reaches `MATH_FUNCTIONS` in `src/lua_std/math.rs`. Every callback with a dedicated Math charge calls `state.charge` before its checks, including the optional second argument of atan and log and the arity and interval checks of random. Abs checks first, and min and max are free. Direct host invocation reaches the same callbacks. The leaf differential includes invalid calls but both arms use the same implementation for them.

I would document the current per-call behavior and pin the error, cost and next draw independently at budget zero and with room. If the validation-first promise is intended, move the charges after validation in all affected callbacks. That changes error precedence, cost on failure and saved counters. It requires the project's cost-model version and replay review.

## 4. An ending ipairs step sometimes polls before its Add

**Claim.** Under Stopping a script from the host, `docs/budget.md` says next and ipairs steps enter no callback and their terminating step does not poll. That applies only to steps completed by the fast path. Even an empty metatable is enough to change the outcome.

Use the existing host `stop` function from `tests/integration/host/interrupt.rs`, which sets the flag and returns normally.

```lua
local t = setmetatable({1}, {})
for i in ipairs(t) do stop() end
finished = true
```

Key 1 is a raw hit. At key 2, `State::ipairs_step` returns Fallback on a raw nil with **any** metatable. `instr_tfor_call_rust_fn` enters `invoke_rust_fn`, whose entry poll fails before `base_ipairs_iter` can charge its Add. The call ends interrupted and leaves `finished` unset. With plain `{1}`, the terminating step charges Add and falls through without polling, and the assignment runs. In a typed region the same fallback resumes at `TFOR_CALL`. The example deliberately uses dispatch so the trigger is deterministic.

Clarify the guide and pin both paths. The callback entry poll is required by the callback contract. A metatable with an actual index handler may run arbitrary code. Optimizing an empty metatable into the raw path would change the safepoint and error order seen today.

## Performance and architecture

### Cubic work to classify repeated captured receivers

This is a performance finding. The function need never execute. `State::reg_closure` calls `resolve_bytecode_runtime` on first construction, which runs `NumericLeaf::recognize` synchronously. The no-GC load path builds the same plan.

```lua
local t, k = {x = 0}, 1
local function f()
    t.x = k
    t.x = k
    -- Repeat the same assignment N times in the source.
end
return f
```

`Generator::single_assign` emits receiver and value upvalue loads followed by a field store. The all-receiver scan fails when it needs k as a number. On the next scan both loads start as numbers. `Layout::receiver` requests the PC of the first t load as a receiver. Each retry clones the accumulated PC vector and starts over, discovering one more t load. The same two temporaries, one field site and one numeric capture are reused, so the mirror and site limits do not bound N. Straight-line leaves have no 64-operation branch limit.

On retry j, each of the j prior k loads misses a linear `receiver_loads.contains(&pc)` search over j entries. Summing just those misses gives cubic comparison work. Replacing the vector with a set still leaves quadratic prefix rescanning. All this can happen inside one closure opcode between polls.

I would replace the speculative rescans with a pass classifying reaching definitions by use, then lower the accepted body once. Keep classification per definition, since separate loads of the same upvalue can have different uses. Reject ambiguous joins conservatively. This also removes the side channel through `wanted` on an otherwise failed recognition. A regression test can count instructions visited while recognizing repeated assignments, without a timing threshold.

### Quadratic scans of branches that cannot fit the plan

`Layout::join` retains over the full pending edge vector at every instruction. A flat numeric if/elseif chain with a small assignment in every arm and the same literals throughout accumulates one jump to the common end per arm (`Generator::if_stmt`). The parser loops over arms. The number of active syntax levels, registers and constants need not grow. Each later arm revisits all earlier end jumps. The control leaf limit of 64 and region limit of 255 are checked only after scanning. Thus an ultimately rejected plan can take quadratic work. This applies to a function body or a numeric loop body.

Meet pending facts by target PC when adding edges and retrieve the merged facts directly. Once a control shape is known, stop as soon as its representable operation count is exceeded. Preserve rejection of jumps into fused instructions and of edges entering a pending call. The early check alone addresses the large rejected cases.

### Separate the execution contracts in the plan types

`LoopOp` overloads three bytes as mirror slots, targets, record IDs and site IDs. `eval` returns the left operand for every operation its callers are supposed to intercept, including stores and branches. The runner selection and const parameters supply that proof indirectly. I found no currently misrouted operation. This is a maintenance hazard because a missing arm can silently become a copy. I would lower a shared analysis into distinct value-only, leaf and region operations, with exhaustive execution of each and explicit exits carrying the resume PC. Keep one definition of call admission, pending result delivery and prefix publication. In particular `run_region` currently resolves all callees, drops them on discovering a branching leaf, then resolves them again in the control runner. A common admitted entry could move those bindings once. No speedup is assumed.

## Test findings

- **One named guard test bypasses the guard.** `captured_non_number_leaf_fails_in_the_callee` uses `function run() return f(1) end`. `Generator::return_stmt` emits a tail call. `tail_call_from_lua` tries library leaves only and admits a Lua closure normally. Neither twin exercises the numeric capture check in `try_numeric_leaf`. Use `return (f(1))` or a local result and retain the tail call as a separate control.
- **Some every-budget sweeps omit the end.** In `numeric_leaf_matches_canonical_call_at_every_budget`, the custom model prices each step helper at 9 (Mul 0, Sub 5, Negate 3, Div 1). Two calls and one loop Add over 40 passes, plus the peek global write, cost 761. The sweep stops at 500. It never reaches the final 261 units or successful completion under that model. Derive each upper bound from a successful canonical run and include a budget above it for strict fold admission. `region_outcome_at` also discards the returned value. Compare it independently of the three values exposed by peek.
- **One field leaf example uses a global.** The second example in `field_leaf_declines_to_canonical_semantics` says it runs a typed loop with a storing leaf. Its `acc` is global, so g contains GET_GLOBAL, which the leaf scanner accepts only in region mode. The loop cannot resolve g to a leaf. Make acc local to the enclosing chunk to test the claimed path.
- **The differential cannot certify path selection.** The numeric sweeps change the source to discourage recognition, and separate unit tests count plans on other sources. Neither proves the measured call or loop actually committed. A test-only switch on identical bytecode plus per-run observations of entry, commit and fallback PC would cover the failure above without changing frame layout or captures. This would also make it possible to compare the same saved program cold and warm.
- **Library observations lose information.** `leaf.rs::tests::observe` renders results through Lua tostring and joins them with commas. Distinct f64 results can have the same 14-digit spelling, strings and numbers can look alike, and field boundaries can disappear. The wrapper adds charges and allocations. The observer checks the next draw and structural events, but does not compare live object counts at collection or inspect surviving tables after errors. Compare typed results and numeric bits before rendering, retain tables through a global for refusal cases, and force collection during type and pack allocation. The thread-local force flag is also reset only on normal return. A scope guard as in the fold-cap tests would restore the previous setting during panic and nesting.

## Other observations and limits

- Raw positional insert prepays the shift even when growth fails on the first write. With the maximum-length table above, inserting at M - 1 costs three writes with room, then `append_growth` fails before any move. With room for two writes, the callback prepays two, then the first `raw_sequence_move` fails growing key M + 1. A hand-written shift would charge only its first attempted store. Both leaf and callback share the full-payment behavior. I classify this as a surprising failure policy because the guide explicitly covers budget clipping and allows paid work without a retained result, but does not spell out prepayment on a storage refusal. Pin the error, unchanged table and meter before changing that policy.
- Several explanations still describe the former accounting implementation. `tfor_fast_step` describes publishing a cost batch, and the module comment in `leaf.rs` names `State::charge` where the committed path calls `charge_cost` with an already weighted sum. The control runner's indexed-read explanation says nothing stores, although record and field stores are admitted. The actual reason number-keyed reads stay valid is that admitted stores only overwrite live string-keyed slots. The budget guide also calls the counter signed. The budget and remaining amount are signed, while `State::cost_used` is a saturating u64.
- I found no additional result or cost divergence in numeric-for arithmetic, literal reuse, branch weights, nested back-edge charging, capture publication, or field and method alias checks. The field guards exclude writes to protected lookup keys and reload live field values. Library random draws share the range sampler and precede result-slot refusal on both paths. The type and pack paths preserve the relevant allocation roots by cutting arguments or retaining them respectively. I found no independent shared-state race. These are inspection conclusions, without a runtime differential or a benchmark.
