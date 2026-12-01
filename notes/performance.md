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

Findings of the 2026-11-30 performance hunt, which followed the cost model 9
event schedule (commits d549c6e, 10dfaaa, cde2246). A matched A/B against
f4ffa82 on bygg (invocation 58219568, three rounds) showed `constants` +40%,
`gsub_replace` +15%, `closure` +10% and `patterns` +8%. Eight hunters, two per
scope (Claude Opus 5.5 and codex `write-l3`), on four scopes: literal
arithmetic without folding, string and pattern charging, the closure
workload, and the cost machinery. Source-only: nothing was built or
measured, and every payoff is a hypothesis. "Rewrite" and "local" are the
hunters' own classifications. Where two hunters proposed different
redesigns for one bottleneck, the entry records both.

## PERF-005 - Literal arithmetic re-evaluated in control and call regions

Raised by both literal hunters; narrowed by the value program
(`FastPass` in `src/vm/numeric_loop.rs`), which evaluates literal
operations once per entry for straight-line loop regions without calls.

**Residue:** bodies run by `run_control_region` (branches, indexed reads,
records, nested loops) and straight-line bodies with leaf calls still
evaluate literal chains every pass, and `NumericLeaf` bodies every call.
These passes have mid-pass exits, so a value program there needs every
register materialized at each exit point (a segment rule), not only at the
pass end. Build it when a registered workload spends time on such a body.

## PERF-013 - Residue of the hunt's local changes

What the local changes left open:

- Plain substring search still recompares a long shared prefix at every
  candidate. An extended Z scan could compute candidate prefix lengths in
  linear host work while billing the same comparisons in candidate order,
  stopping logically at each `gsub` replacement boundary. Build when a
  workload searches with such needles.
