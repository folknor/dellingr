# Tests that do not exercise what they claim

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

## TEST-001 - Most upvalue-closing tests no longer observe a close

Scopes: `frontend`, `bytecode`.

### Account from `frontend`

In `tests/integration/compiler/upvalue_scope_closing.rs`, the block, if, numeric and generic loop and break examples capture locals never explicitly assigned after declaration. `finish_chunk` rewrites those descriptors to Value. `State::reg_closure` copies each into an already closed cell. Removing the relevant CLOSE would leave those returned numbers unchanged. The counter test uses a mutable outer variable and checks that it stays shared. The parser unit tests check some emitted opcodes, but counting CLOSE for an already closed capture does not prove that an open cell survives slot reuse correctly. The plain-if comment mentions a vanished helper and the direct-while-break comment claims a second exit close that the AST and generator explicitly omit.

Keep the value cases and add writes after capture that change each expected result. For example, the following must return 9, exercising both sharing before the break and isolation after it.

```lua
while true do
  local x = 5
  f = function() return x end
  x = 9
  break
end
local x = 6
return f()
```

For each loop, retain readers and mutate the captured visible variable after installing each reader. Check each result separately. A sum like the current generic test's 660 also misses a permutation. Include a repeat condition that first captures a body local, and a nested writer reached through an intermediate function. These are coverage findings. I found no incorrect capture resolution in these paths.

### Account from `bytecode`

The upvalue_scope_closing integration tests largely stopped testing their names when immutable captures became Value descriptors. In particular both for-loop variables, both break examples, the do block and the if-arm locals are never assigned after declaration. Their returned values would survive deletion of the relevant CLOSE. The while counter test does exercise sharing of an outer cell. Parser tests inspect emitted closes, which is useful separate coverage. The direct-while-break comment still claims a second close at loop exit even though the current exit skips the fall-through close. Add behavior tests that force a reference capture, for example `while true do local x = 5; f = function() x = x + 1; return x end; break end; local x = 8; return f()`. Expect 6. For per-iteration tests mutate the captured visible variable in each saved closure and call them after slot reuse.

## TEST-002 - The GC upvalue tests exercise closed value captures

Scope: `heap`.

- `tests/integration/runtime/gc_upvalues.rs`, `open_upvalue_survives_gc_while_defining_frame_is_active`, never reassigns `captured`. The capture rewrite in `src/compiler/parser.rs` makes it `UpvalueDesc::Value`. `reg_closure` allocates a closed cell immediately. Rebind the local after the forced collection and require the closure to observe the replacement. Also call it after the defining frame returns.
- In the same file, `many_closures_shared_upvalue` changes `shared.value`, never `shared`. The ten closures get ten separate closed cells containing one table handle. A test for shared cells should rebind a captured scalar or replace the table through one closure and read it through another across collections.
- `value_capture_cells_survive_the_closure_allocation_collection` describes cells already existing when the allocation collects. `reg_closure` now checks for collection before constructing the cells and publishes through a no-GC allocator. The test still usefully protects that ordering. Its explanation should describe the ordering. Likewise the inventory's `OpenUpvalue` comment refers to mid-capture collection even though that section cannot collect.

## TEST-003 - The anchor GC tests check less than their names say

Scope: `heap`.

- `tests/integration/host/anchor.rs`, `anchored_closure_survives_gc_after_global_dropped`, calls `captured = 7` at top level. That is a global which remains rooted throughout. The test proves the anchored closure survives. Its comment about a captured value is misleading. Use a local table held only by the closure to exercise the edge from registry through closure and cell to table.
- `callback_dropping_an_anchor_mid_execution_is_collected_safely` checks the caller's kept table and the logical handle count. The count subtracts queued drops even if collection failed to drain them. Compare object counts immediately around each drop and collection after establishing a collected baseline. The foreign-thread test joins before collecting, so it covers synchronized release. A separate concurrent drain test can accept either outcome for the racing cycle and require exact convergence after join and one more collection.

## TEST-004 - tombstoned_keys_and_values_are_not_gc_roots asserts the opposite of its name

Scopes: `heap`, `tables`.

### Account from `heap`

