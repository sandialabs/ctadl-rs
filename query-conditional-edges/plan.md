# The query sees the index's conditional edges, with their conditions: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `requirements.md`, `design.md`. This plans the order of the work, the
files and the tests. R, C and D numbers are theirs, and they win wherever this plan disagrees.
Each phase builds, passes the gate named in it, and is one commit.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2, 3 | 1: the tables and the format bump (index crates, diff tools). 2: the search made generic (ctadl-ir, query engine), no behaviour change. 3: red .tnt cases (test files only). Disjoint files |
| 2 | 4, 5 | 4: red index tests, needing 1's tables. 5: `QueryFacts` carries the tables, needing 1. Disjoint |
| 3 | 6, 7, 8 | 6: green for 4 (index engine). 7: the compact graph loads the rows, not followed (`compact.rs`). 8: red query tests and the path oracle (answer.rs tests, a new test binary). Disjoint |
| 3b | 8b | the tables revised (D1, D2: null `true`, a `guard` column) and the oracle gives a conditional row every step (D7). Decided 2026-12-21, after Wave 3 |
| 4 | 9 | green for 3 and 8. Waits for your review of 8's oracle |
| 5 | 10 | acceptance measurements against Phase 0 |
| 6 | 11 | docs |

Why this order:
- The format change (1) and the search refactor (2) come first, and neither changes results. So a later regression delta has one cause: the settlement pass (6) for the index, or the context (9) for the query.
- The index is finished (6) before the query (9). The query's tests then run on real conditional rows.
- Loading the rows into the compact graph (7) is a separate phase from following them (9). That way 9 is only the step rules.

Shared files:
- `ctadl-ascent/src/index_engine_tests.rs` is edited by 1 (the destructure at :253) and by 5 (the builder at :1227). They are in different waves.
- `ctadl-ascent/src/query_engine/compact.rs` is edited by 2 (the sweep wrapper), 7 (loading) and 9 (rules), each in its own wave.
- `answer.rs` is edited by 2 (its visitors) and 8 (its test module), in different waves, and by 9 (non-test code).

Test commands used throughout (run through `direnv exec .`):

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression          # ends with the SQL cross-check (needs duckdb on PATH)
    ctadl diff-index A B            # R9, R11
    ctadl diff-query A.sarif B.sarif  # R10; pairs by default, --strict for whole paths

The benchmark runs (Kong, apisix, TaintBench) use a script kept outside the repo. It runs plain
`ctadl import`/`index`/`query` commands, each under memguard with `/usr/bin/time -l`, and its
output also goes outside the repo:
- Kong and apisix use their Lua trees and ct-bench's `lua-openresty.ctadl` and `query-each.ctadl`.
- TaintBench uses the 38 APKs, each app's `model.json` and `query-each.ctadl`, imported with
  `--no-native-libs` and no `GHIDRA_HOME`, so no pcode runs.

No TaintBench code, script or path enters the repo.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record main's numbers at the merge base (`fc16ef33f`), from a worktree at that
commit with its own `.envrc.local`.

**Measure.**
- `cargo xtask regression --release`: keep its run root, with every index directory and every SARIF.
- Kong, apisix and the 38 TaintBench apps, with the out-of-repo script:
  - index and query wall time and peak footprint;
  - each import's `ir-program.bitcode` size, for the 100x budget;
  - the index `profile.json`;
  - the SARIF;
  - the query's `QUERY_STATS` line (`search.rs:181-193`).
- Each benchmark run twice, to give the spread R6 and C3 measure against.

All output goes outside the repo.

**Gate.** Every run finishes or is recorded as `oom`/`timeout`. Write a short summary file
next to the outputs.

**As built.** The merge base is `a3010232f`, not `fc16ef33f` (the branch was rebased after the
plan was written). Its worktree is `query-conditional-edges-base`. The run's script, outputs and
`SUMMARY.md` live outside the repo. xbot_android_samp's index runs out of memory on main at
16 GiB and at 48 GiB, so that app has no baseline.

## Phase 1: four tables, format 10, diff-index and the SQL check name conditions (D1, D2, D8; R7, R11)

Depends on: nothing.

**What.** Add `cond_edge`, `cond_call`, `cond_guard` and `settle` with D1's columns. The
engine writes them empty. Bump the format to 10. Teach `diff-index` and the SQL cross-check
to name a condition by its set of `cond_guard` rows. The only behaviour change: an index of
format 9 is refused.

**Files.**
- `ctadl-index/src/facts/schema.rs:119`: four entries in `tables!`, required (not in
  `absent_is_empty`, :95-97). Fix the count assertion at :305 (24 → 28).
- `ctadl-index/src/facts/parquet.rs`: an `Option<CallTargetObject>` encoder for
  `cond_guard`'s outcome. It follows the existing `CallTargetObject` encoder (:973-1068) and
  the optional newtype encoders (:656-661, :766-775). `IndexAlloc` has no outcome.
- `ctadl-index/src/index_engine/mod.rs:614-715`: four `IndexResult` fields, saved by
  `try_save` and loaded by `try_load` (required).
- `ctadl-index/engines/simple/src/engine.rs:136-147`: fills them empty.
- `ctadl-import/src/project.rs:209`: `INDEX_FORMAT_VERSION` "10", with a history line (:177-208).
- `ctadl-index-diff/src/table.rs`: four `diff_table!` entries (:139-170), `needs_insns` arms
  (:361-386), dispatch (:504-535).
- New `ctadl-index-diff/src/cond.rs`, beside `insn.rs`. It names each `cond_id` of both sides
  with `index_canon::Names::build` (`index-canon/src/lib.rs:1139`), keyed by `cond_id` with
  the `cond_guard` row as the fact, as `insn.rs:220` names instructions.
  - It is new because `Signatures` is specific to instructions. It reuses `Names`, its
    theorem, and the content comparison of `FlowVariable`/`Path` that the canon module
    already uses.
  - No new Verus proof. As for instructions, it assumes the comparison on rows is a total order.
