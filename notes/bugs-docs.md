# Documentation and comments that disagree with the code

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

## DOC-001 - reference/native-calls names code that does not exist

Scope: `dispatch`.

Severity: low. Confidence: high. `AGENTS.md` calls `reference/` "durable and
binding: what it says must be true".

- `reference/native-calls.md`, "The lexical model", uses
  `with_metamethod_depth(|state| ...)` as one of its two examples of an
  attributed closure and lists it among the higher-order helpers the scenarios
  run. No function of that name exists in `src/`. Depth is now taken with
  `State::take_metamethod_unit` and returned by the caller.
- `reference/native-calls.toml`, function `lib:error`: the evidence says "the
  global error, a closure in NON_BUILTIN_GLOBALS". That constant in
  `src/lua_std/basic.rs` is a list of names, `&["error"]`. The closure is in
  `BASE_FUNCTIONS`. The evidence field is what justifies the function being a
  root, and the script does not check its text.

## DOC-002 - Comments and tests describe removed mechanisms

Scopes: `dispatch`, `cost-and-errors`, `fast-paths`; in the performance hunt, `calls`, `loop-regions`, `codegen`, `host-boundary`.

### Account from `dispatch`

Severity: cosmetic, but each states a mechanism a reader would rely on.
Confidence: high.

- `src/vm/eval_control.rs`, `State::tfor_fast_step`: "the step needs neither a
  call-site record nor a published cost batch; the dispatch arm charges an
  `ipairs` step's index advance (`Add`) through its batch". There is no batch.
  `Frame::charge_at` says so ("There is no pending batch"), and the arm calls
  `charge_fixed`, which debits the live balance.
- `src/vm/eval.rs`, `State::pop_activation`: justifies its order by "the
  record's drop (an `Arc` decrement)". `CallInfo` holds a cache key, not an
  `Arc`; the `CallInfo::code` doc says the owner was removed. The measured
  reason for keeping the release inside may still hold, but the stated cause
  does not.
- `src/vm/eval.rs`, `State::call_from_lua`: "chain charges handed to the record
  by begin_callable_call". `resolve_callable` does that.
  `src/vm/metamethod.rs`, `State::take_metamethod_unit`, likewise sends the
  reader to `begin_callable_call` for the `__call` exemption, which is in
  `resolve_callable`.
- `src/vm/registers.rs`, module header: "none of these instructions can fail
  the stack cap itself". `reg_vararg` in the same file returns
  `check_stack_space(additional)?` for an open `...`. `docs/limits.md` has the
  right statement, with open results as the exception.
- `tests/integration/runtime/frame_reservation.rs`,
  `a_handler_call_after_a_call_in_a_wide_frame_is_refused_where_it_was`: "A
  return restores only what the code after the call needs, except before an
  instruction that can open a handler window". That is the design
  `State::return_to_caller` records as built, measured and refused. A fixed
  return always resizes to the caller's frame top. The test is still a valid
  guard against bringing the design back.

### Account from `cost-and-errors`

Severity: trivial each. Confidence: high. Each asserts something the code no
longer has.

- `src/limits.rs`, module doc (rendered on docs.rs): "The existing public paths
  for its cost-batch interval and pattern-cache capacities remain as forwarding
  constants below." There is no cost-batch interval. `COST_CHECK_INTERVAL` was
  removed in 0.8.0 (CHANGELOG), and only the two pattern-cache constants
  forward.
- `src/limits.rs`, `MAX_SOURCE_BYTES`: "Matches the Lua string limit so `load`
  can compile any otherwise valid VM string." There is no Lua `load` (README,
  "Won't implement"), and `State::load` takes a compiled `Program`.
- `src/vm/eval_control.rs`, `tfor_fast_step`: the step needs no "published cost
  batch", and the arm charges the advance "through its batch". `Frame::charge_at`
  says there is no pending batch anywhere.
- `tests/fixtures/cost_golden.txt`: "spanning the 64-unit batch boundary", with
  the row name `arith_error_after_batch_flush`. The comment is outside the
  fingerprint, the row name is inside it. `mid_run_budget_reset_sees_a_flushed_meter`
  and the heading of `reentrant_opcode_accounting.rs` ("batched-cost behavior")
  are the same leftover.
- `src/compiler/parser/expr.rs`, `parse_unary`, cites `docs/budget.md`,
  "Arithmetic". The page has no such section; the text is in its introduction
  and "The event schedule".

### Account from `fast-paths`

