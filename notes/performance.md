# performance.md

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

Findings filed by later work, after the 2026-11-30 hunt's entries closed.

## PERF-019 - `column_key`'s region still trails canonical dispatch

On 8e74179 (bygg, `brokkr bench wall`, best of 3, dirty experiment) with
every numeric-`for` region turned off at `FOR_PREP`, `column_key` ran
2315 ms against 2636 ms with its inner `sum = sum + us[i][key]` loop as a
typed region; every other region workload won with regions on. Deferring
the per-pass mirror publication to checkpoints that service the poll flag
closed most of it (matched 2610 to 2417 ms), leaving the region about 4
percent behind canonical dispatch (unmatched). The body (record read,
keyed record read, one add) removes almost no work, so the remainder is
the control runner's per-operation and per-entry overhead: entry setup
(the mirror and per-site arrays zeroed, mirror load, key resolution, 60
entries per kernel) and per-pass `charges` walk and two `cost_fits` tests.
Carrying the segment's admission into the tail was measured and refused
(reasoning at the tail charge). A persistent record-slot hint and a
minimum trip count are refused (reasoning at `State::record_slot` and the
`FOR_PREP` region entry). What would close it: cheaper entry (only the
arrays a body shape uses) or a recognition rule that declines a body with
nothing to remove, which needs a work model, not a one-workload threshold.
