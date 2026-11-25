# A label-pair mode for `ctadl diff-query`: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec into phases.
R* and D* numbers are the spec's, and the spec wins where the two disagree. Each phase builds, passes the gate named in
it, and is one commit. Code, help text and docs never cite R*, D* or phase
numbers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1 | the statements: types, specs, contracts and theorem signatures, stubbed; reviewed before any proof |
| 2 | 2, 3, 4 | 2 proves the core, 3 proves the difference theorem, 4 is the `Mode` refactor with no behavior change; disjoint files |
| 3 | 5 | the mode in `ctadl-query-diff`; needs 2's code and 4's `Mode` |
| 4 | 6, 7, 8 | 6 is the flag and process tests, 7 the metamorphic tests, 8 the documents; disjoint files |

The statements come first and alone, so the proofs cannot bend them. The two
proofs split by file: Phase 2 owns `label_pairs.rs`, `prims.rs` and
`u32_atoms.rs`; Phase 3 owns `theorems.rs`. Neither edits `order.rs`,
`smoke.rs` or `lib.rs` (Phase 1 does what they need there). Phase 4 is a
rename only, so a change in the old modes' output has one cause. Phase 5 is
additive inside `ctadl-query-diff`: nothing in `ctadl-ascent` can select the
mode until Phase 6. In wave 4, Phase 6 owns `ctadl-ascent/src/main.rs` and
`tests/integration/cli.rs`, Phase 7 owns `tests/integration/diff_query.rs`,
Phase 8 owns `docs/` and the two crates' module docs.

Phases in one wave run in separate worktrees with separate target
directories: a build must not replace a test binary another phase is running.

Test commands used throughout:

    scripts/verus.sh .                       # the proofs; `verus` is on PATH in the dev shell
    cargo test -p sarif-canon
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --bin ctadl diff_query_parses
    cargo test -p ctadl-ascent --test integration diff_query
    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace                   # acceptance
    nix build .#checks.<system>.verus        # acceptance

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** On the unchanged tree, run and keep the output of, in files outside
the repo:

- `scripts/verus.sh .`: the `verification results:: N verified, 0 errors`
  line of each of the four crates, and the wall time. R14 is checked against
  these: later counts for `order_laws`, `multiset_diff` and `index-canon` are
  equal, and `sarif_canon`'s only grows.
- `cargo test -p sarif-canon`, `cargo test -p ctadl-query-diff`,
  `cargo test -p ctadl-ascent --test integration diff_query`: all pass; keep
  the list of test names (R19).

**Gate.** The three commands pass. No commit.

## Phase 1: the statements (R12, R13, D1)

Depends on: 0.

**What.** Everything the spec asks to prove, stated and not yet proved or
implemented. Exec functions get `#[verifier::external_body]` and an
`unimplemented!()` body; the theorem gets `admit()`. No behavior change: no
caller yet. Later phases do not change anything written here except the stub
bodies.

**Files.**

- `sarif-canon/src/label_pairs.rs`, new:
  - `pub struct LabelRow<A> { rule: Option<A>, kind: A, labels:
    Option<Vec<A>>, sink_labels: Option<Vec<A>> }` with the derives of
    `RawResult` (`sarif-canon/src/types.rs:156`), `LabelRowV<A>` with `Seq`s,
    and `view` built with `opt_seq` (`types.rs:325`).
  - `pub open spec fn is_path_row(rule: A, fail: A, row: LabelRowV<A>) ->
    bool`: `row.rule == Some(rule) && row.kind == fail`.
  - `pub open spec fn spec_wit(rule, fail, rows: Seq<LabelRowV<A>>) ->
    Set<(A, A)>`: the `p` with some `i` such that `is_path_row(rows[i])`,
    `rows[i].labels` is `Some` and contains `p.0`, and `rows[i].sink_labels`
    is `Some` and contains `p.1`.
  - `pub open spec fn spec_lacks_labels(rule, fail, rows) -> bool`: some `i`
    with `is_path_row(rows[i])` and `labels` or `sink_labels` `None`.
  - `pub open spec fn strictly_sorted<T>(ord, s: Seq<T>) -> bool`: `lt(ord,
    s[i], s[j])` for all `i < j`.
  - `pub fn label_pairs<A: Copy, F: Fn(&A, &A) -> Ordering>(rows:
    &[LabelRow<A>], rule: A, fail: A, cmp: &F, Ghost(oa)) -> (r:
    Result<Vec<(A, A)>, Error>)`, with `canon_runs`' `requires`
    (`sarif-canon/src/canon.rs:357-360`) and, for `rv` the views of `rows`:

        ensures
            r is Err <==> spec_lacks_labels(rule, fail, rv),
            r is Err ==> r->Err_0 == Error::NoLabels,
            r is Ok ==> strictly_sorted(ord_pair(oa, oa), r->Ok_0@),
            r is Ok ==> r->Ok_0@.to_set() == spec_wit(rule, fail, rv),

