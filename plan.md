# Explicit queries in Portcullis: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec into phases. R* and D*
numbers are the spec's, and the spec wins where the two disagree. No correction to the spec
is open. Each phase builds, passes the gate named in it, and is one commit.

Code, messages, help text and the documents of `docs/` never cite R*, D*, P* or phase numbers
(R35).

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2, 3, 4, 5n, 5a | language, graph stop, `diff-query` row, editor grammar, native steps in code flows, nightly harness on one run; disjoint files but 5a after 5n |
| 2 | 5b, 7 | 5b removes the profiles and the dead rules; 7 answers a query, uncalled; disjoint files |
| 3 | 6 | carries the query from files to the engine, unused; shares files with 5b |
| 4 | 8, 9 | tests and nightly models state their query, while it still changes nothing |
| 5 | 10 | the switch: the engine answers the query and the formatter writes its answer |
| 6 | 11, 12 | 11 records the query in the SARIF; 12 is the contract tests |
| 7 | 13 | the default becomes `source -> sink` |
| 8 | 14 | documents, template, `goal.md` |

The order puts everything additive first. Phase 6 makes a written query legal and visible to
the engine before the engine reads it, so phases 8 and 9 can state queries in every test while
results are still today's. Phase 10 is then the one commit where results change, and it runs
with a temporary default of `each source -> each sink`, the nearest to today's output. A
failure in phase 10 is the engine, the formatter or a wrong form in a stated query; a failure
in phase 13, where only the default changes, is a test that states no query.

Removing the profiles is two phases, so a nightly failure has one cause. Phase 5a changes
only the harness and the cases: it stops reading the `machine` output. Phase 5b changes only
the product and its tests: it removes the profiles, the flag and the dead rules.

Shared files:

- `ctadl-ascent/src/query_engine/mod.rs`: phase 5n adds a field to `QueryFacts` and to
  `QueryResult` and one `mod` line in wave 1; phase 7 adds one `mod` line in wave 2; phase 6
  owns the rest in wave 3.
- `ctadl-ascent/src/cli/mod.rs`: phase 5n passes two values in wave 1, before phase 5b.
- `ctadl-ascent/src/cli/mod.rs` and `ctadl-ascent/tests/integration/*.rs`: phase 5b drops
  the profile argument everywhere in wave 2. Phase 6, which edits both, waits for it.
- `ctadl-ascent/src/main.rs`: phase 3 edits the help of `diff-query` in wave 1; phase 5b
  the arguments of `query` and `go` in wave 2.
- `ctadl-ascent/tests/integration/main.rs`: phase 12 adds one `mod` line; phase 11 does not
  touch it.
- `ctadl-ascent/src/query_engine/formatter.rs`: phase 5n in wave 1, phase 5b in wave 2,
  phase 10 in wave 5, phase 11 in wave 6. Phases 7 and 12 do not touch it.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression --frontend lua,c

The first three are the per-commit gate (`.github/workflows/test.yml:39-45`); "the gate" below
means all three. The fourth needs no external toolchain. `cargo xtask regression` with no
flag, and `scripts/verus.sh .`, are run at acceptance in the Nix dev shell. Before building,
check that no test run is using the target directory.

The TaintBench check, used in phases 0, 10 and 13, runs `ctadl` on the 38 TaintBench apps.
It needs two directories from a ctadl checkout that carries the suite, named by two
environment variables so no path is written here:

- `TAINTBENCH_APPS`: its `taintbench/apps`, one directory per app with a `model.json`.
- `TAINTBENCH_APKS`: the APKs, `<app>.apk`, as that checkout's `bench/flake.nix` pins them
  (`taintbench-apks`).

Only the APKs and the models are used. That checkout's runner, scorer and `expected.json`
baselines are not: the suite is red against them today, so the check compares with phase 0.
The script that drives it is a measurement tool kept outside the repo, with its outputs.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record the unchanged tree, in files outside the repo:

- the pass and fail lists of `cargo test --workspace` and of
  `cargo xtask regression --frontend lua,c`;
- for `tests/c/ties.c`, `labels.c`, `callsmear.c`, `pointers.c` with their JSON models, the
  SARIF of the `human` profile, and from each the number of `C0001` `fail` results and their
  `sourceFunctions`, `sinkFunctions`, `taintLabels`, `sinkLabels`;
- wall time and peak physical footprint of `ctadl query` on the largest regression index the
  `c` front end writes, in the `human` profile, three runs;
- in the Nix dev shell, the pass and fail lists of
  `cargo xtask regression --frontend dex,jvm,jni`, and for each of those cases which
  `expected_lines` are on a code flow of the `human` SARIF and which are matched only by the
  `machine` SARIF (`xtask/src/regression.rs:1380-1390`);
- the wall time of `cargo xtask regression`, per front end, and of
  `cargo test -p ctadl-ascent --test integration flowy_tests`. After phase 10 every one of
  these cases runs one search per source;
- TaintBench, for each app, under a memory guard, one store per app kept for phases 10 and
  13: `ctadl import -l apk`, `ctadl index -m model.json`, `ctadl query -m model.json`, with
  the wall time and peak footprint of each step. From each SARIF: the number of `C0001`
  `fail` results, and the source kinds, sink kinds and kind pairs that have a path, read
  from `taintLabels` and `sinkLabels`. An app with at least one path is a live app.

**Gate.** The commands pass. Nothing is committed.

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

**As built.** The query count reaches `phase_warning` through a new
`PortcullisFileReport.queries`, filled in `finish_each` from the file, so `cli/mod.rs` does not
change. `QuerySpec` implements `Default` as `default_query()`, ready for phase 6's
`#[builder(default)]`, and `default_query()` writes the default once, as the text
`query(source -> sink);`, which it parses. The sides may be joined by any flow arrow in the
grammar, so `query(sink <- source)` gets a message rather than a syntax error. Canonical text
also drops a repeated set member. `PortcullisFile::location` (`path:line:col` of a span) is new,
for the error naming two queries.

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

