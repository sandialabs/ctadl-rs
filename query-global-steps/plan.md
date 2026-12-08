# Global steps: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This plans two changes:
- a move through a global becomes a step of the query's "at least one step" rule;
- the ends of a flow path from or to a global get their `source` and `sink` steps in the code
  flow.

R* and D* numbers are the spec's, and the spec wins where the two disagree, except for a
correction listed in the plan. Each phase builds, passes the gate named in it, and is one commit.
Code, docs and help text never cite the spec's or the plan's numbers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 3, 4, 6 | 1: red step-rule tests. 3: the PHP oracle and the `expected_steps` helper (test infrastructure). 4: red code-flow tests. 6: red PHP superglobal test. Disjoint files. |
| 2 | 2, 5, 7 | 2: green step rule (needs 1). 5: green formatter (needs 4). 7: green PHP superglobals (needs 6). Disjoint files. |
| 3 | 8, 9 | 8: regression cases, the PHP integrity check, and changed expectations (needs 2, 3, 5, 7). 9: docs (needs 2, 5, 7). Disjoint files. |
| 4 | 10 | acceptance measurements against Phase 0 |

**Why this order.**
- The step rule (2) and the code flow (5) both change results, so each gets its own phase, and
  a regression delta has one cause.
- The SARIF step checks need no change. `step_problem` (`xtask/src/assertions.rs:565-597`, and
  its copy at `ctadl-ascent/tests/integration/common.rs:546-580`) does not look at a step's
  location. It already accepts a `source` or `sink` step with `taintVertex` only.
  `codeflow_connects_source_and_sink` looks for a thread with a `source …` and a `sink …`
  step, and returns true when any absorbing result is present
  (`xtask/src/assertions.rs:180-182`). The
  `CTADL0103` check (`common.rs:334-368`) counts results with no `codeFlows`, which is R9a's
  rule.
- Phase 3 has no red/green split. It is test infrastructure, and its tests are its own.
- The regression cases (8) come after every behavior phase, because they fail until all of
  them land.

**Shared files.**
- Phase 2 owns `ctadl-ascent/src/query_engine/answer.rs`, including the test module Phase 1
  writes to.
- Phase 5 owns `ctadl-ascent/tests/integration/step_props.rs` after Phase 4 writes it.
- Phase 8 owns `xtask/src/regression.rs`. Phase 3 owns `xtask/src/assertions.rs` and
  `xtask/src/oracle/mod.rs`.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression [--frontend <f>] [--filter <name>]
    scripts/check-all.sh            # or: nix run .#check-all

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record the "before" for R13, R14, R16, R19 and R20 on the unchanged tree. That is
main 11487c127, the main this branch is rebased onto. Build the release `ctadl` into its own
target dir, so later builds do not replace a binary a run uses. Capture everything to files
outside the repo:

- **Telegram index.** Rebuild it at the baseline into its own store, under `memguard` and a
  hold of `measure.lock`. The qsan-baseline index the spec names predates the index-engine
  changes of #311 and #315. Phase 0 and Phase 10 query this one index.
- **R13.** The wp-admin and WordPress indexes, for `ctadl diff-index` in Phase 10.
- **R14.** The SARIF of `ctadl query` on wp-admin and WordPress (with the PHP query of
  `nightly/tests/php`), and on Telegram (`source -> each sink`), for `ctadl diff-query` in
  Phase 10.
- **R19.** Peak physical footprint and wall time of each of those queries, two runs each
  (Telegram four). Take each run under its own hold of `measure.lock`, `memguard 32` and
  `/usr/bin/time -l`, as in the spec's *Sizes*.
- **R16.** The full `cargo xtask regression` log, as the reference for listing changed
  expectations.

**Gate.** Every file is written, and the numbers are recorded, with the shift from the spec's
*Sizes* (measured on 5eb608713) reported.

## Phase 1: step rule tests (R1, R2)

Depends on: nothing.
Kind: red for Phase 2.

**What.** Tests that pin R1 and R2 at the query engine. No code changes.

**Files.**
- `ctadl-ascent/src/query_engine/answer.rs:917`,
  `a_source_on_a_sink_vertex_reaches_it_only_across_a_call`. This is the table test the new
  rows belong in. Its rows are `(name, facts, [answers; 4])`, built with:
  - `facts_with` (`:741-757`) and `local` (`:597`);
  - `call_arg`, `source` and `sink` (`search.rs:405-470`);
  - the forms in `FORMS`.

