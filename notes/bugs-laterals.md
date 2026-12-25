# Laterals: structural, resource and cost-model observations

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

These are what the hunters raised beside their defects and did not claim as
broken contracts.

## LAT-001 - Free small-integer arithmetic through unpack and select

Scope: `cost-and-errors`.

**Free small-integer arithmetic through `unpack` and `select`.** `unpack` is
free and does its own index arithmetic, and `select("#", ...)` is free. With
one reusable empty table `E`, `select("#", unpack(E, b, a))` is `a - b + 1`,
a vararg helper that drops its first argument gives `a - b`, and
`select("#", nil, unpack(E, 1, n))` is `n + 1`, all at zero cost for results
up to the 255-value cap. `docs/budget.md` excludes this by definition ("the
same work" is the same specified operations, not the same answer; lookup
tables compute anything for free), so it is not reported as a violation. It
is worth a conscious decision because the README gives "a free spelling of
arithmetic" as the reason `string.rep`, `byte` and `char` are absent, and
this pair is one.

## LAT-002 - A raw table.sort copies the array before its charge is admitted

Scopes: `cost-and-errors`, `tables`.

### Account from `cost-and-errors`

**Host work before the refusal in a raw `table.sort`.** At a spent budget the
call copies the whole array part and only then charges `TableSort`
(`State::table_sort`). The length is known before the copy, and the
metamethod path charges before reading. Charging first would make a refused
sort cost no host work. Observable only if the copy itself fails with
`TableGrowthFailed`, which currently wins over the budget error.

### Account from `tables`

A raw sort copies the full logical range before asking the meter to admit TableSort. On a compact snapshot with only key 100000000 live, a spent budget still permits allocation and filling of 100000000 detached values before refusal. A proxy pays before reading. A failed reservation can even win over the budget error. Check whether the charge is admissible before materializing the raw range, explicitly deciding the error precedence. For homogeneous inputs table_sort_default then builds a second full vector of keys. Building the specialized buffer directly from the window would avoid simultaneous full copies. Preserve failure-before-writeback, heap comparison order and the generic path's first error.

## LAT-003 - One storage-level operation for full and partial raw shifts

Scope: `tables`.

The strongest change is one storage-level operation for full and partially admitted raw shifts. Today the leaf computes a charge, the library independently computes a charge and simulates a clipped shift one key at a time, and storage knows how to rotate a complete shift. Only storage knows which absent keys cost no physical work, which step grows the logical array, and which downward write needs padding. Keep the handler path ordered and re-entrant. Use it as an oracle with inert handlers for successful values and failed-call charge prefixes where the same ranges are legal.

## LAT-004 - Anchor peak costs persist in every mark

Scope: `heap`.

**Anchor peak costs persist in every mark.** `Registry::mark_reachable` iterates `SlotMap::values()`. The slot map scans the historical slots, including vacancies. A host can anchor one scalar repeatedly with `anchor_at`, release all but one, and leave a tiny paced heap paying a scan of the old peak on every collection. Draining slots keeps the occupied count small, as intended, but does not shorten the scan. Consider a dense slot map for the registry. The handles still need stable keys, while marking needs only live values and has no observable traversal order. Preserve queue ownership and the one-swap drain. This is a complexity observation, with no measured speed claim.

## LAT-005 - The anchor release queue outlives its State

Scope: `heap`.

**Queue lifetime after State destruction.** Each remaining handle owns an Arc to the queue. Dropping many handles after the State dies still appends keys and can grow the queue until the last handle dies, although there is no consumer. One long-lived handle retains that buffer. A weak reference from handles with the registry as sole persistent strong owner would let drops skip the work once the State is gone. This is a retention tradeoff, not a race or a violation of the documented ability to outlive the State.

## LAT-006 - Separate the execution contracts in the numeric plan types

Scope: `fast-paths`.

`LoopOp` overloads three bytes as mirror slots, targets, record IDs and site IDs. `eval` returns the left operand for every operation its callers are supposed to intercept, including stores and branches. The runner selection and const parameters supply that proof indirectly. I found no currently misrouted operation. This is a maintenance hazard because a missing arm can silently become a copy. I would lower a shared analysis into distinct value-only, leaf and region operations, with exhaustive execution of each and explicit exits carrying the resume PC. Keep one definition of call admission, pending result delivery and prefix publication. In particular `run_region` currently resolves all callees, drops them on discovering a branching leaf, then resolves them again in the control runner. A common admitted entry could move those bindings once. No speedup is assumed.

