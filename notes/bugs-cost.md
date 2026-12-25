# Cost accounting defects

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

## COST-005 - The analysis caveat leaves out charges dispatch makes itself

Scope: `cost-and-errors`.

Severity: low. Confidence: high on the omission; whether it misleads is a
judgement.

`CostAnalysis::caveat` promises "the standard explanation of the limits of this
static estimate" and `docs/budget.md` says it is "the same user-facing
explanation". It gives three reasons an estimate differs from a run: each
opcode counts once, loops and branches count once, and native library charges
are excluded because the callees of call opcodes are not inspected.

`docs/budget.md`, "Static analysis", names more, and they are not library
charges and involve no call opcode:

- a `..` pays one `NumberToText` per number operand at runtime, which the
  analysis drops. `local n = 5 return "x=" .. n` has no loop, branch or call;
  the estimate is 1 and the run costs 2. By the caveat's wording it should
  match;
- the `ipairs` step's `Add`, charged at `TFOR_CALL`, which the analysis does
  not count;
- an open `SET_LIST` counts zero elements.

The caveat's closing "It is not a runtime-cost bound" is correct, so this is an
incomplete explanation and not a false number. It is the text the CLI prints
and hosts are told to show, so it should name the conversions.

## COST-006 - ScopeCost::units documents fewer opcodes than it counts

Scopes: `cost-and-errors`, `bytecode`; in the performance hunt, `codegen`.

### Account from `cost-and-errors`

Severity: low, public documentation. Confidence: high.

The doc in `src/cost_analysis.rs` lists what makes units: "one per arithmetic,
negation, table-creation or table-write opcode, and the encoded element count
of each closed `SET_LIST`". Since cost model 9 it also counts:

- `CONCAT`, as operand count minus one `Join`s (`Instr::static_units`,
  `OpcodeCharge::PerJoin`);
- `FOR_LOOP`, as one `Add`. It is an arithmetic event but not an arithmetic
  opcode, so `units(Charge::Add)` for `for i = 1, 3 do end` is 1 where the doc
  leads a reader to expect 0.

"Library charges are always zero" is also misleading now that library calls
make `Add`, `Join` and `TableWrite`: the per-charge count is nonzero, it just
excludes the library's share.

### Account from `bytecode`

ScopeCost::units in src/cost_analysis.rs omits CONCAT from its enumeration, and the overflow argument in analyze_chunk lists only unit events and SET_LIST. A three-string concat contributes two Join units. The implementation and docs/budget.md agree. Include joins in the API description and proof, using the source operator count. The CLI caveat also leaves the open SET_LIST and runtime number conversion exceptions implicit. This last point is a clarity opportunity.

### Account from `codegen` (performance hunt)

**A documentation mismatch in code.** The prose on `ScopeCost::units` omits CONCAT joins even though `Instr::static_units` counts them. `instr_tfor_call` and CALL also have different static treatment by design. The actual charge declarations and analyzer should be the oracle.