- `xtask/src/diff_sql.rs:22-33`: a third column kind, a condition, named in SQL by the sorted
  `list` of its `cond_guard` rows. `TABLES` gains `cond_guard`.
- `ctadl-ascent/src/index_engine_tests.rs:253-290`: the destructure names the four fields, and
  `assert_same_relation` covers them.

**Tests.**
- *Extends* the schema per-encoding round trips (`schema.rs:386` area): a `cond_guard` row of
  each guard kind, `IndexAlloc` with no outcome among them.
- *Extends* `index_version_gate_rejects_an_index_from_an_older_format`
  (`ctadl-ascent/tests/integration/cli.rs:1820`): adds `("gate_simple", "9")`, and expects
  "10" (:1832).
- *New*, `ctadl-index-diff/src/tests.rs`: `conditions_named_by_their_guards`, beside
  `instructions_named_by_their_facts` (:406). Two indexes holding the same conditions under
  permuted `cond_id`s are identical, and one with a different outcome differs. It is new
  because no existing test renumbers a set-valued id. `every_table_shuffled_is_identical`
  (:565) covers the new tables through `Table::ALL` with no edit.
- Existing, still passing: everything else. The regression suite's tables are unchanged apart
  from the four new, empty ones.

**Gate.** fmt, clippy, `cargo test --workspace`, `cargo xtask regression` (the SQL check lists
`cond_guard`). Then `ctadl diff-index` between Phase 0's regression indexes and this phase's:
only the four new tables are reported, each present on one side only.

## Phase 2: the annotation can yield several successors; the sweep is generic (D5, D7; no behaviour change)

Depends on: nothing.

**What.**
- `LazyAnnotation` gains a method that yields several annotations per edge, defaulting to
  `expand`. The sweep calls it.
- `CompactGraph::sweep` and its visitors become generic over the annotation, still
  instantiated only at `TaintState`.

**Files.**
- `ctadl-ir/src/graph/mod.rs:247-256`: the new trait method, with a default.
- `ctadl-ir/src/graph/sweep.rs:379-382`: iterate what the method yields, and insert each into
  `visited`.
- `ctadl-ascent/src/query_engine/compact.rs:1372-1385`: `sweep` takes the annotation type and
  a key function. `TaintState`'s key stays `with_state` (:290-300).
- `ctadl-ascent/src/query_engine/answer.rs:489`, `:497` and `search.rs:363`: the visitor
  closures are generic.

**Tests.**
- *Extends*, `ctadl-ir/src/graph/tests.rs`: a sweep test whose annotation yields two
  successors on one edge, asserting both states are reached and pruned independently.
  `ctadl-ir`'s sweep tests are the home for the trait's behaviour.
- Existing, unchanged: all of `ctadl-ir`'s and the query engine's tests, and
  `a_state_key_round_trips` (`compact.rs:1818`).

**As built.** The method is `LazyAnnotation::expand_into`. It appends to a reused buffer and
defaults to `expand`'s at most one annotation. The breadth-first reference search calls it too.

**Gate.** fmt, clippy, `cargo test --workspace`. `cargo xtask regression` shows no SARIF
difference from Phase 0 (`ctadl diff-query` on every result is empty). One Kong query run is
within Phase 0's spread on time and peak memory.

## Phase 3: red: the hand-written conditional cases (D9; R1-R5)

Depends on: nothing.
Kind: red for Phase 9.

**What.** The `.tnt` cases of D9, each with `sink`/`errsink` lines stating the intended answer.
They are run by ignored tests, so the default suite stays green.

**Files.**
- New `ctadl-ascent/tests/tnt/conditional/` (whole-program cases, staged here until Phase 9
  moves them into `tests/tnt/`):
  - `funcptr_callee_local_sink.tnt`, copied from the parent worktree
    (`fix/funcptr-callee-local-sink-lost`, untracked there);
  - `funcptr_callee_local_sink_one_up.tnt` and `..._two_up.tnt`: `main` passes `ptr<first>`
    through one and two forwarding functions;
  - `funcptr_conditional_call.tnt`: a callee decided only for `ptr<first>`, entered from a
    `ptr<second>` caller, with an `errsink` inside the callee;
  - `funcptr_conditional_return.tnt`: a Return out of `h` after its conditional edge, back to
    the `ptr<first>` caller (`sink`) and not to the `ptr<second>` caller (`errsink`).
- New `ctadl-ascent/tests/tnt/open/`, mid-program cases outside reference parity (D9):
  - `source_in_callee.tnt`: a source inside `h` takes its conditional edge to a sink in `h`,
    with no caller passing `ptr<first>` (R3);
  - and the same path returning to a caller that fails the guard (`errsink`).
- `ctadl-ascent/tests/integration/flowy_tests.rs:53`: a red test
  `conditional_flowy_tests` that runs `tnt_test` (:15-37) over `tests/tnt/conditional/`,
  marked `#[ignore = "red: phase 9"]`. It is separate because `all_flowy_tests` would fail
  with the new files in it. Phase 9 moves the files and deletes this test.
- New `ctadl-ascent/tests/open_flowy.rs`: runs `tests/tnt/open/` on the
  `cartesian_flowy.rs:11-45` pattern, in DNF mode, `#[ignore = "red: phase 9"]`. It is a new
  binary because `all_flowy_tests` and the parity test must not read these files, and D9 asks
  for their own runner.
- `ctadl-ascent/tests/cartesian_flowy.rs`: a second test, `cartesian_conditional_programs`,
  `#[ignore = "red: phase 9"]`, running the repro and its one-up variant in Cartesian mode
  (R5) from `tests/tnt/conditional/`. Run alone (`--ignored`), it does not share the process
  with the DNF test. Phase 9 moves the two files into `tests/tnt/cartesian/` and deletes it.

**Tests.** The three red tests above.