## LAT-007 - Decoded replacement templates can expand to hundreds of megabytes

Scope: `strings`.

**Bound decoded replacement storage.** A legal 16 MiB replacement made of `%0` repeated 8,388,608 times in `string.gsub("a", "", repl)` produces just `"a"`. Every whole match is empty. The second boundary builds a vector of 8,388,608 `TemplateOp` entries. Each entry has room for a run length and a range of two machine words even when it represents one capture index. At 64 bits those three fields alone require 192 MiB across that many entries, before any enum overhead. The first interpretation has already established validity. A compact stream with byte-sized capture operands, run-length encoding of repeated references and a bounded planning threshold would avoid this expansion. Repeating an empty capture can bill its joins arithmetically. Preserve the distinction between empty and absent pieces, size error payloads, position renderings and the ordering of charges. The existing every-budget comparison is a useful starting point. Extend it with varying capture lengths on successive matches and compare raw bytes instead of `from_utf8_lossy`.

## LAT-008 - Compiled patterns store one item per literal byte

Scope: `strings`.

**Decouple pattern source length from decoded storage.** The FIFO checks `retained_bytes` only after full compilation. A 16 MiB literal pattern for `match` or `gmatch` creates 16,777,216 separate `Item` values even with one distinct byte. A `ClassId` alone is a machine word. The cache correctly bypasses an oversized program, but an iterator holds the full representation, even after exhaustion. The weak sharing map helps repeated uses of the same pattern. Distinct long patterns still expand separately. Consider literal spans, compact class indices and a separate representation for uncommon items. The existing `one_run` already defines the step bill for a run, including the failing test. Preserve that bill, the anchored and literal caret modes, lazy failures, and interruption at budget edges. Changing the persisted iterator record or dropping its string roots early would affect snapshots or identity lifetimes. A decoded representation change alone need not do either.

## LAT-009 - Six substitution loops duplicate gsub's semantics

Scope: `strings`.

**Consolidate substitution semantics.** There are six scan loops across three pattern shapes and two replacement families. The fast borrowed path and callback path have real lifetime differences. The duplicated pieces, pending runs, limit handling, cursor advancement and error ordering are the maintenance burden. Move those decisions into one resumable substitution state machine. Drive it under a single borrow for templates and suspend it at the replacement boundary for callbacks. Keep the matcher scratch out of native re-entry frames as described in `reference/native-calls.md`. A differential should compare output bytes, count, typed failure, callback effects and weighted cost at every budget. Include empty boundaries, anchored empty matches, skipped empty matches, explicit limits, interrupted callbacks and cap failures.

## LAT-010 - The base library makes avoidable stack pushes

Scope: `strings`.

**Simplify stack use in the base library.** `rawget` duplicates its key before calling `get_table_raw`, although that method replaces the top key in place. The leaf even simulates this temporary push. `raw_metafield` duplicates the metatable and pushes the event name although `State::metatable_field` already performs raw lookup without either push. The general `gmatch` step explicitly pushes an unread pattern to preserve an older refusal point. These are candidates for removing avoidable stack failures together with the corresponding simulated checks. Test the actual cap and fault injection across both calling routes. The iterator must remain rooted through result staging and commit only after all pushes succeed.

## LAT-011 - Capture mode is decided after close placement

Scopes: `frontend`, `bytecode`.

### Account from `frontend`

**Separate resolution from capture mode and close placement.** The parser logs every capture twice, decides close points using slots and log offsets, then learns which captures actually need shared cells and mutates child bytecode through Arc uniqueness. This leaves redundant CLOSE instructions, even once per iteration for a captured immutable loop variable. It also makes `operand_before` copy immutable captured locals across callbacks. A function tree with binding IDs on references, writes and scope exits could compute capture mode once after resolution, propagate required shared captures and generate children with their final descriptors. Freeze bytecode into Arcs after emission. Keep lexical global occurrence order and first-use upvalue ordering. Removing copies can change GC roots, and removing CLOSE changes instruction positions, jump distances and saved bytecode. Check those replay effects separately.

### Account from `bytecode`

The append-only capture log drives close decisions before finish_chunk converts never-written captures to Value. Consequently loops can dispatch CLOSE on every pass when all their captures were closed at creation. Repeat with a captured body local also selects the materialized-condition path instead of cond_false. A structural optimization would compute close obligations from final reference captures by declaration and scope, including break edges. Avoid changing condition lowering accidentally. Scratch writes affect GC roots and changing bytecode affects saved instructions, line tables and jump spans. This is an optimization opportunity, with no demonstrated timing claim.

