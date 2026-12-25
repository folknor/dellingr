# Compiler and numeral defects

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

On the limit-wording entries the bytecode hunter calls the current behavior
useful, and notes that tightening the compiler to fit the descriptions could
change accepted scripts and replay behavior.

## FRONT-001 - Decimal parsing silently drops significant exponent digits

Scopes: `frontend`, `strings`.

### Account from `frontend`

**Claim.** The general decimal path in `src/numeral.rs` relies on correctly rounded conversion to f64. `docs/compatibility.md` describes the numeric model. These examples require no rounding at all for the finite result. They use ordinary decimal numerals without a base argument.

Build the following strings in the Rust test harness. Repeat counts describe actual ASCII digits in the input.

```rust
let one = format!("0.{}1e655360", "0".repeat(655_359));
let huge = format!("0.{}1e655360", "0".repeat(65_535));
let tiny = format!("1{}e-655360", "0".repeat(65_536));
```

| Input | Exact value | Expected f64 | Result on the installed conversion path |
| --- | --- | --- | --- |
| one | 10^-655360 * 10^655360 | 1 | 0 |
| huge | 10^-65536 * 10^655360 | positive infinity | 1 |
| tiny | 10^65536 * 10^-655360 | 0 | 1 |

All fit comfortably inside both 16 MiB limits. Compile `return {one} == 1` with the digits substituted. The comparison returns false. The same happens with `return tonumber('{one}') == 1`. A smaller test for a wrong finite result uses `tiny`. Negating the inputs also exercises signed zero.

**Trace.** `Lexer::lex_numeral` takes the complete literal. `parse_lua_numeral` and `parse_decimal` validate it, then hand the original unsigned spelling to `str::parse::<f64>()`. In the installed nightly-2026-12-05 x86_64 Linux Rust source, `core/src/num/imp/dec2flt/parse.rs`, `parse_scientific` updates the exponent only while its previous magnitude is below 0x10000. The first five digits of 655360 reach 65536. The final zero is consumed and ignored. `parse_partial_number` combines that shortened exponent with the full decimal point displacement. For the first input the exponent becomes -589824 with mantissa 1. For the second it becomes zero. For the third, the long integer path keeps 19 digits and accounts for the other 65518 places, leaving 10^18 scaled by 10^-18. The fallback in `decimal_seq.rs` has the same exponent guard. A change of standard library implementation could change these results. This is a demonstrated arithmetic error by inspection of this toolchain, with no claim of a measured difference between machines.

The compiler interns the wrong value, possibly merging it with a different literal. Outside the frontend, both `Leaf::ToNumber` in `src/vm/leaf.rs` and the callback in `src/lua_std/basic.rs` use the same conversion. So do `number_argument` in `string_format.rs` and `sequence_len` in `table.rs`. A table whose length handler returns the first string can appear empty to the library. Explicit-base conversion follows a separate, deliberately different algorithm.

**Repair.** Normalize long decimal inputs before delegating. Count the point displacement and leading zeroes, parse the explicit exponent with saturation relative to input length as the hex path does, combine them in a wide signed type and handle zero separately. Pass a normalized significand with a small adjusted scientific exponent to the rounding implementation, retaining the significant tail for halfway cases. Simply clamping the explicit exponent sooner repeats the error. Use independent expected bits, including signs, both directions of cancellation and nearby exponents. Exercise source literals, ordinary and callback `tonumber`, format and a length handler. The existing decimal fast-path test uses the same standard parser as oracle, and the compiler wiring test uses the shared parser as oracle.

**Replay impact.** Correcting this changes literal pools, computed values, rendered output, potentially control flow and downstream cost, and saved numbers and bytecode. Preserve the existing conversion charge per attempt. Already compiled literals in snapshots have lost the original spelling and cannot be repaired by changing the runtime parser.

### Account from `strings`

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

## FRONT-002 - The line table can point outside the loop that was interrupted

Scopes: `bytecode`, `frontend`; in the performance hunt, `codegen`.

### Account from `bytecode`

**Source-level diagnostic defect.** Bytecode::line_info claims to map instructions to source lines. docs/cli.md promises that line in the listing. Frame::branch explicitly polls before moving the cursor so the error identifies the jumping instruction. The cursor is correct, but its line can belong to an unrelated statement.

```lua
arm()
while true do end
return 17
```

