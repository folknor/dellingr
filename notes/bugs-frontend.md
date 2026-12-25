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
