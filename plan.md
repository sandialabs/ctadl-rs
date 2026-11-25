# Explicit queries in Portcullis: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec into phases. R* and D*
numbers are the spec's, and the spec wins where the two disagree, except for the corrections
listed below. Each phase builds, passes the gate named in it, and is one commit.

Code, messages, help text and the documents of `docs/` never cite R*, D*, P* or phase numbers
(R35).

## Corrections to the spec

Each is what this plan assumes until it is settled with the user.

- P1. **There are no run properties today.** D6 says "run properties gain `query`". The only
  property bag is at the log level (`ctadl-ascent/src/query_engine/formatter.rs:2091-2100`,
  written by `ctadl-import/src/sarif.rs:187-192`); the `Run` has none
  (`formatter.rs:2118-2131`). Assumed: the run gets a property bag of its own,
  `runs[0].properties.query`, and the log-level bag is unchanged.
- P2. **`QueryResult.taint` has readers D5 does not name.** `C0003`/`C0004` list endpoints
  from its seed rows (`formatter.rs:2571-2587`), `--dump-taint-graph` colours cones from it
  (`ctadl-ascent/src/cli/mod.rs:1303`), and `cli::query` runs the Flowy check on it in every
  profile (`cli/mod.rs:1149-1154`), though D5 says a profile computes the query or the reach
  projection, never both. Assumed:
  - `taint` stays. In `machine` it is the reach projection. In a profile that reports paths
    it is one seed row per matched endpoint, plus at most one forward-tagged and one
    backward-tagged row per distinct state on a reported path, which is all the dot dump
    reads (`cli/mod.rs:1316-1331`). It is bounded by the graph, not by the number of paths.
    `C0003`/`C0004` and the dot dump then read it unchanged; results are credited from
    `paths`, not from these rows.
  - The Flowy check leaves `cli::query`. Its counts are discarded there today, and under a
    one-path query its warnings would be false. `flowy_tests` keeps checking fixtures.
  - `--dump-taint-graph` in `machine` draws cones and no edges, since no path is found.
- P3. **Path profiles read the reach projection for source spans.** `find_source_ids` loads
  the span of every tainted instruction (`formatter.rs:1859`, seeding `needed_spans` at
  `formatter.rs:2684`), and the pairing span is the primary location. Assumed: in a profile
  that reports paths, spans are loaded for the sites of the reported paths and of the matched
  endpoints only (the second load at `formatter.rs:2747-2769` already does this), and the
  locator of D4 is a new type the formatter owns, with a synchronous "does this site
  resolve". It answers for the paths a first run found with a load filtered to their sites,
  as today's loads are filtered (`formatter.rs:3743-3769`). Only a second run loads every
  resolving site, as `(function, instruction)` keys and nothing else. A site resolves when
  the joins the formatter makes keep it; a source file that will not open stays the hard
  error it is today (`docs/spec.md:291-292`).
- P4. **`debug` becomes `human`.** The only things `debug` adds are `C0002` and the ids on it,
  `fileSpanId`, `import`, `funcId`, `insnId` (`formatter.rs:3125-3136`). R27 removes `C0002`
  from `debug`, and `machine`'s `C0002` has no ids. Three tests read those ids
  (`ctadl-ascent/tests/integration/diff_query.rs:853`, `:894`,
  `ctadl-ascent/tests/integration/multi_import_sarif.rs:198`). Assumed: in `debug`, each
  `C0003` and `C0004` result that has a call site carries the four ids, and the three tests
  read them there.
- P5. **`machine` and the model check answer no query.** R23 says `machine` answers none; R24
  says the run states the query it answered; D6 gives no profile condition. Assumed: a
  `machine` run and a model-check run write no `query` property and no notification for a
  side that selects nothing. Two `machine` files then never differ by query.
- P6. **`taintVertices` has no key under D6.** Today it is `{label: [vertex]}` from the reach
  projection (`formatter.rs:3217-3226`). Assumed: each label of the result's `taintLabels`
  keys the path's vertices at the primary location; the property is absent when the result
  has no code flow.
- P7. **The reach projection is per kind, not per source.** D8 checks `each -> each` against
  "per-source reach from the reach projection", but the projection runs one search per kind
  and credits a state to the first source that reaches it
  (`ctadl-ascent/src/query_engine/search.rs:695-724`). Assumed: the contract fixtures give
  every source its own kind, so reach per kind is reach per source there, and the Flowy
  fixtures among them are also checked against the reference evaluator that
  `reference_parity.rs` uses.
- P8. **The Flowy check's query is in code.** `check_with_config` calls the engine directly
  with no model file (`ctadl-ascent/src/codegen/flowy.rs:435`), so R32's "written query" is a
  `QuerySpec` built in code there. The test language is per label (`flowy.rs:214-228`): the
  check keeps a path only when an endpoint on its start node and one on its sink vertex share
  a label.
- P9. **The template's query.** R30 says the `init-model` template shows a `query`. A live one
  contradicts the advice to keep the query in its own file and collides with any other query
  file (R13). Assumed: the template shows it commented out, with one line saying what runs
  without it.