`tests/integration/runtime/gc_literal_and_tombstone_roots.rs`, `tombstoned_keys_and_values_are_not_gc_roots`, asserts precisely one extra object survives. Its name and the comment about collected keys still in dead slots contradict the strong-key rule. A count alone cannot distinguish keeping the key from keeping the value. Render the key's identity before clearing and inspect it through a surviving control in a separate traversal case, or check the two original handles in an internal test. After forced compaction, collect and check the baseline again.

### Account from `tables`

**The GC test name states the opposite of its assertion.** tombstoned_keys_and_values_are_not_gc_roots in tests/integration/runtime/gc_literal_and_tombstone_roots.rs expects baseline + 1 because the key is a strong root. Its final comment speaks of collected keys still in dead slots. The value was collected. The key remains live until compaction. The separate collectable_tombstone_key_survives_next_control_lookup test keeps the control in a live local across collection and therefore cannot prove the table alone retained it.

## TEST-005 - The filter-in-place test creates no hash tombstones

Scope: `tables`.

**The iteration test misses both named storage forms.** filter_in_place_survives_inline_and_map_tombstones in tests/integration/library/table_iteration.rs inserts consecutive integer keys starting at 1. Both sizes use the array window with an empty hash part. No hash tombstone is created. Keep this as an array filter test and use fractional or string keys to cover four inline and five map entries.

## TEST-006 - The boundary source name is dropped before the save under test

Scope: `frontend`.

`source_names_accept_the_limit_and_reject_one_more_byte` in `tests/integration/compiler/name_limits.rs` loads a root returning 1, then pops the only Lua closure before saving. The Rust Program and runtime cache do not root a closure in the serialized graph. Save succeeds without encoding that source name. Store the loaded function in a global before saving, restore and invoke a function that produces a traceback or print, then compare all name bytes. Include a non-UTF-8 byte. Also check the actual truncation of a diagnostic function name and the intact callable identifier. The current long identifier test checks execution and save success only.

## TEST-007 - Native-stack coverage does not compose all precedence layers

Scopes: `frontend`, `bytecode`.

### Account from `frontend`

The tests in `tests/native_stack.rs` and `src/compiler.rs` exercise individual nesting cycles well. A different shape is obtained by starting with x and repeatedly surrounding it with `a or b and c < d .. e + f * ( ... )`. Each wrapper costs two additional active syntax units. It also retains two logical nodes, comparison, concatenation and two arithmetic nodes on the recursive codegen walk. At 98 wrappers the statement list plus leaf and wrappers cost 199 units. The number of unstamped precedence layers in the tree grows with depth, beyond the small additive difference suggested by the AST module comment. Try both a return and an if condition, plus a malformed final delimiter for destruction on error. Include deep dotted named functions, whose declaration helper remains live through child parsing. This is a coverage risk for the documented 2 MiB envelope. I have no measurement establishing an overflow.

### Account from `bytecode`

The native stack coverage exercises deep individual syntax forms and flat chains. A useful additional test combines precedence levels within every parenthesis. Start with x and repeatedly surround it with `x or x and x < x .. x + x * ( ... )`. Each wrapper adds two active syntax units but keeps several Generator::expr, logical, compare_value and arith frames live during descent. The simple parenthesis case normalizes away in the tree. I could not establish an actual stack overflow by inspection. Treat this as an unverified coverage concern under the documented 2 MiB parse envelope.

## TEST-008 - captured_non_number_leaf_fails_in_the_callee bypasses the guard

Scope: `fast-paths`.

**One named guard test bypasses the guard.** `captured_non_number_leaf_fails_in_the_callee` uses `function run() return f(1) end`. `Generator::return_stmt` emits a tail call. `tail_call_from_lua` tries library leaves only and admits a Lua closure normally. Neither twin exercises the numeric capture check in `try_numeric_leaf`. Use `return (f(1))` or a local result and retain the tail call as a separate control.

## TEST-009 - Some every-budget sweeps stop before the run completes

Scope: `fast-paths`.

