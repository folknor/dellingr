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

## LAT-020 - The string sort's sample is untimed on small and already sorted tables

Scope: `tables`.

The default string sort samples up to 64 cached key words and falls back to byte slices resolved once when at least 16 repeat. Every registered string probe sorts 2,000 names, so two likely inputs have no measurement:

- A small table of grouped names. With 16 strings or fewer the fallback cannot trigger, and the first 24 names of `nine_sort` have only 15 repeats, so these sort on cached words even when every pair ties.
- A table already in name order. Its first names resemble each other, so the sample can choose the slower form for names that are diverse as a whole.

Register a probe for each and measure against 0b48ebb with the finite meter before changing the rule. A threshold in proportion to the table would let one added name undo the choice, which the fixed count rules out.
