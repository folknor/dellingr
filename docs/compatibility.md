# Compatibility with reference Lua

This page describes deliberate differences from Lua 5.2 and 5.4. Judge an
unlisted difference by its effect on determinism, the cost model or script
authors (for example, wrong results or misleading errors). The README lists
omitted features under "Won't implement".

`brokkr check` compares the output of every example with Lua 5.2 and 5.4
(the example corpus tests in `tests/integration/corpus/run_examples.rs`). An
example diverging from both references carries a `-- DIFF:` comment and
its exact expected output as `-- EXPECT:` lines, since no reference can judge
it. Only differences the reference releases themselves determine go there;
host-dependent ones, such as NaN rendering below, are pinned by Rust tests.

## Numbers

- Numbers are f64 only. There is no integer subtype.
- Default number conversion in `tostring` and `string.format`'s bare `%s` uses
  Lua 5.2's `%.14g` (`0.3`, `1e+15`, `-0`). Whole-valued floats lose Lua 5.4's
  trailing `.0`. Bare `%g` uses six significant digits, so
  `string.format("%s %g", 1234567, 1234567)` gives `1234567 1.23457e+06`.
- `%` uses Lua 5.4's `fmod` and sign-correction rule, not Lua 5.2's
  `a - floor(a / b) * b`; for example, `1 % 0.1` is `0.1` here and `0`
  in 5.2. Since every number is an f64, `% 0` returns NaN even for
  whole-valued operands; Lua 5.4 raises an error for integer `% 0`.
- NaN's sign bit is ignored. `tostring` and bare `%s` print `nan` even on hosts
  where reference Lua prints `-nan` for `0/0`. In `string.format`, `%+f` prints
  `+nan`, `%G` prints `NAN` and `%q` prints `(0/0)`.
- `tonumber(s, base)` accumulates in floating point, as Lua 5.2 does. Lua 5.4
  wraps to a 64-bit integer.
- Hex literals without a radix point or binary exponent are parsed as f64,
  not wrapped to a signed 64-bit integer: `0xffffffffffffffff` is about
  `1.8e19`, as in Lua 5.2; Lua 5.4 wraps it to `-1`. The same applies to
  `tonumber("0xffffffffffffffff")`.
- `math.sin`, `cos`, `tan`, `asin`, `acos`, `atan` (one and two arguments),
  `atan2`, `exp`, `log` and the `^` operator are correctly rounded and
  computed in-crate rather than by the C library, so the last bit can differ
  from reference Lua, whose results come from the host libm. See
  `determinism.md`.
- `math.log(x, base)` uses Lua 5.2's general-base calculation: `log10(x)` for
  base 10, otherwise the quotient of two correctly rounded natural logarithms,
  which is not itself a correctly rounded `log_base`. The last bit can differ
  from Lua 5.4 (for example `math.log(3, 2)`, where 5.4 uses `log2`).
- `math.random` uses the in-crate seeded generator, so its stream differs from
  reference Lua's.
- `math.random(0)` raises an empty-interval error. Lua 5.4 instead returns a
  random integer covering the full 64-bit range, which this f64-only VM cannot
  represent as an integer result.
- Table keys that are integers stop being distinct beyond +/-2^53. See
  "Table library" below.

## Coercion

String-to-number coercion is not implicit in:

- arithmetic;
- numeric `for` control expressions;
- numeric library arguments: `math.*`, `select`, string indices, table
  positions, `tonumber`'s base, `math.random`.

`string.format`'s numeric conversions accept numeral strings, as reference Lua
does.

## Library arguments

- Integer arguments must be numbers with an exact integer value that fits a
  64-bit signed integer. That covers string and table positions, `gsub`'s
  count, `select`'s index, the `ipairs` iterator's control, `error`'s level, `tonumber`'s base,
  `math.random`'s bounds and `string.format`'s integer conversions. Anything
  else, `1.5` or `2^63` alike, raises `bad argument #n to 'f' (number has no
  integer representation)`, as in Lua 5.4; Lua 5.2 truncates `1.5` to `1`. A
  numeral string is a type error (see "Coercion"), except in
  `string.format`.
- `string.gsub(s, pattern, repl, n)` with a negative `n` replaces nothing and
  returns `s` and `0`, as with `n = 0` and as in Lua 5.4. Lua 5.2 treats a
  negative `n` as no limit. An absent or nil `n` is unlimited.