## Phase 4: editor grammar (R31)

Depends on: nothing.

**What.** The tree-sitter grammar parses and highlights `query`, and the Zed extension is
deleted.

**Files.**
- `ctadl-ascent/tree-sitter-portcullis/grammar.js:40`: `query`, `each`, `any` join
  `NAME_KEYWORDS`. The query's `name =` uses the generic attribute rule, never the literal
  `'name'`, which would stop `fun(F, name = …)` parsing everywhere. A `query` statement node
  with two `side` children.
- `ctadl-ascent/tree-sitter-portcullis/src/`: regenerated. `tree-sitter` is not in the dev
  shell; get it with `nix shell nixpkgs#tree-sitter`.
- `ctadl-ascent/tree-sitter-portcullis/queries/highlights.scm`.
- `ctadl-ascent/zed-portcullis/`: deleted, whole.
- `ctadl-ascent/tree-sitter-portcullis/README.md:6-7`: no longer names the Zed extension. A
  model file with the five examples of `intent.md` is added to the files its manual check
  parses, beside the grammar.
- Not touched: `frontends/ctadl-flowy/zed-flowy/`, the Flowy language's extension.

**Tests.** No automated test exists. The gate is the manual check.

**Gate.** In `ctadl-ascent/tree-sitter-portcullis`, under `nix shell nixpkgs#tree-sitter`:
`tree-sitter generate`, then `tree-sitter parse -q --stat` over
`../src/models/defaults/*.ctadl`, `../tests/tnt/*.models.ctadl` and the new example file,
with no `(ERROR` in the output. Then the gate. `grep -rn 'zed-portcullis' .` outside
`target` finds nothing but `spec.md` and this plan.

**As built.** The `query` node is a statement of `program`, beside `rule`, with `source` and
`sink` fields of type `side` (an optional `quantifier`, a `relation` that is any name, and
optional body arguments). It accepts only the shape that loads: unlike the peg grammar, it
does not take a query inside a head list, with an anchor or with a body, so those are
syntax errors in the editor rather than the builder's messages; the header of `grammar.js`
says so. The query's attributes are body arguments (`attr`), so `name = "..."` is the generic
attribute. The example file is `tree-sitter-portcullis/query-examples.ctadl`; besides the five
examples it holds a rule using `query`, `each` and `any` as names. tree-sitter 0.27.1
regenerates a few unrelated lines of `parser.c` too.

## Phase 5a: the nightly harness reads one run (D8)

Depends on: 5n. Without it the JNI cases' `expected_native_lines` are on no code flow: phase 0
read them only from the `machine` run's tainted instructions.

**What.** The DEX, JVM and JNI cases stop making a second, `machine` run, and their expected
lines are checked against code flows only. The product is untouched.

**Files.**
- `xtask/src/regression.rs:1105-1154`, `:1236-1286`, `:2192-2379`: one run per case, with no
  `--sarif-profile` argument (`:1136`, `:1267`, `:2331`), so phase 5b need not touch the
  harness. `reached_lines` (`:1380-1390`) and `check_flow_case` (`:1309`) read the one SARIF.
- `xtask/src/assertions.rs:120-134`: the reader of tainted-instruction results goes if
  nothing else calls it.
- `nightly/tests/java`, `nightly/tests/jni` configs: an expected line that phase 0 found
  matched only by the `machine` SARIF is removed from `expected_lines`. Each removed line is
  listed in the commit message, by case.
- `nightly/README.md:285`, and wherever it describes the two runs.

**Tests.**
- Existing: the unit tests of `xtask` (`cargo test -p xtask`). No new test; the suite is the
  test.
- Regression: every case that passed in phase 0 passes, with only the listed lines removed.

**Gate.** The gate; `cargo xtask regression --frontend lua,c`; and, in the Nix dev shell,
`cargo xtask regression --frontend dex,jvm,jni`. `grep -n 'machine' xtask/src/regression.rs`
finds no SARIF profile.

**As built.** `nightly/README.md`'s DEX pass criterion also said a case passes when *at least
one* expected line is reached; the harness requires every one, and the README now says so.
No `nightly/tests/jni` config had a machine-only line, so none changed.

## Phase 5n: native steps in code flows (R26a, D6)

Depends on: nothing.

**Why.** The JNI cases claim a line of their C source (`expected_native_lines`). Phase 0 got
it only from a `C0002` tainted instruction in the `machine` SARIF; once phase 5a reads only
the code flows, 11 cases fail (JniArgShift, JniFlow, each base/+apk/+bridge/+split-apks;
JniRegister base/+apk/+split-apks). The path never enters the library: it crosses the JNI
method's call on that method's summary, so its code flow is the Java calls only. The search
cannot be made to enter the body instead: its one-bit call/return state forbids a return
after a call, so a flow that enters and leaves a native function by its argument and return
(JniArgShift) exists only as a summary.

**What.** After a path is chosen, each step that crosses a call on a summary edge, from
outside native code into a callee that leads into native code, is expanded by a search
through the callee's body, and the code flow gains the located `call` steps of that flow.
Paths, reach and results are unchanged.

**Files.**
- `ctadl-ascent/src/query_engine/native_steps.rs` (new): `NativeSteps::expand_path(start,
  steps)` over the `TaintSearchGraph`, taking the path as (edge, vertex) steps, the shape of
  answer.rs's `QueryPath`, and returning the extra call-argument vertices per step position.
- `ctadl-ascent/src/query_engine/search.rs`: `taint_search` expands each reported path and
  returns the steps per edge; three graph fields become `pub(super)`.
- `ctadl-ascent/src/query_engine/mod.rs`: `QueryFacts.native_function`,
  `QueryResult.native_steps`.
