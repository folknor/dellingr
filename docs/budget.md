# Cost budget

The budget is a game-design instrument, not a CPU meter. Charges are design
decisions. Host work out of proportion to its charge is a performance
concern, not a cost-model defect.

**The same work costs the same however it is spelled.** Verbose code must
not cost more than terse code, and obscure code must not cost less. "The same
work" means the same specified operations, not the same answer: the budget
prices a schedule of primitive events (see "The event schedule"), and every
spelling that performs an event, an operator, a library call, a library
function the dispatch loop runs itself or a typed loop region, charges it
identically, under the default weights and under any other. Extracting a
helper, naming an intermediate or any other legible refactor performs the
same events, so it costs the same. Reads, moves, comparisons, calls and
control flow are not events and are free.

Nothing is constant-folded: `60 * 1000` performs the multiplication at
runtime and costs what `local k = 60; x = k * 1000` costs, and `-5` is a
negation of `5`, like `-k`. Every such operation is charged at its own
site each time it runs. Inside a typed loop region the VM may compute a
value from literals once per entry and reuse it on later passes; that
saves time only, and changes no charge, refusal point or result.

## The event schedule

Each event is one `Charge`, weight 1 under the default model:

- **Arithmetic result** (`Add`, `Sub`, `Mul`, `Div`, `Mod`, `Pow`,
  `Negate`): the operators, the numeric `for` step on every `FOR_LOOP`
  execution (the one that ends the loop included, as a `while` loop's
  `i = i + 1` adds on its last pass), the `ipairs` index advance on every
  step (the last one, which finds nil, included; the iterator called
  directly too), an append's `#t + 1` in `table.insert`, and a negation
  `math.abs` makes.
- **Table write** (`TableWrite`): constructor fields, indexed and field
  stores, global stores (`x = v` writes `_G` as `_G.x = v` does), `rawset`,
  and library writes, except the writeback `TableSort` covers and the
  elements `table.pack` stores (`ArrayElement`).
- **New table** and **array element** (`NewTable`, `ArrayElement`): a
  constructor or `table.pack`, and the elements its array batch stores (all
  at once).
- **Number to text** (`NumberToText`): a number rendered as text, wherever
  it happens: `tostring(n)`, each number operand of `..`, a numeric
  `string.format` directive or `%s` of a number, a number argument to the
  string library (`string.len(n)` included), a number element or separator
  of `table.concat`, `print(n)` (host output is free; the rendering is not),
  a number a `__tostring` handler returns, a `gsub` replacement that is or
  returns a number, and a position capture a `gsub` template writes. The
  rule attaches to the conversion, not to the operator: `"x=" .. n` and
  `"x=" .. tostring(n)` both cost 2, `"x=" .. s` costs 1.
- **Text to number** (`TextToNumber`): `tonumber` of a string (with or
  without a base, whether or not it parses), a numeral string given to a
  numeric `string.format` directive, and a numeral string a `__len` handler
  returns to the table library. `tonumber` of a number is free.
- **Join** (`Join`): each boundary between the pieces of a string being
  built, explicit empty pieces included. A `..` chain of k operands pays
  k - 1 (`"" .. s` pays 1); a `string.format` template pays its pieces minus
  one, by its grammar (each maximal literal run, `%%` escapes inside it, and
  each directive); `table.concat` pays its pieces minus one, a given
  separator (an explicit `""` included) counted as a piece; `gsub` pays its
  output's pieces minus one (each nonempty run of unreplaced subject bytes
  and each replacement) plus, per template application, that template's
  pieces minus one by `string.format`'s grammar (each `%N` a piece).
- **Substring** (`Substring`): `string.sub`, and `%s` with a precision.
- **Number to byte** (`NumberToByte`): `string.format`'s `%c`.
- **Pattern matcher step** and **substring scan comparison** (`MatchStep`,
  `ScanCompare`): the work a pattern match or a plain search does, whichever
  function runs it.

Library functions with no primitive spelling have a published price of their
own: one unit per call of `find`, `match`, `gmatch` (at creation) and
`gsub`, one per input byte of `upper`, `lower` and `reverse`, one per valid call
of each math function but `abs`, `min` and `max`, one per `%q` quoting a
string (`FormatQuote`), and `table.sort`'s length up front. "Native charges"
lists each function's events.

