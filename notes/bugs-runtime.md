# Execution and interrupt defects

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

The hunters read the source at bb6b4c9 and did not build or run the VM, its
tests or its benchmarks. Every reproduction and expected value is derived from
the code unless an entry says otherwise. An entry reported from several scopes
carries each hunter's account.

## RUN-001 - A partial raw shift runs over absent slots without polling

Scopes: `tables`, `fast-paths`; in the performance hunt, `tables`.

### Account from `tables`

**High impact for hosts relying on Interrupt.** The latency contract in docs/budget.md and src/vm/interrupt.rs bounds a native step by a linear pass over storage. The two partial-shift loops in src/lua_std/table.rs claim the array part bounds them. They use the logical border. It can exceed the amount of storage by an arbitrary factor up to the logical key limit.

On a 64-bit build take a table with logical length N = 2^50, one array slot at key N holding true, no hash entries and no metatable. This is a valid compact snapshot shape under src/vm/save_state/verify.rs, and the unit helper window_table in src/vm/table.rs can make it directly. The shape also occurs at smaller scales in a normal FIFO with one remaining item. Table::array_len returns N immediately.

Run just `table.remove(t, 1)` with unit TableWrite weight and N/2 budget left. The leaf declines because the whole charge does not fit. The callback admits N/2 of N writes. For each step State::raw_sequence_move reads nil below the window, then inserts nil below the window. No value changes. This does about 5.6e14 iterations inside a single Rust callback before returning BudgetExceeded. A trigger just after callback entry goes unobserved through the entire loop. There is no intervening allocation checkpoint or back edge in Lua. The full shift would move the one live value down by one key.

The other direction is `table.insert(t, 1, false)` with the same budget. The first write appends the value from N at N+1, the next clears N, and the remaining paid moves are nil over nil. N is deliberately below the array cap so the initial append succeeds. The shift-distance guard only protects the metamethod paths.

**Fix direction.** Give the storage shift a range of admitted destinations and execute its intersection with the window, including the boundary slot that receives a nil or a live value from across the edge. Preserve the duplication at the cut of a partial shift, append migration and the absence of the final clear or inserted value on refusal. Charge skipped nil writes arithmetically. Poll any remaining loop driven by logical distance. A check that only looks for a bounded comment cannot distinguish logical keys from physical slots.

Test both directions with the one-slot shape, small budgets cutting immediately before and after the live value, and a large admitted prefix. A test hook like the raw move hook can check interruption deterministically if any per-key path remains.

### Account from `fast-paths`

**Impact.** A host trying to stop a callback can be stuck waiting for a loop over absent keys. The problem occurs specifically when a finite budget admits only part of a shift. A full raw shift uses the physical window.

**Claim.** The latency paragraph of `docs/budget.md` and the safepoint inventory in `src/vm/interrupt.rs` bound a library step by a linear pass over storage. The two partial-shift loops in `src/lua_std/table.rs` justify omitting polls by claiming the shift is bounded by the array part. The logical length can be enormous with a single stored slot, as documented in `docs/limits.md` and demonstrated by `snapshot_load_reaches_the_growth_limit` in `src/vm/table.rs`.

Take the same restored shape as that test, with logical length M and just key M live. Set the budget immediately before `table.remove(t, 1)` to M / 2 with unit write weight. On a 64-bit target M can be 2^53 - 2. No allocation proportional to M is required.

- `Table::array_len` returns M from the last live slot. `State::leaf_remove` cannot admit M writes together, so the callback runs.
- `charge_units_admitted` prepays M / 2 writes. The callback executes that many calls to `raw_sequence_move` in `src/vm/table_ops.rs` before returning the budget error. Every source and destination in this prefix lies below the window. Each operation copies nil over nil. There is no interrupt check in the loop or the helper.
- A trigger after callback entry cannot stop those roughly 4.5 quadrillion iterations. With M below the growth limit and room for one append, the top-down partial `table.insert(t, 1, v)` path has the same issue after moving the few live values. A compacted FIFO can produce the discrepancy between logical length and storage in ordinary execution too.

