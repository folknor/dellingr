# Host API and error-reporting defects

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

## HOST-003 - A caught panic leaves a fictitious current source

Scope: `host-api`.

**Contract.** State::current_source promises None outside execution. State::is_poisoned keeps infallible observations available. The poisoning design deliberately abandons the activation records.

Compile a named chunk calling a panicking Rust function, catch the unwind around State::call, then read current_source() from the host. invoke_rust_fn resumes the panic and guarded marks poison. The ordinary unwind_invocation path never pops the Lua record. current_source reads call_stack.last() through host_context_frame without checking poison, returning the old chunk name even after execution has ended. The same happens after a swallowed nested panic becomes StatePoisoned. An outer callback that catches a nested panic can see the abandoned inner source as its current caller.

Return None when poisoned, consistent with the explicit poisoned fallbacks of typ, raw_equal and to_boolean. Test the named nested case and the direct unwind case. No frame cleanup is required. get_top also exposes abandoned argument counts after poison, which the panic tests acknowledge. Its documentation could specify whether this observation has any useful meaning.

## HOST-007 - A missing string-library argument is reported as a supplied nil

Scope: `cost-and-errors`.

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

## HOST-008 - callbacks_mut cannot retrieve the advertised callback state

Scope: `host-api`.

The method's rustdoc recommends using it to retrieve collected print output or other callback state. Its return type is &mut dyn HostCallbacks. The only methods of the trait are on_print and on_error. It has no state reader, Any supertrait or downcast operation. replace_callbacks hands back the same erased interface in a Box. A host with a Vec inside its callback and no separately retained handle cannot retrieve that Vec using this advice. Document a shared collector handle, or provide downcasting if this is intended to be supported directly. The existing callback tests using a separate shared recorder do not demonstrate the advertised use.

## HOST-009 - Some argument errors do not name the function the README promises

Scope: `host-api`.

The library usage section says argument errors raised while a Rust function runs name the function. A named callback returning state.to_bytes(1)? on a boolean emits an ArgError with no function name. expect_string_at passes None to expect_string_at_inner, and settle_method_call changes only argument presentation. This is a VM-generated argument error, even though the callback did not construct it. The narrower check_any, check_type and raw_field wording elsewhere is accurate. Either name this error at its creation or qualify the README. Avoid retroactively relabeling nested callback errors.

## HOST-010 - State::set_user_data gives contradictory re-entry advice

Scope: `host-api`.

The scoped thread-local example in prose says to put the world back before calling into any State so a nested callback sees the slot empty. Returning the world makes the slot available to a nested callback. Keeping the loan out makes the nested callback see an empty slot. Explain these as two different re-entry policies. The owned Send + 'static storage itself behaves as described.

## HOST-011 - The setup preflight refuses hosts it need not

Scopes: `strings`; in the performance hunt, `startup`.

### Account from `strings`

**The setup preflight explanation is stale.** `STDLIB_SETUP_HEADROOM` promises an exact four-slot overlap. `open_base` pushes the global table and its metatable. `set_table_str_key_value` roots its value in `in_flight.rooted_values`, interns the key and inserts directly. Neither occupies a value stack slot. The string table and its metatable also overlap by two. Math and table need one each. A host with two or three free slots is refused by the four-slot preflight. This is an unnecessary refusal under the current implementation, though the reservation itself is explicit. The exact-four test only proves sufficiency. Either describe the extra reservation as intentional or reduce it and test one slot short and exactly enough on a raw State with an existing stack prefix. Changing refusal points affects hosts near the cap.

### Account from `startup` (performance hunt)

**Another stale comment.** The library setup headroom comment describes four simultaneous stack entries for the protected global metatable. The current `set_table_str_key_value` uses a rooted value and local key, not two extra stack pushes. The four-slot preflight is still observable for a nearly full host stack. Correct the rationale separately without silently relaxing the refusal.

## HOST-012 - Restricted environments leave global metatable fallbacks visible

Scope: `host-api`.

**Restriction is shallow.** GlobalEnv::restrict copies values and the outer table's metatable. It discards writes to the temporary global table, but mutations to a whitelisted table persist. A host-installed __index fallback on the global table remains visible through _G.x even when x is absent from the whitelist. An __newindex redirect can persist writes in another table. For instance, install a fallback table containing x via the host metatable API, whitelist only _G, and compare x with _G.x. The first is nil and the second resolves the fallback. docs/compatibility.md describes raw global access, and the string metatable exception is explicit. Document this global metatable behavior alongside it so hosts know exactly what the whitelist filters. I found no basis for promising a deep sandbox or rollback of referenced objects.

## HOST-014 - A native trace guard can corrupt another thread's marker stack

Scope: `host-api`.

**Native trace guards can corrupt another thread's marker stack in the debug feature.** src/native_call_trace.rs exposes a constructible unit struct ActiveEdge with automatic Send. record pushes on the current thread. Drop blindly pops on whichever thread owns the guard at destruction. Recording on A and moving the guard to B leaves a phantom edge on A and can pop an unrelated edge on B. A directly constructed guard can pop a marker without recording one. The normal native_call! expansion keeps guards local. Give the guard a private non-Send field and check LIFO identity on drop. This concerns trace evidence only.

## HOST-015 - Saving with fault-injection recording armed panics, undocumented

Scope: `host-api`.

**The fault-injection and snapshot features have an undocumented ordering requirement.** validate_quiescent calls debug_assert_fault_injection_disarmed before checking rest_state. With both features enabled, arm_fault_injection(None) and save_state() on an otherwise idle State panics. This includes pure recording with no refusal armed. The hook is debug-only and the assertion clearly intentional. State the requirement to finish recording before saving in the hook docs, or exclude recording from snapshot admission.

## HOST-016 - The rejected-operation guarantee is per stack operation, not per call

Scope: `strings`.

**Scope of stack atomicity.** The blanket statement about rejected operations in `docs/limits.md` needs the distinction already present in `State::call`. A rejected individual push leaves the pool alone. A sequence can have completed earlier pushes. For example, call a rooted iterator over `"ab"` with `"(.)(.)"` from the host with exactly three free slots above the iterator and no other roots or pool entries for the individual letters. The step keeps the iterator, pushes subject and pattern, interns `"a"`, then fails pushing `"b"`. The call boundary removes the window and the cursor remains unchanged, but the interned first capture can remain until collection. Check `string_count()` with automatic collection held off and fresh, distinct capture bytes. If whole-result atomicity is desired for this operation, preflight the returned capture count after matching and validation. Otherwise state explicitly that the guarantee is per stack operation. Earlier successful mutations are already allowed by the call contract.
