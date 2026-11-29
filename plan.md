# diff-query compares connections by default: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec. R* and D* numbers are the
spec's, and the spec wins where the two disagree. Each phase builds, passes the gate named in
it, and is one commit.

Code, help text and documents never cite an R*, D* or phase number.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2 | 1 is what `ctadl query` writes; 2 removes `--endpoints-only` and its cut; disjoint files |
| 2 | 3 | the proof statements, on the smaller `sarif-canon` 2 leaves |
| 3 | 4 | code and proofs against 3's statements |
| 4 | 5 | `diff-query` reads the two properties; needs 4's code and 1's output |
| 5 | 6 | pairs mode replaces label-pairs mode in the library; not yet the default |
| 6 | 7 | the default flips; `--strict` |
| 7 | 8 | documents |

Phase 1 changes only the writer, and nothing reads what it adds until Phases 5 and 6. Phase 2
is a pure removal, done first so that Phases 3 and 4 state and prove nothing about the
endpoints cut. Phases 3 and 4 follow the split used for `sinkLabels` (commits `9ba655f5c`,
`f45867813`): statements with stubs, then code and proofs. Phase 5 changes what today's
default compares. Phase 6 swaps one non-default mode for another, so its tests are the
label-pair tests converted. Phase 7 only changes which mode is the default and adds the flag,
so a test that breaks there relied on the old default. Phases 1 and 2 share no file: Phase 1
owns `ctadl-ascent/src/query_engine/`, `tests/integration/common.rs`, `step_props.rs` and
`xtask/`; Phase 2 owns `sarif-canon/`, `ctadl-query-diff/`, `ctadl-ascent/src/main.rs`,
`tests/integration/diff_query.rs` and `cli.rs`.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo test -p sarif-canon
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test -p ctadl-ascent --bin ctadl diff_query_parses
    cargo test -p xtask
    scripts/verus.sh .
    cargo xtask regression

`scripts/verus.sh .` and `cargo xtask regression` need the Nix dev shell. Before any build,
check that no test run is using the target directory.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record that the unchanged tree is green, and what the proofs cost. Output goes to
files outside the repo.

- `cargo test --workspace`, `cargo xtask regression`: the pass and fail lists.
- `scripts/verus.sh .`: pass, and the wall time of the `sarif_canon` step.
- `grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs`: empty.

**Gate.** All three commands pass. No commit.

## Phase 1: `ctadl query` writes each path result's ends and its query's form (R1-R4, R19, R20, D1)

Depends on: nothing.

