# Hunt: dispatch

Scope: canonical bytecode execution, calls, tail calls, frames, the
value-stack cap, inline caches, metamethod resolution and unwinding.

Everything here comes from reading the source. Nothing was built or run, so
the Lua and Rust cases below are traced through the code, not observed. No
memory-safety, unwinding, stack-accounting or cache-staleness defect was found.
What was found is one wrong diagnostic, one depth-limit exception to a
documented rule, one overclaim about native-stack coverage, and a set of stale
comments and reference text.

## Findings

### 1. A method call through a callable object with a Rust handler numbers its arguments wrong

Severity: low (misleading message to the script author). Confidence: high from
the trace.

Claim broken: `reference/error-reporting.md`, "Argument error names": when the
failing callback was invoked by `obj:name()`, "the display counts arguments
without the receiver and calls a bad first argument `calling 'name' on bad
self`". `ArgError::is_method_call` says the same.

What happens: for `o:m(x)` where `o.m` is a table whose `__call` is a Rust
function,

- `OP_CALL` passes the method flag to `State::call_from_lua`, which builds
  `CallShape::from_lua(true, false)`;
- `begin_call` classifies the table as `CalleeKind::Other` and calls
  `begin_callable_call`;
- `resolve_callable` returns the Rust handler, called on the window as it
  stands: `[m, o, x]`. The callable is argument 1, the receiver `o` is argument
  2, and the first argument the author wrote is argument 3;
- `begin_callable_call` passes `shape.method()` unchanged to `invoke_rust_fn`,
  so `Error::settle_method_call(true)` marks the error, and
  `ArgError::fmt` subtracts exactly one.

Case, with `f` a host function that checks argument 3 is a number:

```lua
local o = { m = setmetatable({}, { __call = f }) }
o:m("bad")
```

The message is `bad argument #2 to 'f'`; the author wrote one argument. If `f`
rejects argument 2 (the receiver `o`), it says `bad argument #1`, not `bad
self`. If it rejects argument 1 (the callable), it says `bad self`, although
`self` in the author's sense is `o`. The tail form `return o:m("bad")` takes the
same path through `tail_call_from_lua`.

Each further non-function `__call` step inserts one more value, so the error
grows by one per step. A plain `t("bad")` through `__call` also counts the
inserted callable, but the reference page makes no promise about that form.

The display knows only a boolean. What it needs is how many leading arguments
the call machinery supplied: the `__call` receivers inserted, plus one for a
method call. `resolve_callable` already counts the insertions implicitly in
`num_args`. Replacing `ArgError::method_call: bool` and the `method` parameter
of `invoke_rust_fn` by that count, and having `Display` name "self" only for
the method receiver's position, fixes both forms. The parameter is live across
native re-entry, so `native_bytes_per_level` needs a before and after.

`tests/integration/failures/diagnostic_texts.rs` covers method calls on direct
Rust functions only.

### 2. A string `__index` handler that cannot be indexed reports the depth limit, not its type error

Severity: low. Confidence: high from the trace; which of two sentences in the
doc should win is a judgement.

Claim broken: `docs/limits.md`, `MAX_METAMETHOD_DEPTH`: "A handler that can be
neither indexed nor called, on either side, reports its type error without
taking a unit, so it does so at the limit too."

What happens: `State::walk_index` takes the unit for a string handler first and
only then calls `string_index_step`. When the string metatable has no usable
`__index` (a script did `getmetatable("").__index = nil`, or the State is a
`State::raw` with no string metatable), a string can be neither indexed nor
called, so the step fails with `TypeError::TableIndex(String)`. At the limit
`take_metamethod_unit` refuses first and the error is
`MetamethodDepthExceeded`.

```lua
getmetatable("").__index = nil
local bad = setmetatable({}, { __index = "s" })
-- at any depth below the limit: attempt to index a string value
-- with the metamethod depth at MAX_METAMETHOD_DEPTH: depth exceeded
local _ = bad.x
```

`tests/integration/runtime/index_depth_routes.rs` pins the rule with
`__index = false` at depth 0 and at the limit
(`a_handler_that_cannot_be_indexed_is_a_type_error_at_any_depth`). The
`at_depth` helper there reaches the limit without native recursion and would
show this case too. The write side is consistent: `walk_newindex` rejects a
string handler before taking a unit.

The same doc paragraph also says "a function or string handler each take one
until the lookup ends", so the two sentences conflict for this one handler.
Either resolve the string metatable's `__index` before taking the unit, as the
table arm looks up `next` before taking its own, or say in the doc that a
string handler takes its unit whether or not strings can be indexed.

### 3. The native-stack inventory does not list every path, and a larger cycle than the documented maximum is likely

Severity: low (an overclaim; the thread sizes are not in danger). Confidence:
high that the path is unlisted, moderate on its size.

Claims broken:

