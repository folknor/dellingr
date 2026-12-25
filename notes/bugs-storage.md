# Table and heap defects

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

## STORE-005 - Template selection affects next on never-live names

Scope: `tables`.

**Template selection affects next on never-live names.** For `local t = {a=nil,b=1,c=2,d=3,e=4} return next(t,'a')` the pinned nil slot gives 'b', 1. Writing the first field as `['a']=nil` disables the template and ordinary insertion of nil creates no slot, giving InvalidNextKey. Exhausting the chunk's template quota has the same effect. Templates preinstall dead keys, which mark_values and snapshot_view retain. This is a surprise outside the guarantee for previously live controls. I found no promise that never-live controls must work. Treat changing it as replay-visible.
