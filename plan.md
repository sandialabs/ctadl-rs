# Optional labels (kinds): implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of making kinds optional, names the files
each step changes and the tests that prove it. R*/D* numbers are the spec's; where this plan
and the spec disagree the spec wins. Each phase
builds, passes the gate named in it, and is one commit.

Code and user-facing text (`--help`, error messages, the model template, docs) never cite a
requirement, design or phase number from the spec or this plan.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1 | the Verus statements of D4, with the edits to `ctadl-query-diff` that the new types force; then the user's review |
| 2 | 2, 3 | 2 proves the statements (only `sarif-canon`); 3 finishes `diff-query` (only `ctadl-query-diff`, `main.rs` help and two test files) |
| 3 | 4 | the formatter writes the new shape and messages; needs 3, which reads the array |
| 4 | 5 | kinds become a set and endpoints merge; shares `ctadl-ascent/src/query_engine/formatter.rs` with 4 |
| 5 | 6 | `reach_projection` per source; needs 5's types |
| 6 | 7 | `kind` loses its default; needs 5 to hold "no kind" and 4's relaxed checks; shares `ctadl-ascent/tests/integration/query_contract.rs` with 6 |
| 7 | 8 | docs, last, when the behavior is final |

`diff-query` goes first because it must read both `taintVertices` shapes before the formatter
writes the new one: the integration tests diff live output. The formatter's shape and messages
(Phase 4) are split from the merge (Phase 5) so that each output delta has one cause, and the
merge lands while every endpoint still has a kind, so R10 is checked before any endpoint can be
unlabelled. Phase 6 is split from 5 so that a parity-corpus delta is attributable to the search
loop alone. Phase 7 is the only phase that removes the default. Phase 2 touches nothing outside
`sarif-canon/src`, so it may still be running while Phases 4 to 7 proceed; Phase 8 waits for it.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression
    scripts/verus.sh .

`cargo xtask regression` and `scripts/verus.sh` need the Nix dev shell. Do not build into a
target directory a test run is using; give a long run its own.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record the "before" for R10 and for the memory cost of Phase 5 on the unchanged tree. All output goes to a
directory outside the repo, named in the phase's report, never in a committed file.

- Run the five test commands and keep their logs. Note any test that already fails.
- For each C fixture with a model, `callsmear`, `labels`, `pointers`, `ptrfield`, `ties`, `xfer`
  under `ctadl-ascent/tests/c/`: import, index with the model, and query with the model under
  each of `source -> sink`, `source -> each sink`, `each source -> sink`,
  `each source -> each sink`. Keep the 24 SARIF files. Keep the exact commands in a script
  beside them, so Acceptance reruns them.
- Run `cargo xtask regression` under `/usr/bin/time -l` and keep the wall time and peak
  footprint. Keep the wall time of
  `cargo test -p ctadl-ascent --test integration reference_parity` and of
  `cargo test -p ctadl-ascent --test integration query_contract`.

**Gate.** The logs and the 24 files exist. No commit.

## Phase 1: Verus statements for label pairs and `taintVertices` (R17, R19, D4)

Depends on: 0.

**What.** Write every statement D4 changes in `sarif-canon`, before any of it is proved: the
types, the spec functions, each verified function's contract, and the theorem signatures. Exec
bodies are real, working code marked `#[verifier::external_body]`; lemma and theorem bodies
whose proof breaks are admitted. Because the types change, `ctadl-query-diff` stops compiling,
so this phase also makes the forced edits there and flips the tests that pin the refusal. This
changes `--label-pairs-only` behavior (R17) with unproved code; Phase 2 proves it.

**Files.**
- `sarif-canon/src/types.rs:67-88` — `Props.vertices` becomes `Option<Vec<A>>`, a bag of
  atoms; `PropsV` and `Props::view` follow (`opt_seq`, already used for `labels`). `Keyed`
  (`sarif-canon/src/types.rs:58-65`) stays for `tainted_formals`; its doc drops
  `taintVertices`. `Error::NoLabels` (`sarif-canon/src/types.rs:232-234`) goes.
- `sarif-canon/src/canon.rs:146` — `spec_canon_props` takes `vertices` through
  `spec_canon_atoms` (`sarif-canon/src/canon.rs:116-123`), reused; `canon_props`
  (`sarif-canon/src/canon.rs:951`) calls `canon_opt_atoms`
  (`sarif-canon/src/canon.rs:868-885`), reused. `spec_endpoints_result` keeps
  `vertices: None`.
- `sarif-canon/src/order.rs:152-176` — `ord_props` orders `vertices` as it orders `labels`;
  `cmp_props` (`sarif-canon/src/order.rs:1312`) follows. `lemma_ord_props`
  (`sarif-canon/src/order.rs:502-535`) is admitted if it no longer checks.
- `sarif-canon/src/theorems.rs:73-82` — `props_permuted` relates `vertices` by
  `opt_atoms_permuted` (`sarif-canon/src/theorems.rs:56-58`), reused. The texts of
  `theorem_canon_invariant` and `theorem_diff_empty_iff_equal` do not change; they now speak
  of a bag of vertices through these definitions. `lemma_props_permuted`
  (`sarif-canon/src/theorems.rs:682-696`) is admitted if it no longer checks.
- `sarif-canon/src/label_pairs.rs:29-58` — `LabelRow.labels` and `.sink_labels` become
  `Vec<Option<A>>`; `LabelRowV` holds `Seq<Option<A>>`.
- `sarif-canon/src/label_pairs.rs:65-75` — `spec_wit` returns `ISet<(Option<A>, Option<A>)>`:
  `p` is witnessed when some path row's `labels` contains `p.0` and its `sink_labels` contains
  `p.1`. `spec_lacks_labels` (`sarif-canon/src/label_pairs.rs:77-83`) goes.
- `sarif-canon/src/label_pairs.rs`, new — `spec_side(xs: Option<Seq<A>>) -> Seq<Option<A>>`:
  `seq![None]` when `xs` is `None` or empty, else `xs` mapped through `Some`; and exec
  `side(xs: Option<Vec<A>>) -> Vec<Option<A>>` ensuring `r@ == spec_side(opt_seq(xs))`. New
  because nothing states `X'` of R17; D4 leaves the mapping to the driver, and this puts it
  under the proof so R19's "for every input" covers it. The driver calls it.
- `sarif-canon/src/label_pairs.rs:91-116` — `label_pairs` returns
  `Vec<(Option<A>, Option<A>)>`, no `Result`. It ensures
  `strictly_sorted(ord_pair(ord_opt(oa), ord_opt(oa)), r@)` and
  `r@.to_iset() == spec_wit(rule, fail, rows@.map_values(|x: LabelRow<A>| x@))`. `ord_opt`
  (`sarif-canon/src/order.rs:272-274`) and `ord_pair` (`sarif-canon/src/order.rs:276-282`)
  are reused; no new order is defined.
- `sarif-canon/src/u32_atoms.rs:113-153` — `label_pairs_u32` and `cmp_pair_u32` restated over
  `(Option<u32>, Option<u32>)` with the same order.
- `sarif-canon/src/theorems.rs:1310-1347` — `theorem_label_pairs_diff` restated over
  `(Option<A>, Option<A>)` and `ord_pair(ord_opt(oa), ord_opt(oa))`; its four conclusions keep
  their text. It never had a refusal branch: the refusal was in `label_pairs`'s contract.