Free: reads, moves, comparisons (string `<` and `==` included), `#`,
`select("#", ...)`, calls, control flow, `tostring` and `%s` of a string,
and host output.

Counts and positions a library call returns charge the event they stand in
for: the search that found them. Each `find` bound, `()` capture and `gsub`
count is backed by the matcher steps or scan comparisons of its match, and
a match is never free: matching the empty pattern (or an empty needle,
plain or not) at a position is one `MatchStep`. Counting itself is not an
event, as `#` and `select("#", ...)` are not.

Index arithmetic inside a call is part of its specified operation and
charges no arithmetic event: a negative index read from the end (`sub`,
`find`, `match`, `gmatch` `init`, `select(-k, ...)`), the end bound `find`
returns, and the keys a positional `table.insert` or `table.remove` shifts
through. A relative index picks a coordinate convention; the call prices
what it then does (its extraction, search or writes). Arithmetic the script
writes to compute an index pays its own events (`s:sub(#s + i + 1)` pays two
`Add`s that `s:sub(i)` does not), as the two are different spellings, not
the same operation. The one exception is the two-argument
`table.insert(t, v)`, whose operation is defined as the append
`t[#t + 1] = v` and pays its `Add`.

Outside the rule by its own terms: comparing a string against constant
prefixes identifies its first byte for free (`sub(s, 1, 1)` costs 1), and
branch trees and lookup tables compute anything from free comparisons and
reads. Likewise `unpack` and counting are free, so with a plain empty table
`E`, `select("#", unpack(E, b, a))` gives `a - b + 1` for free when the range
is nonempty and fits the result cap. "The same work" is the same specified
operations, and comparisons, reads, counting and control flow are not
spellings of priced events, so the schedule does not price this and does not
try to.

## Mechanics

- `cost_used` counts everything charged. `set_cost_budget` sets a finite
  budget; without one, cost is counted only. `set_cost_budget` returns
  `ErrorKind::CostingOff`, changing nothing, on a State whose costing is off
  (see "Configuring costs").
- The finite limit and remaining balance are signed (`i64`). The operation
  that crosses the budget completes; the next costed operation fails.
- `cost_used` saturates at `u64::MAX`. With a finite budget,
  `cost_remaining` subtracts that reported total from the limit, saturating
  at `i64::MIN`. Without a budget it returns `i64::MAX`. For example, a
  count-only meter accepts `consume_cost(u64::MAX)` followed by
  `consume_cost(1)`. A fresh budget of 2 admits 1 followed by `u64::MAX`
  because the second charge starts with room left. Both report
  `u64::MAX` used. Only the finite budget blocks the next positive charge.
- Every charge, opcode and native alike, is debited from one live balance as
  it is made; nothing is held back to settle later. `cost_used` after a
  failed callback counts every executed costed opcode, and the meter read at
  any point (from a Rust callback, a metamethod handler or an iterator, or
  after an error) includes all charges up to the saturation limit.
- `set_cost_budget` also zeroes `cost_used`. Calling it from a Rust callback
  mid-run is supported: the reset sees every charge made before it, and the
  Lua caller continues against the new budget.
- A site that makes several events admits them one unit at a time in its
  own order. A `..` charges its conversions then its joins before it runs
  (all at once when their sum is strictly below the remaining budget).
  Rewrites preserving event order stop at the same event. Reordering the
  same events preserves the completed total but can change the prefix a
  budget admits. With `NumberToText` weighted 5 and `Join` weighted 1,
  `return 7 .. "a" .. "b"` and `local suffix = "a" .. "b"; return 7 .. suffix`
  both cost 7. At budget 1 the first spends 5 on the conversion and refuses
  the first join. The second spends 1 on the suffix and refuses the conversion.
- `string.format` and `table.concat` charge each conversion as its piece
  renders and their joins once the result is built. `gsub` admits its steps
  as it searches, a template's joins once the application is built and each
  output piece's join once that piece is built, before the next search.
  In all three functions a number conversion, including a replacement result
  or a template's position capture, is charged before checking whether the
  rendered piece fits. A size error keeps that charge. A spent budget
  refuses the conversion first.
- A library write that pays a `TableWrite` is admitted before it is made. A
  shift stopped partway by the budget leaves the writes it paid for, as the
  hand-written loop would.
- Loading a snapshot restores the saved counters. Call `set_cost_budget`
  afterwards.
- Stack-cap enforcement charges nothing.