**Tests.**
- New, `answer.rs`: `a_source_on_a_global_reaches_it_through_the_global`, marked
  `#[ignore = "red: phase 2"]`.
  - It calls the same helpers and checks its rows the same way as `:917`.
  - It is a separate test only because the table test cannot be half ignored. Phase 2 moves
    its rows into the `:917` table and deletes it.
  - Every row has its source and sink on one global vertex `$g` (home `GLOBAL_FRAME`), except
    the last.

  Rows:
  - A read in `f` (`x = $g`) and a write in another function `h` (`$g = y`, with `y` from `x`
    by a call): reaches, in every form (R1).
  - The same with no call: `x = $g` then `$g = x` in one function: reaches (R1).
  - A frame edge: rows `(GLOBAL_FRAME, $h, e, $g, e)` and `(GLOBAL_FRAME, $g, e, $h, e)`:
    reaches (R1).
  - The endpoint's own-to-homed step and back (a `$g` endpoint in `f`, no rows): does not reach
    (R2).
  - A field source and sink on a local `x` with only `x = $g.q`: does not reach (R2).
- Red check: run
  `cargo test -p ctadl-ascent --lib -- --ignored a_source_on_a_global_reaches_it_through_the_global`.
  It must fail on the first reaching row's assertion (an empty answer), not on a panic in a
  helper. `name` (`answer.rs:725`) panics on a global, so extend it to print a global as `$g`.
- Existing, still passing: all of `cargo test --workspace`.

**Gate.** `cargo test --workspace`; then the red check above, which must fail on its
assertion.

**As built.** The first row (a read and a write joined by a call) already reaches on main: its
`Call` step clears the origin. So it is a control, and the red check fails on the second row,
the first that needs a global step (`a read and a write in one function, with no call:
query(source -> sink);`, left `[]`, right `[("$g", "$g")]`). Rows 4 and 5 (no route) pass on
main. The source and sink of each row are plain only, not also saturating as the summary-loop
row's are. None of the table test's four forms is absorbing, so no absorbing row is added.

## Phase 2: global moves are steps (R1-R4, D1)

Depends on: 1.
Kind: green for Phase 1.