- `sarif-canon/src/lib.rs:30-35` — the crate doc no longer says a file is refused.
- `sarif-canon/src/smoke.rs` — see Tests.
- `ctadl-query-diff/src/parse.rs:407-409`, `ctadl-query-diff/src/parse.rs:463-485` — `taintVertices` is still read only as
  an object here; its values are concatenated, then sorted and deduped (D4), into
  `Vec<u32>`. `keyed` stays for `taintedFormals`.
- `ctadl-query-diff/src/render.rs:167-170` — prints `taintVertices` with `atoms`
  (`ctadl-query-diff/src/render.rs:30-32`), reused.
- `ctadl-query-diff/src/driver.rs:164-208` — `take_label_pairs` returns the pairs, not a
  `Result`; each side goes through `side`, after the existing sort-and-dedup `set`.
  `ctadl-query-diff/src/driver.rs:117-123` renders a `None` label as JSON `null` (R17) and
  orders samples with `None` first.
- `ctadl-query-diff/src/lib.rs:12-18`, `ctadl-query-diff/src/lib.rs:48-81` — `ErrorKind::NoLabels` and both `NoLabels`
  arms of `Display` go; the module doc drops the refusal.
- `ctadl-query-diff/src/report.rs:55-56` — the doc says a side with no label prints `null`.

