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

## LAT-006 - Separate the execution contracts in the numeric plan types

Scopes: `fast-paths`; in the performance hunt, `loop-regions`.

### Account from `fast-paths`

`LoopOp` overloads three bytes as mirror slots, targets, record IDs and site IDs. `eval` returns the left operand for every operation its callers are supposed to intercept, including stores and branches. The runner selection and const parameters supply that proof indirectly. I found no currently misrouted operation. This is a maintenance hazard because a missing arm can silently become a copy. I would lower a shared analysis into distinct value-only, leaf and region operations, with exhaustive execution of each and explicit exits carrying the resume PC. Keep one definition of call admission, pending result delivery and prefix publication. In particular `run_region` currently resolves all callees, drops them on discovering a branching leaf, then resolves them again in the control runner. A common admitted entry could move those bindings once. No speedup is assumed.

### Account from `loop-regions` (performance hunt)

eval treats every non-arithmetic variant as a copy. The runner relies on shape flags and match guards to ensure only Copy reaches that fallback. A future misclassification could silently compute a value. Give pure operations a distinct representation or make impossible operations fail at plan construction with an exhaustive check.

## LAT-020 - A string sort may be slow when prefixes are shared only within groups

Scope: `tables`.

The default string sort skips the bytes every string in the range shares, then caches four bytes of each key. When names share a prefix only within a group, `enemy_...` beside `player_...`, nothing is skipped, and every comparison inside a group ties on the cached word and falls back to looking up both strings. With every key tied, 5b1fc19 took about twice as long as 0b48ebb on `prefix_sort`; the skip added in 61b6b4e covers only the fully shared case. The grouped case is unmeasured and likely in game scripts. Register a workload for it and measure against 0b48ebb with the finite meter before changing anything.

## LAT-019 - Raw positional shifts and heap_leaves are slower since the shared admission

Scope: `tables`, `fast-paths`.

`table.insert` and `table.remove` charge only the writes a shift reaches, through one admission shared by the leaves and the callbacks, and that costs time. Measured on bygg, release, matched pairs under every alignment recipe (`reference/performance.md` has the runs):

- `raw_shift` at dc88f61 is 5 to 10 percent slower than at 0b48ebb with either meter, after a first fix won part of the loss back.
- `heap_leaves` at 4a1c67f is 6.8 percent slower than at 0b48ebb with the count meter and 5.2 percent with the finite one, and lost 29 of 30 alignment pairs. The same fix made it slower than its own parent in the default build, but that part changed direction with alignment.

The comparison spans every commit in between, so the share owed to shift admission is not established. Isolate it first. Finding holes and settling the charge after storage that can fail are needed for the behaviour; the rest may not be. Keep the charges, the refusal points and the one definition.
