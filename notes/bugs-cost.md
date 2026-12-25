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

## COST-001 - Math functions charge before validating their arguments

Scopes: `math`, `cost-and-errors`, `fast-paths`, `snapshot`.

### Account from `math`

**High priority, observable today.** The Math library paragraph in "Native charges" in `docs/budget.md` explicitly promises validation first and no cost for an argument error. In `src/lua_std/math.rs`, every fixed-price entry in `MATH_FUNCTIONS` begins with `state.charge(Charge::Math..., 1)?`. The type, optional argument, arity, integer and interval checks all follow it. This affects acos, asin, atan, atan2, ceil, cos, deg, exp, floor, fmod, log, modf, rad, random, sin, sqrt and tan. The three special cases abs, min and max do validate without spending on an invalid call.

Each of these chunks isolates the problem. Run each separately on a fresh metered State and inspect the delta across the call, including on error.

```lua
return math.sin(nil)
return math.atan2(1)
return math.log(2, false)
return math.random(1.5)
return math.random(0)
return math.random(3, 1)
return math.random(1, 2, 3)
```

With default weights and available fuel, each fails after spending one unit instead of zero. With a spent budget and positive weight, the debit fails before the validator can report the bad argument, empty range or arity. For example, the explicitly documented empty-interval error for `math.random(0)` becomes a budget error. With a custom weight the entire weight is at stake, even if it crosses the budget. The random calls do leave the RNG alone. Numeric domain results such as the NaN from `math.sqrt(-1)` are successful computations and should still be charged.

The apparent validation in `src/vm/leaf.rs` does not protect the contract. `leaf_number`, `leaf_modf` and `leaf_random` return `Ok(None)` on an argument they cannot accept. Both normal and tail calls in `src/vm/eval.rs` then run the callback. Direct host calls also reach the callback. `State::charge` debits the live balance and error unwinding keeps admitted charges. The host can observe the counter, reuse the State or save the resulting balance. This affects subsequent work even though Lua cannot catch the error.

The leaf differential cases already contain several good invalid probes, but both arms execute the same faulty callback. The versioned native probes in `tests/fixtures/cost_golden.txt` cover valid calls. Add independent expectations for cost, error kind and unchanged stream at positive and spent budgets, including a custom weight, normal and tail calls, and a host call. Include a valid call afterwards to establish remaining fuel.

**Recommended change.** Give each math operation one definition of argument decoding, price and evaluation shared by both entry paths. Decode into validated operands, including a validated range or no-argument draw for random. Only after successful decoding admit the price, then compute or draw. Keep the callback entry interrupt poll and the established stack checks. A fast path can still decline to the diagnostic path. Avoid maintaining two independently ordered implementations of the same operation. Changing failed-call accounting or admission is replay-visible and falls under the cost model version and changelog rules in `docs/budget.md`.

### Account from `cost-and-errors`

Severity: medium. Confidence: high (code against an explicit sentence).

Claim broken: `docs/budget.md`, "Native charges", math library: every math
function but `abs`, `min` and `max` "charges its own published unit per call.
Its arguments are validated first, so an argument error costs nothing."

Code: every one of those callbacks in `src/lua_std/math.rs` does the reverse.
`state.charge(Charge::MathX, 1)?` is the first statement, and the argument
check follows it (`math.sin`, `cos`, `atan2`, `sqrt`, `floor`, `ceil`,
`random`, `tan`, `acos`, `asin`, `atan`, `deg`, `rad`, `exp`, `log`, `fmod`,
`modf`). The library leaves do not hide it: a leaf with an ill-typed argument
declines before any side effect (`State::call_leaf`, `src/vm/leaf.rs`), and the
callback then runs with "whatever charge it makes first", as that module's own
comment puts it.

Two consequences, the second worse than the first:

- `math.sin("x")`, `math.floor()`, `math.random(2, 1)` and `math.random(1, 2, 3)`
  leave `cost_used` one unit higher (one weight, under another model) than
  documented.
- With the budget spent, the script author gets the wrong error.
  `math.sin("x")` at a budget of 0 raises `BudgetExceeded`, not the argument
  error. The bug in the script is reported as exhaustion, although
  `BudgetExceeded` is the kind "which a host matches on to tell exhaustion from
  a script bug" (same page, "When the budget runs out").

The sentence arrived with cost model 9 (d549c6e). No test covers it: the
`native` rows of `tests/fixtures/cost_golden.txt` use only valid arguments, and
`leaves_cross_the_budget_where_their_callbacks_do` compares the leaf with the
callback, which agree with each other and both disagree with the page.
`string.gsub` has exactly the test the math library lacks
(`gsub_rejects_an_invalid_replacement_before_charging`, at budget 0).

