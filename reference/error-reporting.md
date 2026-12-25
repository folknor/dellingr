# Error reporting and function names

Errors carry a structured `ErrorKind`, source location, and an optional stack
trace. Their `Display` text is for diagnostics. It is not a stable identifier
for an error or a cross-build log format.

A `string.gmatch` iterator is a typed heap object whose step runs as a Rust
callback (`string.gmatch.iter`), not Lua code, so it is never a traceback
frame: a lazy pattern error is located at the calling line like any library
error, and a host-invoked iterator's error has no Lua location. No chunk is
recognised by identity for this.

## Kinds and exact bytes

No kind carries free-form text built by dellingr. Each failure source has its
own typed kind: `ScriptError` (the `ErrorValue` a script passed to `error()`),
`LibraryError` (a `LibraryError` reason), `PatternError`, `SyntaxError`,
`ArgError`, `TypeError`, the limit kinds, and the environment setup refusals
`OpenLibsInRestrictedEnv`, `SetGlobalNamedRustFnInRestrictedEnv` and
`OpenLibsInRawLoadSetup`. `InternalError` wraps an opaque
`InternalError` reason that only dellingr constructs: it always means a
dellingr bug. `HostError` is the one kind dellingr never constructs; it boxes
a `RustFunc`'s own `std::error::Error`, which `Error::source` returns and
`Error::into_kind` hands back owned.

Bytes a script controls reach the host exactly: an `ErrorValue::String` is the
script's string, a table or function error value carries its `tostring`
rendering as bytes, the `found` field of a `SyntaxError` is the offending
token's source bytes, `string.format` directives in `LibraryError` are the
format string's bytes, and chunk names (`Error::source_name`,
`StackFrame::source`) are the bytes given to `Program::compile`. Only
`Display` converts, rendering each invalid UTF-8 sequence as U+FFFD.

The same holds for save and load (`dellingr::snapshot`): every reason inside
a `SaveError` or `SnapshotError` is an enum (`CorruptionReason`,
`DecodeReason`, `InvalidBytecodeReason` with the verifier's
`ValidationReason`, `TableRestoreFailure`,
`SaveCollection`, `SnapshotField`), and `SaveError::Internal` wraps an opaque
`SaveInternalError`, an encoder bug. The strings that remain in either surface
are data: function names and ids, environment tokens, chunk names, and the
best-effort value path of `SaveError::UnregisteredFunction`.

`error()`'s value rule is the opposite of `tostring`'s for strings: a string
passed to `error()` is the error value itself and never goes through the
shared string metatable's `__tostring`. `State::tostring_rendering` owns the
`tostring` rule and `State::error_value`, beside it, the `error()` rule.

`error()` records the position prefix (`ScriptError::prefix`) from its level
for a string value and `PrefixLocation::Suppressed` for any other value, as
Lua 5.4 adds position information only to strings. `Display` follows the
recorded policy, so a host that builds a `ScriptError` itself chooses its own.
`PrefixLocation::Current` falls back to the error's own source and line when
there is no traceback frame; `TraceFrame` suppresses the prefix when the
selected frame is absent. A direct host call of the built-in `error` has
neither a traceback nor a location, so the omitted level and explicit level 1
render alike in that case.

## Compiler locations

Token origins carry a one-based line and a byte span. The parser cursor
is the end of the last consumed token, independent of lookahead. Errors
about a particular token use its start, including invalid characters and
invalid bytes. A jump whose absolute offset exceeds 8388607 instructions
reports the branch's origin, retained until patching. The offset counts
from the instruction after the branch.

Bytecode retains the line of each operation. A separate assignment store
uses its own target's name or closing `]`, including a literal string index
lowered to a field. Multiple stores run from right to left. Receiver reads,
key expressions and right-hand side operations keep their own locations.
A closure uses the `function` keyword even when its store is on another
line. A producer writing directly to a local keeps the producer's line.
Snapshots preserve the emitted lines.

## Error locations across callbacks

The first execution report fixes the location, traceback and instruction
context that `on_error` sees. Returning the same `Error` again preserves
all three and sends no further notification. This includes a direct host
call whose error had no Lua context, even if a later callback returns it
through a named Lua chunk.

When the VM adds a traceback to an unlocated error, it takes the source
name and line together from the innermost frame. The column is unknown.
A host that supplies a nonzero line or column with `Error::new` keeps
those coordinates and an absent `source_name()`. The default display
prefix still names the Lua call site. For example, a host error at
`500:7` returned on line 3 of `outer.lua` displays `outer.lua:3: ...`.
Even an unnamed caller on line 500 displays only `500: ...`. A nonempty
host-supplied traceback and its accompanying position are kept as given.

