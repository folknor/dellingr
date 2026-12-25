# Table investigation

This is a source review. I traced the examples below through dispatch, storage and the relevant error paths. I did not execute them or run the test suite. The most consequential findings are a gap in interruption during budget failure, charges for writes that execution never reaches, and an infallible allocation on a documented recoverable restore path.

## 1. A partial raw shift can spend trillions of iterations on absent slots without polling

**High impact for hosts relying on Interrupt.** The latency contract in docs/budget.md and src/vm/interrupt.rs bounds a native step by a linear pass over storage. The two partial-shift loops in src/lua_std/table.rs claim the array part bounds them. They use the logical border. It can exceed the amount of storage by an arbitrary factor up to the logical key limit.

On a 64-bit build take a table with logical length N = 2^50, one array slot at key N holding true, no hash entries and no metatable. This is a valid compact snapshot shape under src/vm/save_state/verify.rs, and the unit helper window_table in src/vm/table.rs can make it directly. The shape also occurs at smaller scales in a normal FIFO with one remaining item. Table::array_len returns N immediately.

Run just `table.remove(t, 1)` with unit TableWrite weight and N/2 budget left. The leaf declines because the whole charge does not fit. The callback admits N/2 of N writes. For each step State::raw_sequence_move reads nil below the window, then inserts nil below the window. No value changes. This does about 5.6e14 iterations inside a single Rust callback before returning BudgetExceeded. A trigger just after callback entry goes unobserved through the entire loop. There is no intervening allocation checkpoint or back edge in Lua. The full shift would move the one live value down by one key.

The other direction is `table.insert(t, 1, false)` with the same budget. The first write appends the value from N at N+1, the next clears N, and the remaining paid moves are nil over nil. N is deliberately below the array cap so the initial append succeeds. The shift-distance guard only protects the metamethod paths.

**Fix direction.** Give the storage shift a range of admitted destinations and execute its intersection with the window, including the boundary slot that receives a nil or a live value from across the edge. Preserve the duplication at the cut of a partial shift, append migration and the absence of the final clear or inserted value on refusal. Charge skipped nil writes arithmetically. Poll any remaining loop driven by logical distance. A check that only looks for a bounded comment cannot distinguish logical keys from physical slots.

Test both directions with the one-slot shape, small budgets cutting immediately before and after the live value, and a large admitted prefix. A test hook like the raw move hook can check interruption deterministically if any per-key path remains.

## 2. Raw library writes can charge an entire unattempted suffix on an ordinary error

**Replay-visible cost defect.** The event schedule and native charges in docs/budget.md price one TableWrite per copy or shift write, in order. They name interrupted raw move as a special case for prepayment. Ordinary growth and stack failures are reproducible without interruption. The problem is charging later events after the first failing event, even allowing a charge for the failing write itself.

Let M be MAX_ARRAY_LEN, 9007199254740990 on 64-bit. Use the same one-slot shape as above at M, as in the existing length_limit_refuses_append_insert_and_migration unit test. Prepare inputs separately, including M+1 as the literal 9007199254740991, and measure only the call with default weights and no budget.

- `table.insert(t, M, false)` pays two writes. The first shift tries to store t[M] at M+1 and fails the logical growth check. The final store at M is unreachable. With a metatable containing only `__index = {}` installed beforehand, the very same live source and raw destination give the same TableGrowthFailed and unchanged contents for one write. No handler runs. At position 1 the discrepancy grows to M+1 versus one attempted write on the raw path, though such a long shift would separately trip the metamethod distance limit.
- With `s = {true, true}` and destination t as above, `table.move(s, 1, 2, M+1, t)` pays two writes before the first fails. Both destination keys are exactly representable, including M+2. Give s only `__index = {}` and it pays one. Again no handler runs. Longer examples can start at a lower logical cap on 32-bit or use a refused gap allocation.
- No snapshot or large table is needed for the stack case. From Rust leave MAX_STACK_SIZE - 5 filler slots, then push the move function and its four arguments t, 1, 100, 101. State::call with four arguments removes the Rust callee, leaving one slot free. The raw loop debits 100, then move_element pushes the destination key and fails pushing the source key. Zero reads or writes happened. With the same inert metatable the failure costs zero. With a finite positive budget smaller than 100 the raw path loses the entire admitted prefix. The source read precedes the write charge on the handler path.