**What.** The step rule changes. This phase removes the red marker from Phase 1's test and
moves its rows into the `:917` table. It does not weaken a row or change an expected value. If
a row is wrong, it stops and reports. Results change: a source and a sink on one global vertex
now reach each other through a read and a write.

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs:1498-1516`, `successors_cut`. Split the forward
  assign's `across` (`:1542`) into two values:
  - `is_summary = (origin != 0 || value) && summary(e.dst)`, which alone decides `Whole`
    (`:1543-1544`);
  - `across = is_summary || (origin != 0 && global(e.dst))`.

  Here `global(t)` is `t.edge() == FlowEdge::Global || self.keys[v as usize].0 == GLOBAL_FRAME`.
  A frame row's ends are both frame keys, so its edge is `Intra`.
- Address (`:1560-1567`) and saturating load (`:1641-1648`) clear the origin with
  `origin != 0 && (summary(..) || global(..))`.
- Deep read (`:1576-1599`), the `deep_by_src` loop: the same split as forward assign. Its
  `across` (`:1583`) becomes `is_summary`, which alone decides `Whole` (`:1584-1589`), and
  `across = is_summary || (origin != 0 && global(e.dst))`.
- Unchanged (R2):
  - load back-flow (`:1615`) and the object hop (`:1628`);
  - the endpoint pushes (`:1484`, `:1523`, `:1526`, `:1658`).

  The `origin != 0 &&` guard comes first, so a node with no origin reads no key. No field is
  added: `keys` and `GLOBAL_FRAME` (`:76`) are already there.
- `compact.rs:1408-1412` and `:1492-1497`: the doc comments say which steps clear the origin.
- `compact.rs:2093-2095`, the oracle: its `across` also holds for a forward step along a row
  with one global end, or along a frame row, a `deep_assign` row included.
  - Add a frame row to `numbering_facts` (`:1845-1891`).
  - Add to `summary_facts` (`:1917-1940`) a `deep_assign` row that reads a global into a
    local of `caller`. `summary_row` (`:1966-1975`) and the oracle's global test read
    `facts.deep_assign` as they read `facts.assign`.
  - At `:2149`, `kept(at(x), (GLOBAL_FRAME, stored))` flips to cleared.
  - `:2152-2155` (own-to-homed) stays kept.
- `ctadl-ascent/src/query_engine/answer.rs:648-669`, `assert_walk`. A step is also across when
  it is from a global vertex to a non-global one, or the reverse, or between two `GLOBAL_FRAME`
  vertices that are not one variable with one path extending the other (an endpoint step).
  Also update `answer.rs:32-40`, the module doc.
- `ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt:47-63`, `GlobalLoop`: `errsink(v, G)`
  becomes `sink(v, G)`. The header comment (`:1-4`) and the function's comment say why.
  - This is an existing expectation that R1 changes, not a red test.
  - `reference_parity.rs` leaves out sinks on their own source's vertex (`:16`), so parity is
    unchanged.

**Tests.**
- Red, from Phase 1: its rows, now in the `:917` table, pass unchanged.
- Extends `a_step_keeps_the_origin_until_a_call_or_a_global_and_makes_a_whole_write` (`compact.rs:1947`):
  - a write into a global and a frame row clear the origin;
  - the deep read off a global clears the origin;
  - a global step onto a value path at a call-argument is not `Whole`;
  - own-to-homed, back-flow and the hop keep the origin.
- Existing:
  - `all_flowy_tests` (`tests/integration/flowy_tests.rs:89`), with the flipped `GlobalLoop`;
  - `query_contract.rs`;
  - the size asserts at `compact.rs:212-213`.
- Regression: `cargo xtask regression` against Phase 0. A line can change only from a newly
  reported path with its source and sink on one global, or from a different route under an
  `any` form. `C0007` (absorbing) results may change too: a route from an absorbed variable
  through a global back to it becomes a target. List each change with its cause in the commit
  message.

**Gate.**
- `cargo fmt --all -- --check`
- `cargo clippy --workspace -- -Dwarnings`
- `cargo test --workspace`
- `cargo xtask regression`
- `git grep -n 'red: phase 2' -- ctadl-ascent` finds nothing.
- The controller diffs `answer.rs`'s tests against Phase 1's commit.

**As built.**
- The table test is renamed
  `a_source_on_a_sink_vertex_reaches_it_only_across_a_call_or_a_global`, since its rows now
  include the global ones; its doc comment takes the red test's.
- `summary_facts` also gets a row passing a global as argument 2 of the call at 10, for the
  check that a global step onto an argument's value path clears the origin but is not `Whole`.
  The hop asserted to keep the origin is the one from that argument back to the global, and the
  one back along the frame row: a store in a function body (`$stored = x`) has no hop from the
  frame's key, only from an endpoint's own key.
- `search.rs`'s `reach_projection` doc and `CompactNode`'s doc say a global step also ends a
  home route; no code in `search.rs` changes.

## Phase 3: the PHP oracle and `expected_steps` (R15, R17)

Depends on: nothing.

**What.** Two changes, neither of which changes `ctadl` output:
- The PHP oracle keeps a flow with no source line.
- A helper checks `expected_steps`. Phase 8 calls it.

**Files.**
- `xtask/src/oracle/mod.rs:199-224`, `reported_flows`: keep a result whose `source` has no
  line, with `source_line: None`. `agree` (`:78-85`) already matches `None`, so it does not
  change.
- `xtask/src/assertions.rs`: a new function `missing_steps(doc, expected) -> Vec<String>`. It
  returns the messages of `expected_steps` that no thread-flow location carries.
  - It is new because no existing helper reads messages against a list.
  - It goes next to `collect_codeflow_start_lines` (`:691-719`), and reads messages as
    `collect_codeflow_sink_functions` (`:602-627`) does.

**Tests.**
- New, in `assertions.rs`'s tests: `missing_steps_names_what_no_step_says`. It is new because
  the helper is new. It uses `flow()` (`:842-890`):
  - a message it has: nothing missing;
  - a message it lacks: that one is missing.
- New, in `oracle/mod.rs`'s tests: `reported_flows_keeps_a_flow_with_no_source_line`. It is
  new because `reported_flows` has no test. It writes `json!` SARIF to a `tempfile`, and checks
  that a result with no source `physicalLocations` gives `Flow { source_line: None, .. }`.
- Existing, still passing: `cargo test -p xtask`.
- Regression: `cargo xtask regression --frontend php`. The oracle may now compare flows it
  skipped before, so list any PHP verdict change.

**Gate.**
- `cargo fmt --all -- --check`
- `cargo clippy --workspace -- -Dwarnings`
- `cargo test --workspace`
- `cargo xtask regression`

**As built.**
- `missing_steps(doc: &Value, expected: &[String]) -> Vec<String>` takes the parsed SARIF and
  matches each message exactly. Phase 8 reads the SARIF and the case's `expected_steps` itself.
  `assertions.rs`'s `read_json` and `read_config` are private, so Phase 8 may need a public
  reader there. Until Phase 8 calls it, the function carries
  `#[cfg_attr(not(test), allow(dead_code))]`, and Phase 8 removes that attribute.