Use a Rust callback arm that triggers the State's Interrupt and returns successfully with zero results. Callback entry has already polled. The next poll is the loop's backward JMP. The listing alone shows the issue without running a loop.

* The CALL on the first line sets Generator::line to 1. The true condition emits no test. The empty body emits nothing. Stmt::While uses jump(), which calls emit without a line. Its offset is -1 and its line is 1. State::line_before and the trace therefore blame arm() after it has returned.
* Remove arm() and put the loop first. The jump now gets line zero, which generate replaces by the next nonzero stamp. That is the unreachable return on the second line. Even a script consisting of just the loop and a trailing newline can inherit the EOF line.
* The same mechanism affects `repeat until false` and tests of locals. A separate listing-only example is `local x = 42` followed on another line by `return x`. LOAD_NUM gets the return's line. After an earlier stamped operation it can instead get that earlier line. Builtin and upvalue reads, moves, nil fills and break jumps also use ambient state. The verifier checks vector length only. Disassembly faithfully prints these stamps.

The parser already knows many of the discarded locations. Expr::line is used for allocation diagnostics only. Stmt::While lacks the loop terminator line, unlike NumericFor. Carry source origins through the tree and deferred Val descriptors, and require an explicit origin when emitting instructions, including synthetic edges. Attribute the while back edge to its header or closing token and the repeat edge to the condition. Define one consistent choice for a merged LOAD_NIL. Test listing rows and the deterministic arm callback case, including a loop with a differently stamped body.

**Replay impact.** saved_bytecode_node copies line_info into the save. Correcting stamps changes new snapshot bytes and diagnostics even if every opcode and cost stays identical. Existing saves retain their stored lines. Review goldens accordingly.

### Account from `frontend`

**Claim.** The module contract in `src/compiler/ast.rs` includes the line of every instruction that can fault. `Frame::branch` and `the_error_names_the_jumping_instruction` in the host interrupt tests specifically associate a refusal with the jumping instruction.

Use the existing host test callback `stop` that triggers the interrupt and returns successfully.

```lua
stop()
while true do
  local x = 1
end
```

The next poll is the backward jump. Its line is 1, the completed call. Removing the local gives the same result. Another case needs no preceding stamp. Compile the following and inspect the jump's line in the listing, or interrupt from another thread after entry.

```lua
while true do end
return 17
```

Here the jump gets line 2, an unreachable return. An empty `repeat until false` has the same problem.

**Trace.** `parse_while` and `parse_repeat` throw away the loop delimiter locations. The AST lacks a back edge line for either. `Generator::cond_jump` emits nothing for the true while condition, and the local load uses `emit` with no new stamp. `Generator::jump` inherits the last stamp. With no previous stamp, the reverse pass in `generate` fills zeroes from the next stamped instruction. `Frame::branch` polls before moving the cursor, so the VM faithfully reports the bad metadata. This also affects the disassembly without any interruption. The existing while test happens to end its body with a stamped call.

**Repair.** Record an explicit loop location in the tree and give every potentially backward jump a source anchor. For while, keep the last body line convention where defined and choose a loop delimiter for an empty body. For repeat, carry the condition location through the constant, test and close paths, preserving more precise comparison locations. Check the disassembly, fault instruction, traceback and error line on multiline fixtures with previous and following unrelated stamps. Line tables are saved, so this changes snapshot bytes even though interruption itself is outside replay guarantees.

### Account from `codegen` (performance hunt)

**Diagnostic smell, independent of performance.** The while back edge uses `jump()` with the generator's current stamp. The AST carries no while latch line. In a function containing `local x = 1 + 2` followed several lines later by `while true do end`, the ADD stamps its operator, the literal condition and empty body emit nothing, and the interruptible JMP inherits the earlier addition's line. `Frame::branch` polls there and `locate_error` uses the preceding instruction. An interruption at that edge can point at unrelated code. With no earlier stamp the reverse fill in `generate` can instead use the terminator. This is a source-derived diagnostic issue, not a tested failure. Preserve the current stamp during optimization. A separate fix would deliberately change observable error lines.

## FRONT-003 - Recoverable prefixes fall through to permanent token errors

Scope: `frontend`.

**Claim.** `SyntaxError::is_recoverable` says it recognizes a construct appending text can complete. `Error::is_recoverable` describes a host deciding whether to keep reading. The compatibility guide narrows the guarantee for incomplete tokens to the token itself. These examples can complete the whole source.

