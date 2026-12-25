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

## TEST-004 - tombstoned_keys_and_values_are_not_gc_roots asserts the opposite of its name

Scopes: `heap`, `tables`.

### Account from `heap`

`tests/integration/runtime/gc_literal_and_tombstone_roots.rs`, `tombstoned_keys_and_values_are_not_gc_roots`, asserts precisely one extra object survives. Its name and the comment about collected keys still in dead slots contradict the strong-key rule. A count alone cannot distinguish keeping the key from keeping the value. Render the key's identity before clearing and inspect it through a surviving control in a separate traversal case, or check the two original handles in an internal test. After forced compaction, collect and check the baseline again.

### Account from `tables`

**The GC test name states the opposite of its assertion.** tombstoned_keys_and_values_are_not_gc_roots in tests/integration/runtime/gc_literal_and_tombstone_roots.rs expects baseline + 1 because the key is a strong root. Its final comment speaks of collected keys still in dead slots. The value was collected. The key remains live until compaction. The separate collectable_tombstone_key_survives_next_control_lookup test keeps the control in a live local across collection and therefore cannot prove the table alone retained it.

## TEST-005 - The filter-in-place test creates no hash tombstones

Scope: `tables`.

**The iteration test misses both named storage forms.** filter_in_place_survives_inline_and_map_tombstones in tests/integration/library/table_iteration.rs inserts consecutive integer keys starting at 1. Both sizes use the array window with an empty hash part. No hash tombstone is created. Keep this as an array filter test and use fractional or string keys to cover four inline and five map entries.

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

## TEST-018 - native_work_polls_without_running_lua stops at callback entry

Scope: `strings`, `host-api`.

The `native_work_polls_without_running_lua` integration test triggers the interrupt before the library callback is admitted, so the entry poll answers and the native loop it names never runs. It cannot show that the scanner, or any other loop it covers, polls. The substring scan now has its own tests that trigger from inside a replacement callback; the other native loops the test names need a trigger that lands after entry.

## TEST-017 - A fast-path assertion is satisfied by any loop in the program

Scope: `fast-paths`.

The region path assertions in `tests/integration/runtime/numeric_loop_execution.rs` require only that some event of the expected kind happened during `run()`. In a test with several loops, one loop can stop forming a region without the test noticing. Three tests in this file turned out to have been comparing canonical dispatch with itself, so the gap is a real one. Tie each assertion to the loop it is about.