- The oracle test writes its SARIF under `std::env::temp_dir()`, as xtask's other tests do.
  xtask has no `tempfile` dependency.

## Phase 4: code-flow tests (R5-R9a)

Depends on: nothing.
Kind: red for Phase 5.

**What.** Integration tests of a global endpoint's steps, on Flowy programs written inline. No
code changes. No `.tnt` file is added: every `tests/tnt` file is also a program of the parity
corpus (`step_props.rs:425-428`).

**Files.**
- `ctadl-ascent/tests/integration/step_props.rs`. It reuses:
  - `query_tnt` (`:23`), `path_results` (`:41`), `steps` (`:55`);
  - `message` (`:85`), `line` (`:89`), `props` (`:95`);
  - the inline-program pattern of `a_path_with_no_location_is_reported` (`:430`).

**Tests.** Each is new, marked `#[ignore = "red: phase 5"]`. Together they are D4's formatter
tests. No existing test writes an endpoint step for a global.
- `a_global_source_opens_where_it_is_read`. A source on global `g`. `take` reads
  `y = g.deref` and passes `y` to `sink`. The code flow opens with
  `source $g.deref in take`, which:
  - has `kinds` `["taint"]` and `taintVertex` only;
  - has a logical location and no physical location (R5, R7);
  - is followed by the `sink` step.
- `a_global_sink_closes_where_it_is_written`. A source in `put`, written to `g`, with a sink on
  `g`. The code flow closes with `sink $g.deref in put`, shaped as above (R6).
- `a_global_endpoint_step_at_a_call_is_at_the_call`. The global is passed as an actual to a
  call the path does not enter: a call whose effect is a model, as
  `ctadl-ascent/tests/tnt/shared_vertex_summary.tnt` does with its `.models.ctadl`. The read
  happens at the call. The `source` step is at the
  call's line, and that call has no `call` step (R7).
- `a_path_of_lineless_steps_has_a_code_flow` (R9a). Take the first test's flow. It has a code
  flow, its primary location is the sink's call, and `CTADL0103` does not count it. Fold this
  into the first test if the program is the same; it is a separate entry here only so the
  check is named.
- Red check: `cargo test -p ctadl-ascent --test integration -- --ignored step_props::`. Each
  test fails on its first assertion about an endpoint step (the step is absent).
- Existing, still passing: every `step_props` test. Phase 5 changes
  `a_path_with_no_location_is_reported` (`:430`), as R9a requires.

**Gate.** `cargo test --workspace`; then the red check above, which must fail on its
assertions.

**As built.** The controller corrected the program of
`a_global_sink_closes_where_it_is_written` in Phase 5. The original, a source on `put`'s formal
at its call in `main`, crossed `put` by its summary at that call, so its put-in step was at the
call, not in `put`. Its source is now the return of a modeled `src()` called in `put`, copied to
a local and written to `g`; its assertions are unchanged.

## Phase 5: global endpoints get their steps (R5-R10, D2)

Depends on: 4.
Kind: green for Phase 4.

