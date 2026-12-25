# Host API investigation

The most consequential defect is that an embedder can call the unchecked halves of the typed call protocol independently. This breaks both the global stack cap and callback frame isolation. The other major boundary problem is that loading a raw save can produce a partially initialized standard environment.

This was a read-only source review. I traced the public surface, dispatch and error paths, GC and snapshot interactions, and read the corresponding tests. The examples below are proposed reproducers derived from those paths. I did not compile or run them. I found no evidence of a data race in normal concurrent Program use, anchor release, FieldName sharing or interrupt delivery. The first finding is an API invariant failure in safe Rust, without any claim of memory unsafety.

## 1. High - The public invoke traits expose physical stack access

**Contract.** The value stack section of docs/limits.md requires checked growth on every path. Rust callbacks have a frame-relative stack. The host isolation tests specifically protect earlier slots and the Lua caller's registers. State::invoke promises one entry check, a preflight and restoration on every ordinary exit. Poisoned States refuse fallible operations.

**Path.** src/lib.rs exports InvokeArg, InvokeArgs, InvokeResult and InvokeResults. Each has a public supertrait in the private sealed module of src/vm/invoke.rs. This prevents external implementations. It still permits method resolution through a generic bound on the exported trait. The signatures of the four supertraits require only publicly obtainable arguments. In particular, the same resolution that makes args.push(state) and R::decode(state, base) work in invoke is available downstream.

An external crate can write all of the following without importing any private name.

```rust
use dellingr::{InvokeArg, InvokeArgs, InvokeResult, InvokeResults, State};

fn append<A: InvokeArg>(s: &mut State, a: A) {
    a.push(s)
}

fn append_many<A: InvokeArgs>(s: &mut State, a: A) {
    a.push(s)
}

fn read<R: InvokeResult>(s: &State, slot: usize) -> dellingr::Result<R> {
    R::decode(s, slot, 1)
}

fn read_many<R: InvokeResults>(s: &State, base: usize) -> dellingr::Result<R> {
    R::decode(s, base)
}
```

- Fill a raw State with set_top(MAX_STACK_SIZE as isize), then call append(&mut s, true). The bool implementation directly calls push_unchecked, which is Vec::push. get_top() is now 1,000,001. There is no StackOverflow. The tuple version can do this repeatedly. No poison or fault-injection check runs.
- Push a private host string, then a Rust function, then call it with zero arguments. begin_call removes the function and invoke_rust_fn sets stack_bottom to 1. The callback sees get_top() == 0. Inside that callback read::<String>(s, 0) still returns the private string. decode_with reads state.stack[slot] directly. It also lets the callback inspect suspended Lua slots by absolute index. A conversion failure even reveals the type. The tuple decoder accepts the same arbitrary base.
- A read on an empty stack panics at the Vec index. On a poisoned State with an abandoned argument, a read can return that argument or ResultConversion instead of StatePoisoned. Numeric conversions also bypass the floating-point environment check. No invocation, anchor or argument preflight is involved.

**Repair.** Move the authority to read and write into private window types. The encoder should receive only a reserved argument window and the decoder only the completed result slice plus the heap access needed for conversion. Construct these inside invoke. Another viable design puts a private, unconstructible permit on *every* supertrait operation, including the scalar ones. Hiding the trait path, sealing implementations or checking only the tuple methods leaves the hole open. RawField already illustrates the useful difference here. Its converter takes a FieldValue that downstream code cannot construct.

Add downstream compile-fail tests for each generic helper separately. The current invoke tests exercise State::invoke, including re-entry, so they always supply the checks that the helpers bypass. The receiver-method inventory in scripts/poison_contract.py also misses operations reached as trait methods on other types. Review public supertrait signatures as part of that gate.

## 2. High - A raw snapshot can load with libraries installed and an unprotected global table

**Contract.** State::load_state in src/vm/save_state.rs says the save alone decides whether the standard library is installed, with no override. docs/compatibility.md says getmetatable(_G) returns false and scripts cannot change that metatable. open_base explains why the protection matters for consistency between ordinary global loads and table indexing.

**Reproducer with snapshot enabled.**

```rust
let save = dellingr::State::raw().save_state().unwrap();
let mut loaded = dellingr::State::load_state(
    &save.bytes,
    Box::new(dellingr::DefaultCallbacks),
    |s| s.open_libs(),
).unwrap();
```

Run the following chunk on loaded.

```lua
local before = getmetatable(_G)
setmetatable(_G, {__index = {x = 42}})
return before, _G.x, x
```

The resulting environment has getmetatable, setmetatable and _G. The original metatable is nil, the store succeeds, and the reads give 42 and nil. No host raw metatable operation or edited save is needed.

