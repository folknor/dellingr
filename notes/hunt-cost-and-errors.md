# Hunt report: cost-and-errors

Read at bb6b4c9. Read-only: nothing was built or run, so every expected value
below comes from reading the code, not from an execution.

Summary: one behavioural contract violation in the cost model (section 1), two
error-surface defects (2 and 3), one sealing gap (4), and a set of public or
binding documentation claims that the code no longer keeps (5 to 9). The meter
itself, the event schedule on its success paths, the typed regions, the leaves
and the limits held up; section "Checked and found sound" lists what was
followed, so the absence of findings there can be judged.

## 1. Math functions charge an argument error that `docs/budget.md` says is free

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

## 2. A host error's own line is published next to the Lua chunk's name

Severity: low to medium. Confidence: high on the behaviour.

Claims broken: `Error::source_name` ("Chunk name attached to this error ... if
it came from named source") and `Error::line_num` ("line number where the error
surfaced"). `Error`'s `Display` also states the rule outright: "Take the source
and the line from the SAME record", because a host `RustFunc` may return an
`Error` carrying its own line, "which says nothing about the Lua chunk whose
name is about to be printed next to it".

`Display` keeps that rule. The accessors do not. `Error::new(kind, line,
column)` is public and there is no public way to attach a source name. When a
callback returns such an error:

- `State::locate_error` (`src/vm/eval.rs`) sees `line_num() != 0` and keeps the
  host's line and column;
- `State::host_error` (`src/vm.rs`) then calls `attach_source_name_if_absent`,
  which fills in the calling Lua chunk's name, since only a compile error is
  sealed.

Example: a config-parsing callback returns `Error::new(HostError(..), 500, 7)`
and is called from line 3 of `a.lua`. The error, and the one `on_error` sees,
has `source_name() == Some(b"a.lua")`, `line_num() == 500` and `column() == 7`,
while `to_string()` starts `a.lua:3:`. A host that builds its own diagnostic
from the accessors (the obvious use of three accessors that sit side by side)
reports `a.lua:500:7`, a place that does not exist.

A related leak in `Display`: for an unnamed chunk the `same_site` test compares
only line numbers, so a host error whose foreign line happens to equal the Lua
frame's line prints the host's column beside the Lua line.

Fix: treat location as one unit. Either an error arriving with its own line
keeps an absent name (seal it as a compile error is sealed), or the VM replaces
line, column and name together. A single `Location { source, line, column }`
in place of three independently filled fields would make the splice
unrepresentable, and would also absorb `sealed_location`.

## 3. A missing string-library argument is reported as a supplied `nil`

Severity: low. Confidence: high.

Claim broken: `ArgError::received`, "Lua type the caller actually supplied".
For an absent argument every other validator records `None` and renders
"got no value".

`State::check_type_in` (`src/vm_aux.rs`) reads the argument through
`State::typ`, which answers `Nil` for an absent slot, and stores
`Some(received_type)`. So:

- `string.upper()` gives `received() == Some(Nil)` and
  "bad argument #1 to 'upper' (string expected, got nil)";
- `math.sin()` gives `received() == None` and "... (number expected, got no
  value)";
- `string.format()` special-cases the empty call (`format`,
  `src/lua_std/string_format.rs`) to say "got no value", so two functions of
  the same library disagree.

Affected: arguments 1 and 2 of `sub`, `upper`, `lower`, `reverse`, `len`,
`find`, `match`, `gmatch` and `gsub`. The comment on `check_type_in` describes
the behaviour as intended, but the public accessor's documentation and the
`format` special case say otherwise. For a script author the two cases have
different causes (forgot the argument, against passed a variable that is nil),
which is the reason the distinction exists elsewhere.

Fix: test `get_top()` in `check_type_in` as `check_type` does and pass `None`;
the special case in `format` then disappears.

## 4. One compile error leaves `Program::compile` unsealed

Severity: low. Confidence: high on the code, low on anyone meeting it.

Claims broken: `reference/error-reporting.md`, "An error leaving compilation
has its location sealed ... a locationless refusal such as an oversized source
name has no prefix", and the doc of `Error::seal_location`, "Applied once, to
every error leaving compilation".

The seal is applied in `compiler::compile_with_globals`. `Program::compile`
(`src/lib.rs`) returns `State::float_environment_error()` before calling it, so
`UnsupportedFloatEnvironment` from compilation is not sealed. A Rust callback
that compiles in a changed environment and returns the error through Lua gets
the calling frame's line and source name on it, unlike `SourceNameSizeExceeded`
from the same call. Seal in `Program::compile`, or make the check inside
`compile_with_globals`.

## 5. `Program::compile` documents constant folding that does not exist

Severity: low, public documentation. Confidence: high.

`src/lib.rs`: "Compilation parses numerals and folds constant arithmetic, so an
unsupported floating-point environment on the calling thread is refused".
Nothing folds: `docs/budget.md` ("Nothing is constant-folded"),
`docs/determinism.md` ("The compiler never constant-folds"), the parser
(`parse_unary`, `parse_pow`, `ChainBuilder`) and `Generator::arith` all agree.
An embedder reading the rustdoc concludes that `60 * 1000` is free, which is a
wrong statement about what a script costs. Numeral parsing alone justifies the
environment check.

## 6. `ScopeCost::units` documents fewer opcodes than it counts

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

## 7. The analysis caveat leaves out two charges dispatch makes itself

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

## 8. `docs/limits.md` says "never silently truncated", and one limit truncates

Severity: low. Confidence: high.