| Source at EOF | Append exactly | Current result |
| --- | --- | --- |
| `return 1 ~` | `= 2` | InvalidCharacter('~'), false |
| `return .` | `5` | UnexpectedSymbol near '.', false |
| `return ..` | `.` | UnexpectedSymbol near '..', false |

The first becomes inequality, the second a fractional literal, the third the root vararg. In particular the lexer itself says the tilde is the first half of a supported token. It treats EOF like a present wrong second byte. For dots the lexer commits to punctuation, and the parser sees a real token where it requires an expression. `err_near` only recognizes an actual EOF token. An appended newline would destroy these completions, just as it would for an incomplete exponent.

This is a gap in the broad public description. The documented specific cases for exponents, short strings and comments do have dedicated handling. Decide whether the API promises a lexical continuation check or a narrower list of recognized cases. For the former, distinguish EOF after a partial operator and use expression context for dot prefixes. Test actual concatenation of the two inputs and permanent errors with an intervening space. For the latter, document the false negatives explicitly. The existing exceptions for earlier invalid syntax still apply.

## FRONT-004 - JumpTooFar describes a wider limit than the compiler enforces

Scope: `frontend`.

**Jump distance.** `Generator::checked_jump_offset` deliberately rejects -8388608 under the symmetric compiler limit. `SyntaxError::JumpTooFar` says the offset exceeds the signed 24-bit range, which includes -8388608. The existing `jump_offset_limit_is_symmetric` test covers this exact refusal. A source construction is `while true do a = -x+x+...+x end` with 4,194,303 occurrences of global x. The true condition emits nothing. There are n loads, one negation, n-1 adds and one store, or 8,388,607 instructions before the jump to zero. The displacement from the next instruction is -8,388,608. The source uses roughly 8 MiB. Use the small unit test to check wording. Name the compiler's absolute offset limit and retain the published accepted set.

## FRONT-005 - TooManyFixedResults blames operand capacity for a policy limit

Scope: `frontend`.

**Fixed results.** The public comment for `SyntaxError::TooManyFixedResults` blames result operand capacity. With 255 targets and a sole call RHS, `check_multi_assign` refuses 255 under the 254 policy. The operand can represent 255 and open is 65535. `docs/limits.md` correctly describes this as an accepted-program policy. Likewise the public comments about how many children or upvalues bytecode can index conflate the count caps with available index values. Describe the compiler limits directly.

## FRONT-006 - MAX_EXPRESSIONS and MAX_FRAME_SLOTS are described too broadly

Scopes: `frontend`, `bytecode`.

### Account from `frontend`

**Expression count.** `MAX_EXPRESSIONS` is advertised as the maximum expressions in one source construct. It bounds comma expression lists and flattened concatenations. A single addition chain with 256 terms works, as do long logical chains and constructors. The long flat chain tests depend on this. Name the two bounded lists in rustdoc and the source limits guide.

### Account from `bytecode`

MAX_EXPRESSIONS is described as the maximum expressions in one source construct. It bounds comma-separated expression lists and flattened concat operands. A single logical chain of 256 comparisons, a 256-term sum and a 256-entry constructor all compile under the relevant parser loops. Name the limited lists explicitly. Likewise MAX_FRAME_SLOTS bounds parameters plus simultaneous locals. The actual register frame can exceed 255, as a table plus 255 positional registers already demonstrates. The verifier deliberately checks max_stack separately.

## FRONT-007 - TooManyRegisters carries no column

Scopes: `frontend`, `cost-and-errors`.

### Account from `frontend`

**Columns.** `docs/compatibility.md` unconditionally promises a column for syntax errors. The `TooManyRegisters` conversion in `finish_chunk` explicitly supplies zero, which suppresses the column in Display. The codegen tests induce the limit with a preloaded allocator. I did not establish a reachable source hitting it under today's other caps, so this is a latent contract gap only.

### Account from `cost-and-errors`

**`TooManyRegisters` has no column.** `docs/compatibility.md` says "Syntax
errors carry a column, `chunk:line:column:`". This one is built with column 0
(`Parser::finish_chunk`), so it renders `chunk:line:`. It needs a function of
more than 65534 registers.

## FRONT-008 - Some error locations point past or away from the failing token

Scope: `frontend`.

