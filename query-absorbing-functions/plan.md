# Absorbing functions in the query: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This plans how to build the absorbing query form of the spec:
the Portcullis form, the shared bodiless test, absorptions as a second kind of search target,
the `C0007.absorbing-function` results, diff-query, the tests and the docs. R* and D* numbers
are the spec's, and the spec wins where the two disagree. Each phase builds, passes the gate
named in it, and is one commit. Code, help text and docs never cite the spec's or this plan's
numbers.

Behaviour the spec pins down is built test first: a **red** phase writes the tests and the
stubs they need to compile, a **green** phase, given to a different agent, writes the code.
The change to the Verus-verified `sarif-canon` is built statements first.

Citations are to `origin/main` at `2ecb50ed5`. The design branch is eighteen commits behind it;
merge `main` before Phase 0, since five of them (#288, #291-#294) move lines in
`ctadl-ascent/src/cli/mod.rs`, `ctadl-index/src/index_engine/mod.rs`,
`ctadl-ascent/src/index_engine_tests.rs`, `docs/spec.md` and `docs/debugging.md`. The six
since `9c0f19970` (#297-#302) change only the PHP and Python frontends and their nightly
cases, which no citation here names.

## Decisions folded into the spec

The plan pass found four gaps in the spec. The user answered them "1a 2a 3a 4a", and the
spec now says each; P1-P4 name them here. Folding 1a raised a fifth, on `CTADL0007`, which the
user answered "(c)"; P1 includes it. The answers named Phases 6 and 8 of the plan they
were asked on (`846f5b069`); in this plan those are Phases 10-13 and Phase 15.

- P1. **Notifications in an absorbing run** (1a and (c); spec R4, R13, D4). No `CTADL0003`,
  which would fail the run (`ctadl-ascent/src/query_engine/formatter.rs:437-452`,
  `:831-834`); no `CTADL0007`, an error for the same reason (`:663-678`), whose case the
  warnings `CTADL0004` (`:454-500`) and `CTADL0005` (`:623-635`) already name; `CTADL0002` in
  place of `CTADL0001`, without the clause on declared sinks when none were; `CTADL0102` and
  `CTADL0103` worded for absorbing results; `C0007` as the associated rule of `CTADL0006` and
  `CTADL0008` (`formatter.rs:373-377`, `:639-646`) and in the status of a run with no index
  (`format_model_check_sarif`, `formatter.rs:1421-1431`). The descriptors of `CTADL0002`,
  `CTADL0102` and `CTADL0103` take the absorbing text only in an absorbing run, through
  `ctadl_tool`'s run parameter, and `CTADL0002`'s gains a second message string for the text
  with no sink; a sink run's SARIF is unchanged (R5).
- P2. **The absorbed step of the code flow** (2a; spec R12, D4). The flow closes at the
  absorbing call with `absorbed <vertex> in <caller>`, no `callee` and no `summarized`; the
  primary location is that step's. The absorbed call's site joins `endpoint_sites`
  (`formatter.rs:2336`), or an interior step at another argument of the same call could come
  first and `push_site_step` would drop the closing step as a repeat. Every step checker
  (`xtask/src/assertions.rs:152-205`, `:224-250`; `ctadl-ascent/tests/integration/common.rs:223`,
  `:532`) takes `absorbed` as a third end word.
- P3. **`--strict` through `sarif-canon`** (3a; spec R15, D5). `sarif-canon`'s `Props`
  (`sarif-canon/src/types.rs:84-108`) and `End` (`:67-80`) gain the `absorbed` end, its
  `callee` and `argument`, and `callSitesReached`. Phases 10 and 11 extend its order,
  canonical form, theorems and smoke tests (`order.rs`, `canon.rs`, `u32_atoms.rs`,
  `theorems.rs`, `smoke.rs`) until `scripts/verus.sh` passes. Nothing is compared outside the
  verified core.
- P4. **Format-time memory of `each -> each absorbing`** (4a; spec R19). Phase 15 measures it,
  AccuWeather first. The SARIF is streamed only if it is over budget, in a phase added then
  (see Deferred); within budget the writer is unchanged.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2, 8, 10 | 1 red for the Portcullis form, 2 the bodiless refactor, 8 red for the xtask checker, 10 the `sarif-canon` statements; disjoint files |
| 2 | 3, 4, 11 | 3 green for 1; 4 red for the search, on 1's `Target` stub; 11 proves 10's statements; disjoint files |
| 3 | 5, 6 | 5 green for 4; 6 red for the run's SARIF, which needs 3's parser so its tests fail on results, not on loading the query; disjoint files |
| 4 | 7 | green for 6: needs 2's bodiless set and 5's absorbing paths |
| 5 | 9, 12, 14 | 9 green for 8 plus the nightly cases, 12 red for diff-query, 14 docs: each reads 7's SARIF; disjoint files |
| 6 | 13 | green for 12: needs 11's proved `sarif-canon` |
| 7 | 15 | acceptance measurements on the finished tree |

Red and green pairs: 1 → 3 (query statement), 4 → 5 (search), 6 → 7 (run and SARIF), 8 → 9
(xtask checker), 12 → 13 (diff-query). Statements and proofs: 10 → 11. Phase 2 is a move with no
behaviour change, so the existing tests are its spec and it has no red phase. Phase 5 is the
search alone, tested on hand-built `QueryFacts`, so a regression in a sink query's answer has
one cause. Phase 7 is the only phase that changes what `ctadl query` writes. Phases 9, 13 and 14
consume that output and change no product behaviour but diff-query's.

Shared files: `ctadl-ascent/src/models/portcullis/{ast,mod}.rs` are Phase 1's for the stub and
Phase 3's after; `ctadl-ascent/src/cli/mod.rs` is Phase 2's in wave 1 and Phase 7's later;
`ctadl-ascent/src/query_engine/{answer,compact}.rs` are Phase 4's for tests and stubs and
Phase 5's after; `ctadl-ascent/tests/integration/common.rs` is Phase 6's (Phase 8 and 9 change
only the xtask copy of its checks); `ctadl-ascent/tests/integration/diff_query.rs` is Phase 12's
then 13's; `ctadl-ascent/src/main.rs` is Phase 13's; `docs/debugging.md` is Phase 14's.

Red tests are marked `#[ignore = "red: phase N"]`, N the green phase that will make them pass.
The crates this plan touches ignore no test today (only `frontends/ctadl-c` does), so
`-- --ignored` in one of them runs the red tests alone. A new row for
an existing table-driven test goes, in the red phase, into a separate red test that calls the
same helper; the green phase moves the rows into the existing table and deletes the separate
test.

Test commands used throughout:

    direnv exec . cargo fmt --all -- --check
    direnv exec . cargo clippy --workspace -- -Dwarnings
    direnv exec . cargo test --workspace
    direnv exec . cargo test -p <crate> <filter> -- --ignored
    direnv exec . cargo test -p ctadl-ascent --test integration <filter>
    direnv exec . cargo xtask regression --frontend pcode,c --filter <name>
    direnv exec . cargo xtask regression --frontend jvm,dex --filter <name>
    direnv exec . scripts/verus.sh .

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record, on the unchanged tree, what later phases are measured against. Output goes to
files outside the repo.

- `cargo test --workspace`: pass/fail counts per test binary.
- The SARIF of every nightly case, by running `cargo xtask regression` (all frontends the machine
  has) with `CTADL_BIN` set to `nightly/scripts/ctadl-vs-baseline.sh`'s logging mode or by keeping
  each case's `out.sarif`. These are R5's reference: a sink run after Phase 7 must be byte for byte
  the same, but for invocation times.
- The real inputs of D7 (sqlite3 firmware, Google-Chrome, Telegram, org-wikipedia, AccuWeather):
  their stores are import format 16, which `main` cannot read, so re-import and re-index each with
  the base build. Then, under the `memory-guard` skill (32 GiB) and `/usr/bin/time -l`, two rounds
  each, with `RUST_LOG=debug` for the `QUERY_STATS` and `QUERY_TIME` lines
  (`ctadl-ascent/src/query_engine/search.rs:176-193`): `query(source -> sink);`,
  `query(source -> each sink);` and `query(each source -> each sink);`, with the stores' usual
  models. Record search ms, states, wall time, peak physical footprint (the
  `measure-process-memory` skill), and each against 100x the summed `ir-program.bitcode` bytes of
  the store's imports. Keep each run's SARIF.

**Gate.** None; the numbers and files exist.

## Phase 1: tests for `absorbing` in the query statement (R1)

Depends on: nothing.
Kind: red for Phase 3.

**What.** The tests of R1, and the stub they need to compile. No behaviour changes: every file
that parses today parses the same, and `absorbing` is still rejected.

**Files.**
- `ctadl-ascent/src/models/portcullis/ast.rs:87-92` — stub: a new enum `Target { Sink, Absorbing }`
  and `Query.target: Target`. New because nothing records what the right side names; `Side`
  (`:110-140`) holds only the quantifier and kinds.
- `ctadl-ascent/src/models/portcullis/parse.rs:504-559` — stub: `fn query` sets `target:
  Target::Sink`. Nothing else in the parser changes.
- `ctadl-ascent/src/models/portcullis/mod.rs:401-407` — stub: `QuerySpec.target`; `from_query`
  (`:417-424`) copies it; `default_query` (`:411-415`) gives `Target::Sink`.
- `ctadl-ascent/src/models/portcullis/tests.rs` — the red tests.

**Tests.** Both `#[ignore = "red: phase 3"]`, in `ctadl-ascent/src/models/portcullis/tests.rs`.
- New, `a_malformed_absorbing_query_is_named`: rows for the table of
  `a_malformed_query_is_named` (`tests.rs:178`), run through its helper:
  `query(source -> absorbing(kind = "A"));` gives "'absorbing' takes no 'kind' constraint";
  the inputs of rows `:186-190` and `:196-200` give "the sink side of a query names 'sink' or
  'absorbing', not '...'". Separate only while red. Fails today on the message.
- New, `absorbing_has_one_canonical_text`: rows for `a_query_has_one_canonical_text`
  (`tests.rs:137`): `query(any source -> each absorbing);` round-trips to
  `query(source -> each absorbing);`, and `QuerySpec::from_query` gives `Target::Absorbing` with
  `sink.each`. Separate only while red. Fails today because the query does not load.
- Existing, still passing unchanged: `one_query_per_set` (`ctadl-ascent/tests/portcullis.rs:720`)
  and the rest of `cargo test --workspace`.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-ascent portcullis -- --ignored`: both red tests fail, the first on the
message assertion, the second on the load error, not on a compile error or a panic elsewhere.

## Phase 2: one bodiless test for `CTADL0111` and the query (D2, R8)

Depends on: nothing.

**What.** The bodiless test of `push_zero_assignment_notes` (`ctadl-ascent/src/cli/mod.rs:336-345`)
moves into one function the query will call too: the callees in `final_call` that are in
`external_function` or have no `formal_param` row, and have no `summary` row. It goes on
`IndexResult`, next to `final_call` (`ctadl-index/src/index_engine/mod.rs:928-941`), as
`bodiless_callees(&self, final_call, declared) -> BTreeSet<FunctionId>`, since it reads
`self.external_function` (`:786`) and `self.summary` (`:779`). `push_zero_assignment_notes` counts
calls and names examples from it as it does now. No output changes, so there is no red phase:
the existing tests are the spec.

The index computes `declared` from the `facts.formal_param` it saves (`cli/mod.rs:920-921`), so
the query, reading `index_facts.call` and `index_facts.formal_param`, gives the function the same
inputs.

**Files.**
- `ctadl-index/src/index_engine/mod.rs:925` — new `IndexResult::bodiless_callees`. New because no
  function computes this set; it is the test at `cli/mod.rs:336-345`.
- `ctadl-ascent/src/cli/mod.rs:297-366` — `push_zero_assignment_notes` calls it.

**Tests.**
- Existing, unchanged: `zero_assignment_calls_are_reported`
  (`ctadl-ascent/tests/integration/jni_summary.rs:298`) pins `CTADL0111`'s arguments and its copy in
  the query's SARIF. No new test: the move is covered by it, and Phase 6 checks R8 end to end.

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent --test integration jni_summary`,
`cargo test --workspace`.

## Phase 3: `absorbing` in the query statement (R1)

Depends on: 1.
Kind: green for Phase 1.

**What.** A `query` statement's right side may name `absorbing`. The builder accepts `sink` or
`absorbing` on the right, sets Phase 1's `target`, and rejects a `kind` constraint on
`absorbing`. `canonical_text` spells the relation. Nothing reads `target` yet, so an absorbing
query answers as a sink query whose side selects every sink; Phase 5 and 7 change that. No
output changes for any file that parses today.

This phase replaces Phase 1's stub and removes its red markers. It may add helpers and tests of
its own. It does not weaken, delete or change the expected values of a red test; if one is
wrong, stop and report.

**Files.**
- `ctadl-ascent/src/models/portcullis/ast.rs:98-104` — `canonical_text` passes `"sink"` or
  `"absorbing"` to `Side::canonical_text` (`:130`, which already takes the relation).
- `ctadl-ascent/src/models/portcullis/parse.rs:504-559` — `fn query` calls `side(raw.sink, ...)`
  with the relation the raw side names when it is `sink` or `absorbing`, and sets `target`;
  `:563-578` — the relation check names both allowed relations on the right; after the `kind`
  loop (`:580-640`), a constraint on `absorbing` is an error.
- `ctadl-ascent/src/models/portcullis/tests.rs` — move the rows of
  `a_malformed_absorbing_query_is_named` into `a_malformed_query_is_named` (`:178`), replacing
  the old messages of rows `:186-190` and `:196-200`, and the rows of
  `absorbing_has_one_canonical_text` into `a_query_has_one_canonical_text` (`:137`); delete the
  two separate tests.

**Tests.**
- Red, from Phase 1: `a_malformed_absorbing_query_is_named`, `absorbing_has_one_canonical_text`
  — their rows pass, unchanged, in the tables they move into.
- Existing, still passing: `one_query_per_set` (`ctadl-ascent/tests/portcullis.rs:720`) and the
  rest of `cargo test --workspace`.

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent portcullis`, `cargo test --workspace`; no
`red: phase 3` marker is left in the tree.

## Phase 4: tests for absorptions as search targets (D3, R2, R6, R7, R9)

Depends on: 1.
Kind: red for Phase 5.

**What.** The engine tests of the absorbing forms and of the definition, on hand-built
`QueryFacts`, with the stubs they need to compile. No behaviour changes.

**Files.**
- `ctadl-ascent/src/query_engine/mod.rs:26-49` — stub: `QueryFacts.bodiless: Vec<(FunctionId,)>`,
  read by nothing.
- `QueryFacts` literals with no `..Default::default()` gain `bodiless: Vec::new()`:
  `ctadl-ascent/src/index_engine_tests.rs:1292`, `ctadl-ascent/src/codegen/flowy.rs:393`,
  `ctadl-ascent/src/codegen/tests.rs:176`.
- `ctadl-ascent/src/query_engine/answer.rs:56-61` — stub: a new `Absorbed { callee, argument,
  call_sites: Option<u32> }` and `QueryPath.absorbed: Option<Absorbed>`, `None` wherever a
  `QueryPath` is built. New because a path's `sink` is an endpoint, and an absorption has none.
- `ctadl-ascent/src/query_engine/compact.rs:308-358` — stub: the by-variable constructor of
  `SharedVertices`, body `todo!()`.
- `ctadl-ascent/src/query_engine/answer.rs` `mod tests`, `compact.rs` tests — the red tests.

**Tests.** All `#[ignore = "red: phase 5"]`. Those in `answer.rs`'s `mod tests` use its helpers
`facts_with` (`:549`), `call_facts` (`:968`), `run` (`:437`, which checks every path is a walk,
`assert_walk` `:453`) and `search::tests`' `call_arg`, `source_at`, `sink_at`, `field_path`
(`search.rs:402-452`), with a `QuerySpec` whose `target` is `Target::Absorbing`.
- New, `absorption_is_the_definition`: table-driven like
  `a_source_on_a_sink_vertex_reaches_it_only_across_a_call` (`:723`), one row per case of R16's unit
  test, each asserting the `(start, callee, k)` of `query(each source -> each absorbing)`:
  a modelled callee (in `call`, not in `bodiless`: no result); a callee with a body (its formals
  get `Call` steps, no result); the return position (a taint on `call_arg(i, RETURN_INDEX)`: no
  result); an argument reached at a field path (one result, R9: the path is the field's, no `.*`);
  an argument that holds a sink (no result, R6) while the call's other argument absorbs; a source
  on an argument of a bodiless call (no result from the step to its own `#value`, R7, and one
  result when a route leaves through a call and comes back). A new test because no existing one
  builds bodiless calls; it is one table, not six tests. Fails today on the rows that expect a
  result: no path has `absorbed`.
- New, `each_absorbing_form_answers_its_table`: the pattern of `each_form_answers_its_table`
  (`:565`) for the four absorbing forms on one `QueryFacts` with two sources, three absorptions
  and one call reached twice: the counts of R2, `call_sites` under `each absorbing` (2 for the
  call reached twice, `None` under `any absorbing`), and two bodiless callees of one call giving
  two paths in content order (R14). It stays a separate test after green:
  `each_form_answers_its_table` writes its sink answers out inline, and a parallel test keeps
  both readable. Fails today on the counts.
- New, `shared_vertices_by_variable`: the rows that
  `shared_vertices_number_the_vertices_on_both_sides` (`compact.rs:1816`) will gain for the
  by-variable mode: two starts on one variable share one number, and `is_home` holds on any
  vertex of that variable. Separate only while red. Fails today on the stub's `todo!()`.
- Existing, still passing unchanged: every test in `answer.rs`, `search.rs`, `compact.rs`;
  `query_contract`, `reference_parity`, `step_props` (all sink queries).

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-ascent query_engine -- --ignored`: the three red tests fail, the first two
on their assertions about `absorbed` paths, the third on `todo!()`.

## Phase 5: absorptions as search targets (D3, R2, R6, R7, R9, R18)

Depends on: 3, 4.
Kind: green for Phase 4.

**What.** The engine answers an absorbing query. Sink queries take the same path through the code
and give the same answer (R5).

This phase replaces Phase 4's stubs and removes its red markers. It may add helpers and tests of
its own internals. It does not weaken, delete or change the expected values of a red test; if
one is wrong, stop and report.

1. `QueryFacts.bodiless` is empty unless the query names `absorbing`.
2. `CompactGraph::new` builds, only when `bodiless` is non-empty, a side table from `VarId` to the
   sorted, deduplicated absorptions `(callee, k)` of its call. Sort the small side, the `(site,
   callee)` pairs of `call` whose callee is bodiless, and stream `QueryFacts.actual_param`
   (`ctadl-ascent/src/query_engine/mod.rs:31`, already cloned into every run's facts at
   `cli/mod.rs:1290`; the engine does not read it today) once, keeping rows with `k >= 0` whose
   site is among them (binary search): no copy or sort of `actual_param`, which has a row per
   actual of every call and is not sorted by site. Each argument's key
   `(func_id, call_actual(insn, k))` is looked up in `num.ids` and mapped through `perm`
   (`compact.rs:729`) before `drop(num)` (`compact.rs:933`); a key with no number has no variable
   and no entry. A variable with a sink endpoint, wildcard or not, gets no entry (R6): build the
   table after `sink_ext_by_var` (`compact.rs:882-899`, every `Backward` endpoint's own variable)
   and skip its keys. Layout: one flat `Vec` of absorptions and a hash map from the absorbing
   variables to their `(start, len)` in it, so its size is bounded by the actuals of bodiless calls
   (D3), not by the number of variables, with no allocation per variable. Add both to `sizes()`
   (`compact.rs:980-1017`).
3. `answer::Targets` (`answer.rs:226-264`) becomes an enum: `Sinks`, today's, and `Absorptions`,
   which holds nothing but reads the graph's side table. `resolve` (`answer.rs:160-222`) selects no
   sink and no wildcard port for an absorbing query. `answer_counted` (`answer.rs:283-324`) returns
   nothing when there is no source, or, for absorptions, when the side table is empty (R4).
4. Home is the variable for absorptions (D3, R7): `SharedVertices` (`compact.rs:308-358`) gains a
   by-variable mode, in which `new` numbers a start whose variable has absorptions, by its variable
   (`numbers` keyed by `VarId`, so starts on one variable share one origin and do not multiply the
   states of their function, `compact.rs:174-177`), and `is_home` compares only
   `vertices[o].0 == node.var`. The sink mode is unchanged. Unlike a sink query, where few sources
   sit on a sink, every source on an argument of a bodiless call (an out-parameter source such as a
   read buffer) gets an origin, and its function's states are duplicated until the first call
   clears it: Phase 15 counts these starts (`AnswerStats::shared_vertices`) on the real inputs.
5. In `Searches::search` (`answer.rs:338-403`), for absorptions, the visit closure keeps one
   `HashSet<VarId>` of the absorbing variables reached. A state that is not home, on a variable with
   absorptions, inserts its variable; only on a new insert does it walk the variable's absorptions:
   each not yet in `seen` (the absorptions reached) goes into `seen` and into this target's entry of
   a flat list kept in step with `search.targets` (a `Vec` of absorptions and a `Vec<u32>` of
   offsets; the sweep pushes a target in the order `visit` returns it,
   `ctadl-ir/src/graph/sweep.rs:323-326`), and under `each absorbing` each of the variable's
   absorptions gets its call-site counter bumped, since one variable is one call-site argument. The
   counter is `callSitesReached` (R11). A state is a target when it added an absorption. So a state
   costs one side-table lookup and one set lookup, and the work is O(states + absorptions of the
   reached variables), with no set per absorption. `any absorbing` stops at the first target;
   `each absorbing` never stops early (spec D7). All of it is local to the search and dropped with
   it, so nothing carries from one `each source` search to the next.
6. `QueryPath.absorbed` is filled with the callee, `k` and, under `each absorbing`, the call-site
   count. One `QueryPath` per absorption a target state added; build its `steps` once per target
   and clone it for the others. The sort (`answer.rs:320-322`) breaks ties on the absorption, so
   two absorptions on one vertex come out in content order (R14).
7. `answer_query` (`search.rs:237-255`) tags an absorbing path's rows with its source alone (it
   indexes `sink_tag[&path.sink]` today, `:238`), and `wildcard_hits` (`search.rs:296-317`) skips
   absorbing paths. `reach_projection` (`search.rs:328-383`) keeps the `Sinks` targets.

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs` — the side table in `new` (`:583`, after `:729`), its
  accessor, `sizes()`; `SharedVertices` (`:308-358`). Reuses `sink_ext_by_var` (`:564`) for R6,
  and `HashMap` (FxHash) as it does. Its tests: move the rows of `shared_vertices_by_variable`
  into `shared_vertices_number_the_vertices_on_both_sides` (`:1816`) and delete the separate test.
- `ctadl-ascent/src/query_engine/answer.rs` — `resolve`, `Targets`, `answer_counted`,
  `Searches::search`, the sort.
- `ctadl-ascent/src/query_engine/search.rs:237-255`, `:296-317` — row tags and wildcard hits.

**Tests.**
- Red, from Phase 4: `absorption_is_the_definition`, `each_absorbing_form_answers_its_table` —
  remove the marker; must pass unchanged. `shared_vertices_by_variable` — its rows pass in the
  test they move into.
- Extends `the_answer_does_not_depend_on_endpoint_order` (`answer.rs:948`) with an absorbing
  query. Written here, not in Phase 4: against the stub every order gives the same empty answer,
  so it could not fail.
- Existing, still passing unchanged: every test in `answer.rs`, `search.rs`, `compact.rs`;
  `query_contract`, `reference_parity`, `step_props` (all sink queries).

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent query_engine`,
`cargo test -p ctadl-ascent --test integration query_contract`, `cargo test --workspace`; no
`red: phase 5` marker and no `todo!()` is left in `ctadl-ascent/src/query_engine/`.

## Phase 6: tests for the absorbing run and its SARIF (R3, R4, R8, R10-R13)

Depends on: 3.
Kind: red for Phase 7.

**What.** The contract tests of an absorbing run, their fixture, and the shared step and label
checks widened to an absorbing result. No product code changes. It needs Phase 3 so that an
absorbing query loads and the tests fail on what the run writes.

**Files.**
- New fixture `ctadl-ascent/tests/c/absorbing.c` with `absorbing.ctadl`. New because no fixture
  has a bodiless, unmodelled callee that taint reaches and that is not a sink: `labels.c` and
  `ties.c` call only their sources and sinks, so under their models every bodiless argument is a
  sink (R6) and the answer is empty, and with their sinks dropped every source reaches every
  absorption. Shape: two sources of different kinds, `A` and `B`; `A` reaches `log_one#0` at two
  calls and `log_two#0`; `B` reaches `log_two#1` and `sink_out#1`, and `sink_out#0` is a sink; a
  callee with a propagation model (a summary) and one with a body pass `A` on; a struct field
  passed to a bodiless `log_field`. Keep the functions on fixed lines, as `labels.c` does.
- `ctadl-ascent/tests/integration/query_contract.rs`:
  - `Form` (`:86`) gains the right side's relation, and `Form::text` (`:95`) spells it; `forms`
    (`:115`) gets an absorbing variant with no kind selection on the right. The sink forms' text
    is unchanged.
  - A new `AbsorbingModel` beside `LabelsModel` (`:227`), with its hand-written `Table` (the
    absorptions as the table's sinks, named `callee#k`) under two models: `absorbing.ctadl`, and the
    same with no sink, under which `sink_out#0` absorbs too (R4, R6). `check_forms` (`:203`) reads
    `C0007` results for an absorbing form.
- `ctadl-ascent/tests/integration/common.rs` — `step_properties_problem` (`:223`) takes `absorbed`
  as a third end word (P2), and `label_properties_problem` (`:267`) checks a `C0007` result's
  `taintLabels` and that it has no `sinkLabels`. Every test that calls them runs the wider check;
  no sink run has an `absorbed` step or a `C0007` result, so none changes.

**Tests.** All `#[ignore = "red: phase 7"]`, in `query_contract.rs`.
- New, `every_absorbing_form_follows_from_the_table`: what `every_form_follows_from_the_table`
  (`:862`) will also loop over: the absorbing forms of both models, through `check_forms`.
  Separate only while red. Fails today because the run writes `C0001` results (or, with no sink,
  fails with `CTADL0003`) and no `C0007` result.
- New, `an_absorbing_result_carries_its_ends`, like `a_path_result_carries_its_labels`
  (`:473`): under `each source -> each absorbing`, `taintLabels` are the source's kinds, no
  `sinkLabels`; `absorbed` has the callee, the argument, the caller, the call's line;
  `callSitesReached` is 2 for `log_one#0`; the message of R10; `kind: review`, `level: none`; the
  code flow closes with the `absorbed` step at the call's line (P2); the driver lists `C0007`,
  which a sink run's does not; no `C0001` result (R3); `C0004` results for the sinks (R3); with
  no sink, no `CTADL0003`, no `CTADL0013` for the right side, `executionSuccessful` true (R4, P1);
  with neither source nor sink declared, a `CTADL0002` whose `message.id` selects the text with
  no sink, and no `CTADL0001` (P1); the associated rule of `CTADL0006` is `C0007` (P1);
  with `absorbing.ctadl`'s sink rule naming a function `absorbing.c` lacks, so declared sinks
  match nothing, no `CTADL0007`, a `CTADL0004` for that rule with `direction: sink`,
  `executionSuccessful` true, and `sink_out#0` among the results (R4, R6, P1), while a sink run
  under the same model still writes `CTADL0007` (R5); every callee named is in a `CTADL0111`
  notification carried in the SARIF (R8). New because no existing test reads a result with no sink end. Fails today for the same reason as the first.
- New, `an_absorbing_source_side_that_selects_nothing_is_named`: the case
  `a_side_that_selects_nothing_is_named` (`:489`) will gain: an absorbing form whose source side
  selects nothing gives `C0007`'s `open` status and the one `CTADL0013` for the source side
  (R13). Separate only while red. Fails today because the status is `C0001`'s.
- Existing, unchanged: every other test of `query_contract`, `step_props`, `multi_import_sarif`.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-ascent --test integration query_contract -- --ignored`: the three red tests
fail on their assertions about `C0007` results, not on building or indexing `absorbing.c` or on
loading the query.

## Phase 7: the absorbing run and its SARIF (D2, D4, R3, R4, R8, R10-R14)

Depends on: 2, 5, 6.
Kind: green for Phase 6.

**What.** `ctadl query` answers an absorbing query and writes `C0007.absorbing-function` results.
A sink run's SARIF is unchanged byte for byte (R5).

This phase removes Phase 6's red markers. It may add helpers and tests of its own internals. It
does not weaken, delete or change the expected values of a red test, the `absorbing.c` fixture,
its tables or `common.rs`'s checks; if one is wrong, stop and report.

- CLI (`ctadl-ascent/src/cli/mod.rs:1107-1330`): when `query.target` is `Absorbing`, fill
  `QueryFacts.bodiless` from Phase 2's `IndexResult::bodiless_callees(&final_call, declared)`,
  `declared` from `index_facts.formal_param` (`:1216`, before the query-time formals are added at
  `:1231`), computed right after `IndexResult` is loaded (`:1133-1135`); then drop its `summary` and
  `external_function`, which nothing after reads, so an absorbing run holds no index table longer
  than a sink run does. `QueryDiagnostics` gains the run's target and the number of bodiless calls,
  for the status.
- Formatter (`ctadl-ascent/src/query_engine/formatter.rs`):
  - A path with `absorbed` is written as a `C0007.absorbing-function` result, `kind: review`,
    `level: none`, message `Taint reaches argument {k} of {callee}, which has no body and no model`
    (R10). `source`, `taintLabels`, `sourceFunctions`, the code flow and `taintVertices` come from
    the `C0001` code (`:2498-2610`); no `sinkLabels`, `sink` or `sinkFunctions`. The code paths that
    index `sinks[0]` (`:2532`, `:2546`, `:2594`) branch on it.
  - The code flow closes with the absorbed step of P2.
  - `absorbed` is `{taintVertex, owner, caller, physicalLocations, callee, argument}`, built from a
    new constructor beside `endpoint_place` (`:2826-2878`) for a call-argument vertex with no
    endpoint: the call's location as `:2863-2871` resolves it, `caller` the vertex's function,
    `owner` `function <callee>`. Each distinct `absorbed` end is built once and cached by
    `(caller, vertex, callee, k)`, as `ends` (`:2546`) caches source ends: `each -> each absorbing`
    has 17K-37K results but at most 12K-22K reached call-site arguments (D7).
    `callSitesReached` is a result property under `each absorbing` (R11).
  - `ctadl_tool()` (`:1545-1596`) lists `C0007` only in an absorbing run (a parameter through
    `sarif_document`, `:1604-1613`), and by the same parameter gives the descriptors of
    `CTADL0002`, `CTADL0102` and `CTADL0103` (`notification_descriptors`, `:1129`, `:1138-1144`,
    `:1274-1287`) their absorbing text (P1).
  - Status (R13): `empty_end_reason` (`:856-871`) reads the source counts alone in an absorbing run
    and adds "the index has no bodiless call"; `path_status_result` (`:879-903`) takes the run's
    rule; the `CTADL0013` loop (`:680-707`) checks the source side alone; `CTADL0007`
    (`:663-678`) is not written in an absorbing run, as `CTADL0003` is not, and its descriptor
    (`:1206-1212`) is unchanged; P1's notifications (`:407-452`, `:639-646`, `:373-377`, `:786-821`), and
    `format_model_check_sarif` (`:1421-1431`) writes `C0007`'s status when the query names
    `absorbing`. The recorded query (`:1668-1688`) is unchanged: its
    `results` counts the absorbing results.

**Files.**
- `ctadl-ascent/src/cli/mod.rs`, `ctadl-ascent/src/query_engine/formatter.rs` — as above.
- `ctadl-ascent/tests/integration/query_contract.rs` — remove the markers; fold
  `every_absorbing_form_follows_from_the_table` into `every_form_follows_from_the_table` (`:862`)
  and `an_absorbing_source_side_that_selects_nothing_is_named` into
  `a_side_that_selects_nothing_is_named` (`:489`), and delete the two separate tests.
- `ctadl-ascent/tests/integration/determinism.rs` — below.

**Tests.**
- Red, from Phase 6: `an_absorbing_result_carries_its_ends` — remove the marker; must pass
  unchanged. `every_absorbing_form_follows_from_the_table`,
  `an_absorbing_source_side_that_selects_nothing_is_named` — their cases pass in the tests they
  fold into.
- Extends `output_does_not_depend_on_intern_order` (`ctadl-ascent/tests/integration/determinism.rs:276`):
  `run_pipeline` (`:168`) also queries `ties.c` under `each source -> each absorbing` with a model of
  its sources alone, so `sink_omega#0` and `sink_beta#0` are absorbed from tied paths, into
  `absorbing.sarif`, which `renderings` (`:237`) picks up (R14). Written here, not in Phase 6:
  before this phase the run writes the same wrong output in every order, so it could not fail.
- Existing, unchanged: `one_output_has_expected_rules`
  (`ctadl-ascent/tests/integration/diff_query.rs:632`, rules of a sink run), `step_props`,
  `multi_import_sarif`, `zero_assignment_calls_are_reported`.
- Regression: the nightly SARIF of every case is Phase 0's byte for byte, but for times (R5).

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent --test integration query_contract`, the same
with `determinism`, `cargo test --workspace`, `cargo xtask regression --frontend pcode,c` and
`--frontend jvm,dex`, with each case's SARIF compared with Phase 0's; no `red: phase 7` marker is
left in the tree.

## Phase 8: tests for the nightly checker (R16)

Depends on: nothing.
Kind: red for Phase 9.

**What.** Unit tests that say what the nightly harness accepts of an absorbing result: a code
flow that ends in an `absorbed` step (P2), and a `C0007` result's labels and ends. No checker
code changes.

**Files.**
- `xtask/src/assertions.rs` — the red tests, beside the existing ones (`:736-768`, `:963-968`),
  built with their SARIF-literal helpers.

**Tests.** Both `#[ignore = "red: phase 9"]`, in `xtask/src/assertions.rs`. New tests, not rows:
the existing tests there each build one hand-written result and are not table-driven.
- New, `an_absorbed_step_closes_a_flow`: a `C0007` result whose thread has a `source` step,
  interior steps and a closing `absorbed <vertex> in <caller>` step passes
  `codeflow_connects_source_and_sink` (`:152-205`) and `first_bad_step` (`:224-250`); its line is
  found by `expected_lines` (`:10-40`). Fails today: the closing step is neither `source` nor
  `sink`.
- New, `a_c0007_result_is_checked`: a `C0007` result with `taintLabels`, `source` and `absorbed`
  passes `first_bad_labels` (`:272-283`) and `ends_problem` (`:319-450`); the same with
  `sinkLabels`, or without `absorbed`, is reported. Fails today: the checks look only at `C0001`
  results, so nothing is reported.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p xtask assertions -- --ignored`: both red tests fail on their assertions.

## Phase 9: nightly C and Java cases (R16)

Depends on: 7, 8.
Kind: green for Phase 8.

**What.** The harness learns that an absorbing case's flow ends in an `absorbed` step, and the C
and Java suites each get a case with an absorbed and an unabsorbed flow. The cases are written
here, after Phase 7, not in a red phase: `cargo xtask regression` has no expected-failure mark,
and a failing case would break the gate of every phase between.

This phase removes Phase 8's red markers. It does not weaken, delete or change the expected
values of a red test; if one is wrong, stop and report.

**Files.**
- `xtask/src/assertions.rs` — `codeflow_connects_source_and_sink` (`:152-205`) also accepts a thread
  with a `source` step and an `absorbed` step; `first_bad_step` (`:224-250`) and `step_problem` take
  `absorbed` as an end word; `first_bad_labels` (`:272-283`) and `ends_problem` (`:319-450`) check
  a `C0007` result's `taintLabels`, `source` and `absorbed`, and that it has no `sinkLabels`.
  Reuses `expected_lines` and `unexpected_lines` (`:10-40`): no new config key.
- New `nightly/tests/c/absorbing.c`, `absorbing-query.json`, `absorbing-query.ctadl`: a source whose
  value reaches an unmodelled declared function (absorbed: its call's line in `expected_lines`), and
  a second flow into a function with a body that drops it (its line in `unexpected_lines`), under
  `query(each source -> each absorbing);`. Each `.c` gives a `pcode` and a `C:` case
  (`xtask/src/discovery.rs:378-419`).
- New `nightly/tests/java/AbsorbingFlow.java`, `absorbing-flow.json5`, `absorbing-flow.ctadl`: the
  same with an unmodelled JDK or `native` method, checked against
  `ctadl-ascent/src/models/defaults/java-index.ctadl` to have no model. Gives a `jvm` and a `dex`
  case (`discovery.rs:328-366`).

**Tests.**
- Red, from Phase 8: `an_absorbed_step_closes_a_flow`, `a_c0007_result_is_checked` — remove the
  marker; must pass unchanged.
- New nightly cases: no existing case calls an unmodelled function with tainted data (the only
  libc calls, in `nightly/tests/c/defaultmodels.c:26-39`, are modelled).
- `a_case_config_needs_a_sibling_model_file` (`xtask/src/discovery.rs:756-833`) covers the new
  cases' model files.
- The SARIF of the new cases passes `checksarif` (`xtask/src/sarif.rs`). If it flags the `C0007`
  message (SARIF2001, SARIF2002 are enabled, `nix/sarif-multitool/sarif-validation.xml:117-122`),
  stop and report: the message text is R10's.

**Gate.** fmt, clippy, `cargo test -p xtask`, `cargo xtask regression --frontend pcode,c --filter absorbing`,
`cargo xtask regression --frontend jvm,dex --filter Absorbing`, then the whole `cargo xtask regression`;
no `red: phase 9` marker is left in the tree.

## Phase 10: `sarif-canon` statements for an absorbed end (D5, R15, P3)

Depends on: nothing.

**What.** State, before proving anything, what the verified core says of a result with an
`absorbed` end. No caller sets the new fields, so diff-query's output does not change.

- Types: `Props` (`sarif-canon/src/types.rs:84-109`) gains `absorbed: Option<End<A>>`, the end's
  `callee` and `argument`, and `call_sites_reached: Option<A>`; the Verus view types (`:279`,
  `:400`) gain the same.
- Definitions: the `spec fn`s of the order on `Props` (`sarif-canon/src/order.rs:183-190`, `:587`)
  and of the canonical form (`canon.rs:163`) compare and canonicalize the new fields, each beside
  the existing `sink` arm; `u32_atoms.rs` (`:237-241`) likewise.
- Contracts: the signatures, `requires` and `ensures` of the verified functions and of the lemmas
  and theorems (`order.rs:1510`, `:1796`, `:1927-1979`; `canon.rs:900`; `theorems.rs:93`, `:726`)
  stay as they are, now over the wider `Props`. A proof body that no longer goes through is
  admitted, with the comment `statements: phase 11`. No statement is weakened to make it pass.
- Smoke tests (`sarif-canon/src/smoke.rs:84`, `:1324-1335`), proved from the `spec fn`s alone:
  - not vacuous: the hypotheses of each lemma and theorem over `Props` hold on a concrete result
    with an `absorbed` end;
  - passes: two results that differ only in `callee`, only in `argument`, or only in
    `call_sites_reached` are ordered, and unequal; a result with an `absorbed` end and one with a
    `sink` end are unequal; a result's canonical form keeps its `absorbed` end;
  - fails: "results equal in everything but `absorbed` are equal" is false, on a concrete pair.

**Files.** `sarif-canon/src/{types,order,canon,u32_atoms,theorems,smoke}.rs`;
`ctadl-query-diff/src/parse.rs` for the literals. Reuses `End`
(`types.rs:68-80`) for the absorbed end, and `order_laws::lex` for the added components, as the
`sink` arm does.

**Tests.** The smoke tests above. Existing, still passing: `cargo test -p sarif-canon`, and
`cargo test -p ctadl-query-diff`, whose `Props` literals (`ctadl-query-diff/src/parse.rs:450`,
`:910`, `:1003`, `:1045`, `:1058`) gain the new fields as `None`.

**Gate.** fmt, clippy, `cargo test --workspace`, `scripts/verus.sh .` (it passes with the admits);
list every `statements: phase 11` admit in the commit message.

**Review.** The user checks the new fields, the definitions and the smoke tests against D5 and P3
before Phase 11 starts.

## Phase 11: `sarif-canon` proofs for an absorbed end (P3)

Depends on: 10.

**What.** Prove what Phase 10 admitted. This phase may add helper definitions and lemmas, proof
blocks and invariants, and replace admitted bodies. It does not change a type, a `spec fn`
definition, a contract or a smoke test of Phase 10. If a statement is false or unprovable, stop
and report; the change is the user's call.

**Files.** `sarif-canon/src/{order,canon,u32_atoms,theorems}.rs`.

**Tests.** `scripts/verus.sh .` with no admit. Existing, still passing: `cargo test -p sarif-canon
-p ctadl-query-diff`.

**Gate.** fmt, clippy, `scripts/verus.sh .`, `cargo test --workspace`; no `statements: phase 11`
comment and no `admit()` or `assume(` is left in `sarif-canon/src/` beyond those at Phase 10's
parent commit; the diff of `types.rs`, `smoke.rs` and every `spec fn` and contract against
Phase 10's commit is empty.

## Phase 12: tests for diff-query on absorbing results (D5, R15)

Depends on: 7, 10.
Kind: red for Phase 13.

**What.** The tests of how `ctadl diff-query` compares absorbing results. No product code
changes. It needs Phase 10's `Props` fields to assert on, and Phase 7's SARIF for the end-to-end
test.

**Files.**
- `ctadl-query-diff/src/tests.rs` — the builders `flow` / `flow_with` (`:31-40`) gain an absorbed
  variant (a `C0007` result of kind `review` with `absorbed`, and optionally `callSitesReached`);
  the red tests.
- `ctadl-query-diff/src/parse.rs` tests — the fixture (`:651-835`) gains a new-style `C0007`
  result beside the old one at `:807-812`; the red test.
- `ctadl-ascent/tests/integration/diff_query.rs` — the red test.

**Tests.** All `#[ignore = "red: phase 13"]`.
- New, `absorbing_connections_by_form` (`ctadl-query-diff/src/tests.rs`): rows for
  `connections_by_form` (`:1730`), table-driven over forms, for the four absorbing forms: a
  connection is the `source` end and `(callee, argument)`, cut down by the form. Separate only
  while red. Fails today: `C0007` results are compared whole, not as connections.
- New, `a_missing_absorbed_end_is_an_error`: the case `missing_end_is_an_error` (`:1271`) will
  gain: a `C0007` result of kind `review` without `absorbed`. Separate only while red. Fails
  today: no error.
- New, `call_sites_reached_differs_only_under_strict`: the case `connections_rest_in_full`
  (`:1327`) will gain: two runs that differ only in `callSitesReached` are equal by default and
  differ under `--strict`. Separate only while red. Fails today under `--strict`: the property
  is dropped, so the runs are equal.
- New, `reads_absorbed_fields` (`ctadl-query-diff/src/parse.rs`): what `reads_kept_fields`
  (`:889`) will also assert of the new fixture result: `absorbed`, its callee and argument, and
  `call_sites_reached`. Separate only while red. Fails today: the fields are `None`.
- New, `absorbing_connections_follow_the_form`
  (`ctadl-ascent/tests/integration/diff_query.rs`): what `connections_follow_the_form` (`:1764`)
  will gain: an absorbing run of `ties.c` (sources only), end to end. Separate only while red.
  Fails today on the comparison's output.
- Existing, still passing unchanged: `cargo test -p ctadl-query-diff`, `diff_query`.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-query-diff -- --ignored` and
`cargo test -p ctadl-ascent --test integration diff_query -- --ignored`: the five red tests fail
on their assertions.

## Phase 13: diff-query compares absorbing results (D5, R15)

Depends on: 11, 12.
Kind: green for Phase 12.

**What.** Under the default mode, `C0007.absorbing-function` results of kind `review` are compared
as connections: the `source` end and the absorption `(callee, argument)`, cut down by the
recorded form, whose right side the query `text` names. `--strict` compares them whole,
`absorbed` and `callSitesReached` included (P3). Old `C0007` results (kind `informational`, with
`taintedFormals`) are compared whole as today.

This phase removes Phase 12's red markers. It may add helpers and tests of its own internals. It
does not weaken, delete or change the expected values of a red test, and it does not change
`sarif-canon`; if a red test or a statement is wrong, stop and report.

**Files.**
- `ctadl-query-diff/src/parse.rs` — `props` (`:448-481`) reads `absorbed` and `callSitesReached`;
  `Form` (`:109-126`) and `query_row` (`:226-269`) read the right side's relation from `text`.
- `ctadl-query-diff/src/driver.rs` — `take_paths` (`:236-272`) also takes `C0007` results of kind
  `review`; a connection's right end is the absorption (`:214`, `:285-333`); the `Mode` doc
  (`:32-50`).
- `ctadl-query-diff/src/render.rs` (`:24`, `:205`), `lib.rs:12-19`, `:54-79` — text that names path
  results.
- `ctadl-ascent/src/main.rs:88-136`, `:174-196` — `ctadl diff-query` help and `--strict`.
- The test files of Phase 12 — fold each "separate only while red" test into the test it names,
  and delete the separate test.

**Tests.**
- Red, from Phase 12: all five — their rows and cases pass, unchanged, in the tests they fold
  into (`connections_by_form`, `missing_end_is_an_error`, `connections_rest_in_full`,
  `reads_kept_fields`, `connections_follow_the_form`).
- Existing, still passing: `cargo test -p sarif-canon -p ctadl-query-diff`, `diff_query`.

**Gate.** fmt, clippy, `cargo test -p sarif-canon -p ctadl-query-diff`,
`cargo test -p ctadl-ascent --test integration diff_query`, `scripts/verus.sh .`,
`cargo test --workspace`; no `red: phase 13` marker is left in the tree.

## Phase 14: docs (R17)

Depends on: 7.

**What.** Document the absorbing form as built, with P1-P4's decisions. Docs cite code by name, not
by spec or plan number.

**Files.**
- `docs/query.md` — the query (`:7-31`, which says the rule is always `C0001`), the contract and its
  table (`:38-89`): the four absorbing forms of R2, R6, R7; reading the output (`:117-171`): the
  `C0007` result, `absorbed`, `callSitesReached`, the closing step; label pairs and diff (`:214-227`).
  Fix its stale formatter citations (`:29`, `:138`, `:151`, `:160`) while there.
- `docs/portcullis.md` — Queries (`:73-156`): the statement (`:75-97`), the table (`:99-106`), the
  error for another relation (`:141-145`), the SARIF paragraph (`:152-155`).
- `docs/spec.md` — F9 (`:80-83`), F12 (`:92-106`), §4.5 (`:249-268`, including the sentence on old
  `C0007` results at `:266-268`).
- `docs/debugging.md` — "Comparing two query outputs" (`:377-649`), its property list (`:439-461`).

**Tests.** None. Check every code reference in the edited sections still resolves.

**Gate.** `cargo test --workspace` (doc tests), and a read-through against the built behaviour.

## Phase 15: acceptance

Depends on: 9, 13, 14.

**What.** Measure on Phase 0's re-indexed real inputs, under the memory guard, two rounds each:
`query(source -> absorbing);`, `query(source -> each absorbing);`,
`query(each source -> each absorbing);`, and the three sink queries of Phase 0.

**Checks.**
- R5: each sink run's SARIF is Phase 0's byte for byte but for times; its search ms, states, wall
  time and peak are within Phase 0's spread.
- R18: an absorbing search's states are at most those of the sink query of the same form
  (`any -> each absorbing` against `any -> each sink`, which D7 found to run to exhaustion). Count
  the side table's size from `sizes()` against the bodiless actuals of D7.
- R19: each `any source` absorbing run's peak within 100x IR; `each -> each absorbing` reported
  against `each -> each sink` and against the budget (AccuWeather's sink run is 1.12x over today),
  with its SARIF size and write time. The SARIF writer holds the document twice before writing it
  (typed results collected at `formatter.rs:1506`, then turned into a JSON value tree by
  `ctadl-import/src/sarif.rs:173` while the typed run is alive), and a path result is 3.3-8.0 KB,
  82% code flow, on the apps' `each -> each` sink SARIF; so measure the peak at format time apart
  from the search's (`[mem cp]` debug lines), on AccuWeather first, then the other inputs (P4).
  If that peak is over 100x IR on any input, stop and report it: streaming the SARIF (Deferred)
  becomes a phase of its own, added to this plan by a `plan:` commit before acceptance goes on.
  Within budget, the writer stays as it is.
- The number of starts given an origin in the by-variable home mode (Phase 5, item 4), against
  the sink query's `shared_vertices`, and the states it adds.
- The absorption counts against D7's second probe (2,614 / 1,587 / 1,630 / 2,048 on the apps, 2 on
  sqlite3), and the `each -> each` result counts (17K-37K).
- `cargo test --workspace`, the whole `cargo xtask regression`, `scripts/verus.sh .`.
- The tree has no `red: phase` or `statements: phase` marker, and no ignored test outside
  `frontends/ctadl-c`.
- The branch's diff against `main` cites no spec or plan number (R*, D*, P*) in code, help text
  or docs.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/models/portcullis/{ast,parse,mod}.rs` | `Target` stub (1); `absorbing` on the right side (3) | 1, 3 |
| `ctadl-ascent/src/models/portcullis/tests.rs` | red tests (1); folded into the tables (3) | 1, 3 |
| `ctadl-index/src/index_engine/mod.rs` | `IndexResult::bodiless_callees` | 2 |
| `ctadl-ascent/src/cli/mod.rs` | uses it for `CTADL0111` (2); fills `bodiless`, diagnostics (7) | 2, 7 |
| `ctadl-ascent/src/query_engine/mod.rs` | `bodiless` field | 4 |
| `ctadl-ascent/src/{index_engine_tests.rs,codegen/flowy.rs,codegen/tests.rs}` | `bodiless` in literals | 4 |
| `ctadl-ascent/src/query_engine/{compact,answer}.rs` | stubs and red tests (4); side table, targets, paths (5) | 4, 5 |
| `ctadl-ascent/src/query_engine/search.rs` | row tags, wildcard hits | 5 |
| `ctadl-ascent/tests/c/absorbing.{c,ctadl}` | new fixture | 6 |
| `ctadl-ascent/tests/integration/{query_contract,common}.rs` | absorbing checks, red tests (6); folded (7) | 6, 7 |
| `ctadl-ascent/src/query_engine/formatter.rs` | `C0007` results, status, notifications | 7 |
| `ctadl-ascent/tests/integration/determinism.rs` | absorbing run | 7 |
| `xtask/src/assertions.rs` | red tests (8); `absorbed` end, `C0007` labels (9) | 8, 9 |
| `nightly/tests/c/absorbing*`, `nightly/tests/java/AbsorbingFlow.java`, `absorbing-flow.*` | new cases | 9 |
| `sarif-canon/src/{types,order,canon,u32_atoms,theorems,smoke}.rs` | `absorbed` in `Props`: statements (10), proofs (11) | 10, 11 |
| `ctadl-query-diff/src/parse.rs` | `Props` literals (10); red test (12); reads `absorbed` (13) | 10, 12, 13 |
| `ctadl-query-diff/src/tests.rs`, `ctadl-ascent/tests/integration/diff_query.rs` | red tests (12); folded (13) | 12, 13 |
| `ctadl-query-diff/src/{driver,render,lib}.rs`, `ctadl-ascent/src/main.rs` | absorbing connections, help | 13 |
| `docs/{query,portcullis,spec,debugging}.md` | docs | 14 |

Not touched: the index engine's rules and saved tables (no new relation, no format bump: the query
reads `external_function`, `summary`, `formal_param` and `call` the index already saves);
`ctadl-ascent/src/query_engine/endpoints.rs` (sinks and sources are matched as today);
`successors_into` (`compact.rs:1150`; absorption is a target test, D8); the sanitizer work, which
`query-sanitizers-design` owns and which will reuse Phase 2's function and Phase 5's side table.

## Acceptance

- `cargo test --workspace`, the whole `cargo xtask regression` and `scripts/verus.sh .` pass, with
  no test this branch ignored, no `todo!()` it added, and no admit Phase 10 added.
- For each red and green pair, the test files' diff from the red phase's commit to the green
  phase's is only removed markers and tests folded into the tables they name, with the same
  inputs and expected values.
- Phase 15's measurements meet R5, R18 and R19 against Phase 0.
- The four absorbing forms pass the contract test against their table; the nightly absorbing
  cases pass in `pcode`, `C:`, `jvm` and `dex`.
- `ctadl diff-query` of two absorbing runs of one index finds no difference, and finds one under
  `--strict` when only `callSitesReached` differs.

## Deferred

- A right side naming both `sink` and `absorbing` (D1 leaves it for later).
- Index-time absorbing summaries (D6 way 4), if `any -> each absorbing` proves slow on some input.
- Writing the SARIF straight from the typed run, with no JSON value tree (`ctadl-import/src/sarif.rs:173`),
  and sharing steps through `run.threadFlowLocations`, if Phase 15 finds the format-time peak of
  `each -> each absorbing` over budget (P4). Both are today's costs, grown by the result count.
- Writing compact SARIF, with no spaces or newlines, by default in an absorbing run: filed as
  its own ticket, `query-compact-sarif-absorbing`.
- diff-query parsing each file into three live copies (`ctadl-query-diff/src/parse.rs:144-150`,
  `:271-312`) and building code flows the default mode discards (`driver.rs:250`).
- Building `taint_edge` (`ctadl-ascent/src/query_engine/search.rs:228-247`) only for
  `--dump-taint-graph`, its one reader.
