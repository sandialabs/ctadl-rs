# Block-sweep query search: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines the query engine's search (`docs/spec.md` §4.1 step 3,
`docs/query.md` "What the engine does beyond the contract"). It must stay consistent with
`docs/spec.md` and with the contract of `docs/query.md`. `docs/spec.md` says nothing about
search order, so it needs no change; `docs/query.md` and `docs/debugging.md` do (R19). It does
not sequence the work.

## Background

- `ctadl query` answers a query with one search, or one per source
  (`ctadl-ascent/src/query_engine/answer.rs:192`). Each search is
  `find_annotated_paths_from_set` (`ctadl-ir/src/graph/mod.rs:342`): breadth-first, with a FIFO
  queue, a `visited` hash map keyed by state, and a `states` vector that holds each state's
  parent index and edge.
- The graph is implicit. A node is `(FunctionId, FlowVariable, Path, TaintLevel, ObjectScope)`
  (`ctadl-ascent/src/query_engine/search.rs:115`) and a state is a node with a `TaintState`.
  Successors are computed on demand from hash maps keyed by `(function, variable)`
  (`search.rs:387`), each list sorted by content (`search.rs:264-290`). No state has an integer
  ID before the search discovers it, and which paths occur on a variable is not known before
  the search.
- `FunctionId` is a dense `u32`, saved with the index, so its numeric order is fixed for an
  index (`ctadl-index/src/facts.rs:2122`). `GLOBAL_FRAME` is the reserved id `2^28 - 1`
  (`facts.rs:971`). `Path` and the names in `FlowVariable` are interner handles whose numeric
  order changes between processes (`docs/debugging.md:158-163`).
- A path is the parent chain of the first state reached on a sink vertex (`answer.rs:306-324`),
  so it is breadth-first shortest. The formatter reads a path's start node, sink vertex, and
  each step's edge and vertex, and nothing else of the search.
- `ctadl diff-query` by default compares the connections of the path results, cut down by the
  query's form, and prints `IDENTICAL` when they agree
  (`ctadl-query-diff/src/report.rs:114`). `--strict` compares every step.
- On the large inputs of `large-query-measurements.md` the search is 49–60% of the query's
  main-thread time, and about 73% of the search is the successor function.

## Terms

| Term | Meaning |
|---|---|
| **Variable key** | `(function, variable)`, the function being the global frame for a global: the key of today's adjacency maps. |
| **Variable id** | The dense `u32` number of a variable key. |
| **Block** | The states of one function: those whose variable key has that `FunctionId`. The global frame is one block. |
| **Block order** | Ascending `FunctionId`; the global frame, having the largest id, is last. |
| **Pending** | Discovered and not yet expanded. |
| **Sweep** | One pass over the blocks in block order, visiting only blocks with pending states. |
| **Log** | The search's append-only list of discovery records. |
| **Baseline** | The build at `b1eeb77fc`. |

## Requirements

**The search**

- R1. **Sweep order.** A search visits blocks in block order, skipping a block with no pending
  state, and repeats sweeps until no state is pending or it stops under R3.
- R2. **Within a block.** A visit expands the block's pending states in the order they were
  discovered, those discovered during the visit included, until the block has none. Successors
  are tried in adjacency order, which is content order, as today.
- R3. **Early stop.** A search stops the moment its last wanted target is discovered: the first
  target under an `any` sink side, every target vertex under an `each` sink side. The stopping
  rule per query form is the one of `answer.rs:9-14`.
- R4. **Same reach.** A search that is not stopped discovers exactly the states the baseline's
  search discovers from the same start set.
- R5. **One discovery per state.** Each state is discovered once and expanded at most once. Its
  parent is its first discoverer in the order of R1 and R2.

**The graph** (the mechanism is a decision already made)

- R6. **Variable ids.** Every variable key a search can reach has a variable id, given when the
  graph is built. The ids of one function are contiguous, and functions follow block order.
- R7. **Same edges.** The successors of every node, their edge labels and their order are those
  of the baseline's successor function.