**Tests.**
- Smoke, `sarif-canon/src/smoke.rs`, using no admitted fact, in the file's existing
  "Not vacuous:" / "Passes:" / "Fails:" form:
  - *extends* `smoke_label_pairs_requires` (`sarif-canon/src/smoke.rs:1567`) — not vacuous:
    `label_pairs_u32`'s and `theorem_label_pairs_diff`'s hypotheses hold on concrete lists that
    include a `None`.
  - *extends* `smoke_wit_other_rows_add_nothing` (`sarif-canon/src/smoke.rs:1627`) — fails: a
    row with an empty bag on a side witnesses nothing, so "an empty side witnesses `⊥`" is
    false of `spec_wit` alone and true only through `spec_side`.
  - *replaces* `smoke_lacks_labels` (`sarif-canon/src/smoke.rs:1648`) with `smoke_side` —
    passes: `spec_side(None) == spec_side(Some(seq![])) == seq![None]`,
    `spec_side(Some(seq![a])) == seq![Some(a)]`; and the row `(spec_side(None),
    spec_side(Some(seq![x])))` witnesses exactly `{(None, Some(x))}`.
  - *extends* `smoke_repeat_not_strictly_sorted` (`sarif-canon/src/smoke.rs:1680`) — passes:
    `(None, Some(x))` is below `(Some(a), Some(x))`; fails: `[(Some(a), x), (None, x)]` is
    strictly sorted.
  - *extends* the sink-labels section (`sarif-canon/src/smoke.rs:1481-1493`) with `vertices` —
    passes: two `Props` whose `vertices` are permutations are `props_permuted`; fails: a
    repeated vertex equals a single one (a bag, not a set, so the parser's dedup is what gives
    R17's set).
  - `no_props` (`sarif-canon/src/smoke.rs:72-83`) and the helpers `lrow`, `prow`, `wit`
    (`sarif-canon/src/smoke.rs:1528-1545`) are retyped; `lacks` goes.
- `sarif-canon` cargo tests: `absent_list_refused` (`sarif-canon/src/label_pairs.rs:382`)
  becomes a case of `empty_list_no_pairs` (`sarif-canon/src/label_pairs.rs:372`): an empty bag gives no pairs and
  `side(None)` gives `[None]`. The `Keyed` vertices in `sarif-canon/src/canon.rs:1292-1301`, `order.rs`'s
  `MProps`/`Gen` (`sarif-canon/src/order.rs:1505-1514`, `sarif-canon/src/order.rs:1698-1705`, `sarif-canon/src/order.rs:1762`) and
  `sarif-canon/src/u32_atoms.rs:168-177` are retyped.
- `ctadl-query-diff/src/tests.rs`:
  - `label_pairs_refused` (`ctadl-query-diff/src/tests.rs:1139-1208`) is rewritten in place as `label_pairs_absent_is_none`:
    `no_sink`, `no_taint` and `both` are no error and witness `(a, null)`, `(null, b)`,
    `(null, null)`; `diff(bad, bad)` is identical.
  - *extends* `label_pairs_empty_is_no_error` (`ctadl-query-diff/src/tests.rs:1110`) — `[]` on a side now gives a pair with
    `null`, equal to the absent case, and **differs** from a file with no path results (R20:
    a run with a path and a run with none differ).
  - `label_pairs_errors` (`ctadl-query-diff/src/tests.rs:1270`) loses its `refused_*` cases (`ctadl-query-diff/src/tests.rs:1330-1356`).
  - *extends* `label_pairs_text` (`ctadl-query-diff/src/tests.rs:1360`) and `label_pairs_json` (`ctadl-query-diff/src/tests.rs:1413`) with one row whose
    side is `null`.
- `ctadl-query-diff/src/parse.rs` tests: `reads_kept_fields` (`ctadl-query-diff/src/parse.rs:853-856`) expects the vertex
  list; `kept_fields_matter` (`ctadl-query-diff/src/parse.rs:985-992`) keeps its value edits and its key-only edit becomes
  "no difference".
- `ctadl-ascent/tests/integration/diff_query.rs:1873-1906`
  (`label_pairs_refuses_missing_sink_labels`) becomes `label_pairs_missing_sink_labels_is_none`:
  no error, and the pairs have a `null` sink. `wit()` (`ctadl-ascent/tests/integration/diff_query.rs:1520-1546`) returns `null` for an
  absent list instead of panicking.
- `ctadl-ascent/tests/integration/cli.rs:1683-1770` (`diff_query_label_pairs_exit_codes`): the
  `unlabelled` file exits 1 against the labelled one and 0 against itself, not 2.
- Existing, still passing unchanged: every other `diff-query` test.

**Gate.**

    scripts/verus.sh .
    cargo test -p sarif-canon -p ctadl-query-diff
    cargo test --workspace
    cargo clippy --workspace -- -Dwarnings && cargo fmt --all -- --check
    ! grep -rn 'NoLabels\|spec_lacks_labels' sarif-canon ctadl-query-diff ctadl-ascent

The phase's report lists every `external_body` and admitted body it left.

**Review.** The user checks the statements against R17 and R19 before Phase 2 starts:
`spec_side`, `spec_wit`, the contracts of `side`, `label_pairs` and `label_pairs_u32`,
`theorem_label_pairs_diff`, and the three definitions that now treat `vertices` as a bag.

**As built.**
- Nothing is admitted. `lemma_ord_props`, `lemma_props_permuted` and
  `theorem_label_pairs_diff` needed only type-level edits and verify. Only `side` and
  `label_pairs` (`sarif-canon/src/label_pairs.rs:79`, `sarif-canon/src/label_pairs.rs:124`) are
  `external_body`. `label_pairs_u32` and `cmp_pair_u32` verify as stated, and `cmp_pair_u32`
  compares through `cmp_opt_atom`.
- `lemma_strict_opt` and `cmp_opt_atom` became `pub(crate)` here, not in Phase 2, because the
  smoke tests and `label_pairs`'s body need them.
- `side` takes `A: Copy`.
- In the smoke tests, `prow` takes raw bags and `lrow` reads its lists through `spec_side`.
  `calc_contains` is generic. New: `smoke_vertices_permuted_holds` and
  `smoke_vertices_bag_not_set`.
- In `label_pairs_absent_is_none`, `both` is one path result lacking both lists. The old
  two-result case is kept as `mixed`, and `both_rev` is dropped.
- In `kept_fields_matter`, the old `{"M": [...]}` edit also drops a vertex, so it stays a value
  edit. Two key-only edits are added that make no difference: one relabels, one splits the
  vertices across two keys with a repeat.
- `ctadl-query-diff/src/driver.rs` renames a local closure `side` to `split` so it does not
  shadow the imported `side`.
- Left for later phases: the `Mode::LabelPairs` doc and the `main.rs` help still mention
  refusal (Phase 3). The crate doc's "Every proof is complete" is false until Phase 2.
- `canon.rs`, `order.rs` and `theorems.rs` held no `external_body`, `admit()` or `assume(` at
  Phase 0, so for them Phase 2's gate means zero.

## Phase 2: prove the statements (R19)

Depends on: 1.

**What.** Verify the exec bodies and prove the admitted lemmas and theorems of Phase 1. No
behavior change. This phase fills in; it does not restate. It may add helper definitions,
lemmas, proof blocks and loop invariants, and replace `external_body` and admitted bodies. It
does not change a statement of Phase 1. If a statement is false or cannot be proved, it stops
and reports, and the change is the user's call. The controller diffs the statements against
Phase 1's commit.

**Files.** Only `sarif-canon/src/`.
- `label_pairs.rs` — `side`, `label_pairs`, `push_product`, `push_row`, `witnesses`
  (`sarif-canon/src/label_pairs.rs:216-321`). The sort and dedup stay `sort_by`
  (`sarif-canon/src/sort.rs:70-83`) and `dedup_sorted` (`sarif-canon/src/prims.rs:258-364`),
  reused at `Option<A>` pairs.
- `order.rs` — `lemma_strict_opt` (`sarif-canon/src/order.rs:315-340`) and `cmp_opt_atom`
  (`sarif-canon/src/order.rs:796-813`) exist and are private; widen them to `pub(crate)` and
  reuse them with `lemma_strict_pair` (`sarif-canon/src/order.rs:342-370`). `lemma_ord_props`
  is repaired.
- `theorems.rs` — `lemma_props_permuted` uses `lemma_opt_atoms_permuted`
  (`sarif-canon/src/theorems.rs:669-680`), reused; `theorem_label_pairs_diff`'s proof.
  `lemma_keyeds_permuted` stays for `tainted_formals`.
- `sarif-canon/src/u32_atoms.rs` — `label_pairs_u32`, `cmp_pair_u32`.

**Tests.** Existing, still passing unchanged: the smoke tests and cargo tests of Phase 1.

**Gate.**

    scripts/verus.sh .
    cargo test -p sarif-canon
    ! grep -rn 'external_body\|admit()\|assume(' sarif-canon/src/label_pairs.rs sarif-canon/src/u32_atoms.rs
    git diff <phase-1-commit> -- sarif-canon/src | grep -n '^[-+].*\(requires\|ensures\|spec fn\)'

The last command's output is read by the controller: every line must be a helper added, not a
Phase 1 statement changed. For `sarif-canon/src/canon.rs`, `order.rs` and `theorems.rs`, which held
`external_body` or `assume` before this work, the gate is that the count of each is no higher
than at Phase 0.

**As built.** Only `sarif-canon/src/label_pairs.rs` changed: `side` and `label_pairs` verify,
reusing `push_product`, `push_row`, `witnesses`, `sort_by`, `dedup_sorted`, `lemma_strict_opt`
and `lemma_strict_pair` as they were. `order.rs`, `theorems.rs` and `u32_atoms.rs` needed
nothing more (see Phase 1's note). The crate doc's "Every proof is complete" is now true and
did not change. The statement diff against Phase 1 shows only a `broadcast use` line, which
matches the grep because its lemmas are named `*_ensures`. Proved in a separate worktree and
cherry-picked.

## Phase 3: `diff-query` reads the array and says what an empty side means (R17, D4)

Depends on: 1.

**What.** The parser accepts `taintVertices` as an array of vertices as well as the older
object. The help and docs strings stop mentioning refusal. Additive: no output that parses
today compares differently.

**Files.**
- `ctadl-query-diff/src/parse.rs:407-409` — `taintVertices` is an array of strings, read with
  `strings` (`ctadl-query-diff/src/parse.rs:441-459`) and `without_call_site`
  (`ctadl-query-diff/src/parse.rs:487-512`), both reused, or an object read as in Phase 1.
  Either way the list is sorted and deduped. The error text for neither shape names both.
- `ctadl-query-diff/src/driver.rs:29-33` — `Mode::LabelPairs` doc: an absent or empty list
  counts as no label.
- `ctadl-ascent/src/main.rs:185-195` — `--label-pairs-only` help: an empty or absent
  `taintLabels` or `sinkLabels` counts as "no label", which pairs like a label; no refusal.
  `ctadl-ascent/src/main.rs:121-122` — the exit-2 list drops the label case.

**Tests.**
- *extends* `reads_kept_fields` (`ctadl-query-diff/src/parse.rs:853`): the same document with
  `taintVertices` as an array, and as an object with two keys holding the same vertices, gives
  the same `Props` (R20: the older keyed form equals the array).
- *extends* `bad_inputs_error` (`ctadl-query-diff/src/parse.rs:1230`): `["x"]` moves from the
  error cases to a read case; `{"L": "x"}` and `[1]` stay errors.
- *extends* `shuffled_arrays` (`ctadl-ascent/tests/integration/diff_query.rs:743-799`): one
  more rewrite, "`taintVertices` as the other shape" (array to a one-key object and back), and
  the result is `IDENTICAL` in the full mode. `shuffle` (`ctadl-ascent/tests/integration/diff_query.rs:480-549`) shuffles `taintVertices`
  whichever shape it has; today `shuffle_object` (`ctadl-ascent/tests/integration/diff_query.rs:439-465`) silently skips an array.
- *extends* the CLI parse tests (`ctadl-ascent/src/main.rs:1617-1640`): the help has no
  "Refuses".
- Existing, still passing unchanged: all of `ctadl-query-diff` and `ctadl-ascent/tests/integration/diff_query.rs`.

**Gate.**

    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test -p ctadl-ascent --bin ctadl
    cargo clippy --workspace -- -Dwarnings && cargo fmt --all -- --check

**As built.**
- `bad_inputs_error` also rejects a bare string `"x"`. It asserts the exact error text, which
  names both shapes.
- `reads_kept_fields` compares the whole parsed runs, not just `Props`.
- `shuffled_arrays` starts from the shape the formatter wrote at that point, an object. It
  goes object → array → one-key object, and each step is `IDENTICAL` to the base. The new
  helper `other_vertices_shape` does the rewrite.
- The `Error::Property` doc (`ctadl-query-diff/src/parse.rs:31`) no longer says each property
  has one shape.

## Phase 4: SARIF shape and messages (R13-R15, D3, R20)

Depends on: 3.

**What.** The formatter writes `taintVertices` as an array and messages that name no kind.
Decided: the `C0001` message is `Taint flow`; the `C0003` and `C0004` messages are
`Source of tainted data: {vertex} in {owner}` and `Sink of tainted data: {vertex} in {owner}`. Endpoints still have exactly one kind, so label arrays are unchanged. The suites' label
checks accept an empty array, and gain the checks R13 and R15 state. Output changes: the three
messages and the shape of `taintVertices`.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:2492` — the `C0001` message is the fixed text.
- `ctadl-ascent/src/query_engine/formatter.rs:2547-2564` — `taintVertices` is written from
  `at_location` directly. It stays inside the code-flow arm: a path result without a code flow
  has none today and has none after.
- `ctadl-ascent/src/query_engine/formatter.rs:2785-2787` — the `C0003`/`C0004` messages end
  after the owner. Stale comments at `ctadl-ascent/src/query_engine/formatter.rs:2496-2498`, `ctadl-ascent/src/query_engine/formatter.rs:2547`, `ctadl-ascent/src/query_engine/formatter.rs:2779-2780` are fixed.
- `xtask/src/assertions.rs:253-305` — `labels_problem` accepts `[]`; it still rejects an absent
  property, a non-array, a non-string, and an array not strictly increasing.
  `first_bad_labels` (`xtask/src/assertions.rs:262-284`) also checks, on a `C0001` `fail` result, that
  `taintVertices`, when present, is an array of strings strictly increasing, and, on a
  `C0003`/`C0004` result, `taintLabels` by `labels_problem`.
- `ctadl-ascent/tests/integration/common.rs:203-298` — the same changes to
  `label_properties_problem` and `labels_problem`. Every integration test queries through
  `common::query` (`ctadl-ascent/tests/integration/common.rs:119-141`), so every test runs
  them.

**Tests.**
- *extends* `check_label_properties_rejects_bad_labels` (`xtask/src/assertions.rs:607-634`):
  "sinkLabels empty" moves to `check_label_properties_accepts_what_query_writes` (`xtask/src/assertions.rs:602`); new
  rejected edits: `taintVertices` an object, `taintVertices` unsorted, a `C0003` result with
  no `taintLabels`.
- *extends* `check_rejects_a_bad_step` (`ctadl-ascent/tests/integration/step_props.rs:226-361`):
  the empty-`sinkLabels` edit (`ctadl-ascent/tests/integration/step_props.rs:331-336`) becomes accepted; the same three rejected edits.
- Existing, still passing unchanged: `ctadl-ascent/tests/integration/global_ports.rs:68-76` (its substring ends at the
  owner), `ctadl-ascent/tests/integration/sink_labels.rs`, `ctadl-ascent/tests/integration/diff_query.rs`, `ctadl-ascent/tests/integration/determinism.rs`.
- Regression: no expected file changes. The suite holds no golden SARIF; it checks reached
  lines, sink functions and these label checks.

**Gate.**

    cargo test --workspace
    cargo xtask regression
    cargo clippy --workspace -- -Dwarnings && cargo fmt --all -- --check
    ! grep -rn "Taint flow labelled\|(kind '" ctadl-ascent/src

**As built.**
- The xtask fixture `flow()` gained a `C0003` source result and a `taintVertices` array, so
  the new rejected edits have something to act on.
- The accepting tests take a list of edits: empty `sinkLabels`, empty `taintLabels`, and a
  source result with empty `taintLabels`. In `step_props.rs` this is `accepted_edits`, which
  also asserts that the fixture's path result has a non-empty `taintVertices` array.
- The "unsorted" `taintVertices` edit really reorders the array.
- Against Phase 0's files, all 24 pairs are `IDENTICAL` under `diff-query`, which does not
  compare message text. Compared as raw JSON, with messages, times and paths removed and the
  old keyed `taintVertices` flattened, the files are equal too. 78 `C0001` and 236
  `C0003`/`C0004` messages changed.

## Phase 5: kinds are a set and endpoints merge (R3, R4, R8-R10, R13, D2, D3)

Depends on: 4.

**What.** `QueryEndpoint` and `TaintEndpoint` hold `labels: Vec<Label>`, outside their
identity, and a run's endpoints are merged. The default `"taint"` still exists, so every
endpoint has at least one kind and no query selects differently. Output changes: one
`C0003`/`C0004` result where a port had several kinds, and `sourcesMatched`/`sinksMatched`
lower by the same amount (R3). Paths do not change (R10).

**Files.**
- `ctadl-index/src/facts/query_endpoint.rs:12-44` — `labels: Vec<Label>`, sorted by
  `Label::content_cmp` (`ctadl-index/src/facts.rs:1782-1787`) and distinct. Content order, not
  the derived `Ord`, which is intern order and differs between processes. `Eq`, `Ord`,
  `PartialOrd`, `Hash` are written by hand over `infunc`, `vertex`, `direction`, `call_site`,
  `saturating`. `content_cmp` (`ctadl-index/src/facts/query_endpoint.rs:63-72`) drops its label line. `to_taint_endpoint`,
  `from_taint_endpoint`, the two fan-outs (`ctadl-index/src/facts/query_endpoint.rs:118`, `ctadl-index/src/facts/query_endpoint.rs:164`) and the display (`ctadl-index/src/facts/query_endpoint.rs:185-209`) carry
  the list.
- `ctadl-index/src/facts.rs:1796-1827` — `TaintEndpoint.labels`; `Eq` and `Hash` by hand (it
  has no `Ord`); `Display`.
- `ctadl-ascent/src/query_engine/endpoints.rs` — new `merge_endpoints`: sorts a run's
  endpoints in place with `sort_unstable_by(content_cmp)` and folds equal neighbours with
  `dedup_by`, the kept one taking the union of their kinds; no second list is built. New because no existing dedup unions a field; it reuses `content_cmp`. Its result is
  in content order, pairwise unequal. `build_query_endpoints` (`ctadl-ascent/src/query_engine/endpoints.rs:119-296`) builds as now with
  `labels: vec![lbl]`.
- `ctadl-ascent/src/cli/mod.rs:1083-1092` — `merge_endpoints` over the whole list, Flowy and
  model endpoints together, before the counts at `ctadl-ascent/src/cli/mod.rs:1113-1122`, which count merged endpoints (R3). `ctadl-ascent/src/cli/mod.rs:1130-1134` passes
  `&ep.labels`.
- `ctadl-ascent/src/codegen/flowy.rs:348-359`, `ctadl-ascent/src/codegen/flowy.rs:479-486` — `check_with_config` and
  `engine_observable` merge their lists. `paths_on` (`ctadl-ascent/src/codegen/flowy.rs:147`) tests
  `ep.labels.contains(&endpoint.labels[0])`; `engine_observable` (`ctadl-ascent/src/codegen/flowy.rs:502`) tests
  `r.4.labels.contains(&label)`. `taint_endpoint` and `flowy_endpoint_base` build one-kind
  lists.
- `ctadl-ascent/src/models/portcullis/ast.rs:117-121` — `Side::selects(&self, kinds: &[Label])`
  with D1's body. `ctadl-ascent/src/query_engine/answer.rs:127`, `ctadl-ascent/src/query_engine/answer.rs:132` pass `&ep.labels`.
- `ctadl-ascent/src/query_engine/answer.rs:153` and
  `ctadl-ascent/src/query_engine/formatter.rs:2082` — the dedups stay and are no-ops on
  merged input. `answer_query` and `reach_projection` `debug_assert!` that no two endpoints
  are equal, by inserting each into a hash set under the new `Hash`: linear, and not a
  check of neighbours, since tests pass unsorted lists. The regression suite runs the debug
  binary, so a quadratic check would run on every case.
- `ctadl-ascent/src/query_engine/search.rs:755-768` — `reach_projection` still runs one search
  per kind; an endpoint joins the set of each of its kinds. Phase 6 changes the loop.
- `ctadl-ascent/src/query_engine/formatter.rs:2591-2595` — `distinct_labels` flattens.
  `ctadl-ascent/src/query_engine/formatter.rs:2782`, `ctadl-ascent/src/query_engine/formatter.rs:2819` — `taintLabels` of a `C0003`/`C0004` result is the endpoint's kinds.
- `ctadl-index/src/facts/query_endpoint.rs`, new — `labels_text(&[Label]) -> String` and its
  inverse: the kinds as a JSON array of strings in content order, `[]` for none. New because
  no existing function renders a set of kinds; both the Parquet column and `CanonEndpoint`
  use it, so the two cannot differ.
- `ctadl-index/src/facts/parquet.rs:1195-1253` — the endpoint's label column is
  `<name>_labels`, that text, through the existing string column encoder (the one `Label`
  uses at `ctadl-index/src/facts/parquet.rs:589`), reused; no new column kind. The decoder
  parses it and fails with the layer's "written by an incompatible build" message on text
  that is not such an array. `ctadl-index/src/facts/schema.rs:175-178` keeps its `endpoint`
  column name, so the file column is `endpoint_labels`. `INDEX_FORMAT_VERSION` and
  `IMPORT_FORMAT_VERSION` (`ctadl-import/src/project.rs:189`,
  `ctadl-import/src/project.rs:132`) do not change: no `ctadl index` run writes `taint`, and
  Flowy's persisted requirements keep their one `label: String`.
- `ctadl-index-diff/src/canon.rs:74-84`, `ctadl-index-diff/src/canon.rs:242-253`,
  `ctadl-index-diff/src/canon.rs:340-352` and `ctadl-index-diff/src/table.rs:109-120` —
  `CanonEndpoint.labels: Str`, the same text interned, compared and printed as that text. It
  stays `Copy`. The module doc at `ctadl-index-diff/src/canon.rs:1-3` says nothing here grows
  a process-wide interner; it is reworded, since each distinct set of kinds now adds one
  entry.
- Hand-built endpoints in tests, retyped: `ctadl-ascent/src/query_engine/answer.rs:289-292`, `ctadl-ascent/src/query_engine/answer.rs:524`; `ctadl-ascent/src/query_engine/search.rs:857`,
  `ctadl-ascent/src/query_engine/search.rs:869`, `ctadl-ascent/src/query_engine/search.rs:1031-1033`; `ctadl-ascent/src/query_engine/formatter.rs:3099`; `ctadl-ascent/src/index_engine_tests.rs:1048`;
  `ctadl-ascent/src/codegen/tests.rs:527-533`; `ctadl-index-diff/src/tests.rs:130`;
  `ctadl-ascent/tests/integration/diff_index.rs:406`; `ctadl-ascent/tests/integration/query_contract.rs:442-566`.
  `Flowy::new` (`ctadl-ascent/tests/integration/query_contract.rs:437`) merges its list.
  `ctadl-ascent/src/codegen/tests.rs:194` and `ctadl-ascent/src/codegen/tests.rs:204` compare
  a `TaintEndpoint` with `==`, which no longer reads a kind; each gains a comparison of
  `labels`.

**Tests.**
- New, `ctadl-ascent/src/query_engine/endpoints.rs`: `merge_unions_kinds_and_keeps_identity` —
  two endpoints on one vertex with kinds `A` and `B` give one with `[A, B]`; a plain and a
  saturating source on one vertex stay two; two call sites stay two; the result does not
  depend on input order. New because `endpoints.rs` has no unit tests and no other test
  builds a merge.
- *extends* `a_side_selects_by_kind` (`ctadl-ascent/src/query_engine/answer.rs:427-446`): the
  second source on `s1` is merged into the first, the node has one endpoint with kinds
  `["A", "D"]`, and `kind = "D"` and `kind != "A"` both select it (one of its kinds satisfies).
- *extends* `the_answer_does_not_depend_on_endpoint_order` (`ctadl-ascent/src/query_engine/answer.rs`): unchanged body,
  merged input.
- *extends* `every_table_shuffled_is_identical` (`ctadl-index-diff/src/tests.rs`): the `taint`
  fixture rows carry two kinds, one row with them in each order; still identical, and a row
  with a kind removed differs. The fixture is written and read through Parquet, so this also
  round-trips the text column, including a kind that holds a quote and an endpoint with one
  kind.
- *extends* `test_cli_query_c_sources_and_sinks`
  (`ctadl-ascent/tests/integration/cli.rs:107-224`), which already counts `C0003`/`C0004`: no
  change expected for `xfer`.
- *extends* `ties_results_carry_both_sink_labels`
  (`ctadl-ascent/tests/integration/diff_query.rs:705-735`): there is one `C0004` result per
  sink port, with `taintLabels == ["alpha", "zeta"]`.
- Existing, still passing unchanged: `ctadl-ascent/tests/integration/sink_labels.rs` (`two_source_labels_on_one_vertex`
  expects `["File", "Net"]`), `ctadl-ascent/tests/integration/query_contract.rs`, `ctadl-ascent/tests/integration/flowy_tests.rs`, `ctadl-ascent/tests/integration/reference_parity.rs`,
  `ctadl-ascent/tests/integration/determinism.rs` (it pre-interns in two orders, so it checks the kinds' content order),
  `ctadl-ascent/tests/integration/migration_equivalence.rs`.
- Regression: no failure. Against Phase 0's SARIF, `ctadl diff-query --endpoints-only` on
  each of the 24 pairs differs only in `C0003`/`C0004` results and the `CTADL0100` counts, and
  only for `labels` and `ties`.

**Gate.**

    cargo test --workspace
    cargo xtask regression
    cargo clippy --workspace -- -Dwarnings && cargo fmt --all -- --check
    ! grep -rn 'endpoint_label\b' ctadl-index ctadl-index-diff ctadl-ascent/src

Also rerun Phase 0's regression timing; report peak footprint and wall time beside the
baseline. Decided: `labels` is `Vec<Label>`, as D2 says. A `taint` row holds its endpoint by
value (`ctadl-ascent/src/query_engine/search.rs:611`), so a row grows from 64 to 80 bytes and
cloning a labelled endpoint allocates once: a constant factor, with no clone inside the search.
If the footprint or time moves noticeably, report it; `Arc<[Label]>` is the fallback and is the
user's call.

**As built.**
- `merge_endpoints` takes `&mut Vec<(QueryEndpoint,)>`, the shape its callers hold.
  `labels_from_text` returns `Option`, and the Parquet decoder turns `None` into the
  "incompatible build" panic.
- The displays of `QueryEndpoint`, `TaintEndpoint` and `ctadl-index-diff`'s rows print the
  kinds as their JSON text (`labels [...]`).
- The new `selects` signature also touched `ctadl-ascent/src/models/portcullis/tests.rs`
  (new `kinds` helper) and `ctadl-ascent/tests/portcullis.rs`.
- In `query_contract.rs`, a Flowy source is named by its kinds joined with `, `
  (`source_name`), and the own-label filter tests membership in the source's kinds.
- The `ctadl-index-diff` fixture gives two kinds in reverse order under `SHUFFLED` and sorts
  them by content, as a merge would. `taint_kinds_are_compared` is new.
- `test_cli_query_c_sources_and_sinks` needed no change.
- Against Phase 0, as expected:
  - `callsmear`, `pointers`, `ptrfield` and `xfer` are `IDENTICAL` in both modes.
  - `labels` loses one `C0003` (`src_net_file` now has `["File","Net"]`), and
    `sourcesMatched` goes from 5 to 4.
  - `ties` goes from 12 to 6 `C0004` results, each `["alpha","zeta"]`, and `sinksMatched`
    from 12 to 6.
  - No path result differs.
- Regression timing: wall time 236.2 s and 234.0 s against 237.4 s. Max RSS is flat at
  2.84/2.81 GB against 2.84 GB. Peak footprint is 2.34/2.21 GB against 2.03 GB (+15%/+9%),
  and the two runs differ by 130 MB. Left as `Vec<Label>` pending the user's call.

## Phase 6: `reach_projection` searches per source (R11, R12, D2)

Depends on: 5.

**What.** `reach_projection` runs one search per distinct source start node instead of one per
kind. Only tests and the Flowy parity check call it; no `ctadl query` run does. What each kind
reaches is unchanged; the rows differ, since a state two sources reach is now credited to
both.

**Files.**
- `ctadl-ascent/src/query_engine/search.rs:741-832` — the sources and sinks come from
  `answer::resolve` (`ctadl-ascent/src/query_engine/answer.rs:118-167`), reused, called with
  `QuerySpec::default()` and never with the run's query, so no side has constraints. It
  already gives each distinct start node, in `node_cmp` order, with every endpoint on it. The
  graph is built once, outside the loop, as now. Each node gets one
  `find_annotated_paths_from_set` search from that node alone, run to its end with every sink
  as a target; `start_origin` and `origin` go. A reached row is pushed once per endpoint on
  the start node. `answer_counted` is not reused: it stops early, and
  `each_each_is_the_reach_table` compares the projection against it. The
  `BTreeMap<Label, _>` and the log's label go. Docs at
  `ctadl-ascent/src/query_engine/search.rs:39-40`,
  `ctadl-ascent/src/query_engine/search.rs:741-747` and
  `ctadl-ascent/src/query_engine/mod.rs:10` say "per source".
- `ctadl-ascent/src/codegen/flowy.rs:496-506` — `engine_observable` unions rows by the kinds
  of the source that tags them; the test is Phase 5's `labels.contains`.
- `ctadl-ascent/tests/integration/query_contract.rs:481-517` — `Flowy::table` builds reach
  from rows keyed by the source's kinds; its assertion "every source endpoint has a kind no
  other has" stays. Where it and `Flowy::answer` name a source by its kind, they destructure
  exactly one (`let [kind] = e.labels.as_slice() else { panic!(..) }`), so a fixture with a
  two-kind source fails loudly.

**Tests.**
- Existing, still passing unchanged: `engines_match_the_reference_up_to_the_register`
  (`ctadl-ascent/tests/integration/reference_parity.rs`), with no new `// parity:` line; `each_each_is_the_reach_table` and
  `every_form_follows_from_the_table` (`ctadl-ascent/tests/integration/query_contract.rs:586`, `ctadl-ascent/tests/integration/query_contract.rs:632`); `ctadl-ascent/tests/integration/flowy_tests.rs`.
  These are the tests of R11 and R12: the reference evaluator and the corpus do not change.
- No new test: `each_each_is_the_reach_table` already compares the projection with the reach
  table and the reference.

**Gate.**

    cargo test -p ctadl-ascent --test integration reference_parity
    cargo test -p ctadl-ascent --test integration query_contract
    cargo test --workspace
    git diff --stat <phase-5-commit> -- frontends/ctadl-flowy ctadl-ascent/tests/tnt ctadl-ascent/tests/integration/common.rs

The last must print nothing. Report the wall time of the two integration runs beside Phase
0's. The number of searches goes from the number of kinds to the number of sources, and the
rows returned from at most kinds × states to at most sources × states. Over the 90 corpus
files that is about 66 searches becoming about 87; the largest file has 11 sources.

**As built.**
- `engine_observable` needed no change: Phase 5 already unions rows by `labels.contains`.
- The single-kind destructuring is in Phase 5's shared `source_name`, which both
  `Flowy::table` and `Flowy::answer` call. Every Flowy fixture's sources are single-kind.
- Sink targets come from `resolve`'s sinks, which under the default query are the vertices
  the old loop gathered.
- `query_contract.rs`'s module doc no longer says reach is "per kind and so per source".
- Timings (prebuilt) against Phase 0:
  - `reference_parity`: 0.43–0.49 s cargo, 0.19–0.22 s harness, against 0.90 s / 0.43 s.
  - `query_contract`: 2.28–2.67 s cargo, 2.05–2.41 s harness, against 2.76 s / 2.55 s.

## Phase 7: `kind` is optional and has no default (R1-R7, R16, R20, D1)

Depends on: 4, 5, 6.

**What.** A head without `kind` contributes no kind. This is the phase that changes what a
model means: the default `"taint"` goes.

**Files.**
- `ctadl-ascent/src/models/portcullis/ast.rs:184-199` — `label: Option<String>` on
  `HeadKind::Source` and `HeadKind::Sink`; the stale doc at `ctadl-ascent/src/models/portcullis/ast.rs:190-191` goes. The `Side` field
  doc at `ctadl-ascent/src/models/portcullis/ast.rs:112` says a bare side selects every endpoint.
- `ctadl-ascent/src/models/portcullis/parse.rs:815`, `ctadl-ascent/src/models/portcullis/parse.rs:1298-1305` — `head_kind` starts from
  `None`; `default_label` goes.
- `ctadl-ascent/src/models/matches.rs:174-175` — `EndpointMatch.label: Option<facts::Str>`.
  `ctadl-ascent/src/models/portcullis/emit.rs:351-408` converts it.
- `ctadl-ascent/src/query_engine/endpoints.rs:232-246` — a match with no kind gives
  `labels: vec![]`.
- `ctadl-ascent/src/models/json_schema.rs:498-501`, `ctadl-ascent/src/models/json_schema.rs:516-519` — `kind` may be absent; when
  present it must be a string, checked in the style of the `saturating` check at `ctadl-ascent/src/models/json_schema.rs:509-512`. The
  port, `wildcard` and `saturating` checks run either way.
- `ctadl-ascent/src/models/portcullis/migrate.rs:1175-1194`, `ctadl-ascent/src/models/portcullis/migrate.rs:1414-1418` — `kind_of` returns
  an `Option`; `kind = …` is written only for `Some`; a head with no attributes is written
  `source(F::return)` with no trailing comma, which the grammar rejects.
- `ctadl-ascent/src/models/ctadl-model-generator.schema.json:249-251` — `kind` is already
  optional there; its description says so.
- `ctadl-ascent/src/main.rs:974-1007` — `MODEL_TEMPLATE` has no `kind` and no text about
  kinds.
- `ctadl-ascent/tests/integration/migration_equivalence.rs:2253-2256` and
  `ctadl-ascent/tests/integration/migration_equivalence.golden:1704-1709` — the `model_source_without_kind` case and entry
  are deleted by hand, as D1 says. `normalize` (`ctadl-ascent/tests/integration/migration_equivalence.rs:709-712`) prints `kind=K` for
  `Some(K)`, so no other entry changes.
- Test constructors of `EndpointMatch`, retyped: `ctadl-ascent/src/models/tests.rs:91-139`,
  `ctadl-ascent/src/codegen/tests.rs:1331-1343`, `ctadl-ascent/tests/integration/dispatch_models.rs:230-243`,
  `frontends/ctadl-c/src/tests.rs:3183-3195`; readers at `ctadl-ascent/tests/portcullis.rs:435`,
  `ctadl-ascent/tests/integration/json_error_handling.rs:196`, `ctadl-ascent/tests/integration/models_loading.rs:397`.

**Tests.**
- *extends* `what_the_json_format_rejects_does_not_migrate`
  (`ctadl-ascent/src/models/portcullis/tests.rs:1115-1285`): the missing-`kind` row
  (`ctadl-ascent/src/models/portcullis/tests.rs:1227-1230`) leaves the table. *Extends* the migration text tests beside it (`ctadl-ascent/src/models/portcullis/tests.rs:762-792`):
  a source with no `kind` migrates to `source(F::return)`, one with `saturating` only to
  `source(F::return, saturating = true)`, and both load through `migrate_and_load` (`ctadl-ascent/src/models/portcullis/tests.rs:723-746`).
  This replaces the deleted golden case.
- *extends* `parses_example_rules` (`ctadl-ascent/src/models/portcullis/tests.rs:34-104`): the opening rule's head has
  `label: None`; the `selects` calls take a slice.
- *extends* `the_model_template_loads` (`ctadl-ascent/src/main.rs:1494-1520`): the template
  does not contain `kind`.
- *extends* `a_side_selects_by_kind` (`ctadl-ascent/src/query_engine/answer.rs`): a source
  with no kind is selected by a bare side and by none of `kind = "A"`, `kind != "A"`,
  `kind in {"A"}`.
- *extends* `ctadl-ascent/tests/integration/query_contract.rs`: `Kinds::selects` (`ctadl-ascent/tests/integration/query_contract.rs:47-57`) returns true for `Kinds::All` on
  an empty set, as R4 says. `labels_project`, `labels_table` and `labels_forms` (`ctadl-ascent/tests/integration/query_contract.rs:208-342`)
  take the model as a parameter, and `every_form_follows_from_the_table` (`ctadl-ascent/tests/integration/query_contract.rs:632`) runs over a
  second pair: `labels.c` with a model, written by the test, that has no `kind` (sources
  `src_net`, `src_net_file`, a saturating `src_msg`; sink `sink_exec`). `forms()` (`ctadl-ascent/tests/integration/query_contract.rs:105-123`)
  already crosses the four forms with three selections a side: the bare forms report the
  table's flows, and every selecting form reports none. `labels_paths` (`ctadl-ascent/tests/integration/query_contract.rs:296-327`) also
  asserts `CTADL0013` is present exactly when the oracle says a side selects no endpoint, on
  both models (R16). This is R20's "four query forms" and "a side with constraints selects no
  unlabelled endpoint".
- *extends* `test_cli_query_c_sources_and_sinks`
  (`ctadl-ascent/tests/integration/cli.rs:107-224`): it loops over two models, `xfer.json` and
  one written by the test whose source port has two heads, one with `kind = "xfer"` and one
  without. Both give exactly one `C0003` result, with `taintLabels == ["xfer"]` (R20).
- *extends* `diff_query_label_pairs_exit_codes` (`ctadl-ascent/tests/integration/cli.rs:1683-1770`): its no-`kind` run's
  output against the same run, and against a run with no flow, exit 0 and 1 (R20).
- Existing, still passing unchanged: every fixture under `nightly/tests`, `tests/c` and the
  shipped defaults gives `kind` on every head, so no fixture changes. The 112 heads without
  `kind` in `ctadl-ascent/tests/portcullis.rs` and `ctadl-ascent/src/models/portcullis/tests.rs` never assert a label.
  `ctadl-ascent/tests/integration/default_models.golden` has no kind.
- Regression: no change.

**Gate.**

    cargo test --workspace
    cargo xtask regression
    cargo clippy --workspace -- -Dwarnings && cargo fmt --all -- --check
    ! grep -rn 'default_label' ctadl-ascent frontends xtask

**As built.**
- In `what_the_json_format_rejects_does_not_migrate`, the missing-`kind` row is replaced by a
  non-string `kind` row (`"kind":3`).
- `migrate.rs` gained `endpoint_head`, which writes a head with no attributes without a
  trailing comma.
- `query_contract.rs`:
  - A `LabelsModel` enum (`Kinds`, `NoKind`) carries the model's path, project and table.
    Both tests run both models, `each_each_is_the_reach_table` included. The no-kind model is
    Portcullis text written once to a temporary directory.
  - The `CTADL0013` check is in `labels_answer`, which has the form and the table. It compares
    the warned sides with `Table::sides_selecting_nothing`.
- `test_cli_query_c_sources_and_sinks`'s second model is Portcullis text matching
  `fun(F, name = "source")` with two heads, one with `kind = "xfer"` and one without.
- `diff_query_label_pairs_exit_codes`'s "run with no flow" reuses the no-kind index under
  `source(kind = "x") -> sink`, which selects nothing. Both cases run with `--json`, and the
  differing case checks the row `{"taintLabel":null,"sinkLabel":null}`.
- No fixture relied on the default: all 116 `.ctadl` files and 7 JSON models give `kind` on
  every head. All 24 SARIF files are `IDENTICAL` to Phase 5's in both modes.

## Phase 8: docs (R18)

Depends on: 2, 7.

**What.** Docs only. Connections first, kinds last. No requirement or phase numbers in the
text.

**Files.**
- `README.md:24-35` — the first model has no `kind`.
- `docs/portcullis.md:26-48` (first model), `docs/portcullis.md:72-157` (queries) — no `kind`; `kind` is
  introduced after, as an optional annotation a query can select by. `docs/portcullis.md:485-492` — no default;
  several heads on a port give one endpoint with the union; a side with constraints never
  selects an endpoint with no kind, `!=` included. `docs/portcullis.md:202` — `CTADL0013` also fires when a side
  with constraints faces only endpoints with no kind. `docs/portcullis.md:807-894` — the migration writes `kind`
  exactly when the JSON gives one. The `allocator` passages (`docs/portcullis.md:346`, `docs/portcullis.md:388-399`) do not change.
- `docs/query.md` — the contract (`docs/query.md:32-90`) stated without kinds and said to hold with none;
  then selection by kind (moved from `docs/query.md:19-21`, `docs/query.md:43-45`); then label pairs with `⊥`
  (`docs/query.md:118-160`). *Reading the output* (`docs/query.md:92-116`) describes the label arrays, the messages and
  `taintVertices`. Stale citations fixed: `docs/query.md:28`, `docs/query.md:103`, `docs/query.md:115`, and `docs/query.md:169`, which Phase 5
  moves.
- `docs/spec.md` — the Query term (`docs/spec.md:51`), F9 (`docs/spec.md:80-82`), F12 (`docs/spec.md:91-97`), §4.3 (`docs/spec.md:196-216`),
  §4.5 (`docs/spec.md:230-244`), §5 (`docs/spec.md:270-274`, `docs/spec.md:287-295`).
- `docs/debugging.md` — *Comparing two query outputs* (`docs/debugging.md:249-262`, `docs/debugging.md:318-345`, `docs/debugging.md:407-449`) and
  its example output (`docs/debugging.md:369-371`); the DuckDB example (`docs/debugging.md:84-90`) selects `endpoint_labels`.
- `docs/deprecated-json-model-generators.md:449-450`, `docs/deprecated-json-model-generators.md:509-510`, `docs/deprecated-json-model-generators.md:1050-1052`.
- `ctadl-ascent/src/models/portcullis/tests.rs:34-104` — `parses_example_rules` copies
  `docs/portcullis.md`'s examples by hand; it is updated to the new text.

**Tests.** No test reads a doc. `parses_example_rules` passes with the new examples. Every
`path:line` in a touched passage is opened and checked.

**Gate.**

    cargo test -p ctadl-ascent portcullis
    grep -n 'defaults to\|is refused\|labelled with a kind' README.md docs/*.md

The grep's hits are read: none may describe a default kind or a refusal for lacking labels.

**As built.**
- `parses_example_rules` needed no change: the text it copies is unchanged. The named
  `kind`-restricted query moved into a new "Kinds" subsection of `docs/portcullis.md`.
- No code changed. The stale `ast.rs` doc was already removed in Phase 7.
- Beyond the plan's list:
  - The JSON doc's `taint` shape sentence is fixed, and so is a wrong claim that a sink's
    `kind` must match a source's.
  - `docs/spec.md` §4.5 says no message names a kind.
  - `docs/query.md` says how splitting labels treats `⊥`.
- Citations in the touched passages of `docs/query.md` were rechecked and renumbered.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `sarif-canon/src/types.rs`, `sarif-canon/src/canon.rs`, `order.rs`, `theorems.rs`, `label_pairs.rs`, `sarif-canon/src/u32_atoms.rs`, `smoke.rs`, `lib.rs` | statements, then proofs | 1, 2 |
| `ctadl-query-diff/src/parse.rs` | vertex list from the object; then the array | 1, 3 |
| `ctadl-query-diff/src/driver.rs`, `lib.rs`, `render.rs`, `report.rs`, `tests.rs` | no refusal; `null` side | 1, 3 |
| `ctadl-ascent/src/main.rs` | `--label-pairs-only` help; model template | 3, 7 |
| `ctadl-ascent/src/query_engine/formatter.rs` | messages and `taintVertices`; then kinds as a set | 4, 5 |
| `xtask/src/assertions.rs`, `ctadl-ascent/tests/integration/common.rs`, `ctadl-ascent/tests/integration/step_props.rs` | label checks | 4 |
| `ctadl-index/src/facts/query_endpoint.rs`, `facts.rs`, `facts/parquet.rs` | `labels`, identity, kinds as one text column | 5 |
| `ctadl-index-diff/src/canon.rs`, `table.rs`, `tests.rs` | kinds as one interned text | 5 |
| `ctadl-ascent/src/query_engine/endpoints.rs` | `merge_endpoints`; then no-kind matches | 5, 7 |
| `ctadl-ascent/src/query_engine/answer.rs`, `ctadl-ascent/src/cli/mod.rs` | `selects` on a slice; merge call | 5 |
| `ctadl-ascent/src/query_engine/search.rs`, `mod.rs` | per kind over sets; then per source | 5, 6 |
| `ctadl-ascent/src/codegen/flowy.rs` | merge, `contains`; then per-source rows | 5, 6 |
| `ctadl-ascent/src/models/portcullis/ast.rs` | `selects`; then `Option` label | 5, 7 |
| `ctadl-ascent/src/models/portcullis/parse.rs`, `emit.rs`, `migrate.rs`, `tests.rs`, `models/matches.rs`, `models/json_schema.rs`, `ctadl-model-generator.schema.json` | no default; optional `kind` | 7 |
| `ctadl-ascent/tests/integration/migration_equivalence.rs`, `.golden` | one case removed | 7 |
| `ctadl-ascent/tests/integration/query_contract.rs` | Flowy table; then the no-kind model | 5, 6, 7 |
| `ctadl-ascent/tests/integration/diff_query.rs`, `ctadl-ascent/tests/integration/cli.rs` | refusal tests; shapes; merged counts; no-kind cases | 1, 3, 5, 7 |
| `README.md`, `docs/portcullis.md`, `docs/query.md`, `docs/spec.md`, `docs/debugging.md`, `docs/deprecated-json-model-generators.md` | R18 | 8 |

Not touched: `frontends/ctadl-flowy` and `ctadl-ascent/tests/tnt` (R12); the reference
evaluator in `ctadl-ascent/tests/integration/common.rs:335-367`; `nightly/tests` and `tests/c` fixtures and
the shipped default models (R5, R20); `ctadl-ascent/tests/integration/default_models.golden`; `diff-report`;
`multiset-diff`, `order-laws`, `index-canon`; `xtask/src/diff_sql.rs`, which does not read
`taint`; `INDEX_FORMAT_VERSION` and `IMPORT_FORMAT_VERSION`; `allocator`'s `kind`
(`ctadl-ascent/src/models/portcullis/allocator.rs`).

## Acceptance

- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
  `cargo test --workspace`, `cargo xtask regression` and `scripts/verus.sh .` all pass, with
  no `external_body`, `admit()` or `assume(` in `sarif-canon/src/label_pairs.rs` or
  `sarif-canon/src/u32_atoms.rs`.
- R10: rerun Phase 0's script on the final tree. For each of the 24 pairs,
  `ctadl diff-query --endpoints-only old new` is `IDENTICAL` for `callsmear`, `pointers`,
  `ptrfield` and `xfer`, and for `labels` and `ties` differs only in `C0003`/`C0004` results
  and the `CTADL0100` counts. In the full mode the paths' code flows are equal too: the older
  keyed `taintVertices` reads equal to the array. This also exercises R17 on real files.
- Memory: the regression run's peak footprint and wall time are reported beside Phase 0's.
- Names that must be gone:

      ! grep -rn 'default_label\|NoLabels\|spec_lacks_labels\|Taint flow labelled' --include='*.rs' .
      ! grep -rn 'endpoint_label\b' --include='*.rs' --include='*.md' . | grep -v '^./spec.md\|^./plan.md'

- No requirement, design or phase number appears in code, help or docs:

      ! grep -rnE '\b(R[0-9]{1,2}|D[1-4])\b\.' ctadl-ascent/src ctadl-query-diff/src sarif-canon/src docs README.md

**As built.** On the final tree:
- fmt, clippy, `cargo test --workspace`, `cargo xtask regression` and `scripts/verus.sh .`
  pass. The regression suite is 247 passed and 19 xfail of 266, as at Phase 0. Verus reports
  8, 31, 30 and 268 verified, with no `external_body`, `admit()` or `assume(` in
  `label_pairs.rs` or `u32_atoms.rs`.
- Against Phase 0's SARIF:
  - `callsmear`, `pointers`, `ptrfield` and `xfer` are `IDENTICAL` in `--endpoints-only` and
    full mode.
  - `labels` and `ties` differ in both modes only in `C0003`/`C0004` results and the
    `CTADL0100` matched counts. No path result differs, and the older keyed `taintVertices`
    reads equal to the array.
- Memory against Phase 0: 235.2 s against 237.4 s wall, 2.81 GB against 2.84 GB max RSS, and
  2.36 GB against 2.03 GB peak footprint (+17%).
- The name grep found the old message in two `ctadl-query-diff/src/parse.rs` test fixtures.
  They were changed to `Taint flow`.
- The other greps are clean.

## Deferred

- A suite-wide check that `sourcesMatched` equals the number of `C0003` results.
- `seed_rows` (`ctadl-ascent/src/query_engine/search.rs:614-628`) is in endpoint order while
  `QueryResult`'s doc says content order; after Phase 5 the merged list is in content order,
  so the doc becomes true, but nothing asserts it.
