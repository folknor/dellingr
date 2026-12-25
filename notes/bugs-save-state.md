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

## SNAP-003 - Identical setup can consume an extra rendered identity

Scope: `snapshot`.

**High.** docs/save-state.md under Load and the comment on `merge_setup_pointer_ids` claim that a conflict with a saved id can only arise when setup differs. This fails when the host anchors an object that is also in the saved graph.

Use the same initialization twice. Execute `t = {}  first = tostring(t)`, get global t and anchor it, keeping the Anchor alive externally. Save immediately on the original. Load with exactly that setup, retaining the new Anchor too. The continuous State has one table, rendered as id 1, with next id 2. The loaded State has two tables. The saved global t gets id 1. The setup table loses its global slot but survives the final collection through the setup anchor. Its setup id 1 collides, so the merge gives it 2 and advances the counter to 3. The immediate resave has a different counter even though the anchor-only table is omitted. `tostring({})` now differs without either host ever pushing the anchor again. Releasing the anchor after load cannot undo the counter change.

This does not require serialization of the original anchor. Both anchors were separately acquired as documented. The issue is the unconditional replay claim combined with preserving both objects and assigning them distinct ids. The existing `replaying_setup_keeps_its_anchored_identities` exercises an anchor-only table, disjoint from the saved graph. Also test a setup anchor to a container whose child is the rendered global.

For hosts that need aliases into the saved graph, separate registration from a post-restore binding phase so the host can acquire the actual restored t. Document the disjointness condition on pre-restore identities if this merge remains. Inferring aliasing by id alone would merge unrelated objects under changed setup. Delaying rekeying until first use would avoid perturbing the counter for unused setup objects but would still fail to recover aliasing.

## SNAP-010 - The released fixture gate conflicts with the migration rule for new library keys

Scope: `snapshot`.

The released fixture test in tests/integration/snapshot/save_golden.rs says registration changes leave archived saves alone. Adding a new library key to an otherwise compatible build contributes it to the loaded table, so the archived payload cannot resave identically. This is a tension between the migration rule and the release gate, even when decoding succeeds. Separate a frozen-environment codec check from an explicit environment migration comparison. This is a gate design observation, not evidence that the current fixture fails.