## When the budget runs out

A charge the budget refuses ends the callback with an error. This is the
intended outcome, not a failure mode to recover from: a script that spends its
budget has made its move for this call. Reaching or crossing the budget does
not fail by itself (see "Mechanics"), so a call that spends exactly its budget
and has only free work left returns normally. There is no pause or resume
across calls (a script that could carry work into the next call would get
extra budget), and Lua has no `pcall` to catch the error.

- **The error.** The call returns `ErrorKind::BudgetExceeded { used, budget }`,
  which a host matches on to tell exhaustion from a script bug. `used` counts
  every admitted charge, including the one that crossed the budget or, for a
  per-unit charge, the admitted prefix of units; the refused charge is not
  counted. The error unwinds like any runtime error, and
  `HostCallbacks::on_error` reports each error once.
- **What persists.** Nothing is rolled back. Every side effect that completed
  before the refusal stays: global and table writes (including the partial
  table mutation of a per-unit library call, such as the elements
  `table.move` copied), and host callbacks made and whatever they changed.
  Charged work need not have produced a retained result, and values reachable
  only from the unwound frames become garbage. The stack loses the callee,
  its arguments and any partial results, as on any error (see `State::call`).
- **The State remains usable.** Exhaustion does not poison it. The budget
  belongs to the State, not to the call, so a spent budget stays spent: the
  next costed operation of any later call is refused the same way, while free
  work still runs. Call `set_cost_budget` before the next call to give it a
  fresh budget. A snapshot saved after the failed call holds the reachable
  mutations and the spent counters, not the interrupted execution; loading it
  does not replenish the budget either.
- **A Rust callback that swallows the error** (one that runs Lua through
  `State::call` and returns `Ok`) does not cancel its caller: the Lua caller
  continues, and is refused again at its next costed operation while the
  budget stays spent, which raises and reports a new error. A host that wants
  the whole outer call to fail propagates the nested error.
- **Exposing the remaining budget to scripts.** The VM has no script-side
  accessor. A host that wants one registers its own function that returns
  `State::cost_remaining()`. A Rust callback sees the live balance because every
  opcode the caller ran has already been charged.

## Static opcode charges

Each opcode declares one charging rule in the opcode table (`OpcodeCharge` in
`src/instr.rs`): free, one unit of a `Charge` per execution, for `SET_LIST`
alone one unit per element it stores, or for `CONCAT` alone one unit per
join. Dispatch and static analysis both read that declaration. These rows
give each opcode charge's static cost under the default cost model, where
every weight is 1; a row is a `Charge`, and "none" covers every free opcode,
`CALL` included. The table is checked against every declared opcode by a unit
test in `vm/frame.rs`.

| Charge | Operation | Default static cost |
| --- | --- | --- |
| none | | 0 |
| `Add` | `+` | 1 |
| `Sub` | `-` | 1 |
| `Mul` | `*` | 1 |
| `Div` | `/` | 1 |
| `Mod` | `%` | 1 |
| `Pow` | `^` | 1 |
| `Negate` | `unary -` | 1 |
| `NewTable` | `table constructor` | 1 |
| `TableWrite` | `table write` | 1 |
| `ArrayElement` | `table constructor array element` | encoded count |
| `Join` | `join` | operand count minus 1 |

The numeric `for` step (`FOR_LOOP`) is an `Add`, charged on every execution,
the one that ends the loop included, as a `while` loop's `i = i + 1` adds on
its last pass. Global stores (`SET_GLOBAL`, `SET_BUILTIN`) are a
`TableWrite`, as `_G.x = v` and `rawset(_G, "x", v)` are.

A `SET_LIST` ending in a call or `...` has an open count, so static analysis
counts zero for it; at runtime it charges the live number of elements, all
at once. A `CONCAT` also charges one `NumberToText` per number operand, which
only the run can see, so static analysis counts its joins alone.

## Free by design

- Structural constructs, for example `while true do end`: reads, moves,
  comparisons, calls and control flow are not events.
- Bytes: a string's length, and the bytes `..` or a library call reads or
  produces, are never charged as bytes; string size remains capped. A
  string is priced by the events that build it (see "String costs"), and
  the per-byte transforms `upper`, `lower` and `reverse` are such events.