**What.** Every path result gains a `source` and a `sink` property, and the recorded query
gains `eachSource` and `eachSink`, and every `C0003` result gains `saturating`. Nothing reads
them yet, so `diff-query` output does not
change. Nothing else in the SARIF changes. Decided: a global's end carries all its
declarations' locations, as D1 says, so a path result that ends at a global declared in k
imports grows by k locations (`ctadl-ascent/src/query_engine/formatter.rs:2796-2805`).

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:2756` — `format_source_sink_results`. Factor out
  of its loop body one helper that returns an endpoint's vertex text (`vertex_text`,
  `formatter.rs:2780`), owner (`endpoint_logical_location`, `formatter.rs:2707`) and bare
  physical locations (the global-declaration and call-arg cases, `formatter.rs:2796-2814`).
  The `C0003`/`C0004` results are built from the helper's values and come out as before,
  except that a `C0003` result's properties (`formatter.rs:2816`) gain `saturating`.
- `ctadl-ascent/src/query_engine/formatter.rs:2489` — the path loop. Before the bag is attached
  (`formatter.rs:2574`), insert `source` from `sources[0]` and `sink` from `sinks[0]`, in D1's
  shape: `taintVertex`, `owner`, `physicalLocations` (left out when empty), and on `source`
  only, `saturating` (`QueryEndpoint::saturating`,
  `ctadl-index/src/facts/query_endpoint.rs:36`). `debug_assert` that every endpoint in a list
  agrees in vertex, saturating flag and call site, the parts that fix the end (not the built
  ends, which would cost a location list per endpoint per path): the lists share a vertex and
  saturating flag by `starts_at` and `ends_at`
  (`ctadl-ascent/src/query_engine/answer.rs:53-61`), and the call site follows from the vertex.
- The helper is called after `format_source_sink_results` (`formatter.rs:2480`), which has
  already added every endpoint's logical location, so `run.logicalLocations` does not change.
  Keep that order.
- `ctadl-ascent/src/query_engine/formatter.rs:1664` — the recorded query gains `eachSource` and
  `eachSink` from `QuerySpec::source.each` and `QuerySpec::sink.each`
  (`ctadl-ascent/src/models/portcullis/mod.rs:401`).
- `ctadl-ascent/tests/integration/common.rs:215` — `label_properties_problem`.
- `xtask/src/assertions.rs:260` — `check_label_properties`, the regression suite's copy of the
  same check.

**Tests.**
- *Extends* `label_properties_problem` (`common.rs:215`), which every integration test's query
  goes through (`common.rs:123`): a path result has `source` and `sink` of D1's shape (R1), and
  each equals some `C0003` (for `source`) or `C0004` (for `sink`) result of the run in
  `taintVertex`, in its set of physical locations, and in owner, the owner being `function ` or
  `global ` followed by the name the endpoint result's logical location resolves to (R2).
  `source.saturating` equals that `C0003` result's `saturating`, which every `C0003` result
  has as a boolean and no `C0004` result has (R20). `sink` has no `saturating`. A run that records a query records both flags as booleans (R19).
- *Extends* `check_label_properties` (`xtask/src/assertions.rs:260`) with the same checks, so
  the regression suite runs them on every program it queries. Its unit tests' hand-written
  document (`xtask/src/assertions.rs:555`) gains the properties, and one case that a path
  result without `source` is rejected.
- *Extends* the mutation tests of `ctadl-ascent/tests/integration/step_props.rs:305`: a path
  result with `source` removed, and one whose `sink.owner` is changed, are each rejected.
- *Extends* the assertions on the recorded text at
  `ctadl-ascent/tests/integration/query_contract.rs:766` (the default query: both flags
  `false`) and `ctadl-ascent/tests/integration/diff_query.rs:716` (`each source -> each sink`:
  both `true`).
- Existing, unchanged: `determinism.rs` (byte-equal SARIF across intern orders), `sink_labels.rs`,
  `cli.rs`. They assert labels, functions, steps and messages, so passing unedited is the
  evidence for R4.
- Regression: `cargo xtask regression` passes as in Phase 0.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-ascent
    cargo test -p xtask
    cargo xtask regression

**As built.** The helper is `endpoint_place`, returning an `EndpointPlace` (vertex text, owner
from the existing `endpoint_logical_location`, and the result's full `Location`s); the `C0003`/
`C0004` result takes those locations as they are, and `EndpointPlace::end` takes the physical
ones from them, so the two agree by construction. `format_source_sink_results` builds each
endpoint's end once and returns them in a map beside the results; the path loop looks up
`sources[0]` and `sinks[0]` there instead of building an end per path. The checks are a new
`ends_problem` in `common.rs` and a copy in `xtask/src/assertions.rs`, called per run by
`label_properties_problem` and `first_bad_labels`; the xtask rejections are a new test,
`check_label_properties_rejects_bad_ends`, with twelve cases. The doc comment of
`QueryEndpoint::saturating` (`ctadl-index/src/facts/query_endpoint.rs`) still says the flag is
never emitted; that file is outside this phase and was left as is.

## Phase 2: remove `--endpoints-only` and the endpoints cut (R12, R18, D6)

Depends on: nothing.

**What.** A removal. The flag, `Mode::EndpointsOnly`, the report's `endpoints_only` field and
`flag:` line, and in `sarif-canon` the endpoints cut with its statements and proofs all go.
`Full` and `LabelPairs` behave as before, except that the JSON report loses the
`endpoints_only` key. Statements change only by losing the `Endpoints` variant and the
`endpoints_rule` argument; nothing else about them changes, and every remaining proof is
complete. If a remaining proof needs more than the deletion, stop and report.

**Files.**
- `sarif-canon/src/types.rs:198` — `CanonThreadFlow::Endpoints`, and its view
  (`types.rs:308`). With one variant left, keep the enum; do not reshape the type.
- `sarif-canon/src/canon.rs:183` — `spec_endpoints_flow`, `spec_endpoints_code_flow`,
  `spec_endpoints_result` (`canon.rs:206`); `endpoints_flow` (`canon.rs:1028`),
  `endpoints_code_flow`, `endpoints_result` (`canon.rs:1088`), `is_endpoints_rule`
  (`canon.rs:1148`); the `endpoints_rule` argument of `canon_run`, `canon_runs` and their specs.
- `sarif-canon/src/prims.rs:99` — `spec_endpoints` and `endpoints` (`prims.rs:387`).
- `sarif-canon/src/order.rs:207` — the `Endpoints` arms of the thread-flow order, its key
  (`order.rs:603`) and comparison (`order.rs:1409`).
- `sarif-canon/src/theorems.rs:427` — the `endpoints_rule` argument, through
  `theorem_canon_invariant`.
- `sarif-canon/src/smoke.rs` — the smoke proofs about the cut (`smoke.rs:466`, `smoke.rs:693`,
  `smoke.rs:1211`, `smoke.rs:1493`) and the argument elsewhere.
- `sarif-canon/src/u32_atoms.rs:75` — `canon_runs_u32` loses the argument.
- `ctadl-query-diff/src/driver.rs:28` — `Mode::EndpointsOnly` and its arm (`driver.rs:84`);
  `ENDPOINTS_RULE` (`driver.rs:17`) is renamed for what it still is, the path rule.
  `ctadl-query-diff/src/report.rs:17` — `endpoints_only` and its `flag:` line
  (`report.rs:124`). `ctadl-query-diff/src/render.rs` — the `Endpoints` arm.
- `ctadl-ascent/src/main.rs:184` — the flag, its help, the mode choice (`main.rs:1045`), and
  the `conflicts_with` on `--label-pairs-only` (`main.rs:193`).

**Tests.**
- *Removed*, their subject being gone: `endpoints_only` (`ctadl-query-diff/src/tests.rs:545`),
  `endpoints_only_reads_first_and_last` (`tests.rs:694`), `endpoints_cases`
  (`sarif-canon/src/prims.rs:1015`), `endpoints_only` and `assert_identical_endpoints`
  (`ctadl-ascent/tests/integration/diff_query.rs:1257`, `diff_query.rs:1342`).
- *Narrowed*: the mode lists at `tests.rs:826`, `tests.rs:894`, `tests.rs:1580`; the
  `endpoints_only` key at `tests.rs:532` and `tests.rs:1455`; `diff` and `assert_identical`
  (`diff_query.rs:330`, `diff_query.rs:343`) lose their flag; `cmp_result_matches_derived_ord`
  (`sarif-canon/src/order.rs:1746`) loses the variant; `label_bags_sorted_and_kept_for_endpoints`
  (`sarif-canon/src/canon.rs:1308`) keeps its sorting half.
- *Changed*: `diff_query_parses` (`ctadl-ascent/src/main.rs:1604`) and the last block of
  `diff_query_label_pairs_exit_codes` (`ctadl-ascent/tests/integration/cli.rs:1841`) assert
  that `--endpoints-only` is an unknown argument, in place of the conflict.
- Existing: everything else in `cargo test --workspace`.

**Gate.**

    scripts/verus.sh .
    grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs      # empty
    grep -rn 'endpoints_rule\|Endpoints(\|EndpointsOnly\|endpoints_only' sarif-canon/src ctadl-query-diff/src ctadl-ascent/src   # empty
    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test --workspace

**As built.** `ENDPOINTS_RULE` is now `PATH_RULE`. `spec_canon_result` stays, as
`spec_canon_result_full` without the argument. Also removed, as they served only the cut:
`map_owned` (`canon.rs`), `copy_step` and `copy_location` (`prims.rs`). `lemma_ord_thread_flow`
now pulls back the steps' lexicographic order directly, instead of its two-variant key.
`smoke_interior_props_ignored` lost its endpoints half and is `smoke_interior_props_compared`.
Also narrowed to one mode: `sink_labels_compared` and `errors_are_errors`, and
`old_modes_have_no_label_pairs`, now `full_mode_has_no_label_pairs`, in
`ctadl-query-diff/src/tests.rs`; `changed_sink_labels_reported`, `changed_notification`,
`changed_status`, `changed_query` and `changed_step_property` in `diff_query.rs`.
`docs/debugging.md` still describes `--endpoints-only` until Phase 8. `sarif_canon` verifies
250 items, down from 268.

## Phase 3: statements of what comparing an end means (R7, R11, R18, R20, D2)

Depends on: 2.

**What.** State, without proving or implementing, what `source` and `sink` are in the raw and
canonical forms. Behavior is unchanged: the parser leaves both at `None`. Bodies that no
longer verify are admitted, each marked `STUB`, as commit `9ba655f5c` did.

**Files.**
- `sarif-canon/src/types.rs:70` — new `End<A>`: `vertex: A`, `owner: A`,
  `physical: Vec<Physical<A>>` (a bag; absent read as empty), `saturating: Option<bool>`. New
  view `EndV<A>`. `Props` and `PropsV` (`types.rs:246`) gain, after `import`, `saturating:
  Option<bool>` (a source result's), then `source` and `sink`, each `Option<End<A>>`. Nothing existing holds a vertex, an owner and a bag of
  physical locations; `Physical` (`types.rs:51`) is reused for the bag.
- `sarif-canon/src/order.rs:152` — `ord_end`, from `ord_physical` (`order.rs:134`) and
  `ord_opt_bool` (`order.rs:71`); `ord_props` compares `saturating`, then `source`, then `sink`, last. Signatures:
  `lemma_ord_end` (total, and `Equal` exactly on equal views), `cmp_end` with
  `o == ord_end(oa)(x@, y@)`. `lemma_ord_props` (`order.rs:502`) and `cmp_props`
  (`order.rs:1289`) keep their contracts.
- `sarif-canon/src/canon.rs:141` — `spec_canon_end` sorts the physical bag; `spec_canon_props`
  applies it to both.
- `sarif-canon/src/theorems.rs:73` — `end_permuted` (vertex, owner and saturating equal, the
  physical bags permuted); `props_permuted` requires it of both ends. The theorems' statements
  do not change.
- `sarif-canon/src/u32_atoms.rs` — signatures and contracts of `cmp_end_u32` and
  `canon_end_u32`, beside `cmp_result_u32`, which Phase 6 calls. `canon_end_u32` takes the end
  by value, as `canon_bag` (`sarif-canon/src/prims.rs:220`) takes its `Vec`, so no end is
  copied.
- `sarif-canon/src/smoke.rs` — smoke proofs, below.
- `ctadl-query-diff/src/parse.rs:397` and its test literals — `saturating: None, source: None, sink: None`,
  marked `STUB`, so the workspace builds. The `Props` literals in `sarif-canon`'s own tests
  likewise.

**Tests.** Smoke proofs using no admitted fact, on the pattern of the `sinkLabels` set
(`sarif-canon/src/smoke.rs:1438`):
- *not vacuous:* two props whose `source` differs by a permuted physical bag meet
  `lemma_props_permuted`'s hypothesis.
- *passes:* the canonical form sorts an end's physical bag; the order tells apart props that
  differ only in `source` vertex, only in owner, only in saturating, only in a physical
  location; an absent `source` orders before a present one; the order tells
  apart props that differ only in the result's `saturating`.
- *fails:* ends with different owners, or bags of different size, are not permuted; a `source`
  and a `sink` with swapped values do not have the same canonical form.
- Existing: `cargo test --workspace` passes unchanged.

**Gate.**

    scripts/verus.sh .
    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    grep -n 'STUB' sarif-canon/src/*.rs ctadl-query-diff/src/parse.rs   # the commit message lists each

**Review.** The user checks the statements against the spec before Phase 4 starts.

**As built.** `types.rs` also gains `opt_end`, the view of an `Option<End>`, beside
`opt_keyed`. `canon_props` already copies the result's `saturating`; only its `source` and
`sink` are `None` (STUB). The stub `cmp_end` returns `Equal` under
`#[allow(unused_variables)]`, and the stub `canon_end_u32` returns its end unchanged; both go in
Phase 4. `cmp_end_u32` is implemented, by `cmp_end`. `lib.rs` still says every proof is
complete until Phase 4. `sarif_canon` verifies 261 items, up from 250.