**Why.** load_state selects builder.raw(), calls begin_load_setup and hands setup an unrestricted &mut State. open_libs_unchecked checks only in_restricted_env. Setup can bind the catalog, create all five environment objects and install the globals. GlobalEnv::restore keeps setup-only library tables. restore_environment_table appends setup-only string bindings, including _G and the functions, but unconditionally takes the saved metatable, here None. This detaches the protection table that open_base just installed. The shared string metatable remains active. The next save uses !global_env.env_tables().is_empty() and now advertises a standard environment.

There is also a function identity consequence. A raw State can register a host function under the stable id "print", install it under another global name and save it. If setup opens libraries instead of registering that host function, the saved id now resolves to the catalog print. The caller has supplied a different setup, but the stated absence of an override is exactly what would have ruled out this accidental catalog substitution.

**Repair.** Carry the required environment kind through setup and reject opening the catalog in raw load setup before binding any ids or installing anything. Keep normal State::raw().open_libs() outside setup. Check the kind again before materialization. Test an empty raw save, a raw save with a host-owned catalog spelling and standard saves with repeated open_libs. This changes which loads succeed and prevents a replay-visible change of bindings and future snapshot contents. Merely reattaching the protection table would still violate the raw-load contract.

## 3. Medium - Poison abandonment can turn a single destructor panic into a process abort

**Contract.** State::call and reference/error-reporting.md describe a swallowed nested panic followed by either callback result as abandonment translated at the host boundary. A new host panic unwinding through execution should poison and propagate. This concern applies to unwind builds.

In State::invoke_rust_fn in src/vm/eval.rs, the callback's result is still live when self.poisoned causes abandon_poisoned() to resume unwinding with PoisonUnwind. The abandoned result can be Err containing ErrorKind::HostError(Box<dyn Error + Send + Sync>). Its destructor is arbitrary host code. It runs during the synthetic unwind.

Take swallowed_panic_then_callback_error_is_still_abandoned in tests/integration/host/panic_poison.rs. Have the outer callback catch the nested panic, then return a boxed host error whose Drop panics. The original panic is already caught. The VM starts a second unwind with its private marker, and the destructor then panics during that unwind. Rust aborts before the outer catch_unwind can translate anything. The destructor can also observe thread::panicking() as true even though the host returned an ordinary Err.

Drop the result explicitly while poisoned, before raising the marker, as State::guarded already does when rejecting a normal return on a poisoned State. A destructor panic can then propagate as the fresh panic. Test with a Drop that records thread::panicking() into an atomic, avoiding an abort in the test runner. This is distinct from a host destructor panicking while an actual host panic is already in flight.

## 4. Medium - A caught panic leaves a fictitious current source

**Contract.** State::current_source promises None outside execution. State::is_poisoned keeps infallible observations available. The poisoning design deliberately abandons the activation records.

Compile a named chunk calling a panicking Rust function, catch the unwind around State::call, then read current_source() from the host. invoke_rust_fn resumes the panic and guarded marks poison. The ordinary unwind_invocation path never pops the Lua record. current_source reads call_stack.last() through host_context_frame without checking poison, returning the old chunk name even after execution has ended. The same happens after a swallowed nested panic becomes StatePoisoned. An outer callback that catches a nested panic can see the abandoned inner source as its current caller.

Return None when poisoned, consistent with the explicit poisoned fallbacks of typ, raw_equal and to_boolean. Test the named nested case and the direct unwind case. No frame cleanup is required. get_top also exposes abandoned argument counts after poison, which the panic tests acknowledge. Its documentation could specify whether this observation has any useful meaning.

## 5. Medium - The floating-point refusal from Program::compile escapes source-location sealing

**Contract.** The error-reporting reference assigns every compilation error its rejected source's location, including absent parts. Only the enclosing traceback is added when the error propagates through a callback.

src/compiler.rs applies seal_location in compile_with_globals. Program::compile in src/lib.rs first checks fp_env::unsupported and returns State::float_environment_error directly. That helper builds an unsealed Error::without_location. If a Rust callback temporarily changes the environment, attempts to compile, restores the environment and returns that error to a named Lua caller, locate_error fills the caller's line and host_error attaches the caller's source name. A different locationless compile refusal, such as an oversized chunk name, keeps both absent.

Seal all errors at the public compile boundary, keeping the environment check after source.as_ref(). Extend the isolated environment tests with the named outer chunk and compare both on_error and the returned error with the oversized-name case in host_error_reporting.rs. If environment refusals are intentionally attributed to the caller, the reference's universal claim needs that exception. Separately, the reference says the VM adds a VM fault to compilation errors. Error::with_vm_fault actually only stores one for InternalError. A normal SyntaxError gets the traceback alone.

