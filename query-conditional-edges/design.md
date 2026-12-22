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
condition can hold in that context, and a call or return is crossed only if the path's
assumptions survive it. Assumptions left open are allowed (R3); nothing depends on entry
points.

```
 index fixpoint ──► edge, resolve (with Conds) ──► settle pass (D3) ──► settle
        │                                                                  │
        ▼                                                                  ▼
 cond_edge, cond_call, cond_guard (D1)                                 settle (D1)
        └────────────────────────► query: CompactGraph + context (D5-D7) ◄┘
```

## Decisions

### D1. Four tables

**Decision.** Four new Parquet tables, every guard in them closed in its function (rooted at
one of the function's parameters), so no table names a call-argument vertex:

```
cond_edge (func_id, dst_var, dst_path, src_var, src_path, cond_id)   // one row per disjunct
cond_call (func_id, insn_id, target_id, cond_id)                     // calls and intent sends
cond_guard(func_id, cond_id, guard, kind, var, path, outcome_tag, outcome_target?, outcome_str?)
settle    (caller_id, insn_id, callee_guard_cond_id, by_cond_id?, cond_id?)
```

`cond_guard` holds one row per (guard, outcome). `guard` numbers the guards of one condition
densely from 0, and the rows of one guard share it. A condition is the conjunction of its
guards, and a guard with several outcomes (`Class` with several classes, `IndexConst` with
several strings, mostly from Cartesian mode) holds if any one of them does. Two guards on one
access path stay two: `x:A ∧ x:B` (both outcomes needed, which `Cond::from_guards` keeps,
`ctadl-index/engines/simple/src/cond.rs:565-590`) is not `x:{A,B}` (either). `settle` names guards by single-guard conditions, so a single id space covers both.
A `settle` row means: at call `insn_id` in `caller_id`, the callee's guard holds when
the caller's condition `cond_id` holds (null: `true`, an outright discharge) and, if `by` is
set, the caller's guard `by` holds.
**Instead of.** Condition columns on `assign` and `resolved_call` (rejected in D4), or
guards inline in each row, which repeats variable-length data on every edge.
**Satisfies.** R1-R3, R7.
**Reuses.** The `tables!` macro (`ctadl-index/src/facts/schema.rs:119`) and the
`CallTargetObject` encoding (tag column plus nullable payloads) of `call_target_assign`
(`ctadl-index/src/facts/parquet.rs:973-1024`). The id-to-content table pattern of
`import_id` / `function_id` (`schema.rs:245-263`).
**Invariants.** Every `cond_id` in `cond_edge`, `cond_call` and `settle` has its rows in
`cond_guard`, and loading checks it: a missing row is an error, never `true`. `true` is
written only as a null `settle.cond_id`. No other row's condition is `true`: a row that holds
always is in `assign` or `resolved_call` only. A condition's `guard` numbers are `0..n`.
**Touches.** `ctadl-index/src/facts/schema.rs:119-290`; `ctadl-index/src/index_engine/mod.rs:614-714`
(`IndexResult`, `try_save`, `try_load`); `ctadl-index/engines/simple/src/output.rs:34-107`.

### D2. Condition ids are per run; diff-index names them by content

**Decision.** `cond_id` is a dense id the index assigns per run, in whatever order it saves
conditions; two runs may number the same conditions differently, as they may number
instructions. A condition's `guard` numbers are as arbitrary as its id. `diff-index` names
each `cond_id` with `index_canon::Names` by its set of guards, each guard the set of its
`cond_guard` rows without the `cond_id` and `guard` columns, as it names instructions by
their signature rows (`ctadl-index-diff/src/insn.rs:220`). Names' Verus
theorem (`index-canon/src/lib.rs`, `theorem_names`) then says two conditions, on either side,
get one name exactly when they have the same guards; it needs no new proof. Like the
instruction case, it assumes the comparison on `cond_guard` rows is a total order
(`index-canon/src/lib.rs:1146-1147`), which is not proved. The SQL cross-check covers
`cond_guard` (no instruction column). Its id-to-name joins are one to one (`function_id`,
`import_id`, `xtask/src/diff_sql.rs:22-28`), so it gains a third kind of column: a
condition, named in SQL by the sorted list of its guards, each the sorted list of its
`cond_guard` rows without `cond_id` and `guard`. A null `settle.cond_id` is named `true`. That makes it an
independent check of the `Names` path. The other three tables name an instruction and are
outside it, as `assign` and `resolved_call` already are.
**Instead of.** Numbering conditions by their rank in content order in the index, so two runs
write the same ids: R11 asks only that `diff-index` find two runs identical, as the
determinism test does for every index table (`ctadl-ascent/tests/integration/determinism.rs:1-9`).
**Satisfies.** R11.
**Reuses.** `index_canon::Names` and its theorem
(`index-canon/src/lib.rs:1139`); canonical instructions (`CanonInsn`,
`ctadl-index-diff/src/insn.rs:1-38`).
**Touches.** `ctadl-index-diff/src/table.rs:139-170`, `:360-387`, `:504-535`; a new
conditions module beside `ctadl-index-diff/src/insn.rs`; `xtask/src/diff_sql.rs:32-88`.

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
fixpoint's results (R9).
**Satisfies.** R1-R3, R5 (it builds `Conds` through the same constructors, so Cartesian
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
and R9 holds trivially only for the tables that do not change. Accepted (2026-12-18).
**Satisfies.** R9, R12, R13.
**Reuses.** `final_call` as the query's call graph (`index_engine/mod.rs:776-789`).
**Touches.** `ctadl-ascent/src/cli/mod.rs:1496-1512` (building `QueryFacts`).

### D5. The query's context: assumptions on a root, and needs of the current function

**Decision.** A search state's annotation becomes `(TaintState, CtxId)`. `CtxId` interns a
context:

```
struct Ctx { assumed: GuardSet, needs: Map<GuardId, Antichain<GuardSet>> }
```

The **root** is the function the path was last `Free` in. `assumed` holds the guards over the
root's parameters that the path's conditional steps relied on. They stay open unless the
path returns from the root, where the call it returns through must meet them. `needs` is only non-empty while `Restricted`. It says, for each tracked guard of the
current function, the alternative sets of root guards under which the calls the path took
since the root make it hold (`∅` means it holds outright). A guard missing from `needs` does not hold.
In a `Free` state the current function is the root and each guard needs itself. `CtxId` 0
is the empty context.
**Instead of.** A bitset of held guards per state, as `intent.md` sketched. That cannot
express a path that relies on a guard no call it took has met: a source inside `h`, or a
path that arrives by a Return or a Global step, where the search has no caller
(`ctadl-ascent/src/query_engine/search.rs:128-137`). R3 allows that path, and if it later
returns out of `h`, the guard must still be checked at that call.
**Satisfies.** R1-R3.
**Reuses.** The sweep's `LazyAnnotation`, whose `expand` can prune an edge
(`ctadl-ir/src/graph/mod.rs:255`). It yields at most one annotation per edge and the sweep
calls it once per edge (`ctadl-ir/src/graph/sweep.rs:379`), so the trait gains a method that
yields several, defaulting to `expand`; D6's choices use it, and every existing annotation is
unchanged. The visited key already includes the annotation (`sweep.rs:382`).
**Invariants.** Contexts are interned per query run, in a table held in a `RefCell` beside
the graph, since `expand` sees only `&self` and `&G` (the query runs on one thread). A
transition `(CtxId, step)` is memoized, so each is computed once.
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
  `d` become the caller's `assumed`. A guard with no row at `t` prunes the step.
- **Global**: the new state is `Free` with the empty context. The path's assumptions about
  the function it left stay open (R3).

A disjunctive condition is several `cond_edge` rows, so several edges.
**Instead of.** Checking conditions only at the end of a path, which needs the whole path's
history in the state.
**Invariants.** Every discovered state lies on a consistent path. So first-visit sink
matching and absorption (`ctadl-ascent/src/query_engine/answer.rs:483-491`) stay sound: the
first state to reach a sink is a valid finding.
**Satisfies.** R1 (depth: `needs` composes across any number of calls), R2 (edges, and calls and
returns, take their condition), R3.
**Reuses.** `state_after`'s structure (`search.rs:128-137`); `successors_cut`'s Call and
Return loops (`compact.rs:1676-1708`).
**Touches.** `compact.rs:1467-1708`.

### D7. Where it lives in the graph, and the context-free path

**Decision.** `CompactGraph` gets a `cond_by_src` adjacency for `cond_edge` rows, labelled
with their `CondId`, and a side table of conditional calls keyed by `(site, target)`. The
search's step label carries the `CondId`, so `expand` sees it (`FlowEdge` is unchanged;
the condition is the graph's). A `cond_edge` row gets every step an `assign` row of the same
shape gets, each carrying the row's condition in the row's function's frame: the forward step,
and for a load the field-alias back-flow, for a whole copy the object hop, and the address
and saturating-read steps. So making an edge conditional only adds a condition to its steps;
it never removes one (R1). The search is generic over the annotation. An index with no
`cond_edge` and no `cond_call` rows runs the existing `TaintState` instantiation, so its
states, keys and memory are main's. Path replay (`search.rs:242-260`) and
`reach_projection` (`search.rs:338-393`) project the annotation back to `TaintState`.
**Instead of.** Putting the context in `CompactNode`'s bits: it has none free
(`compact.rs:198-213`). A forward step only for a `cond_edge` row (as first built in Phase 7):
a flow found when an edge holds always would be lost when it holds under a condition, against
R1. On the suite's 24 `cond_edge` rows, 10 are whole copies and none is a load.
**Satisfies.** R6, R10.
**Reuses.** `Adjacency` (`compact.rs:569-637`), `SideTable` (`compact.rs:497-552`).
**Touches.** `compact.rs:675-706`, `:737-1207`; `search.rs:242-260`, `:338-393`.

### D8. Format version and documentation

**Decision.** `INDEX_FORMAT_VERSION` goes from 9 to 10 with a line in its history. The four
tables are required on load, not `absent_is_empty`, so a version-9 index is refused by the
existing check. `docs/spec.md` (Summaries) and `docs/query.md` (`Paths`) get the text R8 asks
for. The register gains rows only for what is still not honoured (none expected beyond the
existing non-goals).
**Instead of.** Loading missing tables as empty (`schema.rs:95-97`), which would make old
indexes silently lose R1 (the requirements' C4, option a).
**Satisfies.** R7, R8.
**Reuses.** `check_index_config` (`ctadl-import/src/project.rs:1049-1073`).
**Touches.** `ctadl-import/src/project.rs:177-209`; `docs/spec.md:200-203`;
`docs/query.md:65-72`; `docs/limitations.md:62-90`.

### D9. How we know it's right

**Decision.** The query is right when it is consistent with the saved index, and only the
path oracle (D10) judges that, over the index's tables alone. The other checks are about the
index, or about the index and the query together against the program. Nothing about the
query's correctness rests on them, since the index may add or drop flows on purpose
(requirements, Terms).
- **End to end: hand-written expectations** for R1-R3 and R5. These are `.tnt` cases whose
  `sink`/`errsink` lines state the intended answer for the default index, checked by
  `flowy::check`, not against the reference (`ctadl-ascent/src/codegen/flowy.rs:186-202`):
  - the repro, and the same condition decided one and two calls up;
  - a conditional call;
  - a Return out of a conditional edge;
  - a source inside `h` taking its conditional edge, reported whoever calls `h` (R3), and the
    same path returning to a caller that fails the guard, where the return is pruned.

  The cases that start mid-program go in a subdirectory with its own runner, as
  `tests/tnt/cartesian/` has (`ctadl-ascent/tests/cartesian_flowy.rs:11-45`), outside
  reference parity. Whole-program cases stay top-level, so
  `engines_match_the_reference_up_to_the_register` still checks them (R4).
- **The query: the path oracle** (D10).
- **The index: settlement against `Report`.** For every conditional decision, the functions where
  composing `settle` rows up from the decision leaves no guard open must equal those where
  `Report::reach` settles it (`ctadl-index/engines/simple/src/report.rs:39-71`).

R9 and R10 are checked by `diff-index`/`diff-query` against main, and R11 by two runs
compared with `diff-index`. On Kong, apisix and TaintBench, findings are compared with main's by source
and sink. A finding whose path differs is listed, not failed (accepted 2026-12-18): the sweep
keeps the first route to each state (`ctadl-ir/src/graph/sweep.rs:382`), and a conditional
edge can offer an earlier one.
**Satisfies.** R4, R8-R10; checks R1-R3 and R5.
**Reuses.** `flowy::check`; the Cartesian runner's pattern; `Report`.
**Touches.** `ctadl-ascent/tests/tnt/` (a new subdirectory).

### D10. The path oracle

**Decision.** An exact checker over a saved index's tables, for the user to vet. It reads no
program and no IR. For each source it decides, with no bound, which sinks a path consistent
with the index's conditions reaches under the query's call/return discipline
(`search.rs:128-137`). The (source, sink) pairs with a consistent path must equal the query's
findings, and every path the query reports must itself be a consistent path of the index. It
has three parts:
- **The definition, per path.** `consistent` judges a whole path straight from the definition
  (requirements, Terms). It carries each conditional step's condition along the path's own
  calls and returns, by those calls' `settle` rows taken as given. The path is consistent if
  some choice of rows makes every condition hold or leaves it open.
- **The decision, over states.** Under the discipline, a path between two global steps first
  only returns, then only calls. The frame where it turns has no call linking it to a
  caller, so its guards are open. So a path needs only a finite summary of its prefix for
  the frame it is in:
  - after the turn, the frame's guards that can hold, fixed by the `settle` rows at the call
    that entered it and the caller's set;
  - before it, the guards it has relied on and owes to the caller. At a return they are met
    by a choice of `settle` rows, whose guards are then owed in the caller.

  A search over (vertex, discipline state, that set) is finite, and so decides every pair.
- **The query's own paths.** Each path the query reports is replayed in the oracle's graph:
  every step must be a step of the index, the path must obey the discipline, and `consistent`
  must accept one reading of it (several rows can give the same step). This checks
  soundness (R2) on the very paths a user sees, which comparing pairs cannot: the query can
  report a pair a consistent path justifies, by a path that is not consistent. It searches
  nothing beyond the path, so its cost is the reported paths' total length.

Soundness and completeness are split by input size:
- **Small inputs** (below): the search decides completeness (R1, R3) and the pairs, and the
  path check decides soundness.
- **Real inputs** (Kong, apisix, TaintBench, Phase 10): only the path check, on every path of
  every query run. The search is exponential in a function's tracked guards and runs once
  per source, so it is not planned there. On real inputs completeness rests on Phase 10's
  comparison of findings with main's.

Each pair the search finds comes with a witness path, which `consistent` must accept. Every
pair that enumerating each path up to a length bound (judged by `consistent`) finds, the
search must find too. The two cross-checks tie the search to the definition, on every input.

The search uses the same idea as D5's context (what the path assumed, what the current function
needs) but none of D5-D7's code: no interning by id, antichains, memoized transitions or compact
graph. Its inputs are small indexes of three kinds:
- tables generated directly, at random, within the schema's invariants (D1): every
  `cond_id` defined, guards closed in their function, `settle` rows at real calls. These
  reach shapes no program produces;
- hand-edited indexes, rows added or dropped as a user's rules would;
- indexes built from the flowy corpus and from small generated programs (function pointers
  and dispatch through forwarding chains of depth 1-3, with returns and globals), each in
  both DNF and Cartesian mode (R5).

**Instead of.**
- (a) Enumerating paths up to a length bound and judging each. With recursion, loops through
  globals or loops across calls there are infinitely many paths. A bound misses every pair
  whose consistent paths are all longer: at 12 steps it missed the flow that
  `funcptr_callee_local_sink_two_up.tnt` adds. Cutting a loop across a crossing changes the
  frames, so a visited set is not sound either. It stays only as a cross-check.
- (b) Cloning each function per call chain from the roots. That is an entry-point notion
  (`intent.md`, Assumptions), and it would treat open conditions as false.
- (c) The reference interpreter, which cannot judge a path that starts mid-program.

**Satisfies.** Checks R1-R3 and R5 at any depth, beyond the hand-written cases, and R2 on
the real inputs' findings.
**Reuses.** `IndexResult::try_load` (`ctadl-index/src/index_engine/mod.rs:691-714`). It
builds its own naive graph from the rows rather than `CompactGraph`, so a loading bug in D7
shows up as a difference.
**Touches.** a new test binary. For real inputs, a way to run the path check on a store's
query (Phase 10).

### D11. Cost

**Decision.**
- **Index.** The settle pass is one positive stratum over at most (calls into
  tracked functions) × (tracked guards) keys: about 205 carried rows over 59 functions on
  Kong (`relations.md`). The main fixpoint is unchanged. Its input copy is the call-argument
  slice of `points`, not all of it.
- **Query, no conditional rows.** It is main's instantiation (D7): same states and memory.
- **Query, conditional rows.** Every state of that run grows by about 11 bytes: the visited
  key from 12 to about 16 bytes (`ctadl-ascent/src/query_engine/compact.rs:212-213`), and the
  annotation each `SearchState` stores (`ctadl-ir/src/graph/mod.rs:262`) from 1 byte to about
  8 (about 50-60 B per state today). States multiply only in functions on a path down
  to a conditional edge or call, by the number of distinct contexts there, which is bounded
  by alternative sets of at most 5 tracked guards per function on Kong.

No path becomes asymptotically worse; the worst case is multiplicative in tracked guards per
function, measured small.
**Satisfies.** R6.
**Reuses.** `AnswerStats` state counts (`answer.rs:113-127`). Kong, apisix and TaintBench
run as plain `ctadl import`/`index`/`query` commands under memguard and `/usr/bin/time -l`,
with a main build and this branch's, from a script kept outside the repo (TaintBench stays
out of it by design). TaintBench imports with `--no-native-libs` and no `GHIDRA_HOME`, so no
pcode runs. The 100x budget is peak footprint over 100 x the import's
`ir-program.bitcode` size.
**Touches.** nothing beyond D3 and D7.

## Riskiest part

The query's state count on Kong. A callee entered from many callers that pass different
guards gets one copy of each of its states per distinct `needs`, even on paths that never
take a conditional edge. D11's bound rests on measured guard counts, not a proof. Limit:
`needs` holds only the tracked guards of the current function (those its own or its
callees' conditions use), and a context with no needed guards is `CtxId` 0. It shows up on
the first Kong query run after D5-D7. Counting states per context then tells whether the
tracked set must be narrowed further.

## Corrections to requirements

None.

## Concerns

None open.