## Phase 4: the code and proofs for ends (R11, R18, D2)

Depends on: 3.

**What.** Fill in Phase 3's stubs: the executable code and every admitted proof. It may add
helper definitions, lemmas, proof blocks and invariants. It does not change a statement. If a
statement is false or unprovable, it stops and reports; the change is the user's call. The
parser still writes `None`, so `diff-query` does not change.

**Files.**
- `sarif-canon/src/order.rs` — `lemma_ord_end`, `cmp_end`, `lemma_ord_props`, `cmp_props`.
  Reuses `lemma_ord_physical` (`order.rs:468`), `cmp_physical` (`order.rs:1240`),
  `cmp_opt_bool` (`order.rs:776`), `cmp_opt_atom` (`order.rs:796`). A lexicographic comparison
  of two `[Physical]` is new; none exists.
- `sarif-canon/src/canon.rs` — `canon_props` (`canon.rs:935`). The bag is sorted with
  `canon_bag` (`sarif-canon/src/prims.rs:220`) as `bag_locations` (`canon.rs:596`) does, and
  copied with `copy_physical` (`prims.rs:673`).
- `sarif-canon/src/theorems.rs:682` — `lemma_props_permuted`, by `lemma_bag_eq`
  (`theorems.rs:295`).
- `sarif-canon/src/u32_atoms.rs` — `cmp_end_u32`, `canon_end_u32`.
- `sarif-canon/src/lib.rs:14` — the list of what is proved names the ends.