**What.** The formatter writes a global source's `source` step at its take-out step and a
global sink's `sink` step at its put-in step. It also writes a code flow for any path with a
step. This phase removes Phase 4's markers and does not change those tests. If one is wrong, it
stops and reports. Every flow path from or to a global gains a step. The ends of path results
and of `C0003`/`C0004` results do not change (R10).

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs`, before the step walk at `:2720`. Find the
  take-out and put-in steps as D2 says, from `nodes` (`:2565`) with `FlowVariable::is_global`
  (`ctadl-index/src/facts.rs:1399-1405`). Do this only when the path's sources (or sinks) are
  on a global, which is `sources[0].vertex.0.is_global()`.
- In the walk, at the take-out step or the put-in step:
  - **The function end is a call argument** (`call_arg_site`, `:2487-2491`). Call
    `push_site_step` (`:2592-2673`) with `endpoint = true`, kinds `["taint"]`, the word
    `source` or `sink`, `StepCallee::Endpoint`, and the global end's vertex. The landing step
    at that call argument (`:2763-2798`) is not written. For a put-in step, that landing step
    is the previous iteration's, so decide before the walk which call-argument vertex to skip.
  - **Otherwise.** Use a new writer, `push_function_step`. It writes a location with the
    message and the function's logical location, and resets `last_loc_id` (D2).
    - It is new because `push_site_step` cannot write a location with no site.
    - The function's logical location is
      `named_logical_location(sarif_data, <function name>, "member")` (`:3200-3221`), which
      `endpoint_logical_location` (its function arm `:3184-3192`, the call at `:3196`) and
      `absorbed_end` (`:3344`) already call. No helper is extracted. It interns as now, in
      `sarif_data.global_logical_locations_map`.
- `formatter.rs:2820-2829` and `:3001-3030`:
  - A code flow is written when any step is written.
  - Its primary location is the last located step's, else the sink's logical location.
  - `path_stats.without_code_flow` counts paths with no step (R9a).
- `formatter.rs:2680-2697` and `:2801-2818` (call-site endpoints): unchanged.
- Absorbing paths are left alone. The formatter skips them before building a code flow
  (`:2561-2564`), and the primary-location match has a `(Some((_, end)), _)` arm (`:3000`).
  This phase's changes go in the `(None, _)` arms (`:3001-3030`).
- `ctadl-ascent/tests/integration/step_props.rs:430`, `a_path_with_no_location_is_reported`.
  It keeps its point: a path with no step is reported by name and counted by `CTADL0103`. Its
  program is now a source and a sink on two globals joined by a frame edge, so no function
  takes the taint out. If that program gives no such path, use two locals of one function
  joined by a copy instead.

**Tests.**
- Red, from Phase 4: all pass unchanged.
- Changed, as above: `a_path_with_no_location_is_reported`.
- Existing:
  - every integration query, which `common::query` checks with `step_properties_problem` and
    `label_properties_problem`;
  - `summarized_step_into_global` (`:165`), unchanged: its source and sink are at call sites;
  - `diff_query.rs` and `multi_import_sarif.rs`.
- Regression: `cargo xtask regression` against Phase 0. Expected deltas, each listed with its
  cause:
  - **Lua and C.** A `source` step at a call adds a code-flow line, read by
    `collect_codeflow_start_lines`.
  - **CIL.** `collect_codeflow_sink_functions` (`xtask/src/assertions.rs:602-627`) reads only
    threads with a `source` step. It now sees flows from static-field sources, which can trip
    an `unexpected_sinks`.

**Gate.**
- `cargo fmt --all -- --check`
- `cargo clippy --workspace -- -Dwarnings`
- `cargo test --workspace`
- `cargo xtask regression`
- `git grep -n 'red: phase 5' -- ctadl-ascent` finds nothing.
- The controller diffs `step_props.rs` against Phase 4's commit. Only
  `a_path_with_no_location_is_reported` and the removed markers change.

**As built.**
- At a call, the endpoint step's message names the call's callee (the first of its
  `site_callees`, else the call argument's own function), as a call-site source or sink step
  and a summarized `call` step are named: `source $g.deref in get` in the at-a-call test.
- A global endpoint's step at a call is not deduplicated against the step before it: the
  location key is reset before it is written. The step before can be at the same call (the
  other end's call-site step, or a return from the call), and the code flow needs both ends.
  New test `a_global_sink_written_at_the_source_call_keeps_both_steps` (the original program of
  `a_global_sink_closes_where_it_is_written`) pins it. Call-site endpoints are deduplicated as
  before.
- `a_path_with_no_location_is_reported` uses the frame-edge program; a global sink has no
  `sinkFunctions`, so it checks the `sink` property's `taintVertex` instead.
- The `CTADL0103` text says no step "resolves to a location", not "a source location".

## Phase 6: PHP superglobal declaration test (R12)

Depends on: nothing.
Kind: red for Phase 7.

**What.** A front-end test of where PHP declares its globals. No code changes.

**Files.**
- `frontends/ctadl-php/src/tests.rs`. It reuses `import_str` (`:3`), and reads
  `info.program.globals` as `ir` (`:40`) does.

**Tests.**
- New, `tests.rs`: `a_superglobal_has_no_declaration_span`, marked
  `#[ignore = "red: phase 7"]`. It is new because no test reads a global's span. The input is
  `<?php function f() { $a = $_GET['a']; global $x; static $s = 0; echo $a; }`:
  - `_GET` and `GLOBALS` have no span;
  - `f::static` has one, at its `static` declaration.