**Fix.** Give the table layer a partial shift operation that intersects the paid range with the window, including the destination one slot beyond its edge. Skip ranges proven to copy only nil onto nil. Preserve the full logical charge, overlap direction, growth errors, watched-table invalidation, window maintenance and the actual prefix's effects. If retaining a per-key replay loop, poll the host flag during it and specify the interruption semantics of prepaid writes. Adding a collecting checkpoint could change uninterrupted GC timing. A small sparse table and a deterministic trigger after the first copy suffice to test the polling version. For the window version, compare against individual writes on small holey shapes and count visited slots on a large logical gap.

This is distinct from the backlog's sparse storage proposal. Here almost the entire range is **already absent from storage**.

### Account from `tables` (performance hunt)

**Correctness finding from the source.** The partial-payment loops in `lua_std/table.rs` say their length is bounded by the array part. It is bounded by the logical border, which can exceed the allocated storage by an arbitrary factor. `vm/interrupt.rs` describes a bound in terms of work over storage between polls. These loops contain no poll. Here is a case to exercise in two callbacks, with a sufficiently large finite setup budget.

```lua
q = {}
for i = 1, N do
    q[i] = i
    if i > 1 then q[i - 1] = nil end
end
```

Now `#q == N`, the live window is tiny, and the prefix is implicit nil. Call `table.remove(q, 1)` with positive write weight and enough balance at the shift to admit about N/2 writes. The leaf declines. The callback loops over about N/2 nil-to-nil copies without checking an interrupt, then raises the budget error. With a persistent queue N can reflect many previous ticks. The same gap occurs after the top few writes of a partially paid front insert. This is a responsiveness defect, not a claim of an infinite loop or an incorrect cost.

Implement the paid prefix as an operation on intersecting **stored** spans. Account for all paid indices arithmetically. Skip implicit nil-to-nil spans, handle boundary crossings explicitly (notably the first live source moving below base), and preserve the existing first structural append's window reset, reservation, migration and growth-error order. For insertion the first write can move the window, so recompute the intersection afterwards. Preserve live counts, prefix behavior, route and watched invalidations as needed. For partial removal no result slot is reserved on this path. Validate against scalar paid prefixes. This fixes the disproportionate work without introducing a new interrupt point that could change which error wins. Adding polls instead would be an observable change in interrupted executions.

## RUN-002 - Plan recognition does cubic and quadratic work inside one closure creation

Scopes: `bytecode`, `fast-paths`; in the performance hunt, `startup`.

### Account from `bytecode`

**Cross-boundary defect in the interrupt latency contract.** The latency section of docs/budget.md and the module contract in src/vm/interrupt.rs bound the work between polls in terms of a straight run of instructions and linear passes, with exceptions for GC and host callbacks. They also describe the work as bounded by VM limits. The source cap does give a finite bound here. The per-instruction work description misses a potentially enormous native analysis inside one instruction. This is also a performance defect independent of that wording. No infinite unpolled bytecode cycle is required.

Consider a function with two captures. Repeat the indicated source statement N times in the body, without introducing a Lua loop.

```lua
local k, t = 1, {v = 2}
local function f(x)
    x = x + k
    x = x + t.v
    -- repeat the preceding field addition here
    return x
end
return 0
```

The caller never invokes f. The parser stores one flat statement list. Each field addition uses the same temporary for GET_UPVAL and GET_FIELD, then ADD_RR writes x. The literal pool, number of registers, number of captures, and number of distinct field sites needed by the numeric plan stay small. Field cache exhaustion simply makes later loads uncached.