**Tests.**
- *Extends* `cmp_result_matches_derived_ord` (`sarif-canon/src/order.rs:1746`): its mirror
  type, generator and mutations gain the two ends and `saturating`.
- *Extends* the `canon.rs` test of sorted label bags (`canon.rs:1308`, as Phase 2 leaves it):
  an end's physical bag is sorted.
- *Extends* `sorted_by_cmp_result_u32` (`sarif-canon/src/u32_atoms.rs:181`) with results that
  differ only in an end, and asserts `cmp_end_u32` is `Equal` on two ends whose bags are
  permuted, after `canon_end_u32`.
- Existing: all of `cargo test --workspace`.

**Gate.**

    scripts/verus.sh .
    grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs   # empty
    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test --workspace

The controller diffs the statements against Phase 3's commit. Compare the `sarif_canon`
proof time with Phase 0; a large rise is reported, not hidden by raising limits silently.

**As built.** `lemma_ord_props` goes through a new key, `PropsKey` with `props_key` and
`ord_props_key`, and `lemma_ord_props_by_key` proves `ord_props` equal to it with no order law
in context, as `lemma_ord_result_by_key` does; unfolding it beside the laws took 35 s. New
helpers: `cmp_physicals` and `cmp_opt_end` in `order.rs`; `copy_physicals`, `canon_end` (by
value, which `canon_end_u32` calls) and `canon_opt_end` in `canon.rs`;
`lemma_opt_end_permuted` in `theorems.rs`, by `lemma_atoms_permuted` on physical locations
rather than `lemma_bag_eq` directly. The `u32_atoms.rs` check of `canon_end_u32` is its own
test, `canon_end_u32_sorts_physical_locations`. No rlimit changed. `sarif_canon` verifies 271
items in about 8 s.

## Phase 5: `diff-query` reads and prints the new properties (R7, R11, R20, D2)

Depends on: 1, 4.

**What.** The parser reads `source`, `sink` and a result's `saturating`; the printed form of a
result shows them. This
changes behavior: today's default now compares them. `--label-pairs-only` still does not (it
drops path results before they are made canonical, `ctadl-query-diff/src/driver.rs:185`). A
file without the properties parses as before.

**Files.**
- `ctadl-query-diff/src/parse.rs:395` — `props` reads `saturating`, a boolean, and each end: `taintVertex` through
  `without_call_site` (`parse.rs:515`), `owner`, `physicalLocations` (absent is empty) through
  `physical` (`parse.rs:343`), `saturating`. A wrong shape is `Error::Property`, as for the
  other properties. Remove the `STUB` marks.
- `ctadl-query-diff/src/render.rs:154` — `props` prints `saturating`, `source` and `sink` under
  their SARIF names, physical locations by `physical` (`render.rs:122`).
- `ctadl-query-diff/src/tests.rs`, `ctadl-ascent/tests/integration/diff_query.rs`.

**Tests.**
- *Extends* `bad_inputs_error` (`ctadl-query-diff/src/parse.rs:1255`): a `source` that is not
  an object, and one whose `physicalLocations` is not an array, are errors.
- *New* `ends_compared` in `ctadl-query-diff/src/tests.rs`, beside `sink_labels_compared`
  (`tests.rs:936`), which it is modelled on; new because no existing test edits a nested
  property. Under `Full`: a changed `source.owner`, `sink.taintVertex`, `source.saturating` or
  physical location is one result more on each side; a reordered `physicalLocations` and a
  changed `call-arg` instruction id are identical. Under `LabelPairs` all are identical. Two
  `C0003` results that differ only in `saturating` differ under both modes.
- *Extends* `shuffle` (`ctadl-ascent/tests/integration/diff_query.rs:478`) to shuffle
  `source.physicalLocations` and `sink.physicalLocations`, so `shuffled_arrays` covers them.
- Existing, now covering the ends on real output with no edit: `renumbered_ids`,
  `renumbered_callee_ids` and `renumbered_logical_locations` in `diff_query.rs` (R3 under
  `Full`).
- *New* `changed_end_reported` in `diff_query.rs`: on `ties()` output, changing one path
  result's `sink.owner` is one row on each side under `Full` (`assert_one_row_each_side`,
  `diff_query.rs:1353`). New because no existing test edits an end; Phase 6 widens it.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test --workspace

**As built.** An end's errors name the nested key (`source.owner`, `sink.physicalLocations`
and so on); an end without `taintVertex` or `owner` is an error too. Each physical location is
read by deserializing it as `serde-sarif`'s `PhysicalLocation`. `reads_kept_fields` also
covers both ends and a source result's `saturating`, which `doc()` in `parse.rs` now has; the
ends are set after the `json!` literal, which would otherwise pass the macro recursion limit.
`ends_compared` also checks that removing an end's `physicalLocations` is a change. `widened`
in `diff_query.rs` gives each end with a physical location a second one, so `shuffled_arrays`
asserts both ends' lists were reordered.