"Source limits" opens with "Violations are reported as errors at load time,
never silently truncated." `limits::MAX_CHUNK_NAME_BYTES` is a source-derived
limit that is applied by truncation: `finalize_at_depth` (`src/compiler.rs`)
cuts a function's diagnostic name to 4 KiB at a character boundary, with no
error. Tracebacks and `StackFrame::function_name` then carry the shortened name.
The behaviour is deliberate and harmless (the constant's own doc says "bytes
retained", and `name_limits.rs` pins it); the page's absolute is what is wrong.

The page also never mentions `MAX_CHUNK_NAME_BYTES`, `MAX_SOURCE_NAME_BYTES`
(whose violation has its own `ErrorKind`), `MAX_SAVE_IDENTIFIER_BYTES`,
`MAX_ENGINE_VERSION_BYTES` or `MAX_ENVIRONMENT_TOKEN_BYTES`, all public
constants of the module it documents.

## 9. Stale statements about removed mechanisms

Severity: trivial each. Confidence: high. Each asserts something the code no
longer has.

- `src/limits.rs`, module doc (rendered on docs.rs): "The existing public paths
  for its cost-batch interval and pattern-cache capacities remain as forwarding
  constants below." There is no cost-batch interval. `COST_CHECK_INTERVAL` was
  removed in 0.8.0 (CHANGELOG), and only the two pattern-cache constants
  forward.
- `src/limits.rs`, `MAX_SOURCE_BYTES`: "Matches the Lua string limit so `load`
  can compile any otherwise valid VM string." There is no Lua `load` (README,
  "Won't implement"), and `State::load` takes a compiled `Program`.
- `src/vm/eval_control.rs`, `tfor_fast_step`: the step needs no "published cost
  batch", and the arm charges the advance "through its batch". `Frame::charge_at`
  says there is no pending batch anywhere.
- `tests/fixtures/cost_golden.txt`: "spanning the 64-unit batch boundary", with
  the row name `arith_error_after_batch_flush`. The comment is outside the
  fingerprint, the row name is inside it. `mid_run_budget_reset_sees_a_flushed_meter`
  and the heading of `reentrant_opcode_accounting.rs` ("batched-cost behavior")
  are the same leftover.
- `src/compiler/parser/expr.rs`, `parse_unary`, cites `docs/budget.md`,
  "Arithmetic". The page has no such section; the text is in its introduction
  and "The event schedule".

## Laterals, not defects under the project's own rules

- **Free small-integer arithmetic through `unpack` and `select`.** `unpack` is
  free and does its own index arithmetic, and `select("#", ...)` is free. With
  one reusable empty table `E`, `select("#", unpack(E, b, a))` is `a - b + 1`,
  a vararg helper that drops its first argument gives `a - b`, and
  `select("#", nil, unpack(E, 1, n))` is `n + 1`, all at zero cost for results
  up to the 255-value cap. `docs/budget.md` excludes this by definition ("the
  same work" is the same specified operations, not the same answer; lookup
  tables compute anything for free), so it is not reported as a violation. It
  is worth a conscious decision because the README gives "a free spelling of
  arithmetic" as the reason `string.rep`, `byte` and `char` are absent, and
  this pair is one.
- **`TooManyRegisters` has no column.** `docs/compatibility.md` says "Syntax
  errors carry a column, `chunk:line:column:`". This one is built with column 0
  (`Parser::finish_chunk`), so it renders `chunk:line:`. It needs a function of
  more than 65534 registers.
- **Host work before the refusal in a raw `table.sort`.** At a spent budget the
  call copies the whole array part and only then charges `TableSort`
  (`State::table_sort`). The length is known before the copy, and the
  metamethod path charges before reading. Charging first would make a refused
  sort cost no host work. Observable only if the copy itself fails with
  `TableGrowthFailed`, which currently wins over the budget error.

## Checked and found sound

Followed through the code without finding a divergence from the contract:

- `Fuel`: the crossing charge, refusal at a spent budget, zero weights at a
  spent budget, negative and `i64::MIN` budgets, count-only saturation, Off,
  `fits`/`debit`, `charge_run` against the one-at-a-time loop, `admissible`,
  and the snapshot field validation.
- Event parity between spellings on success paths: `..` against
  `string.format`, `table.concat` and `gsub` (string, template, function and
  table replacements); `table.insert(t, v)` against `t[#t + 1] = v`; positional
  `insert` and `remove`, raw and through metamethods, with the partial shift a
  refusal leaves; `rawset`, global and `_G` stores; `table.pack` against its
  constructor; the `ipairs` advance in the callback, the dispatch fast step and
  the typed region; the numeric `for` step in dispatch and in regions.
- Typed loop regions and numeric leaves (`src/vm/numeric_loop.rs`, the runners
  and entry checks): the fast segment's bound covers every path and static
  callee, a method's leaf weight is tested beside the remaining bound, partial
  exits debit exactly the completed prefix, a store resolves its slot before
  charging, and an `ipairs` step handed back to `TFOR_CALL` is not charged
  twice. The recognizer was only read where it assigns charges.
- Library leaves: each declines before any side effect, and multi-event leaves
  commit only when no event could be refused.
- The pattern matcher's batched kernels against their scalar steps at the
  budget edge, and the plain scan's clipped windows.
- Static analysis reads the same opcode declarations as dispatch; the
  saturation and overflow arguments hold.
- Error reporting: one `on_error` per error at each boundary, location filled
  from the suspended call site, tail-call markers, `error` levels counting only
  surviving Lua frames, method-call argument numbering settled by the innermost
  callback, and `library_function` attribution of the default sort comparison.
- Limits: call depth, native call depth, metamethod units (including cached
  routes, which take the units an uncached walk takes), the stack cap at
  admission and at open results, string growth checks, argument and result
  widths, format directive and field limits, `tonumber` bases, and the sort and
  shift length limits.
