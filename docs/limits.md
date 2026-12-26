# Limits

Fixed resource, encoding, and reference-pinned library limits are constants in
`dellingr::limits`. They have no per-State override, so scripts behave the same
for every embedder and across save/restore. Limit errors carry the observed
size or depth and the active limit when they include numeric details. The GC
policy is a separate per-State setting, described below.

## Source limits

Compilation rejects oversized source text and source names. The compiler
shortens diagnostic function names without rejecting the program.

- `MAX_SOURCE_BYTES`: source text per load. Longer source is rejected with
  `SourceSizeExceeded` before tokenising.
- `MAX_SOURCE_NAME_BYTES`: source name supplied to the compiler. Longer
  names raise `SourceNameSizeExceeded`.
- `MAX_CHUNK_NAME_BYTES`: bytes retained per diagnostic function name.
  The compiler truncates longer names at a UTF-8 character boundary.
- `MAX_SYNTAX_DEPTH`: budget, in units, charged by active recursive parsers.
  When it is exhausted the parser raises `chunk has too many syntax levels`.
  - It is a recursion budget, not a source nesting depth. The statement,
    `if`, expression and unary parsers each charge one unit while active.
  - `SYNTAX_SUFFIX_COST`: extra units charged while the contents of a call,
    index or method-call suffix are parsed. It keeps native stack per unit
    below the parenthesis cycle in debug builds.
  - Units added per nesting level, by construct (the root statement list
    charges one more, and the innermost leaf needs its own headroom):

    | Construct | Units per level |
    |---|---|
    | parenthesis, `(x)` | 2 |
    | table constructor in a field, `{ {x} }` | 2 |
    | call argument or index, `f(f(x))`, `a[a[x]]` | 2 + `SYNTAX_SUFFIX_COST` |
    | unary operator, `- - x` | 1 |
    | right operand of `^` | 1 |
    | `if` body | 2 |
    | `do`, loop or named `function` body | 1 |

    Exact accepted depths depend on the leaf's headroom as well as these
    units. The parse-shape boundary test in `tests/native_stack.rs` checks
    this table against measured parser headroom and checks both the deepest
    accepted shape and its first rejected depth in dev and release sweeps.
  - `elseif` arms and expression suffixes such as `a.b[c]:m()()` are parsed
    iteratively. Their length consumes nothing; their contents still do.
- `MAX_CHUNK_NESTING`: function nesting depth, root included. It shares the
  numeric budget of `MAX_SYNTAX_DEPTH`, so nested functions hit it at the same
  boundary. Both raise `TooManySyntaxLevels`.
- `MAX_LOCALS`, `MAX_UPVALUES`: per function.
- `MAX_ASSIGNMENT_TARGETS`: 255 targets per assignment. The first excess target
  raises `TooManyAssignmentTargets` with its count and the limit.
- `MAX_REGISTERS`: 65534 registers per function, including temporaries.
  Exceeding it raises `TooManyRegisters` with the requested count and the limit.
- `MAX_NESTED`: direct child functions per chunk.
- `MAX_LITERALS`: distinct entries per numeric pool and per string pool.
- `MAX_FIXED_ARGS`, `MAX_FIXED_RESULTS`: compiler limits for fixed call
  arguments, call results and expanded assignments. `MAX_FIXED_ARGS` remains
  one below `MAX_ARGUMENTS`, leaving room for a `__call` receiver. The fixed
  result cap remains one below `MAX_RESULTS` to preserve the established
  accepted-program set. `OPEN_COUNT` (`u16::MAX`) is the open-count marker; the
  `u8` maximum remains an ordinary fixed count. A `RETURN` may still list
  values up to `MAX_RESULTS`.
- `MAX_EXPRESSIONS` bounds comma-separated expression lists and the operands
  of a flattened concatenation. Arithmetic and logical chains and constructor
  field lists can all exceed 255 entries.
- `MAX_ASSIGNMENT_OFFSET` bounds assignment receiver offsets. A compile-time
  check keeps the assignment target cap within this limit.
- `MAX_FRAME_SLOTS` bounds parameters plus simultaneously active local slots.
  Temporaries count toward `MAX_REGISTERS` only. A table and 255 pending
  positional values already occupy 256 registers.