## Phase 6: pairs mode replaces label-pairs mode; not yet the default (R5-R10, R12, R14, R15, R18, D3, D4, D6)

Depends on: 5.

**What.** In the library, `Mode::Pairs` replaces `Mode::LabelPairs`, and the report's
`connections` replaces `label_pairs`. `--label-pairs-only` is removed from the CLI.
`Mode::Full` stays the default in this phase, so the CLI's remaining behavior does not
change. The report records its mode: a `Full` text report gains `flag: --strict`, and the
JSON gains `mode`.

**Files.**
- `ctadl-query-diff/src/parse.rs:186` — `query_row` also reads `eachSource` and `eachSink`.
  `Parsed` (`parse.rs:94`) returns each run's form beside the query rows: both flags, or none
  when the run records no query (read as `any -> any`), or "missing" when it records a query
  without them. A flag that is not a boolean is `Error::Property`. The query row that is
  compared stays `name` and `text`. `Parsed` also keeps each notification's descriptor id
  beside its row (`parse.rs:124`), so the driver can drop rows by id.
- `ctadl-query-diff/src/driver.rs:34` — `Mode::Pairs` in place of `Mode::LabelPairs`.
  `take_connections` in place of `take_label_pairs` (`driver.rs:172`), same shape: path
  results are taken out with `extract_if`, each gives up its two ends by move, and its code
  flow is dropped at once. A path result without `source` or without `sink` is an error. The
  form is the two files' common form, or the full pair when forms differ or a file has
  several. It is known before the results are taken, so an end the form drops is dropped
  there and never numbered; under `any -> any` nothing is sorted. Then (decided: the ends are
  numbered, so the label-pair code and `theorem_label_pairs_diff`,
  `sarif-canon/src/theorems.rs:1310`, apply unchanged and no new theorem is stated): make each
  kept end canonical (`canon_end_u32`), keep its physical locations as a set (`Vec::dedup_by`;
  `dedup_sorted` needs `Copy`), sort the kept ends of both files in place with
  `sort_unstable_by` and `cmp_end_u32`, and number them in one walk, equal neighbours alike.
  Keep one end per number, for printing; drop the rest. Each connection is
  `(Option<u32>, Option<u32>)`, a side `None` where the form drops it. Collect each file's
  connections in an `FxHashSet` first, as `take_label_pairs` does (`driver.rs:183`), then
  build one row per distinct connection for `label_pairs_u32`
  (`sarif-canon/src/u32_atoms.rs:114`), which returns them sorted and repeat-free; compare by
  `differing` (`driver.rs:206`) with `cmp_pair_u32` (`u32_atoms.rs:134`). Before the rest is
  made canonical: clear `props.labels` on results of `C0003.taint-source` and
  `C0004.taint-sink`, and drop `CTADL0103.path-without-code-flow` notifications;
  `notifications_a` and `notifications_b` count what is left. Cost: one pass over the path
  results and a sort of the kept ends, far below `Full`, since no code flow is made canonical.
- `ctadl-query-diff/src/lib.rs:48` — two `ErrorKind` variants, raised only under `Pairs`: a
  path result lacks `source` or `sink`, and a recorded query lacks its flags. Each message
  names the file and `--strict` (R10). The crate doc (`lib.rs:1`) describes `Pairs` in place
  of `LabelPairs`.
- `ctadl-query-diff/src/report.rs:12` — `mode`; `Connections` in place of `LabelPairs`
  (`report.rs:58`); `connections_differ` in place of `label_pairs_differ`; `identical`
  (`report.rs:72`) and `write_only_in` (`report.rs:206`) follow. A connection prints as one
  line of JSON with the sides the form keeps, `{}` under `any -> any`; samples are ordered by
  that text.
- `ctadl-ascent/src/main.rs:194` — `--label-pairs-only` and its help go; `main.rs:1043` picks
  `Full`.

**Tests.** Unit, `ctadl-query-diff/src/tests.rs`. The label-pair tests are converted, not
added to:
- *Converts* the builders: `flow_with` (`tests.rs:35`) and `flow_labelled` (`tests.rs:976`)
  write a `source` and a `sink`; `queried` (`tests.rs:98`) callers pass the two flags;
  `label_pairs_opts`, `diff_pairs`, `pair`, `only_in` (`tests.rs:1005-1036`) serve
  connections.
- *Converts* `label_pairs_ignore_paths` (`tests.rs:1046`), `label_pairs_are_a_set`
  (`tests.rs:1069`), `label_pairs_rest_in_full` (`tests.rs:1233`), `label_pairs_text`
  (`tests.rs:1354`), `label_pairs_json` (`tests.rs:1430`), `label_pairs_limit`
  (`tests.rs:1486`) and `label_pairs_swap_is_mirror` (`tests.rs:1531`) to connections under
  `each -> each`.
- *Converts* `label_pairs_empty_is_no_error` (`tests.rs:1120`) and `label_pairs_absent_is_none`
  (`tests.rs:1172`) into the refusal: a path result without `source`, or without `sink`, is
  an error under `Pairs` for every form, `any -> any` included, and is accepted under `Full`;
  a file with no path result is accepted. `label_pairs_errors` (`tests.rs:1292`) gains a
  recorded query without flags.
- *Converts* `old_modes_have_no_label_pairs` (`tests.rs:1570`): `Full` has no `connections`.
  The mode lists of `query_compared` (`tests.rs:826`) and `errors_are_errors` (`tests.rs:894`)
  name `Full` and `Pairs`.
