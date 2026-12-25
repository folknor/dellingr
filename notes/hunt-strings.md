# Strings investigation

The clearest wrong answer is a valid decimal equal to 1 that becomes 0. The most consequential accounting issue is a missing conversion charge at the output cap. I also found a discrepancy in the promised interrupt coverage, and several places where documentation or tests describe a stronger guarantee than the implementation gives.

This was a read-only source review. The examples below are derived from the implementation, including the installed Rust library source for decimal parsing. I did not run the VM, tests or benchmarks. I checked the backlog in `notes/todo.md`. The proposed tests and changes are recommendations only.

## 1. High - Decimal parsing silently drops significant exponent digits

**Claim.** `parse_lua_numeral` converts a complete Lua numeral. `src/numeral.rs` relies on `str::parse` to round decimal numbers correctly. The VM takes f64 numbers, and the limits permit both the source and the runtime string in this example. No approximation is needed to represent the answer.

```lua
local z = "0"
for i = 1, 16 do z = z .. z end
local ten = z .. z .. z .. z .. z .. z .. z .. z .. z .. z
local s = "0." .. ten:sub(2) .. "1e655360"
return tonumber(s), string.format("%d", s)
```

`z` has 65,536 zeroes. The 1 is in fractional place 655,360. The exact result is 1 and the formatted result should be `"1"`. On the installed toolchain the results work out to 0 and `"0"`.

**Trace.** The long decimal path in `parse_decimal` validates the spelling and hands the original bytes to `text.parse::<f64>()`. In the installed nightly-2026-12-05 toolchain, `core/src/num/imp/dec2flt/parse.rs`, `parse_scientific` consumes all the digits but updates the accumulator only while its previous value is below `0x10000`. Reading `65536` reaches that threshold. The final zero of `655360` is consumed without multiplying by ten. `parse_partial_number` combines +65,536 with -655,360. The mantissa is exactly 1, the leading zeroes leave only one significant digit, and the resulting exponent -589,824 underflows. The fallback in `decimal_seq.rs` has the same exponent guard.

There is a smaller counterexample too. Use `z:sub(2)` instead of `ten:sub(2)` with the same suffix. The parser gives 1 instead of positive infinity. This can turn an out-of-range integer argument into an accepted one. In the other direction a 1 followed by 655,360 zeroes and `e-655360` overflows instead of giving 1.

The one-argument `tonumber` callback in `src/lua_std/basic.rs` and `Leaf::ToNumber` in `src/vm/leaf.rs` share the bug. So do `number_argument` in `src/lua_std/string_format.rs`, the table library's `sequence_len` when `__len` returns a numeral string, and `lex_numeral` in `src/compiler/lexer.rs`. The last path can bake the wrong number into bytecode. This is separate from floating-point accumulation in explicit-base `tonumber`.

**Repair.** Own the decimal scale calculation in the shared numeral parser. Combine the radix position, leading zeroes and signed exponent before handing a normalized significand and bounded exponent to a correctly rounded conversion. The existing hex parser shows how to bound an exponent relative to the mantissa length. Preserve signed zero and all digits needed for tie breaking. Keep the short decimal fast path. Add mathematical expectations for both signs of exponent, the threshold and its next digit, and cancelling scales giving normal and subnormal values. Comparing two routes through the same Rust parser will miss this. Include a generated source literal and a runtime string in the tests.

**Replay impact.** Correcting this changes script values, control flow, derived output, potentially costs, and constants stored in new snapshots. A toolchain change alone could change results if upstream fixes the guard. Already compiled constants have lost the original digits.

## 2. High - A rendered number goes uncharged when its append exceeds the string cap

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

## 3. Interrupt coverage is weaker than the published one-pass bound

**Claim.** `docs/budget.md` under stopping a script and `src/vm/interrupt.rs` promise at most one linear pass over a string per instruction or library step between polls. They list plain search candidates as safepoints. There are two distinct issues here.

**Plain skips.** In `scan_subslice` a first-byte miss across the entire `memchr` window debits the window and exits without a poll. When a first-byte hit exists, all preceding misses are debited before the poll. This distinction matters even without timing a second thread. Register a Rust replacement `stop` that triggers the State's interrupt and returns zero values. Run `return string.gsub("abbb", "a", stop)`. The missing result is padded to nil, keeping the first match. The call then searches all three remaining starts, charges three more comparisons, appends and joins the tail, and can return `"abbb", 1` with the flag still set. Changing the suffix to `"bba"` bills two misses and then raises `Interrupted`. A spent balance can instead raise the budget error during the skip.