- P10. **`CTADL0103`.** Its id is `CTADL0103.path-dropped-no-location`
  (`formatter.rs:204`) and its property is `droppedPaths`. Assumed: the id stays, so
  consumers keep matching; the text changes as D6 says; the property becomes
  `pathsWithoutCodeFlow`. The new notification of R25 is `CTADL0013.query-side-selects-nothing`
  (no `CTADL0013` exists; ids from `CTADL0104` on are the index's, `formatter.rs:187-188`).
- P11. **Editor grammar gate.** No tree-sitter test exists and `tree-sitter` is not in the
  dev shell. The Zed extension pins a pushed `rev`
  (`ctadl-ascent/zed-portcullis/extension.toml:14`). Assumed: the phase regenerates the
  checked-in parser with `nix shell nixpkgs#tree-sitter`, its gate is the README's manual
  parse of every model file, and the `rev` bump is left for after the branch is pushed.
- P13. **Searches that share what is dead.** D4 says searches share no state, and gives
  `each` forms `O(|S| · E)`. `|S|` counts call sites times field paths
  (`ctadl-index/src/facts/query_endpoint.rs:96-125`,
  `ctadl-ascent/src/query_engine/endpoints.rs:251-275`), most sources reach no sink, and each
  of those explores everything it reaches; today there is one search per kind
  (`search.rs:691`). Assumed: the searches of one `each` query share one set, the states of
  every earlier search that ran to its end and found no target. A later search does not
  enter them. No target is reachable from such a state, so the answer and the path chosen
  are the same, and the set is bounded by `V`. Also assumed: no second run is made when no
  site of the project resolves at all.
- P12. **Nightly and CIL query.** D8 leaves the query of the nightly cases open. Every case
  has one source kind and one sink kind and asserts over lines of several sinks. Assumed:
  `source -> each sink` everywhere: one line appended to each case's model (and to the shared
  `nightly/tests/c/query.ctadl`), and the CIL generator writes it. A CIL
  `<name>-query.ctadl` must then hold no query; none exists today.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2, 3, 4, 5 | language, graph stop, `diff-query` row, editor grammars, profiles; disjoint files |
| 2 | 6, 7 | 6 carries the query from files to the engine, unused; 7 answers a query, uncalled |
| 3 | 8, 9 | tests and nightly models state their query, while it still changes nothing |
| 4 | 10 | the switch: the engine answers the query and the formatter writes its answer |
| 5 | 11, 12 | 11 records the query in the SARIF; 12 is the contract tests |
| 6 | 13 | the default becomes `source -> sink` |
| 7 | 14 | documents, template, `goal.md` |

The order puts everything additive first. Phase 6 makes a written query legal and visible to
the engine before the engine reads it, so phases 8 and 9 can state queries in every test while
results are still today's. Phase 10 is then the one commit where results change, and it runs
with a temporary default of `each source -> each sink`, the nearest to today's output. A
failure in phase 10 is the engine, the formatter or a wrong form in a stated query; a failure
in phase 13, where only the default changes, is a test that states no query. Phase 5 is split
out because it changes output for a reason of its own.

Shared files between parallel phases:

- `ctadl-ascent/src/query_engine/mod.rs`: phase 6 owns it; phase 7 adds one `mod` line.
- `ctadl-ascent/tests/integration/main.rs`: phase 12 adds one `mod` line; phase 11 does not
  touch it.
- `ctadl-ascent/src/query_engine/formatter.rs`: phase 5 in wave 1, phase 10 in wave 4,
  phase 11 in wave 5. Phase 12 does not touch it.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression --frontend lua,c

The first three are the per-commit gate (`.github/workflows/test.yml:39-45`); "the gate" below
means all three. The fourth needs no external toolchain. `cargo xtask regression` with no
flag, and `scripts/verus.sh .`, are run at acceptance in the Nix dev shell. Before building,
check that no test run is using the target directory.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record the unchanged tree, in files outside the repo:

- the pass and fail lists of `cargo test --workspace` and of
  `cargo xtask regression --frontend lua,c`;
- for `tests/c/ties.c`, `labels.c`, `callsmear.c`, `pointers.c` with their JSON models, the
  human-profile SARIF, and from each the number of `C0001` `fail` results and their
  `sourceFunctions`, `sinkFunctions`, `taintLabels`, `sinkLabels`;
- wall time and peak physical footprint of `ctadl query` on the largest regression index the
  `c` front end writes, in the `human` and `machine` profiles, three runs each.

**Gate.** Both commands pass. Nothing is committed.

## Phase 1: the `query` statement (R1-R7, R13-R14, R19-R20, D1, D2)

Depends on: nothing.

**What.** The language parses `query`, the AST holds it, and a model set can say which query
a run answers. Nothing reads the answer yet, so no behavior changes except that
`ctadl index` counts queries among what it ignores.

**Files.**
- `ctadl-ascent/src/models/portcullis/parse.rs:167-172`: `program` yields statements. A
  query is accepted as a head-shaped alternative inside the head list
  (`parse.rs:178-181`), not only at the start of a statement, so that
  `source(F::return), query(...);`, `F::query(...)` and `query(...) :- ...;` reach the
  builder and get R5's message. `query` is matched as the word followed by `(`; it is not
  added to `out_rel` (`parse.rs:184-190`). Its arguments reuse `rel_arg`, `attr_op` and `rhs`
  (`parse.rs:280-297`) so that a wrong operator, a variable, `_` or a positional term parses
  and is rejected by the builder. The quantifier needs a lookahead,
  `(("each" / "any") !name_char() _ &lname())?`, or `query(each -> sink)` is a bare syntax
  error instead of R3's.
- `parse.rs:25-59`: `parse_program` builds queries beside rules. A query takes part in the
  overflow drain of `rule_stmt` (`parse.rs:363-392`) in file order. `Rule.index` stays the
  position among rules.