- `ctadl-ascent/src/query_engine/formatter.rs`: `native_functions` (the functions with an
  instruction from a pcode import, read from `index_source_map` only when an import is
  pcode); `FormatFacts.native_steps`; the code-flow loop loads the native steps' spans and
  writes those located by address after the step that takes the edge.
- `ctadl-ascent/src/cli/mod.rs`: passes the native functions in and the steps on.
- `ctadl-ascent/src/codegen/flowy.rs`, `codegen/tests.rs`, `index_engine_tests.rs`: the new
  field, empty.

**Tests.**
- *New*, `native_steps.rs`: a summarized call into a JNI method whose body calls native code
  gives the native steps, nested calls included; the same call with no native code below it
  gives none; a body with no flow gives none; a call made from native code is not expanded;
  a summary into a global is expanded to the global.
- Regression: the JNI cases' code flows gain the native `call` step at the address phase 0
  read from `C0002`; every other case's code flows are unchanged.

**Gate.** The gate; `cargo xtask regression --frontend lua,c`; in the Nix dev shell,
`cargo xtask regression --frontend dex,jvm,jni`, and the same with phase 5a's diff applied,
where the 11 cases pass on code flows alone. The phase 0 C fixtures' code flows are
unchanged.

## Phase 5b: one output (R22, R23, R27)

Depends on: 5a.