The entry poll in `invoke_rust_fn` happened before the trigger. There is no return poll. The unit test `clipped_skip_window_keeps_the_poll_before_the_refusal` explicitly enshrines this distinction. In that test a candidate means a first-byte hit. Elsewhere the scan's cost explanation counts every possible start. If only hits are intended as safepoints, spell out the skip exception and the observable priority of refusal. A poll at the beginning of each nonempty scan window would cover the entire-miss case without returning to scalar search. Test the callback-triggered example and both clipped cases.

**Compilation and replacement work.** A particularly expensive counterexample is a cold `string.gmatch("", p)` with a long pattern of distinct bracket classes. `push_gmatch` compiles synchronously even though the iterator has not been stepped. `Compiler::bracket_class` scans to find the closing bracket and processes the class again, expanding ranges, then `intern_class` performs ordered tree searches for each new bitset. A sequence of distinct classes gives tree work growing with the number of classes per insertion. No interrupt reaches the compiler. The first matcher poll may be in a future call. Even an ordinary changed-last-byte `string.upper` scans for a change and then copies the whole argument. `Template::apply` on its second match can scan the full replacement to compile it and then execute every op before another poll.

All of these remain bounded by fixed limits. I found no free infinite loop escaping interruption here. The stronger latency description is inaccurate. Specify the actual batches, and for the expensive compiler and template paths consider periodic polls inside the work. A cancelled compile should publish no partial cache entry. Keep lazy syntax failures at the point reached by the matcher.

## 4. The weighted prefix of a split concatenation can differ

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

## 5. Smaller contract and test discrepancies

- **The cost guide undercounts its own example.** Under string costs, `docs/budget.md` says `table.concat({"x=", n})` costs 2. With a numeric local the expression pays one new table, two array elements, one rendering and one join, totalling 5. Only the call on an already built table costs 2. The basic native charges test already accounts for construction. Use a prebuilt table in the comparison or give both totals.
- **The number rendering guides overgeneralize.** `docs/determinism.md` and `docs/compatibility.md` attribute `%.14g` to `string.format` generally. It is the default number coercion including bare `%s`. Bare `%g` uses six significant digits, so `string.format("%g", 1234567)` gives `1.23457e+06` while bare `%s` gives `1234567`. The NaN rule means the hardware sign is ignored. Explicit flags can still produce `+nan`, uppercase conversions produce `NAN`, and `%q` emits `(0/0)`. The existing `stdlib_numeric_format` test pins these distinctions. Correct the prose without changing replay output.
- **Pattern depth wording is off by one if counting active calls.** `src/limits.rs` and `docs/limits.md` say reaching 200 active calls raises. The initial `match_at` has depth zero. The 199th successful nested optional enters depth 199, the 200th active invocation, and succeeds. Attempting depth 200 fails. Captures consume logical depth even where no native recursion occurs. The matcher tests `tail_transitions_do_not_consume_or_leak_match_depth` and `position_captures_consume_a_depth_level` demonstrate the intended boundary. Document a maximum of 200 logical levels including the initial one.
- **The setup preflight explanation is stale.** `STDLIB_SETUP_HEADROOM` promises an exact four-slot overlap. `open_base` pushes the global table and its metatable. `set_table_str_key_value` roots its value in `in_flight.rooted_values`, interns the key and inserts directly. Neither occupies a value stack slot. The string table and its metatable also overlap by two. Math and table need one each. A host with two or three free slots is refused by the four-slot preflight. This is an unnecessary refusal under the current implementation, though the reservation itself is explicit. The exact-four test only proves sufficiency. Either describe the extra reservation as intentional or reduce it and test one slot short and exactly enough on a raw State with an existing stack prefix. Changing refusal points affects hosts near the cap.
- **The invalid-replacement cost test has a narrower domain than its name.** `gsub_rejects_an_invalid_replacement_before_charging` uses only string subjects and patterns. `string.gsub(12, "x", false)` pays a rendering before the replacement check, and at budget zero raises the budget error before the argument error. A numeric pattern does likewise. The version 8 history in `src/cost_meter.rs` predates the current conversion schedule. Qualify the test as checking the call unit and add the conversion case. I found no basis to make validated numeric inputs render for free.
- **A retry test conflates no results and one nil.** `gmatch_refused_push_preserves_the_next_match` calls with `RetCount::All` but checks `typ(1) == Nil` for the exhausted cases. An absent index also yields that type. Check `get_top() == 0` there. The separate ordinary exhaustion test covers arity without an injected failure.

