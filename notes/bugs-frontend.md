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