- `string.gmatch(s, pattern, init)` accepts Lua 5.4's optional `init`, with
  the same position rules as `string.find`. Lua 5.2 has no `init` and
  ignores a third argument.

## String library

- `gsub` and `gmatch` use Lua 5.4's empty-match rule: an empty match ending
  where the previous accepted match ended is skipped. Thus
  `("abc"):gsub("%a*", "-")` returns `"-", 1`, and
  `("abc"):gmatch("%a*")` yields only `"abc"`; Lua 5.2 returns `"--", 2`
  and yields a final empty match.
- `string.format` accepts `%p` and uses Lua 5.4's `%q` behavior: `%q` renders
  numbers, nil and booleans as Lua literals, while 5.2 quotes a number as a
  string and rejects nil and booleans. Flags and precision are validated for
  each conversion; an invalid combination raises "invalid conversion
  specification", while 5.2 passes it to `sprintf`.
- In a `gsub` replacement, `%` followed by a byte that is neither a digit nor
  `%` raises "invalid use of '%' in replacement string". Lua 5.2 inserts the
  following byte literally.

## Control flow and syntax

- A numeric `for` with a zero step skips its body in both directions. Lua 5.2
  skips an ascending range but loops forever on a descending one. Lua 5.4
  raises an error.
- Numeric `for` controls are f64. Beyond 2^53, adding a nonzero step can stop
  changing the control: `for i = 9007199254740991, 9007199254740993 do ...
  end` never terminates here. Lua 5.2 has the same floating-point loop
  behavior; Lua 5.4 reads those integer literals as integers and its integer
  loop completes this range (with `2^53` operands it is a float loop there
  too).
- A numeral immediately followed by an identifier character is malformed, so
  `3or 4` and `1e5or` are rejected as in Lua 5.4; Lua 5.2 accepts `3or 4`.
  As in both references, a numeral also runs on through glued dots, so
  `1..2`, `1...2` and `1.5..x` are malformed numbers, not concatenations.
- A `(` on the following line continues a call. Lua 5.2 rejects this as
  ambiguous syntax; Lua 5.4 accepts it.
- Table constructors accept leading and lone comma or semicolon separators,
  for example `{,}` and `{;}`. Lua 5.2 and 5.4 reject those forms.
- `_ENV` is not a variable. Every variable use of the name - reading it,
  assigning it, and declaring it as a local, parameter, loop variable or
  function name - is the syntax error "the special name '_ENV' is not
  supported", so there is no lexical environment rebinding. Field names such
  as `t._ENV` remain ordinary.
- `goto` remains a reserved word and raises "the 'goto' keyword is not
  supported". Goto statements and labels are not implemented, and the spelling
  cannot be used as an identifier.
- Lua 5.4 `\u{XXXX}` string escapes are rejected as invalid escape sequences.
  The `<const>` and `<close>` local attributes are absent and raise syntax
  errors.
- Errors kill the callback. There is no `pcall`, `xpcall` or `assert`.

## Errors

- `error(v, level)` adds the `chunk:line:` position only when `v` is a
  string, as Lua 5.4 does; Lua 5.2 also adds it to a number, so `error(42)`
  renders `42` where 5.2 renders `chunk:1: 42`. The level is validated for
  every value, as in both references.
- A table or function passed to `error()` is rendered when it is raised: its
  `__tostring` runs then, before the level argument is validated, so an error
  inside that handler (or its cost) wins over a bad level. Reference Lua keeps
  the value itself and renders it only if the host does. A value without
  `__tostring` renders as `tostring` would (`table: 0x1`, `nil`, `true`),
  where the reference interpreter prints `(error object is a table value)`.
  The host gets the typed value either way (`ErrorValue`).
- Syntax errors carry a one-based byte column, `chunk:line:column:`.
  An invalid character points at its first byte, including when it spans
  several UTF-8 bytes. An undecodable byte points at itself.
- When the parser reaches the end of the source where it needed a token, the
  error is `unexpected <eof>` (`SyntaxError::UnexpectedEof`, which
  `Error::is_recoverable` reports), where reference Lua names what it
  expected, for example `'end' expected near <eof>`. A short string, numeral
  or long comment that ends incomplete at EOF keeps its own diagnostic
  (`unfinished string`, `malformed number`, `unfinished long comment`).