The sites are leaf_insert and leaf_remove in src/vm/leaf.rs, the raw shift callbacks and raw move in src/lua_std/table.rs, and the fallible storage and stack operations below them. Fuel::charge_run computes the prefix accurately for a run of consecutive charges. It cannot know a later operation between charges can fail. The raw remove path also debits all writes before its fallible downward reservation. The existing table_budget_regressions tests cover budget clipping on moves that otherwise succeed.

**Fix direction.** Separate finding the affordable prefix from debiting it. Use the meter's existing admission calculation. Bulk debit only runs proven to reach every charged event. For a raw move, check the scratch slots before charging a copy and settle the attempted prefix on growth failure. Preserve the documented interrupted-move behavior explicitly. For shifts, share one plan across leaves and callbacks that identifies the first fallible destination, reserves for the actual span and accounts for the write reached on refusal. Test remaining budget, cost_used, failure kind and contents across both spellings, including a non-unit weight. This changes failed-call counters and possibly later budget outcomes.

## 3. Oversized concat loses the final numeric conversion

**Replay-visible cost and error precedence.** The event schedule in docs/budget.md charges a number rendered as text wherever it happens. Its concat rule charges each conversion as the piece renders and delays joins until the result is built.

Prepare s with exactly MAX_STRING_BYTES bytes using State::push_bytes, and prepare `t = {s, 7}` before resetting the meter. Run `return table.concat(t)`. State::append_concat_value in src/vm/table_ops.rs calls number_to_text(7), then checked_string_growth rejects MAX_STRING_BYTES + 1. The caller in src/lua_std/table.rs only charges when it receives Appended with number true. It never gets that result. The call costs zero instead of one conversion, and correctly pays no join. With only NumberToText weighted and zero budget it reports StringSizeExceeded where admission of the conversion should have failed. With one byte less in s the same number is charged. A number returned by __index goes through the same helper.

**Also outside the table library.** The gsub function and table replacement paths use append_gsub_result_top and append_gsub_result in src/lua_std/string.rs, with the same late charge. For example, replace the two characters of 'ab' through a replacement table mapping a to s and b to 7. Isolate NumberToText to separate this from matcher and join charges.

Put numeric admission at the conversion in the shared helper, before output growth can fail. Leave invalid types and joins on their existing paths. Test exact fit, one byte over, and spent budget for both raw and handler results. The current format size test exercises literal bytes and joins, which cannot catch a lost numeric event.

## 4. Snapshot table array allocation bypasses the promised load error

**Process failure under allocation refusal, snapshot feature.** The restore contract in docs/save-state.md explicitly says a failed array reservation during restore returns InvalidTable with TableRestoreFailure::GrowthFailed. Table::rebuild_from_snapshot in src/vm/table.rs allocates the new array with Vec::with_capacity(array_slots). This is an infallible allocation interface. An allocator returning null here takes the allocation error path, normally aborting the process. No branch of this rebuild returns TableError::GrowthFailed.

Ordinary objects in src/vm/save_state.rs and environment tables through restore_environment_table in src/vm/global_env.rs both use this routine. The error conversion exists and has a conversion test in src/vm/save_state/error.rs. It cannot catch allocation failure at this site. This requires actual stored slots and allocation pressure. A high logical length alone does not force this allocation.

Reserve the temporary array with try_reserve_exact and map failure to TableError::GrowthFailed before filling it. This retains the existing build-then-replace boundary and the requested capacity. Exercise the actual restore site with a targeted reservation failure for both an object and an environment table. This finding is limited to array backing, since the project already distinguishes hash and unrelated decoder allocations.