- *Updates* `small_diff_text` (`tests.rs:266`) for the `flag: --strict` line and
  `json_matches_text` (`tests.rs:474`) for `mode`; nothing else in them changes (R15).
- *Extends* `reads_file_and_pools_runs` (`ctadl-query-diff/src/parse.rs:1417`) with the form of
  each run, and `bad_inputs_error` (`parse.rs:1255`) with a flag that is not a boolean.
- *New* `connections_by_form`, a table over the four forms; new because no converted test
  varies the form. Rows: `each -> any` a changed sink is identical and a changed source is one
  connection only in each; `any -> each` the mirror; `any -> any` paths with different ends
  are identical, and one path against none differs; files of different forms differ by query
  and are compared by full pair; two `C0003` results differing only in `taintLabels`, and a
  `CTADL0103` notification in one file only, are identical under `Pairs` and differ under
  `Full`; two `C0003` results differing only in `saturating` differ under both.

Integration, `ctadl-ascent/tests/integration/diff_query.rs`, on `ctadl query` output (R17):
- *Extends* `assert_identical` (`diff_query.rs:343`) to loop over `Full` and `Pairs`, so
  `self_identical`, `shuffled_arrays` and the three `renumbered_*` tests cover both (R3).
- *Converts* the helpers `wit`, `base_wit`, `try_diff_pairs`, `diff_pairs`, `pair_rows`,
  `assert_pairs_reported` (`diff_query.rs:1590-1689`) to read connections from `source` and
  `sink` by the form.
- *Converts* `label_pairs_self_identical` (`diff_query.rs:1696`), `label_pairs_shuffled_arrays`
  (`diff_query.rs:1703`), `label_pairs_duplicated_path_result` (`diff_query.rs:1727`),
  `label_pairs_deleted_path_result` (`diff_query.rs:1747`: the connection only in A),
  `label_pairs_changed_step_or_line` (`diff_query.rs:1773`: also a path with interior steps
  removed, another route between the same ends) and `label_pairs_rest_as_full`
  (`diff_query.rs:1889`). Each asserts the edit is still reported under `Full`.
- *Converts* `label_pairs_changed_labels` (`diff_query.rs:1847`): a changed label on a path
  result, on a `C0003` and on a `C0004` result is identical under `Pairs` and reported under
  `Full`. *Converts* `label_pairs_missing_sink_labels_is_none` (`diff_query.rs:1951`): a path
  result with `sink` removed is the error.
- *Extends* `changed_end_reported` (Phase 5): under `Pairs`, one connection only in each file.
- *New* fixtures `ties_any()` and `ties_each_source()` beside `ties()` (`diff_query.rs:59`),
  the same project queried with `source -> sink` and `each source -> sink` through `query_one`
  (`diff_query.rs:50`); new because no fixture has those forms. *New* test
  `connections_follow_the_form`: under `any -> any`, changing the one path's `source` and
  `sink` is identical; under `each -> any`, a changed `sink` is identical and a changed
  `source` is one connection only in each file.
- *Changed*: `diff_query_parses` (`ctadl-ascent/src/main.rs:1604`) asserts
  `--label-pairs-only` is an unknown argument and drops its help assertions about labels.
  `diff_query_label_pairs_exit_codes` (`ctadl-ascent/tests/integration/cli.rs:1705`) keeps
  what holds with no flag (the swapped steps exit 1) and that the two removed flags are
  unknown; Phase 7 rebuilds it around the default.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    grep -rn 'LabelPairs\|label_pairs_only\|label-pairs-only' ctadl-query-diff/src ctadl-ascent/src   # empty
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test --workspace

**As built.** `Parsed` gains `forms`, one `RunForm` per run (`Unrecorded`, `Missing`,
`Recorded(Form)`; `Form` has `ANY` and `EACH`), and `notifications` holds each row beside its
descriptor id as a pair. The errors are `ErrorKind::MissingEnd` and `ErrorKind::MissingForm`.
`take_connections` is split in two: `take_paths` moves each file's kept ends, canonical and
deduplicated, into one vector beside a slot (file, path index, side), and `connections` sorts
that vector, numbers it and builds both files' rows. `common_form` picks the form. `Report::mode`
serializes as `"full"` or `"pairs"`; `Connections` has `connections_a`, `connections_b`,
`only_in_a`, `only_in_b`; `render::connection` prints a connection. The `--help` text loses the
label-pair paragraph and names the `flag: --strict` line. `diff_query_parses` does not spell the
removed label-pair flag, since the gate's grep covers `ctadl-ascent/src`; `cli.rs` checks both
removed flags are usage errors, in `diff_query_label_pairs_exit_codes`, whose name Phase 7 keeps
or changes when it rebuilds it. Unit tests: `flow` writes the ends `a` and `x` (`source_end`,
`sink_end`, no physical location), so `small_diff_text`'s path row shows them; `flow_labelled`
became `flow_between(lines, source, sink)`; new builders `query_of`, `each_each`, `sink` and
`path_without_code_flow`; `without_path_results` became `pairs_rest`, which also strips what
pairs mode ignores. The converted tests are `connections_ignore_paths`,
`connections_are_a_set`, `missing_end_is_an_error` (from the two label-pair absence tests),
`connections_rest_in_full`, `pairs_errors`, `connections_text`, `connections_json`,
`connections_limit`, `connections_swap_is_mirror` and `full_mode_has_no_connections`; new are
`connections_by_form` and `connection_physical_locations_are_a_set`. `errors_are_errors` under
`Pairs` expects no error for a canonical-form error in a path result. `ends_compared` queries
`each -> each`, so a changed end is one connection on each side. Integration: `ties_project()`
holds the indexed project the three `ties*` fixtures query. The tests read a connection from
JSON through `end_key` (vertex without call site, owner, saturating, the physical locations
projected onto what the parser reads, as a sorted set) rather than predicting the printed row,
and `assert_conns_reported` reads the printed rows back the same way and checks they are in text
order. `connections_shuffled_arrays` shuffles the widened file; `connections_deleted_path_result`
checks every deletion, its connection only in A or nothing; `connections_changed_labels`
covers every path, source and sink result; `connections_rest_as_full` compares with the full
comparison of both files after `pairs_rest`, and leaves out the query removal of `QUERY_EDITS`,
which changes the form; `connections_missing_end_is_an_error` replaces
`label_pairs_missing_sink_labels_is_none`. The module doc's last paragraph describes
connections.

