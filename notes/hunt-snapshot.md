# Snapshot investigation

This is a static review. I did not run the VM, tests, benchmarks or generators. The examples below are reproduction recipes derived from the code. The first four findings use ordinary engine saves, identical host actions where relevant, and no malformed bytecode. In the identity examples, use a fresh standard State and set `gc_set_threshold(usize::MAX)` on both sides (in setup on load) to exclude automatic collection timing. Finish calls with an empty host stack. Compare the continuing State against a load of its bytes in the same process.

## 1. Reusing a Program splits one bytecode tree into two after load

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

## 2. Reopening libraries loses the evidence needed to suppress setup additions

**High.** docs/save-state.md promises that setup replaying initialization preserves sealed pins, compaction and later bytes. It also specifies that a replaced library becomes an ordinary table. These promises conflict under the current merge.

1. Initialize a standard State with `math.host_field = 123`, then seal. Use that same initializer for load setup.
2. During the State's lifetime call `open_libs()` again. The new math table has no host_field. Check `math.host_field == nil`. Save.
3. Load with the original initializer. The loaded math table contains 123. Its pin list now also includes host_field. The immediate resave differs. Keep `old_math = math` before reopening for a variant where the old table correctly survives with the field but the fresh table incorrectly gains it too.

`open_math` allocates a new table. `capture_env_tables` and `GlobalEnv::adopt_env_tables` retire the old object and pin just the fresh table's keys when sealed. `encode_env_tables` writes the new object under the same role token. `restore_environment_table` sees neither a slot nor a pin for host_field, so it appends the setup value and pins the key. Each local merge follows the documented rule. The save has lost the distinction between a genuinely new setup field and one deliberately removed by replacing the entire table. Reopening before a save while still unsealed has the same issue with no pins at all.

Preserve initialization history by environment role independently of current table object lifetime. For sealed replacements, carry forward the suppression set even when the old table becomes ordinary. For unsealed replacements, preserving both exact slots and suppression requires separate data or an explicit change to the setup contract. Adding physical tombstones would itself change iteration controls and compaction. Test repeated reopen, deleted fields, a surviving alias, a genuine new setup key and a second round trip.

## 3. Identical setup can consume an extra rendered identity immediately

**High.** docs/save-state.md under Load and the comment on `merge_setup_pointer_ids` claim that a conflict with a saved id can only arise when setup differs. This fails when the host anchors an object that is also in the saved graph.

Use the same initialization twice. Execute `t = {}  first = tostring(t)`, get global t and anchor it, keeping the Anchor alive externally. Save immediately on the original. Load with exactly that setup, retaining the new Anchor too. The continuous State has one table, rendered as id 1, with next id 2. The loaded State has two tables. The saved global t gets id 1. The setup table loses its global slot but survives the final collection through the setup anchor. Its setup id 1 collides, so the merge gives it 2 and advances the counter to 3. The immediate resave has a different counter even though the anchor-only table is omitted. `tostring({})` now differs without either host ever pushing the anchor again. Releasing the anchor after load cannot undo the counter change.

This does not require serialization of the original anchor. Both anchors were separately acquired as documented. The issue is the unconditional replay claim combined with preserving both objects and assigning them distinct ids. The existing `replaying_setup_keeps_its_anchored_identities` exercises an anchor-only table, disjoint from the saved graph. Also test a setup anchor to a container whose child is the rendered global.

For hosts that need aliases into the saved graph, separate registration from a post-restore binding phase so the host can acquire the actual restored t. Document the disjointness condition on pre-restore identities if this merge remains. Inferring aliasing by id alone would merge unrelated objects under changed setup. Delaying rekeying until first use would avoid perturbing the counter for unused setup objects but would still fail to recover aliasing.

## 4. Replayed setup can resurrect a collected string id

**High.** docs/determinism.md excludes id reuse except under different setup. Here the setup is identical and the original string has already been collected before the save.

Run the following once as initialization, with no retained Lua function or anchor:

```lua
first = string.format("%p", "setup-only-unique-482")
```

Collect twice explicitly on the original, then save. The global first contains only the rendered text. The literal itself is gone. Load with the same initialization. Without another collection, run `again = string.format("%p", "setup-only-unique-482")` on both. The continuous State allocates a fresh id. The loaded State returns first's old id.