- `parse.rs:998-1018` `cmp_op`, reused for a side's operators; `Builder::error`
  (`parse.rs:356-361`), reused for every error.
- `ctadl-ascent/src/models/portcullis/ast.rs:41-45`: `Program.queries`, and `Query`, `Side`,
  `KindConstraint` as D1 gives them. `Query::canonical_text()` writes strings with
  `migrate::quote` (`ctadl-ascent/src/models/portcullis/migrate.rs:1651`), not `Literal`'s
  `Display`, which does not round-trip. `Side::selects(&str) -> bool` evaluates the
  constraints on a kind. Fix the doc of `Rule.index` (`ast.rs:50-51`).
- `ctadl-ascent/src/models/portcullis/mod.rs:430-483`: `PortcullisModelSet::queries()`, and
  `query_spec() -> Result<QuerySpec, Error>`: none gives `QuerySpec::default_query()`, one
  gives it, more is R13's error naming both as `path:line:col`. `QuerySpec` (name, canonical
  text, two sides) is defined here, new because nothing holds a resolved query.
  `default_query()` is the one place the default is written.
- `mod.rs:756-795`: `phase_warning` counts queries for `Phase::Index` before its early
  return, and its text names `query` statements. `ctadl-ascent/src/cli/mod.rs:223-250`
  passes the count if `PortcullisReport` cannot see the files.

**Tests.**
- *Extends* `parses_example_rules`
  (`ctadl-ascent/src/models/portcullis/tests.rs:35`): the five examples of `intent.md` load,
  with the expected `each`, constraints and `name`.
- *New* `a_query_has_one_canonical_text`, same file: no existing test renders AST back to
  text. `any` left out, set members sorted, `name` left out, text parses back to the same
  query.
- *New* table test `a_malformed_query_is_named`, same file, using `check_err`
  (`tests.rs:16`): one row per error of R3, R4, R5 with a substring of the message and the
  span start. New because the existing error tests are one function per message.
- *Extends* `an_out_of_range_integer_literal_is_an_error` (`tests.rs:132`): an overflowing
  literal inside a trailing query is reported.
- *New* `words_of_a_query_stay_names`, same file (R6): `fun(F, name = "x")`, a variable-free
  rule using `each`, `any` and `query` as attribute values and local names loads as today.
- *Extends* `each_phase_keeps_its_own_heads_and_counts_the_rest`
  (`ctadl-ascent/tests/portcullis.rs:614`): a file with a query; Index counts it, rule
  numbers do not move (R20), and `phase_warning` is `Some` for a file holding only a query.
- *New* `one_query_per_set`, `ctadl-ascent/tests/portcullis.rs`: none, one, two in one file,
  two across files, two identical. New because no test builds a set for a cross-file error
  outside the model check.
- *Extends* `no_shipped_default_declares_an_endpoint`
  (`ctadl-ascent/tests/integration/default_models.rs:472`): no default holds a query.
- *Extends* `a_migrated_file_names_generators_not_rules` (`tests.rs:1665`): a migrated JSON
  file has no query (R7).
- Existing, unchanged: every other test of the workspace.

**Gate.** The gate.

## Phase 2: a search that can stop (D4)

Depends on: nothing.

**What.** `find_annotated_paths_from_set` gains a stop condition. The one caller passes
"never", so nothing changes.

**Files.**
- `ctadl-ir/src/graph/mod.rs:317-384`: `is_target` becomes an `FnMut` returning whether the
  state is a target and whether to stop; the search returns as soon as it is told to, with
  the states found so far. `LazyAnnotation::start` (`graph/mod.rs:250`) is unchanged.
- `ctadl-ascent/src/query_engine/search.rs:711-713`: the caller, adapted.

**Tests.**
- *Extends* `find_annotated_paths_from_set_shares_visited_and_finds_all_targets`
  (`ctadl-ir/src/graph/tests.rs:345`): stopping at the first target returns target `3` only
  and fewer than 6 states; stopping when both targets are seen returns `[3, 4]`.
- Existing, unchanged: `..._revisits_node_under_new_annotation` (`graph/tests.rs:398`) and
  the workspace.

**Gate.** The gate.

## Phase 3: `diff-query` reads the run's query (R28, D7)

Depends on: nothing.

**What.** The parser reads `runs[].properties.query` into a row of its own, compared in every
mode. No SARIF has the property yet, so no comparison changes.

**Files.**
- `ctadl-query-diff/src/parse.rs:77-87`, `:99-119`: `Parsed.queries`, sorted, pooled over
  runs like `statuses`. `query_row` beside `status_row` (`parse.rs:147-157`): `text` and
  `name` only, as compact JSON. A `query` that is not an object, or whose `text` or `name` is
  not a string, is an error (`parse.rs:31-36` gains the owner "run").
- `ctadl-query-diff/src/driver.rs:112-117`, `:140-158`: the row goes through `differing`
  like statuses, outside the mode `match`.
- `ctadl-query-diff/src/report.rs:66-71`, `:108-140`, `:145-169`: `queries_differ()`, in
  `identical()`; a `queries:` section after `invocations:`; the JSON key.
- `ctadl-query-diff/src/lib.rs:1-18` and `ctadl-ascent/src/main.rs:87-125`, `:183-196`: the
  help says the run's query is compared, and that `--label-pairs-only` checks the contract
  only between runs of one `any -> any` query over a single pair of kinds.
- Not touched: `sarif-canon`. The row is a `String` through the generic verified merge.

