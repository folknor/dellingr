# Laterals: structural, resource and cost-model observations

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

These are what the hunters raised beside their defects and did not claim as
broken contracts.

## LAT-001 - Free small-integer arithmetic through unpack and select

Scope: `cost-and-errors`.

**Free small-integer arithmetic through `unpack` and `select`.** `unpack` is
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

## LAT-006 - Separate the execution contracts in the numeric plan types

Scopes: `fast-paths`; in the performance hunt, `loop-regions`.

### Account from `fast-paths`

`LoopOp` overloads three bytes as mirror slots, targets, record IDs and site IDs. `eval` returns the left operand for every operation its callers are supposed to intercept, including stores and branches. The runner selection and const parameters supply that proof indirectly. I found no currently misrouted operation. This is a maintenance hazard because a missing arm can silently become a copy. I would lower a shared analysis into distinct value-only, leaf and region operations, with exhaustive execution of each and explicit exits carrying the resume PC. Keep one definition of call admission, pending result delivery and prefix publication. In particular `run_region` currently resolves all callees, drops them on discovering a branching leaf, then resolves them again in the control runner. A common admitted entry could move those bindings once. No speedup is assumed.

### Account from `loop-regions` (performance hunt)

eval treats every non-arithmetic variant as a copy. The runner relies on shape flags and match guards to ensure only Copy reaches that fallback. A future misclassification could silently compute a value. Give pure operations a distinct representation or make impossible operations fail at plan construction with an exhaustive check.

## LAT-019 - The shared math evaluation has not been measured

Scope: `math`, `fast-paths`.

The math library's callbacks and its library leaves now share one validate, price and evaluate definition (`Operation::evaluate` in `src/lua_std/math.rs`). Each leaf used to be a direct, force-inlined call; it now goes through a second dispatch, and through a function pointer for the one-argument functions. Two readers flagged this as a possible slowdown and neither measured it. A matched A/B between the commit that introduced the shared definition and its parent, on a registered workload heavy in `math.floor` or `math.sqrt` and with `--meter finite` as well, settles it. If it costs, keep the one definition and make the leaf resolve its operation at compile time.

Three later changes to the table library are unmeasured in the same way, all in the commit after 0b48ebb. A raw `table.move` charges each copy as it makes it. A sort of strings keeps one value buffer and looks up the interned bytes in every comparison, where it used to build a second buffer of keys. The raw positional shifts go through one shared admission function.
