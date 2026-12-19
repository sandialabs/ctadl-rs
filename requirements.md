# The query sees the index's conditional edges, with their conditions: requirements - DO-NOT-MERGE

Source: `intent.md`. These requirements hold for any of the three ways of carrying a
condition the user was offered (a, b, c); which one is the design's choice, and the user has
not yet committed to 1b. They must stay consistent with `docs/spec.md` (what the index
computes) and `docs/query.md` (what the query guarantees about the paths it reports).
`relations.md` lists what 1b would save, for the user's decision; nothing here depends on it.

## Background

- The index computes, for some flows, a condition under which they hold: "if `par_0@h` holds
  `ptr<first>`, then `res ⊇ arg0` in `h`" (`ctadl-index/engines/simple/src/analysis.rs:56-91`).
  The saved tables keep only the rows that hold always: `summary` and `assign` drop the rest
  (`ctadl-index/engines/simple/src/output.rs:22`, `:37`), and `resolved_call` keeps every
  decided call with its condition dropped (`output.rs:46-53`).
- The query walks saved edges. Entering a callee puts a search in `Restricted`, from which
  it cannot return to a caller (`ctadl-ascent/src/query_engine/search.rs:128-137`), so a flow
  through a callee's local edge that holds only under the caller's choice is found nowhere.
- The repro (parent ticket, `funcptr_callee_local_sink.tnt`): `h(x1, u, v) { t = x1(u, v);
  sink(t, U); }` called with `ptr<first>`, and from a second caller with `ptr<second>` and `W`
  in `u`. The reference interpreter reaches `sink(t, U)`; main does not. Saving the
  conditional rows as plain edges reaches it but also reports `errsink(t, V)` and
  `errsink(t, W)`, which the reference does not.
- On the regression suite 23 of 74,276 saved-edge candidates are conditional; on Kong 2,876
  of 562,044; on apisix 57 of 648,131 (parent ticket's counts).

## Terms

- **Condition**: what the index attaches to a fact that holds only under some outcomes of
  the program's critical statements (which function a pointer holds, which class a receiver
  has, which key an index has), stated over the function's parameters. A fact may hold
  under several alternative conditions.
- **Conditional edge**: a flow inside a function that the index derives only under a
  condition. **Conditional call**: a call the index resolves to a callee only under a
  condition.
- **Entry chain**: the calls by which execution reached a function, from an entry point.
  A condition holds or not on a given entry chain.

## Requirements

In priority order.

- R1. **Conditional flows are found.** Every flow the index derives under a condition is
  reported by the query from a source along an entry chain on which that condition holds,
  however many calls up the chain the condition is decided: the repro's `sink(t, U)` is
  reported, and so is the same flow when `main` passes `ptr<first>` to `h` through one or
  more forwarding functions.
  *From:* "the query doesn't load conditional edges"; "We are absolutely not going to throw
  away the precision of those edges".
- R2. **Conditions are honoured.** The query takes a step the index derives only under a
  condition (a flow edge inside a function, or a call to a callee the index resolved
  conditionally, entered or returned from) only on entry chains where that condition holds,
  at any call depth. The repro's `errsink(t, V)` and `errsink(t, W)` stay silent, and a callee
  decided only for `ptr<first>` is not entered from the caller that passes `ptr<second>`. See
  C1.
  *From:* "We are absolutely not going to throw away the precision of those edges during the
  relatively cheap query step." (A decided call is the index's conditional edge of the call
  graph.)
- R3. **Paths with no known entry chain.** A path that starts inside a function (a source
  there), or reaches it by a return or through a global, and takes a conditional edge, is
  reported only if some entry chain the index knows of meets the conditions it took. See C2.
  *From:* "not going to throw away the precision of those edges".