`State::for_each_gc_root` in src/vm/inventory.rs roots literals of **all** current bundles. Only later does `sweep_bytecode_caches` drop bundles of dead chunks. This is why two collections before the save suffice. Load setup creates a new bundle with the literal. The single final load collection keeps that string alive for one extra cycle, although the setup chunk itself is discarded. `merge_setup_pointer_ids` treats `val_is_live` as proof the string survived through persistent roots. The old id is absent from the saved list, so the merge installs it without checking whether that id had been retired. This is the reverse of the documented loss of an unreachable chunk's literals. No such literal was still alive at save time.

Determine setup survivors by reachability from the final environment, anchors, permanent roots and retained code trees. Exclude literals of discarded setup runtimes before merging. A second collection is a useful diagnostic but changes GC accounting and may process additional concurrent anchor releases. Prefer classifying runtime liveness before marking their literal roots at the load boundary. Add a positive control with the setup literal held by a live setup-only closure.

### Related limit on the general byte-stability claim

Even without setup Lua, a dynamically built string can have a weak id with no current strong path. Render `string.format("%p", string.lower("UNIQUE-WEAK-592"))` into a global, retaining only the rendered result. Keep automatic GC disabled and save before any collection. Recompute the same lowercase string immediately on both sides. The continuous interner still has its id. `SaveBuilder::walk` omits it because the lowercase bytes are neither a saved value nor a rooted literal or permanent name. The load allocates a fresh id. This case does not need code containing the lowercase literal. The docs do acknowledge GC-dependent string identity and different collection timing, so I would treat this as a qualification to the blanket continuation claim, distinct from the resurrection above. Exact replay of such observations requires making the lifetime of string ids independent of incidental collection or defining a common collection boundary on both sides. Either change is replay-visible.

## 5. Restoration cannot return the promised array allocation failure

**Medium, partial failure.** docs/save-state.md explicitly promises `InvalidTable` with `TableRestoreFailure::GrowthFailed` if restore cannot reserve array storage. docs/limits.md distinguishes fallible array reservations from infallible hash allocation. In src/vm/table.rs, `Table::rebuild_from_snapshot` allocates the replacement array with `Vec::with_capacity(array_slots)`. A refused allocation takes the infallible allocation failure path. No reservation here produces `TableError::GrowthFailed`. Both ordinary tables and environment tables use this implementation. The mapping in src/vm/save_state/error.rs and its conversion test cannot make that failure recoverable.

This concerns a real stored span, for instance when the decoder and decoded pair buffers have fit but the additional array does not. A huge logical length alone does not allocate that span. Use a fallible exact reservation for the replacement array before filling it, and exercise rejection at that specific site for an object and a global table. This does not imply a general recoverable-OOM contract for unrelated allocations.

## 6. Raw load setup can override the environment selected by the save

**Medium, public contract.** The rustdoc of `State::load_state` explicitly says a raw save loads into a raw State with no override. Save an empty `State::raw()`. In setup call `state.open_libs()` and propagate its result. This succeeds. The load returns a State with the libraries, and resaving changes `has_standard_environment` to true. There is a further surprise. The raw save has no global metatable, so the saved metatable wins over the protection installed by `open_base`. The setup-only string key _G is kept and points at that now unprotected table. `setmetatable(_G, {})` can succeed where standard initialization protects it.

`begin_load_setup` changes the phase, but `open_libs_unchecked` only checks restricted environments. `build_env_forward` uses the post-setup registry and `GlobalEnv::restore` retains environment tables with no saved record. Decide whether the save controls just the initial builder or the returned environment. To enforce the stated rule, reject the raw-to-standard transition during setup before binding the catalog. If the transition is intentional, specify the hybrid result, including metatable ownership, and test it.

## 7. Some structured corruption locations identify innocent records

**Low, diagnostics.** `SnapshotError::CorruptArena` documents the index as belonging to the named collection. `TableLoadLocation::EnvironmentTable` explicitly covers metatables. In src/vm/save_state/verify.rs, `validate_table_shape` passes `SaveLocation::Objects` to `validate_metatable` even for globals and library tables. A boolean metatable on globals with an empty object arena reports object arena index 0. On environment table 1 it reports object arena index 1. The test `corrupt_metatable_names_its_owner_instead_of_zero` only exercises an ordinary table. Preserve the correct owner for globals and environment tables. Distinguish an invalid referenced object from an invalid owner field.