- R8. **Compact states.** A state's key is its variable id, path, level, scope and call/return
  state, in at most 12 bytes. The successor function finds a variable's edges by its id, with
  no hash lookup keyed by function or variable.

**Storage**

- R9. **`assign` grouped by function.** In a saved index the rows of `assign` are in ascending
  order of their function column. The order within a function is not fixed. The table's
  schema and its rows as a multiset do not change: `ctadl diff-index` of an index by the
  baseline and one by the new build reports no difference.
- R10. **No format change.** The index format version stays 8
  (`ctadl-import/src/project.rs:189`). No reader relies on the order of R9, so the query gives
  the same answer on an index whose `assign` is in any order.

**Paths**

- R11. **Valid paths.** Every reported path is a walk of the graph from a selected source's start
  node to a selected sink vertex, with call/return matching respected. It has at least one step
  and its sink is not on its start's vertex. It need not be shortest.
- R12. **The log suffices.** Paths are recovered from the log alone. A state's record follows
  its parent's.

**What does not change**

- R13. **Oracle.** For every input of `large-query-measurements.md` and every query the nightly
  regression suite runs, `ctadl diff-query` of the baseline's SARIF and the new build's, from
  one index, in its default mode, prints `IDENTICAL`. Both read the same index, written by
  either build, because `diff-query` promises nothing of files from two indexes
  (`docs/spec.md` F12).
- R14. **Contract.** The contract of `docs/query.md` holds for all four forms: (1), (2), and
  exactly one path per query, source, sink or pair. `tests/integration/query_contract.rs`
  passes unchanged.
- R15. **Determinism.** For a fixed build, index, models and options the SARIF is byte-identical
  across runs, and does not depend on interning order:
  `tests/integration/determinism.rs:276` passes unchanged. The search is single-threaded.
- R16. **Interfaces.** The CLI, its flags, the index's on-disk format but for R9, the SARIF's shape, the
  fields of the `QUERY_STATS` and `QUERY_SIZES` log lines, and the rows of `reach_projection`
  as a set do not change. No search is cut short by a limit.
- R17. **No pruning.** Neither the sink-reachability bitmap nor the two-ended search of the
  intent's "Pruning" section is part of this work.

**Cost**

- R18. **Measured.** The change is reported with before and after figures, on AccuWeather,
  org-wikipedia v0, Google-Chrome v0 and Telegram v0: graph build time, `taint_search` time,
  whole-query user time, peak memory footprint, states and sweeps per search. Peak footprint
  and user time are not higher than the baseline's beyond run-to-run noise on any of them. The
  target is a `taint_search` time, graph build included, at least 30% lower than the
  baseline's on AccuWeather and org-wikipedia v0. A miss does not fail the work: it is
  reported with a profile of the search that says where the time went.

**Documents and tests**

- R19. **Documents.** `docs/query.md` (the searches and the path, lines 228-243),
  `docs/debugging.md` (lines 165-175) and `PERFORMANCE.md` (line 384) describe the sweep order
  and no longer say a path is breadth-first shortest. `docs/debugging.md` (lines 140-143) says
  `assign` is ordered by function and unordered within one. Code comments that say so are corrected.
- R20. **Tests of the order and the graph.** Tests check R1–R5 directly on small graphs: a
  forward edge is followed in the same sweep and a backward edge in the next; the early stop;
  the reach of an unstopped search against the breadth-first search's; and that the answer does
  not depend on the order of the endpoints. A test checks R7 against the baseline's successor
  function, kept for tests only, over every state reached on the Flowy fixtures.
- R21. **Tests that pinned a path.** A test or nightly case that fails only because another
  valid path was chosen is restated to what the contract fixes, or to the new path where the
  test is about a path's shape. No expected connection is removed. A nightly case whose
  `unexpected_lines` check changes is not restated without the user's review.

## Design

### D1. Variable ids and blocks (R1, R6, R15)

`TaintSearchGraph::new` (`search.rs:228`) numbers every variable key that can be a node:

