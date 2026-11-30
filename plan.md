# Block-sweep query search: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec into phases. R* and D* numbers
are the spec's, and the spec wins where the two disagree. Each phase builds, passes the gate
named in it, and is one commit.

Code, comments, help text and docs must never cite the spec's or this plan's numbers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2, 3, 4, 5 | 1 is timing lines, 2 the `assign` order, 3 the generic sweep search, 4 the compact graph, 5 the baseline-comparison wrapper; none needs another's code |
| 2 | 6 | wires 3 and 4 into the query; needs 1's lines to extend |
| 3 | 7, 9 | 7 runs the nightly suite against the baseline with 5's wrapper; 9 is docs and comments; disjoint files |
| 4 | 8 | the measurements, on a quiet machine, after every code change |

Phases 3 and 4 are additive: new code with no caller, tested alone. Phase 6 is then the only
commit that changes what `ctadl query` prints, so a regression delta has one cause. Phase 2
changes only the row order of one saved table and is independent of the search. Phase 8 runs
last and alone because it times things.

Shared files in wave 1: `ctadl-ascent/src/query_engine/search.rs` is owned by phase 1; phase 4
may change only the visibility of the items it names. `ctadl-ascent/src/query_engine/mod.rs` is
owned by phase 4 (one `mod` line). `ctadl-ascent/tests/integration/query_contract.rs` and
`cli.rs` are owned by phase 2.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression                  # needs the Nix dev shell's toolchains
    cargo xtask regression --frontend lua   # needs no toolchain
    ctadl diff-query A.sarif B.sarif        # exit 0 and IDENTICAL, 1 DIFFERENT, 2 error
    ctadl diff-index A B                    # the same exit codes