- R4. **The corpus agrees.** `funcptr_callee_local_sink.tnt` (in `ctadl-ascent/tests/tnt/`,
  and under `tests/tnt/cartesian/` if Cartesian mode differs) passes, as does
  `engines_match_the_reference_up_to_the_register` with no register row excusing it, and the
  two Lua cases of lua-closure-funcptr-captured-flow pass. A new case covers a condition
  decided two or more calls up.
  *From:* the parent case that started it (intent, "The case that started it").
- R5. **Cartesian mode.** Under `CondMode::Cartesian`, whose conditions are coarser
  (`cond.rs:59-68`), the query honours the conditions the index saved: it finds every flow R1
  requires and may report more than DNF mode, never fewer.
  *From:* "not going to throw away the precision" (whatever precision the index kept).
- R6. **Cheap where there are no conditions.** On an index with no conditional rows the
  query's time and peak memory are main's within noise (its findings are R10's). On Kong, apisix and the regression suite, query and index time and peak
  memory are reported against main's, and the query's peak against the 100x IR budget. See
  C4.
  *From:* "the relatively cheap query step".
- R7. **Saved, and versioned.** A saved index holds what the query needs to meet R1-R3, and
  the index format version goes from 9 to 10 (`ctadl-import/src/project.rs:209`): a version-9
  index is refused with the existing "re-run `ctadl index`" error
  (`project.rs:1049-1072`). See C5.
  *From:* "give me the relations of the index that need to be persisted".
- R8. **Documented.** `docs/spec.md` (Summaries, `docs/spec.md:200-203`) says the index saves
  conditional flows and the query follows them under their conditions; `docs/query.md`'s
  `Paths` (`docs/query.md:65-72`) says which paths with conditional steps are valid; the
  approximations register (`docs/limitations.md:62`) gains a row for anything the query
  still does not honour.
  *From:* the intent's change to what the index and query do (`docs/spec.md` is the overall
  design).

### Must not change

- R9. The rows that hold always in `assign`, `summary`, `resolved_call`, `intent_pair`,
  `global_flow`, `deep_summary` and `deep_assign`: identical by `ctadl diff-index` to main's.
- R10. Findings on inputs with no conditional rows: identical by `ctadl diff-query`.
- R11. Two index runs of the same input write identical tables, new ones included; `ctadl
  diff-index` and the SQL cross-check of the regression suite compare every saved table.
- R12. The `ctadl index` and `ctadl query` command lines and the SARIF result shape.
- R13. The global frame stays unconditional (`analysis.rs:172-186`); deep reads stay
  unconditional (`deep.rs:41-44`).

## Non-goals

- The ⊤ fallback: a guard still open at an entry function is not decided "for every outcome"
  (`analysis.rs:203-210`, "What is not here yet"). R3 judges paths by the entry chains the
  index knows of.
- Showing a path's conditions in its SARIF result.
- Making deep reads, or the global frame, condition-aware.

## Cut list

<details><summary>9 candidates merged, dropped or moved to design</summary>

- **One frame of entry context is enough (option a).** Dropped by R1's "however many calls
  up"; see C3.
- **The query carries a per-state bitset of conditions (option b).** Moved to design: the
  user has not committed to it, and R1-R3 can be met otherwise.
- **The index enumerates entry contexts (option c).** Moved to design, as above.
- **Which tables are saved, their columns, new tables or new columns.** Moved to design;
  `relations.md` is the input for 1b.
- **A bound on extra search states per vertex.** Moved to design; R6 asks for the measured
  cost.
- **Conditional sources, sinks and sanitizers at conditional call sites.** Merged into R2's calls:
  an endpoint at a call is reached through the call.
- **`reach_projection` follows the same rules.** Merged into R4: the parity test measures
  through it (`ctadl-ascent/src/query_engine/mod.rs:9-12`).
- **Results are deterministic.** Merged into R11 for the index; the query's results are
  already deterministic and R12 keeps their shape.
- **The four regression cases of the old branch `fix/query-conditional-edges` (old engine).**
  Dropped as a requirement: the old engine's cases may not reproduce on #355's engine; the
  design may reuse them as tests.

</details>

## Concerns