- `docs/limits.md`, "Envelope": "the unit of coverage is the path, not the
  call site. Every path that can call back into Lua is listed, with its edges,
  in `reference/native-calls.toml`".
- `reference/native-calls.md`: "The largest recurring cycle is `callable_rust`
  in dev".
- `docs/limits.md` then derives the bound on recurring stack from "the largest
  cycle in that table".

What is actually listed: the library callback bodies are all entered through
the plain call prefix (`@rust`: `run_frame->call_from_lua->begin_call->
invoke_rust_fn`). The other ways into a Rust callback are each paired with one
or two bodies:

| Entry | Bodies run |
|---|---|
| `__call` handler (`begin_callable_call`) | `table.sort` |
| tail call (`tail_call_from_lua`) | a host function calling `State::call` |
| tail call to a `__call` handler | the same host function |
| generic `for` iterator | `ipairs`, the same host function |
| `__index`, `__newindex` handler | the same host function |

So `return table.sort(t, cmp)`, `return string.gsub(s, "%a", f)` and
`return setmetatable({2, 1}, {__call = table.sort})(cmp)` are compiled caller
paths that no scenario names. The edges are all covered, which is what
`scripts/native_calls.py` checks; the paths are not. The script cannot notice,
because an edge into `invoke_rust_fn` may be followed by an edge out of any
callback root.

This is not the "mixtures" case the doc argues away. That argument is about
different levels of one stack taking different listed paths. Here a single
level takes an unlisted one.

Estimate from the published dev table: `tail_rust` is 128 bytes above
`host_call`, `tail_callable_rust` is 192 above `tail_rust`, and
`callable_rust` is 192 above `sort_comparator`. A tail call to a callable whose
handler is `table.sort` would then be about 10,400 + 128 + 192 = 10,720 bytes,
above the 10,592 the table calls the largest. The host functions behind
`host_call` and `tail_rust` are different test callbacks, so the 128 is not
clean. In release `tail_rust` is smaller than `host_call`, so no such ordering
follows there.

At 150 levels that is about 1.6 MB of the 4 MB dev thread, so nothing
overflows. What fails is the reasoning that the measured set contains the
worst path.

Either state the coverage as it is (every edge, and every callback body under
the plain call prefix, with each other entry prefix measured on a
representative body), or generate the scenarios as entry prefix times callback
body. Every scenario step is already a string with one call in it, so a prefix
could be a transformation of the step. The cheap version is one more scenario:
the tail call to a callable `table.sort`.

### 4. Reference text that names code that does not exist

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

### 5. Comments that describe a design the code no longer has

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

## Outside the scope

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

## Checked and found sound

Listed so the next reader knows what was traced, not as proof.

- Tail calls: closing upvalues before the slide, the caller's varargs kept
  until the callee's are collected above them, chain units released before
  resolution, refusals located at the caller, results of a Rust callee landing
  in the function slot. A Rust tail callee may collect the retired caller's
  closure: nothing reads the frame's captures again, and the activation record
  keeps the bytecode's runtime entry.
- Unwinding: each frame's upvalues close before its slots go, `stack_bottom`
  is restored by whichever function moved it, and metamethod units taken by a
  resolver, a `__call` chain or an admitted record are each returned once on
  every error path read.
- The stack cap: admission's reservation plus `FRAME_HEADROOM` covers every
  window an instruction pushes (four slots for `__newindex`, three for
  `__index`, `__len` and a Lua iterator, two for a Rust iterator). Open results
  and `__call` insertion are checked before they grow the stack.
- `get_table` and `set_table`: every refusal before handler entry restores the
  operands, including a pending interrupt at a Rust handler, whose entry
  observer is marked only after the poll.
- Field, method, set-field and string-method caches: each trusted slot is
  behind a live handle compare and a version or key check. The prune interval
  is below the generation wrap.
- Inherited routes: every table a filling walk reads as a link or a miss is
  marked before the epoch is recorded. Each `TableEditor` mutation retires
  unless it is a live overwrite under a key other than `__index`. The two
  bypasses hold: the set cache is never filled for `__index`, and the cached
  global store refuses a marked table. Swapping the global table's contents
  under `with_restricted_env` retires routes through it and changes the
  version a terminal slot is checked against.
- The `no_newindex` proof: every dead-to-live write path clears it
  (`insert_hash`, `sub_dead`), and it travels with contents on a swap.
- Generic `for`: the `next` and `ipairs` fast steps match their callbacks'
  results and charges, the final `ipairs` step's `Add` included, and hand
  invalid controls and `__index` reads to the callback.
- Poisoning: a swallowed panic abandons execution before any outer frame's
  cleanup runs, and only a boundary that returns to host code turns the marker
  into an error.

The typed loop regions, the numeric leaf's body and the library leaves'
individual rules were read only where dispatch meets them.