The rest of the library is split on the same question, which suggests one
rule should be applied everywhere rather than a patch to `math.rs`:

- Validate, then charge: `math.abs`, `string.sub`, `upper`, `lower`,
  `reverse`, `len`, `gsub`, `tonumber`, `table.insert`, `remove`, `move`,
  `sort`, the `ipairs` iterator.
- Charge, then validate: the math functions above; `rawset`, which charges its
  `TableWrite` before checking that argument 1 is a table or that arguments
  2 and 3 exist, so `rawset(1)` pays for a write it never makes;
  `string.find`, `match` and `gmatch`, which charge their call unit before
  reading `init`, so `string.find("a", "a", 1.5)` pays 1 and, at a spent
  budget, reports exhaustion. `gsub` reads its count `n` before charging.

The page makes no promise about the `rawset`, `find`, `match` and `gmatch`
error paths, so those are the same smell and not separate defects. One wrinkle
for `rawset`: `t[nil] = 1` does charge its `TableWrite` and then fail, so a
bad key (as opposed to a bad or missing argument) arguably should keep paying.

Fix: move the charge below the argument reads. In `math.rs` the shape
`leaf_number` already uses (validate, commit, compute) could be the one
definition both paths share, which would also remove the seventeen hand-ordered
closures. It is an admission change, so under "`COST_MODEL_VERSION`" it needs a
version bump (9 is released). If the code is what is wanted, the sentence in
`docs/budget.md` has to go instead.

### Account from `fast-paths`

**Claim.** Under Native charges, `docs/budget.md` says math arguments are validated first and an argument error costs nothing. The earlier per-call pricing description and the code disagree with that sentence.

With a fresh meter, `return math.floor('x')` uses one MathFloor unit before raising its argument error. With budget zero it raises BudgetExceeded before validating the string. `math.random(0)` similarly charges MathRandom before reporting the empty interval, without advancing the random stream. A non-default positive weight is charged in full if admitted.

The guards in `State::call_leaf` and `leaf_random` decline these inputs without charging. Execution then reaches `MATH_FUNCTIONS` in `src/lua_std/math.rs`. Every callback with a dedicated Math charge calls `state.charge` before its checks, including the optional second argument of atan and log and the arity and interval checks of random. Abs checks first, and min and max are free. Direct host invocation reaches the same callbacks. The leaf differential includes invalid calls but both arms use the same implementation for them.

I would document the current per-call behavior and pin the error, cost and next draw independently at budget zero and with room. If the validation-first promise is intended, move the charges after validation in all affected callbacks. That changes error precedence, cost on failure and saved counters. It requires the project's cost-model version and replay review.

### Account from `snapshot`

**Cost contract.** docs/budget.md under the math library says arguments are validated first and argument errors cost nothing. In src/lua_std/math.rs, `math.sin` charges MathSin before checking argument 1, `math.atan2` charges before checking either argument and `math.random` charges before checking arity, integer conversion or range. The same ordering occurs throughout the fixed-price callbacks. `math.sin(nil)` with a positive MathSin price debits that price on error. With an already exhausted budget it can report budget exhaustion instead of the argument error. `leaf_number` declines invalid arguments and falls back to the callback, so direct Lua dispatch does not repair it. A subsequent save faithfully records the unexpected use. No RNG draw is needed for the `math.random(0)` case.

Validate before admitting the charge, keeping the charge before a draw or other effect. Cover both host and Lua dispatch, a positive custom weight, an exhausted budget, and the cost after unwinding. The native charge goldens use successful calls. Changing failed-call cost or error precedence is replay-visible and needs cost-model review.

## COST-002 - A rendered number goes uncharged when its append exceeds the string cap

Scopes: `strings`, `tables`.

### Account from `strings`

**Claim.** The event schedule in `docs/budget.md` prices a number rendered anywhere, explicitly including numeric table elements, numeric replacement results and position captures. It distinguishes conversions during construction from joins billed after construction. The live meter and error after a failed callback are observable.

Give the script a string `s` of exactly `MAX_STRING_BYTES` bytes and an already constructed `t = {s, 7}`. Reset the meter after setup. Compare these calls independently.

| Call | Error with ample budget | Default cost during call |
|---|---|---|
| `table.concat(t)` | `StringSizeExceeded` | 0 |
| `string.format("%s%s", s, 7)` | `StringSizeExceeded` | 1 |
| `string.format("%s%d", s, 7)` | `StringSizeExceeded` | 1 |

All three convert 7 to one byte after the same full prefix. None completes the output join. At budget zero, the first reports the size error and the others report budget exhaustion. The difference survives without a finite budget in the host's `cost_used()`.

