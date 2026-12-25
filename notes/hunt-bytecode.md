# Bytecode investigation

Static review only. I traced the examples below through the implementation and read the tests. I did not execute them or measure performance. The operation counts below follow from the loops in the code.

The highest impact finding is work performed by a single CLOSURE instruction. Two ordinary source shapes cause cubic and quadratic analysis during execution, before the VM gets back to an interrupt poll. I also found wrong source locations, a method argument diagnostic that blames a nonexistent argument, and inconsistent initialization of repeated self captures in admitted snapshot code. The last requires edited bytecode. I found no source example producing an incorrect arithmetic result, a lost assignment, a wrong runtime charge or an unclosed live capture.

## 1. One closure creation can do cubic work without polling

**Cross-boundary defect in the interrupt latency contract.** The latency section of docs/budget.md and the module contract in src/vm/interrupt.rs bound the work between polls in terms of a straight run of instructions and linear passes, with exceptions for GC and host callbacks. They also describe the work as bounded by VM limits. The source cap does give a finite bound here. The per-instruction work description misses a potentially enormous native analysis inside one instruction. This is also a performance defect independent of that wording. No infinite unpolled bytecode cycle is required.

Consider a function with two captures. Repeat the indicated source statement N times in the body, without introducing a Lua loop.

```lua
local k, t = 1, {v = 2}
local function f(x)
    x = x + k
    x = x + t.v
    -- repeat the preceding field addition here
    return x
end
return 0
```

The caller never invokes f. The parser stores one flat statement list. Each field addition uses the same temporary for GET_UPVAL and GET_FIELD, then ADD_RR writes x. The literal pool, number of registers, number of captures, and number of distinct field sites needed by the numeric plan stay small. Field cache exhaustion simply makes later loads uncached.

* In src/vm/frame.rs CLOSURE enters State::reg_closure in src/vm/registers.rs. On a cache miss State::resolve_bytecode_runtime in src/vm.rs runs NumericLeaf::recognize synchronously. It does so before reg_closure's allocation check. The snapshot runtime builder runs the recognizer too.
* In src/vm/numeric_loop.rs the first attempt interprets upvalue loads as tables. The arithmetic read of k rejects that interpretation. The next attempt treats loads as numbers. Layout::receiver encounters the first t.v, finds that its register holds a numeric upvalue definition and puts that load's pc in wanted. Recognition abandons the scan, adds that one pc to receiver_loads and starts over.
* Each attempt gets exactly one field addition further. The same upvalue index and the same field key do not save this case. The exception list is keyed by load pc. Previously recognized loads bind t as a table, the field writes a number into the temporary and clears its table binding, and the next load is a new definition. Layout::site reuses the same site for all those loads. No branch limit applies.
* With j exceptions already discovered, the scan performs receiver_loads.contains(&pc) for each of the j earlier loads, in insertion order. Those searches alone visit 1 + 2 + ... + j entries. Summing over retries gives cubic work. Even replacing the Vec with constant-time membership leaves quadratic rescanning. Each attempt also clones the list and rebuilds the partial plan. There is no interrupt check in these retries. The comment bounding retries by distinct pcs is true but misses the nested work.

A second, independent shape costs quadratic work. Join N copies of `x < 1` with ` and ` in the following condition.

```lua
local function f(x)
    if x < 1 and x < 1 and x < 1 then x = 2 end
    return x
end
return 0
```

Generator::cond_logical emits N BR_LT_RK instructions with one common false target. Layout::branch pushes N separate pending edges. At each successive pc Layout::join retains and tests the entire pending vector, visiting N(N-1)/2 entries just at the comparisons. The 64-operation branching leaf limit is checked in recognize_with **after** scan. The plan is discarded at the end. The same pattern in a numeric for body reaches the loop planner, whose control operation limit is checked in Layout::finish after scanning. It can also affect State::load on the root. The syntax depth budget does not grow with the length of a flat logical chain. These examples need neither an edited save nor a large jump offset.

**Recommendation.** Replace speculative full rescans with a pass that records reaching definitions and uses. Classify each load from its uses and decline on ambiguous joins. Accumulate incoming facts by target pc using the existing meet operation, with a separate check for jumps into fused pairs. Stop building a branching plan as soon as its representation cannot accommodate the operations already seen. A straight-line plan can remain eligible until the first branch. Keep canonical dispatch as the fallback.

Separate immutable shape analysis from State-specific weighting and caches. A program can own its shape analysis once, and a verified saved graph can build it once at materialization. Leave string interning, runtime retention and closure allocation at their current observable points. This removes the large analysis from CLOSURE without changing the budget, adding a script limit or introducing an interrupt at a new script location. Keep the analysis itself linear even if moved out of execution.

For regression tests count scan visits, membership probes and pending-edge visits as N grows. Include an uncalled child and a numeric loop whose plan is rejected. Check the eligible leaf against canonical execution with both captures changing between calls. No wall-clock assertion is necessary.

## 2. The line table can point outside the loop that was interrupted