## 5. Re-adding zero can recover the sign of a deleted key depending on unrelated entries

**Key representation inconsistency.** The key normalization contract in src/vm/table.rs preserves the first inserted representation, including negative zero. Ordinary table reinsertion creates a new insertion at the back. The implementation disagrees on which representation belongs to that insertion. The difference reaches pairs, tostring and snapshot key bits.

```lua
local t = {}
t[-0.0] = 1
t.a, t.b, t.c, t.d = 1, 2, 3, 4
t[0] = nil
t[0] = 2
for k in pairs(t) do
    if k == 0 then return tostring(k) end
end
```

The fifth key promotes the part to a map. One dead slot and four live ones mean no compaction. SlotMut::relocate in src/vm/table/hash_slots.rs copies the old key from the dead entry and appends it with the new value. The result is '-0'. Omit the four named keys and the inline shift-out appends the incoming key, giving '0'. Alternatively keep the map and clear a, b and c before re-adding zero. The compacting branch of insert_into_map_with_tombstones also appends the incoming key and gives '0'. All three re-adds have the same numeric key history. A live overwrite consistently keeps the original representation, which is all snapshot_preserves_first_inserted_negative_zero_table_key checks.

There is no explicit public choice of sign across a deletion. The inconsistency is that one ordinary relocation inherits a discarded binding's spelling and the others do not. I would use the incoming key on every fresh insertion, including relocation, and keep the old key for an actual in-place revival under SlotPolicy. The lookup bucket can stay because the hashes agree. Pin both sign directions across inline, map, compacting map, and save/load. Changing this changes replay output and saved bytes.

## 6. A structural insert can grow a dead prefix forever with two live entries

**Storage and GC pacing.** The window description in docs/limits.md says an append drops a dead prefix once it occupies half the window, with bounded catch-up. The raw positional shift describes growth at the border as an append. It bypasses that maintenance.

```lua
local q = {1, 'end'}
for i = 1, 100000 do
    table.insert(q, #q, i)
    q[i] = nil
end
return #q
```

Each iteration shifts the final sentinel up one, writes the new item just below it, then deletes the old item. Only two adjacent keys survive. The border grows by one every time. In array_insert_at_len_tracked, pos == len, so this misses the no-shift branch. The structural branch reserves against the full old vector, increments vlen, pushes nil and rotates the last two slots. It never prepares the window. The deletion advances lead but never releases backing. After the loop the vector has 100002 slots, 100000 of them a dead prefix. Capacity contributes to gc_score. There is no old live key pinning the gap. The ordinary q[tail] append case in queue_window_stays_bounded does take the maintenance path.

Include prefix reclamation in the structural shift plan, recomputing the physical bounds after any movement. Test capacity with a moving sentinel, including a partial budget and a migrated run. This is a distinct growth route from the sparse live ranges in the backlog. Reclaiming capacity sooner can change collection timing and string identities.

## Smaller contract and test findings