## Phase 7: pairs mode becomes the default; `--strict` (R5, R10, R11, R13, R16 for `--help`, D4)

Depends on: 6.

**What.** The default mode flips, in the library and the CLI. `--strict` selects `Mode::Full`.

**Files.**
- `ctadl-query-diff/src/driver.rs:23` and `driver.rs:51` — `#[default]` and
  `Options::default` both name `Pairs`.
- `ctadl-ascent/src/main.rs:161` — `DiffQueryArgs` gains `--strict`; `main.rs:1043` picks the
  mode. The help of the subcommand and of the flag describes the default, `--strict`, the
  refusal that names it, and that the default ignores labels on source and sink results and
  the count of paths without a code flow.
- `ctadl-query-diff/src/tests.rs:150` — `diff()` and the `Options::default()` literals of the
  tests that mean today's default name `Mode::Full`.
- `ctadl-ascent/tests/integration/cli.rs`.

**Tests.**
- *Extends* `diff_query_parses` (`ctadl-ascent/src/main.rs:1604`): `--strict` parses; the help
  contains `--strict`. Its assertion that the help never says "refuse" (`main.rs:1663`) is
  replaced by one that the help names `--strict` where it describes the refusal.
- *Rebuilds* `diff_query_label_pairs_exit_codes` (`cli.rs:1705`) as the default's exit codes:
  the swapped steps exit 1 under `--strict` and 0 with no flag; `--strict` output has the line
  `flag: --strict`; a changed `sinkLabels` exits 0 with no flag.
- *Extends* `diff_query_exit_independent_of_limit_and_json` (`cli.rs:1639`) to run with no flag
  and with `--strict` (R13).
- *Extends* `diff_query_malformed_exit_2` (`cli.rs:1616`): the `xfer` output, an `any -> any`
  query, with `source` removed from its path result exits 2 with no flag, stderr naming the
  file and `--strict`, and exits 0 or 1 under `--strict`.
- Existing: every `ctadl-query-diff` unit test passes with only the mode named.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --bin ctadl diff_query_parses
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test --workspace

**As built.** `diff_query_label_pairs_exit_codes` is renamed `diff_query_default_exit_codes`;
it also asserts the default report has no `flag: --strict` line. In `ctadl-query-diff`'s
tests, `full_opts()` names `Mode::Full`, and `diff()`, `output_is_deterministic` and
`limit_bounds_samples` use it; new `pairs_is_the_default` checks `Mode::default()` and
`Options::default()`. `diff_query_exit_independent_of_limit_and_json` now removes the first
result that is not a path result and changes the level of the first notification that is not
`CTADL0103`, so each edit differs under both modes. `diff_query_parses` checks that the
paragraph of the help that states the refusal says `--strict` accepts the file, with
whitespace normalized so that wrapping does not matter.

## Phase 8: documents (R16, D5)

Depends on: 7.

**What.** The documents state the new default and drop the two removed flags. No code
changes. No document cites a requirement, design or phase number.

**Files.**
- `docs/spec.md:92` — F12: the default, `--strict`, the refusal; the two flags and the sentence
  "No file is refused for lacking labels" (`docs/spec.md:99`) go. `docs/spec.md:238` — path
  results carry `source` and `sink`, and the run its query's two flags. `docs/spec.md:270` —
  the proof paragraph and the metamorphic-test paragraph name the default and its
  connections, and no longer the endpoints cut.
- `docs/debugging.md:185` — the pointer names the default. `docs/debugging.md:239` —
  *Comparing two query outputs*: usage, what the default compares and ignores, `--strict`, the
  report (`mode`, `connections`, `connections_differ`, `flag: --strict`), the examples
  regenerated from real runs, exit code 2 for a missing end or form. The sections on
  `--endpoints-only` (`docs/debugging.md:322`) and `--label-pairs-only`
  (`docs/debugging.md:331`), and the label-pair report, go.
- `docs/query.md:105` — *Reading the output* gains `source`, `sink`, the two flags and
  `saturating` on source results, and that
  each end matches its source or sink result. `docs/query.md:179` — *Equivalence of outputs*:
  two correct outputs of one query compare identical by default under every form.
- `ctadl-ascent/tests/integration/diff_query.rs:1` — the module doc describes the default.
- `nightly/README.md:31` — what the proofs cover, if the wording names the removed cut.

**Tests.** None new. The examples in `docs/debugging.md` are pasted from runs of the built
binary.

**Gate.**

    cargo fmt --all -- --check && cargo test --workspace
    grep -nE '\b(R|D)[0-9]+\b|Phase [0-9]' docs/spec.md docs/query.md docs/debugging.md   # no new hit
    grep -rn 'endpoints-only\|label-pairs-only\|endpoints_only\|label_pairs' docs/ nightly/README.md   # empty