## 6. Structural opportunities and other observations

These are resource, maintenance and testing observations. The stack and cache contracts impose no general heap quota.

**Bound decoded replacement storage.** A legal 16 MiB replacement made of `%0` repeated 8,388,608 times in `string.gsub("a", "", repl)` produces just `"a"`. Every whole match is empty. The second boundary builds a vector of 8,388,608 `TemplateOp` entries. Each entry has room for a run length and a range of two machine words even when it represents one capture index. At 64 bits those three fields alone require 192 MiB across that many entries, before any enum overhead. The first interpretation has already established validity. A compact stream with byte-sized capture operands, run-length encoding of repeated references and a bounded planning threshold would avoid this expansion. Repeating an empty capture can bill its joins arithmetically. Preserve the distinction between empty and absent pieces, size error payloads, position renderings and the ordering of charges. The existing every-budget comparison is a useful starting point. Extend it with varying capture lengths on successive matches and compare raw bytes instead of `from_utf8_lossy`.

**Decouple pattern source length from decoded storage.** The FIFO checks `retained_bytes` only after full compilation. A 16 MiB literal pattern for `match` or `gmatch` creates 16,777,216 separate `Item` values even with one distinct byte. A `ClassId` alone is a machine word. The cache correctly bypasses an oversized program, but an iterator holds the full representation, even after exhaustion. The weak sharing map helps repeated uses of the same pattern. Distinct long patterns still expand separately. Consider literal spans, compact class indices and a separate representation for uncommon items. The existing `one_run` already defines the step bill for a run, including the failing test. Preserve that bill, the anchored and literal caret modes, lazy failures, and interruption at budget edges. Changing the persisted iterator record or dropping its string roots early would affect snapshots or identity lifetimes. A decoded representation change alone need not do either.

**Consolidate substitution semantics.** There are six scan loops across three pattern shapes and two replacement families. The fast borrowed path and callback path have real lifetime differences. The duplicated pieces, pending runs, limit handling, cursor advancement and error ordering are the maintenance burden. Move those decisions into one resumable substitution state machine. Drive it under a single borrow for templates and suspend it at the replacement boundary for callbacks. Keep the matcher scratch out of native re-entry frames as described in `reference/native-calls.md`. A differential should compare output bytes, count, typed failure, callback effects and weighted cost at every budget. Include empty boundaries, anchored empty matches, skipped empty matches, explicit limits, interrupted callbacks and cap failures.

**Simplify stack use in the base library.** `rawget` duplicates its key before calling `get_table_raw`, although that method replaces the top key in place. The leaf even simulates this temporary push. `raw_metafield` duplicates the metatable and pushes the event name although `State::metatable_field` already performs raw lookup without either push. The general `gmatch` step explicitly pushes an unread pattern to preserve an older refusal point. These are candidates for removing avoidable stack failures together with the corresponding simulated checks. Test the actual cap and fault injection across both calling routes. The iterator must remain rooted through result staging and commit only after all pushes succeed.

**Scope of stack atomicity.** The blanket statement about rejected operations in `docs/limits.md` needs the distinction already present in `State::call`. A rejected individual push leaves the pool alone. A sequence can have completed earlier pushes. For example, call a rooted iterator over `"ab"` with `"(.)(.)"` from the host with exactly three free slots above the iterator and no other roots or pool entries for the individual letters. The step keeps the iterator, pushes subject and pattern, interns `"a"`, then fails pushing `"b"`. The call boundary removes the window and the cursor remains unchanged, but the interned first capture can remain until collection. Check `string_count()` with automatic collection held off and fresh, distinct capture bytes. If whole-result atomicity is desired for this operation, preflight the returned capture count after matching and validation. Otherwise state explicitly that the guarantee is per stack operation. Earlier successful mutations are already allowed by the call contract.

**Other checks.** I found no separate defect in the fixed ASCII class tables, frontier context at a nonzero start, the two caret modes, deferred unfinished captures, weak cache pruning before string-slot reuse, iterator cursor commit on a failed search, or the signed-zero and finite default rendering layout. Catalog conflicts are checked before binding. The setup path explicitly disclaims general rollback after later errors. I found no evidence of a concurrent mutation race in the matcher or cache. Program sharing is immutable, scan state is private, and the interrupt issue above concerns where the flag is read.