**Source-level diagnostic defect.** Bytecode::line_info claims to map instructions to source lines. docs/cli.md promises that line in the listing. Frame::branch explicitly polls before moving the cursor so the error identifies the jumping instruction. The cursor is correct, but its line can belong to an unrelated statement.

```lua
arm()
while true do end
return 17
```

Use a Rust callback arm that triggers the State's Interrupt and returns successfully with zero results. Callback entry has already polled. The next poll is the loop's backward JMP. The listing alone shows the issue without running a loop.

* The CALL on the first line sets Generator::line to 1. The true condition emits no test. The empty body emits nothing. Stmt::While uses jump(), which calls emit without a line. Its offset is -1 and its line is 1. State::line_before and the trace therefore blame arm() after it has returned.
* Remove arm() and put the loop first. The jump now gets line zero, which generate replaces by the next nonzero stamp. That is the unreachable return on the second line. Even a script consisting of just the loop and a trailing newline can inherit the EOF line.
* The same mechanism affects `repeat until false` and tests of locals. A separate listing-only example is `local x = 42` followed on another line by `return x`. LOAD_NUM gets the return's line. After an earlier stamped operation it can instead get that earlier line. Builtin and upvalue reads, moves, nil fills and break jumps also use ambient state. The verifier checks vector length only. Disassembly faithfully prints these stamps.

The parser already knows many of the discarded locations. Expr::line is used for allocation diagnostics only. Stmt::While lacks the loop terminator line, unlike NumericFor. Carry source origins through the tree and deferred Val descriptors, and require an explicit origin when emitting instructions, including synthetic edges. Attribute the while back edge to its header or closing token and the repeat edge to the condition. Define one consistent choice for a merged LOAD_NIL. Test listing rows and the deterministic arm callback case, including a loop with a differently stamped body.

**Replay impact.** saved_bytecode_node copies line_info into the save. Correcting stamps changes new snapshot bytes and diagnostics even if every opcode and cost stays identical. Existing saves retain their stored lines. Review goldens accordingly.

## 3. A callable method can blame argument 2 when only one argument was written

**Source-level diagnostic defect beyond the instruction decoder.** Instr::call, the method_call field of ArgError, reference/error-reporting.md and the diagnostic_texts integration tests describe numbering from the first argument the author typed, with a distinct bad self diagnostic.

```lua
string.m = setmetatable({}, {__call = table.concat})
local s = "separator"
return s:m(false)
```

The default string metatable looks the method up in the string library. SELF supplies s, CALL carries the method bit, and into_tail_call preserves it. State::resolve_callable in src/vm/eval.rs supplies the callable table ahead of s. The Rust handler sees the table, the string separator and false. The first two pass. In src/lua_std/table.rs the optional start index fails at callee argument 3. State::begin_callable_call passes only shape.method() to invoke_rust_fn. Error::settle_method_call preserves just that boolean, and ArgError's Display subtracts one. It reports bad argument #2 to 'concat'. The only written argument is #1. A non-tail call has the same problem.

For a receiver failure, use `local t = {m = setmetatable({}, {__call = table.concat})}` followed by `t:m()`. The separator check fails on t. The message names argument #1 even though the call has no explicit arguments. Multiple non-function handlers in a chain displace the receiver still further.

Keep arg_number in the Rust callee's coordinate system. Carry the count of inserted callable values through resolution to the innermost callback's error settlement, along with the colon flag. For a colon call the actual self is just after that prefix. Distinguish failures in the synthetic prefix from bad self. Preserve the existing rule for errors already settled by an inner callback. Test direct and chained handlers, CALL and TAILCALL, and verify both the structured position and display. No opcode change is needed.

## 4. Two value captures of the closure destination disagree

**Admitted edited snapshot only.** UpvalueDesc::Value in src/compiler.rs explicitly says that a slot equal to the CLOSURE destination is filled with the new closure itself. The implementation satisfies that rule for only the last such descriptor. Source resolution normally deduplicates a lexical name, so this does not implicate ordinary recursive local functions.

A minimal bytecode fixture can use two chunks with matching line tables, zero caches and the following contents.

| Chunk | Metadata | Instructions in order |
| --- | --- | --- |
| Parent | One local, max_stack 1, child index 0, no captures | LOAD_BOOL 0 1, CLOSURE 0 0, RETURN 0 1 |
| Child | max_stack 2, descriptors [Value(0), Value(0)] | GET_UPVAL 0 0, GET_UPVAL 1 1, RETURN 0 2 |

Supply the parent as a saved closure with no upvalues and its runtime recorded. Create the child by calling the restored parent. Both descriptors pass validate_child independently. validate_bytecode checks the two GET_UPVAL indices, and snapshot validate_closures checks already materialized closure references and arities. Nothing requires distinct Value source slots. The codec preserves both entries.

State::reg_closure allocates two separate closed cells initialized from the old true register. Each match assigns the same local variable own_cell, replacing the previous cell reference. After allocation only the last cell receives the new closure. Calling the child returns true and the child, where the descriptor contract gives the child twice. The earlier cell can also retain an otherwise dead object.