**What.** The SARIF profiles are removed. `ctadl query` writes what `human` writes today,
and `--sarif-profile` goes. `C0002`, `C0005`, `C0006` and `C0007` are removed as rules. This
changes output and the command line; the search itself is untouched.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:68-75`: `SarifProfile` goes, with every branch
  on it: `:1034-1039`, `:1820`, `:2476`, `:2555-2558`, `:3109`, `:3231`. Each keeps what
  `Human` did.
- `formatter.rs:3071-3153`: the code that writes `C0002` goes, with the id block
  (`:3125-3136`). `formatter.rs:3191-3197`, `:3551-3625`:
  `format_absorbing_function_results` and its call go.
- `formatter.rs:151-181`, `:1954-2065`: the rule ids and descriptors of `C0002`, `C0005`,
  `C0006` and `C0007` go. The rules array is `C0001`, `C0003`, `C0004`.
- `formatter.rs:1044-1061`, `:856-868`: `disabled_rules` and the
  `ruleConfigurationOverrides` it fed go; nothing is ever disabled.
- `formatter.rs:202`, `:318-329`, `:794-806`, `:1925`: `CTADL0101`, its descriptor and
  `PathOutcome::Disabled` go.
- `formatter.rs:1754`, `:1778`: `format_sarif` and `format_model_check_sarif` lose the
  profile parameter. `formatter.rs:10-24`: the module doc.
- `ctadl-ascent/src/cli/mod.rs:971`: `query` loses the parameter;
  `ctadl-ascent/src/main.rs:709-711`, `:754-756`, `:908-914`, `:1229-1235`: the flag goes
  from `query` and `go`.
- `QueryResult.tainted_insn` and `absorbing_functions` stay until phase 10: the formatter
  still loads spans from `tainted_insn` (`formatter.rs:1859`).
- `ctadl-ascent/tests/integration/common.rs:121`: `query` loses the parameter, and every
  caller in `tests/integration/` follows.

**Tests.**
- *Extends* `profiles_have_expected_rules`
  (`ctadl-ascent/tests/integration/diff_query.rs:681`), renamed: the one output has
  `C0001`, `C0003`, `C0004` results; the tool's rules are exactly those three; the
  invocation has no `ruleConfigurationOverrides`. `PROFILES` (`:37-42`), `query_all`
  (`:54-62`) and every loop over profiles collapse to one file.
- *Extends* `renumbered_ids` (`diff_query.rs:866`): the `debug_ids` half (`:853-860`) goes;
  the `call-arg` ids half stays.
- *Extends* `renumbered_callee_ids` (`diff_query.rs:942`): `function_ids` (`:891-910`) read
  `funcId` from `debug` `C0002`. It reads the function ids another way that survives, such
  as the `callee` step property it already renumbers; if none does, stop and report rather
  than drop the test.
- Removed, with their subject: `each_tainted_instruction_is_rendered_once`
  (`ctadl-ascent/tests/integration/multi_import_sarif.rs:198`) and
  `machine_profile_has_no_steps` (`ctadl-ascent/tests/integration/step_props.rs:226`).
- *Extends* `determinism` (`ctadl-ascent/tests/integration/determinism.rs:177-196`): one
  output.
- *Extends* the clap test beside `diff_query_parses` (`ctadl-ascent/src/main.rs:1592`), or
  the nearest test that parses `query` arguments: `--sarif-profile human` is refused for
  `query` and `go`.
- Unchanged: `absorbing_functions.rs`, which reads the engine, not the SARIF. Phase 10
  removes it.
- Regression: `C0001`, `C0003`, `C0004` results are those of the phase 0 `human` SARIF.

**Gate.** The gate; `cargo xtask regression --frontend lua,c`; and, in the Nix dev shell,
`cargo xtask regression --frontend dex,jvm,jni`.
`grep -rn 'SarifProfile\|sarif-profile\|CTADL0101' .` outside `target` finds nothing but
this plan, the spec and the documents phase 14 rewrites.

**As built.** The `callee` step property is a function's name, and the one output carries no
function id anywhere, so `renumbered_callee_ids` reads each project's function ids from its
index's `IdMap` instead: the ids `funcId` reported were those. The clap test
`query_and_go_refuse_sarif_profile` names `--sarif-profile`, so the grep also finds it in
`ctadl-ascent/src/main.rs`, and in `intent.md`. `ctadl-query-diff`'s parser tests used
`CTADL0101` as a sample notification; they use `CTADL0102`. The formatter's copy of
`absorbing_functions` (`TaintAnalysisResults`) went with its one reader; `QueryResult`'s stays.
`determinism` compares one SARIF and one taint graph. The flowy path check's log prefix
"Human profile:" became "SARIF paths:".

## Phase 6: from the model files to the engine (R13, R18, R19, R21, D2)

Depends on: 1, 5b. Phase 5b changed the signature of `cli::query` and the test call sites.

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

## Phase 7: answering a query (R8-R12, R15-R17, D3, D4)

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
  - `answer(graph, resolved) -> Vec<QueryPath>`: the four rows of D4's table over
    `find_annotated_paths_from_set` with phase 2's stop, sorted by content.
- `ctadl-ascent/src/query_engine/search.rs:112-188`: `TaintSearchGraph`, `TaintNode`,
  `TaintVertex` become `pub(crate)`. The graph is still built from every matched endpoint
  (`search.rs:332-361`), so a path does not depend on the selection (R16).

Memory: one search at a time, its `visited` and `states` dropped before the next. Between
the searches of an `each` form only the paths found are kept, as D4 says. The stop for the
`each sink` forms counts distinct sink vertices seen, not target states. Each search runs
once: the engine is not told which steps have a location (R26).

Decided with the user: searches share nothing in this phase. `|S|` counts call sites times
field paths and most sources reach no sink, so phase 10 measures `each -> each`; sharing the
states an earlier search proved dead is added as a phase of its own only if those numbers
call for it (see Deferred).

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
- *New* `the_answer_does_not_depend_on_endpoint_order`: endpoints reversed, same answer.
- *Moved* from `formatter.rs:4036-4140`: `taint_state_blocks_unrealizable_call_return`,
  `finds_realizable_path_through_call`, `finds_realizable_return_path`, restated on
  `answer`, since phase 10 removes `find_endpoint_paths`.
- Existing, unchanged: the workspace.

**Gate.** The gate.

**As built.** `resolve` returns a `ResolvedQuery`: the two quantifiers, `S` as `QuerySource`s
(start node and its endpoints) and `T` as vertices. A state is reported as a target only on
the first visit of its vertex, so `targets` holds one state per sink vertex and the stop of
the `each sink` forms is `seen.len() == |T|`. Since nothing outside the tests calls the module
yet, `answer.rs` allows dead code outside test builds; phase 10 drops that line when it calls
`answer`. The search tests' `mod tests` becomes `pub(crate)` so `answer.rs` can reach the
helpers. In the restated `taint_state_blocks_unrealizable_call_return`, the caller calls the
callee at two sites, with the source on one call's actual and the sink on the other's: a
`Return` edge of the search graph leads back to the call's own actual vertex, so one site
cannot express "returned to another vertex" as the formatter's hand-built edges did.

## Phase 8: integration tests state their query (R32, D8)

Depends on: 5b, 6. Phase 5b changed the signature of `common::query` and its callers.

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

**As built.** `query_file(dir, form)` takes the query's argument text and writes
`query(<form>);` to a file named after the form, by a rename, since tests that share the
store share the file. `renumbered` runs under `each source -> each sink`, as `ties` does, not
`source -> each sink`: `renumbered_ids` asserts the two SARIFs compare identical, which holds
once the query is answered only if both answer the same query. In `step_props.rs` the query
is stated in `query_fixture`, so all six tests run under `source -> each sink`: the two the
list leaves out are `summarized_step_into_global`, which picks its result by its sink, and
`summarized_step_between_arguments`, one source and one sink. Tests the list misses that
assert on paths and need no query: `global_ports.rs` (several sources or sinks in some cases,
but each test asserts only whether a path exists, which every form, the default included,
answers), the ICC cases of `cli.rs` (`run_android_icc_flow_case`, at least one path),
`bridging_end_to_end.rs` (one source, one sink), `models_loading.rs`'s
`a_second_query_fails_the_load` (an error). Three do not go through `ctadl query`:
`absorbing_functions.rs` reads the engine and phase 10 removes it, `flowy_tests.rs` runs the
Flowy check, which phase 10 gives its query, and `reference_parity.rs` reads the reach
projection.

## Phase 9: CIL and nightly models state their query (R32, D8)

Depends on: 5a, 6. Phase 5a edited the same nightly configs.

**What.** Every nightly case states `each source -> each sink` (D8). The regression suite
passes unchanged, since the engine ignores the query until phase 10. This covers the DEX, JVM and JNI cases too.

**Files.**
- `xtask/src/cil/cases.rs:64-82`: `query_model` ends with
  `query(each source -> each sink);`. A CIL `<name>-query.ctadl` must then hold no query;
  none exists today.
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

**As built.** Each `ctadl query` of a case loads one file: the case's `.ctadl` (the shared
`nightly/tests/c/query.ctadl` for the C cases without their own), the spec's model for an
Android ICC case (one file, shared by all three specs), or the generated model plus an optional
`<name>-query.ctadl` for CIL. A `.bridge.ctadl` reaches `ctadl index` only. So the line goes in
every non-bridge `.ctadl` under `nightly/tests`.
The discovery assertion went into `a_case_config_needs_a_sibling_model_file` and covers every
front end: it builds each case's query file list as the harness does (generating the CIL model
from its config), scans it with `PortcullisModelSet::scan` and asserts one query, and asserts
a bridge model holds none. `Facts:` cases run no query and are skipped.
`nightly/tests/android-icc/README.md` also says the model states its query.

## Phase 10: the switch (R8-R12, R15-R17, R23, R26, D5, D6)

Depends on: 5b, 6, 7, 8, 9.

**What.** The engine answers the run's query and the formatter writes one result per path of
the answer. This is the phase where results change. Until phase 13 the query used when none
is written is `each source -> each sink`: `QuerySpec::default_query()` returns that here and
says so in a comment.

**Files.**
- `ctadl-ascent/src/query_engine/search.rs:631-866`: `taint_search` splits into
  `reach_projection(facts)`, which is today's loop without `:755-784`, and a path that
  resolves and answers the query. `QueryResult` (`query_engine/mod.rs:54-77`) gains
  `paths: Vec<QueryPath>`; `taint_edge` is the union of their edges; `taint` is as D5 says.
  `taint_analysis` (`query_engine/mod.rs:208-210`) answers the query; `reach_projection`
  is a second entry point that returns `taint` rows only.
  `QueryResult::new` (`mod.rs:80-87`), never called, goes.
- `QueryResult.tainted_insn` and `absorbing_functions` go, with the code that derives them
  (`search.rs:796-816`), `QueryFacts.external_function` if nothing but `search.rs:798` reads
  it, its fillers (`cli/mod.rs:1135-1143`, `flowy.rs:424`, `:530`), and
  `ctadl-ascent/tests/integration/absorbing_functions.rs` with its `mod` line (D5).
- `ctadl-ascent/src/cli/mod.rs:1144-1177`: always the answer, never the projection; the
  Flowy check at `:1149-1154` goes (D5). `reach_projection` is called only by tests and by
  `engine_observable`.
- `ctadl-ascent/src/query_engine/formatter.rs`:
  - `:2544-2682`: the pairing loop, `results_by_path`, and `find_endpoint_paths`
    (`:1623-1691`) go, with `LabeledTaintGraph`, `build_taint_flow_graph` and their tests
    (`:3974-4140`) where nothing else uses them.
  - `:2787-3069`: the code flow is built from a `QueryPath`'s steps with the same
    `push_site_step`. The primary location is the last step that resolves. It keeps the
    native steps of phase 5n by calling `NativeSteps::expand_path` on the `QueryPath`'s steps.
  - `:3199-3309`: one result per path. Labels are those of the endpoints on the path's start
    node and on its sink vertex (R17), so `endpoints_at` (`:2591-2606`) is keyed by start
    node for sources. A path with no step that resolves is written with no `codeFlows` and
    the logical location of the sink's function; the logical-location code duplicated at
    `:3487-3507` and `:3594-3612` becomes one helper. `PathStats.dropped_no_location`
    becomes a count of these, and `reported` includes them. `taintVertices` keeps its
    map shape, keyed by each of the result's `taintLabels` (D6).
  - `:204`, `:826-841`, `:1350-1356`: `CTADL0103` becomes
    `CTADL0103.path-without-code-flow`, with the text of D6 and the property
    `pathsWithoutCodeFlow`.
  - `:1859`, `:2684-2769`: the load of every tainted instruction's span at `:1859` goes,
    with `details_by_span` and `TaintAnalysisResults` (`:1395-1445`), which held only what
    is now gone or carried by `paths`. Spans are loaded for the sites of the reported paths
    and of the matched endpoints, which the second load at `:2747-2769` already does;
    `needed_spans` no longer starts from `source_spans` (`:2684`). `C0003`/`C0004` keep their locations
    through the endpoint sites (`:2730-2745`, `:3155-3177`).
- `ctadl-ascent/src/codegen/flowy.rs:205-301`, `:435-463`: `check_with_config` sets
  `each source -> each sink`, built in code, and reads `paths`, counting a path only when
  an endpoint on its start node and one on its sink vertex share a kind (D8).
  `query_check_endpoints` (`:123-179`) reads `paths` for both directions. `engine_observable` (`:484-556`) calls
  `reach_projection`. `query_check` (`:184`) goes with its caller.

Memory and time, measured against phase 0 on the same index, under a memory guard, output
captured outside the repo, on an index with one source kind: a run under
`source -> each sink` must not exceed the phase 0 run in time or peak footprint, since it
does one search instead of one per kind plus a pairing pass, and loads fewer spans. A run
under `each source -> each sink`, the temporary default, is measured too, with `|S|`, `|T|`,
the number of paths, the number of searches that found no sink and the states they
expanded. So is the wall time of `cargo xtask regression`, per front end, and of
`flowy_tests`, against phase 0: every one of those cases now runs one search per source.
TaintBench is measured too: on the stores phase 0 kept, `ctadl query` with `model.json` and
a second model file holding `query(each source -> each sink);`, with wall time, peak
footprint, `|S|`, `|T|` and the number of paths per app, against phase 0's query step. These
apps have many sources per call site, so they are the measurement the dead-state decision
rests on. These numbers go to the user, who decides whether the deferred dead-state phase is
added before phase 13.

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
- Unchanged: `reference_parity` and its corpus (R34). `codegen/tests.rs:188` and
  `index_engine_tests.rs:1074` call `reach_projection` or read `paths` in place of
  `taint_edge` as each needs.
- Removed, with its subject: `absorbing_functions.rs`.
- Regression: against phase 0, every sink function and source function that had a path
  result under the stated form still has one; counts may differ and are reported with the
  reason.
- TaintBench: for every live app of phase 0, under `each source -> each sink`, every source
  kind, sink kind and kind pair that had a path in phase 0 has one. The pairs are compared
  with `ctadl diff-query --label-pairs-only --json` on the two SARIFs, reading only the
  pairs in phase 0's file and not in the new one; that count must be 0. Its other
  differences (the query row, results, notifications) are expected and not read. A lost
  pair is not explained away: stop and report it with the app, the pair and the endpoints.
  The one known way to lose a pair rightly is R17: phase 0 credits every source on a
  vertex, so a plain source sharing a vertex with a saturating one could be credited with a
  flow only the other has.
- Nightly: every case runs under `each source -> each sink`. An expected line that is on
  no reported path is removed from the case's `expected_lines` and listed in the commit
  message, by case (D8). A case that fails because a flow visits an `unexpected_line` is
  not edited: stop and report it.

**Gate.** The gate; `cargo xtask regression --frontend lua,c`; in the Nix dev shell,
`cargo xtask regression` for every front end; the TaintBench check. The measurements above,
captured outside the repo.

**As built.** The formatter holds no search graph, so the engine calls
`NativeSteps::expand_path` on each answered path's steps as soon as it has the answer, and
`QueryResult.native_steps` holds the result per path, parallel to `paths`; the formatter writes
a path's native steps after the step that hides them. `QueryPath` is public, re-exported from
`query_engine`, with `vertices`, `starts_at` and `ends_at`, which the formatter and the Flowy
check use to find a path's sources and sinks. `answer` is test-only; the engine calls
`answer_counted`, which also counts searches and states for a debug log line, `QUERY_STATS`.
The Flowy check's two passes, `query_check_endpoints` and `check_sarif_paths`, share one count
of the paths a declared endpoint is on. `taintVertices` is keyed by the result's `taintLabels`
only, each holding the call-argument vertices of the path (native steps included) located at
the primary location; phase 0 also keyed it by the sink labels. Only one copy of the
logical-location code was left after phase 5b; it became `endpoint_logical_location`, which the
path without a code flow uses with its first sink. `find_source_ids` takes the sites to locate
instead of tainted instructions. `CTADL0103` keeps level `warning`. `QueryFacts.external_function`
went; the index's own `external_function` stays, since `ctadl index` reads it for its
diagnostics, so the acceptance grep for `external_function` in `ctadl-ascent/src` still finds
those. The test of a path with no location writes its program to a temporary file: every
`.tnt` under `tests/tnt` is also in the reference parity corpus, and no existing one has a path
through `ctadl query` that passes no call (`loop_taint.tnt` and the other one-function flows
find no path when imported with `ctadl import -l flowy`, as in phase 0). The two tests that pin
the default's text say `each source -> each sink` until phase 13.
`Cil:delegates`, an expected failure in phase 0, passes: `Handler`'s source now gets its own
search, so its line is on its own path; its entry in `CIL_KNOWN_FAILURES` is deleted, as the list
asks. No nightly expected line had to be removed.

## Phase 11: the SARIF records the query (R24, R25, R28, D6, D7)

Depends on: 3, 10.

**What.** A run that answers a query says which, and warns when a side selects nothing.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:214-236`: `QueryDiagnostics` carries the
  `QuerySpec` and, per side, whether it selected a matched endpoint.