**Tests.**
- *Extends* `reads_kept_fields`, `kept_fields_matter`, `drops_unread_fields`
  (`parse.rs:681`, `:855`, `:970`): `doc()` gains a `query`; `text`, `name` and a removed
  `name` matter; `results` and other run properties do not.
- *Extends* `reads_file_and_pools_runs` (`parse.rs:1245`).
- *New* `query_compared`, `ctadl-query-diff/src/tests.rs`, modelled on `status_compared`
  (`tests.rs:718`) and looping the three modes: equal queries, different text, different
  name, present against absent. New because `status_compared` edits an invocation.
- *Extends* `small_diff_text`, `label_pairs_text`, `json_matches_text` (`tests.rs:259`,
  `:1250`, `:456`): the new section and key.
- *Extends* `diff_query_parses` (`ctadl-ascent/src/main.rs:1592`) only if the help text it
  pins moves.

**Gate.** The gate. `scripts/verus.sh .` is not needed: no verified file changes.

## Phase 4: editor grammars (R31)

Depends on: nothing.

**What.** The tree-sitter grammar and the Zed extension parse and highlight `query`. See P11.

**Files.**
- `ctadl-ascent/tree-sitter-portcullis/grammar.js:40`: `query`, `each`, `any` join
  `NAME_KEYWORDS`. The query's `name =` uses the generic attribute rule, never the literal
  `'name'`, which would stop `fun(F, name = …)` parsing everywhere. A `query` statement node
  with two `side` children.
- `ctadl-ascent/tree-sitter-portcullis/src/`: regenerated.
- `ctadl-ascent/tree-sitter-portcullis/queries/highlights.scm` and the copies under
  `ctadl-ascent/zed-portcullis/languages/portcullis/` (`highlights.scm`, `outline.scm`,
  `indents.scm`, `textobjects.scm`).
- `ctadl-ascent/tree-sitter-portcullis/README.md`: a model file with the five examples of
  `intent.md` added to the files the manual check parses, under
  `ctadl-ascent/tests/tnt/` or beside the grammar.

**Tests.** No automated test exists. The gate is the manual check.

**Gate.** In `ctadl-ascent/tree-sitter-portcullis`, under `nix shell nixpkgs#tree-sitter`:
`tree-sitter generate`, then `tree-sitter parse -q --stat` over
`../src/models/defaults/*.ctadl`, `../tests/tnt/*.models.ctadl` and the new example file,
with no `(ERROR` in the output. Then the gate.

## Phase 5: profiles (R27)

Depends on: nothing.

**What.** `debug` stops writing `C0002` and `agent` stops writing `C0007`. This changes
output. See P4 for the ids.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:1044-1061`: `C0002` disabled unless `machine`;
  `C0007` always disabled, with `C0005` and `C0006`.
- `formatter.rs:3071-3153`: `C0002` only in `machine`; the `debug` id block
  (`formatter.rs:3125-3136`) moves to the `C0003`/`C0004` results
  (`format_source_sink_results`).
- `formatter.rs:3191-3197`, `:3551-3625`: `format_absorbing_function_results` and its call
  go. `QueryResult.absorbing_functions` stays; `absorbing_functions.rs` reads it.
- `formatter.rs:10-24`: the module doc.

**Tests.**
- *Extends* `profiles_have_expected_rules`
  (`ctadl-ascent/tests/integration/diff_query.rs:681`, table at `:665-673`): agent
  `C0001/3/4`, debug `C0001/3/4`; and the overrides name `C0007` in every profile.
- *Extends* `renumbered_ids` (`diff_query.rs:866`) and `renumbered_callee_ids` (`:942`):
  `function_ids` (`:891-910`) reads `funcId` from `C0003`/`C0004` results.
- *Extends* `each_tainted_instruction_is_rendered_once`
  (`ctadl-ascent/tests/integration/multi_import_sarif.rs:198`): `machine` for "each `C0002`
  once", `debug` endpoints for `import`.
- *Extends* `determinism` (`ctadl-ascent/tests/integration/determinism.rs:177-196`):
  `machine` joins its profiles, so `C0002` stays covered.
- Regression: `C0001`, `C0003`, `C0004` results are those of phase 0.

**Gate.** The gate, and `cargo xtask regression --frontend lua,c`.

## Phase 6: from the model files to the engine (R13, R18, R19, R21, R22, D2)

Depends on: 1.

**What.** `ctadl query` and `ctadl go` resolve the run's query and hand it to the engine,
which does not read it yet. A second query is now a load-time error, and the model check
reports query errors. Results do not change.

**Files.**
- `ctadl-ascent/src/cli/mod.rs:1017`: after `scan`, `models.query_spec()?`. With no written
  query it is `QuerySpec::default_query()`.
- `ctadl-ascent/src/query_engine/mod.rs:29-49`: `QueryFacts.query: QuerySpec`,
  `#[builder(default)]`. The four literals without `..Default::default()` gain the field:
  `ctadl-ascent/src/codegen/flowy.rs:424`, `:530`, `ctadl-ascent/src/codegen/tests.rs:176`,
  `ctadl-ascent/src/index_engine_tests.rs:1056`.
- `ctadl-ascent/src/cli/model_check.rs:269-275`: R13's error beside
  `check_mode_conflicts`, as a `ModelFileError` with `file: None`. Builder errors of a query
  already arrive as `CTADL0012` through `:185-207`.
- `cli/mod.rs:429`, `:608-609`: `ctadl index` does not call `query_spec()`.