- `Error::is_recoverable` also reports a short string or number that ends
  incomplete at EOF. The claim is about that last token alone, whether or not
  the preceding tokens would let the completed source parse: `local "abc` and
  `local 1e` are both recoverable. A short string broken by a line break
  remains nonrecoverable, and so does one that reaches EOF after a malformed
  escape (`"\q`, `"\256`, `"\xG`): it reports that escape error, at its
  backslash. An escape EOF cut short (`"\x4`, `"\25`) is still recoverable.
- A final `~` can become `~=` (`SyntaxError::UnfinishedNotEqual`). Where an
  expression is required, a final `.` can start a fraction and `..` can become
  `...` in a vararg function or the main chunk. Either dot prefix can also
  start a vararg parameter. These incomplete dot tokens report
  `SyntaxError::UnfinishedDots` (`unexpected symbol`). Both the tilde and
  dot cases are recoverable. Append directly, since even a space or newline
  ends the token.
  This hint does not cover every possible extension, such as turning a name
  into a keyword in `return 1 an` by appending `d 2`.
- Lexer errors (`malformed number`, `unfinished string`, invalid escapes)
  name no `near` token; a malformed number's column is its first byte
  instead. A missing closing bracket on a later line does not add reference Lua's `(to close '(' at line N)`. The parser's other
  errors (`unexpected symbol`, `syntax error`, `'X' expected`, `'=' or 'in'
  expected`, `function arguments expected`, each `near` the offending token)
  use the reference wording.

## Globals and metatables

- Global `unpack` exists, as in Lua 5.2, alongside `table.unpack`.
- `pairs` ignores `__pairs`, which Lua 5.2 and 5.4 honor.
- `ipairs` ignores `__ipairs`, which Lua 5.2 honors; Lua 5.4 also ignores it.
- `ipairs` requires a table. Lua 5.4 accepts any value and indexes through
  `__index`, so `ipairs("abc")` yields nothing; Lua 5.2 also requires a table.
- `ipairs` reads each item through `__index`; Lua 5.2 reads those items raw.
- `getmetatable(_G)` returns `false`, not `nil`. `_G` is the global table
  itself (`pairs`, `next`, `rawget` and `rawset` see every global), but it
  carries a protected metatable that changes nothing else:
  `setmetatable(_G, ...)` raises "cannot change a protected metatable".
- Global variable access is raw: it never consults the global table's
  metatable, as reference Lua's `_ENV` access does. Scripts cannot give it
  one; a host that installs `__index` or `__newindex` there through the raw
  table API affects `_G.x` field access only, not `x`.
- `with_restricted_env` filters the initial raw entries of the global table
  and keeps its metatable. If only `_G` is whitelisted, a missing global `x`
  reads as nil while `_G.x` can still resolve through a host-installed
  `__index`. Restoring the outer contents discards writes to the temporary
  entries. Mutations to shared tables persist, including writes redirected
  to another table by `__newindex`.
- In `pairs(_G)`, a global set to nil and later redefined keeps its earlier
  place before `State::seal_globals`. After sealing, it keeps that place only
  until compaction removes its tombstone (see "State-local growth" in
  `limits.md`); redefining it afterwards puts it at the end. The library
  tables (`math`, `string`, `table`) and the string metatable follow the same
  rule. Order is deterministic either way; reference Lua's is unspecified.
- All strings share one metatable, as in reference Lua.
  - `getmetatable("")` returns it.
  - Its `__index` is the string library by default.
  - Method calls such as `s:upper()` resolve through the metatable's current
    `__index`, not through the global `string`. Rebinding or clearing the
    global does not affect them, and they keep working during
    `with_restricted_env` calls.
  - A `__tostring` set on it applies to `tostring(s)`, `print(s)`,
    `string.format("%s", s)` and the host's `tostring_bytes` and
    `to_string_with_meta`, but never to a string passed to `error()`, which
    is the error value itself, as in reference Lua. A
    `__call` makes strings callable as `s(...)`; a non-function `__call`
    chains as in Lua 5.4 (5.2 rejects it).
  - `setmetatable` on a string is an error.
  - Snapshots save the metatable as an environment object (token
    `string.metatable`). See `save-state.md`.
- Arithmetic, comparison and concat metamethods are not implemented. Index,
  newindex, call, len, tostring and metatable-protection fields are. Chains of index, newindex and
  non-function call steps are bounded by `limits::MAX_METAMETHOD_DEPTH`; an
  `__index` or `__newindex` table that answers or stores in its own contents
  is not a step of its own (see `limits.md`).

## Character classes and locale

- Pattern classes (`%a`, `%l`, `%s`, `%w`, ...) and number-parsing whitespace
  are fixed ASCII, the same on every host. Reference Lua follows `setlocale`,
  so under a Latin-1 or similar locale it can classify bytes 0x80..0xFF as
  letters where dellingr never does. Compare against reference under an
  ASCII-only locale such as `C`.

## Function identity

- Host (Rust) functions are equal when they are the same entry of the State's
  function table, not when they share a code address as light C functions do
  in reference Lua. Each `add_rust_fn` or `register_rust_fn` call creates a new
  function, so one Rust function added twice, or registered under two ids,
  gives two unequal values; pushing one handle repeatedly gives equal values.
  Identity is therefore the same in every build, whatever the optimizer or
  linker merges.
- Global `unpack` and `table.unpack` share their implementation but are two
  functions: `unpack == table.unpack` is false. In Lua 5.2 it is true.

## Table library

- `table.sort` requires a non-nil comparator to be a function even when the
  table has length 0 or 1, as in Lua 5.2. Lua 5.4 accepts those calls without
  checking the unused comparator.
- `table.insert`, `remove`, `concat`, `unpack` (global `unpack` too) and
  `move` honour `__len`, `__index` and `__newindex` as in Lua 5.4. Library
  writes share the VM's metamethod depth limit.
- `table.sort` also honours them, but reads every element first, sorts a
  copy, then writes everything back. Reference Lua interleaves
  handler reads and writes during its quicksort, so a handler that observes
  call order sees a different sequence. Stable handlers and a consistent
  comparator give the same sorted values. Tie order is unspecified. The
  copy holds one value per position of the `__len` range, nils included, so
  a huge range whose reads return nil still needs memory for every
  position, and a range too large to hold fails with `TableGrowthFailed`
  during the reads.
- The heap sort does not detect an inconsistent comparator or raise "invalid
  order function for sorting"; reference Lua's quicksort can diagnose it.
- On the raw path, comparator writes to the array can be overwritten by the
  sorted snapshot's writeback, and a metatable attached during comparison is
  not used for that writeback. Lua does not specify these comparator mutations.
- Integer keys are f64, and beyond +/-2^53 consecutive integers stop being
  distinct keys. The functions that walk a range of keys therefore refuse a
  range of two or more keys that reaches outside -2^53..2^53 (inclusive),
  raising `<function> range exceeds the exactly representable integer keys`
  instead of reading or writing keys that round onto each other. That
  applies to `table.concat` and `unpack` (global or `table.`) over `i..j`,
  to `table.move`'s source and destination ranges, and to the shifted range
  of a metamethod-driven `table.insert` or `table.remove`. The `ipairs`
  iterator's step from its control to the next key is such a range: a control
  outside -2^53..2^53 (upper bound excluded) raises
  `ipairs range exceeds the exactly representable integer keys`. A range of one key
  passes this check wherever it lies, as long as the key itself is an exact
  f64 (an append one past a huge `__len` can fail it); an empty range never reaches it,
  and the functions' other argument checks still apply first. Lua 5.4 has
  integer keys and walks such ranges; for `unpack` it returns the missing
  elements as nils.
- `table.concat` reports a non-string, non-number element with its type and
  index, in the reference wording.
- Field misses on plain tables return nil. There is no implicit table-library
  lookup and no `t:insert(...)` sugar.

## Cost-related differences

These have no reference-Lua analogue. See `budget.md`.

- `while true do end` is free; a numeric `for` pays its step, an add.
- Every spelling of the same operation pays the same events: global stores
  are table writes, number-text conversions are charged wherever they happen
  (`..` with a number operand, `tostring`, `tonumber` of a string,
  `print(n)`), each join of a string is charged, and the table library pays
  per write it makes. Bytes read and produced are free, except that
  `string.upper`, `lower` and `reverse` pay one unit per byte they
  transform; pattern matching pays per matcher step or substring-scan
  comparison, an empty pattern one step per match. Global `unpack` and
  `table.unpack` are free regardless of elements visited.
- Nothing is constant-folded: `60 * 1000` and `-5` run, and are charged, at
  runtime.
