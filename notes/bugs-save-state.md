# Save and load defects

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

The snapshot hunter's identity examples (the entries on rendered ids and
bytecode trees) assume a fresh standard State with
`gc_set_threshold(usize::MAX)` on both sides, in setup on load, to exclude
automatic collection timing. Finish calls with an empty host stack, and compare
the continuing State against a load of its bytes in the same process.

## SNAP-001 - Reusing a host Program after load splits one bytecode tree into two

Scopes: `heap`, `snapshot`.

### Account from `heap`

**Broken claim.** The byte stability and sealed globals sections of `docs/save-state.md` say that the loaded and continuous States keep saving identical bytes with matching initialization. The same document promises retention of instantiated nested functions' literals through enclosing closures. The distinction between the original and a reconstructed program tree reaches both the bytes and Lua output. This happens even with identical explicit collections and no automatic GC.

**Smallest byte difference.** Compile one Program P with source `return 1`. In a standard State, seal globals, call `load(&p)`, and put the resulting closure in global `a` without calling it. Save and load with empty setup. In both the original and the restored State, call `load(&p)` using the very same host P, store that new closure in global `b`, and save. Both have two distinct Lua closures. The original writes one bytecode record, the restored State writes two. The runtime membership lists differ too. No collection during the second pair of loads is necessary.

**Script-visible reproduction.** Use this P instead.

```lua
local function child()
    return string.format("%p", "heap-only-child-7281")
end
return child()
```

1. Disable automatic collection, seal globals, store the uncalled main closure as `a`, save, and load as above. Disable automatic collection in the loaded State too. The child has never been instantiated on either side.
2. In each State, load P again from the host and call that new closure with zero arguments and one result. Read the result as bytes and pop it. Keep `a` untouched. Both executions assign the same first id to the unique literal.
3. Run `gc_collect()` twice in each State. Save again for a second byte comparison. Then call global `a` with zero arguments and one result on each side.
4. The original returns the same id again. The loaded State returns a fresh id. The literal exists only inside the child. The string returned to the host contains the printed hex digits, so holding those bytes cannot keep the literal alive.

**Trace.** `Program` in `src/lib.rs` holds an `Arc<Bytecode>`. `State::load` and `push_chunk` pass that graph through to `resolve_bytecode_runtime` in `src/vm.rs`. The runtime key is the Arc allocation address. `materialize_bytecode` in `src/vm/save_state.rs` builds fresh Arcs, preserving sharing within the save only. The uncalled saved parent and the new host load therefore share a child prototype only in the continuous State.

Tracing `a` sets its runtime's reached flag. `sweep_bytecode_caches` expands its nested graph through `retain_bytecode_tree`. On the loaded side this visits the reconstructed child, which has no runtime yet, and misses the host child's runtime. The first collection drops that runtime after `GcRoot::ChunkLiterals` marked its strings. The second frees the unique string and `WeakTable::FormatPointerIds` removes its id. The continuous State keeps the child bundle through both collections. `encode_bytecode`, `SaveBuilder`'s walk and the construction of `chunk_runtimes` also use Arc identity. The first example needs only the encoder difference.

This is distinct from the documented grace period for code unreachable at save time. The first save predates the child's first execution. It is also independent of differences in restored table capacity, anchor lifetime and collection thresholds. A script branching on equality with the earlier printed id can change its subsequent work and cost.

**Recommendation.** Give the State a canonical prototype graph shared by host loads and snapshot materialization. Intern bottom-up by immutable executable content, including exact numeric bits under the snapshot NaN rule, source and diagnostic metadata, ordered child identities, captures and all execution-relevant fields. Verify equality on hash hits. Keep Lua closure identity and upvalue cells separate. Use the same canonical nodes for runtime membership, nested retention and save traversal. Avoid permanently rooting every host program ever loaded. A serializer-only deduplication would leave the second reproduction broken. Merging independently compiled identical programs would itself change literal lifetimes, collection points and snapshot bytes, so treat this as a replay-visible design change. If distinct compilation instances must remain distinct, the format and host interface need a way to reconnect saved prototypes to those instances. Test both examples, plus a control with separately compiled equal sources.

### Account from `snapshot`

**High.** This breaks both continued byte equality in docs/save-state.md and the promise in docs/determinism.md that cold caches after restoration do not change results. The effect extends to the lifetime of strings belonging to nested functions, even with the same explicit collection schedule.

Smallest byte comparison:

1. Compile one Program P, for example `return 42`. Use `State::load(&p)` and install the resulting callable as global A without executing it. Save and restore.
2. In both States use `State::load(&p)` again with that very same host Program, and install this second callable as B. Save both.
3. Both States have two distinct Lua closures. The continuous save has one chunk and one runtime id. The restored save has two chunks and two runtime ids. No host anchors, setup Lua or GC are needed.

The effect on Lua can be seen with this P instead:

```lua
local function child()
    return string.format("%p", "unique-child-literal-493")
end
seen = child()
```

Install A without executing it and round trip as above. Now load P again on each side and **call the new copy** with zero results, leaving only A and the string result in globals. Compare saves here too. On the continuous side A's child is now instantiated. On the loaded side the saved A's child is still uninstantiated. Run `gc_collect()` twice on each side. Then call A in both States. Compare the new `seen` to the first result. Only the continuous State keeps the first id. The first collection drops the unrelated runtime on the restored side after marking its literals one last time. The second frees the literal and prunes its id. A's first invocation there interns it anew. A branch on this equality can change gameplay and cost. The literal was instantiated **after** the save and A is live throughout, so the documented caveat for unreachable code at save time does not explain this.

The chain is `Program::bytecode` and `State::load` in src/lib.rs, `push_chunk` in src/vm/eval.rs, `resolve_bytecode_runtime` and `sweep_bytecode_caches` in src/vm.rs, then `SaveBuilder::encode_bytecode`, `into_payload` and `build_bytecode_node` in src/vm/save_state.rs. Both deduplication and runtime membership use Arc addresses. A load creates new Arcs for all decoded chunks. No link survives to the host Program. Pooled addresses stay out of the wire integers, but the equivalence relation over addresses reaches the bytes and determines GC roots. The corpus round trip calls an existing global after load, which misses the second host load.

I would change the model of immutable code identity. Intern bytecode trees structurally within a State, including source and diagnostic metadata, nested structure and literal bits under the codec's normalization. Route host loads and decoded code through the same interner, with equality checked on any fingerprint match. Keep Lua closures and upvalue cells distinct. Define runtime membership and literal retention in terms of that identity too. Just deduplicating at encode time fixes only the first symptom. Structural sharing changes the treatment of separately compiled identical programs, so review that replay-visible change explicitly. If that distinction matters, use stable host program identities with a restore binding instead. An address cannot recover it.

## SNAP-002 - Reopening libraries drops sealed pins and brings removed fields back on load

Scopes: `heap`, `snapshot`, `host-api`.

### Account from `heap`

**Broken claims.** `docs/limits.md` lists initialization pins as never reclaimed. `docs/save-state.md` says replaying initialization on a sealed load gives equal pins and later identical saves. A successful `open_libs` after sealing can invalidate both. The field merge itself follows the documented rule for keys absent from the save. The problem is that the State lost the evidence that initialization installed this key.

**Reproduction with the snapshot feature.**

1. Start with `State::new()`. Run `math.host_extra_7281 = 17` and call `seal_globals()`. Use exactly those two operations as the setup helper on load.
2. After initialization call `open_libs()` again. It succeeds and creates a fresh math table. Check that `math.host_extra_7281` is nil. Run two explicit collections with no copy of the old table or setup closure retained. Save.
3. Load with the same setup helper. The restored `math.host_extra_7281` is 17. Its key also appears in the loaded pin list and a resave differs. The two collections make the lost string root clear but are unnecessary for the field to return.

**Trace.** `GlobalEnv::seal` in `src/vm/global_env.rs` records the name on the old math table. `open_math` creates a new table. `State::capture_env_tables` then calls `adopt_env_tables`, which carries pins over by table pointer. It retires the old object and drops its pin vector. The replacement gets only its own current string keys. `GlobalEnv::mark_reachable` now has no pin for the custom name. Neither the new math table's saved slots nor its pins mention the field. On load, `restore_environment_table` builds `mentioned` from exactly those two sources and appends the setup value. The same loss applies to other replaced library tables. Keeping an alias to the retired table can keep its key alive but cannot restore the missing pin on the active role.

**Recommendation.** Preserve the ordered exclusion history per environment role across sealed replacements. Union the old role's pins with the replacement's keys in stable order, leaving the retired object an ordinary table. Test an alias to the old table, a missing alias, a repeated reopen, and resave after identical setup. This affects string lifetime, rendered ids, load results and saved bytes. If reopening is meant to forget the initialization history for that role, document this exception explicitly in both contracts.

### Account from `snapshot`

**High.** docs/save-state.md promises that setup replaying initialization preserves sealed pins, compaction and later bytes. It also specifies that a replaced library becomes an ordinary table. These promises conflict under the current merge.