**Gate.**
- fmt, clippy, and `cargo test --workspace` pass with the red tests ignored.
- `cargo test -p ctadl-ascent --test integration -- --ignored conditional_flowy_tests`,
  `--test open_flowy -- --ignored` and `--test cartesian_flowy -- --ignored cartesian_conditional_programs`
  each fail. Each failure must be a `sink` not reached (R1) or an `errsink` reached (R2,
  `funcptr_conditional_call.tnt`), as the output's "N checks passed, M failed" lines show.
  It must not be a parse error or a missing file.
- A file whose every line already passes today is not red: rewrite it or drop it.

**As built.**
- The index decides a call through a parameter only for outcomes some caller supplies
  (`analysis.rs:44-52`, `:715-719`). So `open/source_in_callee.tnt` builds `ptr<first>` in `k`
  only under two guards, and neither of `k`'s callers meets both. "No caller passing
  `ptr<first>`" becomes "no caller meeting the condition".
- The return case is its own file, `open/source_in_callee_return.tnt`. It gained a `sink` in
  `k`, a return to a caller that leaves the condition open, because its `errsink` alone
  already passes today.
- A named-sink helper in the new `ctadl-ascent/tests/common/mod.rs` is shared by
  `cartesian_flowy.rs` and `open_flowy.rs`. The existing Cartesian test uses it with no
  change in behaviour.
- `conditional_flowy_tests` runs every file before it fails, so each file's count line shows.
- `funcptr_conditional_call.tnt` puts its checks on `ka = keep(a)` and `kb = keep(b)`, locals of
  the callees, not on their formals. A sink on a formal, or on a copy of one
  (`Endpoint::formal`, `frontends/ctadl-flowy/src/lib.rs:189-193`), is checked at the caller's
  argument to the call, which `first` and `second` share. So its `errsink`s were reached before
  the conditional call was taken, and no step rule could prune them. The reference reaches
  exactly its `sink`s, and so does the oracle in both modes. Today's query reaches both
  `errsink`s (R2): 12 checks passed, 4 failed.

## Phase 4: red: the index saves its conditional rows and settles them as Report does (D1, D3, D9)

Depends on: 1.
Kind: red for Phase 6.

**What.** Tests of what Phase 6 writes. They read Phase 1's empty tables, so they fail by
assertion.

**Files and tests.**
- `ctadl-ascent/tests/integration/simple_engine.rs`: a red test
  `conditional_rows_are_saved_with_their_conditions`, next to
  `only_rows_that_hold_always_are_saved` (:66), on the same `APPLY` fixture, through
  `saved_tables` (`tests/integration/common.rs:616-625`). It checks:
  - `apply`'s conditional edge is one `cond_edge` row;
  - its condition's guard is in `cond_guard`, closed in `apply`;
  - `settle` has a row at `use_id`'s call that discharges it;
  - nothing at `use_zero`'s;
  - every `cond_id` is defined, and no row's condition is `true` (D1's invariants).

  It is separate only because it is red; Phase 6 merges its assertions into
  `only_rows_that_hold_always_are_saved` and deletes it.
- `ctadl-index/engines/simple/tests/hybrid_inlining.rs`: a red test
  `settle_agrees_with_report` that runs a new check, `settles_as_report`, over the file's
  conditional fixtures. For every conditional decision, the functions where composing
  `settle` rows up from the decision leaves no guard open must equal those where `Report`
  settles it (D9).
  - The check goes in `tests/common/mod.rs`, next to `callees()` (:115), and reuses
    `HybridAnalysis::report()` (`report.rs:73-87`).
  - Phase 6 calls it from `callees()`, so every hybrid_inlining test that asks for callees
    runs it, and deletes the red test.

**Gate.** fmt, clippy, `cargo test --workspace` (red ignored). Then run both red tests with
`--ignored`: each fails on an assertion that a table is empty or an equality that doesn't
hold, not on a panic elsewhere.

