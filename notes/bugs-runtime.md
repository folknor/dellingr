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

## RUN-007 - Work between interrupt polls exceeds the published one-pass bound

Scopes: `strings`, `host-api`, `frontend`.

### Account from `strings`

**Compilation and replacement work.** A particularly expensive counterexample is a cold `string.gmatch("", p)` with a long pattern of distinct bracket classes. `push_gmatch` compiles synchronously even though the iterator has not been stepped. `Compiler::bracket_class` scans to find the closing bracket and processes the class again, expanding ranges, then `intern_class` performs ordered tree searches for each new bitset. A sequence of distinct classes gives tree work growing with the number of classes per insertion. No interrupt reaches the compiler. The first matcher poll may be in a future call. Even an ordinary changed-last-byte `string.upper` scans for a change and then copies the whole argument. `Template::apply` on its second match can scan the full replacement to compile it and then execute every op before another poll.

All of these remain bounded by fixed limits. I found no free infinite loop escaping interruption here. The stronger latency description is inaccurate. Specify the actual batches, and for the expensive compiler and template paths consider periodic polls inside the work. A cancelled compile should publish no partial cache entry. Keep lazy syntax failures at the point reached by the matcher.

### Account from `host-api`

docs/budget.md and src/vm/interrupt.rs claim at most one linear pass per instruction or library step. In src/vm/table_ops.rs the all-number default sort copies the array, scans it with all, then walks it again to build keys before the first heap-sort poll. An all-string range also goes through a classification pass and key extraction. On completion there is a copy back to values and then a writeback to the table. A large string in print is copied to a Vec by tostring_bytes_unguarded and copied again into message with no intermediate poll. These are bounded operations. The stronger one-pass wording is false. State the actual bound as a bounded number of passes, including setup and writeback, or add polls if that granularity matters. I found no missing poll allowing a free infinite loop in the paths reviewed.

### Account from `frontend`

**Interrupt latency outside the frontend.** `docs/budget.md` and `src/vm/interrupt.rs` claim at most one linear pass over a string per instruction or library step. With a long dot-free string of hex digits after `0x`, a single `tonumber` after its admission poll scans for the exponent, validates the mantissa, then scans the same digits to accumulate and round them. Decimal validation and conversion likewise make several passes. The length bound and linear complexity hold. The single-pass claim fails. Describe the bounded linear work accurately or fuse the scans.
