# The query sees the index's conditional edges, with their conditions: design - DO-NOT-MERGE

Source: `intent.md`, `requirements.md`, `relations.md`. R and C numbers without a prefix are
the requirements'. This design takes option 1b with four saved tables, the settlement computed
by the index in a pass after its fixpoint (the user's choice, 2026-12-18). It does not
sequence the work.

## Overview

The index saves its conditional edges and conditional call decisions, each with a condition,
the conditions themselves, and a settlement table: for each call and each guard of the
callee, how the caller meets it. The query's search state gains a context, interned to one
id: the guards the path has assumed about the root function's parameters, and what each
tracked guard of the current function needs. A conditional edge is taken only if its
condition can hold in that context. A state whose assumptions no known entry chain meets is
never created.

```
 index fixpoint ──► edge, resolve (with Conds) ──► settle pass (D3) ──► settle
        │                                                                  │
        ▼                                                                  ▼
 cond_edge, cond_call, cond_guard (D1)                                 settle (D1)
        └────────────────────────► query: CompactGraph + context (D5-D8) ◄┘
```

## Decisions

### D1. Four tables

**Decision.** Four new Parquet tables, every guard in them closed in its function (rooted at
one of the function's parameters), so no table names a call-argument vertex:

```
cond_edge (func_id, dst_var, dst_path, src_var, src_path, cond_id)   // one row per disjunct
cond_call (func_id, insn_id, target_id, cond_id)                     // calls and intent sends
cond_guard(func_id, cond_id, kind, var, path, outcome_tag, outcome_target?, outcome_str?)
settle    (caller_id, insn_id, callee_guard_cond_id, by_cond_id?, cond_id)
```

`cond_guard` holds one row per (guard, outcome). A condition is the conjunction of the
guards with its `cond_id`, and a guard with several outcomes (`Class` with several classes,
`IndexConst` with several strings, mostly from Cartesian mode) holds if any one of them
does. `settle` names guards by single-guard conditions, so a single id space covers both.
A `settle` row means: at call `insn_id` in `caller_id`, the callee's guard holds when
the caller's condition `cond_id` holds and, if `by` is set, the caller's guard `by` holds.
**Instead of.** Condition columns on `assign` and `resolved_call` (rejected in D4), or
guards inline in each row, which repeats variable-length data on every edge.
**Satisfies.** R1-R4, R8.
**Reuses.** The `tables!` macro (`ctadl-index/src/facts/schema.rs:119`) and the
`CallTargetObject` encoding (tag column plus nullable payloads) of `call_target_assign`
(`ctadl-index/src/facts/parquet.rs:973-1024`). The id-to-content table pattern of
`import_id` / `function_id` (`schema.rs:245-263`).
**Invariants.** Every `cond_id` in `cond_edge`, `cond_call` and `settle` has its rows in
`cond_guard`. No row's condition is `true`: a row that holds always is in `assign` or
`resolved_call` only.
**Touches.** `ctadl-index/src/facts/schema.rs:119-290`; `ctadl-index/src/index_engine/mod.rs:614-714`
(`IndexResult`, `try_save`, `try_load`); `ctadl-index/engines/simple/src/output.rs:34-107`.

### D2. Condition ids are numbered by content

**Decision.** `cond_id` is the rank of the condition's canonical content (its sorted guards:
kind, function, variable, path, outcomes) among all saved conditions, so two runs number
the same conditions the same way. `diff-index` canonicalizes `cond_id` columns by joining
them to their `cond_guard` content, as it joins `import_id`. The SQL cross-check covers
`cond_guard` (no instruction column). The other three tables name an instruction and are
outside it, as `assign` and `resolved_call` already are.
**Instead of.** Saving the in-memory `Conds`/`Guard` handles, which are interned in run order
(`ctadl-index/engines/simple/src/cond.rs:37-40`) and would differ between runs.
**Satisfies.** R12.
**Reuses.** `Guard`'s content order (`cond.rs:295-296`); `diff-index`'s name join for
`import_id` (`ctadl-index-diff/src/table.rs:298-311`); canonical instructions (`CanonInsn`,
`ctadl-index-diff/src/insn.rs:1-38`).
**Touches.** `ctadl-index-diff/src/table.rs:139-170`, `:360-387`, `:504-535`;
`xtask/src/diff_sql.rs:32-88`.

### D3. The settlement pass: one program after the fixpoint, keyed by guard

**Decision.** A second ascent program, `Settle`, runs after `collect_lat_rows`. Its seeds are
the guards of the conditions on `cond_edge` and `cond_call` rows, each tracked in its own
function. For every `call_site(q, t, f, rs)` and tracked guard `g` of `f`, `g.map_roots`
onto `t`'s argument vertices opens it in `q`. The included `guard_rules` then settles it
(`guard_alt`), giving one `settle` row per alternative. The guards of `rs` (the call's own
condition), of each discharge's condition and each renamed `by` become tracked guards of
`q`, and the pass repeats until nothing new is tracked.
**Instead of.** (a) Extending `Report` (`ctadl-index/engines/simple/src/report.rs:26-71`),
which carries each whole decision up per `(holder, stmt)`, so rows multiply with every caller
and fact. Keyed by guard, a guard settled at a call is settled once for every fact that
needs it. (b) Adding the rules to the main program: `open_guard`/`guard_alt` feed the main
fixpoint's staging (`analysis.rs:836-848`), so seeding them there would change the main
fixpoint's results (R10).
**Satisfies.** R1-R4, R6 (it builds `Conds` through the same constructors, so Cartesian
mode coarsens them as the main fixpoint does, `cond.rs:896-924`).
**Reuses.** `guard_rules` (`ctadl-index/engines/simple/src/analysis.rs:1130-1154`), meant
for programs over a finished analysis (`:1128-1129`). `Report`'s way of seeding a program
from finished relations (`report.rs:76-86`).
**Invariants.** Only the `points` rows at call-argument vertices are copied in, not all of
`points` as `Report` does. The pass runs to completion, outside the index's `StopPolicy`
(accepted 2026-12-18: it is small on every input measured, `relations.md` table 4), and its
time is recorded in the index profile beside `fixpoint_secs`.
**Touches.** new `ctadl-index/engines/simple/src/settle.rs`; `engine.rs:59-120`.

### D4. Existing tables stay as they are

**Decision.** `assign`, `summary`, `resolved_call` and `intent_pair` are written exactly as
today. `resolved_call` keeps conditional decisions with their condition dropped. The query
treats a `(func, insn, target)` that also appears in `cond_call` as conditional. A
conditional decision never also holds always: `Conds` absorbs alternatives into `{true}`, so
such a decision would be absent from `cond_call` (measured: none on suite, Kong, apisix,
`relations.md` table 2).
**Instead of.** Dropping conditional rows from `resolved_call`. That changes what other
readers see (the Lua front end, `--summary` consumers, `ctadl-index/src/index_engine/mod.rs:776-789`),
and R10 holds trivially only for the tables that do not change. Accepted (2026-12-18).
**Satisfies.** R10, R13, R14.
**Reuses.** `final_call` as the query's call graph (`index_engine/mod.rs:776-789`).
**Touches.** `ctadl-ascent/src/cli/mod.rs:1496-1512` (building `QueryFacts`).

### D5. The query's context: assumptions on a root, and needs of the current function

**Decision.** A search state's annotation becomes `(TaintState, CtxId)`. `CtxId` interns a
context:

```
struct Ctx { assumed: GuardSet, needs: Map<GuardId, Antichain<GuardSet>> }
```

The **root** is the function the path was last `Free` in. `assumed` holds the guards over the
root's parameters that the path's conditional steps relied on, which the root's callers must
meet. `needs` is only non-empty while `Restricted`. It says, for each tracked guard of the
current function, the alternative sets of root guards under which the entry chain since the
root makes it hold (`∅` means it holds outright). A guard missing from `needs` does not hold.
In a `Free` state the current function is the root and each guard needs itself. `CtxId` 0
is the empty context.
**Instead of.** A bitset of held guards per state, as `intent.md` sketched. That cannot
express a path that starts inside a function (or arrives by a Return or a Global step) and
relies on a guard its callers have not yet met. The search has no entry chain there
(`ctadl-ascent/src/query_engine/search.rs:128-137`), and R4 needs exactly that case.
**Satisfies.** R1-R4.
**Reuses.** The sweep's `LazyAnnotation` and its `expand`, which can prune an edge
(`ctadl-ir/src/graph/mod.rs:255-257`). The visited key already includes the annotation
(`ctadl-ir/src/graph/sweep.rs:382`).
**Invariants.** Contexts are interned per query run. A transition `(CtxId, step)` is
memoized, so each is computed once.
**Touches.** `ctadl-ascent/src/query_engine/compact.rs:1739-1755`, `search.rs:128-137`.

### D6. The step rules

**Decision.** With `c` the step's condition (a `cond_edge` or `cond_call` row's, `true`
otherwise):