**As built.**
- `true` is saved as a `cond_id` with no `cond_guard` rows, allowed only in `settle.cond_id`.
  An outright discharge (at `use_id`'s call, and every one counted in `relations.md`) needs
  it. D1's "no row's condition is `true`" is read as covering every other condition column,
  and the tests encode that reading.
- The hybrid_inlining tests have no path to the saved tables, so `settles_as_report` gets
  them from `cond_tables(h)` (`ctadl-index/engines/simple/tests/common/mod.rs:133`), which
  returns them empty. Phase 6 replaces that body with its settle pass and writers. That is
  the one test-file change Phase 6 may make beyond the merges the plan names, and no expected
  value depends on it.
- `settles_as_report` also checks that each decision's `cond_call` rows equal its conditions
  by content, so an empty `cond_call` cannot pass. Only call and send decisions are checked:
  `index_acc` decisions have no saved row, so `figure5` is not among the 11 fixtures.

## Phase 5: `QueryFacts` carries the conditional tables (D4; no behaviour change)

Depends on: 1.

**What.** `QueryFacts` gains the four tables from `IndexResult`. Every builder fills them, and
the query does not read them yet.

**Files.**
- `ctadl-ascent/src/query_engine/mod.rs:27-60`: four fields.
- The builders: `ctadl-ascent/src/cli/mod.rs:1494-1512`, `codegen/flowy.rs:400`, `:677`,
  `codegen/tests.rs:176`, `index_engine_tests.rs:1227`. The two flowy builders are what the
  .tnt cases and the parity test use.

**Tests.** Existing, unchanged. Regression SARIF identical to Phase 0's.

**Gate.** fmt, clippy, `cargo test --workspace`, `cargo xtask regression`.

**As built.**
- The fields are `Vec<schema::<table>::Record>`, moved from `IndexResult` unchanged.
- One more builder also fills them: `ctadl-ascent/tests/integration/query_contract.rs:1525`.
- The hand-built facts in the `query_engine` unit tests leave the fields at their default,
  empty.
- 1372 SARIF pairs are identical to Phase 0's. 15 `Cil_*` pairs needed the absolute checkout
  path in their URIs normalized first.

## Phase 6: green: the settlement pass and the writers (D1, D3, D4; R9, R11, R13)

Depends on: 4.
Kind: green for Phase 4.

**What.**
- The `Settle` program of D3 runs after the fixpoint.
- `output.rs` writes `cond_edge`, `cond_call`, `cond_guard` and `settle`.
- Ids are dense per run (D2).
- `assign`, `summary`, `resolved_call` and `intent_pair` are written as today (D4).

This phase changes the index's output: only the four tables.

**Files.**
- New `ctadl-index/engines/simple/src/settle.rs`:
  - an ascent program that includes `guard_rules` (`analysis.rs:1130-1154`);
  - seeded, as `report()` seeds `Report` (`report.rs:73-87`), from `call_site`, `resolve`,
    `alloc_type`, `lookup`, `index_acc` and only the `points` rows at call-argument vertices;
  - it renames a callee's guard onto the call with `map_roots` (`cond.rs:680-693`), as
    `report.rs:57-61` does;
  - it runs to completion, outside `StopPolicy`.
- `engine.rs:110-112`: run it between the fixpoint and the writers, and record `settle_secs` in
  the index profile beside `fixpoint_secs` (`profile.rs:39`).
- `output.rs:1-5` (the module doc says the query never sees a condition: rewrite it); :34-41,
  :46-53: the new writers. `cond_edge` uses `assign`'s site filter (:38).
- `cond_guard` rows are built through the existing `Conds`/`Guard` constructors, so Cartesian
  mode coarsens them as the fixpoint does (`cond.rs:896-925`; R5).

**Tests.**
- Red, from Phase 4: merge `conditional_rows_are_saved_with_their_conditions` into
  `only_rows_that_hold_always_are_saved`, and call `settles_as_report` from `callees()`. Delete
  the two red tests. The expected values do not change.
- Existing, unchanged: `resolved_call_includes_conditional_resolutions` (`simple_engine.rs:247`)
  and `intent_pair_is_the_projection_of_intent_decisions` (:277), since D4 keeps those tables.
- `output_does_not_depend_on_intern_order` (`tests/integration/determinism.rs`) covers R11 for
  the new tables through `diff-index`. If its fixture (`ties.c`) has no conditional row, say
  so in the commit. The regression suite's two runs (below) are then R11's check.

**Gate.**
- fmt, clippy, `cargo test --workspace`, `cargo xtask regression` (the SQL check now covers
  non-empty `cond_guard`).
- `ctadl diff-index` from Phase 0's regression indexes reports only the four new tables (R9).
- Two regression runs compared with `diff-index` are identical (R11).
- The suite's row counts match `relations.md` tables 1, 2 and 4 (23 conditional edges /
  24 rows, 24 conditional decisions), or the differences are explained in the commit.
- Grep this phase's files for `red: phase 6` and `todo!()`. The controller diffs the test
  files against Phase 4's commit.

A red test that cannot pass, or contradicts the spec: stop and report.

**As built.**
- `settle_agrees_with_report` is kept, no longer ignored. No hybrid_inlining test calls
  `callees()` (only `fnptr.rs` and `intents.rs` do, and they now run the check), so deleting it
  would leave its 11 fixtures unchecked.
- `deleting_a_row_reports_it` (`tests/integration/diff_index.rs`) gains an arm. Deleting a
  condition's only `cond_guard` row turns it into `true`, so `cond_edge`, `cond_call` and
  `settle` may differ too (D2).
- `Settle` copies no `resolve` or `index_acc`: their conditional decisions reach it only as
  seeds, through the saved conditions.
- R9 against Phase 0 compared copies of its indexes whose `index_config.json` says format 10,
  because diff-index refuses format 9. Only the four new tables differ, in all 587. R11: two
  runs are identical. The row counts match `relations.md`: 23/24 edges, 24 decisions, 65
  settle rows. `settle_secs` is 0.023 s over the suite.
- `ties.c` (determinism test) has no conditional rows. R11 for these tables rests on the two
  regression runs.
- In `cond_guard`, `x:A ∧ x:B` reads back as `x:{A,B}`, which over-approximates. Not seen on
  any measured input.

## Phase 7: the compact graph loads conditional edges and calls (D7; no behaviour change)

Depends on: 2, 5.

**What.** `CompactGraph` gains:
- `cond_by_src`, an `Adjacency` of `cond_edge` rows labelled with their condition;
- a table of conditional calls keyed by `(site, target)`;
- the condition, settle and guard rows, indexed for Phase 9.

Nothing follows them yet, so results are unchanged.

**Files.** `ctadl-ascent/src/query_engine/compact.rs`:
- the fields (:675-706);
- built in `new` (:737-1207) with `bucketed` (:590-637), after the per-function permutation
  (:820-892).

The call table is new: `SideTable` keys by `VarId` only (:497-526), and a conditional call is
a `(site, target)` pair.

**Tests.** *Extends* the compact layout test on flowy (`compact.rs:1791` area): on the repro,
`cond_by_src` holds `h`'s `u -> t` edge with its condition, and the conditional call table
holds the `ptr<first>` decision.

**Gate.** fmt, clippy, `cargo test --workspace`. Regression SARIF identical to Phase 0's.

**As built.**
- `settle` names a callee guard by its own single-guard condition, so guards are interned by
  content as `GuardId`, and conditions as `CondId`s over sets of guards. `CondId(0)` is the
  empty set, `true`. `Conditions` gives `guards_of(c)`, `call_conds(site, target)` and
  `settles(site, guard)`. `has_conditions()` chooses the instantiation (D7).
- A `settle` row whose callee condition is not exactly one guard is dropped.
- With no conditional rows nothing is allocated, only 168 bytes of empty `Vec` headers.
- Hand-built rows test the layout (`conditional_rows_land_on_their_compact_nodes`), because
  the index wrote the tables empty until Phase 6. `compact_layout_holds_on_flowy` now also
  reads `tests/tnt/conditional/`, so it checks the real rows once Phase 6 lands.
- Conditional edges go into `cond_by_src` only, not the load, copy-back or address lists. The
  oracle (Phase 8) reads a `cond_edge` row the same way, as a forward assign step only.