## 6. Medium - Method argument diagnostics misidentify the receiver through __call

**Contract.** reference/error-reporting.md says method diagnostics count explicit arguments without the receiver and identify bad self. ArgError::arg_number retains the actual callee position.

Register a Rust function named "run" that calls check_type(3, LuaType::Number). Then run

```lua
local o = {run = setmetatable({}, {__call = handler})}
o:run(false)
```

Here handler is that Rust function. It receives the callable table, o, false. The failing value is the only explicit argument. begin_callable_call forwards shape.method() unchanged after resolve_callable has prepended the callable receiver. Error::settle_method_call and ArgError's formatter subtract exactly one. The message blames argument #2. A check failing on o instead blames argument #1, and a failure on the callable itself calls it the bad method self. Each additional callable layer moves the positions again.

Keep the callee position for programmatic use. For rendering, retain the number of inserted receivers along with the method flag and distinguish the method receiver from the callable chain. If diagnostics are meant to describe only the handler ABI, give handler calls their own convention rather than mixing source method numbering with handler positions. Cover direct and tail calls and verify that a nested callback's settled error is preserved.

## 7. Smaller contract discrepancies

### GC policy on construction

StateBuilder::gc_policy says a zero threshold collects before each allocation. GcThreshold::from_initial(0) selects Automatic(0). The first collection raises the threshold to at least live_score + 1. For example, build raw with gc_policy(0, 1000000, 2), then push two distinct short strings. The first check collects and installs the large minimum, the second does not collect. gc_set_threshold(0) is the fixed setting that actually checks true each time. A test intended to stress every allocation can silently exercise very few collections using the builder.

Also, build_raw describes the policy as active from the first allocation. MetaNames::intern and GlobalEnv::new use no_gc_allocator for all bootstrap allocations. A raw State with initial zero is returned still at threshold zero with a nonempty heap. The policy does operate during open_libs as promised. Document the bootstrap exception and distinguish automatic initial zero from fixed zero. Changing collection timing instead would be replay-visible.

### callbacks_mut cannot retrieve the advertised callback state

The method's rustdoc recommends using it to retrieve collected print output or other callback state. Its return type is &mut dyn HostCallbacks. The only methods of the trait are on_print and on_error. It has no state reader, Any supertrait or downcast operation. replace_callbacks hands back the same erased interface in a Box. A host with a Vec inside its callback and no separately retained handle cannot retrieve that Vec using this advice. Document a shared collector handle, or provide downcasting if this is intended to be supported directly. The existing callback tests using a separate shared recorder do not demonstrate the advertised use.

### Argument names are narrower than the README promises

The library usage section says argument errors raised while a Rust function runs name the function. A named callback returning state.to_bytes(1)? on a boolean emits an ArgError with no function name. expect_string_at passes None to expect_string_at_inner, and settle_method_call changes only argument presentation. This is a VM-generated argument error, even though the callback did not construct it. The narrower check_any, check_type and raw_field wording elsewhere is accurate. Either name this error at its creation or qualify the README. Avoid retroactively relabeling nested callback errors.

### The compiler description contradicts the executable cost model

Program::compile says compilation folds constant arithmetic. docs/budget.md and the two-literal arm of src/compiler/codegen.rs agree that it does not. The example 60 * 1000 emits runtime arithmetic and pays Mul. Fix the API description. Numeral parsing alone justifies the environment check.

### Exact cost observations have a saturation boundary

The mechanics section of docs/budget.md says the meter is exact and the counter is signed. Fuel::used is a saturating u64 measurement. The finite limit and remaining observation are signed. On a count-only State, consume_cost(u64::MAX) followed by consume_cost(1) succeeds twice and reports u64::MAX. Even a finite budget of 2 admits 1 then u64::MAX, with the same saturated used value. Fuel::remaining also saturates in i64. This behavior is deliberate in the meter tests. Document it for raw host charges alongside the saturation of model arithmetic and static analysis. The admission decision in these examples is correct.

### The interrupt latency wording understates work between polls

docs/budget.md and src/vm/interrupt.rs claim at most one linear pass per instruction or library step. In src/vm/table_ops.rs the all-number default sort copies the array, scans it with all, then walks it again to build keys before the first heap-sort poll. An all-string range also goes through a classification pass and key extraction. On completion there is a copy back to values and then a writeback to the table. A large string in print is copied to a Vec by tostring_bytes_unguarded and copied again into message with no intermediate poll. These are bounded operations. The stronger one-pass wording is false. State the actual bound as a bounded number of passes, including setup and writeback, or add polls if that granularity matters. I found no missing poll allowing a free infinite loop in the paths reviewed.