- `sarif-canon/src/prims.rs`: `pub fn dedup_sorted<T: Copy, F>(v: Vec<T>,
  cmp: &F, Ghost(ord)) -> (r: Vec<T>)`, requiring `strict(ord)`
  (`sarif-canon/src/order.rs:260`), `computes(*cmp, ord)` and `sorted(ord,
  v@)`, ensuring `strictly_sorted(ord, r@)` and `r@.to_set() == v@.to_set()`.
- `sarif-canon/src/types.rs:225-232`: `Error` gains `NoLabels`, "a path
  result with no `taintLabels` or no `sinkLabels`".
- `sarif-canon/src/u32_atoms.rs`, beside `canon_runs_u32` (`:72`) and
  `cmp_result_u32` (`:96`):
  - `pub fn label_pairs_u32(rows: &[LabelRow<u32>], rule: u32, fail: u32)`,
    with `label_pairs`' `ensures` at `ord_u32()`;
  - `pub fn cmp_pair_u32(x: &(u32, u32), y: &(u32, u32)) -> (o: Ordering)`
    ensuring `o == ord_pair(ord_u32(), ord_u32())(*x, *y)`.
- `sarif-canon/src/theorems.rs`, after `theorem_diff_empty_iff_equal`
  (`:1164`): `pub proof fn theorem_label_pairs_diff<'a, A>(oa, a: &'a [(A,
  A)], b: &'a [(A, A)])`, requiring `total_order(oa)`, `equal_means_eq(oa)`,
  both slices `strictly_sorted(ord_pair(oa, oa), _)` and no longer than
  `usize::MAX`. With `d = diff_from(ord_pair(oa, oa), a, b, 0, 0)`
  (`multiset-diff/src/lib.rs:121`) it ensures:
  - every `d[k]` has counts 1 and 0 with its row in `a@` and not in `b@`, or
    counts 0 and 1 with its row in `b@` and not in `a@`;
  - every `p` with `a@.contains(p) != b@.contains(p)` is `*d[k].row` for some
    `k`;
  - `*d[k1].row != *d[k2].row` for `k1 < k2`;
  - `d.len() == 0 <==> a@.to_set() == b@.to_set()`.
- `sarif-canon/src/order.rs:342`: `lemma_strict_pair` becomes `pub(crate)`,
  so Phases 2 and 3 need not edit the file.
- `sarif-canon/src/lib.rs:47-52`: `pub mod label_pairs;`.
- `ctadl-query-diff/src/lib.rs:52-58`: an arm for `CanonError::NoLabels`
  ("a path result has no `taintLabels` or no `sinkLabels`"), so the workspace
  builds. `canon_runs` never returns it.
