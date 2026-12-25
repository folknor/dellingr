# Defects found by the performance hunt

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

Defects, test gaps and hazards the performance hunters met on the way, where no
other document in `notes/` already had the mechanism. Read from the code at
52be0dd; nothing was built or run.

## BUG-002 - Load admits states and encodings the writer never produces

Scope: `snapshot`.

**Canonicality is weaker than round-trip equality on edited input.** validate_pointer_ids enforces uniqueness and the upper bound but accepts next_format_pointer_id equal to zero with no records, although State starts at one. A table with over four real hash keys and no marker can pass shape verification and become a map through with_capacity, acquiring a marker on resave. The verifier also admits unreachable records. These are examples of admitted states or encodings the writer would not normally produce, not evidence that engine-produced saves lose keys. Decide explicitly which to reject in a new format. Tightening acceptance is visible to callers loading edited saves.

## BUG-005 - The gc_churn fixtures lose their retained world after the footer

Scope: `memory`.

**Benchmark fixture surprise.** In both `bench/gc_churn.lua` and `examples/alloc/gc_churn.lua`, retained is a top-level local. Neither the surviving _bench nor its kernel captures it. It can stay stack-rooted through the standalone footer, but after the top-level call returns there is no such root in the harness's later cold/warm calls. After collection those calls measure a different live graph. The scalar and payload fixtures explicitly read retained in the kernel. Keep footer and warm interpretation separate and use a new fixture with a verified retained root for a sustained-world verdict. Also, the comment in `bench/host/many_chunks.lua` says 65,536 collections between cache prunes. The code uses 16,384. The scenario repeatedly calls explicit gc_collect after settling, so it isolates unchanged collection cost and says little about mutator barrier cost.

## BUG-006 - append_concat_value says it does not allocate on the heap

Scope: `strings`.

A small documentation smell in code: append_concat_value says it does not allocate on the heap but calls Vec::reserve. It can allocate host memory. The useful invariant is that it cannot allocate a VM object or collect. Also, a short inline string avoids a separate byte allocation, but the arena and content index can still grow. A result-buffer spare taken by a failing producer is lost. That is a possible cross-callback allocation cost after errors, low priority.