**Location representation.** Invalid characters are intentionally reported just past their bytes. A lone @ at column 1 is reported at 2, and a multibyte character can point several bytes later. Tests pin this convention. It is surprising next to the start columns for numerals and reserved names. Another case is a multiline assignment to nil whose RHS ends on a different line. `Prefix::into_place` discards the final field or index stamp, and all stores get the final RHS token's line. An error can therefore point at the closing `end` of an anonymous function instead of the failing receiver. Carry byte spans for places, syntax errors and control flow through lowering. Distinguish the chosen operation location from the parser cursor. These are diagnostic conventions, with no claim that an alternative Lua implementation defines the right line.

## FRONT-009 - Program::compile documents constant folding that does not exist

Scopes: `cost-and-errors`, `host-api`, `frontend`, `heap`; in the performance hunt, `startup`.

### Account from `cost-and-errors`

Severity: low, public documentation. Confidence: high.

`src/lib.rs`: "Compilation parses numerals and folds constant arithmetic, so an
unsupported floating-point environment on the calling thread is refused".
Nothing folds: `docs/budget.md` ("Nothing is constant-folded"),
`docs/determinism.md` ("The compiler never constant-folds"), the parser
(`parse_unary`, `parse_pow`, `ChainBuilder`) and `Generator::arith` all agree.
An embedder reading the rustdoc concludes that `60 * 1000` is free, which is a
wrong statement about what a script costs. Numeral parsing alone justifies the
environment check.

### Account from `host-api`

Program::compile says compilation folds constant arithmetic. docs/budget.md and the two-literal arm of src/compiler/codegen.rs agree that it does not. The example 60 * 1000 emits runtime arithmetic and pays Mul. Fix the API description. Numeral parsing alone justifies the environment check.

### Account from `frontend`

**Constant folding.** The public rustdoc on `Program::compile` says compilation folds constant arithmetic. `docs/budget.md`, `docs/determinism.md`, the parser's chain builder, codegen and the no-fold tests all say or implement the opposite. `return 60 * 1000` emits a charged multiply. Correct the rustdoc. Numeral conversion alone explains the environment check.

### Account from `heap`

**Outside scope.** `Program::compile` rustdoc in `src/lib.rs` says compilation folds constant arithmetic. `docs/budget.md`, the parser and the two-literal codegen path agree that the multiplication in `60 * 1000` executes and is charged. Remove the folding claim while retaining the floating-point check for numeral parsing.

### Account from `startup` (performance hunt)

**Documentation discrepancy in code.** The public comment on `Program::compile` says compilation folds constant arithmetic. The arithmetic generator emits it even with two literals, and the unary parser emits negation. FastPass can factor computations at execution while retaining charges. The public wording is misleading. Keep the floating-point environment check and its precedence.

## FRONT-010 - Open constructor batches exceed the advertised maximum

Scopes: `bytecode`, `tables`.

### Account from `bytecode`

docs/limits.md describes MAX_TABLE_BATCH_SIZE as array entries per constructor batch. The public constant in src/limits.rs says maximum array entries emitted in a batch. It is the fixed count limit and batch stride. With 254 positional literals followed by a call returning two values, parse_table has no earlier flush, Generator::table emits a single open SET_LIST, and Frame::run_frame charges and reg_set_list writes **256** entries in one operation. With 255 returned values that becomes 509. A host reasoning about the largest atomic ArrayElement debit from the published 255 would be wrong. docs/budget.md correctly gives the live-count rule and zero static units. The dynamic constructor integration test uses 255 preceding entries, which flush first and miss this boundary. Test 254 plus two with a budget that admits the batch and then refuses a following positive charge. Document the fixed stride and open exception. Splitting the batch would change refusal points.

### Account from `tables`

**Open constructor batches exceed the advertised maximum.** src/limits.rs describes MAX_TABLE_BATCH_SIZE as the maximum array entries emitted in a batch and docs/limits.md says entries per constructor batch. In `local t = {1, table.unpack({}, 1, 255)} return t[1]` the parser keeps the one pending value and emits an open final flush. The unpack returns 255 nil results. OP_SET_LIST in src/vm/frame.rs counts 256 slots, charges 256 ArrayElements atomically, and reg_set_list stores all 256. The limit is the fixed batch size and key stride. An open batch may include 254 pending values plus 255 results. Document that distinction. Splitting the batch would change budget admission. The compiler test dynamic_table_tail_uses_the_batch_after_flushed_values starts with a full prefix, which flushes before the expandable call.