- `sarif-canon/src/smoke.rs`: the checks below, with no admitted fact and no
  call to a stubbed function. Atoms as the file's (`fail()` 1, `rule()` 10,
  `smoke.rs:50-54`); labels `a` 50, `b` 51, `x` 60, `y` 61.
  - **Not vacuous.** `smoke_label_pairs_requires`: `strict(ou())` and
    `strict(ord_pair(ou(), ou()))`; `strictly_sorted` holds of
    `[(50,60), (50,61), (51,60)]`; so every `requires` of `label_pairs`,
    `dedup_sorted` and `theorem_label_pairs_diff` holds on an instance.
  - **Passes.**
    - `smoke_wit_split_row_same`: `spec_wit` of one row `{a}×{x,y}` equals
      that of the rows `{a}×{x}` and `{a}×{y}`, and both are `{(a,x), (a,y)}`.
    - `smoke_wit_repeats_same`: a row twice, or a label twice in a row, gives
      the same set.
    - `smoke_wit_other_rows_add_nothing`: a row of another rule, of kind
      `open` (atom 3), with `Some(seq![])` for either list, and no rows at
      all, each give the empty set.
    - `smoke_lacks_labels`: a path row with `sink_labels: None`, and one with
      `labels: None`, satisfy `spec_lacks_labels`; a row of another rule or
      kind with both `None` does not; a path row with both `Some(seq![])`
      does not.
  - **Fails.**
    - `smoke_wit_not_per_result`: `spec_wit` of one row `{a,b}×{x,y}` is not
      that of the rows `{a}×{x}` and `{b}×{y}`: `(a,y)` is in the first only.
    - `smoke_repeat_not_strictly_sorted`: `[(50,60), (50,60)]` is `sorted`
      and not `strictly_sorted`, so `dedup_sorted` cannot keep the multiset.
    - `smoke_changed_label_differs`: `spec_wit` of `{a}×{x}` is not that of
      `{a}×{y}`.

**Tests.** Existing, still passing: `cargo test -p sarif-canon`,
`cargo test -p ctadl-query-diff` (nothing calls the stubs).

**Gate.** `scripts/verus.sh .` (the Phase 0 counts hold for the other three
crates), `cargo test -p sarif-canon -p ctadl-query-diff`,
`cargo clippy --workspace -- -Dwarnings`, `cargo fmt --all -- --check`.

**Review.** The user reads the statements above against R12, R13 and D1
before wave 2 starts.

**As built.**
- `spec_wit` returns an `ISet<(A, A)>`, not a `Set`: in the pinned vstd a
  `Set` is finite and `Set::new` returns an `Option`. So the last `ensures` of
  `label_pairs` and `label_pairs_u32` reads `r->Ok_0@.to_iset() ==
  spec_wit(..)`, and the smoke checks use `iset![..]` and `ISet::empty()`.
  `dedup_sorted` and the theorem keep `to_set()`.
- `theorem_diff_empty_iff_equal` (`sarif-canon/src/theorems.rs`) gained
  `#[verifier::spinoff_prover]`, statement and proof unchanged: the new
  `ensures` of `label_pairs` pushed it past its resource limit when it shared
  the module's solver.
- Stub bodies are `let _ = (params..); unimplemented!()`, so clippy does not
  flag parameters used only in specs.
- `theorem_label_pairs_diff` is at the end of `theorems.rs`, after the
  helpers of `theorem_diff_empty_iff_equal`.
- `sarif_canon` verifies 249 (baseline 238); the other three crates' counts
  are unchanged.

## Phase 2: prove the core (R12, D1)

Depends on: 1.

**What.** The bodies of `label_pairs`, `dedup_sorted`, `label_pairs_u32` and
`cmp_pair_u32`, verified. `label_pairs` returns `Err(NoLabels)` at the first
path row with an absent list; otherwise it pushes each path row's product,
sorts with `sort_by` (`sarif-canon/src/sort.rs:72`) under a pair comparator
built from `cmp`, and calls `dedup_sorted`. A row is a path row when `cmp`
says its rule equals `rule` and its kind equals `fail` (`equal_means_eq`
makes that `==`). This phase fills in and does not restate: it may add helper
specs, lemmas, invariants and proof blocks, and replace stub bodies. It does
not change a signature, `requires`, `ensures` or `spec fn` of Phase 1. If a
statement is false or cannot be proved, stop and report; the change is the
user's call.

**Files.**
- `sarif-canon/src/label_pairs.rs` — `label_pairs`' body and its lemmas.
- `sarif-canon/src/prims.rs` — `dedup_sorted`'s body and its lemmas.
- `sarif-canon/src/u32_atoms.rs` — the two `u32` bodies.

Not `theorems.rs`, `smoke.rs`, `order.rs`, `canon.rs`, `sort.rs`.