**Tests.**
- *Extends* `a_mode_tie_between_two_files_is_reported`
  (`ctadl-ascent/tests/integration/model_check.rs:392`) with a sibling case in the same
  test, using `model_file` and `check` (`:64`, `:76`): two files with a query each give one
  `CTADL0012` naming both.
- *Extends* `an_error_in_one_file_does_not_suppress_the_others` (`model_check.rs:135`): a
  malformed query in one file is attributed to it.
- *New* `a_second_query_fails_the_load`,
  `ctadl-ascent/tests/integration/models_loading.rs`: `cli::query` on an index fails with
  both locations; `cli::index` with the same files succeeds and its warning counts two
  ignored statements. New because no loading test covers a cross-file error on the query
  path.
- Regression: every SARIF of phase 0 is byte-identical.

**Gate.** The gate.

## Phase 7: answering a query (R8-R12, R15-R17, R26, D3, D4)

Depends on: 1, 2.

**What.** A new function answers a `QuerySpec` over the search graph. Nothing calls it
outside its tests.

**Files.**
- New `ctadl-ascent/src/query_engine/answer.rs`, with one `mod` line in
  `query_engine/mod.rs`:
  - `QueryPath { start: TaintNode, sink: TaintVertex, steps: Vec<(FlowEdge, TaintVertex)> }`.
    New: a path today is indices into one search's states (`ctadl-ir/src/graph/mod.rs:287`).
    `steps` may be empty, when a start is itself a target.
  - `resolve(endpoints, spec)`: `S` as distinct start nodes in content order, each with every
    source endpoint on it, selected or not (R17); `T` as distinct vertices. The sort is
    `index_vertex_cmp` (`ctadl-ascent/src/graphviz.rs:249`) then level. Today's start order
    is endpoint order (`search.rs:698`), which for a Flowy import is hash order; the sort is
    what makes R12 hold.
  - `answer(graph, resolved, locator) -> Vec<QueryPath>`: the four rows of D4's table over
    `find_annotated_paths_from_set` with phase 2's stop, sorted by content.
  - `Locator`, a trait with `resolves(site) -> bool`. The second run of D4 wraps the graph so
    its node carries the bit, since `LazyAnnotation::start` takes no node. The bit means a
    step before the current state's own vertex resolved; a start has it when a call site of
    its source endpoints resolves, and a target counts when the bit is set or a call site of
    a sink endpoint on it resolves. This matches the steps the formatter writes
    (`formatter.rs:2904-3055`), including its exclusion of endpoint vertices.
- `ctadl-ascent/src/query_engine/search.rs:112-188`: `TaintSearchGraph`, `TaintNode`,
  `TaintVertex` become `pub(crate)`. The graph is still built from every matched endpoint
  (`search.rs:332-361`), so a path does not depend on the selection (R16).

Memory: one search at a time, its `visited` and `states` dropped before the next. Between
the searches of an `each` form only the paths found and the dead set of P13 are kept; the
dead set holds `(node, annotation)` and never exceeds the states reachable from `S`. The stop
for the `each sink` forms counts distinct sink vertices seen, not target states, and in a
second run only targets with the bit set. `Locator` has `any_resolves()`, asked once before
a second run.

**Tests.** In `answer.rs`, on hand-built `QueryFacts` with the helpers of the search tests
(`search.rs:886-915`: `field_path`, `source`, `sink`), made `pub(crate)`.
- *New* `each_form_answers_its_table`: one graph with three sources and three sinks and a
  written reach table; each of the four forms returns exactly the units its row of R9 names,
  each path a walk of the graph from a source in `S` to a sink in `T`. New: no test calls a
  function that returns paths.
- *New* `a_side_selects_by_kind`: the same graph under `=`, `!=`, `in`; an unselected source
  on a selected start node is still listed on it.
- *New* `a_plain_and_a_saturating_source_are_two_sources`: reuses the facts of
  `saturating_source_reaches_offset_read` (`search.rs:923`).
- *New* `a_path_with_a_location_is_preferred`: a stub locator; the first path found has no
  resolving step and another has; then no path has, and the first is kept.
- *New* `the_answer_does_not_depend_on_endpoint_order`: endpoints reversed, same answer.
- *New* `dead_states_do_not_change_the_answer`: many sources, most reaching no sink; the
  answer of `each -> each` equals the answer computed with the dead set turned off, and the
  number of states expanded is lower. Also a step at an endpoint's own site that resolves:
  the path is written with a code flow by phase 10's rule (the bit may be set by a step the
  formatter leaves out only when an endpoint step at the same site is written).
- *Moved* from `formatter.rs:4036-4140`: `taint_state_blocks_unrealizable_call_return`,
  `finds_realizable_path_through_call`, `finds_realizable_return_path`, restated on
  `answer`, since phase 10 removes `find_endpoint_paths`.
- Existing, unchanged: the workspace.

**Gate.** The gate.

## Phase 8: integration tests state their query (R32, D8)

Depends on: 6.

**What.** Every integration test that counts path results, or asserts which sources or sinks
have one, passes a query. The engine ignores it until phase 10, so every test passes
unchanged.

**Files.**
- `ctadl-ascent/tests/integration/common.rs:121`: beside `query`, a helper
  `query_file(dir, text) -> PathBuf` that writes a model file holding only the query; callers
  append it to `models`. `query` itself keeps its signature.
- `ctadl-ascent/tests/integration/diff_query.rs:54-83`, `:97`, `:147`, `:169`: `ties` under
  `each source -> each sink`; `renumbered`, `one_frame_down`, `two_callees` under
  `source -> each sink`.