- **Open constructor batches exceed the advertised maximum.** src/limits.rs describes MAX_TABLE_BATCH_SIZE as the maximum array entries emitted in a batch and docs/limits.md says entries per constructor batch. In `local t = {1, table.unpack({}, 1, 255)} return t[1]` the parser keeps the one pending value and emits an open final flush. The unpack returns 255 nil results. OP_SET_LIST in src/vm/frame.rs counts 256 slots, charges 256 ArrayElements atomically, and reg_set_list stores all 256. The limit is the fixed batch size and key stride. An open batch may include 254 pending values plus 255 results. Document that distinction. Splitting the batch would change budget admission. The compiler test dynamic_table_tail_uses_the_batch_after_flushed_values starts with a full prefix, which flushes before the expandable call.
- **Tombstone timing is conditional.** The state-local growth section in docs/limits.md says the hash part compacts once dead slots reach live count. Clearing the sole key of an ordinary table leaves it rooted indefinitely through collections. Even a new insertion can drop it earlier than the stated ratio. With four inline keys, clear one and insert a different fifth key. The full inline part compacts at one dead versus three live, invalidating the deleted next control. Map insertion checks the ratio before adding, migration can compact immediately after the run, and retaining environment tables defer compaction. Document the actual triggers because they determine control validity and retained objects. The deferred behavior itself agrees with docs/determinism.md.
- **The GC test name states the opposite of its assertion.** tombstoned_keys_and_values_are_not_gc_roots in tests/integration/runtime/gc_literal_and_tombstone_roots.rs expects baseline + 1 because the key is a strong root. Its final comment speaks of collected keys still in dead slots. The value was collected. The key remains live until compaction. The separate collectable_tombstone_key_survives_next_control_lookup test keeps the control in a live local across collection and therefore cannot prove the table alone retained it.
- **The iteration test misses both named storage forms.** filter_in_place_survives_inline_and_map_tombstones in tests/integration/library/table_iteration.rs inserts consecutive integer keys starting at 1. Both sizes use the array window with an empty hash part. No hash tombstone is created. Keep this as an array filter test and use fractional or string keys to cover four inline and five map entries.
- **Template selection affects next on never-live names.** For `local t = {a=nil,b=1,c=2,d=3,e=4} return next(t,'a')` the pinned nil slot gives 'b', 1. Writing the first field as `['a']=nil` disables the template and ordinary insertion of nil creates no slot, giving InvalidNextKey. Exhausting the chunk's template quota has the same effect. Templates preinstall dead keys, which mark_values and snapshot_view retain. This is a surprise outside the guarantee for previously live controls. I found no promise that never-live controls must work. Treat changing it as replay-visible.
- **Sort's general and specific cost descriptions differ.** The event schedule says every library write pays TableWrite. The sort-specific rule and implementation charge TableSort up front with no additional write charge for the writeback, even through __newindex. With only TableWrite weighted, sorting a prepared two-element raw table costs zero. Clarify the exception in the general wording. The sort-specific rule is clear enough that I would keep the current charge.

## Structural opportunities and scope checks

The strongest change is one storage-level operation for full and partially admitted raw shifts. Today the leaf computes a charge, the library independently computes a charge and simulates a clipped shift one key at a time, and storage knows how to rotate a complete shift. Only storage knows which absent keys cost no physical work, which step grows the logical array, and which downward write needs padding. Keep the handler path ordered and re-entrant. Use it as an oracle with inert handlers for successful values and failed-call charge prefixes where the same ranges are legal.

Two further observations are performance opportunities without benchmark claims.

- A raw sort copies the full logical range before asking the meter to admit TableSort. On a compact snapshot with only key 100000000 live, a spent budget still permits allocation and filling of 100000000 detached values before refusal. A proxy pays before reading. A failed reservation can even win over the budget error. Check whether the charge is admissible before materializing the raw range, explicitly deciding the error precedence. For homogeneous inputs table_sort_default then builds a second full vector of keys. Building the specialized buffer directly from the window would avoid simultaneous full copies. Preserve failure-before-writeback, heap comparison order and the generic path's first error.
- In State::walk_index a string handler clears route_fill but leaves method_fill set. With `setmetatable({}, {__index = 'x'}).upper` the string step can lead to a raw hit in the string library. The method entry then records the original metatable and the library as though the original __index held that table. cached_method_at correctly rejects this entry because the field holds a string. Repeated lookups can keep filling an unusable entry and displace useful ones. Clear the direct method candidate when traversing a string. I found no incorrect cached answer here.

I also checked the fixed hash builder and slot index separation, nil and NaN key rejection, array-first cursor classification after migration, rooted sort segments across comparator re-entry, handler depth accounting, and host get/set and tostring cleanup. I found no further defect in those paths. The reported differences are deterministic on a fixed path. Several fixes would change observable costs, iteration key bits, error precedence or collection timing, so they need explicit replay review.
