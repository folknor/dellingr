# Execution and interrupt defects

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

## RUN-004 - Two value captures of the closure destination disagree

Scopes: `bytecode`; in the performance hunt, `memory`.

### Account from `bytecode`

**Admitted edited snapshot only.** UpvalueDesc::Value in src/compiler.rs explicitly says that a slot equal to the CLOSURE destination is filled with the new closure itself. The implementation satisfies that rule for only the last such descriptor. Source resolution normally deduplicates a lexical name, so this does not implicate ordinary recursive local functions.

A minimal bytecode fixture can use two chunks with matching line tables, zero caches and the following contents.

| Chunk | Metadata | Instructions in order |
| --- | --- | --- |
| Parent | One local, max_stack 1, child index 0, no captures | LOAD_BOOL 0 1, CLOSURE 0 0, RETURN 0 1 |
| Child | max_stack 2, descriptors [Value(0), Value(0)] | GET_UPVAL 0 0, GET_UPVAL 1 1, RETURN 0 2 |

Supply the parent as a saved closure with no upvalues and its runtime recorded. Create the child by calling the restored parent. Both descriptors pass validate_child independently. validate_bytecode checks the two GET_UPVAL indices, and snapshot validate_closures checks already materialized closure references and arities. Nothing requires distinct Value source slots. The codec preserves both entries.

State::reg_closure allocates two separate closed cells initialized from the old true register. Each match assigns the same local variable own_cell, replacing the previous cell reference. After allocation only the last cell receives the new closure. Calling the child returns true and the child, where the descriptor contract gives the child twice. The earlier cell can also retain an otherwise dead object.

Patch every matching fresh cell after allocation, for example by walking the descriptors and corresponding capture refs when a self capture was seen. Keep the cells distinct because admitted code may write them independently. Alternatively reject repeated Value sources explicitly at admission and document the narrower accepted set. Test with a nonadjacent duplicate as well as the two-entry example and verify mutation of one cell leaves the other alone. Correcting initialization affects execution and subsequent save contents for these edited inputs.

### Account from `memory` (performance hunt)

**Likely correctness defect for admitted saved bytecode.** `UpvalueDesc::Value` in compiler.rs says a capture of the CLOSURE destination is initialized to the new closure. `verify::validate_child` checks each slot's bounds, without requiring unique Value sources. The saved nested graph uses that check. `reg_closure` allocates a distinct closed cell for each descriptor but remembers just one `own_cell`. With two Value(dst) descriptors it overwrites the first reference and patches only the last. The first still contains the previous register value and can retain its graph. A parent with a valid local register initially nil creating a child there, and a child returning both upvalues, should return the new function twice. By inspection the first result would be nil. I did not execute this case. The ordinary parser records first captures and I would not expect normal source to generate it. Add an admitted-bytecode and save/load test. Initialize all matching cells using a reserved closure ID, or patch every matching reference on the self-capture path. Do not alias the two cells since subsequent writes are permitted. Fixing results for such saves is visible to replays. Rejecting the previously admitted form would also be visible.

## RUN-005 - An ending ipairs step sometimes polls before its Add

Scopes: `fast-paths`; in the performance hunt, `calls`.

### Account from `fast-paths`

**Claim.** Under Stopping a script from the host, `docs/budget.md` says next and ipairs steps enter no callback and their terminating step does not poll. That applies only to steps completed by the fast path. Even an empty metatable is enough to change the outcome.

Use the existing host `stop` function from `tests/integration/host/interrupt.rs`, which sets the flag and returns normally.

```lua
local t = setmetatable({1}, {})
for i in ipairs(t) do stop() end
finished = true
```

Key 1 is a raw hit. At key 2, `State::ipairs_step` returns Fallback on a raw nil with **any** metatable. `instr_tfor_call_rust_fn` enters `invoke_rust_fn`, whose entry poll fails before `base_ipairs_iter` can charge its Add. The call ends interrupted and leaves `finished` unset. With plain `{1}`, the terminating step charges Add and falls through without polling, and the assignment runs. In a typed region the same fallback resumes at `TFOR_CALL`. The example deliberately uses dispatch so the trigger is deterministic.

Clarify the guide and pin both paths. The callback entry poll is required by the callback contract. A metatable with an actual index handler may run arbitrary code. Optimizing an empty metatable into the raw path would change the safepoint and error order seen today.