- **Taking a condition** `c = g₁ ∧ … ∧ gₖ` over the current function: choose one alternative
  per `gᵢ` from `needs` (or `{gᵢ}` itself when `Free`) and add their union to `assumed`. Each
  choice is one successor state. If some `gᵢ` has none, the step is pruned.
- **Intra** over a conditional edge: take `c`.
- **Call** at `t` into `p`: take the call's `c`. `p`'s `needs`, per tracked guard `g`, is one
  alternative per `settle(q, t, g, by, d)` row: the needs of `by` and of `d`'s guards in the
  caller, combined.
- **Return** at `t` (only `Free`): every guard in `assumed` must settle at `t`. Choose one
  `settle` row each, and take the call's `c` in the caller. The by-guards and the guards of
  `d` become the caller's `assumed`.
- **Global**: `assumed` must be feasible (D7). The new state is `Free` with the empty context.

A disjunctive condition is several `cond_edge` rows, so several edges.
**Instead of.** Checking conditions only at the end of a path, which needs the whole path's
history in the state.
**Satisfies.** R1 (depth: `needs` composes across any number of calls), R2, R3 (calls and
returns take the call's condition), R4.
**Reuses.** `state_after`'s structure (`search.rs:128-137`); `successors_cut`'s Call and
Return loops (`compact.rs:1676-1708`).
**Touches.** `compact.rs:1467-1708`.

### D7. Infeasible contexts are never created

**Decision.** `feasible(f, A)` holds when `A` is empty, or some call `t` of `f` in `q` settles
every guard of `A` (one `settle` row each, plus the call's condition) into an `A'` with
`feasible(q, A')`. A function with no callers settles nothing (C2a: no ⊤ fallback). The query
computes it on demand, memoized by `(f, A)`, as a least fixpoint that handles recursion. Any
step whose new `assumed` is infeasible is pruned.
**Instead of.** A saved "feasible" table (`relations.md`, optional tables): it would be keyed
by sets of guards, which the index cannot list in advance. Checking feasibility only at
sinks: sink matching counts a vertex on its first visit, whatever the state
(`ctadl-ascent/src/query_engine/answer.rs:483-491`), so an infeasible state that reached a
sink first would mask a feasible one.
**Satisfies.** R4, and keeps first-visit sink matching and absorption sound under D5.
**Reuses.** `settle` and `final_call`; nothing new is saved.
**Invariants.** Every discovered state's `assumed` is feasible from its root.
**Touches.** new module beside `compact.rs`; `answer.rs:478-494` (unchanged, relies on it).

### D8. Where it lives in the graph, and the context-free path

**Decision.** `CompactGraph` gets a `cond_by_src` adjacency for `cond_edge` rows, labelled
with their `CondId`, and a side table of conditional calls keyed by `(site, target)`. The
search's step label carries the `CondId`, so `expand` sees it (`FlowEdge` is unchanged;
the condition is the graph's). The search is generic over the annotation. An index with no
`cond_edge` and no `cond_call` rows runs the existing `TaintState` instantiation, so its
states, keys and memory are main's. Path replay (`search.rs:242-260`) and
`reach_projection` (`search.rs:338-393`) project the annotation back to `TaintState`.
**Instead of.** Putting the context in `CompactNode`'s bits: it has none free
(`compact.rs:198-213`).
**Satisfies.** R7, R11.
**Reuses.** `Adjacency` (`compact.rs:569-637`), `SideTable` (`compact.rs:497-552`).
**Touches.** `compact.rs:675-706`, `:737-1207`; `search.rs:242-260`, `:338-393`.

### D9. Format version and documentation

**Decision.** `INDEX_FORMAT_VERSION` goes from 9 to 10 with a line in its history. The four
tables are required on load, not `absent_is_empty`, so a version-9 index is refused by the
existing check. `docs/spec.md` (Summaries) and `docs/query.md` (`Paths`) get the text R9 asks
for. The register gains rows only for what is still not honoured (none expected beyond the
existing non-goals).
**Instead of.** Loading missing tables as empty (`schema.rs:95-97`), which would make old
indexes silently lose R1 (C5a).
**Satisfies.** R8, R9.
**Reuses.** `check_index_config` (`ctadl-import/src/project.rs:1049-1073`).
**Touches.** `ctadl-import/src/project.rs:177-209`; `docs/spec.md:200-203`;
`docs/query.md:65-72`; `docs/limitations.md:62-90`.

### D10. How we know it's right

**Decision.** Three oracles, none of which asks the reference interpreter about a path that
starts mid-program. The reference runs a whole program from its roots and can't answer that.
- **Hand-written expectations** for R1-R4 and R6. These are `.tnt` cases whose `sink`/`errsink`
  lines state the intended answer, checked by `flowy::check`, not against the reference
  (`ctadl-ascent/src/codegen/flowy.rs:186-202`):
  - the repro, and the same condition decided one and two calls up;
  - a conditional call;
  - a Return out of a conditional edge;
  - a source inside `h` with a caller that meets the guard (`sink`) and without one (`errsink`).

  The cases that start mid-program go in a subdirectory with its own runner, as
  `tests/tnt/cartesian/` has (`ctadl-ascent/tests/cartesian_flowy.rs:11-45`), outside
  reference parity. Whole-program cases stay top-level, so
  `engines_match_the_reference_up_to_the_register` still checks them (R5).
- **A cloning oracle** (D11).
- **Settlement against `Report`.** For every conditional decision, the functions where
  `settle` makes its condition feasible with nothing assumed must equal those where
  `Report::reach` settles it (`ctadl-index/engines/simple/src/report.rs:39-71`).

R10 and R11 are checked by `diff-index`/`diff-query` against main, and R12 by two runs
compared with `diff-index`. On Kong and apisix, findings are compared with main's by source
and sink. A finding whose path differs is listed, not failed (accepted 2026-12-18): the sweep
keeps the first route to each state (`ctadl-ir/src/graph/sweep.rs:382`), and a conditional
edge can offer an earlier one.
**Satisfies.** R5, R10-R12; checks R1-R4 and R6.
**Reuses.** `flowy::check`; the Cartesian runner's pattern; `Report`.
**Touches.** `ctadl-ascent/tests/tnt/` (a new subdirectory).

### D11. The cloning oracle

**Decision.** A new checker, for the user to vet. It copies each function once per call
chain from the roots, with recursion bounded. In each copy every guard is decided, so the
copy's index has no conditional rows. Main's condition-free query on the copies, mapped back
to the original functions, must equal the new query on the original. The query still starts
anywhere: a source inside `h` is in every copy of `h`. An uncalled function has one copy with
nothing known about its parameters, which is C2a by construction.
It runs on generated small programs (function pointers and dispatch through forwarding chains
of depth 1-3) written so that `callee cells merge`, which cloning undoes, does not arise. A
difference is a bug, or a register row to name.
**Instead of.** The reference interpreter, which runs a whole program from its roots and
cannot judge a path that starts mid-program.
**Satisfies.** Checks R1-R4 at depth, beyond the hand-written cases.
**Reuses.** Main's query, with no knowledge of conditions, as the trusted side.
**Touches.** a new test binary.

### D12. Cost

**Decision.**
- **Index.** The settle pass is one positive stratum over at most (calls into
  tracked functions) × (tracked guards) keys: about 205 carried rows over 59 functions on
  Kong (`relations.md`). The main fixpoint is unchanged. Its input copy is the call-argument
  slice of `points`, not all of it.
- **Query, no conditional rows.** It is main's instantiation (D8): same states and memory.
- **Query, conditional rows.** The visited key grows by 4 bytes (`CtxId`) on every state of
  that run (about 50-60 B per state today). States multiply only in functions on a path down
  to a conditional edge or call, by the number of distinct contexts there, which is bounded
  by alternative sets of at most 5 tracked guards per function on Kong. `feasible` is
  memoized and small.

No path becomes asymptotically worse; the worst case is multiplicative in tracked guards per
function, measured small.
**Satisfies.** R7.
**Reuses.** `AnswerStats` state counts (`answer.rs:113-127`); `xtask deep_eval`'s memguarded
runs and its 100x criterion (`xtask/src/deep_eval.rs:1725`).
**Touches.** nothing beyond D3 and D8.

## Riskiest part

The query's state count on Kong. A callee entered from many callers that pass different
guards gets one copy of each of its states per distinct `needs`, even on paths that never
take a conditional edge. D11's bound rests on measured guard counts, not a proof. Limit:
`needs` holds only the tracked guards of the current function (those its own or its
callees' conditions use), and a context with no needed guards is `CtxId` 0. It shows up on
the first Kong query run after D5-D8. Counting states per context then tells whether the
tracked set must be narrowed further.

## Corrections to requirements

None.

## Concerns

None open.