- `MAX_TABLE_TEMPLATES`, `MAX_TABLE_TEMPLATE_FIELDS`: per-chunk constructor
  templates and the fields in each template. Constructors past the template
  limit use ordinary table construction. Field assignments have a separate
  cache-slot capacity; sites past it use the uncached path and are not
  rejected.
- `MAX_TABLE_BATCH_SIZE` is the maximum fixed positional count and the stride
  between batches' starting keys. A final call or `...` can expand in an open
  batch with up to 254 pending values. All count together for one atomic
  `ArrayElement` charge, up to 509 units with 255 results, including nils.
  Constructors have no separate overall entry limit.
- Jump distance: a branch or loop may span fewer than 2^23 instructions of
  one function's bytecode; a longer one fails to compile with `JumpTooFar`.

## Snapshot metadata limits

- `MAX_SAVE_IDENTIFIER_BYTES` bounds the UTF-8 byte length of a registered
  snapshot function identifier.
- `MAX_ENGINE_VERSION_BYTES` bounds the engine version in bytes.
- `MAX_ENVIRONMENT_TOKEN_BYTES` bounds the external environment token in bytes.

## Runtime limits

- `MAX_STRING_BYTES`: size of any Lua string.
- `MAX_CALL_DEPTH`: simultaneously active Lua function calls. Only Lua
  frames count, and Lua-to-Lua calls hold their frames on the heap, so
  reaching it needs no native stack per level. A tail call
  (`return f(...)`, a single call that is not parenthesised) to a Lua
  function, directly or through `__call`, replaces the calling activation
  instead of adding one, so tail recursion runs at constant depth and is
  never refused by this limit, not even at it. A Rust function in tail
  position runs as an ordinary call while its caller's record stays for
  tracebacks; a call back into Lua from it counts that record as usual.
- `MAX_NATIVE_CALL_DEPTH`: simultaneously active calls made from Rust, which
  are the calls that run on the native stack. See "Native stack" below.
  Exceeding it raises `NativeCallDepthExceeded`.
- `MAX_STACK_SIZE`: values on the shared Lua/Rust value stack.
- `MAX_METAMETHOD_DEPTH`: active steps in an index, newindex or
  non-function call chain. An `__index` step counts only when it continues:
  a handler table that answers from its own contents (it holds the key, or
  has no `__index` to continue to) takes nothing. A table or string handler
  that continues to its own `__index` and a function handler each take one
  until the lookup ends. If the string metatable is absent or its `__index`
  is nil, a string handler raises a type error even at the limit.
  The same holds however the lookup is written (`t.k`,
  `t["k"]`, `t:k()`), for string receivers, host reads and library reads,
  and whatever the site looked up before. A `__newindex` step follows the
  same rule: a handler table that takes the store into its own contents (it
  holds the key, or has no `__newindex` to continue to) takes nothing, while
  one that continues, and a function handler, each take one until the store
  ends, for `t.k = v`, `t["k"] = v` and table-library writes alike. A
  handler that can be neither indexed nor called, on either side, reports
  its type error without taking a unit, so it does so at the limit too. A
  non-function `__call` step takes one until the call it resolved ends; a
  tail call made by the activation it reached ends that activation, so it
  releases those units before the tail callee is resolved, and tail
  recursion through a callable chain is not bounded by this limit.
- `MAX_ARGUMENTS`, `MAX_RESULTS`: values carried by one call or return.
  See below.

## Reference-pinned library limits

These values preserve the current Lua library behavior and error paths:

- `MAXCCALLS`: maximum logical match levels, including the initial match.
  Capture transitions consume levels even without native recursion.
  Attempting to exceed the limit raises `pattern too complex`.
- `LUA_MAXCAPTURES`: patterns allow 32 captures, including position captures.
  The next capture raises `too many captures`.
- `MAX_FORMAT_LEN`: one `string.format` directive is limited to 22 bytes. This
  follows Lua 5.4 `lstrlib`'s `MAX_FORMAT - 10` bound and raises
  `FormatDirectiveTooLong` when exceeded.
- `MAX_FORMAT_FIELD_DIGITS`: width and precision each accept at most two
  decimal digits. More digits raise `InvalidFormatSpecification`.
- `TONUMBER_BASE_MIN`, `TONUMBER_BASE_MAX`: `tonumber(value, base)` accepts
  bases from 2 through 36. Other values raise `BaseOutOfRange`.