Several explanations still describe the former accounting implementation. `tfor_fast_step` describes publishing a cost batch, and the module comment in `leaf.rs` names `State::charge` where the committed path calls `charge_cost` with an already weighted sum. The control runner's indexed-read explanation says nothing stores, although record and field stores are admitted. The actual reason number-keyed reads stay valid is that admitted stores only overwrite live string-keyed slots. The budget guide also calls the counter signed. The budget and remaining amount are signed, while `State::cost_used` is a saturating u64.

### Account from `calls` (performance hunt)

Some comments now misdescribe ownership. call_from_lua describes exiting to a driver even though eval_batched and run_frame are inlined together. pop_activation still discusses a record Arc drop although CallInfo holds a code key. The fast-step comment refers to a published cost batch, while charge_fixed now debits the State directly. These are maintenance observations, not measured costs.

### Account from `loop-regions` (performance hunt)

The control runner's introductory invariant says nothing stores. Its own record and leaf paths store live string fields. The valid argument is that those writes preserve numeric elements and protected bindings. This distinction becomes critical when adding indexed writes.

### Account from `codegen` (performance hunt)

**Stale invariant in a comment.** `LocalDecl::captured` describes a callback-write and close requirement. The later conversion to Value means it often implies neither. The parser also has a capture log by physical slot and a richer declaration-specific capture record. Using the former as the final lifetime authority is unnecessarily conservative.

### Account from `host-boundary` (performance hunt)

**Comment drift.** Besides the stack FP count, the `check_usable` commentary implies general library rechecks while `host_code_active` skips the actual register read for catalog ids. `pop_activation` commentary mentions an Arc decrement on record drop, but `CallInfo` stores a code key and the owning reference is in `Frame`. Those distinctions change where an optimization should go.

## DOC-003 - The watched-epoch and cache-differential descriptions are wrong

Scope: `dispatch`.

- `src/vm/object.rs`, `GcHeap::watched_epoch`: the field doc says the epoch
  moves "through `get_mut`, the one mutable route to an object" except for "the
  stores `watched_table_unmarked` admits". The heap has neither. They are
  `table_mut` and `edit_watched_unmarked`, and `overwrite_live_slot` and
  `overwrite_cached_slot` are further mutable routes that bump the epoch
  themselves. The behaviour is right; the invariant's stated owner is not.
- `src/vm/cache_differential.rs` opens "Paired execution with the same build,
  varying only inline-cache hits". With hits off, every library leaf also
  declines to its callback (`State::call_leaf`), as `src/vm/caches.rs` and
  `src/vm/leaf.rs` say. The comparison is stronger than its header claims, and
  a failure there is not necessarily a cache fault.

## DOC-004 - Heap comments are attached to the wrong item or state the wrong unit

Scopes: `heap`; in the performance hunt, `memory`.

### Account from `heap`

**Other stale descriptions.** The object-count doc in `src/vm/object.rs` is attached to the test-only `closure_slot_count`, which includes the sentinel and vacancies. The arena overview says one summary bit per 4096 slots. It is one summary word per 4096 slots and one bit per 64. The `GcRoot::Globals` description calls the builtin mirror a root, while `GlobalEnv::mark_reachable` correctly marks the table and checks current mirror values only in debug builds. Stale mirror values must stay out of the root set. The private anchor registry comment refers to internal Cells of `Val`, now a plain tagged u64.

### Account from `memory` (performance hunt)

**Maintenance hazards.** The description of a vacant string handle as always detected is stronger than the wrapping generation scheme guarantees. The real safety property comes from exact rooting and weak cleanup. The open-upvalue root comment in inventory.rs gives mid-capture collection as an example, but the current reg_closure deliberately preflights before capture and forbids collection through publication. Keep rooting open cells anyway. An open entry can outlive the last reachable closure and be shared by a later capture. Also, stable resident weights do not by themselves make capacity decisions invariant under a storage rewrite. Vec capacity is directly read in both table and hash accounting. Treat capacity policy as logical VM state for this work.

## DOC-005 - docs/limits.md says never silently truncated, and one limit truncates

Scope: `cost-and-errors`.

Severity: low. Confidence: high.