- both ends of every `assign` row, each under `home` (`search.rs:68`): the successor function
  homes every destination (`search.rs:568-576`), so a global is reached under the global frame
  whether it is loaded or only stored;
- every `formal_param` key;
- for every call and every formal of its callee that can flow out, the caller's call-argument
  variable, which the return step builds today with `FlowVariable::call_actual`
  (`search.rs:534-543`). A formal of index 0 or more and type `Copied` never flows out
  (`isout`, `ctadl-index/src/facts.rs:1925-1936`), so it takes no return step and is skipped;
  its call-argument variable still has an id when an `assign` row or an endpoint names it;
- every endpoint's vertex, under the function the endpoint names, which is not homed
  (`answer.rs:99-106`).

The tables keyed by a row's own `(function, destination)`, `loads_by_dst` and `copies_by_dst`
(`search.rs:255-259`, `search.rs:325`), attach a row to that key's id when the key has one: it
is an endpoint's, or the destination is not a global. Otherwise the row is dropped, since no
node has that key. It is never merged into the homed key's list.

Ids are given function by function in ascending `FunctionId`, the global frame last. A table
of each function's id range gives a variable's block, and a table from id to
`(FunctionId, FlowVariable)` gives its key back.

Invariant: the order of ids within one function is never observable. Nothing iterates
variables in id order, and pending states are kept in discovery order (D3), so the ids may be
given in any cheap order within a function, such as first appearance, without a sort by
content.

### D2. The graph (R7, R8)

A node is `(variable id, Path, TaintLevel, ObjectScope)`: 4 + 4 + 1 bytes. The adjacency maps
of `TaintSearchGraph` (`search.rs:131-191`) keyed by `(FunctionId, FlowVariable)` become
arrays indexed by variable id, each a range into one edge array per kind, the edges holding
destination variable ids and in the content order they have today:

- `assign_by_src`, `addrs_by_src`, `loads_by_dst`, `loads_by_src`, `copies_by_dst`;
- `formal_ty`, as a per-variable entry;
- return steps: per formal variable, its `(call site, caller's call-argument variable id)`
  list, in the order of `callers_by_callee`;
- call steps: per call-argument variable, its `(call site, callee's formal variable id)` list,
  in the order of `callee_by_site`.

Whether an `Intra` edge is a `Global` edge (`search.rs:566-576`) is known per edge when the
graph is built: it is one exactly when the two ends are in different blocks. The `paths` set,
`sink_ext_by_var`, `value_of_source` and `sink_of_value` keep their hashing: they are keyed by
path, or are as small as the endpoints.

The path tests of a step (`substitute_prefix`, `concat`, the materialized-paths gate,
`saturating_read`, `isout`) are unchanged. The successor function may fill a buffer the search
reuses in place of returning a new `Vec` per call.

The baseline's graph and successor function stay in the crate for tests only, as the reference
of R7.

### D3. The search (R1–R5)

A new generic search in `ctadl-ir/src/graph`, beside `find_annotated_paths_from_set`, with the
same inputs (graph, start set, `visit` callback) and the same shape of result, plus a function
from a node to its block number. Its state:

- the log (D4);
- `visited`: the set of state keys;
- per block, the FIFO of its pending log indices;
- the ordered set of blocks with a non-empty FIFO.

A start state is discovered in the order given, before the first sweep. Discovering a state
appends its record, calls `visit`, and adds it to its block's FIFO. A sweep takes the least
block in the set at or above its position, drains that block's FIFO (new states of the same
block join the FIFO being drained), and moves on; when no such block is left and the set is not
empty, the next sweep starts from the first block. So a successor in a higher block is expanded
in the same sweep, and one in a lower block in the next.

Invariants:

- A state is in `visited` exactly when it has a record, and in a FIFO exactly when it is
  pending.
- The order of discovery depends only on the start order, block order and adjacency order. No
  hash container is iterated.
- The work is one expansion per discovered state, plus one ordered-set step per block visit. A
  block visit expands at least one state, so sweeps cannot spin.