- `print`: host output is free; rendering a number for it is not.
- `select`: it moves its arguments once, as passing `...` along does.
- `unpack` and `table.unpack`: free however many elements they visit.
- `string.len` and `tostring` of a string, `tonumber` of a number.
- Base-library operations `type`, `rawget`, `rawequal`, `rawlen`, `next`,
  `pairs`, `ipairs` (its iterator pays its index advance), `getmetatable`,
  `setmetatable`, and `error` (a `__tostring` handler returning a number for
  it pays that rendering).

## String costs

A string is priced by the events that build it: one `NumberToText` per
number rendered, one `Join` per boundary between pieces, one `Substring` per
extraction, the matcher steps and scan comparisons of a search, one
transform event per byte of `upper`, `lower` and `reverse`, and a
published unit per call of the other functions with no primitive spelling.
Bytes read and produced are otherwise free. "Native charges" below gives each function's
events.

Why this rule:

- **The same work costs the same.** `"x=" .. n`, `"x=" .. tostring(n)`,
  `string.format("x=%d", n)` and `table.concat(parts)` with a prebuilt
  `parts = {"x=", n}` each render one number and join two pieces for an
  integer `n`. Each pays one `NumberToText` and one `Join`. Building the
  table inline also pays for the new table and both array elements.
  Charging the bytes instead would reward spelling a string out by hand,
  since `..` reads and writes them all.
- **Conversions are priced.** Free text-number conversions turn strings into
  a free calculator (negation as `tonumber("-" .. tostring(x))`, digit-wise
  arithmetic by reading `tostring(x)`, unary counting by appending and taking
  `#`); with them priced, each of those spellings pays at least what the
  arithmetic it replaces would.
- **Matching is the priced work.** A pattern match is a search whose work,
  backtracking included, is out of proportion to one call, so each step it
  takes is charged. Its price is a game-design choice; it does not claim that
  free code cannot search.

- **Transforms scale with the string.** `upper`, `lower` and `reverse` are
  each one event of their own per input byte, so their price grows with the
  string as a per-byte spelling's does (`gsub("%l", map)`, or a `sub` and
  `..` loop). It is their own event, not a claim to equal any one of those
  spellings under every weighting: those spellings differ from each other.
- **A search pays per start position it tries.** A plain `find` of a short
  needle in a 10 KB string that misses, or matches late, costs about one
  unit per start position whose first byte mismatches; a candidate sharing
  a prefix with the needle pays that prefix plus one, so long shared
  prefixes cost more. An anchored or early match costs little.

Building a large string pays its joins, not its bytes. It is bounded by
`MAX_STRING_BYTES` (16 MiB per string); the host copying behind repeated
`..` is a performance concern.

## Runaway loops are not the VM's problem