"Source limits" opens with "Violations are reported as errors at load time,
never silently truncated." `limits::MAX_CHUNK_NAME_BYTES` is a source-derived
limit that is applied by truncation: `finalize_at_depth` (`src/compiler.rs`)
cuts a function's diagnostic name to 4 KiB at a character boundary, with no
error. Tracebacks and `StackFrame::function_name` then carry the shortened name.
The behaviour is deliberate and harmless (the constant's own doc says "bytes
retained", and `name_limits.rs` pins it); the page's absolute is what is wrong.

The page also never mentions `MAX_CHUNK_NAME_BYTES`, `MAX_SOURCE_NAME_BYTES`
(whose violation has its own `ErrorKind`), `MAX_SAVE_IDENTIFIER_BYTES`,
`MAX_ENGINE_VERSION_BYTES` or `MAX_ENVIRONMENT_TOKEN_BYTES`, all public
constants of the module it documents.

## DOC-006 - The number rendering guides overgeneralize

Scope: `strings`.

**The number rendering guides overgeneralize.** `docs/determinism.md` and `docs/compatibility.md` attribute `%.14g` to `string.format` generally. It is the default number coercion including bare `%s`. Bare `%g` uses six significant digits, so `string.format("%g", 1234567)` gives `1.23457e+06` while bare `%s` gives `1234567`. The NaN rule means the hardware sign is ignored. Explicit flags can still produce `+nan`, uppercase conversions produce `NAN`, and `%q` emits `(0/0)`. The existing `stdlib_numeric_format` test pins these distinctions. Correct the prose without changing replay output.

## DOC-007 - Pattern depth wording is off by one

Scope: `strings`.

**Pattern depth wording is off by one if counting active calls.** `src/limits.rs` and `docs/limits.md` say reaching 200 active calls raises. The initial `match_at` has depth zero. The 199th successful nested optional enters depth 199, the 200th active invocation, and succeeds. Attempting depth 200 fails. Captures consume logical depth even where no native recursion occurs. The matcher tests `tail_transitions_do_not_consume_or_leak_match_depth` and `position_captures_consume_a_depth_level` demonstrate the intended boundary. Document a maximum of 200 logical levels including the initial one.

## DOC-008 - The cost guide undercounts its own table.concat example

Scope: `strings`.

**The cost guide undercounts its own example.** Under string costs, `docs/budget.md` says `table.concat({"x=", n})` costs 2. With a numeric local the expression pays one new table, two array elements, one rendering and one join, totalling 5. Only the call on an already built table costs 2. The basic native charges test already accounts for construction. Use a prebuilt table in the comparison or give both totals.

## DOC-009 - The exact meter has an undocumented saturation boundary

Scope: `host-api`.

The mechanics section of docs/budget.md says the meter is exact and the counter is signed. Fuel::used is a saturating u64 measurement. The finite limit and remaining observation are signed. On a count-only State, consume_cost(u64::MAX) followed by consume_cost(1) succeeds twice and reports u64::MAX. Even a finite budget of 2 admits 1 then u64::MAX, with the same saturated used value. Fuel::remaining also saturates in i64. This behavior is deliberate in the meter tests. Document it for raw host charges alongside the saturation of model arithmetic and static analysis. The admission decision in these examples is correct.

## DOC-010 - Tombstone compaction timing is conditional

Scope: `tables`.

**Tombstone timing is conditional.** The state-local growth section in docs/limits.md says the hash part compacts once dead slots reach live count. Clearing the sole key of an ordinary table leaves it rooted indefinitely through collections. Even a new insertion can drop it earlier than the stated ratio. With four inline keys, clear one and insert a different fifth key. The full inline part compacts at one dead versus three live, invalidating the deleted next control. Map insertion checks the ratio before adding, migration can compact immediately after the run, and retaining environment tables defer compaction. Document the actual triggers because they determine control validity and retained objects. The deferred behavior itself agrees with docs/determinism.md.

## DOC-011 - Sort's general and specific cost descriptions differ

Scope: `tables`.

**Sort's general and specific cost descriptions differ.** The event schedule says every library write pays TableWrite. The sort-specific rule and implementation charge TableSort up front with no additional write charge for the writeback, even through __newindex. With only TableWrite weighted, sorting a prepared two-element raw table costs zero. Clarify the exception in the general wording. The sort-specific rule is clear enough that I would keep the current charge.

## DOC-012 - docs/compatibility.md calls every unlisted difference a bug

Scope: `tooling`.

The docs/compatibility.md introduction calls every unlisted Lua difference a bug. That is broader than the project's actual defect criterion. The corpus's either-reference oracle in particular cannot establish that statement.

## DOC-013 - The invoke performance rationale is stale

Scope: `host-api`.

**The invoke performance rationale is stale.** The module introduction says every operation in the equivalent stack sequence reads the floating-point control register. push_number, to_number and pop use check_poisoned alone. call_anchor still goes through guarded. The real remaining benefits include ownership of result cleanup and placing the callee before its arguments. No performance measurement was made here.

## DOC-014 - The verifier comment omits the shared global-read cache slot

Scope: `bytecode`.

The verifier and finalizer deliberately implement independent cache allocation checks. Keep that independence. The global read exception to the verifier comment that a slot owns one site is worth spelling out. Repeated GET_GLOBALs of one literal share a slot, while each cached SET_GLOBAL gets its own. I found no cross-key alias in the admitted allocation rules.