1. Initialize a standard State with `math.host_field = 123`, then seal. Use that same initializer for load setup.
2. During the State's lifetime call `open_libs()` again. The new math table has no host_field. Check `math.host_field == nil`. Save.
3. Load with the original initializer. The loaded math table contains 123. Its pin list now also includes host_field. The immediate resave differs. Keep `old_math = math` before reopening for a variant where the old table correctly survives with the field but the fresh table incorrectly gains it too.

`open_math` allocates a new table. `capture_env_tables` and `GlobalEnv::adopt_env_tables` retire the old object and pin just the fresh table's keys when sealed. `encode_env_tables` writes the new object under the same role token. `restore_environment_table` sees neither a slot nor a pin for host_field, so it appends the setup value and pins the key. Each local merge follows the documented rule. The save has lost the distinction between a genuinely new setup field and one deliberately removed by replacing the entire table. Reopening before a save while still unsealed has the same issue with no pins at all.

Preserve initialization history by environment role independently of current table object lifetime. For sealed replacements, carry forward the suppression set even when the old table becomes ordinary. For unsealed replacements, preserving both exact slots and suppression requires separate data or an explicit change to the setup contract. Adding physical tombstones would itself change iteration controls and compaction. Test repeated reopen, deleted fields, a surviving alias, a genuine new setup key and a second round trip.

### Account from `host-api`

**Repeated library setup retires pins.** docs/limits.md says pins are never reclaimed. adopt_env_tables drops retired EnvTable records on reopening the libraries. A custom string key pinned only by an old library table can therefore die after the table is replaced and no reference survives. This is consistent with the retired table becoming ordinary. Qualify the lifetime of library pins by the lifetime of the role. Likewise docs/save-state.md says every save names every stock function. A raw save alone disproves this. A standard save can also lose a stock entry when all its bindings are deleted and it has no saved rendered identity. Binding the catalog does not serialize its entire registry.

## SNAP-003 - Identical setup can consume an extra rendered identity

Scope: `snapshot`.

**High.** docs/save-state.md under Load and the comment on `merge_setup_pointer_ids` claim that a conflict with a saved id can only arise when setup differs. This fails when the host anchors an object that is also in the saved graph.

Use the same initialization twice. Execute `t = {}  first = tostring(t)`, get global t and anchor it, keeping the Anchor alive externally. Save immediately on the original. Load with exactly that setup, retaining the new Anchor too. The continuous State has one table, rendered as id 1, with next id 2. The loaded State has two tables. The saved global t gets id 1. The setup table loses its global slot but survives the final collection through the setup anchor. Its setup id 1 collides, so the merge gives it 2 and advances the counter to 3. The immediate resave has a different counter even though the anchor-only table is omitted. `tostring({})` now differs without either host ever pushing the anchor again. Releasing the anchor after load cannot undo the counter change.

This does not require serialization of the original anchor. Both anchors were separately acquired as documented. The issue is the unconditional replay claim combined with preserving both objects and assigning them distinct ids. The existing `replaying_setup_keeps_its_anchored_identities` exercises an anchor-only table, disjoint from the saved graph. Also test a setup anchor to a container whose child is the rendered global.

For hosts that need aliases into the saved graph, separate registration from a post-restore binding phase so the host can acquire the actual restored t. Document the disjointness condition on pre-restore identities if this merge remains. Inferring aliasing by id alone would merge unrelated objects under changed setup. Delaying rekeying until first use would avoid perturbing the counter for unused setup objects but would still fail to recover aliasing.

## SNAP-004 - Replayed setup can resurrect a collected string id

Scope: `snapshot`.

**High.** docs/determinism.md excludes id reuse except under different setup. Here the setup is identical and the original string has already been collected before the save.

Run the following once as initialization, with no retained Lua function or anchor:

```lua
first = string.format("%p", "setup-only-unique-482")
```

Collect twice explicitly on the original, then save. The global first contains only the rendered text. The literal itself is gone. Load with the same initialization. Without another collection, run `again = string.format("%p", "setup-only-unique-482")` on both. The continuous State allocates a fresh id. The loaded State returns first's old id.

`State::for_each_gc_root` in src/vm/inventory.rs roots literals of **all** current bundles. Only later does `sweep_bytecode_caches` drop bundles of dead chunks. This is why two collections before the save suffice. Load setup creates a new bundle with the literal. The single final load collection keeps that string alive for one extra cycle, although the setup chunk itself is discarded. `merge_setup_pointer_ids` treats `val_is_live` as proof the string survived through persistent roots. The old id is absent from the saved list, so the merge installs it without checking whether that id had been retired. This is the reverse of the documented loss of an unreachable chunk's literals. No such literal was still alive at save time.

