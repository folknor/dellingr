# Table and heap defects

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

## STORE-001 - Re-adding zero can recover the sign of a deleted key

Scopes: `tables`; in the performance hunt, `tables`.

### Account from `tables`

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

### Account from `tables` (performance hunt)

**Surprising observable key spelling.** On ordinary map re-add without compaction `SlotMut::relocate` copies the old stored key. The compacting branch instead calls `push_tracked` with the incoming key. Inline shift-out also uses the incoming key. Insert negative zero plus four names, delete zero and re-add positive zero. The five-slot map with one dead position relocates the negative zero. Delete two of the names as well before re-adding and the three dead positions force compaction, producing positive zero. The sign can be observed through the iterated key, for example by division, and in saved bits. This is an inconsistency worth specifying, not a license to normalize stored keys. Making the cases uniform is replay-visible.

## STORE-002 - A structural insert can grow a dead prefix forever

Scope: `tables`.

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

## STORE-003 - Arena exhaustion panics after changing the reported allocation count

Scopes: `heap`; in the performance hunt, `snapshot`.

### Account from `heap`

**Broken claim.** `State::object_count`, `string_count`, `heap_size` and `gc_score` report actual heap contents. `Arena::insert` in `src/vm/object/arena.rs` increments `self.len` before checking whether an append index is representable. With slots 1 through `u32::MAX - 1` occupied, the free list empty and slot zero reserved, the next insertion increments the count and then panics at the explicit null-index check. No slot or occupancy bit was added. Every later sweep subtracts only actual occupied slots, so the excess survives even a complete sweep. Each caught retry adds another phantom entry.

This is a very large 64-bit host case. It requires enough memory for the arena and its supporting structures. It does not require an allocator refusal. For example, disable automatic collection and repeatedly load a tiny literal-free Program and pop its closure. This grows the closure arena without growing the visible stack or retaining billions of Programs. `State::load` checks usability and calls `push_chunk` directly. It does not enter the execution panic guard. A host catching the unwind can observe the incorrect count on an unpoisoned State. For a presized table, backing can also be charged before `publish_table` attempts the insert. The issue is bookkeeping and failure handling, not a demonstrated handle alias.

Make the representational limit explicit at allocation admission, before charges, pending roots or captures are committed. Report exhaustion as an ordinary VM error, as the Rust function registry does for its representation limit. Commit length only once insertion succeeds. A test-only small index ceiling would exercise exhaustion, cleanup, collection and reuse without large allocations. A separate panic-only issue in the generic sweep is described below.

### Account from `snapshot` (performance hunt)

**Admission robustness gap at extreme sizes.** Decoder::read_exact checks addition and bounds, and read_vec limits its initial reservation by remaining bytes. Those are good defenses. They do not prove the expanded graph fits. Arena::insert panics at the reserved u32::MAX slot index. Serialized counts are u32 and additional setup and literal allocations share the arenas. There is no aggregate slot preflight in materialize_payload. This is an extreme representation risk, not a reproduced crash on a normal world. Check actual available typed slots including free slots and setup occupancy, use checked capacity arithmetic and fallible reservation for input-driven expansion, and return a structured error before publication. Avoid rejecting valid high-overlap string pools based only on a pessimistic sum. Keep resource exhaustion distinct from malformed syntax. Infallible allocations throughout the current implementation preclude a blanket guarantee under memory exhaustion.

## STORE-004 - Zero in the builder's gc_policy does not collect at every allocation

Scopes: `heap`, `host-api`.

### Account from `heap`

**Broken claim.** `StateBuilder::gc_policy` in `src/vm.rs` says a zero threshold triggers collection before each allocation. `GcThreshold::from_initial(0)` selects automatic mode. The first collection replaces zero with at least the live score plus one. For example, build raw with `gc_policy(0, 1_000_000, 2)`, create and pop a table, then create another. The first ordinary allocation collects and raises the threshold to at least a million. The second leaves the first table unswept. A host trying to force GC at every allocation for rooting tests misses the intended stress.

The same file describes the policy as active from the first allocation. `MetaNames::intern` and `GlobalEnv::new` explicitly bypass collection while constructing the raw State. A raw build with initial zero returns with zero still due. The policy does apply during standard library installation as promised. Document the bootstrap exception and direct callers to `gc_set_threshold(0)` for a fixed threshold after construction. The automatic recomputation agrees with the formula in `docs/limits.md`.

### Account from `host-api`

StateBuilder::gc_policy says a zero threshold collects before each allocation. GcThreshold::from_initial(0) selects Automatic(0). The first collection raises the threshold to at least live_score + 1. For example, build raw with gc_policy(0, 1000000, 2), then push two distinct short strings. The first check collects and installs the large minimum, the second does not collect. gc_set_threshold(0) is the fixed setting that actually checks true each time. A test intended to stress every allocation can silently exercise very few collections using the builder.

Also, build_raw describes the policy as active from the first allocation. MetaNames::intern and GlobalEnv::new use no_gc_allocator for all bootstrap allocations. A raw State with initial zero is returned still at threshold zero with a nonempty heap. The policy does operate during open_libs as promised. Document the bootstrap exception and distinguish automatic initial zero from fixed zero. Changing collection timing instead would be replay-visible.

## STORE-005 - Template selection affects next on never-live names

Scope: `tables`.

**Template selection affects next on never-live names.** For `local t = {a=nil,b=1,c=2,d=3,e=4} return next(t,'a')` the pinned nil slot gives 'b', 1. Writing the first field as `['a']=nil` disables the template and ordinary insertion of nil creates no slot, giving InvalidNextKey. Exhausting the chunk's template quota has the same effect. Templates preinstall dead keys, which mark_values and snapshot_view retain. This is a surprise outside the guarantee for previously live controls. I found no promise that never-live controls must work. Treat changing it as replay-visible.

## STORE-006 - A string step in walk_index leaves an unusable method-cache candidate

Scope: `tables`.

In State::walk_index a string handler clears route_fill but leaves method_fill set. With `setmetatable({}, {__index = 'x'}).upper` the string step can lead to a raw hit in the string library. The method entry then records the original metatable and the library as though the original __index held that table. cached_method_at correctly rejects this entry because the field holds a string. Repeated lookups can keep filling an unusable entry and displace useful ones. Clear the direct method candidate when traversing a string. I found no incorrect cached answer here.

## STORE-007 - The sweep's consistency comment does not hold across an unwind

Scope: `heap`.

**Sweep unwind wording.** `Occupancy::sweep` clears all dead bits in a word before calling `free` for its first dead slot. With two dead slots in that word, a panic in the first callback leaves the second payload and odd version in place, absent from the bitmap and free list. `Arena::get` still resolves it while enumeration skips it. The comment's consistency statement is too broad if read as unwind recovery for the pool. I found no ordinary host callback inside the production sweep. If recovery is desired, commit one vacancy at a time or guarantee abandonment on unwind. Otherwise narrow the comment to bitmap consistency alone.

## STORE-008 - Arena::reserve does not reserve the occupancy storage

Scope: `heap`.

**Reservation wording.** `Arena::reserve` reserves the payload vector only. Its promise of additional insertions without reallocation does not extend to `Occupancy::grow`, which can resize three more vectors on the first insert or at a word boundary. This matters when interpreting `reserve_stdlib_capacity`. Either specify the payload-only guarantee or reserve the corresponding bitmap capacity too.
