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

## LAT-004 - Anchor peak costs persist in every mark

Scopes: `heap`; in the performance hunt, `memory`.

### Account from `heap`

**Anchor peak costs persist in every mark.** `Registry::mark_reachable` iterates `SlotMap::values()`. The slot map scans the historical slots, including vacancies. A host can anchor one scalar repeatedly with `anchor_at`, release all but one, and leave a tiny paced heap paying a scan of the old peak on every collection. Draining slots keeps the occupied count small, as intended, but does not shorten the scan. Consider a dense slot map for the registry. The handles still need stable keys, while marking needs only live values and has no observable traversal order. Preserve queue ownership and the one-swap drain. This is a complexity observation, with no measured speed claim.

### Account from `memory` (performance hunt)

**Large sparse registries.** `Registry` still uses SlotMap and scans values at root enumeration. A peak of anchors can leave a large walk for a small live set. Dense storage or incremental root membership on actual insert/remove/drain solves that. Keep the queue's synchronization contract. A single lock and buffer swap per collection is unlikely to dominate a large graph trace. The same distinction applies to Arc traffic on closures versus occasional registry handles.

## LAT-005 - The anchor release queue outlives its State

Scope: `heap`.

**Queue lifetime after State destruction.** Each remaining handle owns an Arc to the queue. Dropping many handles after the State dies still appends keys and can grow the queue until the last handle dies, although there is no consumer. One long-lived handle retains that buffer. A weak reference from handles with the registry as sole persistent strong owner would let drops skip the work once the State is gone. This is a retention tradeoff, not a race or a violation of the documented ability to outlive the State.

## LAT-006 - Separate the execution contracts in the numeric plan types

Scopes: `fast-paths`; in the performance hunt, `loop-regions`.

### Account from `fast-paths`

`LoopOp` overloads three bytes as mirror slots, targets, record IDs and site IDs. `eval` returns the left operand for every operation its callers are supposed to intercept, including stores and branches. The runner selection and const parameters supply that proof indirectly. I found no currently misrouted operation. This is a maintenance hazard because a missing arm can silently become a copy. I would lower a shared analysis into distinct value-only, leaf and region operations, with exhaustive execution of each and explicit exits carrying the resume PC. Keep one definition of call admission, pending result delivery and prefix publication. In particular `run_region` currently resolves all callees, drops them on discovering a branching leaf, then resolves them again in the control runner. A common admitted entry could move those bindings once. No speedup is assumed.

### Account from `loop-regions` (performance hunt)

eval treats every non-arithmetic variant as a copy. The runner relies on shape flags and match guards to ensure only Copy reaches that fallback. A future misclassification could silently compute a value. Give pure operations a distinct representation or make impossible operations fail at plan construction with an exhaustive check.

## LAT-010 - The base library makes avoidable stack pushes

Scope: `strings`.

**Simplify stack use in the base library.** `rawget` duplicates its key before calling `get_table_raw`, although that method replaces the top key in place. The leaf even simulates this temporary push. `raw_metafield` duplicates the metatable and pushes the event name although `State::metatable_field` already performs raw lookup without either push. The general `gmatch` step explicitly pushes an unread pattern to preserve an older refusal point. These are candidates for removing avoidable stack failures together with the corresponding simulated checks. Test the actual cap and fault injection across both calling routes. The iterator must remain rooted through result staging and commit only after all pushes succeed.

## LAT-012 - The parser collects work the compiler cannot accept

Scopes: `frontend`; in the performance hunt, `startup`.

### Account from `frontend`

**Bound temporary work by what the compiler can accept.** `parse_params`, `parse_namelist` and generic for collect every name before checking an 8-bit limit. A source of roughly eight million repetitions of a one-byte name and comma can retain roughly 128 MiB of slice entries on a 64-bit host. `parse_concat` builds the entire operand vector before rejecting over 255. The template candidate accumulates all named entries even after a 256th field makes it ineligible, then reserves two more vectors sized to the full candidate before checking eligibility. Stop tracking impossible templates immediately. For required lists, track counts and first excess spans, or reject early where diagnostic ordering permits. Preserve ordinary large constructors and the existing batch flush points.

### Account from `startup` (performance hunt)

**Oversized table template candidates.** `TableTemplateCandidate::push` keeps a second list of every named key and item index even after 255 fields guarantee fallback, with a saturating field count. `try_use_table_template` then reserves two vectors at the full candidate length and checks uniqueness by repeated `contains` before failing. This is unbounded temporary storage relative to the template limit, even with repeated keys. The duplicate checks themselves are bounded by 255. Stop tracking at the first impossible size, duplicate or exhausted template pool, without changing the point where nested constructors get IDs. For a pure named list, item order already is entry order. Eliminate the field-index vector and derive keys from items at close. Keep ordinary presizing and flush order. Similarly, `parse_concat` can stop retaining operands past the limit while still parsing to the current error point, and overlong name lists can count excess names. Failing earlier changes which error wins.

## LAT-014 - Snapshots write the source name once per chunk

Scope: `frontend`.

**Snapshot size outside scope.** All children share one source-name Arc in memory. `encode_bytecode` visits every nested chunk of a reachable function and the wire encoder writes the full name per chunk. `intern_bytecode_sources` only restores sharing after decode. A reachable root with 255 empty direct children and a 256 KiB source name writes 64 MiB of identical name bytes alone. Consider a deterministic source-name table indexed by first occurrence on a future format revision. This is a space tradeoff and would change snapshot contents.

## LAT-015 - Small frontend maintenance issues

Scope: `frontend`.

**Small maintenance issues.** `parse_locals` loops backward over every new slot checking u8 addition before `add_local` checks the actual count. Index 255 fits u8 but would require 256 slots, so the former check alone is insufficient. The existing `ensure_local_capacity` expresses the whole count condition directly. `decode_string_escape` peeks ahead at numeric digits and then processes them again through `decoded_until`. A single advancing cursor could remove the second accounting path while retaining deferred closed-string errors. The fallback after the normal-exponent assertion in `scale_finite_by_power_of_two` is unreachable from the current hex parser. Its claim to be correct anyway has limits, since the second exponent clamps to 1 for very negative scales. A normal-only helper could state its actual domain.

## LAT-019 - The shared math evaluation has not been measured

Scope: `math`, `fast-paths`.

The math library's callbacks and its library leaves now share one validate, price and evaluate definition (`Operation::evaluate` in `src/lua_std/math.rs`). Each leaf used to be a direct, force-inlined call; it now goes through a second dispatch, and through a function pointer for the one-argument functions. Two readers flagged this as a possible slowdown and neither measured it. A matched A/B between the commit that introduced the shared definition and its parent, on a registered workload heavy in `math.floor` or `math.sqrt` and with `--meter finite` as well, settles it. If it costs, keep the one definition and make the leaf resolve its operation at compile time.

## LAT-018 - Two recipes build the same bytecode runtime

Scope: `host-api`.

**One runtime construction recipe would reduce replay drift risk.** resolve_bytecode_runtime and resolve_bytecode_runtime_no_gc in src/vm.rs independently build the same BytecodeRuntime, including numeric loop and leaf recognition under the State's costing. Keep their distinct literal allocation and rooting protocols, but construct the runtime from the finalized literals, bytecode and costing in one place. There is no observed pricing mismatch today.
