# Block-sweep query search: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines the query engine's search (`docs/spec.md` §4.1 step 3,
`docs/query.md` "What the engine does beyond the contract"). It must stay consistent with
`docs/spec.md` and with the contract of `docs/query.md`. `docs/spec.md` says nothing about
search order, so it needs no change; `docs/query.md` and `docs/debugging.md` do (R14). It does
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
  ID before the search discovers it.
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
| **Block** | The states of one function: those whose node has that `FunctionId`. The global frame is one block. |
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

**Paths**

- R6. **Valid paths.** Every reported path is a walk of the graph from a selected source's start
  node to a selected sink vertex, with call/return matching respected. It has at least one step
  and its sink is not on its start's vertex. It need not be shortest.
- R7. **The log suffices.** Paths are recovered from the log alone. A state's record follows its
  parent's.

**What does not change**

- R8. **Oracle.** For every input of `large-query-measurements.md` and every query the nightly
  regression suite runs, `ctadl diff-query` of the baseline's SARIF and the new build's, in its
  default mode, prints `IDENTICAL`.
- R9. **Contract.** The contract of `docs/query.md` holds for all four forms: (1), (2), and
  exactly one path per query, source, sink or pair. `tests/integration/query_contract.rs`
  passes unchanged.
- R10. **Determinism.** For a fixed build, index, models and options the SARIF is byte-identical
  across runs, and does not depend on interning order:
  `tests/integration/determinism.rs:276` passes unchanged. The search is single-threaded.
- R11. **Interfaces.** The CLI, its flags, the index's on-disk format, the SARIF's shape, the
  fields of the `QUERY_STATS` and `QUERY_SIZES` log lines, and the rows of `reach_projection`
  as a set do not change. No search is cut short by a limit.
- R12. **No pruning.** Neither the sink-reachability bitmap nor the two-ended search of the
  intent's "Pruning" section is part of this work.

**Cost**

- R13. **Measured.** The change is reported with before and after figures, on AccuWeather,
  org-wikipedia v0, Google-Chrome v0 and Telegram v0: `taint_search` time, whole-query user
  time, peak memory footprint, states and sweeps per search. Peak footprint and user time are
  not higher than the baseline's beyond run-to-run noise on any of them. (See C2: the intent
  gives no target.)

**Documents and tests**

- R14. **Documents.** `docs/query.md` (the searches and the path, lines 228-243),
  `docs/debugging.md` (lines 165-175) and `PERFORMANCE.md` (line 384) describe the sweep order
  and no longer say a path is breadth-first shortest. Code comments that say so are corrected.
- R15. **Tests of the order.** Tests check R1–R5 directly on small graphs: a forward edge is
  followed in the same sweep and a backward edge in the next; the early stop; the reach of an
  unstopped search against the breadth-first search's; and that the answer does not depend on
  the order of the endpoints.
- R16. **Tests that pinned a path.** A test or nightly case that fails only because another
  valid path was chosen is restated to what the contract fixes, or to the new path where the
  test is about a path's shape. No expected connection is removed.

## Design

### D1. Blocks (R1, R10)

A node's block is its `FunctionId`, the first field of `TaintNode`. A global vertex already has
`GLOBAL_FRAME` as its function (`search.rs:68`, `search.rs:566-576`), so the global frame is the
last block. Block order is numeric `FunctionId` order, which the index saves, so it does not
depend on interning. The graph exposes it to the generic search as one function from a node to
a block number; `TaintSearchGraph` is otherwise unchanged, and so are its adjacency lists.

### D2. The search (R1–R5)

A new generic search in `ctadl-ir/src/graph`, beside `find_annotated_paths_from_set`, with the
same inputs (graph, start set, `visit` callback) and the same result type, plus the block
function of D1. Its state:

- the log (D3);
- `visited`: state to log index, as today;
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

This design keeps a hash map for `visited` and has no bitmap over states; see C1.

### D3. The log and paths (R6, R7)

