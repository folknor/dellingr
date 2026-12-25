# Frontend investigation

The most consequential defect is a wrong decimal value shared by the compiler and the VM. A decimal equal to exactly 1 can become 0. Two independent source attribution paths can report an unrelated line. I also found a recoverability gap, misleading diagnostics and documentation, and tests that no longer exercise their intended paths.

This is a static review. The examples below are reproducer specifications and predictions from the implementation. I did not build, run tests, execute scripts or measure performance. For the decimal conversion I checked the installed Rust core source as well as the crate. I distinguish confirmed behavior from coverage risks and optimization opportunities below.

## 1. High impact, unusual input. Decimal exponent digits disappear before cancellation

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

## 2. Interrupts in free loops can blame a statement outside the loop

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

## 3. Program::compile has an unsealed error exit

**Claim.** `reference/error-reporting.md` and `Error::seal_location` say every error leaving compilation keeps its own location, including absent parts, through a callback. A locationless refusal can acquire the caller's traceback and VM fault while retaining no diagnostic prefix.

**Trace.** In `src/lib.rs`, `Program::compile` checks the floating-point environment after borrowing the source. The unsupported case returns `State::float_environment_error()` directly. That helper builds `Error::without_location`. Only the later call into `compiler::compile_with_globals` passes through `map_err(Error::seal_location)`. The VM keeps a callback's own error, then `locate_error` fills its line, the source attachment path can fill its name, and `Error::fmt` selects the caller frame.

**Reproducer.** Extend `compile_error_through_callback_keeps_rejected_source_location` in `tests/integration/host/host_error_reporting.rs`. In a callback invoked on line 3 of outer.lua, use the scoped environment fixture from the host float tests to obtain a failed child compile under an unsupported setting, restore the environment and return that error. The diagnostic gains `outer.lua:3:`. The direct compile had no source, line or column. Expect the same absent fields and prefix as the direct refusal, with outer.lua still in the traceback. An alternative is to retain the failed compile error and return it in a subsequent callback under normal settings.

Move sealing to the public compile boundary around all error returns. Keep the check after the caller's conversion and before parsing. Sealing the shared State helper globally would incorrectly change unrelated VM errors.

## 4. Recoverable prefixes fall through to permanent token errors

**Claim.** `SyntaxError::is_recoverable` says it recognizes a construct appending text can complete. `Error::is_recoverable` describes a host deciding whether to keep reading. The compatibility guide narrows the guarantee for incomplete tokens to the token itself. These examples can complete the whole source.

| Source at EOF | Append exactly | Current result |
| --- | --- | --- |
| `return 1 ~` | `= 2` | InvalidCharacter('~'), false |
| `return .` | `5` | UnexpectedSymbol near '.', false |
| `return ..` | `.` | UnexpectedSymbol near '..', false |

The first becomes inequality, the second a fractional literal, the third the root vararg. In particular the lexer itself says the tilde is the first half of a supported token. It treats EOF like a present wrong second byte. For dots the lexer commits to punctuation, and the parser sees a real token where it requires an expression. `err_near` only recognizes an actual EOF token. An appended newline would destroy these completions, just as it would for an incomplete exponent.

This is a gap in the broad public description. The documented specific cases for exponents, short strings and comments do have dedicated handling. Decide whether the API promises a lexical continuation check or a narrower list of recognized cases. For the former, distinguish EOF after a partial operator and use expression context for dot prefixes. Test actual concatenation of the two inputs and permanent errors with an intervening space. For the latter, document the false negatives explicitly. The existing exceptions for earlier invalid syntax still apply.

## 5. Public contracts and error text that disagree with the implementation