- `ctadl-ascent/tests/integration/cli.rs:223`, `:1029`, `:1149` (through `c_sinks_reached`,
  `:1095`), `:2146`: `source -> each sink`.
- `ctadl-ascent/tests/integration/step_props.rs:114`, `:135`, `:200`, `:245`:
  `source -> each sink`.
- `ctadl-ascent/tests/integration/sink_labels.rs:54`: `each source -> sink`.
- `ctadl-ascent/tests/integration/multi_import_sarif.rs:149`: `source -> each sink`.
- `ctadl-ascent/tests/integration/determinism.rs:177-196`: `each source -> each sink`.
- Left alone, one source and one sink or notifications only: `global_ports.rs`,
  `port_semantics.rs`, `bridging_end_to_end.rs`, `sarif_uris.rs`, `jni_summary.rs`, and
  `cli.rs:108`, `:1540`.

**Tests.** No new test. Every edited test still passes with today's results.

**Gate.** The gate.

## Phase 9: CIL and nightly models state their query (R32, D8)

Depends on: 6.

**What.** See P12. The regression suite passes unchanged, since the engine ignores the query
until phase 10.

**Files.**
- `xtask/src/cil/cases.rs:64-82`: `query_model` ends with `query(source -> each sink);`.
- `xtask/src/regression.rs:970-1017`: unchanged; it already passes the generated file.
- `nightly/tests/**/*.ctadl` that hold a `source` or `sink` head, and
  `nightly/tests/android-icc/models/`: one appended line each. Not the `.bridge.ctadl`
  files.
- `nightly/README.md`: says each case's model states its query.

**Tests.**
- *Extends* `the_query_model_is_portcullis` (`xtask/src/cil/cases.rs:243`): the pinned text,
  and `queries.len() == 1` beside the rule counts at `:255-260`.
- *New* assertion in the discovery test at `xtask/src/discovery.rs:602`: every discovered
  case's model set gives exactly one query. It goes there because that test already loads
  case models.

**Gate.** The gate, and `cargo xtask regression --frontend lua,c`.

## Phase 10: the switch (R8-R12, R15-R17, R23, R26, D5, D6)

Depends on: 5, 6, 7, 8, 9.

**What.** The engine answers the run's query and the formatter writes one result per path of
the answer. This is the phase where results change. Until phase 13 the query used when none
is written is `each source -> each sink`: `QuerySpec::default_query()` returns that here and
says so in a comment.

**Files.**
- `ctadl-ascent/src/query_engine/search.rs:631-866`: `taint_search` splits into
  `reach_projection(facts)`, which is today's loop without `:755-784`, and a path that
  resolves and answers the query. `QueryResult` (`query_engine/mod.rs:54-77`) gains
  `paths: Vec<QueryPath>`; `taint_edge` is the union of their edges; `taint` is as P2 says;
  `tainted_insn` and `absorbing_functions` are filled only by the projection. `taint_analysis`
  (`query_engine/mod.rs:208-210`) takes which of the two to compute and the locator.
  `QueryResult::new` (`mod.rs:80-87`), never called, goes.
- `ctadl-ascent/src/cli/mod.rs:1144-1177`: the projection in `machine`, the answer
  otherwise; the Flowy check at `:1149-1154` goes (P2).
- `ctadl-ascent/src/query_engine/formatter.rs`:
  - `:2544-2682`: the pairing loop, `results_by_path`, and `find_endpoint_paths`
    (`:1623-1691`) go, with `LabeledTaintGraph`, `build_taint_flow_graph` and their tests
    (`:3974-4140`) where nothing else uses them.
  - `:2787-3069`: the code flow is built from a `QueryPath`'s steps with the same
    `push_site_step`. The primary location is the last step that resolves.
  - `:3199-3309`: one result per path. Labels are those of the endpoints on the path's start
    node and on its sink vertex (R17), so `endpoints_at` (`:2591-2606`) is keyed by start
    node for sources. A path with no step that resolves is written with no `codeFlows` and
    the logical location of the sink's function; the logical-location code duplicated at
    `:3487-3507` and `:3594-3612` becomes one helper. `PathStats.dropped_no_location`
    becomes a count of these, and `reported` includes them. `taintVertices` as P6.
  - `:826-841`, `:1350-1356`: `CTADL0103` as P10.
  - `:1859`, `:2684-2769`: span loading as P3; the load at `:1859` runs only in `machine`.
    A `SourceLocator` type implements phase 7's `Locator` as P3 says: a filtered load for
    the sites of first-run paths; for a second run, one load of every resolving site of the
    project as sorted `u64` site keys, through `index_source_map` and the joins of
    `:2208-2218` including `function_id`, selecting two columns. `cli::query` makes it
    lazily, so `machine` loads nothing, calls the engine outside any runtime, and drops it
    before `format_sarif` (`:1754`), which keeps its own filtered loads and never calls the
    locator inside its runtime (`:1763`).
- `ctadl-ascent/src/codegen/flowy.rs:205-301`, `:435-463`: `check_with_config` sets
  `each source -> each sink` and reads `paths` (P8). `query_check_endpoints` (`:123-179`)
  reads `paths` for both directions. `engine_observable` (`:484-556`) calls
  `reach_projection`. `query_check` (`:184`) goes with its caller.

Memory and time, measured against phase 0 on the same index, under a memory guard, output
captured outside the repo: `human` under `source -> each sink` must not exceed the phase 0
`human` run in time or peak footprint, since it does one search instead of one per kind plus
a pairing pass. `human` under `each source -> each sink`, the temporary default, is measured
too, with `|S|`, `|T|`, the number of paths and the size of the dead set; if it is more than
a small multiple of phase 0, stop and report before committing. The `SourceLocator` set is
bounded by the rows of `index_source_map` and exists only during a second run; report its
size on that index when one happens.