**Tests.**
- New, `sarif-canon/src/label_pairs.rs` `mod tests` (plain `cargo test`, with
  `test_util::ghost`, `sarif-canon/src/lib.rs:89-99`):
  `product_sorted_deduped` — rows `{2,1}×{9,8}` and `{1}×{9}` give
  `[(1,8),(1,9),(2,8),(2,9)]`; `other_rows_skipped`; `empty_list_no_pairs`;
  `absent_list_refused` — `Err(NoLabels)` for an absent `labels` and for an
  absent `sink_labels`, `Ok` when the row lacking them is of another rule or
  kind.
- New, `sarif-canon/src/u32_atoms.rs` `mod tests`:
  `label_pairs_sorted_by_cmp_pair_u32` — adjacent outputs compare `Less`.
- Existing, still passing: `cargo test -p sarif-canon`.

**Gate.** `scripts/verus.sh .`; `cargo test -p sarif-canon`; `grep -n
'external_body\|admit()\|assume(' sarif-canon/src/label_pairs.rs
sarif-canon/src/prims.rs sarif-canon/src/u32_atoms.rs` prints nothing; the
controller diffs the Phase 1 statements against this commit.

**As built.** As planned. Helpers added: the spec fn `witnesses` (names the
loop invariant), the crate-visible exec `cmp_pair` (computes `ord_pair(oa,
oa)` from `cmp`; `cmp_pair_u32` calls it), private `push_product` and
`push_row`, and `lemma_push_contains` in `prims.rs`. A row is a path row when
`cmp` calls its rule and kind `Equal` to `rule` and `fail`. The unit tests
also cover a row with no rule, no rows at all, and a repeated sink label.
`sarif_canon` verifies 261 on this phase alone; with Phase 3, 264.

## Phase 3: prove the difference theorem (R13, D1)

Depends on: 1.

**What.** The proof of `theorem_label_pairs_diff`, from
`theorem_reports_exactly_count_differences`
(`multiset-diff/src/proofs.rs:555`) and `theorem_no_value_twice`
(`proofs.rs:584`), as `theorem_diff_empty_iff_equal` does
(`sarif-canon/src/theorems.rs:1164`). It needs: `strictly_sorted` implies
`sorted`; in a strictly sorted sequence `count_all` is 1 for a member and 0
otherwise. Fill in only, under the same rules as Phase 2: no statement
changes; stop and report if the theorem is false.

**Files.**
- `sarif-canon/src/theorems.rs` — the proof and its private lemmas.

**Tests.** The proof is the test. Existing theorems still verify.

**Gate.** `scripts/verus.sh .`; `grep -n 'admit()\|assume('
sarif-canon/src/theorems.rs` prints nothing; the controller diffs the
theorem's signature against Phase 1.

**As built.** As planned, with three private lemmas:
`lemma_strictly_sorted_sorted`, `lemma_count_all_strictly_sorted` and the
induction behind it, `lemma_count_strictly_sorted`.

## Phase 4: `Options.mode` (D3, D4; no behavior change)

Depends on: 1 (it edits `ctadl-query-diff/src/lib.rs` after Phase 1 does).

**What.** `Options.endpoints_only: bool` becomes `mode: Mode` with
`Mode { Full, EndpointsOnly }`; `Default` is `Full`. `Report.endpoints_only`
and its JSON key stay (R9). Output, exit codes and errors do not change.

**Files.**
- `ctadl-query-diff/src/driver.rs:19-36` — `Mode`, `Options.mode`, `Default`;
  `:61-64` and `:86` read the mode.
- `ctadl-query-diff/src/lib.rs:25` — export `Mode`.
- `ctadl-query-diff/src/tests.rs:514`, `661`, `786`, `829` — the literals
  name the mode; `:857` prints it.
- `ctadl-ascent/src/main.rs:1024-1027` — the literal maps
  `args.endpoints_only` to the mode.
- `ctadl-ascent/tests/integration/diff_query.rs:342-348` — `diff` keeps its
  `endpoints_only: bool` parameter and builds the mode from it, so no call
  site changes.

**Tests.** No new test. Every existing test passes with its assertions
unchanged (R19), against the Phase 0 list.

**Gate.** `cargo test -p ctadl-query-diff`,
`cargo test -p ctadl-ascent --bin ctadl diff_query_parses`,
`cargo test -p ctadl-ascent --test integration diff_query`, clippy, fmt.