**As built.** Also changed, outside the list: the doc comment of `QueryEndpoint::saturating`
(`ctadl-index/src/facts/query_endpoint.rs`), which said the flag is never written out, now
says `ctadl query` writes it on source results and a path result's `source`; and the
`formatter.rs` line citations of `docs/query.md` *Reading the output*, stale since Phase 1.
`docs/query.md` also gains `eachSource` and `eachSink` where it lists the recorded query's
fields. `nightly/README.md` is unchanged: it does not name the removed cut. The examples in
`docs/debugging.md` come from `ctadl go -m xfer.json -m q.ctadl` on `xfer.c` and on a copy
with `sink(s);` added, `q.ctadl` holding `query(source -> each sink);`; the default and
`--strict` reports, a relabeled path result (identical by default, different under
`--strict`), and the refusal message. `docs/debugging.md` says that by default a path result
is not made canonical, so its out-of-range index, empty thread flow or non-increasing
`executionOrder` is an error only under `--strict`. The module doc of `diff_query.rs` says
which mode each paragraph is about. `diff_query_parses` no longer checks that
`--endpoints-only` is unknown, so the acceptance grep over `ctadl-ascent/src` is empty;
`diff_query_default_exit_codes` (`cli.rs`) checks both removed flags.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/formatter.rs` | shared end helper; `source`, `sink`; the query's two flags | 1 |
| `ctadl-ascent/tests/integration/common.rs` | shape and match check of the ends and flags | 1 |
| `ctadl-ascent/tests/integration/step_props.rs`, `query_contract.rs` | rejected mutations; flags asserted | 1 |
| `xtask/src/assertions.rs` | the same check for the regression suite | 1 |
| `sarif-canon/src/types.rs` | `Endpoints` variant removed (2); `End`, two `Props` fields (3) | 2, 3 |
| `sarif-canon/src/order.rs` | cut removed (2); `ord_end`, statements (3); code and proofs (4) | 2, 3, 4 |
| `sarif-canon/src/canon.rs` | cut removed (2); canonical end (3, 4) | 2, 3, 4 |
| `sarif-canon/src/prims.rs` | `endpoints` removed | 2 |
| `sarif-canon/src/theorems.rs` | `endpoints_rule` removed (2); `end_permuted` (3); proof (4) | 2, 3, 4 |
| `sarif-canon/src/u32_atoms.rs` | argument removed (2); `cmp_end_u32`, `canon_end_u32` (3, 4) | 2, 3, 4 |
| `sarif-canon/src/smoke.rs` | cut's smokes removed (2); end smokes (3) | 2, 3 |
| `sarif-canon/src/lib.rs` | what is proved | 2, 4 |
| `ctadl-query-diff/src/parse.rs` | placeholders (3); ends (5); form, descriptor ids (6) | 3, 5, 6 |
| `ctadl-query-diff/src/render.rs` | `Endpoints` arm removed (2); prints the ends (5) | 2, 5 |
| `ctadl-query-diff/src/driver.rs` | endpoints mode removed (2); `Pairs` for `LabelPairs` (6); default (7) | 2, 6, 7 |
| `ctadl-query-diff/src/report.rs` | `endpoints_only` removed (2); `mode`, `connections` (6) | 2, 6 |
| `ctadl-query-diff/src/lib.rs` | error variants, crate doc | 2, 6 |
| `ctadl-query-diff/src/tests.rs` | per phase | 2, 5, 6, 7 |
| `ctadl-ascent/tests/integration/diff_query.rs` | per phase; module doc | 1, 2, 5, 6, 8 |
| `ctadl-ascent/src/main.rs` | flags removed (2, 6); `--strict`, help (7) | 2, 6, 7 |
| `ctadl-ascent/tests/integration/cli.rs` | removed flags (2, 6); default and `--strict` (7) | 2, 6, 7 |
| `docs/spec.md`, `docs/query.md`, `docs/debugging.md`, `nightly/README.md` | the new default | 8 |

`ctadl-ascent/tests/integration/diff_query.rs` is touched by both phases of wave 1: Phase 1
only adds two assertions at `diff_query.rs:716`; Phase 2 owns the rest of the file.

Not touched: `multiset-diff/` and `order-laws/` (the merge and its theorems are used as they
are); `sarif-canon/src/label_pairs.rs` and `sort.rs` (reused as they are);
`scripts/verus.sh`; `ctadl-index/src/facts/query_endpoint.rs`; the rule descriptors and the
SARIF validation rules, since property bags are free-form.

## Acceptance

- `scripts/check-all.sh` passes: format, clippy, workspace tests, regression, Verus.
- `grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs` is empty, and the
  statements about ends equal Phase 3's commit.
- `grep -rn 'endpoints_rule\|EndpointsOnly\|LabelPairs\|endpoints-only\|label-pairs-only'
  sarif-canon ctadl-query-diff ctadl-ascent/src docs` is empty.
- On `ctadl query` output, by the integration tests: R17's four ignored edits are identical by
  default and reported under `--strict`; a removed connection and a changed end are reported as
  exactly that; `any -> any` files with different pairs are identical.
- `ctadl diff-query --help` shows `--strict` and neither removed flag.
- The `sarif_canon` proof time against Phase 0 is reported.
- Before merging, `intent.md`, `spec.md` and `plan.md` leave the tree: `scripts/no-scratch.sh`
  rejects their title marker.

## Deferred

- Renaming `sarif-canon/src/label_pairs.rs`, `LabelRow` and `theorem_label_pairs_diff` for
  what they now serve, pairs of numbered ends, and dropping `side`
  (`sarif-canon/src/label_pairs.rs:79`), which nothing calls after Phase 6.
- An owner that tells apart two callees at one call site, and two functions with no name
  (`ctadl-ascent/src/query_engine/formatter.rs:2727-2733` names the first callee, or
  `unknown`). The end inherits what the source and sink results do today.