Structural code is free, so a loop that does only free work never exhausts a
budget: `while true do end`, a busy-wait such as `while unit.hp > 0 do end`, or
a loop whose increment was forgotten runs until the host stops it. (A numeric
`for` pays its step, an `Add`, because it performs one; that prices the work,
it does not bound the loop.) This is
deliberate. dellingr has no instruction-count limit and no time limit, and
will not get one: nothing stops a script on its own. A host that wants to
stop one on demand triggers an interrupt (see "Stopping a script from the
host" below).

The games dellingr serves are played the way the old programming games were:
authors write scripts, publish them, and other players download them and run
them in a harness on their own machine. A script that hangs only hangs the
harness of the player who loaded it. That player restarts once and never loads
that script again. Its author gains nothing from releasing it, because a script
that hangs never plays and never wins, and the author would have seen it hang
the first time they ran it. There is no shared server whose tick a hanging
script could stall for other players.

The arguments for a limit, and why they don't hold here:

- *"The budget should bound running time."* It bounds the work a script does,
  as a game-design instrument (see the top of this page). It was never a
  running-time bound, and making loops cost something to turn it into one
  would price control flow, which the schedule leaves free.
- *"Costed work in the loop would end it anyway."* It does, and loops that only
  read, compare and call cost nothing by design. That changes nothing above:
  such a loop is a bug its author finds while testing.
- *"A hanging script is an attack on other players."* Only on a shared server.
  Here it is run locally by the player who chose to load it.
- *"Stock Lua can stop it with `lua_sethook`."* Matching reference Lua is not a
  goal in itself, and dellingr has no debug hooks at all. The hook exists for
  hosts that run untrusted code in a shared process, which these games don't.
- *"A clean error naming the line would help authors debug."* It would, but
  convenience while developing doesn't justify a limit in the dispatch loop and
  its contract.

Configurable costs (`Costing`) do not change this: control flow stays free
under every model.

## Stopping a script from the host

Every State polls an `Interrupt`, a shareable flag the host can set from any
thread or from a signal handler (Ctrl-C in a bench runner, a stop button in an
editor). Running Lua fails with `ErrorKind::Interrupted` at its next
safepoint. It is not a limit: nothing sets it but the host, and it charges
nothing and changes no cost.

```rust
use dellingr::{Interrupt, State};

let stop = Interrupt::new();
let mut state = State::builder().interrupt(stop.clone()).build();
// From another thread, or a signal handler: stop.trigger();
// Once the host has handled the error: stop.reset();
```

- **Safepoints.** Every backward jump, every Lua function call admission
  (from Lua or from Rust, tail calls included, so tail recursion, which runs
  at constant depth, still stops), entry to every Rust callback (including library
  functions and Rust metamethod handlers, and the library functions the
  dispatch loop executes directly without a callback, such as `math.floor` or
  `type`), and the library work that could
  otherwise run without bound: pattern-matcher steps (a run of steps the
  matcher scans in one pass over the subject polls once), each stretch a plain
  substring search scans for the needle's first byte and each candidate it then
  compares, heap-sort steps, each shared-prefix check after the first
  string in a default raw sort, each key built on its resolved-slice
  path, `string.format` directives and `%%` escapes,
  and the iterations of `table.concat`, `table.move`, the metamethod paths of `table.insert`,
  `table.remove` and `table.sort`, the empty-pattern `string.gsub`, and each
  rejected draw of an integer `math.random` (an interrupted draw leaves the
  random stream where it was).
- **Generic loops.** A continuing iteration polls on its back edge. A
  `next` or `ipairs` step completed by the fast path enters no callback,
  so exhaustion on that path falls through without polling. For example,
  after the last element of a plain table, `ipairs` pays the final `Add`
  and the code after the loop can run with a request pending. If the
  table has any metatable (even `{}`), a raw miss sends the `ipairs`
  step to the iterator callback to handle possible `__index`. Its entry
  poll can stop the script before that `Add`.
- **Latency.** No unbounded execution in the VM can avoid a safepoint.
  Code length and call depth bound a stretch without a backward jump or
  call, including returns. Within it, VM limits bound the inputs to each
  instruction or library step. A step can make several passes over those
  inputs. Number conversion can scan, validate and convert the same digits,
  case conversion can scan and then copy a string, and `print` can copy
  each argument into a temporary and then into the message. Default raw
  sort classifies the range before heap work, and copies it unless it
  holds only strings. For strings it samples up to 64 leading keys, past
  any shared prefix of four bytes or more. Frequent ties select borrowed
  byte slices, otherwise it caches four-byte words. Classifying, copying,
  sampling and building the cached words can run between polls. After
  heap work, the sort can copy the sorted values into a temporary buffer
  and write them back, or permute the original range in place.

  Pattern compilation can run in full between polls, even while creating
  a `gmatch` iterator. It can scan a bracket class twice, expand up to 256
  byte values per range and search an ordered tree of distinct classes per
  atom. A single `gsub` replacement can compile and then execute the entire
  template, including copying captures up to the result size limit.

  Allow also for garbage collection, which traces the heap, visits the
  runtime of every loaded function and occasionally walks every inline-cache
  slot of that code (sized by what the host loaded). A host callback that
  must be stoppable polls its own condition. The VM cannot stop it. These
  bounds describe work and give no elapsed-time guarantee. See
  `src/vm/interrupt.rs` for the safepoint list.
- **Errors.** `Interrupted` unwinds like any runtime error. An interrupted
  call admission is a refusal: the error is reported at the caller's call
  instruction and the callee never runs. Lua admission checks
  `CallDepthExceeded` before polling and reserves the callee's stack after
  polling. Rust callback entry polls before changing callback bookkeeping;
  argument preparation and callable resolution have already happened.
- **Sticky.** The VM only reads the flag. While it is set, every safepoint
  fails, including the first one of a later call, until the host calls
  `reset`. A Rust callback that swallows the error lets its Lua caller
  continue only to that caller's next safepoint. A reset while a script still
  runs can withdraw a request no safepoint has observed yet.
- **Sharing.** Clones share one flag. `StateBuilder::interrupt` gives a State
  a host-held handle, so one trigger stops every State built with it;
  `State::interrupt` returns the State's own handle and `State::set_interrupt`
  replaces it at any time, for example in a `load_state` setup. Snapshots do
  not save it.
- **Cost.** An interrupted operation has charged what it charged before the
  safepoint, with one exception. A raw `table.move` interrupted during
  copying pays for the whole prefix its budget admitted, including copies
  it never made. `table.concat` and `string.format` charge their joins once
  their result is built, so an interrupted call has paid none. Interrupted
  runs are not replayable, so this never reaches a replay.

## Native charges

Each library function charges the events it performs (see "The event
schedule"), or its published unit.

Base library:

- `tostring`: one `NumberToText` when it renders a number (the argument, or
  a `__tostring` result); free for anything else.
- `tonumber`: one `TextToNumber` for a string argument; free for a number.
- `print`: one `NumberToText` per number it renders; the output is free.
- `rawset`: one `TableWrite` after checking the table and the presence of
  key and value. A supplied nil or NaN key fails the attempted write and
  still pays, as in `t[k] = v`.
- The `ipairs` iterator: one `Add` per step, the one that finds nil
  included, however it is called.
- `error`: free, except a `__tostring` handler returning a number for it.

Math library: `abs` charges one `Negate` when its argument's sign bit is set
(a negative number or -0) and nothing otherwise, as `x < 0 and -x or x` pays
its negation only when it takes it; `min` and `max` only compare and are
free; every other function (`acos`, `asin`, `atan`, `atan2`, `ceil`, `cos`,
`deg`, `exp`, `floor`, `fmod`, `log`, `modf`, `rad`, `random`, `sin`,
`sqrt`, `tan`) charges its own published unit per call. Its arguments are
validated first, so the function charges nothing for an argument error, even
when the budget is spent. For example, `math.random(0)` reports an empty
interval and leaves the random stream untouched. A valid draw is charged
before it advances the stream. Numeric domain results such as a NaN from
`math.sqrt(-1)` still incur the function's charge. Evaluating argument
expressions costs the usual events in all cases.

String library (the rule and its reasoning are under "String costs" above).
A number argument pays one `NumberToText` when it is rendered. `find`,
`match`, `gmatch` and `gsub` check argument types and optional integers
before rendering arguments or charging the call. Pattern syntax errors
arise during pattern processing, after admission.

- `sub`: one `Substring`.
- `upper`, `lower`, `reverse`: their own unit per byte of the string (of a
  number's rendering, after its `NumberToText`), whether or not a byte
  changes; an empty string costs nothing.
- `len`: free for a string.
- `find`, `match`, `gsub`: their own unit per call, plus one `MatchStep` per
  matcher step on the Lua-pattern path, or one `ScanCompare` per
  substring-scan comparison on the plain path. An empty pattern or needle
  is one `MatchStep` per match: once for `find` and `match`, once per
  replacement for `gsub` (an empty program matches once per boundary, the
  next search starting at the next boundary, so `n + 1` replacements on an
  `n`-byte subject pay `n + 1`). A call that runs no search (`init` past
  the end, a `gsub` limit of zero) costs its unit. Captures and reading the
  replacement are free; a `gsub` replacement that is a number, or a function
  or table result that is one, pays its rendering, and a template's `%N`
  naming a position capture pays one `NumberToText` each time it renders.
  `gsub` output pays its `Join`s ("The event schedule"): a
  nonempty unreplaced run and each replacement (an empty one, or the whole
  match a `nil`/`false` result keeps) is a piece, and a call with no
  replacement returns its subject and pays none.
- `gmatch`: its unit when the iterator is created, then the `MatchStep`s of
  each call. A leading `^`, which `gmatch` matches as a literal byte, runs
  the same steps as `%^`. An empty pattern's iterator runs no matcher and
  charges one `MatchStep` per empty match it returns. A search that finds no match exhausts the iterator, so
  later calls run no matcher and charge nothing; an interrupted or refused
  search does not.
- `format`: each directive's conversion as it renders (`%d`, `%i`, `%u`,
  `%o`, `%x`, `%X`, `%e`, `%E`, `%f`, `%g`, `%G`, `%a`, `%A`: one
  `NumberToText`, after one `TextToNumber` for a numeral string; `%c`: one
  `NumberToByte`, after a `TextToNumber` for a numeral string; `%s`: one
  `NumberToText` for a number or a `__tostring` result that is one, plus a
  `Substring` when it has a precision; `%q`: one `FormatQuote` for a string,
  one `NumberToText` for a number; `nil`, booleans and `%p` free), then one
  `Join` per boundary between the template's pieces, one unit at a time, once
  the output is built. A numeric template pays its rendering. Literal text and
  `%%` escapes are free.

Table library:

- `insert`: an append (`table.insert(t, v)`) is one `Add` and one
  `TableWrite`, as `t[#t + 1] = v`; an insert at a position is one
  `TableWrite` per shifted element plus one for the value.
- `remove`: one `TableWrite` per shifted element plus the final clear, made
  even on an empty sequence.
- `pack`: one `NewTable`, the `n` field's `TableWrite`, then one
  `ArrayElement` per value, as `{n = select("#", ...), ...}`.
- `move`: one `TableWrite` per element copied; an empty range copies, and
  charges, nothing.
- `concat`: one `NumberToText` per number element (and once for a number
  separator), then its joins once the result is built. After the length
  lookup it validates the separator and both indices before rendering the
  separator, even at a spent budget. A valid numeric separator still pays
  once for an empty range. An argument error or invalid element costs no join.
- `sort`: the length of the original range (at least 1), charged after the
  size check and before reserving or copying the range. A spent budget
  wins over a copy allocation failure. An admitted sort keeps its charge
  if allocation fails. `TableSort` covers the writeback even through
  `__newindex`, with no separate `TableWrite` for those stores.
  A Lua comparator also incurs its normal execution cost, as do
  sequence-library metamethod handlers.

A failed source read or a stack failure preparing a copy costs no write for
that copy. A storage refusal costs the attempted write and leaves earlier copies in place.
Later writes cost nothing. This includes shifts across implicit nil slots
and an insert whose final store needs to grow the array downward.
A raw shift whose writes the budget admits only in part makes the admitted
ones, in shift order, and fails, as the hand-written loop and raw
`table.move` do. The metamethod paths for `insert` and `remove`
reject a shift distance at or above `TABLE_SORT_MAX_LEN` with
`SequenceShiftTooLarge` before any `__index` or `__newindex` shift access.

## The cost registry

Every costed event is registered in `src/cost_model.rs` as a `Charge`: the
primitive events of "The event schedule", which every spelling shares, and
the published units of the library functions that have no primitive
spelling. A charge site measures its work in events and charges units times
the charge's weight, saturating. The default model weighs every charge 1,
which gives the charges this page lists. Free operations have no registry
entry, so no model can make them cost anything. `Charge::ALL` lists the
registry and `Charge::name` names each entry.

## Configuring costs

A State's costing is chosen when it is built and never changes:

```rust
use dellingr::{Charge, CostModel, Costing, State};

let model = CostModel::default()
    .with(Charge::Pow, 10)
    .with(Charge::Join, 0);
let state = State::builder().costing(Costing::Metered(model)).build();
```

`State::new` is the default model. `State::costing` reports what a State was
built with.

- **Weights.** A `CostModel` holds one integer weight per `Charge`. Weight 1
  is the default; to make one operation relatively cheaper, raise the others.
  Weights are not fractions.
- **Zero weight.** A charge with weight 0 is free, exactly like an operation
  with no registry entry: a zero-weight opcode skips the budget check, so it
  runs even when the budget is spent. `CostModel::zero()` makes every
  registered charge free. Host charges through `consume_cost` and budgets still
  apply under it.
- **Off.** `Costing::Off` turns accounting off entirely. Every charge,
  including host `consume_cost`, is admitted without being counted;
  `cost_used` stays 0, `cost_remaining` is `i64::MAX`, and `set_cost_budget`
  is refused with `ErrorKind::CostingOff`, changing nothing. There is no
  budget to exhaust, so a script can run unbounded.
- **Host charges are raw.** `consume_cost` is never weighted.
- **Admission is unchanged by weights.** Each site keeps the granularity it
  has at weight 1. An atomic charge (an opcode, a library call's unit, a
  sort's up-front charge, a constructor's or `table.pack`'s array batch)
  completes when it crosses the budget, and the next one fails. A per-unit charge stops at the first unit that starts with no
  budget left: `table.move` copies exactly the elements it paid for, and a
  scan or pattern match stops part way. A unit that starts with budget left
  completes at its full weight, so the budget can be overshot by less than one
  unit's weight.
- **Static analysis.** `Program::analyze_cost_with(&model)` is
  `analyze_cost` under a model, which the analysis records
  (`CostAnalysis::model`). Unit counts are kept per `Charge` and do not depend
  on the model; costs are derived from them under it (see "Static analysis").

Snapshots save and restore the costing along with the counters (see
`save-state.md`).

## Units are part of the model

The events each site measures are part of the cost model. Changing any of
them or a default weight, including making a free function charge, changes
`cost_used` for existing scripts and replays, so it needs a new
`COST_MODEL_VERSION` if the current version has shipped. A site charges the
events its work performs, so that every spelling of the same work pays the
same; a published unit stands where no primitive spelling exists.

## `COST_MODEL_VERSION`

Identifies the costs a source produces under any model: the units each charge
site measures, which charge the work is attributed to, how each charge is
admitted against a budget (atomic or per unit), the default weights, and
compiler emission.

- Use an unreleased version when `cost_used` for identical source changes
  under the default model, when work moves between charges, or when a
  charge's units or admission change. A non-default model can price two
  charges differently even when default costs stay the same.
- A cost fingerprint is the version plus the costing (`CostModel::iter` for a
  metered State, or Off). It is a valid key for stored cost fingerprints.
- Snapshots load only under an exact version match.
- The doc comment on the constant carries the per-version history.

`tests/fixtures/cost_golden.txt` pins source costs and fixed-input native
charges. The cost tests also check that every function registered in `_G`,
`math`, `string` and `table` has a call probe there; the documented free
functions are probed for a zero charge, and a source row calls the `ipairs`
iterator for its one advance. Specialized tests read named pins (mostly cost deltas)
from the same fixture, so those values are versioned too.

Changing a released fixture row requires an unreleased version and its
(version, fingerprint) pair in `COST_MODEL_HISTORY` in
`tests/integration/cost/cost_golden.rs`. Released pairs are frozen. Further
changes can replace the unreleased pair's fingerprint in place. The test
requires the last pair to match the current version and rows' fingerprint and
rejects fingerprints recorded under another version.

Between releases, internal versions such as `COST_MODEL_VERSION` and
`FORMAT_VERSION` can be retained or bumped as needed, and current golden
fixtures can be rewritten in place. Review the reason for a golden change
before running its explicit regeneration tool. Released values and archived
goldens such as `save_released_v*.bin` are frozen.
The Unreleased changelog section must state "`COST_MODEL_VERSION` is N"
exactly once, with N the current version.
These probes cover fixed inputs; they do not prove that every possible
source keeps its cost. Changes outside their coverage still require review
under the version contract above.

## Static analysis

`analyze_cost` (and `dellingr --analyze`) sums each costed opcode once across
the main chunk and every nested function body, whether or not invoked. Loops
and branches count once (a numeric `for` step among them). A `..` counts its
joins; its number conversions depend on its operands at runtime and are
excluded, as an `ipairs` step's advance is. Call opcodes have no static charge, and the analyzer
does not inspect their callees, so all native library charges are excluded,
both flat and data-dependent. The estimate does not bound runtime cost or
estimate native-library cost.
`CostAnalysis::caveat()` returns the same user-facing explanation printed by
the CLI.

Each scope records how many units of each `Charge` its opcodes make
(`ScopeCost::units`), read from the same opcode declarations dispatch charges
by, so every operator is counted separately: a model that weighs `^` above `+`
shows where its cost comes from. The counts describe the program, not the
model. A scope's cost is derived from them by one rule, the sum of units times
weight over the charges, and the total adds the nested scopes' totals; every
product and sum saturates at `u64::MAX`. The analysis is read-only, so its
costs cannot drift from its counts and model.

The report names the model that priced it: `COST_MODEL_VERSION` and either
"every weight 1" or every weight that differs from 1. Its costed-operations
rows print `units x weight = cost` per charge with nonzero units, by the same
saturating rule, so a zero-weight charge still shows its units. The report
labels call counts as `Call instructions` and shows them per scope even when
the scope's cost is zero; calls are a statistic, not a charge. Anonymous
scopes are numbered among themselves, not among all sibling functions.