- **Constant folding.** The public rustdoc on `Program::compile` says compilation folds constant arithmetic. `docs/budget.md`, `docs/determinism.md`, the parser's chain builder, codegen and the no-fold tests all say or implement the opposite. `return 60 * 1000` emits a charged multiply. Correct the rustdoc. Numeral conversion alone explains the environment check.
- **Interrupt latency outside the frontend.** `docs/budget.md` and `src/vm/interrupt.rs` claim at most one linear pass over a string per instruction or library step. With a long dot-free string of hex digits after `0x`, a single `tonumber` after its admission poll scans for the exponent, validates the mantissa, then scans the same digits to accumulate and round them. Decimal validation and conversion likewise make several passes. The length bound and linear complexity hold. The single-pass claim fails. Describe the bounded linear work accurately or fuse the scans.
- **Jump distance.** `Generator::checked_jump_offset` deliberately rejects -8388608 under the symmetric compiler limit. `SyntaxError::JumpTooFar` says the offset exceeds the signed 24-bit range, which includes -8388608. The existing `jump_offset_limit_is_symmetric` test covers this exact refusal. A source construction is `while true do a = -x+x+...+x end` with 4,194,303 occurrences of global x. The true condition emits nothing. There are n loads, one negation, n-1 adds and one store, or 8,388,607 instructions before the jump to zero. The displacement from the next instruction is -8,388,608. The source uses roughly 8 MiB. Use the small unit test to check wording. Name the compiler's absolute offset limit and retain the published accepted set.
- **Fixed results.** The public comment for `SyntaxError::TooManyFixedResults` blames result operand capacity. With 255 targets and a sole call RHS, `check_multi_assign` refuses 255 under the 254 policy. The operand can represent 255 and open is 65535. `docs/limits.md` correctly describes this as an accepted-program policy. Likewise the public comments about how many children or upvalues bytecode can index conflate the count caps with available index values. Describe the compiler limits directly.
- **Expression count.** `MAX_EXPRESSIONS` is advertised as the maximum expressions in one source construct. It bounds comma expression lists and flattened concatenations. A single addition chain with 256 terms works, as do long logical chains and constructors. The long flat chain tests depend on this. Name the two bounded lists in rustdoc and the source limits guide.
- **Columns.** `docs/compatibility.md` unconditionally promises a column for syntax errors. The `TooManyRegisters` conversion in `finish_chunk` explicitly supplies zero, which suppresses the column in Display. The codegen tests induce the limit with a preloaded allocator. I did not establish a reachable source hitting it under today's other caps, so this is a latent contract gap only.

## Test findings

### Most integration tests named for closing an upvalue no longer observe a close

In `tests/integration/compiler/upvalue_scope_closing.rs`, the block, if, numeric and generic loop and break examples capture locals never explicitly assigned after declaration. `finish_chunk` rewrites those descriptors to Value. `State::reg_closure` copies each into an already closed cell. Removing the relevant CLOSE would leave those returned numbers unchanged. The counter test uses a mutable outer variable and checks that it stays shared. The parser unit tests check some emitted opcodes, but counting CLOSE for an already closed capture does not prove that an open cell survives slot reuse correctly. The plain-if comment mentions a vanished helper and the direct-while-break comment claims a second exit close that the AST and generator explicitly omit.

Keep the value cases and add writes after capture that change each expected result. For example, the following must return 9, exercising both sharing before the break and isolation after it.

```lua
while true do
  local x = 5
  f = function() return x end
  x = 9
  break
end
local x = 6
return f()
```

For each loop, retain readers and mutate the captured visible variable after installing each reader. Check each result separately. A sum like the current generic test's 660 also misses a permutation. Include a repeat condition that first captures a body local, and a nested writer reached through an intermediate function. These are coverage findings. I found no incorrect capture resolution in these paths.

### The boundary source name is dropped before the save under test

`source_names_accept_the_limit_and_reject_one_more_byte` in `tests/integration/compiler/name_limits.rs` loads a root returning 1, then pops the only Lua closure before saving. The Rust Program and runtime cache do not root a closure in the serialized graph. Save succeeds without encoding that source name. Store the loaded function in a global before saving, restore and invoke a function that produces a traceback or print, then compare all name bytes. Include a non-UTF-8 byte. Also check the actual truncation of a diagnostic function name and the intact callable identifier. The current long identifier test checks execution and save success only.

### Stack coverage does not compose all precedence layers

The tests in `tests/native_stack.rs` and `src/compiler.rs` exercise individual nesting cycles well. A different shape is obtained by starting with x and repeatedly surrounding it with `a or b and c < d .. e + f * ( ... )`. Each wrapper costs two additional active syntax units. It also retains two logical nodes, comparison, concatenation and two arithmetic nodes on the recursive codegen walk. At 98 wrappers the statement list plus leaf and wrappers cost 199 units. The number of unstamped precedence layers in the tree grows with depth, beyond the small additive difference suggested by the AST module comment. Try both a return and an if condition, plus a malformed final delimiter for destruction on error. Include deep dotted named functions, whose declaration helper remains live through child parsing. This is a coverage risk for the documented 2 MiB envelope. I have no measurement establishing an overflow.