There is no bitmap over states: a state's path is not dense in its variable, so `visited` is a
hash set of the compact keys of R8. Blocks are dense, so the set of blocks with work may be a
bitmap.

### D4. The log and paths (R11, R12)

The log is the result's `states` vector: one record per discovered state, holding the node, its
`TaintState`, the log index of its parent and the edge taken, as `SearchState` does now
(`ctadl-ir/src/graph/mod.rs:260`). A parent is discovered before its child, so its record comes
first. A path to a target is its chain of parent indices, as `path_to` reads it
(`graph/mod.rs:287`); because a record holds its parent's index, no scan with a wanted set is
needed. `answer::search` turns each node of a chain back into a `TaintNode` through the id
table of D1, so `QueryPath` and everything the formatter reads are unchanged.

### D5. Callers (R3, R4, R14, R16)

`answer::search` (`answer.rs:283`) and `reach_projection` (`search.rs:753`) call the new search.
Start nodes and target vertices are translated to variable ids on the way in. The targets, the
one-target-per-vertex rule, the stop rule, the separate searches for a sink on a source's
vertex (`answer.rs:229-258`) and the final sort of paths are unchanged: none depends on the
order of discovery. `AnswerStats` gains the number of sweeps, logged on a new line or after
`QUERY_STATS`'s existing fields.

`find_annotated_paths_from_set` stays, as the reference the tests of R20 compare reach with.

### D6. Why the oracle holds (R13, R14)

The graph is the same (R7), and reachability from a start set does not depend on the order of
discovery (R4). Under `each -> each` every reached target vertex gets a path, so the pairs are
the same. Under an `any` side the search may reach another sink first or from another source,
which changes a path's ends on that side only, and the default `diff-query` drops that side.
Under `--strict` the two builds differ, which the intent accepts ("valid but not shortest").

### D7. Tests and documents (R19–R21)

Known to pin the breadth-first choice: `answer.rs:628-631` (which source `any -> any` picks) and
`ctadl-ir/src/graph/tests.rs:371,415-416,432-433` (target order). Possibly affected, to be
settled by running them: `tests/integration/step_props.rs`, `cli.rs:194-212`,
`multi_import_sarif.rs:173-190`, `index_engine_tests.rs:1074-1088`, and the nightly cases, whose
`expected_lines` and `unexpected_lines` are checked against every step of every code flow
(`xtask/src/regression.rs:1309`, `xtask/src/assertions.rs:550`, `assertions.rs:589`).

### D8. `assign` on disk (R9, R10)

The index drains `assign` from a hash map keyed by `(function, source variable)`
(`ctadl-index/src/index_engine/cond_trie.rs:916`), so each such group is contiguous and the
groups are in hash order. The rows are put in function order once, where every engine hands
them over to be saved (`ctadl-index/src/index_engine/mod.rs:2867`), by a sort on the function
column alone, in place. The function column is the row's own, so a load of a global is with
the function that loads it, not with the global frame.

The writer's row groups stay 64K rows (`ctadl-index/src/facts/parquet.rs:175`) and are not cut
at function boundaries. Nothing in this work reads `assign` by row group or by function: the
query still loads the whole table, and the grouping is for a later reader. The graph build of
D1 does not rely on it, so an index written before this work is still read correctly and the
format version need not change.

## Concerns

None open.

Settled: state IDs. Variable keys are numbered densely when the graph is built (R6–R8, D1,
D2); states are not, so there are no bitmaps over states.

Settled: speed target. `taint_search` 30% lower on the two large searches, a miss reported
with a profile, and no regression anywhere (R18). Sweep order
expands the same states as breadth-first, so the gain to expect is the graph's (R8).

Settled: reported paths. Paths may be longer and, under an `any` side, between other ends;
`diff-query --strict` against the baseline differs. Tests that pinned a path are restated, and
a changed `unexpected_lines` check goes to the user (R21).

Settled: storage. `assign` is written grouped by function, with no new format version, since
nothing relies on the order (R9, R10, D8). The query still loads the whole index into memory; a block is a function of the in-memory
graph, not a row group, and nothing is memory-mapped.