- `formatter.rs:2118-2131`: `runs[0].properties.query = { text, name?, results }` in
  every run on an index; a model-check run has none (R24). The run has no property bag
  today; this adds one and leaves the log-level bag (`formatter.rs:2091-2100`) alone.
  `results` is `PathStats.reported`.
- `formatter.rs:189-204`, `:1197-1358`, `build_invocation` (`:346-887`): the notification
  `CTADL0013.query-side-selects-nothing`, level `warning`, properties `side` and `query`,
  with its descriptor, built with
  `ctadl_import::sarif::notification` (`ctadl-import/src/sarif.rs:64`).
- `ctadl-ascent/src/cli/mod.rs:1101-1123`: fills the two flags from phase 7's `resolve`.

**Tests.**
- *Extends* `the_check_is_reported_as_sarif`
  (`ctadl-ascent/tests/integration/model_check.rs:316`): a model-check run has no `query`.
- *Extends* the test phase 5b made of `profiles_have_expected_rules` (`diff_query.rs:681`):
  the run carries `query.text` equal to the canonical text of the stated query and `results`
  equal to the number of `fail` results.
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

**As built.** `QueryDiagnostics.query` is an `Option<RunQuery>`: the `QuerySpec` and a flag per
side, `None` in a model-check run, which is what keeps both the `query` property and
`CTADL0013` out of it. `cli::query` fills the flags with `Side::selects` over the matched
endpoints, the test `resolve` applies, rather than calling `resolve`: a side selects something
exactly when `resolve`'s list for it is non-empty, and this does not sort and clone the
endpoints a second time. `CTADL0013` is a configuration notification, written whenever a side
selects nothing, also when no endpoint of that direction matched at all (beside `CTADL0006` or
`CTADL0007`). The base SARIF of `diff_query.rs` answers an unnamed query, so the name edit of
`QUERY_EDITS` gives it a name; the edits are checked in `changed_query`, in all three modes,
and `assert_pairs_reported` now also requires that no query differs. `the_check_is_reported_as_sarif`
loads a query whose source side selects nothing, so its absence of `query` and of
`CTADL0013` is not vacuous. `sink_labels.rs` gained a shared indexed project and a `query`
helper so the new test runs its own query on the same index.