- Red check: `cargo test -p ctadl-php -- --ignored a_superglobal_has_no_declaration_span` fails
  on the `_GET` span assertion.

**Gate.** `cargo test --workspace`; then the red check above.

## Phase 7: PHP superglobals have no declaration (R12, D3)

Depends on: 6.
Kind: green for Phase 6.

**What.** `global_ref` declares `$GLOBALS` and the superglobals with no span.
- It decides by name inside `global_ref`, so a static access like `_GET::$x` (`:1950`) cannot
  declare one with a span first.
- Results change:
  - A path result's `source` on a superglobal has a logical location only, and so does its
    `C0003` result.
  - Span ids after the first superglobal use are renumbered.

  `ctadl diff-index` drops both of these (`ctadl-index-diff/src/table.rs:257-262`).

**Files.**
- `frontends/ctadl-php/src/lib.rs:1395-1402`, `global_ref`: `None` for `GLOBALS` (`:136`) and
  for the names `is_superglobal` (`:138-144`) accepts. Other globals keep
  `Some(self.span(node).span_id)`.
- `frontends/ctadl-php/src/lib.rs:39-49`: the crate doc says a superglobal has no declaration.

**Tests.**
- Red, from Phase 6: passes with its marker removed.
- Existing: `regression_cases_lower_and_verify` (`tests.rs:12`) and every PHP test.
- `cargo xtask regression --frontend php`. With Phase 3, the oracle keeps these flows and
  compares them on their sink line. Their `expected_lines` are sink lines and do not change.

**Gate.**
- `cargo fmt --all -- --check`
- `cargo clippy --workspace -- -Dwarnings`
- `cargo test --workspace`
- `cargo xtask regression --frontend php`
- `git grep -n 'red: phase 7' -- frontends` finds nothing.

## Phase 8: regression cases and PHP code-flow integrity (R16, R17)

Depends on: 2, 3, 5, 7.

**What.** The PHP runner checks code-flow integrity. The runners check `expected_steps`. The
three reproductions become cases.

**Files.**
- `xtask/src/regression.rs:1666-1736`, `run_php`: call `codeflow_connects_source_and_sink` for
  a case with expected lines, as `run_lua` does (`:1609-1612`).
- `regression.rs`: `run_php`, `run_lua` (`:1582-1651`) and `run_c` (`:2739-2823`) read
  `expected_steps` and fail on `missing_steps` (Phase 3). `run_pcode` does not (R17).
- New cases. Each copies an existing case's shape, and is new because no existing global case
  has a global source whose step is asserted:
  - **PHP**, `nightly/tests/php/global-source-step.php` with `-query.json` and
    `-query.ctadl`, from `simple.php`'s.
    - The program: `$a = $_GET['a']` in `f`, echoed; `$b = $_GET['b']` in `g`, returned to
      `echo g()`.
    - `expected_steps` holds the two `source` steps, in `f` and in `g`.
  - **C**, `nightly/tests/c/global-source-step.c` with `-query.json` and `-query.ctadl`, from
    `globalflow`'s.
    - The program: `char *secret;`, read in `get()` and returned to `sink(x)`, with a source
      on `secret`.
    - `expected_steps` holds the `source` step in `get`.
  - **Lua**, `nightly/tests/lua/global-source-step.lua` with `-query.json` and `-query.ctadl`,
    from `direct-flow`'s.
    - The program: `local y = secret` in `f`, returned to `print`, with a source on `secret`.
    - `expected_steps` holds the `source` step in `f`.
- List every `expected_lines` or `unexpected_lines` under `nightly/tests` that changes, with
  its cause (R16). Compare against Phase 0's log.

**Tests.**
- Each new case passes with this branch's `ctadl`.
- With Phase 0's build (main), each new case fails: run
  `cargo xtask regression --filter global-source-step` (R17).
- Every PHP case passes the integrity check. It is weaker for a case with absorbing results:
  any absorbing result passes it (`xtask/src/assertions.rs:180-182`). None of the new cases is
  absorbing.

**Gate.**
- `cargo fmt --all -- --check`
- `cargo clippy --workspace -- -Dwarnings`
- `cargo test --workspace`
- `cargo xtask regression`