An error leaving `Program::compile` has its location sealed. The rejected
source's name, line and column, absent parts included, are its prefix even
after a Rust callback returns it through Lua. The VM adds the caller's
traceback. Only an `InternalError` can also acquire a `VmFault` at the
calling instruction. For example, `Program::compile("local =", Some(b"child.lua"))`
returned from a callback on line 3 of `outer.lua` renders
`child.lua:1:7: ...` with `outer.lua:3:` in the traceback. An unnamed
rejected source renders `1:7: ...` and `source_name()` stays `None`.
An oversized source name or an unsupported floating-point environment
refused before parsing leaves the compile error without a prefix.

## Argument error names

`ArgError` stores an optional function name. Its display includes that name as
`bad argument #N to 'name' (...)`; when no name was supplied, it prints
`<anonymous>`. An argument check made while no Rust function is running (from
the host, outside any callback) has no name.

For positive positions the display counts from the first explicit argument.
A call through `__call` supplies one callable value per step, innermost first.
A failure on one of these values reads `bad __call receiver #N to 'name' (...)`,
numbered in that order. For a method call (`obj:name()`, marked in the call
instruction), the method receiver follows those values. A failure there reads
`calling 'name' on bad self (...)`. For example, if `obj.name` is a table
whose `__call` is a Rust callback, `obj:name(x)` passes the table, `obj` and
`x`. The display calls `x` argument #1. `ArgError::arg_number` keeps the
callee's own position (3 for `x`). Negative indices retain their stack-relative
numbering. The innermost callback that returns the error decides, so an outer
callback that merely propagates it cannot renumber it.

An error raised by `State::raw_field` is an `ArgError` on the table argument
whose `ArgError::field` is the failing field name. The display prefixes the
detail with `field 'name': ` inside the usual parentheses (`bad argument #1 to
'spawn' (field 'x': number expected, got string)`, or `calling 'spawn' on bad
self (field 'x': ...)` for a method call), and `expected` and `received`
describe the field, not the argument. `ArgDetail::ValueOutOfRange` and
`ArgDetail::InvalidUtf8` cover an integral number outside the target integer
type and a string that is not valid UTF-8. `State::raw_fields` reads its
tuple of fields in order and returns the first of these errors, the one the
same reads made one by one would have returned.

The host-facing `State::check_any` and `State::check_type` helpers and the
string check behind `State::to_bytes` resolve the active Rust callback's name
only when validation fails. `check_optional_type` uses the same path when a
present, non-nil value has the wrong type. Returning an error from a callback
does not assign or replace its function name.

For a required argument's type mismatch, `ArgError::received` distinguishes
an omitted argument (`None`, displayed as `got no value`) from an explicit
nil (`Some(LuaType::Nil)`, displayed as `got nil`). This also applies when
the function accepts several types, as with a string or number in `string.sub`.

The name is the active Rust function's own diagnostic name, a property of its
function-table entry fixed when the entry was created:

- A host entry takes the name given to `State::add_rust_fn(name, f)` or
  `State::register_rust_fn(id, name, f)`. `State::set_global_named_rust_fn`
  uses the global name it installs.
- A standard-library entry takes its catalog id (`print`, `string.find`,
  `math.sin`), in every build.

Nothing is discovered at error time. The name does not depend on which globals
exist, on what the script calls the function, on whether it is held only in a
table (`game.spawn`), or on the `snapshot` feature, so a function reached under
several aliases renders one name, and a function never bound as a global is no
longer anonymous. Names need not be unique: two entries with one name are still
two distinct values. A name is not saved (a load takes names from the entries
its setup registers, so a newer build can rename a function without breaking
saves) and is never part of a function's identity or saveability. A snapshot id
is not a fallback name. The lookup compares entries, never code addresses, so
nothing depends on what the optimizer or linker merged.

Attribution follows dispatch. An error raised inside a nested Rust callback
names the inner function; validation in the outer callback after a nested
`State::call` returns names the outer one. A plain Rust helper called directly
by a callback, not dispatched through the VM, is attributed to that callback.

The standard-library argument validators that use `check_any_named`,
`check_type_named`, `check_optional_type_named`, or `argument_error` explicitly
set their library function name (`sub`, not `string.sub`), which applies on top
of the entry name. This includes the current `math.*` validators.

## Stack trace names

Stack trace frames for Lua code use the function name stored in bytecode. An
unnamed frame is displayed as `main chunk` only for a main chunk; any other
unnamed function is `function <source:line>` with the line of its `function`
keyword (`StackFrame::defined_line`, 0 for a main chunk). Snapshots store each
function's definition line, so labels survive save and load. Rust callbacks are
not traceback frames, so a callback called by Lua appears only through its Lua
caller frames. This traceback naming is separate from the optional function
name in an `ArgError`.