* In src/vm/frame.rs CLOSURE enters State::reg_closure in src/vm/registers.rs. On a cache miss State::resolve_bytecode_runtime in src/vm.rs runs NumericLeaf::recognize synchronously. It does so before reg_closure's allocation check. The snapshot runtime builder runs the recognizer too.
* In src/vm/numeric_loop.rs the first attempt interprets upvalue loads as tables. The arithmetic read of k rejects that interpretation. The next attempt treats loads as numbers. Layout::receiver encounters the first t.v, finds that its register holds a numeric upvalue definition and puts that load's pc in wanted. Recognition abandons the scan, adds that one pc to receiver_loads and starts over.
* Each attempt gets exactly one field addition further. The same upvalue index and the same field key do not save this case. The exception list is keyed by load pc. Previously recognized loads bind t as a table, the field writes a number into the temporary and clears its table binding, and the next load is a new definition. Layout::site reuses the same site for all those loads. No branch limit applies.
* With j exceptions already discovered, the scan performs receiver_loads.contains(&pc) for each of the j earlier loads, in insertion order. Those searches alone visit 1 + 2 + ... + j entries. Summing over retries gives cubic work. Even replacing the Vec with constant-time membership leaves quadratic rescanning. Each attempt also clones the list and rebuilds the partial plan. There is no interrupt check in these retries. The comment bounding retries by distinct pcs is true but misses the nested work.

A second, independent shape costs quadratic work. Join N copies of `x < 1` with ` and ` in the following condition.

```lua
local function f(x)
    if x < 1 and x < 1 and x < 1 then x = 2 end
    return x
end
return 0
```

Generator::cond_logical emits N BR_LT_RK instructions with one common false target. Layout::branch pushes N separate pending edges. At each successive pc Layout::join retains and tests the entire pending vector, visiting N(N-1)/2 entries just at the comparisons. The 64-operation branching leaf limit is checked in recognize_with **after** scan. The plan is discarded at the end. The same pattern in a numeric for body reaches the loop planner, whose control operation limit is checked in Layout::finish after scanning. It can also affect State::load on the root. The syntax depth budget does not grow with the length of a flat logical chain. These examples need neither an edited save nor a large jump offset.

**Recommendation.** Replace speculative full rescans with a pass that records reaching definitions and uses. Classify each load from its uses and decline on ambiguous joins. Accumulate incoming facts by target pc using the existing meet operation, with a separate check for jumps into fused pairs. Stop building a branching plan as soon as its representation cannot accommodate the operations already seen. A straight-line plan can remain eligible until the first branch. Keep canonical dispatch as the fallback.

Separate immutable shape analysis from State-specific weighting and caches. A program can own its shape analysis once, and a verified saved graph can build it once at materialization. Leave string interning, runtime retention and closure allocation at their current observable points. This removes the large analysis from CLOSURE without changing the budget, adding a script limit or introducing an interrupt at a new script location. Keep the analysis itself linear even if moved out of execution.

For regression tests count scan visits, membership probes and pending-edge visits as N grows. Include an uncalled child and a numeric loop whose plan is rejected. Check the eligible leaf against canonical execution with both captures changing between calls. No wall-clock assertion is necessary.

### Account from `fast-paths`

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

### Account from `fast-paths`

`Layout::join` retains over the full pending edge vector at every instruction. A flat numeric if/elseif chain with a small assignment in every arm and the same literals throughout accumulates one jump to the common end per arm (`Generator::if_stmt`). The parser loops over arms. The number of active syntax levels, registers and constants need not grow. Each later arm revisits all earlier end jumps. The control leaf limit of 64 and region limit of 255 are checked only after scanning. Thus an ultimately rejected plan can take quadratic work. This applies to a function body or a numeric loop body.

Meet pending facts by target PC when adding edges and retrieve the merged facts directly. Once a control shape is known, stop as soon as its representable operation count is exceeded. Preserve rejection of jumps into fused instructions and of edges entering a pending call. The early check alone addresses the large rejected cases.

### Account from `startup` (performance hunt)

#### Specific load-time pathology worth fixing immediately

A valid root can make planning quadratic even when it gets no plan. Consider this family, extending the condition by repeating the same comparison.

```lua
local x = 0
for i = 1, 3 do
    if i < 2 and i < 2 and i < 2 then x = x + 1 end
end
return x
```