**As built.**
- `assertions::check_expected_steps(config, sarif)` reads the optional key and calls
  `missing_steps`; the three runners call it.
- The C case's `.c` is also the Pcode case `global-source-step`, which shares its config and
  model, and Ghidra names `secret` as its import's memory at an address. So the model has a
  second source, `G::self[1048640].deref` of the global whose name ends in `::ram` (0x100040,
  where Ghidra loads the object's `.bss`). It matches nothing in the C case, and the first
  matches nothing in the Pcode case. The Pcode case passes on this branch and fails on main (no
  code flow connects the source to the sink), though it does not check `expected_steps`.
- The Lua case's source is `G::self.secret` of `_ENV`, the global `secret`, not all of `_ENV`
  as the reproduction's was. Its step reads `source $_ENV.secret in global-source-step.f`.
- `nightly/README.md` documents `expected_steps`.

## Phase 9: documents (R18)

Depends on: 2, 5, 7.

**What.** The docs say what Phases 2, 5 and 7 built. Docs and help text cite no spec or plan
numbers.

**Files.**
- `docs/query.md`:
  - `:65-74`, the definition of a step: add a read or write of a global by a function, and a
    flow between two globals. Keep "and no sanitized step" (`:65`).
  - `:115-122`: drop the exception for a summary's effect on a global. Keep the one for the
    Android model of intent extras, which R18 does not drop.
  - `:451-458`: the origin is cleared by these steps too.
  - `:312`: when a path has a code flow.
  - `:462-472`, the absorbing searches: home lasts until a step across a call or a global
    step (`:469-470`); its citation of `compact.rs:355-370` becomes `:357-380`.
- `docs/debugging.md`:
  - `:491-504` and `:506-516`:
    - a global source's code flow opens with a `source` step where a function first takes
      the taint out, and a global sink's closes likewise;
    - that step has a line only at a call;
    - other moves through globals write no step;
    - when `CTADL0103` counts a path.
  - `:402-407`: a PHP superglobal endpoint has only a logical location.
- `docs/flowy.md:460-463` (F13): a loop through a global is a flow path.
- `docs/frontends.md:42`: the PHP superglobals are the exception to "every global carries its
  location".
- `docs/php.md:70-73`: the oracle compares a flow with no source line on its sink.

**Gate.** `cargo test --workspace` (doc tests). Also, `git diff` of `docs/` against the previous
phase adds no `R<n>`, `D<n>` or `P<n>` citation.

**As built.**
- Also changed, for the same rule: `docs/query.md`'s `APaths`, cost and `taintVertices`
  paragraphs; `docs/portcullis.md` (an absorption is reached across a call or through a
  global); `docs/spec.md`'s code-flow summary. `docs/php.md`'s pass list gains the code-flow
  integrity check and `expected_steps`, linking to `nightly/README.md`.
- The other drifted citations in the touched `query.md` bullets (the searches, the absorbing
  searches, the code-flow paragraph) are re-cited too.

## Phase 10: acceptance measurements (R13, R14, R19, R20)

Depends on: 0, 2, 5, 7, 8, 9.

**What.** No code change. Measure as in Phase 0, with this branch's release build, and capture
the output outside the repo. Telegram's queries run on Phase 0's Telegram index.
- **R13.** `ctadl diff-index` of the wp-admin and WordPress indexes against Phase 0's reports no
  difference. The index format is still version 8.
- **R14.** `ctadl diff-query` of each SARIF against Phase 0's:
  - default mode reports no difference in result ends;
  - `--strict` lists step differences that are only the new endpoint steps and the `call`
    steps they replace.
- **R19.** Peak footprint is within 2% of Phase 0's, and wall time within 5%, measured as
  Phase 0 measured them (Telegram over four runs). Every run stays under 100x the input's IR
  bytes.
- **R20.** On wp-admin and WordPress, count the flow paths whose `source` or `sink` step has no
  line. Report the counts to the user with a suggestion on the spec's *Deferred*.

**Gate.** `scripts/check-all.sh` passes, and each threshold above holds. Add an "As built"
note with the numbers.

**As built.** Measured at f7e3fad1a with an unlocked Ghidra job running. The output is in
`phase10/SUMMARY.md` next to Phase 0's.
- **R13.** `diff-index` reports IDENTICAL for wp-admin and WordPress. The format is still
  version 8.
- **R14, default.** Telegram is IDENTICAL. wp-admin and WordPress differ only in the
  superglobal ends' `physicalLocations`, the planned R12 change, which `diff-index` cannot
  drop. The same diff against Phase 0's SARIF with those locations removed is IDENTICAL.
- **R14, `--strict`.** Every changed code flow differs only at its source end:
  - wp-admin: 220 add a lineless `source` step and 5 replace the `call` step at the same
    location;
  - WordPress: 1617 and 493;
  - Telegram: IDENTICAL, since it has no global endpoint.
- **R19.** Base and branch ran interleaved, 5+5 for each PHP input and 4+4 for Telegram.
  - Medians, branch/base: wall +0.0%, +0.2%, -0.5%; peak +0.9%, -0.2%, -2.0%
    (wp-admin, WordPress, Telegram).
  - Mins: wall +3.2%, +3.9%, -1.6%; peak +2.4%, -0.0%, -0.9%.
  - The one miss, wp-admin's peak on mins, is inside each binary's own peak spread
    (3.3-5.4%).
  - No run went over 0.43x its budget.
- **R20.** Lineless `source` steps: wp-admin 220 of 225 paths, in 24 functions; WordPress
  1617 of 2110, in 65 functions. There are no lineless `sink` steps.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/compact.rs` | forward global, deep-read and frame pushes clear the origin; oracle; docs | 2 |
| `ctadl-ascent/src/query_engine/answer.rs` | red test (1); `assert_walk`, module doc, rows moved into the table (2) | 1, 2 |
| `ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt` | `GlobalLoop` reaches | 2 |
| `ctadl-ascent/src/query_engine/formatter.rs` | endpoint steps for global endpoints, code flow when any step | 5 |
| `ctadl-ascent/tests/integration/step_props.rs` | red tests (4); one test's program changed (5) | 4, 5 |
| `xtask/src/assertions.rs` | `missing_steps` | 3 |
| `xtask/src/oracle/mod.rs` | `reported_flows` keeps flows with no source line | 3 |
| `frontends/ctadl-php/src/tests.rs` | red test | 6 |
| `frontends/ctadl-php/src/lib.rs` | superglobals have no span | 7 |
| `xtask/src/regression.rs` | PHP integrity check; `expected_steps` | 8 |
| `nightly/tests/{php,c,lua}/global-source-step*` | new cases | 8 |
| `docs/{query,debugging,flowy,frontends,php}.md` | docs | 9 |

Not touched:
- The index engine (`ctadl-index/src/index_engine/`), its tables, and the index format
  (version 8). Also `ctadl-index-diff`.
- `ctadl-query-diff` and `sarif-canon`, which already read a step with only a logical
  location.
- The step checks: `step_problem` and `codeflow_connects_source_and_sink` in
  `xtask/src/assertions.rs`, and their copies in `ctadl-ascent/tests/integration/common.rs`.
- `ctadl-ascent/src/query_engine/search.rs`: `state_after` and `SearchState` are unchanged.
- Every front end but PHP, and the import format.
- `docs/spec.md` and `docs/ir.md`. R18 no longer names them, because the middle of a flow path
  is unchanged.

## Acceptance

- `scripts/check-all.sh` passes on the last commit.
- Phase 10's thresholds hold:
  - R13: no index difference;
  - R14: no difference in result ends;
  - R19: footprint within 2% and wall time within 5%;
  - R20: counts reported.
- R17's cases fail on main and pass here (Phase 8).
- `git grep -n 'red: phase' -- ctadl-ascent frontends xtask` finds nothing.
- `git grep -n 'errsink(v, G)' -- ctadl-ascent/tests/tnt/shared_vertex_no_route.tnt` finds
  nothing.
- `git grep -n "summary's effect on a global" -- docs` finds nothing.

## Next step

The prompt that starts the implementation:

> Read @intent.md @spec.md and @plan.md and implement the plan. Keep yourself as the
> controller. Fan out an agent for each phase, wave by wave: wave 0 is phase 0; wave 1 is
> phases 1, 3, 4 and 6; wave 2 is phases 2, 5 and 7; wave 3 is phases 8 and 9; wave 4 is
> phase 10. The phases in one wave run in parallel. After each phase, verify it did what the
> phase says and its gate passes. A green phase (2, 5, 7) goes to a fresh agent, not the one
> that wrote its red phase (1, 4, 6). It must not change the red tests, and if it thinks one
> is wrong, it stops and reports. Commit as you work, and add an "As built" note to a phase
> wherever the implementation departs from it.