`State::append_concat_value` in `src/vm/table_ops.rs` runs `number_to_text`, then calls `checked_string_growth`, then reports whether a number was rendered. The size error bypasses that report. Both raw and `__index` reads in `src/lua_std/table.rs` charge only on `ConcatRead::Appended { number: true }`. The same helper underlies `append_gsub_result_top`. In `src/lua_std/string.rs`, `append_gsub_result` has the same lost event for a function or table returning a number. A parallel implementation, `append_template_capture`, converts a position to decimal digits and attempts to append them before admitting the rendering.

Two more focused witnesses use a full string `s` consisting entirely of `a` bytes.

- `string.gsub(s, "$", function() return 7 end)` appends the full pending subject, renders 7 and fails growth. Compare replacing the return with `return tostring(7)`. The explicit conversion pays one extra event. A replacement table keyed by the empty string with value 7 takes the same failing path as the numeric callback.
- `string.gsub(s, "()$", "%1")` computes the digits of 16777217 after the full prefix. Compare a function replacement `function(p) return tostring(p) end`. Again only the explicit rendering pays. Isolate this with all weights zero except `NumberToText`. The direct cases spend 0 and the explicit ones spend 1. With a zero budget the direct cases still reach the size error.

The template and replacement implementations deliberately agree on charging after append. That narrower convention is documented beside `Template`, but conflicts with the published conversion rule on failure. The existing `gsub_position_template_and_function_admit_the_same_prefix` compares two implementations sharing this ordering on small, fitting outputs. The size test in `tests/integration/cost/string_charges.rs` crosses the cap with literal text only.

**Repair.** Split value classification and rendering from output growth. Admit the conversion before the fallible append in all consumers, using the same event order for inline decimal positions and numeric results. Keep raw strings borrowed. Keep joins after construction. Test exact-fit, one-over, and a spent budget with explicit and implicit conversions and check the error kind and meter. A change in admission or failed-call cost is replay-visible and falls under the cost model version policy.

### Account from `tables`

**Replay-visible cost and error precedence.** The event schedule in docs/budget.md charges a number rendered as text wherever it happens. Its concat rule charges each conversion as the piece renders and delays joins until the result is built.

Prepare s with exactly MAX_STRING_BYTES bytes using State::push_bytes, and prepare `t = {s, 7}` before resetting the meter. Run `return table.concat(t)`. State::append_concat_value in src/vm/table_ops.rs calls number_to_text(7), then checked_string_growth rejects MAX_STRING_BYTES + 1. The caller in src/lua_std/table.rs only charges when it receives Appended with number true. It never gets that result. The call costs zero instead of one conversion, and correctly pays no join. With only NumberToText weighted and zero budget it reports StringSizeExceeded where admission of the conversion should have failed. With one byte less in s the same number is charged. A number returned by __index goes through the same helper.

**Also outside the table library.** The gsub function and table replacement paths use append_gsub_result_top and append_gsub_result in src/lua_std/string.rs, with the same late charge. For example, replace the two characters of 'ab' through a replacement table mapping a to s and b to 7. Isolate NumberToText to separate this from matcher and join charges.

Put numeric admission at the conversion in the shared helper, before output growth can fail. Leave invalid types and joins on their existing paths. Test exact fit, one byte over, and spent budget for both raw and handler results. The current format size test exercises literal bytes and joins, which cannot catch a lost numeric event.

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

## COST-004 - The weighted prefix of a split concatenation can differ from the documented equivalence

Scope: `strings`.

**Claim.** `State::concat_values` in `src/vm/eval.rs` says budget exhaustion stops at the event a split chain or explicit `tostring` would. The mechanics in `docs/budget.md` make a similar claim about separate spellings. This holds for a fixed event order. Naming an intermediate can change that order.

Set `NumberToText = 5`, `Join = 1`, and the budget to 1. Compare fresh runs.

```lua
return 7 .. "a" .. "b"
```

```lua
local suffix = "a" .. "b"
return 7 .. suffix
```

`parse_concat` and `ExprKind::Concat` emission produce one concatenation for the first and two for the second. The flat call admits the conversion for 5 and refuses the first join. The split call admits a join for 1 and refuses the conversion. Both fail but report different used costs. Both cost 7 when completed. The flat operation follows the explicitly documented conversions-first schedule. The overclaim is equivalence to an arbitrary split, including a natural extraction of the right-hand suffix.

Limit the prefix guarantee to rewrites preserving event order. Add this example beside the successful-total guarantee. Enforcing arbitrary split equivalence would require changing when work is priced across instruction boundaries, including boundaries with observable callbacks. I would keep the current order and correct the claim.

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