## Phase 12: tests of the contract (R33, D8)

Depends on: 10.

**What.** Tests of the four forms against an independent table. No product code.

**Files.**
- New `ctadl-ascent/tests/integration/query_contract.rs`, one `mod` line in `main.rs`. New
  because no file's subject is the query forms; `sink_labels.rs` is about labels.
- Fixtures, existing, read-only: `ctadl-ascent/tests/c/labels.c` with `labels.json`
  (sources `Net`, `Net`+`File`, `Plain`, `Sat`; known table), and the Flowy fixtures where
  every source has its own kind: `taint2.tnt`, `taint3.tnt`, `extra_actuals.tnt`.
  Decided with the user: only fixtures where every source has its own kind, so the per-kind
  reach projection is per source (D8). No new fixture with a hand-written table for sources
  that share a kind; where `labels.c` has two sources of one kind, its known table is used.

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

**As built.** `labels.c` runs through `ctadl query` under each of the 28 queries and is read
from its SARIF: a source by its `sourceFunctions` and `taintLabels`, a sink by the line of its
sink step. The Flowy fixtures do not go through `ctadl query`: a Flowy program imported with
`ctadl import -l flowy` and indexed by `ctadl index` finds fewer flows than the Flowy check's
index, as in phase 0 (`extra_actuals.tnt` gives no path, `taint2.tnt` and `taint3.tnt` none
from `Outer`), so its answer could not be compared with the reach projection or the reference
evaluator, which run on the Flowy check's index. They are indexed as `engine_observable`
indexes them, with the endpoints `get_endpoints` resolves, and answered by `taint_analysis` with
the query parsed from its text. Their table is read from `reach_projection` over every sink
vertex, not only from `engine_observable`, which looks at a sink's own kind only; the pairs of
`each source -> each sink` whose sink carries the source's kind are checked equal to
`engine_observable` and to the reference evaluator's observable, each named sink mapped to its
vertices by a copy in the test of how the Flowy check resolves a declared endpoint (that
function is private). A side's selection is evaluated by the test, not by the product. A sink is
a vertex: in `taint2.tnt` and `taint3.tnt`, `sink(c, Outer)` and `errsink(c, Inner)` are one.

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
- TaintBench: the check of phase 10 again, with the same query file, gives the same SARIFs
  as phase 10 byte for byte. And with no query file, every live app of phase 0 has exactly
  one path result.