The same function passes the owner index with the entries location for `ArrayLengthExceedsLimit`. Object 7 with zero entries then reports entry 7 of object 7. In `validate_nested_graph`, a cycle in chunks 1 and 2 with independent chunk 0 always reports `InvalidBytecode { chunk: 0, ... }`. Use an actual cycle member or a graph-level diagnostic. A typed owner plus field or element location would avoid mixing arena ids, counts and entry indices.

## Outside scope - math argument failures debit the saved meter

**Cost contract.** docs/budget.md under the math library says arguments are validated first and argument errors cost nothing. In src/lua_std/math.rs, `math.sin` charges MathSin before checking argument 1, `math.atan2` charges before checking either argument and `math.random` charges before checking arity, integer conversion or range. The same ordering occurs throughout the fixed-price callbacks. `math.sin(nil)` with a positive MathSin price debits that price on error. With an already exhausted budget it can report budget exhaustion instead of the argument error. `leaf_number` declines invalid arguments and falls back to the callback, so direct Lua dispatch does not repair it. A subsequent save faithfully records the unexpected use. No RNG draw is needed for the `math.random(0)` case.

Validate before admitting the charge, keeping the charge before a draw or other effect. Cover both host and Lua dispatch, a positive custom weight, an exhausted budget, and the cost after unwinding. The native charge goldens use successful calls. Changing failed-call cost or error precedence is replay-visible and needs cost-model review.

## Other observations and structural opportunities

- docs/save-state.md says every save names every stock function. Raw saves already contradict this. Even a standard save does not enumerate the catalog. Overwrite `math.sin` with a number before ever rendering or aliasing the function. No function token for it remains. Hidden iterator callbacks also need not occur. A missing registration fails resolution for a referenced function, while a pointer-only record can be skipped. The compatibility statement should describe those cases.
- The released fixture test in tests/integration/snapshot/save_golden.rs says registration changes leave archived saves alone. Adding a new library key to an otherwise compatible build contributes it to the loaded table, so the archived payload cannot resave identically. This is a tension between the migration rule and the release gate, even when decoding succeeds. Separate a frozen-environment codec check from an explicit environment migration comparison. This is a gate design observation, not evidence that the current fixture fails.
- The backlog says neither duplicate-key check can go. The public reason given in `KeyForm` about two ids folding to one code address is obsolete. `RustFnTable::register` creates a distinct entry per id, catalog entries have unique ids, and `alias_for_snapshot_test` is test-only. Environment tokens are inverted from a map keyed by distinct table handles with _G separate. Strings have already passed content uniqueness, object shells are distinct and numeric normalization is shared. Instead of rechecking every slot, prove the resolution maps injective once, including the disjointness of environment tables and arena objects. Retain a check for actual aliases if compatibility aliases become supported. A second ordered set of pointer id numbers in materialization also repeats a check over unchanged integers in `validate_pointer_ids`. Keep the verified set for the setup merge. These are structural optimization opportunities, with no measured speedup claimed.
- The bytecode verifier already produces a topological traversal to check depth and cycles, then materialization walks the same graph with a separate DFS, visiting flags, and another set of cycle and bounds diagnostics. Carry the validated order in `VerifiedSavePayload`, consume it children first and move decoded vectors into the resulting nodes. Today `build_bytecode_node` clones literal buffers, templates, descriptors and line info while the full decoded payload remains live. Similarly, `SaveBuilder::walk` clones the entire rendered-id map just to read it. These copies increase peak live storage, including for a State with many identities outside the saved graph. Preserve wire encounter order independently of construction order.
- The quiescence check includes a nonempty host value stack and suspended environments, beyond the short "no Lua/Rust call" description. The error type and tests cover this. The save guide could make the empty-stack precondition as explicit as the empty-stack postcondition on load.

## Checks that did not yield a separate defect

I found no additional discrepancy in the SplitMix64 state word, metered and off counter restoration, setup's temporary budget replacement, little-endian version checks, length-prefix reservation cap, closed upvalue sharing, or gmatch position and resumed bounds. The save walker assigns object ids before expanding children, and the load allocates shells before resolving graph edges. Registration conflicts are checked before catalog binding. The final collection runs after installing saved roots and clearing setup stack values. The identity issues above concern which values that collection retains and how the merge interprets them. Concurrent anchor drops and interrupt timing are explicitly identified as host inputs in docs/determinism.md. I found no separate concurrency defect in those paths. The all-or-nothing load guarantee covers publication of the new State. Setup can still produce external host effects before a later resolution failure.