**Tests.**
- *Extends* `common::label_properties_problem`
  (`ctadl-ascent/tests/integration/common.rs:187`), which every integration query runs
  through: a `fail` result with no `codeFlows` must have a logical location, and a run with
  such a result must carry `CTADL0103` with the matching count.
- *Extends* `labels_are_credited_by_vertex`
  (`ctadl-ascent/tests/integration/sink_labels.rs:98`), renamed for what it now asserts:
  `["Sat"]`, not `["Plain", "Sat"]`.
- *Extends* `all_flowy_tests` (`ctadl-ascent/tests/integration/flowy_tests.rs:88`) through
  the check it calls; `callsite_paths.tnt` still finds 2 paths for `sink(c, S, 2)`.
- *New* `a_path_with_no_location_is_reported`,
  `ctadl-ascent/tests/integration/step_props.rs`, which already loads Flowy fixtures with no
  models: a fixture whose only flow passes no call site gives a `fail` result without a code
  flow, `CTADL0103`, and no `open` result. Use an existing `.tnt` file with that shape if
  one exists; otherwise a new one. New: nothing covers `CTADL0103` today.
- Existing, changed only where phase 8 stated a query: the integration tests. If one fails,
  the fix is the engine, the formatter, or the form phase 8 chose, never a looser assertion.
- Unchanged: `reference_parity` and its corpus (R34);
  `absorbing_functions.rs`, `codegen/tests.rs:188`, `index_engine_tests.rs:1074` call
  `reach_projection` or read `paths` in place of `taint_edge` as each needs.
- Regression: against phase 0, every sink function and source function that had a path
  result under the stated form still has one; counts may differ and are reported with the
  reason.

**Gate.** The gate, and `cargo xtask regression --frontend lua,c`. The measurements above,
captured outside the repo.

## Phase 11: the SARIF records the query (R24, R25, R28, D6, D7)

Depends on: 3, 10.