**Gate.** The gate; `cargo xtask regression --frontend lua,c`; the TaintBench check.

**As built.** No test failed for want of a query, so none gained one. The two SARIFs of the new
row in `every_form_follows_from_the_table` are compared as text after leaving out the
invocation's start and end times and writing each run's temporary directory as `<out>`, as
`determinism.rs` compares SARIFs: those differ between any two runs. The row is also checked
against the table as the bare `any -> any` form. The tests that pinned the default's text
(`models/portcullis/tests.rs`, `tests/portcullis.rs`) now pin `query(source -> sink);`.

## Phase 14: documents (R29, R30, R35)

Depends on: 13.

**What.** The documents say what is true. No code changes except the template string.

**Files.**
- `docs/query.md`: rewritten to R29's list. Every `path:line` in it points at the tree as
  built.
- `docs/portcullis.md:45`, `:392`, `:845`, and a new section on `query`: the forms, the
  default, one query per run, the cover, the phase (`:692-709`), and keeping the query in a
  file of its own because of the re-index warning.
- `docs/spec.md:91-93`, `:207`, `:222-234`, `:243-283`. No document names a SARIF profile,
  `--sarif-profile` or a removed rule, except to say a file written before this work may
  hold them (`docs/spec.md:229-233`, `:268-283`, `docs/query.md:7`, `docs/debugging.md`,
  `README.md`).
- `docs/debugging.md:165-176`, `:236-430`: witness choice, the `queries:` section of both
  example outputs, the sentence "Not compared: run metadata" (`:292`), `taintVertices`
  (`:252-256`).
- `docs/deprecated-json-model-generators.md:1048`, `README.md`.
- `ctadl-ascent/src/main.rs:985-1008`: the template shows a `query` in a comment: what runs
  when none is written, and that a query belongs in a file of its own (R30). Fix the
  sentence at `:994`.
- `goal.md`: removed.

**Tests.**
- *Extends* `the_model_template_loads` (`ctadl-ascent/src/main.rs:1498`): still 3 rules and
  no query; the commented example, uncommented, parses.

**Gate.** The gate. `grep -rnE '\b(R|D|P)[0-9]+\b' docs ctadl-ascent/src ctadl-query-diff/src`
shows no citation of this spec or plan.

**As built.** `docs/portcullis.md` documents `query` in a subsection, *Queries*, of "Using model
files", not a numbered section, so the anchors of §7 to §12 stay; its CTADL0013 row joins the
notification table of the model check and says only a run on an index writes it. In
`docs/query.md` the label-pair equivalence is stated for one `any -> any` run over a pair `(a,b)`
as agreement on `(a,b)`: the other pairs a correct output witnesses come from second kinds on its
chosen path's source and sink, so two correct outputs agree on every pair only when no source and
no sink carries a second kind. The `diff-query` example of `docs/debugging.md` was rerun on
`xfer.c` under `query(source -> each sink);`, so it shows two paths in B as before.
`docs/limitations.md` loses the row of a label lent by a plain source and the `Cil:delegates` XFAIL
sentence; the delegate limitation itself stays. Besides the template, the one code comment changed
is the one above CTADL0013 in `formatter.rs`, which now also covers a side with no matched
endpoint at all. The comment at `ctadl-ascent/src/codegen/flowy.rs:137`, true but matched by the
`any source to any sink` acceptance grep, is reworded to "paths between the sources and sinks it
selects". Left as they are: the comment of `nightly/tests/cil/delegates-query.json5` that still calls the case an XFAIL;
`sarif-canon/src/types.rs:68`, `:86`, which name the debug profile; and the clap test
`query_and_go_refuse_sarif_profile` in `ctadl-ascent/src/main.rs`, which the
`SarifProfile\|sarif-profile\|CTADL0101` grep finds.

## Phase 15: no native steps (R26a)

Depends on: 14.

**What.** Phase 5n is undone: the query engine does not special-case native code. A summarized
call is a summarized call in every language, and the search already crosses the JNI bridge
uniformly. The native-lines claim of the JNI cases needs what the sources reach, not a path's
steps, so it waits for a closure mode (Deferred).

**Files.**
- `ctadl-ascent/src/query_engine/native_steps.rs`: deleted.
- `query_engine/mod.rs`, `search.rs`, `formatter.rs`, `cli/mod.rs`, and the three fillers of
  `QueryFacts`: `native_function`, `native_steps`, `native_functions` and the code-flow loop's
  native steps go; the three graph fields 5n widened are private again.