: red: the query's conditional cases, and the path oracle (D9, D10; R1-R3)

Depends on: 5. (The oracle's corpus inputs gain conditional rows once Phase 6 lands; its random
tables are red from the start.)
Kind: red for Phase 9.

**What.** Unit cases of the step rules on hand-built `QueryFacts`, and D10's brute-force
oracle. Today's query ignores the new tables, so both fail by assertion.

**Files and tests.**
- `ctadl-ascent/src/query_engine/answer.rs`, test module, next to
  `taint_state_blocks_unrealizable_call_return` (:2027) and `finds_realizable_return_path`
  (:2077), using the same fact builders. Each is `#[ignore = "red: phase 9"]`:
  - `conditional_edge_found_when_caller_meets_guard`;
  - `conditional_edge_pruned_when_caller_fails_guard`;
  - `guard_settled_two_calls_up` (R1 at depth);
  - `open_guard_allows_path` (R3);
  - `return_must_settle_assumed_guard`;
  - `conditional_call_not_entered_from_failing_caller` (R2).

  They are new because no existing test has conditional rows, and they sit beside the
  call/return realizability cases they extend.
- New `ctadl-ascent/tests/path_oracle.rs` (D10), `#[ignore = "red: phase 9"]`:
  - It builds its own naive graph from the tables, not `CompactGraph`.
  - It enumerates paths up to a length bound with the query's call/return discipline
    (`search.rs:128-137`).
  - It decides consistency from the requirements' definition, with `settle` rows taken as given.
  - It asserts the (source, sink) pairs equal `taint_analysis`'s.
  - Inputs:
    - tables generated at random within D1's invariants, with a fixed seed list;
    - a few hand-edited indexes (rows added or dropped);
    - indexes of the `.tnt` corpus and of small generated programs (function pointers and
      dispatch through forwarding chains of depth 1-3, with returns and globals).
  - A new binary, because no existing test judges the query against the tables alone.

**Review.** You vet the oracle's consistency check against the requirements' "Consistent"
before Phase 9 starts (D10, "for the user to vet").

**Gate.** fmt, clippy, `cargo test --workspace` (red ignored). Each red test, run with
`--ignored`, fails on its assertion: a missing finding, or a finding that should be pruned.
For the oracle, a reported disagreement on a random table with conditional rows, not a panic
in generation.

**As built.**
- The consistency check is `frames`, `caller_link`, `holds` and `consistent`
  (`ctadl-ascent/tests/path_oracle.rs:703-843`). Its readings of "Consistent" are in its doc
  comments:
  - a frame's guards are decided only by the call linking it to its caller, entered by or
    returned through;
  - a guard relied on in a frame entered at the start, by a return or by a global is open
    until the path returns out of that frame;
  - "some choice of rows" is answered per guard and frame;
  - a `cond_id` with no guard rows is `true`.
- The oracle decides pairs with no bound (D10, revised): `Exact` searches states of
  (vertex, discipline state, the frame's owed or holding guards), and checks every witness
  with `consistent`. A non-ignored test, `the_exact_check_finds_every_pair_a_consistent_path_joins`,
  cross-checks it against enumerating every path up to 12 steps on all 304 inputs (both modes):
  it finds 493 pairs, enumeration 475, and none that enumeration finds is missed. The first
  version enumerated paths up to 12 steps, and missed `funcptr_callee_local_sink_two_up.tnt`'s
  consistent path.
- The corpus and the generated programs are indexed in both DNF and Cartesian mode (R5). A
  lock around indexing keeps the process-wide mode from changing under a test running in
  parallel.
- A non-ignored test, `the_oracle_agrees_with_the_query_without_conditional_rows`, checks the
  oracle against today's query on every input with its conditional rows stripped: 186 inputs,
  260 pairs.
- The red test also replays every path the query reports (`path_failure`): each step must be
  a step of the oracle's graph, under the discipline, with `consistent` accepting one reading.
  Today it rejects 7 reported paths, two of them in `fnptr_through_param.tnt` for pairs the
  search agrees on. A non-ignored test, `the_path_check_accepts_unconditional_paths_and_rejects_an_unsettled_call`,
  checks that it accepts every path where there are no conditional rows, and that it rejects
  seed 21's path through an unsettled call.
- `flowy::query_facts` is new and public, so the oracle can read a `.tnt` file's facts.
- The oracle asserts its inputs have no wildcard sinks, sanitizers or bodiless callees.

## Phase 8b: the tables revised, and every step for a conditional row (D1, D2, D7; decided 2026-12-21)

Depends on: 6, 7, 8.

**What.** Three decisions made at the Wave 3 review:
- **`true` is a null `settle.cond_id`** (D1). Every `cond_id` has `cond_guard` rows, and
  loading an index checks it, so a missing row is an error instead of `true`.
- **`cond_guard` gains a `guard` column** (D1, D2). It numbers a condition's guards from 0,
  so `x:A ∧ x:B` and `x:{A,B}` are distinct. diff-index and the SQL check name a condition by
  its set of guards, each a set of rows without `cond_id` and `guard`.
- **The oracle gives a `cond_edge` row every step an `assign` row gets** (D7): the forward
  step, the load back-flow, the object hop, and the address and saturating-read steps, each
  carrying the row's condition. The query side is Phase 9's.

**Files.**
- `ctadl-index/src/facts/schema.rs`, `parquet.rs`: `settle.cond_id` nullable, `cond_guard.guard`.
- `ctadl-index/src/index_engine/mod.rs`: the load check of the invariant.
- `ctadl-index/engines/simple/src/output.rs`: the writers.
- `ctadl-index-diff/src/cond.rs`, `table.rs`, `tests.rs`; `xtask/src/diff_sql.rs`.
- `ctadl-ascent/tests/integration/diff_index.rs`: `deleting_a_row_reports_it`'s `cond_guard`
  arm. Deleting a condition's only guard row now fails the load, as for `function_id`.
- `ctadl-ascent/src/query_engine/compact.rs`: `Conditions` reads a null `cond_id` as `true`,
  and groups guards by `guard`.
- The tests that encode `true` or build guard rows: Phase 4's (`simple_engine.rs`,
  `ctadl-index/engines/simple/tests/common/mod.rs`), Phase 7's (`compact.rs`), Phase 8's
  (`answer.rs`, `tests/path_oracle.rs`). Only the encoding changes, not what they expect.
