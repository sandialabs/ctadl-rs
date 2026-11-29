# Honour sink labels in `ctadl query`: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec, names the
files each step changes and the tests that prove it. R* and D* numbers are the
spec's; the spec wins where the two disagree.
Each phase builds, passes the gate named in it, and is one commit.

Code, help text and documents never cite the spec's or this plan's numbers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2 | 1 is the formatter, 2 is the `sarif-canon` statements; disjoint files |
| 2 | 3 | proves and implements against 2's statements |
| 3 | 4 | `ctadl-query-diff` reads and prints what 3 compares |
| 4 | 5, 6, 7 | 5 tests `diff-query` on 1's output; 6 and 7 are documents; disjoint files |

Phase 1 is the only phase that changes `ctadl query`'s output, so a
regression delta has one cause. Phases 2 and 3 split the Verus work into
statements and proofs, with a review between them. Phase 4 is the unverified
parser and printer, kept out of the proof phase's diff. Phase 5 needs both
halves: real output with `sinkLabels`, and a `diff-query` that reads it.
Documents close.

Phases in one wave run in separate worktrees, each with its own cargo target
directory, so no build replaces a binary another phase's tests are running.

`ctadl-query-diff/src/parse.rs` is edited by phases 2 and 4. Phase 2 only adds
`sink_labels: None` to its `Props` literals so the workspace builds; phase 4
owns the file.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression
    scripts/verus.sh .

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Records what the unchanged tree produces, for R2 and R26.

- Build `ctadl` and copy the binary outside the repo. It is the baseline
  `diff-query`: it does not read `sinkLabels`, so it compares new output with
  old output on everything else.