`parse_and` accepts a flat chain. `cond_logical` emits numeric compare branches to a common false exit. Reusing the same register and constant avoids growing the mirror set. `Layout::branch` appends one pending fact per edge. At every following PC, `join` calls `pending.retain` over all edges that have yet to land. For N comparisons that is roughly N(N-1)/2 pending visits before the exit, even on the first scan. `finish` only later rejects control bodies longer than 255 operations. The bounded number of scans does not bound the cost of one scan to linear time. The same issue can arise during leaf recognition, with its own later 64-operation control limit. This is a performance defect inferred from code, not a measured case or a wrong Lua answer.

Once a forward jump makes a scan irrevocably control flow, reject on crossing the existing lowered operation limit, including when the first jump arrives after an already long prefix. Count actual lowered ops, including fused forms. Apply this to each attempt and preserve leaf retry semantics where changing the receiver interpretation can change lowering. A more general solution meets incoming facts per target on insertion and consumes them by PC, retaining a joined marker and the check for a skipped fused half. Keep the separate patch list. The final linear searches of `op_at` for jump patching are already behind the small control limit. They are a lower priority. Sharing alone would leave the first load exposed.

## RUN-003 - A refused ipairs step changes a captured variable only on the dispatch path

Scopes: `fast-paths`; in the performance hunt, `dispatch`, `calls`, `loop-regions`.

### Account from `fast-paths`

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

### Account from `dispatch` (performance hunt)

**Potential observable ordering discrepancy in fast ipairs.** `instr_tfor_call_ipairs` writes the result registers on yield and exhaustion, then returns true. `tfor_fast_step` reports Advanced and only then does `run_frame` admit Add. The callback `base_ipairs_iter` charges before the lookup and before results return. Thus a refused fast step has already changed the visible-variable slots. The raw lookup itself cannot call out on the fast path. Compiled generic for emits CLOSE before recycling captured visible variables, and ordinary error unwind discards the frame, so I would not claim an ordinary source reproducer. The verifier checks the range and result count, without proving that those registers have no open captures. An admitted sequence could capture an old result slot in an escaping closure before a refused TFOR_CALL. `unwind_invocation` closes open cells from the stack, so the closure can preserve the new value. Test that case with an admitted function, preexisting escaping closure and a spent budget, including the exhausting step. For strict compatibility keep the current fast order. Moving result publication after admission for consistency could change a replay for that case. The step that falls back for a metatable miss must never pay twice.

### Account from `calls` (performance hunt)

In eval_control.rs, instr_tfor_call_ipairs writes the visible variables, including nil on exhaustion, and returns true. Frame::run_frame then charges Add on FastStep::Advanced. With a spent budget and a nonzero Add weight this writes loop results **before a refused event**. The callback base_ipairs_iter charges before replacing the old control or looking up the value. The fast step does leave the hidden control alone until TFOR_LOOP. The discrepancy concerns the visible results.

I would classify this as a concrete ordering discrepancy with a probable observable case for admitted snapshot bytecode, not a demonstrated ordinary source bug. GenericFor in codegen.rs closes captured body variables before the next TFOR_CALL. verify.rs checks the result range and cursor slot but does not require that no open upvalue names base+3. A discriminating test is a verified function that sets that register to a sentinel, creates and publishes a closure capturing it via Local, leaves it open, prepares the real ipairs iterator, table and zero control, then executes TFOR_CALL when Add would refuse. On unwind close_upvalues reads the already overwritten slot. Read the published closure on the next funded call. Check both a first key and exhaustion. Ordinary compilation may require editing the test bytecode to create this pattern. I did not run it.

If confirmed, have the fast lookup return a pending yield or exhaustion, charge, then write variables. Do not charge on a fallback that will charge itself. Check the typed step separately. A fix changing what the surviving closure reads in that case is **replay-visible for affected bytecode**. Give it a separate correctness decision. Do not hide it inside a performance rewrite.