- `ctadl-ascent/tests/path_oracle.rs`: the oracle's graph feeds `cond_edge` rows into its load
  and copy lists, and its address and saturating-read rules, with their condition. Reading 9
  goes.

**Tests.**
- *New*, schema round trip: a null `settle.cond_id`, and a condition of two guards on one key.
- *New*, `ctadl-index-diff/src/tests.rs`: `x:A ∧ x:B` and `x:{A,B}` are different
  conditions.
- *New*, the oracle: a `cond_edge` load and a `cond_edge` whole copy whose back-flow and
  object hop are found under the condition, in a hand-edited table.
- Existing: everything else, with expectations unchanged.

**Gate.**
- fmt, clippy, `cargo test --workspace`, `cargo xtask regression` (SQL check).
- `diff-index` against Phase 0 (format-10 copies) reports only the four tables (R9), and two
  runs are identical (R11).
- The oracle's non-ignored tests pass. Its red test still fails only on query disagreements.

**As built** (c9529ebc6, 81bed9b48).
- The load check (`check_conditions`, `ctadl-index/src/index_engine/mod.rs`) also rejects a
  gap in a condition's guard numbers, and a guard whose rows are over two access paths.
- All 65 `settle` rows on the suite have a null `cond_id`, not only the 50 discharges: the 15
  renamings onto a `by` guard also had `true` as their caller condition. No condition on the
  suite has a second guard.
- diff-index shows each `cond_guard` row's place among its condition's guards. It prints a
  guard of several outcomes as `o1 | o2` and joins guards with `&`. An id with no rows is an
  error: `conditions_print_their_guards`'s "no rows is `true`" case became
  `condition_with_no_guards_is_an_error`.
- `compact.rs` drops a `settle` row whose `by` is not a single guard; before, a `by` with no
  guards counted as unset. It panics on a condition id with no rows, which loading rejects
  first.
- The oracle's red test went from 57 to 59 disagreeing inputs. With the guard column, seed 52's
  `formal(0):A ∧ formal(0):B` is settled guard by guard and gains two pairs, and it still
  disagrees. With every step, seed 38 disagrees through an object hop back along a
  conditional `call-arg` copy. The new hand-edited input disagrees by construction.
- The memory guard could not read a footprint during regression, so the run went unguarded.
  The peak was about 2 GB on one run and 5.3 GiB on the other.
- Verified by the controller: workspace 2777 passed, 0 failed, 18 ignored; oracle red count
  59; the red tests' diff from fbe2a1e90 changes only the encoding of `true` and guard rows.

## Phase 9: green: the query's context and step rules (D5, D6, D7; R1-R5, R10, R12)

Depends on: 3, 6, 7, 8 (and your review of 8).
Kind: green for Phases 3 and 8.

**What.**
- The `Ctx`/`CtxId` annotation of D5, implementing Phase 2's several-successor method with
  D6's step rules.