**What.** A run that answers a query says which, and warns when a side selects nothing.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:214-236`: `QueryDiagnostics` carries the
  `QuerySpec` and, per side, whether it selected a matched endpoint.
- `formatter.rs:2118-2131`: `runs[0].properties.query = { text, name?, results }` in
  profiles that report paths (P1, P5). `results` is `PathStats.reported`.
- `formatter.rs:189-204`, `:1197-1358`, `build_invocation` (`:346-887`): the notification of
  P10, level `warning`, properties `side` and `query`, with its descriptor, built with
  `ctadl_import::sarif::notification` (`ctadl-import/src/sarif.rs:64`).
- `ctadl-ascent/src/cli/mod.rs:1101-1123`: fills the two flags from phase 7's `resolve`.

**Tests.**
- *Extends* `the_check_is_reported_as_sarif`
  (`ctadl-ascent/tests/integration/model_check.rs:316`): a model-check run has no `query`.
- *Extends* `profiles_have_expected_rules` (`diff_query.rs:681`): `human`, `agent`, `debug`
  carry `query.text` equal to the canonical text of the stated query and `results` equal to
  the number of `fail` results; `machine` carries none.
- *Extends* `diff_query.rs`: `totals` (`:377-386`) and `assert_reported` (`:394-398`) count
  the query row; a `QUERY_EDITS` table beside `STATUS_EDITS` (`:1425-1436`) driven by the
  loop of `changed_status` (`:1439-1459`): changed `text`, changed `name`, removed `query`
  are each reported as one query difference in every mode; changed `results` is not.
  `label_pairs_rest_as_full` (`:1861`) gains the same edits.
- *New* `a_side_that_selects_nothing_is_named`,
  `ctadl-ascent/tests/integration/sink_labels.rs`, on `labels.c`:
  `query(source(kind = "Nope") -> sink);` gives the warning with `side: "source"`, the `open`
  result, and exit status unchanged. New: no test runs a selecting query.

**Gate.** The gate.

## Phase 12: tests of the contract (R33, D8)

Depends on: 10.

**What.** Tests of the four forms against an independent table. No product code.

**Files.**
- New `ctadl-ascent/tests/integration/query_contract.rs`, one `mod` line in `main.rs`. New
  because no file's subject is the query forms; `sink_labels.rs` is about labels.
- Fixtures, existing, read-only: `ctadl-ascent/tests/c/labels.c` with `labels.json`
  (sources `Net`, `Net`+`File`, `Plain`, `Sat`; known table), and the Flowy fixtures where
  every source has its own kind: `taint2.tnt`, `taint3.tnt`, `extra_actuals.tnt`.

**Tests.**
- `each_each_is_the_reach_table`: for each fixture, the pairs of `each source -> each sink`
  equal, per kind, the sinks the reach projection reaches (`engine_observable`,
  `flowy.rs:484`), and for the Flowy fixtures the reference evaluator's answer, obtained as
  `reference_parity.rs:71-103` obtains it (that helper moves to `common.rs`).
- `every_form_follows_from_the_table`: a table of queries, the four forms each bare and with
  `kind =`, `!=`, `in`. For each: every result's ends are in `S` and `T` (R8); the units
  reported are exactly those R9 gives from the table (R9, R10); no unit twice.
- `the_same_query_twice_is_the_same_sarif` is not added: `determinism.rs` covers it under
  the query phase 8 gave it.

**Gate.** The gate.

## Phase 13: the default is one path (R14)

Depends on: 11, 12.

**What.** `QuerySpec::default_query()` becomes `source -> sink`. One line of product code.

**Files.**
- `ctadl-ascent/src/models/portcullis/mod.rs`: `default_query()`.
- Any test that fails here states no query and needs one; add it with phase 8's helper, and
  list each in the commit message.

**Tests.**
- *Extends* `every_form_follows_from_the_table` (phase 12): a row with no query file, whose
  SARIF equals that of a written `query(source -> sink);` byte for byte, and whose
  `query.text` is `query(source -> sink);`.
- *Extends* `test_cli_query_c_sources_and_sinks`
  (`ctadl-ascent/tests/integration/cli.rs:108`): still exactly one path, now by contract.

**Gate.** The gate, and `cargo xtask regression --frontend lua,c`.

## Phase 14: documents (R29, R30, R35)

Depends on: 13.

**What.** The documents say what is true. No code changes except the template string.

**Files.**
- `docs/query.md`: rewritten to R29's list. Every `path:line` in it points at the tree as
  built.
- `docs/portcullis.md:45`, `:392`, `:845`, and a new section on `query`: the forms, the
  default, one query per run, the cover, the phase (`:692-709`), and keeping the query in a
  file of its own because of the re-index warning.
- `docs/spec.md:91-93`, `:207`, `:222-234`, `:243-283`.
- `docs/debugging.md:165-176`, `:236-430`: witness choice, the `queries:` section of both
  example outputs, the sentence "Not compared: run metadata" (`:292`), `taintVertices`
  (`:252-256`).
- `docs/deprecated-json-model-generators.md:1048`, `README.md`.
- `ctadl-ascent/src/main.rs:985-1008`: the template, as P9; fix the sentence at `:994`.
- `goal.md`: removed.

**Tests.**
- *Extends* `the_model_template_loads` (`ctadl-ascent/src/main.rs:1498`): still 3 rules and
  no query; the commented example, uncommented, parses.

**Gate.** The gate. `grep -rnE '\b(R|D|P)[0-9]+\b' docs ctadl-ascent/src ctadl-query-diff/src`
shows no citation of this spec or plan.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/models/portcullis/parse.rs`, `ast.rs`, `mod.rs`, `tests.rs` | `query` statement, `QuerySpec`, index count; default in 13 | 1, 13 |
| `ctadl-ascent/tests/portcullis.rs` | phase and one-query tests | 1 |
| `ctadl-ir/src/graph/mod.rs`, `tests.rs` | stop condition | 2 |
| `ctadl-query-diff/src/parse.rs`, `driver.rs`, `report.rs`, `lib.rs`, `tests.rs` | query row | 3 |
| `ctadl-ascent/src/main.rs` | `diff-query` help; template | 3, 14 |
| `ctadl-ascent/tree-sitter-portcullis/`, `ctadl-ascent/zed-portcullis/` | grammar, highlights | 4 |
| `ctadl-ascent/src/query_engine/formatter.rs` | profiles; results from paths; query property | 5, 10, 11 |
| `ctadl-ascent/src/cli/mod.rs`, `model_check.rs` | query from files; projection or answer | 6, 10, 11 |
| `ctadl-ascent/src/query_engine/mod.rs` | `QueryFacts.query`; `QueryResult.paths` | 6, 7, 10 |
| `ctadl-ascent/src/query_engine/answer.rs` | new | 7 |
| `ctadl-ascent/src/query_engine/search.rs` | caller of the stop; visibility; split | 2, 7, 10 |
| `ctadl-ascent/src/codegen/flowy.rs` | field; check on `paths` | 6, 10 |
| `ctadl-ascent/tests/integration/*.rs` | stated queries; new assertions; `query_contract.rs` | 5, 6, 8, 10, 11, 12, 13 |
| `xtask/src/cil/cases.rs`, `xtask/src/discovery.rs`, `nightly/` | stated query | 9 |
| `docs/`, `README.md`, `goal.md` | documents | 14 |

Not touched: `sarif-canon` and the other Verus crates; `Phase::wants`, `RuleEmitter` and the
matcher (`ctadl-ascent/src/models/portcullis/emit.rs:155-173`); the endpoint digest
(`mod.rs:469-483`, `cli/mod.rs:894-910`); the CLI flags; the corpus of `reference_parity.rs`.

## Acceptance

- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
  `cargo test --workspace`.
- `cargo xtask regression`, every front end, and `scripts/verus.sh .`, in the Nix dev shell.
- `reference_parity` passes with no change under `frontends/ctadl-flowy/tests/semantics/` or
  to the `.tnt` files it reads.
- Against phase 0: time and peak footprint of `human` under `source -> each sink` and under
  the default are no worse than the phase 0 `human` run; `machine` is no worse than phase 0
  `machine`.
- `grep -rn 'find_endpoint_paths\|format_absorbing_function_results\|EndpointPath' ctadl-ascent`
  finds nothing. `goal.md` is gone.
- `grep -rn 'any source to any sink' docs README.md ctadl-ascent/src` finds nothing.
- The citation grep of phase 14 is clean.
- The Zed `rev` bump (P11) is listed as open in the pull request.

## Deferred

- A `diff-query` mode that compares what each form fixes (`intent.md:119`).
- Automated tree-sitter corpus tests, and bringing the tree-sitter grammar back in line with
  the PEG grammar where they already differ (`frame_store`, `frame_update`, `self`).