### Account from `loop-regions` (performance hunt)

**Potential replay-visible difference on refused ipairs advances in admitted bytecode.** This is a code-derived discrepancy, unexecuted. Frame::run_frame calls tfor_fast_step. instr_tfor_call_ipairs writes the yielded results or exhaustion nils before Frame::charge_fixed(Add). The frame comment assumes refused results unwind unread. In run_control_region, charge_tail runs before installing a yield or scheduling exhaustion nils. A refusal publishes the old results. State::unwind_invocation closes open upvalues before truncating the frame, and close_upvalues reads those slots.

A focused differential case can give a function the iterator, table and zero control in its registers, open a child closure over the visible key register before the entry jump, and retain the closure outside the frame. Use an admitted Local capture, a free nonempty numeric body such as LOAD_NUM to unrelated scratch, TFOR_CALL and its matching TFOR_LOOP. Arrange one Add of fuel at the first step. Key 1 completes and enters the region. On the next refused advance, a two-element plain table should leave 2 in the canonical capture and 1 in the region. A one-element table should leave nil versus 1. Use an equivalent unsupported free body for the canonical comparison. Inspect the retained closure in a subsequent invocation with fresh fuel. The verifier checks register ranges and child descriptor bounds, without excluding this overlap. The ordinary compiler closes captured generic loop variables before the next advance, and a closure in the loop would usually defeat recognition anyway. I would not claim a normal source reproducer.

The smallest fix is to decline region entry when an open upvalue names an iterator result register. No new captures occur inside the admitted region. Another fix is to install the canonical results on a refused fast advance after mirror publication, preserving the old control. Choose deliberately which behavior is authoritative. Changing either behavior can alter a later observation or save for an affected program. The iterator callback itself charges before returning results, a further reason to specify this edge explicitly.

## RUN-004 - Two value captures of the closure destination disagree

Scopes: `bytecode`; in the performance hunt, `memory`.

### Account from `bytecode`

**Admitted edited snapshot only.** UpvalueDesc::Value in src/compiler.rs explicitly says that a slot equal to the CLOSURE destination is filled with the new closure itself. The implementation satisfies that rule for only the last such descriptor. Source resolution normally deduplicates a lexical name, so this does not implicate ordinary recursive local functions.

A minimal bytecode fixture can use two chunks with matching line tables, zero caches and the following contents.

| Chunk | Metadata | Instructions in order |
| --- | --- | --- |
| Parent | One local, max_stack 1, child index 0, no captures | LOAD_BOOL 0 1, CLOSURE 0 0, RETURN 0 1 |
| Child | max_stack 2, descriptors [Value(0), Value(0)] | GET_UPVAL 0 0, GET_UPVAL 1 1, RETURN 0 2 |

Supply the parent as a saved closure with no upvalues and its runtime recorded. Create the child by calling the restored parent. Both descriptors pass validate_child independently. validate_bytecode checks the two GET_UPVAL indices, and snapshot validate_closures checks already materialized closure references and arities. Nothing requires distinct Value source slots. The codec preserves both entries.

State::reg_closure allocates two separate closed cells initialized from the old true register. Each match assigns the same local variable own_cell, replacing the previous cell reference. After allocation only the last cell receives the new closure. Calling the child returns true and the child, where the descriptor contract gives the child twice. The earlier cell can also retain an otherwise dead object.

Patch every matching fresh cell after allocation, for example by walking the descriptors and corresponding capture refs when a self capture was seen. Keep the cells distinct because admitted code may write them independently. Alternatively reject repeated Value sources explicitly at admission and document the narrower accepted set. Test with a nonadjacent duplicate as well as the two-entry example and verify mutation of one cell leaves the other alone. Correcting initialization affects execution and subsequent save contents for these edited inputs.

### Account from `memory` (performance hunt)