- Run `cargo xtask regression`. Keep the scratch root it prints (it holds each
  case's SARIF) by copying it outside the repo. Record the run's wall time.
- Record `grep -c find_annotated_path_to_set
  ctadl-ascent/src/query_engine/formatter.rs`: the number of path-search call
  sites in the formatter.

All output goes to files outside the repo. Nothing is committed.

**Gate.** `cargo test --workspace`, `cargo xtask regression` and
`scripts/verus.sh .` pass on the unchanged tree.

## Phase 1: a `C0001` result carries all its labels (R1–R9, R11, R12, R26; D1, D2)

Depends on: 0.

**What.** Changes `ctadl query`'s output: `C0001` gains `sinkLabels`, and
`taintLabels`, `sourceFunctions` and `sinkFunctions` cover every endpoint at
the result's source vertex and sink vertex. The search, the set of results and
their code flows do not change.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:2584-2587` — after the
  endpoint list is built, index it by own vertex: for each vertex, its source
  endpoints and its sink endpoints, as borrowed references in content order
  (D1).
- `formatter.rs:2604-2607` — `results_by_path` maps a node sequence to its
  span key, source vertex and sink vertex (D1). A path includes its start and
  its target (`ctadl-ir/src/graph/mod.rs:172-174`), so an entry has one vertex
  pair today and still has one.
- `formatter.rs:2614-2663` — the loop still tests each (source vertex,
  sink vertex) pair once (`formatter.rs:2635`) and runs the one search
  (`formatter.rs:2648-2651`). On a hit it records the two vertices. The label
  of the detail triple (`formatter.rs:2618`) is no longer bound.
- `formatter.rs:2712-2720`, `formatter.rs:2917-2931` — the located sites and
  the endpoint node and site sets read the endpoints at the result's two
  vertices.
- `formatter.rs:2886-2905`, `formatter.rs:3027-3048` — the source step and
  the sink step are pushed once per distinct call site of the endpoints at
  the vertex, not once per endpoint. `push_site_step` deduplicates only a
  step that has a location (`formatter.rs:2844`), so a step per endpoint
  would add steps where the site has none. Endpoints on one vertex share
  their call site (a call site is set only on the call-arg vertex built from
  it), so this is one step, as today.
- `formatter.rs:3206-3213` — `taintLabels` from the source endpoints at the
  source vertex; a new sorted, distinct `sinkLabels` from the sink endpoints
  at the sink vertex. The message is built from `taintLabels` as today (R8).
- `formatter.rs:3238-3257` — `sourceFunctions` and `sinkFunctions` over the
  same endpoints; the comment at `formatter.rs:3240-3241` says what the two
  label properties hold.
- `formatter.rs:3259-3265` — `sinkLabels` is always written.
- `ctadl-ascent/tests/c/labels.c`, `labels.json` — new fixture, below.
- `ctadl-ascent/tests/integration/sink_labels.rs` — new;
  `ctadl-ascent/tests/integration/main.rs:6` registers it.
- `ctadl-ascent/tests/integration/common.rs`, `step_props.rs`,
  `diff_query.rs`, `xtask/src/assertions.rs`, `regression.rs`, `android_icc.rs` — the
  label check and its callers, below.

Not changed: `search.rs`, `find_endpoint_paths` (`formatter.rs:1637-1691`),
the other rules' properties (`formatter.rs:3112`, `formatter.rs:3500`),
`taintVertices` (`formatter.rs:3215-3224`).

**Tests.**

A check on every query, beside the step check:
- `ctadl-ascent/tests/integration/common.rs:147` — a sibling of
  `step_properties_problem`, run by `common::query` (`common.rs:120`) on every
  SARIF a test in the binary writes: each `C0001` result has `taintLabels` and
  `sinkLabels`, each a non-empty, sorted array of distinct strings (R3). So
  every existing test checks it, in whatever profile it queries.
- `xtask/src/assertions.rs:229` — the same check beside
  `check_step_properties`, called where that is (five sites in
  `xtask/src/regression.rs`, one at `xtask/src/android_icc.rs:76`), so every
  regression case checks it too. Its unit tests sit beside
  `check_step_properties_rejects_a_bad_step` (`assertions.rs:526`).
- `ctadl-ascent/tests/integration/step_props.rs:245` —
  `check_rejects_a_bad_step` also removes `sinkLabels` from a result, empties
  it and unsorts it, and expects the new check to report each.

On the fixture `diff_query.rs` already queries in every profile:
- `ctadl-ascent/tests/integration/diff_query.rs`, new test
  `ties_results_carry_both_sink_labels` — reads `ties()`
  (`diff_query.rs:59`): in each profile that reports paths, every `C0001`
  result has `sinkLabels == ["alpha", "zeta"]` and `taintLabels` one of
  `["alpha"]`, `["zeta"]` (R3, R12). No second import of `ties.c`.

New, in `ctadl-ascent/tests/integration/sink_labels.rs`, for what no existing
fixture has. One import and index of `labels.c`, shared by the tests as
`ties()` is, queried through `common::query` in the `human` profile:
- `cross_label_flow_carries_both_labels` — `labels.c` has a source function
  whose return reaches a sink function's argument. The model gives the source
  the kind `Net` and the sink the kind `Exec`. One `C0001` result, with
  `taintLabels == ["Net"]` and `sinkLabels == ["Exec"]` (R1, R11).
- `two_source_labels_on_one_vertex` — a second source function in `labels.c`
  has two source generators on its return, kinds `Net` and `File`. Its result
  has `taintLabels == ["File", "Net"]` (R4, R12).
- `labels_are_credited_by_vertex` — a third source function in `labels.c`
  returns a pointer, with a plain source of kind `Plain` on `Return.deref`
  and a saturating source of kind `Sat` on the same port; the sink takes a
  field read through the pointer, as in `ctadl-ascent/tests/c/ptrfield.c`, so
  only the saturating source reaches it. The result's `taintLabels` is
  `["Plain", "Sat"]` (R7). The test's comment says this is the known false
  positive.

Existing, still passing unchanged: `cargo test --workspace`, in particular
`determinism.rs` (R9), `flowy_tests.rs` (R13), `diff_query.rs`, `cli.rs`.

Regression (R2): rerun `cargo xtask regression`; it passes. Then compare every
`*.sarif` under the new scratch root with the same file under phase 0's, using
phase 0's `ctadl diff-query`. Expected: no difference, except `taintLabels`
(and nothing else) on results whose source vertex has several source labels.
List each such case in the commit message. Any other difference fails the
phase.

Cost (R26): the `grep -c` of phase 0 is unchanged; no `QueryEndpoint` is
cloned into a result; each per-result loop costs the endpoints at the source
vertex plus those at the sink vertex, never their product; the regression's wall time is within noise of phase 0's.

**Gate.**

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression

and the SARIF comparison above.

**As built.**
- The label check applies to `C0001` results of `kind: "fail"` only
  (`ctadl-ascent/tests/integration/common.rs:187`,
  `xtask/src/assertions.rs:269`). `C0001` also writes an `open` or
  `notApplicable` result with no properties when no path is found; it has
  no source or sink vertex, so it carries neither label property. The spec's
  "never absent or empty on a `C0001` result" holds of the results that
  report a path.
- The xtask check is its own function, `check_label_properties`, called right
  after each `check_step_properties`; it reads the SARIF a second time. An
  extra unit test, `check_label_properties_ignores_other_results`, covers a
  `C0002` result and a no-path `C0001` result.
- `check_rejects_a_bad_step` also repeats a label in `taintLabels`, beside the
  three `sinkLabels` edits.
- The per-vertex index is a `BTreeMap<FlowNode, VertexEndpoints>`, read
  through `sources_at` and `sinks_at`; new helpers `distinct_labels` and
  `endpoint_sites_of`. A source or sink step is named by the first endpoint,
  in content order, at its call site.
- The SARIF comparison found no difference at all: no regression case has
  several source labels on one vertex. Before comparing, the script rewrites
  absolute `file://` URIs naming the phase 0 worktree to the phase 1 one;
  without that, 13 `Cil_*` files differed in those URIs alone. Regression
  wall time 3m46s against phase 0's 3m55s.
- Checked by hand with phase 0's binary: a model with only the `Plain` source
  of `labels.c` reports no `by_vertex` path, and with both reports
  `taintLabels` `["Sat"]`. So the `["Plain", "Sat"]` of the new test is the
  label false positive, not a new path.

## Phase 2: `sarif-canon` statements for `sinkLabels` (R10; D3)

Depends on: 0.

**What.** States what comparing `sinkLabels` means, before any of it is
proved or implemented. No behavior change: nothing reads the property yet.

`Props` gains `sink_labels: Option<Vec<A>>`, a bag of atoms, directly after
`labels`. The definitions gain it in the same position:

- `sarif-canon/src/types.rs:70-86` (`Props`), `types.rs:245-253` (`PropsV`),
  `types.rs:342-353` (the view); the doc at `types.rs:216-217` names it among
  the fields kept for endpoints.
- `sarif-canon/src/canon.rs:141-151` — `spec_canon_props` sorts it as it
  sorts `labels`.
- `canon.rs:202-232` — `spec_endpoints_result` keeps it, as it keeps
  `labels`; its doc says so.
- `sarif-canon/src/order.rs:152` — `ord_props` compares it second, after
  `labels`.
- `sarif-canon/src/theorems.rs:72-80` — `props_permuted` requires
  `opt_atoms_permuted` on it.

The contracts of `canon_props` (`canon.rs:933-943`), of `endpoints_result`
(`canon.rs:1085-1095`), of `cmp_props` (`order.rs:1281-1290`), of
`lemma_ord_props` (`order.rs:499-505`) and of
`lemma_props_permuted` (`theorems.rs:680-686`) keep their text; they say more
through the definitions. The top-level theorems are untouched.

Stubs, each marked `// STUB`:
- every `Props` literal gets `sink_labels: None` so the workspace builds:
  `canon.rs:945`, `canon.rs:1130`, `canon.rs:1239`, `canon.rs:1283`,
  `order.rs:1702`, `sarif-canon/src/u32_atoms.rs:123`,
  `sarif-canon/src/smoke.rs:72`, and
  `ctadl-query-diff/src/parse.rs:340`, `parse.rs:687`, `parse.rs:776`,
  `parse.rs:794`, `parse.rs:806`;
- a body that no longer verifies is admitted: expected in `canon_props`,
  `endpoints_result`, `cmp_props`, `lemma_ord_props` and
  `lemma_props_permuted`. `sarif-canon` has no admitted body today.

Nothing new is defined for the field. Each definition gains one line that
calls what `labels` calls: `spec_canon_atoms`, `ord_opt_atoms`,
`opt_atoms_permuted`. Phase 3 likewise calls `canon_opt_atoms`,
`cmp_opt_atoms`, `lemma_opt_atoms_permuted` and `lemma_strict_pair`, and adds
no lemma.

**Tests.** New proofs in `sarif-canon/src/smoke.rs`, using no admitted lemma.
No smoke proof there exercises a `Props` bag today: every example uses
`no_props()` (`smoke.rs:71`). The new ones are built from the helpers the
file has, and add none for bags or permutations: `calc_bag_sorted`
(`smoke.rs:180`) and `calc_bag_one` (`smoke.rs:208`) for canonical forms,
`calc_bag_rel_swap` (`smoke.rs:783`) and `calc_bag_rel_one` (`smoke.rs:766`)
for permutations. The one new spec helper is a `PropsV` that is `no_props()`
with `sink_labels` (and, for the last case, `labels`) set:
- not vacuous: `props_permuted` holds between props with `sink_labels`
  `Some([1, 2])` and `Some([2, 1])`, the rest equal (the hypothesis of
  `lemma_props_permuted`);
- passes: `spec_canon_props` takes `sink_labels` `Some([12, 11])` to
  `Some([11, 12])`; `spec_endpoints_result` of a result keeps its
  `sink_labels`; `ord_props` is not `Equal` on props that differ only in
  `sink_labels`, and puts `None` before `Some([])`;
- fails: `props_permuted` does not hold between `Some([1])` and `Some([2])`,
  nor between `None` and `Some([])`; the canonical forms of
  `{labels: [1], sink_labels: [2]}` and `{labels: [2], sink_labels: [1]}`
  differ, so the two bags are not one.

Existing, still passing: `cargo test -p sarif-canon -p ctadl-query-diff`
(the exec stubs leave `sink_labels` at `None` everywhere, so behavior is as
before).

**Gate.**

    scripts/verus.sh .
    cargo test --workspace
    grep -n STUB sarif-canon/src ctadl-query-diff/src -r    # the list above, nothing else

**Review.** The user checks the definitions and smoke tests against R10 and D3
before phase 3 starts.

**As built.**
- `no_props()` (`smoke.rs:72`) gets `sink_labels: None` with no `// STUB`
  marker: `None` is its final value, and phase 3 may not change `smoke.rs` yet
  must leave no marker.
- The literals at `canon.rs:1294` and `parse.rs:811` end in a struct update
  (`..no_props()`, `..none.clone()`) and would build without the field; they
  get an explicit `sink_labels: None, // STUB` anyway, so phases 3 and 4 find
  them.
- `smoke_sink_labels_sorted` also needs `reveal_with_fuel(insert_sorted, 2)`;
  `calc_bag_one` alone does not sort a two-element bag. No helper was added.
- The one spec helper is `label_props(labels, sink_labels)`, `no_props()` with
  both label fields set.
- The admitted bodies are exactly the five expected; each was checked to fail
  without its `admit()`.

## Phase 3: `sarif-canon` proofs and code for `sinkLabels` (R10; D3)

Depends on: 2.

**What.** Fills in against phase 2's statements. It may add helper lemmas and
proof blocks and replace stubs and admitted bodies. It does not change a
definition, a contract or a smoke test of phase 2. If a statement is false or
unprovable it stops and reports; the change is the user's call.

**Files.**
- `sarif-canon/src/canon.rs:945` — `canon_props` sorts `sink_labels` with
  `canon_opt_atoms`.
- `canon.rs:1130` — `endpoints_result` keeps `c.props.sink_labels`.
- `sarif-canon/src/order.rs:1292` — `cmp_props` compares it second.
- `order.rs:507-526` — `lemma_ord_props`: one more `lemma_strict_pair` and one
  more component in the key tuple.
- `sarif-canon/src/theorems.rs:688` — `lemma_props_permuted`: one more
  `lemma_opt_atoms_permuted`.
- `order.rs:1493-1501`, `order.rs:1588-1596`, `order.rs:1702-1710`,
  `order.rs:1742-1748` — the test mirror `MProps`, `m_result`, the generator
  and the mutation step gain the field.
- `canon.rs:1239`, `canon.rs:1283` — the test values; the example result gets
  an unsorted `sink_labels` and its expected form the sorted one.

**Tests.**
- Existing, extended: `cmp_result_matches_derived_ord` (`order.rs:1731`) now
  draws and mutates `sink_labels`; the canonical-form example in `canon.rs`
  checks it is sorted, and kept when only endpoints are compared.
- Phase 2's smoke proofs pass unchanged.

**Gate.**

    scripts/verus.sh .
    cargo test -p sarif-canon
    cargo test --workspace
    grep -rn 'STUB\|admit()\|assume(' sarif-canon/src    # nothing

The controller diffs `types.rs`, `smoke.rs` and the `spec fn`s named in phase 2
against phase 2's commit: no change.

**As built.**
- `canon.rs` has no example with an expected form: its one test compares two
  canonicalizations. The shared `result()` helper gets `sink_labels`
  `[22, 21]`, and a new test, `label_bags_sorted_and_kept_for_endpoints`,
  checks both label bags come out sorted with and without the endpoints rule,
  and that the endpoints rule did run.
- `u32_atoms.rs` keeps `sink_labels: None` and loses only the marker: that
  fixture sets every `Props` field, `labels` included, to `None`.
- No helper lemma was needed.

## Phase 4: `diff-query` reads and prints `sinkLabels` (R10; D3)

Depends on: 3.

**What.** `ctadl diff-query` compares, prints and keeps `sinkLabels`. A file
without the property parses to `None`, as today.

**Files.**
- `ctadl-query-diff/src/parse.rs:338-363` — `props` reads `sinkLabels` as it
  reads `taintLabels`; the remaining `// STUB` literals in tests get real
  values or lose the marker.
- `ctadl-query-diff/src/render.rs:161` — prints `sinkLabels` after
  `taintLabels`.
- `ctadl-query-diff/src/tests.rs`, and the tests in `parse.rs`.

**Tests.** New or extended, beside their `taintLabels` twins:
- `parse.rs` (near `parse.rs:908`, `parse.rs:1113-1117`, `parse.rs:1138-1139`):
  a changed element of `sinkLabels` is a difference; `[]` differs from absent;
  a non-array or a non-string element is the same parse error `taintLabels`
  gives.
- `tests.rs` (near `tests.rs:55`, `tests.rs:299`): two files whose
  `sinkLabels` are permutations compare equal; a file with the property
  against the same file without it is one removed and one added result; two
  files that both lack it compare equal; under `--endpoints-only` a changed
  `sinkLabels` is still reported; the JSON report prints the key.

**Gate.**

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    grep -rn STUB sarif-canon/src ctadl-query-diff/src    # nothing

**As built.**
- The parse fixture's path result gains `"sinkLabels": ["S"]`, so the parse
  tests have a value to read and edit. The all-`None` props keeps `None`; the
  two literals that ended in `..none.clone()` lose the field.
- The parse cases join the existing tables (`kept_fields_matter`,
  `bad_inputs_error`) and `absent_and_empty_differ` loops over both label
  keys. The `tests.rs` cases are one test, `sink_labels_compared`, which also
  checks the JSON report.
- The JSON report reuses the printed rows, so `render.rs` changes once.
  `--endpoints-only` needed nothing in `ctadl-query-diff`. The `diff-query`
  help names no properties, so it does not change.

## Phase 5: `diff-query` on real output with `sinkLabels` (R10; D3)

Depends on: 1, 4.

**What.** Tests only. The metamorphic tests of `diff-query` run on what
`ctadl query` now writes.

**Files.**
- `ctadl-ascent/tests/integration/diff_query.rs:511` — the shuffle covers
  `sinkLabels`. `ties.json` gives every path result two sink labels, so the
  shuffle has something to reorder.
- `diff_query.rs:714` — `sinkLabels` joins the properties of which one must
  have been reordered.
- `diff_query.rs` — new test `changed_sink_labels_reported`: in each profile
  that reports paths, replacing one element of a `C0001` result's `sinkLabels`
  is reported as that result removed and added, with and without
  `--endpoints-only`; removing the property from every result of both files
  reports no difference.

**Tests.** As above; the rest of `diff_query.rs` passes unchanged.

**Gate.**

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace

## Phase 6: `docs/query.md` and the design documents (R17, R19–R25; D5)

Depends on: 1.

**What.** Documents only.

**Files.**
- `docs/query.md` — new. Three parts, in this order (D5):
  1. the contract: the sets, live and witnessed label pairs, the three
     clauses, the consequences and refinement by splitting labels, moved from
     `goal.md:19-92`, with `P` all pairs; how to read `Wit(R)` off a SARIF
     file, as the union over `C0001` results of `taintLabels × sinkLabels`
     (R22); stated for the profiles that report paths;
  2. what the engine does beyond the contract, marked as not promised: a path
     for each sink vertex a source label reaches (R23);
  3. the deviations, each naming the clause it breaks (R24): a label credited
     by vertex that no flow supports; a path dropped for want of a location,
     reported by `CTADL0103`; the `machine` profile, which reports no paths.
- `goal.md:19-92` — replaced by a pointer to `docs/query.md`; the sections
  that use the definitions refer to it (R25). `goal.md:104-108` and
  `goal.md:130-132` say a `C0001` result carries its sink labels and that
  grouping sinks by label in the search is left to the step that needs it
  (R19). `goal.md:199-202` already records the decision on `P`.
- `docs/spec.md:196` (section 4.3) — every source label pairs with every sink
  label. `docs/spec.md:221-229` (section 4.5) — a `C0001` result carries its
  source labels as `taintLabels` and its sink labels as `sinkLabels`, with a
  pointer to `docs/query.md` for the guarantee (R17, R25).
- `docs/limitations.md:78` — beside the saturating-sources row of the
  register, a row for the label a plain source lends a result that only a
  saturating source on the same vertex reaches (R20).

**Tests.** None run on documents. Check by hand that every `path:line` and
link in the new and changed text resolves, and that
`grep -n 'Live\|Wit(R)' goal.md` shows uses, not definitions.

**Gate.** `cargo test --workspace` (unchanged code), and the checks above.

**As built.**
- `R` in `docs/query.md` is the `C0001` results of `kind: "fail"`; the no-path
  `open` or `notApplicable` result has no labels and is not in it.
- The label false positive is stated as breaking clause (1) read per label:
  the sets take a source as a vertex, so in their terms the pair is live.
- `goal.md` keeps a one-sentence gist of the guarantee before its pointer to
  `docs/query.md`; no definition or clause stays. It drops its citation of
  the "same kind" sentence that phase 7 removes; the controller fixed the two
  further citations at `goal.md:133` and `goal.md:140` after phase 7 landed.
- `docs/query.md` adds that absence is exact about the index, not the
  program; that a model splits labels today by giving its endpoints different
  kinds; and the separate-vocabulary convention.
- The `CTADL0103` drop is now at `formatter.rs:3205-3212` and
  `formatter.rs:3302-3306`, its notification at `formatter.rs:826-841`.
- Not listed as a deviation: the one-bit call/return matching row of
  `docs/limitations.md`, which may also break clause (1). Left for the user.

## Phase 7: model-facing text (R13–R16, R18; D4)

Depends on: 1, 4.

**What.** User-facing text and two comments. The only code change is the
string `ctadl init-model` writes.

**Files.**
- `docs/portcullis.md:44-45`, `:391-392`, `:841-842` — the three "same kind"
  statements go. In their place: a flow from any source to any sink is
  reported; a kind names what the source or the sink is (R14). One of the
  three places states the convention: a source label names what an adversary
  controls, a sink label the effect of reaching the sink, and a model should
  not use one label for both; nothing checks it (R15).
- `docs/portcullis.md:30`, `:34` and `README.md:29`, `:33` — the example's
  sink gets its own kind (the source stays `UserInput`; the sink becomes, say,
  `CommandInjection`) (R15).
- `ctadl-ascent/src/main.rs:970-971` — the template's comment no longer says
  the kinds must match (R16). `main.rs:972`, `:979` — its source and sink use
  different kinds (R15).
- `docs/debugging.md:250-253` — `sinkLabels` among the compared properties.
  `docs/debugging.md:300-301` — and among those `--endpoints-only` keeps. One
  sentence says which properties hold source labels (`taintLabels` on
  `C0001`), which sink labels (`sinkLabels`), and which a mixture
  (`taintVertices`, `taintLabels` on `C0002`, `taintedFormals`) (R18).
- `ctadl-ascent/src/codegen/flowy.rs:215-221` and
  `frontends/ctadl-flowy/src/lib.rs:65-66` — the comments say the same-label
  rule is the test language's, not the query's (D4). The filters at
  `flowy.rs:150-156`, `flowy.rs:222-225` and `flowy.rs:541-548` do not change
  (R13).

**Tests.**
- Existing, still passing: the test that the loader accepts the template
  (`ctadl-ascent/src/main.rs:1470`); `flowy_tests.rs` unchanged (R13).
- `grep -rn 'same .\?kind' docs README.md ctadl-ascent/src/main.rs` finds no
  statement that kinds must match.

**Gate.**

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace

**As built.**
- The convention is stated in full once, in the `kind` bullet of
  `docs/portcullis.md`; the tips bullet echoes it ("Keep source kinds and
  sink kinds apart"), and the `init-model` template comment states it in one
  line. The `kind` bullet also names `taintLabels` and `sinkLabels`.
- The template's sink kind is `sql_injection`; the source stays `input_data`.
- `docs/deprecated-json-model-generators.md:1048-1049` also said kinds must
  match; the plan's grep pattern missed it. The controller fixed it, with the
  `goal.md` citations, in a separate commit.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/formatter.rs` | endpoints by vertex; `sinkLabels`; complete `taintLabels` | 1 |
| `ctadl-ascent/tests/c/labels.c`, `labels.json` | new fixture | 1 |
| `ctadl-ascent/tests/integration/sink_labels.rs`, `main.rs` | new tests | 1 |
| `ctadl-ascent/tests/integration/common.rs`, `step_props.rs`, `diff_query.rs` | label check on every query; `ties` assertion | 1 |
| `xtask/src/assertions.rs`, `regression.rs`, `android_icc.rs` | label check on every regression case | 1 |
| `sarif-canon/src/types.rs`, `canon.rs`, `order.rs`, `theorems.rs`, `smoke.rs`, `u32_atoms.rs` | `sink_labels` stated | 2 |
| `sarif-canon/src/canon.rs`, `order.rs`, `theorems.rs` | proved and implemented | 3 |
| `ctadl-query-diff/src/parse.rs` | literals only | 2 |
| `ctadl-query-diff/src/parse.rs`, `render.rs`, `tests.rs` | read, print, test | 4 |
| `ctadl-ascent/tests/integration/diff_query.rs` | metamorphic tests | 5 |
| `docs/query.md` | new | 6 |
| `goal.md`, `docs/spec.md`, `docs/limitations.md` | pointers and new state | 6 |
| `docs/portcullis.md`, `README.md`, `docs/debugging.md` | kinds, label properties | 7 |
| `ctadl-ascent/src/main.rs` | `init-model` template | 7 |
| `ctadl-ascent/src/codegen/flowy.rs`, `frontends/ctadl-flowy/src/lib.rs` | comments | 7 |

Not touched: `ctadl-ascent/src/query_engine/search.rs` (R8);
`find_endpoint_paths` and the flowy filters (R13); `ctadl-ascent/tests/c/ties.json`;
the nightly cases;
`multiset-diff`, `index-canon`, `order-laws`.

## Acceptance

- `scripts/check-all.sh` passes: format, clippy, `cargo test --workspace`,
  `cargo xtask regression`, the release reader tests and `scripts/verus.sh .`.
- R2: the SARIF comparison of phase 1, rerun on the final tree against phase
  0's scratch root with phase 0's binary, shows only the `taintLabels`
  differences phase 1 listed.
- R26: the count of path-search call sites in `formatter.rs` equals phase 0's;
  the regression's wall time is within noise of phase 0's.
- R10: the final `ctadl diff-query` on phase 0's SARIF against itself reports
  no difference; on a final-tree SARIF against itself, none.
- `grep -rn 'STUB\|admit()\|assume(' sarif-canon ctadl-query-diff` finds
  nothing.
- `grep -rn 'same .\?kind' docs README.md ctadl-ascent/src/main.rs` finds no
  statement that kinds must match.
- No code, help text or document cites an R or D number.