**As built.** `Mode` derives `Default`, with `Full` the default. The error
test at `tests.rs:786` looped over `[false, true]`; it now loops over
`[Mode::Full, Mode::EndpointsOnly]`, the same two cases.

## Phase 5: the mode in `ctadl-query-diff` (R1–R7, R9–R11, R15–R18, D2, D3)

Depends on: 2, 4.

**What.** `Mode::LabelPairs`, the split, the label-pairs section of the
report, and the refusal. New behavior, reachable only through the library.

- **Split (D2).** After both files parse, intern `C0001.tainted-path`
  (`driver.rs:15`) and `fail`. For each file, move the path results out of
  each run (`std::mem::take` on `results`, then partition by value; no
  clone). Each path result gives up its two label lists by move and is
  dropped there, steps and all. Each list is sorted and deduplicated; the
  pair of lists goes into one `FxHashSet` for the file, keyed on the two
  lists so `LabelRow` needs no `Hash`. The set becomes a `Vec<LabelRow<u32>>`
  for `label_pairs_u32`.
- **Rest.** What is left of the runs goes to `canon_runs_u32(&runs, None)`
  and through `driver.rs:73-82` as today.
- **Refusal.** `ErrorKind::NoLabels { property: &'static str }`. On
  `Err(NoLabels)` the driver names `sinkLabels` if any path result of the
  file lacks it, else `taintLabels`; that rule does not depend on hash order.
  The message is `<file>: a C0001.tainted-path result has no `<property>`,
  so the file does not say which label pairs it witnesses`. Order of errors:
  both parses, then for A and then B: the refusal, then the canonical form of
  the rest.
- **Difference.** `differing` (`driver.rs:105-126`) on the two pair vectors
  with `cmp_pair_u32`; samples ordered by the two label strings, taint label
  first; each rendered as `{"taintLabel":"a","sinkLabel":"b"}` with
  `serde_json`.
- **Report (D3).** `Report.label_pairs: Option<LabelPairs>`, with
  `#[serde(skip_serializing_if = "Option::is_none")]`, where `LabelPairs {
  pairs_a, pairs_b, only_in_a: Samples, only_in_b: Samples }`.
  `label_pairs_differ()` returns the two totals' sum, 0 when absent;
  `identical()` (`report.rs:45-49`) also requires it to be 0. Text: `flag:
  --label-pairs-only` where the endpoints flag line goes (`report.rs:81-83`);
  after the results (`report.rs:84-86`), `label pairs: A n, B m`, then
  `only in A: k label pairs, j not shown` and a line per pair, two spaces
  in, then the same for B; a side with none prints nothing, as
  `write_samples` does. JSON (`report.rs:107-114`): `label_pairs_differ`,
  left out when the section is absent.
- **Cost (R16, R17).** One row set and one pair vector per file. Pairs are
  formed per distinct row. No path result is canonicalized or rendered.

**Files.**
- `ctadl-query-diff/src/driver.rs` — `Mode::LabelPairs`, the split, the
  section; `diff_with` branches on the mode once.
- `ctadl-query-diff/src/report.rs` — `LabelPairs`, the field, `identical`,
  both printers.
- `ctadl-query-diff/src/lib.rs:40-46`, `:50-59`, `:23-28` — the `ErrorKind`
  variant, its message, the exports; the module doc (`:1-10`) says what the
  mode compares.
- `ctadl-query-diff/src/tests.rs` — the tests below, and a fixture
  `flow_labelled(lines, taint, sink)` that is `flow` (`tests.rs:30`) with
  both label lists set (the existing one has no `sinkLabels`,
  `tests.rs:54-58`).

**Tests.** New, `ctadl-query-diff/src/tests.rs`, all with
`Mode::LabelPairs` unless said:
- `label_pairs_ignore_paths` — same labels; different steps, lines, step
  properties and number of path results: `identical()`, and `pairs_a ==
  pairs_b`. The same files are `DIFFERENT` under `Mode::Full`.
- `label_pairs_are_a_set` — `{a}×{x,y}` against `{a}×{x}` plus `{a}×{y}` is
  identical; `{a,b}×{x,y}` against `{a}×{x}` plus `{b}×{y}` reports only in
  A exactly `(a,y)` and `(b,x)`, nothing only in B, sizes 4 and 2; a pair
  witnessed in two runs of one file counts once.