- `xtask/src/regression.rs`: `JNI_NATIVE_LINES_XFAIL` names the 11 cases of phase 5n; for
  them a miss of the native-lines check alone is an XFAIL.
- `docs/query.md`, `docs/debugging.md`, `nightly/README.md`, `spec.md` (R26a, D6).

**Gate.** The gate; in the Nix dev shell, `cargo xtask regression --frontend jni`: the 11
cases XFAIL on native lines only, and every other JNI case passes.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/models/portcullis/parse.rs`, `ast.rs`, `mod.rs`, `tests.rs` | `query` statement, `QuerySpec`, index count; default in 13 | 1, 13 |
| `ctadl-ascent/tests/portcullis.rs` | phase and one-query tests | 1 |
| `ctadl-ir/src/graph/mod.rs`, `tests.rs` | stop condition | 2 |
| `ctadl-query-diff/src/parse.rs`, `driver.rs`, `report.rs`, `lib.rs`, `tests.rs` | query row | 3 |
| `ctadl-ascent/src/main.rs` | `diff-query` help; `--sarif-profile` goes; template | 3, 5b, 14 |
| `ctadl-ascent/tree-sitter-portcullis/` | grammar, highlights | 4 |
| `ctadl-ascent/zed-portcullis/` | deleted | 4 |
| `ctadl-ascent/src/query_engine/formatter.rs` | native steps; one output, three rules; results from paths; query property | 5n, 5b, 10, 11 |
| `ctadl-ascent/src/cli/mod.rs`, `model_check.rs` | native functions in; no profile; query from files; always the answer | 5n, 5b, 6, 10, 11 |
| `ctadl-ascent/src/query_engine/mod.rs` | `QueryFacts.native_function`, `QueryResult.native_steps`; `QueryFacts.query`; `QueryResult.paths`; dead fields go | 5n, 6, 7, 10 |
| `ctadl-ascent/src/query_engine/native_steps.rs` | new | 5n |
| `ctadl-ascent/src/query_engine/answer.rs` | new | 7 |
| `ctadl-ascent/src/query_engine/search.rs` | native steps per edge; caller of the stop; visibility; split | 5n, 2, 7, 10 |
| `ctadl-ascent/src/codegen/flowy.rs`, `codegen/tests.rs`, `index_engine_tests.rs` | fields; check on `paths` | 5n, 6, 10 |
| `ctadl-ascent/tests/integration/*.rs` | no profile; stated queries; new assertions; `query_contract.rs`; `absorbing_functions.rs` goes | 5b, 6, 8, 10, 11, 12, 13 |
| `xtask/src/regression.rs`, `xtask/src/assertions.rs` | one run per case | 5a |
| `xtask/src/cil/cases.rs`, `xtask/src/discovery.rs`, `nightly/` | stated query; pruned lines | 5a, 9, 10 |
| `docs/`, `README.md`, `goal.md` | documents | 14 |

Not touched: `sarif-canon` and the other Verus crates; `Phase::wants`, `RuleEmitter` and the
matcher (`ctadl-ascent/src/models/portcullis/emit.rs:155-173`); the endpoint digest
(`mod.rs:469-483`, `cli/mod.rs:894-910`); every CLI flag but `--sarif-profile`; the corpus
of `reference_parity.rs`; the readers of `ctadl-query-diff`, which still read what a file
written before this work may hold.

## Acceptance

- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
  `cargo test --workspace`.
- `cargo xtask regression`, every front end, and `scripts/verus.sh .`, in the Nix dev shell.
- `reference_parity` passes with no change under `frontends/ctadl-flowy/tests/semantics/` or
  to the `.tnt` files it reads.
- Against phase 0: time and peak footprint under `source -> each sink` and under the default
  are no worse than the phase 0 run. The suite timings of phase 10 were shown to the user.
- `grep -rn 'tainted_insn\|absorbing_functions\|external_function\|disabled_rules' ctadl-ascent/src`
  finds nothing, and no rule id but `C0001`, `C0003`, `C0004` is declared.
- `grep -rn 'SarifProfile\|sarif-profile\|CTADL0101' .` outside `target` finds nothing but
  `spec.md` and this plan.
- Every expected line removed from a nightly case is listed in a commit message.
- TaintBench: on the final tree, under `each source -> each sink`, every kind and kind pair
  that had a path in phase 0 has one, for all 38 apps, or each exception was reported to
  the user and accepted.
- `grep -rn 'find_endpoint_paths\|format_absorbing_function_results\|EndpointPath\|path-dropped-no-location\|droppedPaths' ctadl-ascent docs`
  finds nothing. `goal.md` is gone.
- `grep -rn 'any source to any sink' docs README.md ctadl-ascent/src` finds nothing.
- The citation grep of phase 14 is clean.
- `ctadl-ascent/zed-portcullis/` is gone.

## Deferred

- A closure mode: `ctadl query` writes what the sources reach (`reach_projection`), located, as
  phase 0's `C0002` did. The JNI cases' native-lines check then reads it, and
  `JNI_NATIVE_LINES_XFAIL` is emptied. How it is switched on (a flag of `ctadl query` or a
  query form) is open.

- Sharing dead states between the searches of an `each` form: one set of the states of every
  earlier search that ran to its end and found no target, which a later search does not
  enter. The answer and the chosen path are unchanged and the set is bounded by `V`. It
  changes D4's "searches do not share state". Decided after phase 10's measurements.
- Measuring the cost of native steps on large APKs whose native libraries are imported. No
  measurement so far covers it: the JNI regression cases are small, and of the TaintBench apps
  only `remote_control_smack` imports native libraries (three, for one ABI).
- A `diff-query` mode that compares what each form fixes (`intent.md:119`).
- Automated tree-sitter corpus tests, and bringing the tree-sitter grammar back in line with
  the PEG grammar where they already differ (`frame_store`, `frame_update`, `self`).
