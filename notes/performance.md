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

## PERF-019 - Canonical `repeat` twin faster than the keyed-record region

`column_key` (numeric `for`; its inner `sum = sum + us[i][key]` loop runs
as a typed region) and `key_sweep` (the same kernel spelled with `repeat`,
so canonical dispatch throughout) were run back to back on bdac62a, bygg,
`brokkr bench wall`, best of 3 (runs 5b77ebc4 and ea4bb414): 50.8 us per
kernel for `column_key` (50.80 ms warm per `_bench` at K = 1000) against
48.4 us for `key_sweep` (53.26 ms at K = 1100), about 5% less time on the
canonical spelling. The two differ in loop-control bytecode at all three
levels, so this is a full-kernel comparison, not an isolated cost of the
region runner. A candidate mechanism: the region's record read takes its
own slot path (`State::record_slot`) instead of the canonical `GET_TABLE`
key-position hint that `key_sweep` probes, plus a region entry (mirror
load, key resolution) for each 64-iteration inner loop. Profile both at
hotpath scale before choosing between a hint in the region's slot path and
a minimum trip count for entering.