- `label_pairs_empty_is_no_error` — an empty `taintLabels` or `sinkLabels`
  adds no pairs; a file with no path result, and one with neither the rule
  nor the kind `fail` anywhere, has 0 pairs and compares identical to
  another such.
- `label_pairs_refused` — a path result without `sinkLabels`: `Err` with
  `ErrorKind::NoLabels { property: "sinkLabels" }` and `e.file` the lacking
  file, as A and as B, whatever the other holds; without `taintLabels`:
  `"taintLabels"`; an `open` or `notApplicable` `C0001.tainted-path` result
  with no properties, and a `C0003` result without them, are not refused.
- `label_pairs_rest_in_full` — a changed notification, a changed status, a
  deleted `C0003` result, and `open` against `notApplicable`: each report's
  results, notifications and invocations fields equal those `Mode::Full`
  gives on the same files with their path results removed.
- `label_pairs_errors` — every parse error of `errors_are_errors`
  (`tests.rs:750`) is still `ErrorKind::Parse`; an out-of-range index, an
  empty thread flow and non-increasing `executionOrder` are no error in a
  path result and `ErrorKind::Canon` in a `C0003` result.
- `label_pairs_text` — the exact text of a small difference, as
  `small_diff_text` (`tests.rs:260`) does; and of an identical pair.
- `label_pairs_json` — `result`, `label_pairs_differ`,
  `label_pairs.pairs_a`, `.only_in_a.rows` agree with the `Report`.
- `label_pairs_limit` — `limit` 0 and 1 change `not_shown` and the rows, in
  label-text order, and not `identical()`.
- `label_pairs_swap_is_mirror` — swapping A and B swaps the two sides.
- `old_modes_have_no_label_pairs` — under `Full` and `EndpointsOnly` the
  JSON has no `label_pairs` or `label_pairs_differ` key and the text no
  `label pairs:` line (R9).
- Existing, still passing with assertions unchanged: all of `tests.rs`.

**Gate.** `cargo test -p ctadl-query-diff`,
`cargo test -p ctadl-ascent --test integration diff_query`, clippy, fmt.

**As built.**
- The split is `Vec::extract_if` on each run's results, not `mem::take` and a
  partition: still a move, and the other results stay in place and in order
  with no second vector.
- The rule is `ENDPOINTS_RULE`; its doc now says its `fail` results are the
  path results. No new constant.
- Each label list is sorted and deduplicated by atom id, only to normalize
  the hash-set key; samples are still ordered by label text.
- `label_pairs_rest_in_full` compares the whole `Report` with that of the
  full comparison on the files with path results removed, overwriting only
  `a`, `b` and `label_pairs`.
- The tests also check the refusal's message, that a file lacking both lists
  names `sinkLabels` whatever the order, that a path result with no `kind`
  counts, and that a pair repeated in one result counts once.
- `ctadl-ascent` needed no change. `cargo test -p ctadl-query-diff`: 40 pass
  (29 + 11).

## Phase 6: the flag (R8, R11, R21's `--help`, D3, D4)

Depends on: 5.

**What.** `ctadl diff-query --label-pairs-only`.

**Files.**
- `ctadl-ascent/src/main.rs:151-176` — `label_pairs_only: bool` with
  `conflicts_with = "endpoints_only"` and help text that says what is
  compared and what is refused; `:1024-1027` picks the mode; the subcommand's
  doc (`:87-113`) describes the mode, the label-pairs section and the
  refusal among the exit-2 errors.
- `ctadl-ascent/src/main.rs:1564-1598` — `diff_query_parses` also checks the
  new flag parses, defaults to off, and fails with `--endpoints-only`.
- `ctadl-ascent/tests/integration/cli.rs` (the process tests at `:1535`) —
  `diff_query_label_pairs_exit_codes`: 0 and `IDENTICAL` for a file against
  itself with two steps of a path swapped; 1 and `DIFFERENT` after a sink
  label is replaced, with and without `--json` and `--limit 0`; 2 with
  stderr naming the file and `sinkLabels` after `sinkLabels` is removed; 2
  for both flags together.

**Gate.** `cargo test -p ctadl-ascent --bin ctadl diff_query_parses`,
`cargo test -p ctadl-ascent --test integration diff_query`, clippy, fmt.