Patch every matching fresh cell after allocation, for example by walking the descriptors and corresponding capture refs when a self capture was seen. Keep the cells distinct because admitted code may write them independently. Alternatively reject repeated Value sources explicitly at admission and document the narrower accepted set. Test with a nonadjacent duplicate as well as the two-entry example and verify mutation of one cell leaves the other alone. Correcting initialization affects execution and subsequent save contents for these edited inputs.

## 5. Public bounds are broader in wording than in enforcement

**Documentation defects.** The current behavior is useful. Tightening the compiler to fit these descriptions could change accepted scripts and replay behavior.

* docs/limits.md describes MAX_TABLE_BATCH_SIZE as array entries per constructor batch. The public constant in src/limits.rs says maximum array entries emitted in a batch. It is the fixed count limit and batch stride. With 254 positional literals followed by a call returning two values, parse_table has no earlier flush, Generator::table emits a single open SET_LIST, and Frame::run_frame charges and reg_set_list writes **256** entries in one operation. With 255 returned values that becomes 509. A host reasoning about the largest atomic ArrayElement debit from the published 255 would be wrong. docs/budget.md correctly gives the live-count rule and zero static units. The dynamic constructor integration test uses 255 preceding entries, which flush first and miss this boundary. Test 254 plus two with a budget that admits the batch and then refuses a following positive charge. Document the fixed stride and open exception. Splitting the batch would change refusal points.
* MAX_EXPRESSIONS is described as the maximum expressions in one source construct. It bounds comma-separated expression lists and flattened concat operands. A single logical chain of 256 comparisons, a 256-term sum and a 256-entry constructor all compile under the relevant parser loops. Name the limited lists explicitly. Likewise MAX_FRAME_SLOTS bounds parameters plus simultaneous locals. The actual register frame can exceed 255, as a table plus 255 positional registers already demonstrates. The verifier deliberately checks max_stack separately.
* ScopeCost::units in src/cost_analysis.rs omits CONCAT from its enumeration, and the overflow argument in analyze_chunk lists only unit events and SET_LIST. A three-string concat contributes two Join units. The implementation and docs/budget.md agree. Include joins in the API description and proof, using the source operator count. The CLI caveat also leaves the open SET_LIST and runtime number conversion exceptions implicit. This last point is a clarity opportunity.

## Other observations and coverage

* The upvalue_scope_closing integration tests largely stopped testing their names when immutable captures became Value descriptors. In particular both for-loop variables, both break examples, the do block and the if-arm locals are never assigned after declaration. Their returned values would survive deletion of the relevant CLOSE. The while counter test does exercise sharing of an outer cell. Parser tests inspect emitted closes, which is useful separate coverage. The direct-while-break comment still claims a second close at loop exit even though the current exit skips the fall-through close. Add behavior tests that force a reference capture, for example `while true do local x = 5; f = function() x = x + 1; return x end; break end; local x = 8; return f()`. Expect 6. For per-iteration tests mutate the captured visible variable in each saved closure and call them after slot reuse.
* The append-only capture log drives close decisions before finish_chunk converts never-written captures to Value. Consequently loops can dispatch CLOSE on every pass when all their captures were closed at creation. Repeat with a captured body local also selects the materialized-condition path instead of cond_false. A structural optimization would compute close obligations from final reference captures by declaration and scope, including break edges. Avoid changing condition lowering accidentally. Scratch writes affect GC roots and changing bytecode affects saved instructions, line tables and jump spans. This is an optimization opportunity, with no demonstrated timing claim.
* The native stack coverage exercises deep individual syntax forms and flat chains. A useful additional test combines precedence levels within every parenthesis. Start with x and repeatedly surround it with `x or x and x < x .. x + x * ( ... )`. Each wrapper adds two active syntax units but keeps several Generator::expr, logical, compare_value and arith frames live during descent. The simple parenthesis case normalizes away in the tree. I could not establish an actual stack overflow by inspection. Treat this as an unverified coverage concern under the documented 2 MiB parse envelope.
* The verifier and finalizer deliberately implement independent cache allocation checks. Keep that independence. The global read exception to the verifier comment that a slot owns one site is worth spelling out. Repeated GET_GLOBALs of one literal share a slot, while each cached SET_GLOBAL gets its own. I found no cross-key alias in the admitted allocation rules.
* I checked register span endpoints, fixed versus open count encodings, adjacent producer and consumer windows, jumps into those windows, backward transfer polling, literal operand positions including KR arithmetic, template fallback and pinned writes, assignment operand staging, and disassembly decoding. In particular the extra negative signed jump value available to saved code is distinct from the symmetric compiler limit. The open SET_LIST zero in static analysis, raw global access, order of overlapping constructor writes and absence of a loop exit CLOSE after a break are deliberate. I found no separate defect in these behaviors or evidence of a concurrency failure in the immutable program representation.