- C1. **Conditional calls in scope.** Today `resolved_call` drops each decision's condition
  (`ctadl-index/engines/simple/src/output.rs:43-53`), so the query enters a callee decided
  only for `ptr<first>` from every caller of `h`, including the one that passes
  `ptr<second>`. On the regression suite 24 of 119 decided calls hold only under a condition, on
  Kong 36 of 416, on apisix 16 of 49 (`relations.md`, table 2). Honouring them (R2's call clause) removes paths that run through such a
  call on the wrong entry chain, so it can remove findings main reports today, though by the
  index's own conditions they are false.
  - (a) *Recommended.* In scope, as R2 says: the same intent, and the same tables serve it.
    Every finding it removes on Kong, apisix and the suite is listed with the condition it
    fails.
  - (b) Out of scope: the query honours conditional edges only, and keeps entering every
    decided callee from every caller; R2 loses its call clause and the loss stays a register row.
  Until settled the requirements assume (a).

- C2. **Conditions no entry chain settles.** The index drops a guarded fact whose guard is
  still open at an entry function (no ⊤ fallback, `analysis.rs:203-210`). A query path that
  starts inside `h` (a source in `h`) and takes `h`'s conditional edge has no entry chain
  of its own. Should it be reported when some known caller chain passes `ptr<first>`, and
  not when none does?
  - (a) *Recommended.* Reported only if some entry chain the index knows of meets the
    conditions the path took (R3 as written). Consistent with what the index itself derives;
    a function no one calls (an exported API) reports no flow through its conditional edges.
  - (b) Reported whenever the path stays inside `h` and its callees, whatever the callers
    pass: simpler, but it adds paths whose conditions no caller meets.
  - (c) As (a), but an entry function with no callers counts as meeting every condition
    over its own parameters (a ⊤ fallback in the query only): finds flows through exported
    APIs, at the price of disagreeing with the index.
  Until settled the requirements assume (a).

- C3. **Exact at any depth rules out option (a).** R1 requires the flow when the condition
  is decided two or more calls up. Option (a) (one frame of entry context) loses it, so R1
  as written leaves only (b) and (c). Kong has 35 settlements that pass a condition up to a
  caller's own parameter (`relations.md`, table 4), so deeper chains are real there.
  - (a) *Recommended.* Keep R1 at any depth.
  - (b) Relax R1 to one call up, which admits option (a) and registers the deeper loss.

- C4. **A number for "cheap".** The intent says the query step is cheap but gives no budget.
  - (a) *Recommended.* R6 as written: identical on indexes with no conditional rows; on
    Kong, apisix and the suite, report the cost against main's and the 100x budget, and
    treat any query run over budget, or a query time more than 10% over main's beyond the
    spread, as needing your decision.
  - (b) A fixed ceiling now, e.g. query time and peak memory within 5% of main's on Kong and
    apisix.
  - (c) No number: report only.

- C5. **Old indexes.** R7 assumes a saved index of the old format is refused and must be
  rebuilt, as every earlier format bump did (`ctadl-import/src/project.rs:89-208`), with no
  migration. If that is the project's standing rule it belongs in `intent.md`'s
  Assumptions.
  - (a) *Recommended.* Yes: record "an index format bump means re-indexing; old indexes are
    not migrated" as a standing assumption.
  - (b) Old indexes must keep working with the query (it then treats them as having no
    conditional rows).

- C6. **Conditional summaries for `--summary` consumers.** A project that loads another's
  summaries maps only their unconditional rows (`ctadl-ascent/src/cli/mod.rs:2004-2005`;
  register row `docs/limitations.md:88`). The query does not read `summary`, and a callee's
  conditional summary already reaches the query as its callers' conditional edges, so the
  intent does not need it. Saving them (suite 22, Kong 64, apisix 7 rows) would let a
  consuming project keep them.
  - (a) *Recommended.* Out of scope; a follow-up ticket if wanted.
  - (b) In scope: `summary` keeps conditional rows with their conditions, and `--summary`
    maps them.