## LAT-012 - The parser collects work the compiler cannot accept

Scope: `frontend`.

**Bound temporary work by what the compiler can accept.** `parse_params`, `parse_namelist` and generic for collect every name before checking an 8-bit limit. A source of roughly eight million repetitions of a one-byte name and comma can retain roughly 128 MiB of slice entries on a 64-bit host. `parse_concat` builds the entire operand vector before rejecting over 255. The template candidate accumulates all named entries even after a 256th field makes it ineligible, then reserves two more vectors sized to the full candidate before checking eligibility. Stop tracking impossible templates immediately. For required lists, track counts and first excess spans, or reject early where diagnostic ordering permits. Preserve ordinary large constructors and the existing batch flush points.

## LAT-013 - Global occurrences each own their name bytes

Scope: `frontend`.

**Share occurrence text.** Each global reference currently owns another Box of name bytes, even for repeated builtins. Resolution also searches enclosing locals and upvalues again on every free reference. Intern source identifiers once, keep compact occurrence positions and access kinds in lexical order, and expose borrowed names through a Program view. A scoped binding map with shadow restoration can remove repeated outward scans. Keep the metadata separate from saved chunks. No error in the current read/write classification or lexical ordering surfaced in this review.

## LAT-014 - Snapshots write the source name once per chunk

Scope: `frontend`.

**Snapshot size outside scope.** All children share one source-name Arc in memory. `encode_bytecode` visits every nested chunk of a reachable function and the wire encoder writes the full name per chunk. `intern_bytecode_sources` only restores sharing after decode. A reachable root with 255 empty direct children and a 256 KiB source name writes 64 MiB of identical name bytes alone. Consider a deterministic source-name table indexed by first occurrence on a future format revision. This is a space tradeoff and would change snapshot contents.

## LAT-015 - Small frontend maintenance issues

Scope: `frontend`.

**Small maintenance issues.** `parse_locals` loops backward over every new slot checking u8 addition before `add_local` checks the actual count. Index 255 fits u8 but would require 256 slots, so the former check alone is insufficient. The existing `ensure_local_capacity` expresses the whole count condition directly. `decode_string_escape` peeks ahead at numeric digits and then processes them again through `decoded_until`. A single advancing cursor could remove the second accounting path while retaining deferred closed-string errors. The fallback after the normal-exponent assertion in `scale_finite_by_power_of_two` is unreachable from the current hex parser. Its claim to be correct anyway has limits, since the second exponent clamps to 1 for very negative scales. A normal-only helper could state its actual domain.

## LAT-016 - Snapshot load repeats duplicate-key checks

Scope: `snapshot`.

The backlog says neither duplicate-key check can go. The public reason given in `KeyForm` about two ids folding to one code address is obsolete. `RustFnTable::register` creates a distinct entry per id, catalog entries have unique ids, and `alias_for_snapshot_test` is test-only. Environment tokens are inverted from a map keyed by distinct table handles with _G separate. Strings have already passed content uniqueness, object shells are distinct and numeric normalization is shared. Instead of rechecking every slot, prove the resolution maps injective once, including the disjointness of environment tables and arena objects. Retain a check for actual aliases if compatibility aliases become supported. A second ordered set of pointer id numbers in materialization also repeats a check over unchanged integers in `validate_pointer_ids`. Keep the verified set for the setup merge. These are structural optimization opportunities, with no measured speedup claimed.

## LAT-017 - Snapshot load and save repeat graph walks and copies

Scope: `snapshot`.

The bytecode verifier already produces a topological traversal to check depth and cycles, then materialization walks the same graph with a separate DFS, visiting flags, and another set of cycle and bounds diagnostics. Carry the validated order in `VerifiedSavePayload`, consume it children first and move decoded vectors into the resulting nodes. Today `build_bytecode_node` clones literal buffers, templates, descriptors and line info while the full decoded payload remains live. Similarly, `SaveBuilder::walk` clones the entire rendered-id map just to read it. These copies increase peak live storage, including for a State with many identities outside the saved graph. Preserve wire encounter order independently of construction order.

## LAT-018 - Two recipes build the same bytecode runtime

Scope: `host-api`.

**One runtime construction recipe would reduce replay drift risk.** resolve_bytecode_runtime and resolve_bytecode_runtime_no_gc in src/vm.rs independently build the same BytecodeRuntime, including numeric loop and leaf recognition under the State's costing. Keep their distinct literal allocation and rooting protocols, but construct the runtime from the finalized literals, bytecode and costing in one place. There is no observed pricing mismatch today.