Determine setup survivors by reachability from the final environment, anchors, permanent roots and retained code trees. Exclude literals of discarded setup runtimes before merging. A second collection is a useful diagnostic but changes GC accounting and may process additional concurrent anchor releases. Prefer classifying runtime liveness before marking their literal roots at the load boundary. Add a positive control with the setup literal held by a live setup-only closure.

## SNAP-005 - A weak string id with no strong path is lost by a save

Scope: `snapshot`.

Even without setup Lua, a dynamically built string can have a weak id with no current strong path. Render `string.format("%p", string.lower("UNIQUE-WEAK-592"))` into a global, retaining only the rendered result. Keep automatic GC disabled and save before any collection. Recompute the same lowercase string immediately on both sides. The continuous interner still has its id. `SaveBuilder::walk` omits it because the lowercase bytes are neither a saved value nor a rooted literal or permanent name. The load allocates a fresh id. This case does not need code containing the lowercase literal. The docs do acknowledge GC-dependent string identity and different collection timing, so I would treat this as a qualification to the blanket continuation claim, distinct from the resurrection above. Exact replay of such observations requires making the lifetime of string ids independent of incidental collection or defining a common collection boundary on both sides. Either change is replay-visible.

## SNAP-006 - Restore cannot return the promised array allocation failure

Scopes: `snapshot`, `tables`.

### Account from `snapshot`

**Medium, partial failure.** docs/save-state.md explicitly promises `InvalidTable` with `TableRestoreFailure::GrowthFailed` if restore cannot reserve array storage. docs/limits.md distinguishes fallible array reservations from infallible hash allocation. In src/vm/table.rs, `Table::rebuild_from_snapshot` allocates the replacement array with `Vec::with_capacity(array_slots)`. A refused allocation takes the infallible allocation failure path. No reservation here produces `TableError::GrowthFailed`. Both ordinary tables and environment tables use this implementation. The mapping in src/vm/save_state/error.rs and its conversion test cannot make that failure recoverable.

This concerns a real stored span, for instance when the decoder and decoded pair buffers have fit but the additional array does not. A huge logical length alone does not allocate that span. Use a fallible exact reservation for the replacement array before filling it, and exercise rejection at that specific site for an object and a global table. This does not imply a general recoverable-OOM contract for unrelated allocations.

### Account from `tables`

**Process failure under allocation refusal, snapshot feature.** The restore contract in docs/save-state.md explicitly says a failed array reservation during restore returns InvalidTable with TableRestoreFailure::GrowthFailed. Table::rebuild_from_snapshot in src/vm/table.rs allocates the new array with Vec::with_capacity(array_slots). This is an infallible allocation interface. An allocator returning null here takes the allocation error path, normally aborting the process. No branch of this rebuild returns TableError::GrowthFailed.

Ordinary objects in src/vm/save_state.rs and environment tables through restore_environment_table in src/vm/global_env.rs both use this routine. The error conversion exists and has a conversion test in src/vm/save_state/error.rs. It cannot catch allocation failure at this site. This requires actual stored slots and allocation pressure. A high logical length alone does not force this allocation.

Reserve the temporary array with try_reserve_exact and map failure to TableError::GrowthFailed before filling it. This retains the existing build-then-replace boundary and the requested capacity. Exercise the actual restore site with a targeted reservation failure for both an object and an environment table. This finding is limited to array backing, since the project already distinguishes hash and unrelated decoder allocations.

## SNAP-007 - Raw load setup can install the standard library with an unprotected global table

Scopes: `host-api`, `snapshot`.

### Account from `host-api`

**Contract.** State::load_state in src/vm/save_state.rs says the save alone decides whether the standard library is installed, with no override. docs/compatibility.md says getmetatable(_G) returns false and scripts cannot change that metatable. open_base explains why the protection matters for consistency between ordinary global loads and table indexing.

**Reproducer with snapshot enabled.**

```rust
let save = dellingr::State::raw().save_state().unwrap();
let mut loaded = dellingr::State::load_state(
    &save.bytes,
    Box::new(dellingr::DefaultCallbacks),
    |s| s.open_libs(),
).unwrap();
```

Run the following chunk on loaded.

```lua
local before = getmetatable(_G)
setmetatable(_G, {__index = {x = 42}})
return before, _G.x, x
```

The resulting environment has getmetatable, setmetatable and _G. The original metatable is nil, the store succeeds, and the reads give 42 and nil. No host raw metatable operation or edited save is needed.