### Account from `calls` (performance hunt)

The generic next and ipairs fast steps intentionally have a different interrupt schedule from actual Rust callback entry. A continuing back edge polls, an exhausting step need not. This is distinct from the budget ordering issue. Adding an unconditional poll at every fast step would change interruption behavior.

## RUN-006 - Plain substring scans skip whole windows without a poll

Scope: `strings`.

**Claim.** `docs/budget.md` under stopping a script and `src/vm/interrupt.rs` promise at most one linear pass over a string per instruction or library step between polls. They list plain search candidates as safepoints. There are two distinct issues here.

**Plain skips.** In `scan_subslice` a first-byte miss across the entire `memchr` window debits the window and exits without a poll. When a first-byte hit exists, all preceding misses are debited before the poll. This distinction matters even without timing a second thread. Register a Rust replacement `stop` that triggers the State's interrupt and returns zero values. Run `return string.gsub("abbb", "a", stop)`. The missing result is padded to nil, keeping the first match. The call then searches all three remaining starts, charges three more comparisons, appends and joins the tail, and can return `"abbb", 1` with the flag still set. Changing the suffix to `"bba"` bills two misses and then raises `Interrupted`. A spent balance can instead raise the budget error during the skip.

The entry poll in `invoke_rust_fn` happened before the trigger. There is no return poll. The unit test `clipped_skip_window_keeps_the_poll_before_the_refusal` explicitly enshrines this distinction. In that test a candidate means a first-byte hit. Elsewhere the scan's cost explanation counts every possible start. If only hits are intended as safepoints, spell out the skip exception and the observable priority of refusal. A poll at the beginning of each nonempty scan window would cover the entire-miss case without returning to scalar search. Test the callback-triggered example and both clipped cases.

## RUN-007 - Work between interrupt polls exceeds the published one-pass bound

Scopes: `strings`, `host-api`, `frontend`.

### Account from `strings`

**Compilation and replacement work.** A particularly expensive counterexample is a cold `string.gmatch("", p)` with a long pattern of distinct bracket classes. `push_gmatch` compiles synchronously even though the iterator has not been stepped. `Compiler::bracket_class` scans to find the closing bracket and processes the class again, expanding ranges, then `intern_class` performs ordered tree searches for each new bitset. A sequence of distinct classes gives tree work growing with the number of classes per insertion. No interrupt reaches the compiler. The first matcher poll may be in a future call. Even an ordinary changed-last-byte `string.upper` scans for a change and then copies the whole argument. `Template::apply` on its second match can scan the full replacement to compile it and then execute every op before another poll.

All of these remain bounded by fixed limits. I found no free infinite loop escaping interruption here. The stronger latency description is inaccurate. Specify the actual batches, and for the expensive compiler and template paths consider periodic polls inside the work. A cancelled compile should publish no partial cache entry. Keep lazy syntax failures at the point reached by the matcher.

### Account from `host-api`

docs/budget.md and src/vm/interrupt.rs claim at most one linear pass per instruction or library step. In src/vm/table_ops.rs the all-number default sort copies the array, scans it with all, then walks it again to build keys before the first heap-sort poll. An all-string range also goes through a classification pass and key extraction. On completion there is a copy back to values and then a writeback to the table. A large string in print is copied to a Vec by tostring_bytes_unguarded and copied again into message with no intermediate poll. These are bounded operations. The stronger one-pass wording is false. State the actual bound as a bounded number of passes, including setup and writeback, or add polls if that granularity matters. I found no missing poll allowing a free infinite loop in the paths reviewed.

### Account from `frontend`

**Interrupt latency outside the frontend.** `docs/budget.md` and `src/vm/interrupt.rs` claim at most one linear pass over a string per instruction or library step. With a long dot-free string of hex digits after `0x`, a single `tonumber` after its admission poll scans for the exponent, validates the mantissa, then scans the same digits to accumulate and round them. Decimal validation and conversion likewise make several passes. The length bound and linear complexity hold. The single-pass claim fails. Describe the bounded linear work accurately or fuse the scans.

## RUN-008 - A string __index handler that cannot be indexed reports the depth limit

Scope: `dispatch`.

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
