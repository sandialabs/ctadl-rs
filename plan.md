# Honour sink labels in `ctadl query`: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec, names the
files each step changes and the tests that prove it. R* and D* numbers are the
spec's; the spec wins where the two disagree, except for the corrections below.
Each phase builds, passes the gate named in it, and is one commit.

Code, help text and documents never cite the spec's or this plan's numbers.

## Corrections to the spec

- P1. **The formatter's map is not keyed by an endpoint's own vertex.** D1
  says the endpoints at a vertex come from the map at
  `ctadl-ascent/src/query_engine/formatter.rs:2571-2582`. That map is keyed by
  *tainted* vertex: it holds, for each vertex, every endpoint whose taint
  reached it (`ctadl-ascent/src/query_engine/search.rs:743`,
  `search.rs:778-782`), not only the endpoints declared there. Read as is, a
  result would be credited with labels of sources upstream of its source
  vertex. This plan builds a second index, from the deduplicated endpoint list
  (`formatter.rs:2584-2587`), keyed by the endpoint's own vertex
  `(infunc, vertex.0, vertex.1)` and split by direction. It costs the number
  of endpoints, once.
- P2. **A result should borrow its endpoints, not hold copies.** D1 says a
  result keeps two sets of endpoints. Cloning them into each result makes
  memory grow with results × endpoints per vertex, where today it grows with
  results. This plan has a result keep its source vertex and sink vertex, and
  read the two endpoint slices from P1's index when it needs them. The sets
  are the same; R26 holds with nothing copied.
- P3. **The message follows `taintLabels`.** R8 says the `C0001` message text
  is as today; D2 says the message is built as today. It is built from the
  labels in `taintLabels` (`formatter.rs:3226`), so where R4 adds a label the
  text gains it. This plan keeps the construction, not the bytes.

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

## Phase 1: a `C0001` result carries all its labels (R1–R9, R11, R12, R26; D1, D2; P1–P3)

Depends on: 0.

**What.** Changes `ctadl query`'s output: `C0001` gains `sinkLabels`, and
`taintLabels`, `sourceFunctions` and `sinkFunctions` cover every endpoint at
the result's source vertex and sink vertex. The search, the set of results and
their code flows do not change.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:2584-2587` — after the
  endpoint list is built, index it by own vertex: for each vertex, its source
  endpoints and its sink endpoints, as borrowed references in content order
  (P1).
- `formatter.rs:2604-2607` — `results_by_path` maps a node sequence to its
  span key, source vertex and sink vertex (P2). A path includes its start and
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
  at the sink vertex. The message is built from `taintLabels` as today (P3).
- `formatter.rs:3238-3257` — `sourceFunctions` and `sinkFunctions` over the
  same endpoints; the comment at `formatter.rs:3240-3241` says what the two
  label properties hold.
- `formatter.rs:3259-3265` — `sinkLabels` is always written.
- `ctadl-ascent/tests/c/labels.c`, `labels.json` — new fixture, below.
- `ctadl-ascent/tests/integration/sink_labels.rs` — new;
  `ctadl-ascent/tests/integration/main.rs:6` registers it.

Not changed: `search.rs`, `find_endpoint_paths` (`formatter.rs:1637-1691`),
the other rules' properties (`formatter.rs:3112`, `formatter.rs:3500`),
`taintVertices` (`formatter.rs:3215-3224`).

**Tests.** New, in `ctadl-ascent/tests/integration/sink_labels.rs`, each
querying through `common::query`
(`ctadl-ascent/tests/integration/common.rs:120`) in the `human` profile:
- `cross_label_flow_carries_both_labels` — `labels.c` has a source function
  whose return reaches a sink function's argument. The model gives the source
  the kind `Net` and the sink the kind `Exec`. One `C0001` result, with
  `taintLabels == ["Net"]` and `sinkLabels == ["Exec"]` (R1, R11).
- `two_source_labels_on_one_vertex` — a second source function in `labels.c`
  has two source generators on its return, kinds `Net` and `File`. Its result
  has `taintLabels == ["File", "Net"]` (R4, R12).
- `two_sink_labels_on_one_vertex` — `ties.c` with `ties.json`: every `C0001`
  result has `sinkLabels == ["alpha", "zeta"]`, and its `taintLabels` is one
  of `["alpha"]`, `["zeta"]` (R3, R12).
- `labels_are_credited_by_vertex` — a third source function in `labels.c`
  returns a pointer, with a plain source of kind `Plain` on `Return.deref`
  and a saturating source of kind `Sat` on the same port; the sink takes a
  field read through the pointer, as in `ctadl-ascent/tests/c/ptrfield.c`, so
  only the saturating source reaches it. The result's `taintLabels` is
  `["Plain", "Sat"]` (R7). The test's comment says this is the known false
  positive.
- `sink_labels_present_on_every_path_result` — in each of the profiles that
  report paths, every `C0001` result of `ties.c` has a non-empty, sorted,
  duplicate-free `sinkLabels` (R3).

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

**Tests.** New proofs in `sarif-canon/src/smoke.rs`, using no admitted lemma:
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

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/formatter.rs` | endpoints by vertex; `sinkLabels`; complete `taintLabels` | 1 |
| `ctadl-ascent/tests/c/labels.c`, `labels.json` | new fixture | 1 |
| `ctadl-ascent/tests/integration/sink_labels.rs`, `main.rs` | new tests | 1 |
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
the nightly cases and `xtask/src/regression.rs`, which read no label property;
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
- No code, help text or document cites an R, D or P number.