**Why.** load_state selects builder.raw(), calls begin_load_setup and hands setup an unrestricted &mut State. open_libs_unchecked checks only in_restricted_env. Setup can bind the catalog, create all five environment objects and install the globals. GlobalEnv::restore keeps setup-only library tables. restore_environment_table appends setup-only string bindings, including _G and the functions, but unconditionally takes the saved metatable, here None. This detaches the protection table that open_base just installed. The shared string metatable remains active. The next save uses !global_env.env_tables().is_empty() and now advertises a standard environment.

There is also a function identity consequence. A raw State can register a host function under the stable id "print", install it under another global name and save it. If setup opens libraries instead of registering that host function, the saved id now resolves to the catalog print. The caller has supplied a different setup, but the stated absence of an override is exactly what would have ruled out this accidental catalog substitution.

**Repair.** Carry the required environment kind through setup and reject opening the catalog in raw load setup before binding any ids or installing anything. Keep normal State::raw().open_libs() outside setup. Check the kind again before materialization. Test an empty raw save, a raw save with a host-owned catalog spelling and standard saves with repeated open_libs. This changes which loads succeed and prevents a replay-visible change of bindings and future snapshot contents. Merely reattaching the protection table would still violate the raw-load contract.

### Account from `snapshot`

**Medium, public contract.** The rustdoc of `State::load_state` explicitly says a raw save loads into a raw State with no override. Save an empty `State::raw()`. In setup call `state.open_libs()` and propagate its result. This succeeds. The load returns a State with the libraries, and resaving changes `has_standard_environment` to true. There is a further surprise. The raw save has no global metatable, so the saved metatable wins over the protection installed by `open_base`. The setup-only string key _G is kept and points at that now unprotected table. `setmetatable(_G, {})` can succeed where standard initialization protects it.

`begin_load_setup` changes the phase, but `open_libs_unchecked` only checks restricted environments. `build_env_forward` uses the post-setup registry and `GlobalEnv::restore` retains environment tables with no saved record. Decide whether the save controls just the initial builder or the returned environment. To enforce the stated rule, reject the raw-to-standard transition during setup before binding the catalog. If the transition is intentional, specify the hybrid result, including metatable ownership, and test it.

## SNAP-008 - Structured corruption locations identify innocent records

Scope: `snapshot`.

**Low, diagnostics.** `SnapshotError::CorruptArena` documents the index as belonging to the named collection. `TableLoadLocation::EnvironmentTable` explicitly covers metatables. In src/vm/save_state/verify.rs, `validate_table_shape` passes `SaveLocation::Objects` to `validate_metatable` even for globals and library tables. A boolean metatable on globals with an empty object arena reports object arena index 0. On environment table 1 it reports object arena index 1. The test `corrupt_metatable_names_its_owner_instead_of_zero` only exercises an ordinary table. Preserve the correct owner for globals and environment tables. Distinguish an invalid referenced object from an invalid owner field.

The same function passes the owner index with the entries location for `ArrayLengthExceedsLimit`. Object 7 with zero entries then reports entry 7 of object 7. In `validate_nested_graph`, a cycle in chunks 1 and 2 with independent chunk 0 always reports `InvalidBytecode { chunk: 0, ... }`. Use an actual cycle member or a graph-level diagnostic. A typed owner plus field or element location would avoid mixing arena ids, counts and entry indices.

## SNAP-009 - The save guide says every save names every stock function

Scope: `snapshot`.

docs/save-state.md says every save names every stock function. Raw saves already contradict this. Even a standard save does not enumerate the catalog. Overwrite `math.sin` with a number before ever rendering or aliasing the function. No function token for it remains. Hidden iterator callbacks also need not occur. A missing registration fails resolution for a referenced function, while a pointer-only record can be skipped. The compatibility statement should describe those cases.

## SNAP-010 - The released fixture gate conflicts with the migration rule for new library keys

Scope: `snapshot`.

The released fixture test in tests/integration/snapshot/save_golden.rs says registration changes leave archived saves alone. Adding a new library key to an otherwise compatible build contributes it to the loaded table, so the archived payload cannot resave identically. This is a tension between the migration rule and the release gate, even when decoding succeeds. Separate a frozen-environment codec check from an explicit environment migration comparison. This is a gate design observation, not evidence that the current fixture fails.

## SNAP-011 - The save guide leaves the empty-stack precondition implicit

Scope: `snapshot`.

The quiescence check includes a nonempty host value stack and suspended environments, beyond the short "no Lua/Rust call" description. The error type and tests cover this. The save guide could make the empty-stack precondition as explicit as the empty-stack postcondition on load.