Rules for every gate: a long suite runs in its own cargo target directory, and no build
replaces a binary that a running suite uses. Measurement output goes to files outside the
repository. Large runs go under a memory guard (the `memory-guard` skill's `memguard.sh`).

"Baseline binary" below is a release `ctadl` built from `b1eeb77fc` in a separate worktree and
copied outside the repository. `HEAD` differs from `b1eeb77fc` only in `intent.md` and
`spec.md`.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Build the baseline binary and record the "before" outputs.

- Inputs: the four stores of `large-query-measurements.md` §3 (AccuWeather, org-wikipedia v0,
  Google-Chrome v0, Telegram v0) and its model file. If the baseline binary refuses a stored
  index, re-index that app with the baseline binary and say so.
- Per app, three runs of `ctadl query <project> -m <models> -o <out>.sarif` with
  `CTADL_QUERY_SIZES=1` and `RUST_LOG=warn,ctadl=info,ctadl_ascent::query_engine::search=debug`
  under `/usr/bin/time -l`, 100 GiB guard. Keep the SARIF, the time report and stderr of each
  run. Record the median user time, peak memory footprint, and the `QUERY_STATS` and
  `QUERY_SIZES` lines.
- Per app, from the SARIF: its size in bytes, the number of path results, and the largest and
  the total number of thread-flow locations over all code flows. Sweep-order paths have no
  length bound relative to breadth-first ones, so later phases compare against these.
- Check the three SARIFs of one app are `IDENTICAL` under `ctadl diff-query --strict`.
- Run `cargo test --workspace` and `cargo xtask regression` on the unchanged tree and keep the
  pass/fail list, so a later failure is known to be new.

**Gate.** The files exist for all four apps; the two suites' results are recorded.

**As built.**
- At `b1eeb77fc` the query given only `-m android-privacy.json` is `query(source -> sink);`: one search stopped at the first sink, 1,910–7,520 states. It does not exercise the search, so these runs measure load, endpoints and output only. Two search-heavy workloads were added, each passed as an extra `-m` file, and they are the R18 workloads from here on:
  - **A** is `query(source -> each sink);`, one exhaustive search, on all four apps.
  - **B** is `query(each source -> each sink);` on AccuWeather and org-wikipedia. It does 1,212 and 568 searches, or 288M and 87M states.
  - Baseline medians of user time: A is 37.3 / 19.0 / 24.9 / 49.1 s (AccuWeather, org-wikipedia, Chrome, Telegram), and B is 180.7 / 53.5 s.
- AccuWeather's store holds only the whole app (project `app`), so "AccuWeather" means that project, as in `large-query-measurements.md` §3.
- The stores were cloned to `/Volumes/Shampoo/ctadl-block-sweep/stores/`. The baseline accepted every index. The binary is built with `-p ctadl-ascent --bin ctadl`.
- On the unchanged tree:
  - `cargo test --workspace`: 2192 passed, 4 ignored.
  - `cargo xtask regression`: 262 passed, 4 xfail.
- The raw data and summary are in `/Volumes/Shampoo/ctadl-block-sweep/phase0/`.

## Phase 1: time the graph build and the search (R18)

Depends on: nothing.

**What.** Nothing in the tree times the search: `taint_search` in `large-query-measurements.md`
is a frame name from a `sample` of an older binary, and `taint_analysis`
(`ctadl-ascent/src/query_engine/mod.rs:192`) is called at `ctadl-ascent/src/cli/mod.rs:1156`
with no timer. This phase adds one debug log line and changes no behavior. The "`taint_search`
time" of R18 is, from here on, graph build plus search as this line reports them.

**Files.**
- `ctadl-ascent/src/query_engine/search.rs:638-654` (`answer_query`) — time
  `TaintSearchGraph::new` (`:640`) and `answer_counted` (`:643`) with `std::time::Instant`;
  drop the graph explicitly once the paths are in hand and time that too. Log, at debug and
  after `QUERY_STATS`, a new line
  `QUERY_TIME graph_build_ms=… search_ms=… graph_drop_ms=…`. The fields of `QUERY_STATS`
  (`:644-654`) and `QUERY_SIZES` (`:711-722`) do not change (R16).

**Tests.**
- Existing, still passing: the whole workspace. No test parses the log lines.
- Regression: with this build, the org-wikipedia v0 SARIF is `IDENTICAL` to phase 0's under
  `ctadl diff-query --strict`.

**Measurement.** With this build, three runs per app as in phase 0; record the median
`graph_build_ms`, `search_ms` and `graph_drop_ms`. These are the "before" figures for R18's
graph build and `taint_search` times. Check user time and peak are within noise of phase 0's.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`, and the `--strict` comparison above.

**As built.**
- **Timed runs deferred.** Phase 1 ran alongside the other wave-1 builds, so its three-run measurements are deferred to phase 8. There, `ctadl-p1` and the final build are timed alternately on a quiet machine, with workloads A and B.
- **Check here.** One org-wikipedia run each of workload A and of the default query, both strict-`IDENTICAL` to phase 0's.
- **Earlier drop.** The graph is dropped right after the search, before the result rows are built, so its memory is returned earlier.

## Phase 2: write `assign` grouped by function (R9, R10, D8)

Depends on: nothing.

**What.** Sort the `assign` rows by their function column where every engine hands them over.
The saved table's row order changes; its rows as a multiset, its schema and the format version
do not. No query output changes.

**Files.**
- `ctadl-index/src/index_engine/mod.rs:2867-2869` (inside `run_engine!`) — make
  `assign_like_out` mutable and call `sort_unstable_by_key(|r| r.0)` on it **after**
  `global_flow_rows(&assign_like_out)` at `:2869`, so the order of `global_flow` is untouched.
  All three engines (serial, parallel, LSM) expand this macro, so both drains
  (`cond_trie.rs:916`, `c_cond_trie.rs:1083`) are covered. The sort is in place: no copy of the
  table.
- `ctadl-import/src/project.rs:189` — not touched; `INDEX_FORMAT_VERSION` stays `"8"`.

**Tests.**
- *Extends* `assert_same_index` (`ctadl-ascent/src/index_engine_tests.rs:152`), the helper
  `parallel_engine_matches_serial` (`:75`) and `lsm_storage_matches_memory` (`:106`) go through:
  assert each side's `assign_like` is sorted by function before the helper sorts for its
  multiset comparison. Covers all three engines.
- *Extends* `inspect_index_graph_matches_the_stored_assign_relation`
  (`ctadl-ascent/tests/integration/cli.rs:1869`), which already loads `assign` from a saved
  index: assert the loaded rows are in ascending function order (R9 on disk).
- *Extends* `every_form_follows_from_the_table`
  (`ctadl-ascent/tests/integration/query_contract.rs:816`): for each Flowy fixture, also answer
  every form on a copy of the facts whose `assign` is reversed (through `Flowy::answer`, `:686`)
  and assert the same pairs (R10: no reader relies on the order).
- Existing, still passing unchanged: `shuffled_rows`
  (`ctadl-ascent/tests/integration/diff_index.rs:443`), `determinism.rs:276`, the format-version
  tests (`cli.rs:1515`).
- Regression: index org-wikipedia v0 with the baseline binary and with this build, into two
  projects; `ctadl diff-index` of the two prints `IDENTICAL` (R9). Record both index wall
  times and peaks; the sort must not show.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`, `cargo xtask regression --frontend lua`, and the `diff-index` above.

**As built.**
- **Answering on reversed facts.** `Flowy::answer` was split into `answer` and `answer_on(&QueryFacts, &Form)`. The reversed-`assign` check asserts that the pairs are equal exactly, not only as a set.
- **The `cli.rs` assertion.** It also checks that the fixture's rows span more than one function.
- **Mutation check.** Without the sort, both `parallel_engine_matches_serial` and the `cli.rs` assertion fail.
- **Regression run.**
  - `diff-index` of the baseline and new org-wikipedia indexes prints `IDENTICAL`.
  - The new `assign` is in ascending function order (0 descents over 73,397 functions).
  - The machine was busy, so two index pairs were run, in opposite orders. Wall and user time were noise. Peak was 5.18–5.41 GB for the baseline and 5.46–5.48 GB for the new build.

## Phase 3: the sweep search (R1, R2, R3, R5, R12, D3, D4)

Depends on: nothing.

**What.** A new generic search in `ctadl-ir`, beside `find_annotated_paths_from_set`
(`ctadl-ir/src/graph/mod.rs:342`), which stays as it is. Additive: nothing calls it yet.

**Files.**
- `ctadl-ir/src/graph/sweep.rs` (new), declared in `ctadl-ir/src/graph/mod.rs` — the search.
  Reuses, unchanged: `SearchState` (`mod.rs:260`), `AnnotatedSetSearch` and `path_to`
  (`mod.rs:272-297`), `Visit` (`mod.rs:301`), `LazyAnnotation` (`mod.rs:248`). New, because
  nothing existing has them:
  - a trait extending `LazySuccessors` (`mod.rs:233`) with the node's block number, the number
    of blocks, and a successor function that fills a caller's buffer, defaulting to
    `labeled_successors`. Block numbers are dense, `0..num_blocks`: the caller maps the global
    frame, whose `FunctionId` is `2^28 - 1`, to the last one;
  - a function from `(node, annotation)` to the `visited` key, given by the caller, so the
    caller can pack a state into 12 bytes (R8). `(G::Node, A)` as a tuple would pad to 16;
  - a scratch value holding the per-block pending queues and the set of blocks with work,
    sized once to the number of blocks, passed in by the caller and reused across searches.
  The result is an `AnnotatedSetSearch` plus the number of sweeps and of block visits.
- Constraints the code must meet:
  - `visited` is a hash set (one `insert`, its result used), not the map with an unread value
    of `mod.rs:354`. No hash container is iterated. It is made per search and dropped with it,
    as today, **not** kept in the scratch: clearing a hashbrown table costs its capacity, so a
    reused set would charge every later search for the largest one.
  - The cost of one search is proportional to the states it discovers, **not** to the number
    of blocks and not to an earlier search's size. A search does not allocate, scan or clear
    per-block storage it did not touch. An `each source` query runs one search per source,
    thousands on the large apps. After a search, stopped or not, the scratch is empty again, by
    clearing only the blocks that held work.
  - The scratch does not keep a large search's memory: either pending entries live in one
    arena shared by all blocks (a head and tail per block), or a queue grown past a small
    capacity is released when its block is cleared.
  - The set of blocks with work answers "least block at or above `k`" in time that does not
    grow with the distance to that block: a `BTreeSet<u32>` or a bitmap with summary levels.
    A flat bitmap scan is ruled out (a chain of backward edges would cost a scan of every
    block per state), and `bit_set::BitSet` (`ctadl-ir/Cargo.toml:7`) has no such query.
  - Every discovered state's block is asserted below the number of blocks, so a global frame
    left at its raw id fails at once and does not size an array by `2^28`.
  - A stop returns at discovery, with the stopping state recorded, as `mod.rs:377-379` and
    `:409-411` do. Starts are discovered in the order given, duplicates skipped.

**Tests.** All in `ctadl-ir/src/graph/tests.rs`, built from the existing `LabeledGraph`
(`tests.rs:194`), `Edge` (`:181`) and `Pending` (`:316`), with the new trait implemented for
`LabeledGraph` and the block of a node chosen per test. They are *new* functions because they
call a new function; the three tests of the breadth-first search (`:345`, `:445`) stay
unchanged, since that search stays.
- One helper, called by every test below: each state appears once, a parent's index is below
  its child's, every non-start state has an edge, and the scratch is empty afterwards (R5,
  R12).
- `sweep_follows_forward_edges_in_the_same_sweep` — edges `0→5, 0→1, 1→2, 5→6, 6→3`, each node
  its own block, start 0. Discovery order is `[0, 5, 1, 2, 6, 3]` (breadth-first gives
  `[0, 5, 1, 6, 2, 3]`) and the search takes 2 sweeps: 3 is behind 6, so it waits (R1).
- `one_block_is_discovery_order` — the graphs of `:345` and `:445` with every node in block 0:
  the states, parents and targets equal those of `find_annotated_paths_from_set` exactly (R2).
- `sweep_reaches_what_breadth_first_reaches` — on the same graphs, under the identity,
  reversed and constant block functions, the set of `(node, annotation)` equals the
  breadth-first search's (R4 at this level).
- `sweep_stops_at_discovery` — stop at the first target and at the last wanted target; a start
  that is a target with `stop` leaves one state; a second search on the same scratch after a
  stopped one equals a search on a fresh scratch (R3).
- `sweep_cost_does_not_grow_with_blocks` — a chain of `n` backward edges (node `i` in block
  `n - i`) in a graph declared with a million blocks: `n` sweeps, `n` block visits, and the
  search's count of next-block steps is at most a small multiple of `n`. Then one search of
  many states followed by a one-state search on the same scratch: the scratch's retained
  capacity after the second is that of a fresh scratch after a one-state search.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test -p ctadl-ir`.

**As built.**
- **The API.** The trait is `BlockSuccessors` (`num_blocks`, `block`, `successors_into`). The entry point is `sweep_annotated_paths_from_set(graph, &mut SweepScratch, starts, key, visit) -> SweepSearch`, which holds `search`, `sweeps`, `block_visits` and `block_steps` (the words of the block set read).
- **Pending FIFOs.** These are linked lists through one `next: Vec<u32>` indexed by log position, with a head and tail per block. A list of more than 4096 entries is released on clear.
- **The block set.** It is a multi-level bitmap. The scratch is also cleared at the start of a search, which is free on a clear scratch.
- **The chain test.** It has `n` nodes (`n - 1` backward edges), because the start takes a sweep of its own; it asserts `n` sweeps and `block_steps <= 16 n`.
- **`LabeledGraph`.** It gained a block per node (`with_blocks`). The reach test also covers a pseudo-random graph with call and return edges.

## Phase 4: variable ids and the compact graph (R6, R7, R8, D1, D2)

Depends on: nothing. (It does not implement phase 3's trait; phase 6 does.)

**What.** A second graph type in `ctadl-ascent`, built from the same `QueryFacts`, with dense
variable ids and array adjacency. Additive: the query still uses `TaintSearchGraph`.

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs` (new) and its `mod` line in
  `ctadl-ascent/src/query_engine/mod.rs:196-199`.
  - Variable ids as D1 lists them, given function by function in ascending `FunctionId`
    (the global frame's id is the largest, so it is last), in first-appearance order within a
    function: a count per function, then a fill, with no sort by content and no iteration of
    a hash container. A table of each function's id range gives the dense block number; a
    variable's block is found without a search (a block per id, or the destination's block
    stored in the edge). A table from id to `(FunctionId, FlowVariable)` gives the key back.
  - The node: variable id, `Path` (4 bytes, `ctadl-index/src/facts.rs:194`), and level and
    scope in one byte. The state key adds the call/return bit to that byte. A compile-time
    assertion that the key is at most 12 bytes.
  - Per-variable ranges into one edge array per kind, as D2 lists. Each list is sorted by the
    content order of `search.rs:264-290`, `:305-310` and `:328-331` **before** variables are
    replaced by ids. Duplicate rows stay duplicate edges; only the copy lists are deduplicated,
    as today. `formal_ty` keeps last-row-wins (`search.rs:292-296`): the CLI appends model
    formals after the index's.
  - Call steps are listed for every numbered call-argument variable, whatever numbered it
    (an `assign` row, an endpoint or a return step). A call step exists only to a
    `formal_param` key, as `search.rs:554` tests.
  - The `Global` flag is per `Intra` edge, set when its two ends are in different blocks.
    `Call` and `Return` edges cross blocks and are never `Global`.
  - A successor function that appends to a caller's buffer, emitting the steps in the order of
    `search.rs:393-564`.
  - `paths`, `sink_ext_by_var`, `value_of_source` and `sink_of_value` keep hashing; the last
    three are re-keyed by `(variable id, path)` or by variable id.
- `ctadl-ascent/src/query_engine/search.rs` — visibility only: `home` (`:68`), `value_path`
  (`:194`), `saturating_read` (`:207`), `is_call_return` (`:221`) and the `HashMap`/`HashSet`
  aliases (`:53-54`) become `pub(super)`, so the new file reuses them instead of copying.
- `ctadl-ascent/src/codegen/flowy.rs:442-497` — factor the part of `engine_observable` that
  builds `QueryFacts` from a Flowy file into a `pub(crate)` function; `engine_observable`
  calls it. The R7 test needs the facts, and copying the setup a third time
  (`query_contract.rs:568` already has one copy) is not warranted.
- Constraints:
  - The build does a bounded number of hash operations per fact row, and its temporary
    key-to-id map is dropped when the build ends. What stays for translating start nodes and
    targets is a map of the endpoints' keys only, plus the id-to-key table.
  - Nothing iterates a hash container to give ids or order edges (R15).
  - Edges are bucketed by source id (count, then fill), and each bucket is sorted with today's
    comparator. There is no one sort of all edges by content: `FlowVariable::content_cmp`
    compares interned strings, and today's sorts are per source (`search.rs:264-290`).
  - Adjacency is one offset per variable per edge kind (a variable's list ends where the next
    one's starts), not a start and an end. Edge kinds are built one at a time, each one's
    temporaries dropped before the next, so the build's peak is not the sum of all of them.
  - The graph logs, at debug, the number of variable ids, of blocks, and the bytes of each
    array.

**Measurement.** Nothing calls the new graph until phase 6, so this phase measures it through
an `#[ignore]`d test that reads a file of `QueryFacts` tables named by an environment variable
(or, if no such dump exists, loads a saved index the way `ctadl-ascent/src/cli/mod.rs:996`
does), builds both graphs, and prints each one's build time, drop time and the footprint
change across the build. Run it on Telegram
v0 and AccuWeather under the memory guard and put the figures in the commit message. The
compact build must not take longer or peak higher than `TaintSearchGraph::new`; if it does,
stop and report with the per-array bytes. The same run prints the number of
(call, callee formal) pairs against the number of call edges: the return-step and call-step
lists of D2 hold one entry per pair, where today's hold one per edge. Decided: the lists are
built per formal, as D2 says, and not from contiguous call-argument ids; these counts and the
stop above are the check on that choice.

**Tests.** In `compact.rs`, as unit tests: the reference is `TaintSearchGraph`, which is
`pub(crate)`, so an integration test cannot see it.
- *New*, `compact_successors_match_the_reference_on_flowy` — for every
  `ctadl-ascent/tests/tnt/*.tnt` the factored function accepts, build both graphs; run
  `find_annotated_paths_from_set` on `TaintSearchGraph` from every source start node to its
  end; for every state reached, the compact successor list, translated back through the id
  table, equals `labeled_successors` as a list: same nodes, labels and order (R7). No existing
  test compares two successor functions.
- *New*, `compact_numbers_every_key_a_search_reaches` — hand-built facts in the style of
  `search.rs:931-945`, reusing `search::tests::{source, sink, field_path}` (`search.rs:812-840`):
  a global stored in one function and never loaded; a source endpoint on `(f, $g)` with `f` not
  the frame, where `f` also loads into `$g`; a call whose callee has a formal with no `assign`
  row. Same comparison as above (R6, D1). No Flowy fixture is known to have these shapes.
- In the same tests: the ids of each function are contiguous and functions ascend, the frame
  last (R6).
- Existing, still passing unchanged: everything; nothing calls the new graph.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test -p ctadl-ascent`.

**As built.**
- **First version, and the stop.** It built in about 2× the reference's time: 2.7–3.0 s against 1.4–1.5 s on AccuWeather, wall time on a loaded machine. That met the stop condition, so the build was optimised.
- **The optimisation.**
  - Each (call, formal) pair's call-argument id is recorded where it is numbered.
  - `call_actual` runs once per pair and `split_trailing_offset` once per row.
  - A row whose source matches the previous row's reuses its id.
  - The id map is presized to half the `assign` rows.
  - Every map was already on FxHasher.
- **Final figures.** Thread CPU time, both build orders, at the user's direction (memory first on a loaded machine, timings later on a quiet one):

  | App | Footprint increase, compact | Footprint increase, reference | Build CPU, compact | Build CPU, reference | Reference drop |
  |---|---|---|---|---|---|
  | AccuWeather | +651–661 MB | +1044–1160 MB | 2.25–2.29 s | 1.79–1.96 s | 0.58–0.66 s |
  | Telegram | +1284–1503 MB | +2087–2176 MB | 3.88–3.92 s | 2.76–2.94 s | 1.08–1.14 s |

  Build plus drop is lower than the reference's on AccuWeather and about equal on Telegram. Accepted on memory. The build's CPU is re-measured in phase 8, and 73% of it is inserts into the id map, the place to look if it shows.
- **Pairs and call edges.** AccuWeather has 2.26M (call, formal) pairs against 587K call edges; Telegram has 4.62M against 1.21M.
- **Extra keys.** Each endpoint's homed key is numbered as well, for the `#value` and saturating-sink steps of an endpoint on `(f, $g)` with `f` not the frame. Endpoints are numbered before call pairs.
- **Blocks.** Only functions with ids get a block.
- **Call steps.** A call step carries the `call` row's site.
- **The measurement test.** It is `#[ignore]`d and reads `CTADL_COMPACT_STORE`, `_PROJECT`, `_MODELS` and `_ORDER`. It copies the model matching of `cli::query`.
- **Left for phase 6.** The module allows dead code outside tests; phase 6 removes that.

## Phase 5: a wrapper that compares every nightly query with the baseline (R13)

Depends on: nothing.

**What.** `cargo xtask regression` has no SARIF comparison, and two runs of it write two
indexes, which `diff-query` does not support. It does run whatever `$CTADL_BIN` names
(`xtask/src/regression.rs:1432`), and every case spawns `ctadl` through that path
(`regression.rs:1401-1409`). So: a wrapper script that stands in for `ctadl`.

**Files.**
- `nightly/scripts/ctadl-vs-baseline.sh` (new; nothing in `nightly/scripts` or `xtask` runs two
  binaries on one index). It takes the new and the baseline binary from two environment
  variables. For any subcommand but `query` it execs the new binary. For `query` it runs the
  new binary with the arguments given; then the baseline binary with the same arguments and
  environment, its `-o`/`--output` path suffixed; then `diff-query` of the two files. It exits
  non-zero, naming both files, unless `diff-query` prints `IDENTICAL`; a `query` whose output
  is not a file it can find in the arguments is an error, not a pass. The harness uses no
  `ctadl go`.
- `nightly/README.md` — a short section on running the suite through the wrapper.

**Tests.**
- Self-test: the full `cargo xtask regression` with both variables naming the baseline binary
  passes with the same pass/fail list as phase 0. If `diff-query` refuses any case's files
  (exit 2) when a build is compared with itself, stop and report the cases; do not weaken the
  wrapper to pass them.
- Negative: with a hand-edited copy of one Lua case's SARIF as the "baseline" output, the
  wrapper exits non-zero (run by hand, recorded in the commit message).

**Gate.** The self-test above.

**As built.**
- **Variables.** The binaries come from `CTADL_NEW_BIN` and `CTADL_BASELINE_BIN`.
- **Disagreement log.** An optional `CTADL_VS_BASELINE_LOG` gets one line per disagreement. Some cases expect a failing query, and the xfail cases are expected to fail, so the suite's pass/fail list alone can hide a disagreement. The comparison passes only if the log is empty.
- **Exit status.** A difference in exit status between the two builds is a disagreement.
- **`--dump-taint-graph`.** Its path is suffixed for the baseline run, as `-o` is.
- **Which `diff-query`.** The baseline's `diff-query` runs, with the baseline file as A and the new file as B.
- **Self-test.**
  - Pass/fail list: 262 passed, 4 xfail, identical case by case to phase 0's.
  - Comparisons: 228 queries, all `IDENTICAL`, and the log is empty.
  - Output: `/Volumes/Shampoo/ctadl-block-sweep/phase5/`.

## Phase 6: the query uses the sweep search over the compact graph (R1–R8, R11–R16, R20, R21, D4, D5, D6)

Depends on: 1, 3, 4.

**What.** `answer::search` and `reach_projection` call phase 3's search over phase 4's graph.
This is the one phase that changes behavior: reported paths may be other valid paths, and under
an `any` side may have other ends.

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs` — implement phase 3's trait for the compact
  graph, and the `LazyAnnotation` impl for `TaintState` over it, reusing `state_after`
  (`search.rs:605`).
- `ctadl-ascent/src/query_engine/answer.rs:192-325` — `answer_counted`, `search_some` and
  `search` take the compact graph. Start nodes and target vertices are translated to variable
  ids on the way in; a start or target with no id is a bug, not a skip. The target set is
  translated **once** in `answer_counted`, and `without` (`:202-204`) and the shared and apart
  sets (`:231-236`) work on the translated set, so a search pays nothing per target that it
  does not pay today. The target and `seen` sets are keyed by `(variable id, path)`. `search`
  asserts, in a debug build, that no start is on a target vertex (its doc at `:282` says so)
  and that each path's start is one of the starts given: `answer_query` indexes `source_tag`
  by the translated-back start (`search.rs:690`), which panics unless the translation round
  trips exactly, level and scope included. Each chain node is translated back to a `TaintNode`,
  so `QueryPath` (`:39-44`) and the formatter do not change. One scratch is made per answer and
  passed to every search. `AnswerStats` (`:66-75`) gains `sweeps`; each search logs, at debug,
  its states and sweeps. Everything else of `:192-264` (the one-target-per-vertex rule, the
  stop rule, the separate searches for a sink on a source's vertex, the final sort) is
  unchanged.
- `ctadl-ascent/src/query_engine/search.rs` — `answer_query` (`:638`) and `reach_projection`
  (`:753`) build the compact graph. `reach_projection` keys its sink set by
  `(variable id, path)`, reuses one scratch, and translates a state back only when it emits a
  row. `QUERY_STATS` (`:644-654`) gets `sweeps=…` after its
  existing fields; `QUERY_TIME` keeps its fields. `TaintSearchGraph`, its `LazySuccessors`
  impl and its annotation impl move, unchanged, behind `#[cfg(test)]` as the reference of R7.
- `ctadl-ascent/src/query_engine/answer.rs:366-379` — `assert_walk` walks the compact graph
  (or the reference, through the id table), so every existing answer test checks R11.

**Tests.**
- Existing, must pass **unchanged**: `tests/integration/query_contract.rs` (R14);
  `determinism.rs:276` (R15); `reference_parity.rs` and `flowy_tests.rs` (same reach, R4, R16);
  `diff_query.rs`; phase 4's two tests, now against the `#[cfg(test)]` reference.
- *Extends* phase 4's `compact_successors_match_the_reference_on_flowy`: in the same loop, the
  set of states the sweep search reaches from all sources, run to its end, equals the
  breadth-first search's on the reference (R4 on real graphs).
- Existing, expected to pass but settled by running:
  `the_answer_does_not_depend_on_endpoint_order` (`answer.rs:616`; its pin at `:628-631` is in
  one function, one block, where sweep order is discovery order — this test is also R20's
  endpoint-order test); `step_props.rs:103`, `:120`, `:144` (`steps.len() == 1` at `:149`),
  `:165`, `:185`; `cli.rs:194-212`; `multi_import_sarif.rs:173-190`;
  `index_engine_tests.rs:1074-1088`. The first state found on a sink vertex may now carry
  another call/return state, so a test that pins a `taint` row's state is in this group too.
- *Extends* phase 4's `compact_numbers_every_key_a_search_reaches`: every start node of its
  facts, at both levels, translates to a compact node and back unchanged.
- A test that fails only because another valid path was chosen is restated as R21 says: to
  what the contract fixes, or to the new path where the test is about a step's shape. Each
  restated test is listed in the commit message with the old and the new path. No expected
  connection is removed.
- Regression: with this build and the baseline binary, on phase 0's org-wikipedia v0 index,
  `ctadl diff-query` in its default mode prints `IDENTICAL`; two runs of this build are
  `IDENTICAL` under `--strict` (R15).
- Measurement, same run: the SARIF's bytes and its largest and total thread-flow locations,
  against phase 0's; user time and peak against phase 0's. Put them in the commit message.
  Decided: longer paths and a larger SARIF are reported, here and in phase 8, and do not stop
  the work, since the intent accepts paths that are valid and not shortest. If user time or
  peak is above phase 0's, stop and report before phase 7.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`, `cargo xtask regression --frontend lua`, and the two comparisons
above.

**As built.**
- **Restatements.** None were needed: `cargo test --workspace` gave 2200 passed and 5 ignored, with no test restated and no connection removed.
- **Walk checks.** `run` in the answer tests also calls `assert_walk`, so every answer test checks walks.
- **Phase 4's tests.** Their shared helper carries the sweep-reach check and the start-translation round trip.
- **Ambiguous `start()`.** With two annotation impls in test builds a bare call is ambiguous, so `answer_query` names the compact graph's `start()`.
- **Regression and measurement.** One run each on a loaded machine. CPU is user+sys; phase 0's figures are its three-run range.
  - `diff-query` against phase 0 is `IDENTICAL` for the default query, A and B on org-wikipedia, and A on AccuWeather. Two A runs are `IDENTICAL` under `--strict`.

  | Run | CPU s (phase 0) | Peak GB (phase 0) | Sweeps | Graph build / search ms |
  |---|---|---|---|---|
  | default, wiki | 18.9 (14.4–14.9) | 1.91 (2.19–2.20) | 1 | 1340 / 0 |
  | A, wiki | 21.0 (19.5–19.8) | 2.40 (3.63–3.64) | 18 | 1194 / 2503 |
  | B, wiki | 40.7 (54.0–54.8) | 2.93 (4.46–4.77) | 1,783 over 568 searches | 1484 / 27950 |
  | A, AccuWeather | 35.4 (38.0–38.6) | 4.09 (8.56) | 23 | 1862 / 8851 |

  - The CPU excess on the default query and on A wiki was load: interleaved baseline runs under the same load measured 18.8–19.3 s and 21.8–27.0 s.
  - Paths got slightly longer. Thread-flow locations, as max/total: A wiki 25/690 → 25/713, B wiki 46/5,155 → 50/5,398, A AccuWeather 40/1,625 → 47/1,825.
  - The default query reaches 2,431 states, up from 1,910, because it stops at another first sink.
- **The per-search debug line.** It logs under the `answer` module; `QUERY_STATS` carries total sweeps.

## Phase 7: the nightly suite against the baseline (R13, R21)

Depends on: 2, 5, 6.

**What.** Run the full `cargo xtask regression` with `$CTADL_BIN` naming phase 5's wrapper, the
new binary being a release build of this tree. Every query of the suite is then compared with
the baseline's on the index the new build wrote.

**Files.**
- `nightly/tests/**` — only where a case's `expected_lines` fail because another valid path
  was chosen: restate per R21, one line in the commit message per case.
- A case whose `unexpected_lines` check changes is **not** edited. Stop and bring it to the
  user with the case, the old and the new code flow. 21 configs have `unexpected_lines`
  (`xtask/src/assertions.rs:28`, `:90-103`).

**Tests.**
- Every case passes, or is restated as above; every `diff-query` of the wrapper prints
  `IDENTICAL`. The pass/fail list is compared with phase 0's.

**Gate.** `cargo xtask regression` through the wrapper, in its own target directory.

**As built.** The suite ran with `ctadl-p6`, a release build of phase 6's code, against the baseline.
- **Pass/fail list.** 262 passed and 4 xfail, identical case by case to phase 0's list.
- **Comparisons.** 228 `diff-query` reports, all `IDENTICAL`, and the disagreement log is empty.
- **Restatements.** No case was restated and no `unexpected_lines` changed, so there is no commit.
- **Output.** `/Volumes/Shampoo/ctadl-block-sweep/phase7/`.

## Phase 8: measurements (R18)

Depends on: 6, 7.

**What.** The "after" figures, and the comparison. No code change.

- With a release build of this tree, on the four apps and the same indexes as phase 0: three
  runs each, as in phases 0 and 1. Record median user time, peak memory footprint,
  `graph_build_ms`, `search_ms`, `graph_drop_ms`, and states, sweeps and block visits per
  search; and the SARIF's bytes and largest and total thread-flow locations, as in phase 0.
- One `each source -> each sink` query per app on AccuWeather and org-wikipedia v0, with the
  baseline binary and this build: user time, peak, searches. This is the form that runs one
  search per source, where a per-search fixed cost would show.
- `ctadl diff-query`, default mode, of each app's SARIF against phase 0's: `IDENTICAL` (R13).
- Thresholds: user time and peak not above phase 0's beyond the spread of the three runs, on
  all four apps. Target: `graph_build_ms + search_ms` at least 30% below phase 1's on
  AccuWeather and org-wikipedia v0.
- If the target is missed: take a `sample` of the search on that app (started at the
  "matched N sources" line, as §3 of `large-query-measurements.md` did) and report where the
  time goes. This does not fail the phase. A regression in user time or peak does: stop and
  report.

**Files.**
- `large-query-measurements.md` — a new section with the before/after table, the commands, and
  the profile if there is one. Raw data stays outside the repository; the section names where.

**Gate.** The table is complete for all four apps; the four `diff-query` runs print
`IDENTICAL`.

**As built.**
- **Interleaved, rotating runs.** The baseline, `ctadl-p1` and the final build each ran three times per app and workload, alternating, with the order rotating each round. Workloads A (`source -> each sink`, four apps) and B (`each source -> each sink`, AccuWeather and org-wikipedia) were added beside the default query, because the default query stops at the first sink and does almost no search.
- **Results.** CPU and median peak are at or below the baseline's everywhere, with peak lower by 0.3–4.5 GB. `graph_build_ms + search_ms` is 49–62% below `ctadl-p1`'s on AccuWeather and org-wikipedia under A and B, so no profile was taken. All 30 default-mode `diff-query` runs against phase 0, and 20 `--strict` comparisons between the final build's runs, print `IDENTICAL`.
- **Default query.** The graph build alone is 20–30% slower than `ctadl-p1`'s, but `ctadl-p1` also spends 304–903 ms dropping its graph, and whole-query CPU is unchanged.
- **AccuWeather B peak.** One final-build run peaked at 6.657 GB, above the baseline's three. Three more interleaved runs of each put both binaries in a range about 0.5 GB wide (baseline median 6.33 GB, final 5.86 GB), so the outlier is noise.
- **Block visits.** These are not reported, since nothing prints `SweepSearch::block_visits`. Sweeps come from `QUERY_STATS`.
- **Indexing.** Re-checked on org-wikipedia, twice per binary: CPU and peak are unchanged.

## Phase 9: documents and comments (R19)

Depends on: 6.

**What.** Text only.

**Files.**
- `docs/query.md:227-243` — the searches and the path: sweep order, a path is the parent chain
  of the first state discovered on a sink vertex, valid and not necessarily shortest; under
  `any` sources it need not start at the nearest source.
- `docs/debugging.md:165-175` — how order reaches the SARIF: block order is `FunctionId`
  order, adjacency order is content order. `docs/debugging.md:140-143` — `assign` is ordered by
  function and unordered within one.
- `PERFORMANCE.md:384` — no longer "breadth-first shortest". The file is untracked in this
  worktree on purpose (`419423e19`): edit it in place and do not add it to the commit.
- Comments: `ctadl-ascent/src/query_engine/answer.rs:16-17`; `search.rs:21`, `:34-36`,
  `:129-130`; the stale reference to a formatter `Annotation` impl at `search.rs:582-584`. The
  docs of `find_annotated_paths_from_set` and `AnnotatedSetSearch`
  (`ctadl-ir/src/graph/mod.rs:271`, `:279-280`, `:329-330`) stay true of that function; make
  the `AnnotatedSetSearch` text hold for both searches.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace --doc`, and
`grep -rn "breadth-first shortest\|breadth-first-shortest" docs ctadl-ascent/src PERFORMANCE.md`
finds nothing.

**As built.**
- **Beyond the listed lines.**
  - The contract bullet in `docs/query.md` now says the engine does not seek a shortest path, where it said "best effort".
  - `Visit`'s doc names both searches.
  - Stale line citations in `docs/query.md` were refreshed.
- **`docs/query.md`.** It gained a "Sweep order" bullet.
- **The old graph.** `search.rs` names the test-only `TaintSearchGraph` in plain text, since a doc link to it cannot resolve.
- **Known failure.** `cargo doc` with `-D rustdoc::broken_intra_doc_links` already fails on an `Exp::Address` link in ctadl-ir. It is not in the gate and not caused here.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/search.rs` | timing line; visibility; callers use the compact graph, old graph test-only; comments | 1, 4, 6, 9 |
| `ctadl-index/src/index_engine/mod.rs` | sort `assign` by function at the handover | 2 |
| `ctadl-ascent/src/index_engine_tests.rs` | order assertion in `assert_same_index` | 2 |
| `ctadl-ascent/tests/integration/cli.rs` | order assertion on the saved table | 2 |
| `ctadl-ascent/tests/integration/query_contract.rs` | answers on reversed `assign` | 2 |
| `ctadl-ir/src/graph/sweep.rs` (new), `mod.rs`, `tests.rs` | the sweep search and its tests | 3 |
| `ctadl-ascent/src/query_engine/compact.rs` (new), `mod.rs` | variable ids, compact graph, its tests; trait impls | 4, 6 |
| `ctadl-ascent/src/codegen/flowy.rs` | factor out the Flowy `QueryFacts` builder | 4 |
| `nightly/scripts/ctadl-vs-baseline.sh` (new), `nightly/README.md` | baseline comparison wrapper | 5 |
| `ctadl-ascent/src/query_engine/answer.rs` | search over the compact graph, `sweeps`, comments | 6, 9 |
| tests that pinned a path, `nightly/tests/**` | restated where needed | 6, 7 |
| `large-query-measurements.md` | before/after section | 8 |
| `docs/query.md`, `docs/debugging.md`, `PERFORMANCE.md` | sweep order, `assign` order | 9 |

Not touched: `ctadl-import/src/project.rs` (format version stays 8);
`ctadl-index/src/facts/parquet.rs` (row groups stay 64K rows, not cut at functions);
`ctadl-ascent/src/query_engine/formatter.rs` (`QueryPath` is unchanged); `docs/spec.md`;
`find_annotated_paths_from_set` and its tests; `xtask/src`; the CLI.

## Acceptance

- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
  `cargo test --workspace` pass; `query_contract.rs` and `determinism.rs` are unchanged since
  `b1eeb77fc` but for phase 2's added assertions in `query_contract.rs`.
- `cargo xtask regression` through the wrapper passes, every query `IDENTICAL` to the
  baseline's (phase 7); no `unexpected_lines` entry changed without the user's review.
- On the four apps, `ctadl diff-query` against phase 0 prints `IDENTICAL`, and phase 8's table
  meets the thresholds, or reports the miss of the 30% target with a profile.
- `ctadl diff-index` of a baseline index and a new one prints `IDENTICAL` (phase 2).
- `git diff b1eeb77fc -- ctadl-import/src/project.rs` is empty.
- No pruning: nothing computes sink reachability or searches from the sinks (R17).

## Deferred

- Loading `assign` by function or by row group, and memory-mapped storage (intent, "Paths and
  storage").
- The sink-reachability bitmap and the two-ended search (intent, "Pruning").