The log is the result's `states` vector: one record per discovered state, holding the node, its
`TaintState`, the log index of its parent and the edge taken, as `SearchState` does now
(`ctadl-ir/src/graph/mod.rs:260`). A parent is discovered before its child, so its record comes
first. A path to a target is its chain of parent indices, as `path_to` reads it
(`graph/mod.rs:287`); because a record holds its parent's index, no scan with a wanted set is
needed. `QueryPath` and everything the formatter reads are unchanged.

### D4. Callers (R3, R4, R9, R11)

`answer::search` (`answer.rs:283`) and `reach_projection` (`search.rs:753`) call the new search.
The targets, the one-target-per-vertex rule, the stop rule, the separate searches for a sink on
a source's vertex (`answer.rs:229-258`) and the final sort of paths are unchanged: none depends
on the order of discovery. `AnswerStats` gains the number of sweeps, logged on a new line or at
the end of `QUERY_STATS`'s existing fields.

`find_annotated_paths_from_set` stays, as the reference the tests of R15 compare reach with.

### D5. Why the oracle holds (R8, R9)

Reachability from a start set does not depend on the order of discovery (R4). Under
`each -> each` every reached target vertex gets a path, so the pairs are the same. Under an
`any` side the search may reach another sink first or from another source, which changes a
path's ends on that side only, and the default `diff-query` drops that side. Under `--strict`
the two builds differ, which the intent accepts ("valid but not shortest").

### D6. Tests and documents (R14–R16)

Known to pin the breadth-first choice: `answer.rs:628-631` (which source `any -> any` picks) and
`ctadl-ir/src/graph/tests.rs:371,415-416,432-433` (target order). Possibly affected, to be
settled by running them: `tests/integration/step_props.rs`, `cli.rs:194-212`,
`multi_import_sarif.rs:173-190`, `index_engine_tests.rs:1074-1088`, and the nightly cases, whose
`expected_lines` and `unexpected_lines` are checked against every step of every code flow
(`xtask/src/regression.rs:1309`, `xtask/src/assertions.rs:550`, `assertions.rs:589`).

## Concerns

- C1. **No dense state IDs, so no bitmaps.** The intent keeps two bitmaps over node IDs (125 MB
  for 500M nodes) and relies on a function-contiguous ID layout. The code has no such IDs: the
  graph is implicit, and the vertices of a function are not known before the search. Options:
  - (a) Number states as they are discovered and keep `visited` as a hash map; pending is a
    FIFO per function. Small change; order and determinism as the intent describes; memory per
    state as today.
  - (b) Number `(function, variable)` keys densely at graph build, function-contiguous, and key
    `visited` by `(variable id, path, 3 bits)`; adjacency becomes arrays indexed by variable
    id. Halves the visited key and removes hash lookups from the successor function, but
    rebuilds `TaintSearchGraph`.
  - (c) Materialize the whole state graph with dense IDs and real bitmaps. The vertex universe
    is up to variables × paths (millions × millions); not enumerable without a search.

  The spec assumes (a).
- C2. **No speed target, and (a) may not be faster.** Breadth-first and sweep order both expand
  each reached state once, and 73% of the search is the successor function, which (a) does not
  touch. (a) can gain only from locality and from stopping earlier, and may stop later than
  breadth-first on some queries. The intent names no figure. The spec assumes "measure, and do
  not regress" (R13); a real gain likely needs (b), or the pruning the intent defers.
- C3. **Reported paths change.** Paths may be longer and, under an `any` side, between other
  ends. The default `diff-query` stays `IDENTICAL`; `--strict` does not. Nightly cases check
  lines on interior steps, so some `expected_lines` may be lost or `unexpected_lines` gained
  with no change in connections. The spec assumes such cases are restated (R16), not that
  shortest paths are kept.
- C4. **Storage.** The intent says a block may be a Parquet row group or an ID range of a
  memory-mapped Arrow file. Today the whole index is read into memory
  (`ctadl-index/src/facts/parquet.rs:153`), `assign` is not grouped by function on disk
  (`ctadl-index/src/index_engine/cond_trie.rs:916`), and nothing uses Arrow IPC. The spec
  assumes no change to storage: a block is a function of the in-memory graph.