**As built.**
- The step swap in `diff_query_label_pairs_exit_codes` also swaps the two
  steps' `executionOrder` back, so the full comparison sees a real difference
  (exit 1) rather than refusing non-increasing `executionOrder` (exit 2); the
  test asserts that exit 1 first, then that the mode exits 0.
- Every case runs with no flag, `--limit 0`, `--json` and both; the text
  cases check for a `label pairs:` line and the JSON ones for
  `label_pairs_differ`. The refusal is checked with the unlabelled file as A
  and as B.
- `--limit`'s help also names label pairs, to match `Options.limit`.

## Phase 7: metamorphic tests on real output (R20)

Depends on: 5.

**What.** Tests only, in `ctadl-ascent/tests/integration/diff_query.rs`, on
the `ties` outputs (`sarif`, `:76`) in every profile of `PROFILES` (`:31`).
The profiles with path results are those where `has_flows` (`:666`) holds;
`machine` has none, and there each test asserts `Wit = ∅` on both sides and
no refusal. A helper `wit(doc) -> BTreeSet<(String, String)>` computes the
expected pairs from the JSON, independently of the library, and a helper
`diff_pairs(a, b)` runs the mode with `limit: usize::MAX`.

**Tests.** New:
- `label_pairs_self_identical`; the section's sizes equal `wit(doc).len()`.
- `label_pairs_shuffled_arrays` — after `shuffle` (`:480`): identical.
- `label_pairs_duplicated_path_result`, and
  `label_pairs_deleted_path_result` — a path result whose pairs another
  witnesses (asserted with `wit` before and after): identical. The full
  comparison reports both.
- `label_pairs_changed_step_or_line` — two swapped steps (as
  `swapped_steps`, `:1084`) and a changed line (as `changed_line`, `:1114`):
  identical.
- `label_pairs_changed_labels` — for each path result, replace one sink
  label with `omega`, then one source label: only in A is exactly
  `wit(a) − wit(b)` and only in B exactly `wit(b) − wit(a)`, as rendered
  rows; nothing else differs.
- `label_pairs_rest_as_full` — a changed notification (`:1359`), a changed
  status (`:1409`) and a deleted result of another rule: the results,
  notifications and invocations fields equal the full comparison's of the
  same edit.
- `label_pairs_refuses_missing_sink_labels` — `without_sink_labels`
  (`:1137`): an error naming the file and `sinkLabels` where `has_flows`.
- Existing, still passing with assertions unchanged: the whole file.

**Gate.** `cargo test -p ctadl-ascent --test integration diff_query`,
clippy, fmt.

**As built.**
- In every profile with path results, `ties` has 10 of them, all with
  `sinkLabels` `[alpha, zeta]`, so each of the 4 pairs has at least 4
  witnesses. So the deleted-result test deletes each path result in turn and
  asserts at least one keeps `wit` unchanged, and the
  per-result label edits only ever add pairs. `label_pairs_changed_labels`
  therefore also applies the edits to every path result at once and asserts
  that pairs are both gained and lost, so "only in A" is tested non-empty.
- `label_pairs_changed_step_or_line` also moves the last step's location a
  line, besides the result's.
- The notification and status edits of `changed_notification` and
  `changed_status` moved to `notification_edits` and `STATUS_EDITS` for
  reuse; those tests' assertions are unchanged.
- The file's module doc has a paragraph on the label-pair comparison.

## Phase 8: documents (R21)

Depends on: 2, 3, 5.

**Files.**
- `docs/spec.md:88-91` (F12) — the label-pair comparison beside the other
  two; `:251-258` — what is proved of it (the pairs are exactly `Wit`, sorted
  and without repeats, or the refusal; the merge reports the symmetric
  difference); `:262-270` — the metamorphic tests of Phase 7.
- `docs/debugging.md:235` (*Comparing two query outputs*) — the command
  line, what the mode compares and leaves out, the refusal, the section of
  the report; `:181` keeps pointing at `--endpoints-only`, which stays.
- `docs/query.md:78` (*Equivalence of outputs*) — names
  `ctadl diff-query --label-pairs-only` as the check.