**Likely correctness defect for admitted saved bytecode.** `UpvalueDesc::Value` in compiler.rs says a capture of the CLOSURE destination is initialized to the new closure. `verify::validate_child` checks each slot's bounds, without requiring unique Value sources. The saved nested graph uses that check. `reg_closure` allocates a distinct closed cell for each descriptor but remembers just one `own_cell`. With two Value(dst) descriptors it overwrites the first reference and patches only the last. The first still contains the previous register value and can retain its graph. A parent with a valid local register initially nil creating a child there, and a child returning both upvalues, should return the new function twice. By inspection the first result would be nil. I did not execute this case. The ordinary parser records first captures and I would not expect normal source to generate it. Add an admitted-bytecode and save/load test. Initialize all matching cells using a reserved closure ID, or patch every matching reference on the self-capture path. Do not alias the two cells since subsequent writes are permitted. Fixing results for such saves is visible to replays. Rejecting the previously admitted form would also be visible.

## RUN-005 - An ending ipairs step sometimes polls before its Add

Scopes: `fast-paths`; in the performance hunt, `calls`.

### Account from `fast-paths`

**Claim.** Under Stopping a script from the host, `docs/budget.md` says next and ipairs steps enter no callback and their terminating step does not poll. That applies only to steps completed by the fast path. Even an empty metatable is enough to change the outcome.

Use the existing host `stop` function from `tests/integration/host/interrupt.rs`, which sets the flag and returns normally.

```lua
local t = setmetatable({1}, {})
for i in ipairs(t) do stop() end
finished = true
```

Key 1 is a raw hit. At key 2, `State::ipairs_step` returns Fallback on a raw nil with **any** metatable. `instr_tfor_call_rust_fn` enters `invoke_rust_fn`, whose entry poll fails before `base_ipairs_iter` can charge its Add. The call ends interrupted and leaves `finished` unset. With plain `{1}`, the terminating step charges Add and falls through without polling, and the assignment runs. In a typed region the same fallback resumes at `TFOR_CALL`. The example deliberately uses dispatch so the trigger is deterministic.

Clarify the guide and pin both paths. The callback entry poll is required by the callback contract. A metatable with an actual index handler may run arbitrary code. Optimizing an empty metatable into the raw path would change the safepoint and error order seen today.

### Account from `calls` (performance hunt)

The generic next and ipairs fast steps intentionally have a different interrupt schedule from actual Rust callback entry. A continuing back edge polls, an exhausting step need not. This is distinct from the budget ordering issue. Adding an unconditional poll at every fast step would change interruption behavior.

## RUN-006 - Plain substring scans skip whole windows without a poll

Scope: `strings`.

**Claim.** `docs/budget.md` under stopping a script and `src/vm/interrupt.rs` promise at most one linear pass over a string per instruction or library step between polls. They list plain search candidates as safepoints. There are two distinct issues here.

**Plain skips.** In `scan_subslice` a first-byte miss across the entire `memchr` window debits the window and exits without a poll. When a first-byte hit exists, all preceding misses are debited before the poll. This distinction matters even without timing a second thread. Register a Rust replacement `stop` that triggers the State's interrupt and returns zero values. Run `return string.gsub("abbb", "a", stop)`. The missing result is padded to nil, keeping the first match. The call then searches all three remaining starts, charges three more comparisons, appends and joins the tail, and can return `"abbb", 1` with the flag still set. Changing the suffix to `"bba"` bills two misses and then raises `Interrupted`. A spent balance can instead raise the budget error during the skip.

The entry poll in `invoke_rust_fn` happened before the trigger. There is no return poll. The unit test `clipped_skip_window_keeps_the_poll_before_the_refusal` explicitly enshrines this distinction. In that test a candidate means a first-byte hit. Elsewhere the scan's cost explanation counts every possible start. If only hits are intended as safepoints, spell out the skip exception and the observable priority of refusal. A poll at the beginning of each nonempty scan window would cover the entire-miss case without returning to scalar search. Test the callback-triggered example and both clipped cases.

## RUN-007 - Work between interrupt polls exceeds the published one-pass bound

