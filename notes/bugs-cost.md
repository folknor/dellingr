# Cost accounting defects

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

## COST-003 - Raw library writes charge an unattempted suffix on an ordinary error

Scopes: `tables`, `fast-paths`.

### Account from `tables`

**Replay-visible cost defect.** The event schedule and native charges in docs/budget.md price one TableWrite per copy or shift write, in order. They name interrupted raw move as a special case for prepayment. Ordinary growth and stack failures are reproducible without interruption. The problem is charging later events after the first failing event, even allowing a charge for the failing write itself.

Let M be MAX_ARRAY_LEN, 9007199254740990 on 64-bit. Use the same one-slot shape as above at M, as in the existing length_limit_refuses_append_insert_and_migration unit test. Prepare inputs separately, including M+1 as the literal 9007199254740991, and measure only the call with default weights and no budget.

- `table.insert(t, M, false)` pays two writes. The first shift tries to store t[M] at M+1 and fails the logical growth check. The final store at M is unreachable. With a metatable containing only `__index = {}` installed beforehand, the very same live source and raw destination give the same TableGrowthFailed and unchanged contents for one write. No handler runs. At position 1 the discrepancy grows to M+1 versus one attempted write on the raw path, though such a long shift would separately trip the metamethod distance limit.
- With `s = {true, true}` and destination t as above, `table.move(s, 1, 2, M+1, t)` pays two writes before the first fails. Both destination keys are exactly representable, including M+2. Give s only `__index = {}` and it pays one. Again no handler runs. Longer examples can start at a lower logical cap on 32-bit or use a refused gap allocation.
- No snapshot or large table is needed for the stack case. From Rust leave MAX_STACK_SIZE - 5 filler slots, then push the move function and its four arguments t, 1, 100, 101. State::call with four arguments removes the Rust callee, leaving one slot free. The raw loop debits 100, then move_element pushes the destination key and fails pushing the source key. Zero reads or writes happened. With the same inert metatable the failure costs zero. With a finite positive budget smaller than 100 the raw path loses the entire admitted prefix. The source read precedes the write charge on the handler path.

The sites are leaf_insert and leaf_remove in src/vm/leaf.rs, the raw shift callbacks and raw move in src/lua_std/table.rs, and the fallible storage and stack operations below them. Fuel::charge_run computes the prefix accurately for a run of consecutive charges. It cannot know a later operation between charges can fail. The raw remove path also debits all writes before its fallible downward reservation. The existing table_budget_regressions tests cover budget clipping on moves that otherwise succeed.

**Fix direction.** Separate finding the affordable prefix from debiting it. Use the meter's existing admission calculation. Bulk debit only runs proven to reach every charged event. For a raw move, check the scratch slots before charging a copy and settle the attempted prefix on growth failure. Preserve the documented interrupted-move behavior explicitly. For shifts, share one plan across leaves and callbacks that identifies the first fallible destination, reserves for the actual span and accounts for the write reached on refusal. Test remaining budget, cost_used, failure kind and contents across both spellings, including a non-unit weight. This changes failed-call counters and possibly later budget outcomes.

### Account from `fast-paths`

Raw positional insert prepays the shift even when growth fails on the first write. With the maximum-length table above, inserting at M - 1 costs three writes with room, then `append_growth` fails before any move. With room for two writes, the callback prepays two, then the first `raw_sequence_move` fails growing key M + 1. A hand-written shift would charge only its first attempted store. Both leaf and callback share the full-payment behavior. I classify this as a surprising failure policy because the guide explicitly covers budget clipping and allows paid work without a retained result, but does not spell out prepayment on a storage refusal. Pin the error, unchanged table and meter before changing that policy.

## COST-007 - table.concat renders a numeric separator before checking its indices

Scope: `strings`, `tables`.

`table.concat` renders, and charges for, a number given as the separator before it validates the optional start and end indices. An invalid index then fails a call that has already paid a `NumberToText`, and at a spent budget the call reports exhaustion instead of the bad argument. The math functions, `rawset` and the pattern functions validate first. Found while those were being fixed.

## COST-005 - The analysis caveat leaves out charges dispatch makes itself

Scope: `cost-and-errors`.

Severity: low. Confidence: high on the omission; whether it misleads is a
judgement.

`CostAnalysis::caveat` promises "the standard explanation of the limits of this
static estimate" and `docs/budget.md` says it is "the same user-facing
explanation". It gives three reasons an estimate differs from a run: each
opcode counts once, loops and branches count once, and native library charges
are excluded because the callees of call opcodes are not inspected.

`docs/budget.md`, "Static analysis", names more, and they are not library
charges and involve no call opcode:

- a `..` pays one `NumberToText` per number operand at runtime, which the
  analysis drops. `local n = 5 return "x=" .. n` has no loop, branch or call;
  the estimate is 1 and the run costs 2. By the caveat's wording it should
  match;
- the `ipairs` step's `Add`, charged at `TFOR_CALL`, which the analysis does
  not count;
- an open `SET_LIST` counts zero elements.

The caveat's closing "It is not a runtime-cost bound" is correct, so this is an
incomplete explanation and not a false number. It is the text the CLI prints
and hosts are told to show, so it should name the conversions.

## COST-006 - ScopeCost::units documents fewer opcodes than it counts

Scopes: `cost-and-errors`, `bytecode`; in the performance hunt, `codegen`.

### Account from `cost-and-errors`

Severity: low, public documentation. Confidence: high.

The doc in `src/cost_analysis.rs` lists what makes units: "one per arithmetic,
negation, table-creation or table-write opcode, and the encoded element count
of each closed `SET_LIST`". Since cost model 9 it also counts:

- `CONCAT`, as operand count minus one `Join`s (`Instr::static_units`,
  `OpcodeCharge::PerJoin`);
- `FOR_LOOP`, as one `Add`. It is an arithmetic event but not an arithmetic
  opcode, so `units(Charge::Add)` for `for i = 1, 3 do end` is 1 where the doc
  leads a reader to expect 0.

"Library charges are always zero" is also misleading now that library calls
make `Add`, `Join` and `TableWrite`: the per-charge count is nonzero, it just
excludes the library's share.

### Account from `bytecode`

ScopeCost::units in src/cost_analysis.rs omits CONCAT from its enumeration, and the overflow argument in analyze_chunk lists only unit events and SET_LIST. A three-string concat contributes two Join units. The implementation and docs/budget.md agree. Include joins in the API description and proof, using the source operator count. The CLI caveat also leaves the open SET_LIST and runtime number conversion exceptions implicit. This last point is a clarity opportunity.

### Account from `codegen` (performance hunt)

**A documentation mismatch in code.** The prose on `ScopeCost::units` omits CONCAT joins even though `Instr::static_units` counts them. `instr_tfor_call` and CALL also have different static treatment by design. The actual charge declarations and analyzer should be the oracle.