- `sarif-canon/src/lib.rs:14-31` — two bullets under "What is proved".

**Gate.** `scripts/verus.sh .` (a doc comment in `lib.rs`),
`cargo doc -p sarif-canon -p ctadl-query-diff --no-deps` without warnings,
`grep -n 'R[0-9]\+\b\|D[0-9]\b\|Phase [0-9]' docs/spec.md docs/debugging.md
docs/query.md` shows no citation of this plan or spec.

**As built.** `docs/debugging.md` also updates the exit-code paragraph (the
label pairs must be equal for exit 0; the refusal is an exit-2 error) and
the `--json` description, which were no longer true in the new mode.
`ctadl-query-diff/src/lib.rs`'s module doc, written in Phase 5, needed no
change.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `sarif-canon/src/label_pairs.rs` | new: types, specs, `label_pairs` | 1, 2 |
| `sarif-canon/src/prims.rs` | `dedup_sorted` | 1, 2 |
| `sarif-canon/src/types.rs` | `Error::NoLabels` | 1 |
| `sarif-canon/src/u32_atoms.rs` | `label_pairs_u32`, `cmp_pair_u32` | 1, 2 |
| `sarif-canon/src/theorems.rs` | `theorem_label_pairs_diff` | 1, 3 |
| `sarif-canon/src/smoke.rs` | smoke checks | 1 |
| `sarif-canon/src/order.rs` | `lemma_strict_pair` visibility | 1 |
| `sarif-canon/src/lib.rs` | the module; the doc list | 1, 8 |
| `ctadl-query-diff/src/lib.rs` | `NoLabels` arm; `Mode`; `ErrorKind::NoLabels`; module doc | 1, 4, 5 |
| `ctadl-query-diff/src/driver.rs` | `Mode`; the split and the section | 4, 5 |
| `ctadl-query-diff/src/report.rs` | the label-pairs section | 5 |
| `ctadl-query-diff/src/tests.rs` | literals; new tests | 4, 5 |
| `ctadl-ascent/src/main.rs` | the literal; the flag, help, parse test | 4, 6 |
| `ctadl-ascent/tests/integration/diff_query.rs` | `diff` helper; new tests | 4, 7 |
| `ctadl-ascent/tests/integration/cli.rs` | exit-code test | 6 |
| `docs/spec.md`, `docs/debugging.md`, `docs/query.md` | the new mode | 8 |

Not touched: `sarif-canon/src/canon.rs` and `sort.rs` (`canon_runs` and
`endpoints_rule` keep their signatures), `ctadl-query-diff/src/parse.rs` and
`render.rs` (the same parser; a pair is rendered in the driver),
`multiset-diff`, `order-laws`, `diff-report`, `scripts/verus.sh` and
`flake.nix` (the check copies all of `sarif-canon/src`), and the query
engine.

## Acceptance

- `cargo test --workspace`, `cargo clippy --workspace -- -Dwarnings` and
  `cargo fmt --all -- --check` pass.
- `nix build .#checks.<system>.verus` passes; the verified counts of
  `order_laws`, `multiset_diff` and `index-canon` equal Phase 0's (R14).
- `grep -rn 'external_body\|admit()\|assume(' sarif-canon/src` prints
  nothing.
- `git diff <Phase 1 commit> -- sarif-canon/src` changes no statement of
  Phase 1.
- Every test name of the Phase 0 list still exists and passes, and
  `git diff` on the two test files shows no changed assertion (R19).
- `git diff main -- sarif-canon/src/canon.rs sarif-canon/src/sort.rs
  ctadl-query-diff/src/parse.rs` is empty (R9, R15, R18).
- `--endpoints-only` is still accepted (R8).

**As built.** All of the above hold on the merged tree. `cargo test
--workspace`: 2167 pass, 0 fail, 4 ignored; the 58 tests of the Phase 0
list all pass. The verus check verifies 8, 31, 30 and 264 (`sarif_canon`
was 238). The branch held earlier `sinkLabels` work before this plan, so
`canon.rs` and `parse.rs` differ from `main`; against the plan's starting
commit (`4cec438c3`) they, `sort.rs`, `render.rs`, `multiset-diff`,
`order-laws`, `diff-report`, `scripts/verus.sh` and `flake.nix` are
unchanged.