Scopes: `strings`, `host-api`, `frontend`.

### Account from `strings`

**Compilation and replacement work.** A particularly expensive counterexample is a cold `string.gmatch("", p)` with a long pattern of distinct bracket classes. `push_gmatch` compiles synchronously even though the iterator has not been stepped. `Compiler::bracket_class` scans to find the closing bracket and processes the class again, expanding ranges, then `intern_class` performs ordered tree searches for each new bitset. A sequence of distinct classes gives tree work growing with the number of classes per insertion. No interrupt reaches the compiler. The first matcher poll may be in a future call. Even an ordinary changed-last-byte `string.upper` scans for a change and then copies the whole argument. `Template::apply` on its second match can scan the full replacement to compile it and then execute every op before another poll.

All of these remain bounded by fixed limits. I found no free infinite loop escaping interruption here. The stronger latency description is inaccurate. Specify the actual batches, and for the expensive compiler and template paths consider periodic polls inside the work. A cancelled compile should publish no partial cache entry. Keep lazy syntax failures at the point reached by the matcher.

### Account from `host-api`

docs/budget.md and src/vm/interrupt.rs claim at most one linear pass per instruction or library step. In src/vm/table_ops.rs the all-number default sort copies the array, scans it with all, then walks it again to build keys before the first heap-sort poll. An all-string range also goes through a classification pass and key extraction. On completion there is a copy back to values and then a writeback to the table. A large string in print is copied to a Vec by tostring_bytes_unguarded and copied again into message with no intermediate poll. These are bounded operations. The stronger one-pass wording is false. State the actual bound as a bounded number of passes, including setup and writeback, or add polls if that granularity matters. I found no missing poll allowing a free infinite loop in the paths reviewed.

### Account from `frontend`

**Interrupt latency outside the frontend.** `docs/budget.md` and `src/vm/interrupt.rs` claim at most one linear pass over a string per instruction or library step. With a long dot-free string of hex digits after `0x`, a single `tonumber` after its admission poll scans for the exponent, validates the mantissa, then scans the same digits to accumulate and round them. Decimal validation and conversion likewise make several passes. The length bound and linear complexity hold. The single-pass claim fails. Describe the bounded linear work accurately or fuse the scans.

## RUN-008 - A string __index handler that cannot be indexed reports the depth limit

Scope: `dispatch`.

Severity: low. Confidence: high from the trace; which of two sentences in the
doc should win is a judgement.

Claim broken: `docs/limits.md`, `MAX_METAMETHOD_DEPTH`: "A handler that can be
neither indexed nor called, on either side, reports its type error without
taking a unit, so it does so at the limit too."

What happens: `State::walk_index` takes the unit for a string handler first and
only then calls `string_index_step`. When the string metatable has no usable
`__index` (a script did `getmetatable("").__index = nil`, or the State is a
`State::raw` with no string metatable), a string can be neither indexed nor
called, so the step fails with `TypeError::TableIndex(String)`. At the limit
`take_metamethod_unit` refuses first and the error is
`MetamethodDepthExceeded`.

```lua
getmetatable("").__index = nil
local bad = setmetatable({}, { __index = "s" })
-- at any depth below the limit: attempt to index a string value
-- with the metamethod depth at MAX_METAMETHOD_DEPTH: depth exceeded
local _ = bad.x
```

`tests/integration/runtime/index_depth_routes.rs` pins the rule with
`__index = false` at depth 0 and at the limit
(`a_handler_that_cannot_be_indexed_is_a_type_error_at_any_depth`). The
`at_depth` helper there reaches the limit without native recursion and would
show this case too. The write side is consistent: `walk_newindex` rejects a
string handler before taking a unit.

The same doc paragraph also says "a function or string handler each take one
until the lookup ends", so the two sentences conflict for this one handler.
Either resolve the string metatable's `__index` before taking the unit, as the
table arm looks up `next` before taking its own, or say in the doc that a
string handler takes its unit whether or not strings can be indexed.