### State::set_user_data gives contradictory re-entry advice

The scoped thread-local example in prose says to put the world back before calling into any State so a nested callback sees the slot empty. Returning the world makes the slot available to a nested callback. Keeping the loan out makes the nested callback see an empty slot. Explain these as two different re-entry policies. The owned Send + 'static storage itself behaves as described.

## 8. Other observations and structural opportunities

These are separate from the defects above.

- **Restriction is shallow.** GlobalEnv::restrict copies values and the outer table's metatable. It discards writes to the temporary global table, but mutations to a whitelisted table persist. A host-installed __index fallback on the global table remains visible through _G.x even when x is absent from the whitelist. An __newindex redirect can persist writes in another table. For instance, install a fallback table containing x via the host metatable API, whitelist only _G, and compare x with _G.x. The first is nil and the second resolves the fallback. docs/compatibility.md describes raw global access, and the string metatable exception is explicit. Document this global metatable behavior alongside it so hosts know exactly what the whitelist filters. I found no basis for promising a deep sandbox or rollback of referenced objects.
- **A reused Error can acquire a partial new location.** The test returning_the_same_error_value_preserves_reporting_state returns the error twice from direct host calls and checks the notification count. Change the second call to a named Lua chunk invoking return_saved_error. report_frame_error calls locate_error even on a reported error, so an originally locationless error gets the second call's line and traceback. host_error skips source attachment because mark_reported is false. The first notification has no location, the return has a line and named trace but no source_name. report_escaping already bypasses all enrichment on a reported error. Decide whether the first report freezes the context or a later throw adds a separate context. Test this mixed route. Once-only notification itself works.
- **Native trace guards can corrupt another thread's marker stack in the debug feature.** src/native_call_trace.rs exposes a constructible unit struct ActiveEdge with automatic Send. record pushes on the current thread. Drop blindly pops on whichever thread owns the guard at destruction. Recording on A and moving the guard to B leaves a phantom edge on A and can pop an unrelated edge on B. A directly constructed guard can pop a marker without recording one. The normal native_call! expansion keeps guards local. Give the guard a private non-Send field and check LIFO identity on drop. This concerns trace evidence only.
- **The cross-thread interrupt test can pass without concurrent execution.** a_free_loop_stops_when_another_thread_triggers sleeps on the trigger thread while the other thread still has to compile, load and enter Lua. If the runner is delayed, the initial admission can observe the trigger. Use a callback that signals an already-entered chunk to coordinate the trigger and assert the interruption site. The separate synchronous loop tests do cover back edges.
- **The fault-injection and snapshot features have an undocumented ordering requirement.** validate_quiescent calls debug_assert_fault_injection_disarmed before checking rest_state. With both features enabled, arm_fault_injection(None) and save_state() on an otherwise idle State panics. This includes pure recording with no refusal armed. The hook is debug-only and the assertion clearly intentional. State the requirement to finish recording before saving in the hook docs, or exclude recording from snapshot admission.
- **Repeated library setup retires pins.** docs/limits.md says pins are never reclaimed. adopt_env_tables drops retired EnvTable records on reopening the libraries. A custom string key pinned only by an old library table can therefore die after the table is replaced and no reference survives. This is consistent with the retired table becoming ordinary. Qualify the lifetime of library pins by the lifetime of the role. Likewise docs/save-state.md says every save names every stock function. A raw save alone disproves this. A standard save can also lose a stock entry when all its bindings are deleted and it has no saved rendered identity. Binding the catalog does not serialize its entire registry.
- **One runtime construction recipe would reduce replay drift risk.** resolve_bytecode_runtime and resolve_bytecode_runtime_no_gc in src/vm.rs independently build the same BytecodeRuntime, including numeric loop and leaf recognition under the State's costing. Keep their distinct literal allocation and rooting protocols, but construct the runtime from the finalized literals, bytecode and costing in one place. There is no observed pricing mismatch today.
- **The invoke performance rationale is stale.** The module introduction says every operation in the equivalent stack sequence reads the floating-point control register. push_number, to_number and pop use check_poisoned alone. call_anchor still goes through guarded. The real remaining benefits include ownership of result cleanup and placing the callee before its arguments. No performance measurement was made here.

## Verification priorities

Start with the four external compile-fail cases and the raw-load setup case. These reach paths the existing positive API tests do not exercise. Then test the poison destructor observation and current_source after abandonment, followed by compile refusal attribution and callable-method diagnostics. None of these checks needs to change the cost schedule, add a loop limit, or widen the supported Lua language.