## Other observations and structural opportunities

These are separate from the confirmed defects.

- **Separate resolution from capture mode and close placement.** The parser logs every capture twice, decides close points using slots and log offsets, then learns which captures actually need shared cells and mutates child bytecode through Arc uniqueness. This leaves redundant CLOSE instructions, even once per iteration for a captured immutable loop variable. It also makes `operand_before` copy immutable captured locals across callbacks. A function tree with binding IDs on references, writes and scope exits could compute capture mode once after resolution, propagate required shared captures and generate children with their final descriptors. Freeze bytecode into Arcs after emission. Keep lexical global occurrence order and first-use upvalue ordering. Removing copies can change GC roots, and removing CLOSE changes instruction positions, jump distances and saved bytecode. Check those replay effects separately.
- **Bound temporary work by what the compiler can accept.** `parse_params`, `parse_namelist` and generic for collect every name before checking an 8-bit limit. A source of roughly eight million repetitions of a one-byte name and comma can retain roughly 128 MiB of slice entries on a 64-bit host. `parse_concat` builds the entire operand vector before rejecting over 255. The template candidate accumulates all named entries even after a 256th field makes it ineligible, then reserves two more vectors sized to the full candidate before checking eligibility. Stop tracking impossible templates immediately. For required lists, track counts and first excess spans, or reject early where diagnostic ordering permits. Preserve ordinary large constructors and the existing batch flush points.
- **Share occurrence text.** Each global reference currently owns another Box of name bytes, even for repeated builtins. Resolution also searches enclosing locals and upvalues again on every free reference. Intern source identifiers once, keep compact occurrence positions and access kinds in lexical order, and expose borrowed names through a Program view. A scoped binding map with shadow restoration can remove repeated outward scans. Keep the metadata separate from saved chunks. No error in the current read/write classification or lexical ordering surfaced in this review.
- **Location representation.** Invalid characters are intentionally reported just past their bytes. A lone @ at column 1 is reported at 2, and a multibyte character can point several bytes later. Tests pin this convention. It is surprising next to the start columns for numerals and reserved names. Another case is a multiline assignment to nil whose RHS ends on a different line. `Prefix::into_place` discards the final field or index stamp, and all stores get the final RHS token's line. An error can therefore point at the closing `end` of an anonymous function instead of the failing receiver. Carry byte spans for places, syntax errors and control flow through lowering. Distinguish the chosen operation location from the parser cursor. These are diagnostic conventions, with no claim that an alternative Lua implementation defines the right line.
- **Snapshot size outside scope.** All children share one source-name Arc in memory. `encode_bytecode` visits every nested chunk of a reachable function and the wire encoder writes the full name per chunk. `intern_bytecode_sources` only restores sharing after decode. A reachable root with 255 empty direct children and a 256 KiB source name writes 64 MiB of identical name bytes alone. Consider a deterministic source-name table indexed by first occurrence on a future format revision. This is a space tradeoff and would change snapshot contents.
- **Small maintenance issues.** `parse_locals` loops backward over every new slot checking u8 addition before `add_local` checks the actual count. Index 255 fits u8 but would require 256 slots, so the former check alone is insufficient. The existing `ensure_local_capacity` expresses the whole count condition directly. `decode_string_escape` peeks ahead at numeric digits and then processes them again through `decoded_until`. A single advancing cursor could remove the second accounting path while retaining deferred closed-string errors. The fallback after the normal-exponent assertion in `scale_finite_by_power_of_two` is unreachable from the current hex parser. Its claim to be correct anyway has limits, since the second exponent clamps to 1 for very negative scales. A normal-only helper could state its actual domain.

I found no separate concurrency or partial-publication defect in the frontend. Parser state, literal indices, pending writes and unfinished children are local to the compilation. Errors abandon the whole tree. The global list survives through Program ownership and is absent from runtime bytecode. The missing location seal above concerns propagation of a failed compile through a continuing host.