- Contexts are interned and transitions memoized, in a table in a `RefCell` beside the graph.
- An index with no `cond_edge` and no `cond_call` rows runs the `TaintState` instantiation
  (D7; R6, R10).

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs`:
  - a graph wrapper holding the context table;
  - the annotation impl (beside :1739-1755);
  - step labels carrying the condition, reaching `expand` through the label so `FlowEdge` is
    unchanged;
  - every step an `assign` row gets, for a `cond_edge` row too, under its condition (D7):
    `cond_edge` rows feed the load, copy-back, address and saturating-read lists, as the oracle's
    graph does since Phase 8b.
- `search.rs:128-137`: `state_after` stays the `TaintState` part.
- `search.rs:381`: `reach_projection` projects to `TaintState`.
- `search.rs:242-260`: path replay stays on `FlowEdge`.
- `answer.rs`: choose the instantiation by whether the tables are empty. First-visit sink
  matching (:483-491) and absorption (:434) are unchanged (D6's invariant).
- Move `tests/tnt/conditional/*.tnt` into `tests/tnt/`, and the two Cartesian copies into
  `tests/tnt/cartesian/`. Delete `conditional_flowy_tests` and `cartesian_conditional_programs`.
  Unignore `open_flowy.rs`, the answer.rs cases and `path_oracle.rs`.

**Tests.**
- Red, from Phases 3 and 8: pass unchanged.
- `all_flowy_tests`, `cartesian_programs_reach_their_sinks`, and
  `engines_match_the_reference_up_to_the_register` with no `// parity:` line in the moved files
  (R4).
- Existing, unchanged: everything else.

**Gate.**
- fmt, clippy, `cargo test --workspace`, `cargo xtask regression`.
- On regression inputs with no conditional rows, `ctadl diff-query` against Phase 0 is empty (R10).
- Grep for `red: phase 9`, `todo!()`. The controller diffs every test file against Phases 3
  and 8.

A red test that is wrong: stop and report.

**As built** (e3464105e; f09ab9884 by the controller).
- Context is simpler than D5's. A `Restricted` context is the set of the current function's
  guards that can hold, not an antichain of root-guard sets per guard. A `Free` context is
  the set of guards the path relied on. This suffices because the discipline never returns
  from `Restricted`: the function a path called down from is never returned out of, so its
  guards stay open. It matches the oracle's `Mode`. At most 5 contexts were interned on the
  regression inputs.
- The wrapper is `CondGraph`, with label `CondStep { edge, cond }` (`CondId::TRUE` for steps
  that always hold). A call's or return's condition is looked up by `(site, callee)`, not
  carried on the label. A `TaintGraph` trait (`sweep`/`scratch`) and a `TaintAnnotation`
  trait (projecting to `TaintState`) replace `CompactGraph::sweep`. The plain search runs
  when the index has no `cond_edge` or `cond_call` row, in `answer_counted` and
  `reach_projection`.
- `CompactGraph`'s own successors include the `cond_edge` steps with the condition dropped,
  for answer.rs's `assert_walk`. This changes nothing where the plain search runs. The
  conditional address, load and copy lists are in a new `CondBack` struct beside
  `cond_by_src`.
- At a return, a choice of `settle` rows whose guards are a superset of another choice's is
  dropped.
- A debug line `QUERY_CONTEXTS contexts=N transitions=M` is logged when the index has
  conditions, for Phase 10.
- The green agent stopped on `the_path_check_accepts_unconditional_paths_and_rejects_an_unsettled_call`,
  an oracle self-test. Its bad path was one the old query reported on seed 21, and the
  query now rightly prunes it. The controller (who wrote that test) changed it to run the
  query on seed 21 with its `cond_call` rows cleared and judge the paths by seed 21's own
  conditions. The oracle's corpus no longer reads the emptied `conditional/` folder, so the
  agent's `.gitkeep` is gone. No red expectation changed.
- Gate: workspace 2785 passed, 0 failed, 8 ignored. The oracle agrees on every input (60
  random, 9 hand-edited, 108+108 corpus, 12+12 generated). Regression: 619 passed, 0
  failed, 4 xfail; the SQL check agrees; the memory guard's peak was 4.6 GiB. R10: all 1372
  SARIF pairs are identical to Phase 0's, including the 46 whose index has conditional rows.
  Query medians on the 12 conditional regression inputs are 24-34 ms, at most 2 ms slower.

## Phase 10: acceptance measurements (R6, R9-R11, C1, C3; the design's riskiest part)

Depends on: 9.

**What.** The Phase 0 runs again on this branch's release build, with the same script, inputs
and memguard cap. Plus D10's path check on every query run of every input.

**Code (the path check on a store).** The only code of this phase, done first and committed
on its own:
- move the oracle's graph, `consistent` and `path_failure` from `tests/path_oracle.rs` into a
  module the test and a debug entry point share, with no change of behaviour;
- a hidden `ctadl query` option that, after the query, replays every reported path and fails
  the run if one is not consistent. It builds its facts as the query does
  (`cli/mod.rs:1382-1516`).

The graph today refuses sanitizers, wildcard sinks and bodiless callees. For the path check:
- sanitizers only remove steps, so the replay ignores them (a reported path must still be a
  path without them);
- a path that ends at an absorption is skipped;
- wildcard sinks do not change a path's steps. Output goes outside the repo, and a summary goes in the commit
message (or in a working note, DO-NOT-MERGE).

**Report.**
- Per input: the paths checked, and every reported path the check rejects, with why. Any
  rejected path is a bug in Phase 9: stop and report.
- Per input (suite, Kong, apisix, each TaintBench app):
  - index and query wall time and peak memory against Phase 0's, with its spread;
  - `settle_secs`;
  - the query's peak against 100 x `ir-program.bitcode`.
- Any query over budget, or more than 10% over main's time beyond the spread, is your decision
  (C3).
- `QUERY_STATS` states against Phase 0's, and states per context. A function with many
  contexts means the tracked guard set must narrow (the design's riskiest part).
- Findings by (source, sink) against Phase 0's with `ctadl diff-query` (its default compares (source, sink) pairs):
  - every finding removed, with the condition it fails (C1);
  - every finding added;
  - findings whose path differs, listed, not failed (D9).
- R9: `diff-index` reports only the four new tables. R11: two runs identical by `diff-index`.

**Gate.** All of the above recorded, and you've seen the summary.

**As built** (dc4015179).
- The oracle's graph, `consistent` and `path_failure` moved unchanged to
  `ctadl-ascent/src/query_engine/path_oracle.rs`. The hidden option is `ctadl query
  --check-paths` (or `CTADL_QUERY_CHECK_PATHS=true`), which logs a `PATH_CHECK` line.
- Wildcard sinks did need a change: the query hands back its facts with each wildcard sink a
  path reached added as an ordinary sink (`search::answer_query_keeping_facts`). Otherwise a
  path's last step would not be a step of the oracle's graph.
- The bench ran the check in a separate query run (a `pathcheck` phase), so the measured
  query's time and peak stay as Phase 0 measured them. Both runs gave identical results on
  all 78 runs. `QUERY_CONTEXTS` was read from the checked run.
- Results (bench directory, `SUMMARY-branch.md`):
  - The check rejected no path: 519 per rep over 39 inputs; Kong and apisix report none, as on
    main. The regression suite with the check on gave 619 passed, 0 failed.
  - Findings: `diff-query` and `--strict` are identical on every bench input and all 585
    suite SARIFs. Nothing was removed (C1), added, or changed (D9).
  - R9 and R11 hold on all 39 bench inputs and 587 suite indexes.
  - States per context: most contexts were 42 (cajino_baidu, +2.1% states); threatjapan_uracto
    has 6 (+16.7%); every other input has 1, with main's states.
  - For the user (C3): phospy's query took 0.09 s on main and 0.13-0.14 s here (graph build 8
    to 21 ms, 52k `cond_edge` rows). vibleaker's graph build doubled (about 255 to 490 ms, 469k
    rows), and its wall time rose about 10%. Query peaks rose up to about 8%. The index was
    never slower; `settle_secs` was at most 0.22 s. xbot_android_samp still runs out of memory
    at 16 and 48 GiB.
  - Load was much lower than in Phase 0 (median 5.8 against 22.8), so the time comparisons
    favour the branch.
- The user accepted the phospy and vibleaker costs under C3 (2026-12-21).

## Phase 11: documentation (R8, D8)

Depends on: 10 (the register gains rows only for what 10 shows is still not honoured).

**Files.**
- `docs/spec.md:200-203` (Summaries): the index saves conditional flows, and the query follows
  them under their conditions.
- `docs/query.md:65-72` (`Paths`): which paths with conditional steps are valid (consistent,
  open conditions allowed).
- `docs/limitations.md:62-90`: a row for anything still not honoured, or none.
- `docs/debugging.md:347`: the new tables are required, not `absent_is_empty`.

Code and docs do not cite these working papers' numbers.

**Gate.** fmt, `cargo test --workspace` (`doc_examples_hold`, `flowy_tests.rs:130-198`).

**As built** (21c6b6903, 77963319f).
- The register gains an `open conditions` row (query, adds). Nothing is left unhonoured, but
  the register lists every departure from `ir.md`'s semantics, and open conditions are
  one: `tests/tnt/open/` is kept out of reference parity for that reason. The row is not in
  `codegen/flowy.rs`'s `ROWS`, which lists only rows a `// parity:` line uses.
- `docs/debugging.md` gains a section on the four tables, the load check, `settle_secs`,
  `QUERY_CONTEXTS` and the hidden `--check-paths`. It also says how `diff-index` names
  conditions.
- Code comments that cited the working papers' numbers were reworded (comments only).
- `docs/query.md`'s citations of `compact.rs`, `answer.rs` and `search.rs` that this branch had
  shifted were remapped. `index_engine/mod.rs:943-963`, wrong before this branch, now points
  at `bodiless_callees`. Stale citations in `docs/flowy.md` that predate this branch were
  left alone.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-index/src/facts/schema.rs`, `parquet.rs` | four tables, optional CTO encoder | 1 |
| `ctadl-index/src/index_engine/mod.rs` | `IndexResult` fields, save/load | 1 |
| `ctadl-import/src/project.rs` | format 10 | 1 |
| `ctadl-index-diff/src/table.rs`, new `cond.rs`, `tests.rs` | conditions named by `Names` | 1 |
| `xtask/src/diff_sql.rs` | condition column kind, `cond_guard` | 1 |
| `ctadl-ascent/tests/integration/cli.rs` | version gate gains 9 | 1 |
| `ctadl-ascent/src/index_engine_tests.rs` | destructure (1), builder (5) | 1, 5 |
| `ctadl-ir/src/graph/mod.rs`, `sweep.rs`, `tests.rs` | several-successor method | 2 |
| `ctadl-ascent/src/query_engine/compact.rs` | generic sweep (2), loading (7), context (9) | 2, 7, 9 |
| `ctadl-ascent/src/query_engine/answer.rs` | generic visitors (2), red tests (8), instantiation (9) | 2, 8, 9 |
| `ctadl-ascent/src/query_engine/search.rs` | generic visitor (2), projection (9) | 2, 9 |
| `ctadl-ascent/tests/tnt/{conditional,open}/`, `tests/tnt/`, `tests/tnt/cartesian/` | cases | 3, 9 |
| `ctadl-ascent/tests/integration/flowy_tests.rs`, `tests/cartesian_flowy.rs`, new `tests/open_flowy.rs` | red runners | 3, 9 |
| `ctadl-ascent/tests/integration/simple_engine.rs` | saved conditional rows | 4, 6 |
| `ctadl-index/engines/simple/tests/{common/mod.rs,hybrid_inlining.rs}` | settle vs Report | 4, 6 |
| `ctadl-ascent/src/query_engine/mod.rs`, `cli/mod.rs`, `codegen/flowy.rs`, `codegen/tests.rs` | `QueryFacts` fields | 5 |
| new `ctadl-index/engines/simple/src/settle.rs`; `engine.rs`, `output.rs`, `profile.rs` | settle pass, writers | 6 |
| new `ctadl-ascent/tests/path_oracle.rs` | the oracle | 8, 9 |
| `docs/spec.md`, `docs/query.md`, `docs/limitations.md`, `docs/debugging.md` | R8 | 11 |

Not touched:
- `assign`, `summary`, `resolved_call` and `intent_pair`'s writers (D4);
- `deep.rs` and the global frame (R13);
- `index-canon` and its proofs (reused, not changed);
- `ctadl-query-diff` and the SARIF shape (R12);
- `xtask/src/deep_eval.rs`.

## Acceptance

- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
  `cargo test --workspace`, `cargo xtask regression` (with the SQL check), and
  `nix build .#checks.<system>.verus` (index-canon unchanged, still proved).
- Phase 10's report: R6 against Phase 0 under C3's rule, R9-R11 by `diff-index`/`diff-query`,
  and C1's list of removed findings, each with its failing condition.
- Grep: no `red: phase`, no `todo!()` in the changed files. No TaintBench path, script or name
  in any committed file outside `requirements.md`, `design.md` and `plan.md` (the working
  papers, which are not merged).

## Deferred

- C5 (`--summary` consumers keeping conditional summaries): a follow-up ticket if wanted.
- A Lua or TaintBench input kind for `xtask deep-eval`: not wanted (TaintBench stays out of the
  repo).

## Implementation prompt

> Read @intent.md @requirements.md @design.md and @plan.md and implement the plan. Keep
> yourself as the controller. Fan out an agent for each phase, wave by wave; the phases in one
> wave run in parallel. After each, verify it did what the phase says and its gate passes. A
> green phase goes to a fresh agent, not the one that wrote its red phase; it must not change
> the red tests, and if it thinks one is wrong, it stops and reports. Commit as you work, and
> add an "As built" note to a phase wherever the implementation departs from it. Paste the
> "sccache" section of my CLAUDE.md verbatim into every agent that builds. No TaintBench code,
> script or path goes in the repo; benchmark scripts and outputs live outside it.
>
> - Wave 0: Phase 0 (baseline at the merge base, in its own worktree).
> - Wave 1: Phases 1, 2, 3.
> - Wave 2: Phases 4, 5.
> - Wave 3: Phases 6, 7, 8. Then stop: I review Phase 8's path oracle before Wave 4.
> - Wave 3b: Phase 8b (the tables revised, and every step for a conditional row in the oracle).
- Wave 4: Phase 9 (green for 3 and 8).
> - Wave 5: Phase 10 (measurements); show me the summary before Wave 6.
> - Wave 6: Phase 11 (docs).