A tail call (`return f(...)` to a Lua function) replaces the calling
activation, so the replaced frames are gone from the trace, as in reference
Lua. The frame the replacement entered has `StackFrame::tail_called` set, and
`Error`'s display prints `(...tail calls...)` after it. The marker is not a
frame: `error(msg, level)` counts only surviving frames, so level 2 in a
helper reached by tail call blames the activation still running below it.
A refused tail call (an uncallable value, a stack or metamethod limit, an
interrupt) is reported at the caller's tail call instruction with the caller
still in the trace. A Rust function in tail position runs while its caller's
record remains, so `print` locations and host source context name the
caller's call site as for any call.

A location renders only what is known. A frame or error prefix of an unnamed
chunk shows just the line (`3: in main chunk`, `3: msg`); a line of 0 is
omitted, and an error with neither a source name nor a line, such as host API
misuse built with `Error::without_location`, has no prefix. A column appears
only when it is known for the selected site. There is no `[C]` marker: an
absent source name never means a native frame.

## Panics and poisoning

Errors are values; a panic is not an error and is never recoverable. A panic
that unwinds through VM execution skips every pop and restore on its way out,
so in-flight execution bookkeeping no longer describes the live frames. The
State marks itself poisoned instead of trying to make each site unwind-safe:

- Poison marking is owned by the unwind boundaries in `invoke_rust_fn`,
  `with_rooted_values`, `with_restricted_env` and `State::guarded`. Public
  entry points that can execute Lua, metamethods or host callbacks use
  `State::guarded`. Nothing is added to the dispatch loop or the recursive Lua
  call path.
- A poisoned State refuses every public `Result`-returning operation with
  `ErrorKind::StatePoisoned` (`SaveError::StatePoisoned` for `save_state`,
  `LoadError::StatePoisoned` when a `load_state` setup
  closure returns success after a panic). `gc_collect` becomes a no-op.
  Dropping a poisoned State is always safe. Host code cannot move a State
  out from behind the `&mut` a boundary holds (`State` is unsized, so
  `mem::take` and `mem::swap` do not compile), so the State a boundary
  poisons is always the one whose bookkeeping the panic skipped. Panics from caller-supplied
  `AsRef` arguments or `user_data` destructors touch no VM bookkeeping and do
  not poison.
- A callback that catches a panic and returns normally does not get its
  result processed. `invoke_rust_fn` drops the result before starting the
  private unwind. A panic from a boxed host error's destructor therefore
  propagates as a fresh panic. If the drop succeeds, the VM unwinds with a
  private marker payload so the outer frames skip ordinary error cleanup
  against the abandoned bookkeeping. `State::guarded` turns the marker into
  `StatePoisoned` for the host. That translation is only correct because the
  guard returns straight to host code, so VM-internal callers use the
  unguarded bodies (`call_unguarded` and kin), never the public entry points.
- Which public methods are guarded entries is derived and checked by
  `scripts/poison_contract.py`, not decided per method. A public `State`
  method in the native-call closure (`reference/native-calls.md`, where it
  is necessarily a `host-api` root), or one whose signature takes a
  callable over `&mut State` (a closure bound, a fn pointer, or a type alias
  or trait defined in `src/` that names one), has exactly one shape: its
  whole body is `self.guarded(|state| ...)`. The guard appears nowhere
  else, and only `src/main.rs` calls a guarded method. Registrations that
  take a `RustFunc` but only store it are a reviewed exemption list. The
  check is lexical and follows the direct-call convention of
  `reference/native-calls.md`; a generic `fn(&mut S)` or a trait object
  defined outside `src/` that hands out the State is not seen. It is not a
  type because the unguarded bodies' callers are the dispatch loop and the
  library callbacks, all inside the crate, so a token that only `guarded`
  and `invoke_rust_fn` could mint would have to cross the public `RustFunc`
  signature, and a crate-visible one would constrain nothing.
- The same script reviews every public trait in `src/` whose declaration
  names `State`, directly or through a type alias. A sealed trait in a private
  module is not hidden: a generic bound on a public subtrait can call its
  methods, which would skip the entry checks above. Such a trait takes a value
  only the VM can construct (the argument and result windows of
  `State::invoke`), or its exact declaration is on the script's reviewed list.
- Under `panic = "abort"` there is no unwind and nothing to mark.

`State::check_usable` (`check_save_usable` for the snapshot methods, which
report through `SaveError`) refuses a poisoned State before other work and
then refuses an unsupported floating-point environment with
`ErrorKind::UnsupportedFloatEnvironment`; poison takes precedence.
`State::check_poisoned` refuses poison only, for the reviewed value moves
whose outcome cannot depend on the environment (the list is in
`docs/determinism.md`). `scripts/poison_contract.py` checks this entry rule
for every public fallible method and admits the poison-only prologue only on
the methods it lists as environment-independent. Unlike poisoning, an unsupported-environment refusal leaves the State
usable once the host restores its environment (`docs/determinism.md`,
"Floating-point environment").