- `TABLE_SORT_MAX_LEN`: `table.sort` rejects a length at or above `i32::MAX`
  (Lua's `INT_MAX`) with `ArrayTooBig`. `table.insert` and `table.remove`
  through sequence metamethods reject a shift distance at or above the same
  limit with `SequenceShiftTooLarge`, which names the function, before any
  shift handler runs.

## Compatibility exports for implementation tuning

`PATTERN_CACHE_ENTRIES` and `PATTERN_CACHE_BYTES`
are available through `dellingr::limits`. The cache values bound the per-State
compiled-pattern cache (`PATTERN_CACHE_BYTES` counts each program's decoded
size, not its source string's length; a program too large for it by itself
bypasses the cache) shared by `string.find`, `string.match`, `string.gsub`
and `string.gmatch`. A `string.gmatch` iterator also holds its own compiled
program while it lives, outside that bound; the cache shares one program per
pattern string and anchoring among all its holders (a pattern with a leading
`^` can have two: literal for `gmatch`, anchored for the others), so
iterator-held programs grow only with the distinct pattern strings live
iterators keep.
These are implementation tuning values, not additional script-level resource limits.

## Garbage collection policy

Automatic mode paces collections by a score: GC-managed objects, plus
distinct interned strings, plus resident payload bytes divided (rounding down)
by `GC_RESIDENT_BYTES_PER_UNIT` (256). Resident bytes are the backing capacity
of table arrays and hash parts, charged at a fixed 16 bytes per array slot and
48 per hash entry (the key, the value and the entry's share of the lookup
index) whatever their in-memory width, and the byte length of interned
strings; a table's inline entries count only as the object. The index is
never charged by its real allocation, which differs between targets, so index
growth, rebuilds and the index sharing of tables built by one constructor move
no score.
`State::gc_score` reports the score. A host-set threshold
(`gc_set_threshold`) counts objects plus distinct strings only, as
`State::heap_size` does. The heap checks the active measure before each heap
allocation and collects when it is at least the current threshold. Automatic
mode also checks at taken backward jumps, Lua call admission (including tail
calls), and between copies in `table.move`. Counting
payload keeps a large live table from being rescanned at every handful of
unrelated allocations, and lets large dead payload bring a collection forward.
The default automatic policy uses
`DEFAULT_GC_INITIAL_THRESHOLD` as its initial threshold,
`DEFAULT_GC_MIN_THRESHOLD` as its minimum, and
`DEFAULT_GC_THRESHOLD_GROWTH_FACTOR` as its growth factor. These crate-private
defaults are defined in `src/limits/tuning.rs`. Each State stores its own
policy; these are the defaults used when a State is created.
After a collection while automatic mode is active, the next threshold is
`max(live_score * growth_factor, minimum_threshold, live_score + 1)`, using
saturating arithmetic. The `live_score + 1` term gives growth factors 0 and 1
one unit of headroom, so an unchanged heap does not collect again at the next
allocation check; it promises no more than that one unit. A calculated `usize::MAX` remains an automatic threshold and
later collections recompute it. Automatic collection is disabled
by an initial or host-set threshold of `usize::MAX`, or by `gc_disable_auto`.

Embedders can provide per-State values with
`State::builder().gc_policy(initial_threshold, minimum_threshold, growth_factor)`
(combinable with `.callbacks(...)`) followed by `.build()`. The initial threshold is in force
while `open_libs` initializes the standard library. `gc_set_policy` replaces
the policy and restarts automatic mode at its initial threshold.

`gc_set_threshold` installs a fixed host threshold that remains in force
across explicit and automatic collections. `gc_set_auto_threshold` resumes
automatic mode at the policy's initial threshold. `gc_disable_auto` or a
threshold of `usize::MAX` disables automatic collection; explicit
`gc_collect` calls still work.

A running Lua function's registers are roots. A register whose value is no
longer used keeps that value reachable until the register is overwritten or
leaves the live stack. The function returning is one way out; preparing a
call, or producing open results, also drops the registers above the call's
or the results' window, before the callee's admission can collect.

GC policy is State-local and changes collection timing. Collection timing
affects when dead heap objects and interned strings are reclaimed, and can
affect rendered identities and snapshot contents. Keep the policy consistent
across replay runs.

## State-local growth

Automatic collection services resident payload pressure even in loops that
only grow existing tables. The score can overshoot its threshold by the
growth between checkpoints. One sparse write can reserve a large gap, and a
host callback can grow backing repeatedly before it returns.

Beyond the limits above, these per-State structures have no per-State
configurable quota, and no charge tracks their size. Their slot and map storage
keeps its high-water capacity; what a collection frees is the payloads and
entries it removes. One exception: the slots holding Lua closures and
`string.gmatch` iterators give back storage past the highest survivor at a
collection, once that vacant tail is at least 4096 slots and half of the
slots held, so a dead peak of either does not keep its storage unless a
survivor sits high in it. Table and string slots keep their high-water
capacity.

- Reclaimed only by a collection, so with automatic collection disabled they
  grow until an explicit `gc_collect`:
  - dead heap objects and interned strings;
  - the runtime bundle (interned literals, inline caches) of each chunk that
    has been instantiated as a closure. A bundle also pins its chunk's
    bytecode, including nested chunks. Its literals are marked before unused
    bundles are dropped, so they are reclaimed one collection later;
  - the identity table behind rendered `tostring` and `%p` ids;
  - upvalue slots, which return to the pool's free list only at a
    collection: creating and discarding capturing closures grows the pool
    even when the number of live closures stays constant.
- Reclaimed only by the host:
  - anchors stay registered, and rooted, while their `Anchor` handle lives.
    `release_anchor` frees the slot at once; dropping the handle frees it at
    the State's next collection or anchor creation;
  - each `with_restricted_env` nesting level retains its environment until
    the call returns.
- Reclaimed only by writes to the table, never by a collection: a live
  table's storage. The array part stores a window from its first live key
  to its last. An append drops a dead prefix once it makes up half the
  window. This includes a positional `table.insert` that shifts the last
  live key past the logical end of the array. A FIFO
  (`q[tail] = v; q[head] = nil`) keeps storage proportional to its
  backlog, after catching up within a bounded number of
  pushes when it starts from a large dead prefix. A window whose live slots
  have all been cleared, in any order, is released at the next append or
  array write outside it. The window cannot skip
  holes: one old key that stays alive keeps every slot from it to the
  newest key stored, and nil writes alone never release anything.

  Deletion alone never triggers hash compaction.

  In an ordinary table, a map checks for at least as many dead hash slots
  (including vacancies) as live hash entries before appending a new or
  re-added key. If so, it drops all dead slots. Inline storage checks the
  same ratio for a new key but also compacts whenever full. Re-adding an
  inline key removes its old slot and appends it. Moving a run of hash keys
  into the array can also trigger compaction immediately after the run if
  the ratio holds. Compaction invalidates deleted `next` controls that
  depend on a hash tombstone.

  A tombstone keeps its key alive, so a cleared key's
  string or object survives collections. A collection does not compact a live
  table, so one rooted table can retain large storage while counting as one
  heap object.

  Re-adding a deleted key at the back of `pairs` order uses the new key's
  sign for zero, even if the tombstone survives until that write. A live
  overwrite or a revival in the same slot keeps the original sign.
- A table's logical array length (the keys `#` and placement treat as array
  keys) never shrinks. It is capped at `min(2^53, 2^(pointer bits - 1)) - 2`
  keys; growing past it returns `table growth failed`, and a save beyond it
  is rejected on load. Array storage reservations are fallible too: an
  impossible gap in an edited save and an allocator refusal while growing a
  legitimate table both return that ordinary error and terminate the callback.
  This does not impose a smaller logical-length limit or discard live values.
  Hash storage allocation stays infallible: its size follows the physical hash
  slots already inserted or decoded, or an explicit capacity input (a
  constructor's field count, a library's constant, a host's whitelist), never
  a numeric key or a saved logical length, so no single write can demand an
  outsized hash reservation. An allocator refusal there aborts like any other
  VM allocation. Array fallibility does not make those unrelated VM
  allocations fallible or protect against an operating system killing the
  process after accepting an allocation.
- Never reclaimed until `State::seal_globals`: the global table keeps a slot
  for every global written after it was set to nil, because a load's setup may
  reinstall that name and the saved nil is what keeps it deleted. A script
  that writes computed names through `_G` before the host seals grows the
  table without bound. Sealing records those names as pins (with the
  `snapshot` feature), and from then on the table's tombstones compact as in
  an ordinary map. A new hash key can trigger compaction before insertion,
  and migration into the array can trigger it after the run.
  The table's allocated capacity stays at its peak. Clearing and redefining
  the same global always reuses its slot before sealing; after sealing, it
  keeps the slot until compaction removes its tombstone, after which
  redefining it appends it at the end. The library tables `open_libs` built
  (`math`, `string`, `table`, the global table's metatable and the string
  metatable) follow the same rule for the same reason, keys of any type
  included; a library table a later `open_libs` replaces becomes an ordinary
  table. Globals created inside
  `with_restricted_env` go away with that environment. For that reason,
  `set_global_named_rust_fn` is refused there: its function-table entry would
  outlive the discarded global and prevent the host from retrying the id.
- Never reclaimed, with the `snapshot` feature: the pins, one interned string
  per distinct name initialization wrote into the global table or a library
  table, plus names added by sealed library installation or load setup.
  Reopening libraries before sealing pins the retiring tables' string keys.
  Each library role keeps its pins across replacements, even when the old
  table is collected. Repeated replacements during initialization can grow
  this history without bound if each introduces new names, as computed names
  grow the unsealed global table. `State::seal_globals` ends that growth: a
  later replacement adds only the names `open_libs` itself installs.
- Never reclaimed: Rust function table entries live for the State's lifetime,
  whether reachable or not. Host entries come from `add_rust_fn` in every
  build, and with the `snapshot` feature from `register_rust_fn` or
  `set_global_named_rust_fn`. The table rejects further entries when its
  capacity is reached.

## Value stack

- Every path that can grow the stack is checked, batch-preflighted, or
  net-neutral. Exceeding the cap produces a catchable `StackOverflow` error.
- A stack capacity refusal leaves the stack, string pool and function
  registry as they were before that individual stack operation. A call can
  complete several pushes before a later push fails. Even after the call
  boundary removes the failed call's stack window, strings interned by
  earlier pushes can remain until collection.
- The host methods `push_*`, `new_table`, `get_global` and `open_libs` are
  fallible for this reason.
- A Lua call reserves its function's whole register frame when it is
  admitted, plus four free slots above it for the largest call window an
  instruction opens (a `__newindex` function handler's). A call whose
  reservation does not fit under the cap fails there with `StackOverflow`,
  before its body runs, even when the path it would take needs fewer
  registers. A call from Lua reports that refusal at the caller's call
  instruction; the callee was never entered and is absent from the
  traceback. A fixed number of results then lands in registers that already
  exist, so such a return into a Lua caller never grows the stack.
- An admitted function's own instructions therefore never fail the cap:
  closures, constructors, concatenation, generic `for` result delivery and
  every table read, store and length work in its registers, whatever the
  spelling (`t.k`, `t["k"]`, `t:k()`, a string receiver, a new or existing
  key) and however long the `__index` or `__newindex` table chain. Inside a
  running function the cap is reached only by a call: a callee's admission
  (a Lua function, or an `__index`, `__newindex`, `__len` or iterator
  handler), the receiver a `__call` step inserts, or a Rust callee's own
  pushes; and by open results (`...`, or a call's or return's open count)
  growing past the frame.
- The cap bounds the shared value stack, not total host memory. Enforcing it
  charges no cost.
- Each State can use up to `MAX_STACK_SIZE` value slots. Rust tests that
  push to the cap run in the ordinary Rust test process, without the
  virtual-memory cap used for standalone example runs by
  `scripts/test_limited.sh` (`TEST_LIMIT_KB` in `scripts/lib.sh`).

## Host table methods

`get_table`, `get_table_raw`, `set_table`, `set_table_raw`, `table_next`,
`set_metatable_of`, `table_insert_at` and `table_remove_at` validate before
they pop. Every rejection detectable up front leaves the stack as it was:
bad index, wrong type, invalid key, invalid position. `get_table` and
`set_table` also leave it unchanged when metamethod dispatch fails before a
handler runs (a handler that can be neither indexed nor called, the
metamethod depth limit, a handler call refused for stack or call depth, or
refused by a pending interrupt), so the host can reset the interrupt and retry
with the same operands.

Exception: when `get_table` calls an `__index` function, or `set_table` a
`__newindex` function, and that call fails, the key (and for `set_table` the
value) has already been consumed.

## Runtime call width

Calls and returns carry at most `MAX_ARGUMENTS` / `MAX_RESULTS` values. Both
are `u8`-wide because `ArgCount::Fixed`, `RetCount::Fixed` and the `RustFunc`
return value are `u8`; widening them would change those public APIs.

The cap applies to Lua functions as well as Rust callbacks:

- `unpack` and `table.unpack` raise a too-many-results error themselves when
  their requested range exceeds the result cap. A bare `return ...` uses only
  values received by the current function; explicit return values combined
  with an open tail can exceed the cap and raise too-many-results.
- A bare `f(...)` uses only values received by the current function. A fixed
  argument prefix combined with an open tail, such as `f(x, ...)` or
  `f(x, table.unpack(t))`, can exceed the call cap and raise
  too-many-arguments. An over-wide `unpack` range raises too-many-results
  before its values reach the call, and a `__call` receiver can also push a
  call over the argument cap.

## Native stack

Every recursion limit is a logical count, identical on every host, build
profile and thread size; none depends on how much native stack is left.

- A Lua function calling a Lua function, directly or through a `__call`
  handler, does not recurse natively: the dispatch loop suspends the caller
  in the State's activation records and continues in the callee, or, for a
  tail call, replaces the caller's activation with the callee's.
- Every call made from Rust runs on the native stack: host `call` and
  `call_anchor`, metamethod handlers, generic-for iterator functions, and
  library callbacks such as `table.sort` comparators and `string.gsub`
  replacement functions. Each starts a nested dispatch loop or Rust callback,
  and `MAX_NATIVE_CALL_DEPTH` bounds how many can be active at once. The
  host's own call is one of them, and so is a Rust callback calling another
  Rust function through `State::call`.
- Other native recursion has its own bound: the parser
  (`MAX_SYNTAX_DEPTH`) and the pattern matcher (`MAXCCALLS`). `__index`
  chains, through tables and strings alike, and `__newindex` table chains
  are resolved in a loop and add no native frame per step; only
  `MAX_METAMETHOD_DEPTH` bounds them.
- The counters are per State. A callback that runs another State nests that
  State's whole stack use on top of this one's, which is the embedder's to
  provision.

### Envelope

The runtime limits are sized so that all of them at once fit:

- a **2 MiB** thread, the Rust default for spawned threads, in Cargo's
  default release profile, which this repository builds (it sets no
  `[profile.release]` overrides);
- a **4 MiB** thread in its dev (unoptimized) build settings, whose frames
  are several times larger.

"At once" means: the host call plus nested calls made from Rust up to
`MAX_NATIVE_CALL_DEPTH`, through any of them (sort comparators, `gsub`
replacement functions and replacement tables, metamethod handlers, table
library reads, writes and lengths through metamethods, `tostring`, `print`,
`string.format` and `error` rendering a value, iterator functions, a
callback calling the host API), with an `__index` or `__newindex` table
chain held across them so the metamethod depth is at `MAX_METAMETHOD_DEPTH`,
and at the deepest point any one of:

- a pattern match using all `MAXCCALLS` levels through each recursive item
  kind (optional, greedy and minimal repetition), or its rejection at the
  next level through each of those kinds;
- a collection with a chunk tree nested to `MAX_CHUNK_NESTING` alive;
- `string.gmatch` creating, calling and looping over an iterator at the
  deepest level (none of it calls into Lua, so it needs no native level);
- a `table.sort` default comparison failing inside the heap sort, which
  builds its error with the sort frames live;
- the refusal of the next call, through the same path as the levels below
  it, or of the next metamethod step, with its traceback;
- instead of a held chain, a string `__index` chain (the string metatable's
  `__index` naming a string, alone or alternating with a table) that uses
  the remaining metamethod depth and is refused.

These deepest-point items are separate peaks, each measured on its own, not
simultaneously live.

How `tests/native_stack.rs` validates it, on x86-64 Linux:

- The native-stack tests fail before entering a deep stack path on other
  targets, naming x86-64 Linux as the target for this envelope.
- The envelope is verified on the developer's machines, with whatever
  toolchain and global cargo configuration (rustflags, linker, profile
  overrides) those machines have. The repository pins neither a toolchain nor
  any flags, and the measured frame sizes are a compiler and flag property, so
  a different compiler version or flag set can move them. That is how it stays
  until decided otherwise.
- The native stack a level costs is the frames on the compiled path that
  made the call. `reference/native-calls.toml` lists every call site that can
  lead back into Lua, and every edge it does not exclude must be exercised.
  The scenarios sample combinations of entry path and callback body; they do
  not cover every pairing. [The native-call reference](../reference/native-calls.md)
  describes the guard and the sampling. The test runs each scenario on its
  own, repeated up to the native limit (callthrough levels fill any remainder
  its cycle leaves), with every held chain kind and every deepest-point
  item. Each scenario has its own test and named stack thread, and compiles
  its chunk once for all chain and leaf combinations. A full test path such
  as `index_field::index_field` selects just that scenario.
- Mixtures of measured levels need no runs of their own. A level that costs
  `c` bytes and holds `m` metamethod units displaces `m` chain steps of `s`
  bytes each, so it contributes `c - m * s`, and no mixture averages more per
  level than the largest individual contribution. This says nothing about a
  pairing of entry path and callback body inside one level that no scenario
  measures.
- A Rust function used as a generic-for iterator runs without a native
  level; the calls it makes into Lua are the levels (`ipairs` reading
  through `__index`, a host iterator calling `State::call`), and both are
  paths.
- A `__call` chain through non-function values is resolved in a loop: each
  step holds a metamethod unit while the call runs but adds no native frame,
  so it is not a chain kind of its own. `__index` and `__newindex` chains
  are resolved the same way; the test still holds a table chain of each
  across the leaf (its `index` and `newindex` chain kinds), where their
  units cost no native stack per step.
- It runs in both settings, each with and without the `snapshot` feature.
  The `snapshot` runs validate that build configuration only.
- The recurring cost per level is what its on-demand
  `native_bytes_per_level` probe measures. Transient peaks (descent, return,
  error construction, unwinding) are covered by the full-depth runs, not by
  the probe.

The per-scenario recurring bytes per level, with the commit, host and
toolchain they were measured under, are the table in
[the native-call reference](../reference/native-calls.md#current-native-bytes-per-level);
the history of earlier figures is in
[the performance record](../reference/performance.md#native-stack-frames-and-cycles).
At 5b1fc19 on bygg, the largest dev cycle (`tail_callable_sort`) took
10,624 bytes with or without snapshots. The two largest release cycles
(`gsub_pattern_function` and `gsub_pattern_captures`) took 1,968 bytes
without snapshots and 1,904 with them. Across 150 levels that gives
1,593,600 recurring bytes in dev and at most 295,200 in release. Both
chain steps measured zero. Run the probe again for a different build.

`MAX_NATIVE_CALL_DEPTH` times the largest measured cycle estimates the
recurring stack of the listed scenarios (loosely, since a cycle of two native
levels is counted at its full size per level). It bounds neither an unlisted
pairing nor the transient peaks. The full-depth tests exercise those peaks on
the stated threads, for the listed scenarios only; the rest of each thread is
the margin for everything else.

Parsing keeps the stricter promise: parsing at the syntax budget fits a
2 MiB thread in both settings.

What this means for an embedder: a thread that runs scripts needs at least
4 MiB for a build matching dev settings, or 2 MiB for the default release
profile. Below that, a deep script can overflow the native stack and abort
the process before a recursion limit is reached. Set the size with
`std::thread::Builder::stack_size` on threads the host spawns; the main
thread's size is set by the platform (Windows gives it 1 MiB), so a host
that runs scripts there checks it too. The CLI runs source compilation and
script execution on a thread it spawns with an explicit 8 MiB stack, so it
covers both settings on every platform. Other build
configurations - a host's own optimization levels or profile overrides for
its dependencies, other targets - are the embedder's to validate; the stated
sizes are what this repository tests. Cargo applies the embedding workspace's
profile to dellingr, so a host whose release profile matches Cargo's default
builds what the release envelope covers.

Outside the envelope, and the embedder's to provision:

- the host's own native frames below its first call into the State;
- what a Rust callback itself puts on the stack, per level of nesting;
- library work a callback starts at the deepest level besides the above,
  such as compiling source (`Program::compile`), which needs the
  parser's own stack on top of the nested calls;
- `hotpath`-instrumented builds, whose timing guards add to every level.
  Debug-only test instrumentation also changes frame sizes; `src/lib.rs`
  rejects those features when debug assertions are disabled.