**Some every-budget sweeps omit the end.** In `numeric_leaf_matches_canonical_call_at_every_budget`, the custom model prices each step helper at 9 (Mul 0, Sub 5, Negate 3, Div 1). Two calls and one loop Add over 40 passes, plus the peek global write, cost 761. The sweep stops at 500. It never reaches the final 261 units or successful completion under that model. Derive each upper bound from a successful canonical run and include a budget above it for strict fold admission. `region_outcome_at` also discards the returned value. Compare it independently of the three values exposed by peek.

## TEST-010 - One field leaf example uses a global and is never a leaf

Scope: `fast-paths`.

**One field leaf example uses a global.** The second example in `field_leaf_declines_to_canonical_semantics` says it runs a typed loop with a storing leaf. Its `acc` is global, so g contains GET_GLOBAL, which the leaf scanner accepts only in region mode. The loop cannot resolve g to a leaf. Make acc local to the enclosing chunk to test the claimed path.

## TEST-011 - The fast-path differential cannot certify path selection

Scopes: `fast-paths`; in the performance hunt, `loop-regions`.

### Account from `fast-paths`

**The differential cannot certify path selection.** The numeric sweeps change the source to discourage recognition, and separate unit tests count plans on other sources. Neither proves the measured call or loop actually committed. A test-only switch on identical bytecode plus per-run observations of entry, commit and fallback PC would cover the failure above without changing frame layout or captures. This would also make it possible to compare the same saved program cold and warm.

### Account from `loop-regions` (performance hunt)

Several differential tests in tests/integration/runtime/numeric_loop_execution.rs use a free unread upvalue or boolean load to force canonical execution. More permissive lowering or dead-code elimination can make both twins optimized. Verify the oracle stays canonical with a test-only direct execution choice or explicit plan and path assertions. A comparison of two equal results alone does not establish coverage.

## TEST-012 - The library-leaf observations lose information

Scope: `fast-paths`.

**Library observations lose information.** `leaf.rs::tests::observe` renders results through Lua tostring and joins them with commas. Distinct f64 results can have the same 14-digit spelling, strings and numbers can look alike, and field boundaries can disappear. The wrapper adds charges and allocations. The observer checks the next draw and structural events, but does not compare live object counts at collection or inspect surviving tables after errors. Compare typed results and numeric bits before rendering, retain tables through a global for refusal cases, and force collection during type and pack allocation. The thread-local force flag is also reset only on normal return. A scope guard as in the fold-cap tests would restore the previous setting during panic and nesting.

## TEST-013 - The invalid-replacement cost test covers only string arguments

Scope: `strings`.

**The invalid-replacement cost test has a narrower domain than its name.** `gsub_rejects_an_invalid_replacement_before_charging` uses only string subjects and patterns. `string.gsub(12, "x", false)` pays a rendering before the replacement check, and at budget zero raises the budget error before the argument error. A numeric pattern does likewise. The version 8 history in `src/cost_meter.rs` predates the current conversion schedule. Qualify the test as checking the call unit and add the conversion case. I found no basis to make validated numeric inputs render for free.

## TEST-014 - A gmatch retry test conflates no results and one nil

Scope: `strings`.

**A retry test conflates no results and one nil.** `gmatch_refused_push_preserves_the_next_match` calls with `RetCount::All` but checks `typ(1) == Nil` for the exhausted cases. An absent index also yields that type. Check `get_top() == 0` there. The separate ordinary exhaustion test covers arity without an injected failure.

## TEST-015 - The cross-thread interrupt test can pass without concurrent execution

Scope: `host-api`.

**The cross-thread interrupt test can pass without concurrent execution.** a_free_loop_stops_when_another_thread_triggers sleeps on the trigger thread while the other thread still has to compile, load and enter Lua. If the runner is delayed, the initial admission can observe the trigger. Use a callback that signals an already-entered chunk to coordinate the trigger and assert the interruption site. The separate synchronous loop tests do cover back edges.

## TEST-016 - check_window_below_open_upvalue uses a child full admission would reject

Scope: `dispatch`.

The `check_window_below_open_upvalue` test in `src/vm/frame.rs` verifies its hand-built parent bytecode without verifying the child descriptor. The default local count would fail full child admission, so the test runs on a shape the verifier never lets through. Found by inspection while working beside it.
