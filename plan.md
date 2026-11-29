# diff-query compares connections by default: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This orders the work of the spec. R* and D* numbers are the
spec's, and the spec wins where the two disagree, except for the corrections listed below.
Each phase builds, passes the gate named in it, and is one commit.

Code, help text and documents never cite an R*, D*, P* or phase number.

## Corrections to the spec

- P1. **The form cannot be read as "begins with `each `".** D3 says a side is `each` when it
  begins with `each `. The recorded text is `query(<source> -> <sink>);`
  (`ctadl-ascent/src/models/portcullis/ast.rs:98-104`), so it begins with `query(`, and a kind
  constraint is a quoted string that may itself hold ` -> ` or `each `. This plan assumes: drop
  a leading `query(`; the source side is `each` when what follows begins with `each `; the sink
  side is what follows the first ` -> ` outside double quotes (a backslash escapes the next
  character), and is `each` when it begins with `each `. A text with no such ` -> ` is read as
  `each -> each`, the form that compares most. Hand-written texts without `query(`, as the unit
  tests use (`ctadl-query-diff/src/tests.rs:297`), read the same way.

## Judgment calls, assumed until the interview settles them

- J1. **How a connection meets R18.** An end holds a `Vec` of physical locations, so it is not
  `Copy` and Verus `==` on it is not equality of contents. `dedup_sorted`
  (`sarif-canon/src/prims.rs:260`) needs `T: Copy`, and `theorem_label_pairs_diff`
  (`sarif-canon/src/theorems.rs:1310`) is stated with `==` on the pairs. So
  `(Option<End>, Option<End>)` cannot use the label-pair machinery as it is. Assumed: the
  driver numbers the distinct canonical ends of both files by the proved order on ends
  (`cmp_end_u32`, Phase 2), equal ends getting one number. A connection is then
  `(Option<u32>, Option<u32>)`, and `label_pairs_u32` (`sarif-canon/src/u32_atoms.rs:114`),
  `cmp_pair_u32` (`sarif-canon/src/u32_atoms.rs:134`) and `theorem_label_pairs_diff` apply
  unchanged. No new theorem is stated. The alternative is view-based copies of `dedup_sorted`,
  `label_pairs` and the theorem.
- J3. **A global end repeats its declarations in every path result.** A global declared in k
  imports has k physical locations (`ctadl-ascent/src/query_engine/formatter.rs:2796-2805`).
  Today they are written once, in the endpoint's result. D1 writes them in every path result
  that ends there, so the SARIF and the results held in memory grow by paths x k. Assumed: D1
  as written, since k is the number of imports that declare one global. The alternative is to
  leave `physicalLocations` out of a global's end and compare it by vertex and owner.
- J2. **Which form decides what a file needs (R9 with R10).** When two files' forms differ,
  D3 compares by the full (source, sink) pair. Assumed: the missing-end check still goes by
  each file's own form, so an older `any -> any` file compared with an `each -> each` file is
  accepted and reported `DIFFERENT` by its query, not refused. In the full-pair comparison an
  end the file lacks is no end (`None`).

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1, 2 | 1 is what `ctadl query` writes; 2 is the proof statements; disjoint files |
| 2 | 3 | code and proofs against 2's statements |
| 3 | 4 | `diff-query` reads the two properties; needs 3's code and 1's output |
| 4 | 5 | pairs mode, added but not yet the default; needs 4's parse |
| 5 | 6 | the default flips, `--strict`, CLI and help |
| 6 | 7 | documents |

Phase 1 changes only the writer, and nothing reads the new properties until Phase 4, so its
delta is attributable. Phases 2 and 3 follow the split used for `sinkLabels` (commits
`9ba655f5c`, `f45867813`): statements with stubs first, then code and proofs. Phase 4 changes
what `--endpoints-only` and today's default compare. Phase 5 adds the new mode with every test
naming it explicitly. Phase 6 only changes which mode is the default and adds the flag, so a
test that breaks there relied on the old default. Phases 1 and 2 share no file: Phase 2 owns
`sarif-canon/` and the placeholder lines in `ctadl-query-diff/src/parse.rs`; Phase 1 owns
`ctadl-ascent/` and `xtask/`.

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

**What.** Record that the unchanged tree is green, and what the proofs cost, so later phases
are measured against it. Output goes to files outside the repo.

- `cargo test --workspace`, `cargo xtask regression`: the pass and fail lists.
- `scripts/verus.sh .`: pass, and the wall time of the `sarif_canon` step. Phase 3 deepens
  `ord_props`, which `lemma_ord_result_by_key` (`sarif-canon/src/order.rs:680`) and
  `theorem_diff_empty_iff_equal` (`sarif-canon/src/theorems.rs:1168`) unfold.
- `grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs`: empty.

**Gate.** All three commands pass. No commit.

## Phase 1: `ctadl query` writes each path result's source and sink (R1-R4, D1)

Depends on: nothing.

**What.** Every path result gains a `source` and a `sink` property. Nothing reads them yet, so
`diff-query` output does not change. Nothing else in the SARIF changes.

**Files.**
- `ctadl-ascent/src/query_engine/formatter.rs:2756` — `format_source_sink_results`. Factor out
  of its loop body one helper that returns an endpoint's vertex text
  (`vertex_text`, `formatter.rs:2780`), owner (`endpoint_logical_location`,
  `formatter.rs:2707`) and bare physical locations (the global-declaration and call-arg cases,
  `formatter.rs:2796-2814`). The `C0003`/`C0004` results are built from the helper's values and
  come out byte-identical.
- `ctadl-ascent/src/query_engine/formatter.rs:2489` — the path loop. Before the bag is attached
  (`formatter.rs:2574`), insert `source` from `sources[0]` and `sink` from `sinks[0]`, in D1's
  shape: `taintVertex`, `owner`, `physicalLocations` (left out when empty), and on `source`
  only, `saturating` (`QueryEndpoint::saturating`,
  `ctadl-index/src/facts/query_endpoint.rs:36`). `debug_assert` that every endpoint in a list
  agrees in vertex, saturating flag and call site, the parts that fix the end (not the built
  ends, which would cost a location list per endpoint per path): the lists share a vertex and saturating flag by `starts_at` and `ends_at`
  (`ctadl-ascent/src/query_engine/answer.rs:53-61`), and the call site follows from the vertex.
- The helper is called after `format_source_sink_results` (`formatter.rs:2480`), which has
  already added every endpoint's logical location, so `run.logicalLocations` does not change.
  Keep that order.
- `ctadl-ascent/tests/integration/common.rs:215` — `label_properties_problem`.
- `xtask/src/assertions.rs:260` — `check_label_properties`, the regression suite's copy of the
  same check.

**Tests.**
- *Extends* `label_properties_problem` (`common.rs:215`), which every integration test's query
  goes through (`common.rs:123`): a path result has `source` and `sink` of D1's shape (R1), and
  each equals some `C0003` (for `source`) or `C0004` (for `sink`) result of the run in
  `taintVertex`, in its set of physical locations, and in owner, the owner being `function ` or
  `global ` followed by the name the endpoint result's logical location resolves to (R2).
  `sink` has no `saturating`.
- *Extends* `check_label_properties` (`xtask/src/assertions.rs:260`) with the same check, so the
  regression suite runs it on every program it queries. Its unit tests' hand-written document
  (`xtask/src/assertions.rs:555`) gains the two properties, and one case that a path result
  without `source` is rejected.
- *Extends* the mutation tests of `ctadl-ascent/tests/integration/step_props.rs:305`: a path
  result with `source` removed, and one whose `sink.owner` is changed, are each rejected by
  `label_properties_problem`.
- Existing, unchanged: `determinism.rs` (byte-equal SARIF across intern orders), `sink_labels.rs`,
  `query_contract.rs`, `cli.rs`, `diff_query.rs`. They assert labels, functions, steps and
  messages, so passing unedited is the evidence for R4.
- Regression: `cargo xtask regression` passes as in Phase 0.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-ascent
    cargo test -p xtask
    cargo xtask regression

## Phase 2: statements of what comparing an end means (R7, R11, R12, R18, D2)

Depends on: nothing.

**What.** State, without proving or implementing, what `source` and `sink` are in the raw and
canonical forms. Behavior is unchanged: the parser leaves both at `None`. Bodies that no
longer verify are admitted, each marked `STUB`, as commit `9ba655f5c` did.

**Files.**
- `sarif-canon/src/types.rs:70` — new `End<A>`: `vertex: A`, `owner: A`,
  `physical: Vec<Physical<A>>` (a bag; absent read as empty), `saturating: Option<bool>`. New
  view `EndV<A>`. `Props` and `PropsV` (`types.rs:246`) gain `source` and `sink`, each
  `Option<End<A>>`, after `import`. Nothing existing holds a vertex, an owner and a bag of
  physical locations; `Physical` (`types.rs:51`) is reused for the bag.
- `sarif-canon/src/order.rs:152` — `ord_end`, from `ord_physical` (`order.rs:134`) and
  `ord_opt_bool` (`order.rs:71`); `ord_props` compares `source` then `sink` last. Signatures:
  `lemma_ord_end` (total, and `Equal` exactly on equal views), `cmp_end` with
  `o == ord_end(oa)(x@, y@)`. `lemma_ord_props` (`order.rs:502`) and `cmp_props`
  (`order.rs:1289`) keep their contracts.
- `sarif-canon/src/canon.rs:141` — `spec_canon_end` sorts the physical bag; `spec_canon_props`
  applies it to both; `spec_endpoints_result` (`canon.rs:206`) keeps both.
- `sarif-canon/src/theorems.rs:73` — `end_permuted` (vertex, owner and saturating equal, the
  physical bags permuted); `props_permuted` requires it of both ends. The three theorems'
  statements do not change.
- `sarif-canon/src/u32_atoms.rs:99` — signatures and contracts of `cmp_end_u32` and
  `canon_end_u32`, which Phase 5 calls. `canon_end_u32` takes the end by value, as `canon_bag`
  (`sarif-canon/src/prims.rs:220`) takes its `Vec`, so no end is copied.
- `sarif-canon/src/smoke.rs` — smoke proofs, below.
- `ctadl-query-diff/src/parse.rs:397` and its test literals — `source: None, sink: None`,
  marked `STUB`, so the workspace builds. The `Props` literals in `sarif-canon`'s own tests
  likewise.

**Tests.** Smoke proofs using no admitted fact, on the pattern of the `sinkLabels` set
(`sarif-canon/src/smoke.rs:1438`):
- *not vacuous:* two props whose `source` differs by a permuted physical bag meet
  `lemma_props_permuted`'s hypothesis.
- *passes:* the canonical form sorts an end's physical bag; the endpoints cut keeps `source`
  and `sink`; the order tells apart props that differ only in `source` vertex, only in owner,
  only in saturating, only in a physical location; an absent `source` orders before a present
  one.
- *fails:* ends with different owners, or bags of different size, are not permuted; a `source`
  and a `sink` with swapped values do not have the same canonical form.
- Existing: `cargo test --workspace` passes unchanged.

**Gate.**

    scripts/verus.sh .
    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    grep -n 'STUB' sarif-canon/src/*.rs ctadl-query-diff/src/parse.rs   # the commit message lists each

**Review.** The user checks the statements against the spec before Phase 3 starts.

## Phase 3: the code and proofs for ends (R11, R12, R18, D2)

Depends on: 2.

**What.** Fill in Phase 2's stubs: the executable code and every admitted proof. It may add
helper definitions, lemmas, proof blocks and invariants. It does not change a statement. If a
statement is false or unprovable, it stops and reports; the change is the user's call. The
parser still writes `None`, so `diff-query` does not change.

**Files.**
- `sarif-canon/src/order.rs` — `lemma_ord_end`, `cmp_end`, `lemma_ord_props`, `cmp_props`.
  Reuses `lemma_ord_physical` (`order.rs:468`), `cmp_physical` (`order.rs:1240`),
  `cmp_opt_bool` (`order.rs:776`), `cmp_opt_atom` (`order.rs:796`). A lexicographic comparison
  of two `[Physical]` is new; none exists.
- `sarif-canon/src/canon.rs` — `canon_props` (`canon.rs:935`) and `endpoints_result`
  (`canon.rs:1088`). The bag is sorted with `canon_bag` (`sarif-canon/src/prims.rs:220`) as
  `bag_locations` (`canon.rs:596`) does, and copied with `copy_physical` (`prims.rs:673`).
- `sarif-canon/src/theorems.rs:682` — `lemma_props_permuted`, by `lemma_bag_eq`
  (`theorems.rs:295`).
- `sarif-canon/src/u32_atoms.rs` — `cmp_end_u32`, `canon_end_u32`.
- `sarif-canon/src/lib.rs:14` — the list of what is proved names the ends.

**Tests.**
- *Extends* `cmp_result_matches_derived_ord` (`sarif-canon/src/order.rs:1746`): its mirror
  type, generator and mutations gain the two ends.
- *Extends* `label_bags_sorted_and_kept_for_endpoints` (`sarif-canon/src/canon.rs:1308`): an
  end's physical bag is sorted, and the endpoints cut keeps both ends.
- *Extends* `sorted_by_cmp_result_u32` (`sarif-canon/src/u32_atoms.rs:181`) with results that
  differ only in an end, and asserts `cmp_end_u32` is `Equal` on two ends whose bags are
  permuted, after `canon_end_u32`.
- Existing: all of `cargo test --workspace`.

**Gate.**

    scripts/verus.sh .
    grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs   # empty
    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test --workspace

The controller diffs the statements against Phase 2's commit. Compare the `sarif_canon`
proof time with Phase 0; a large rise is reported, not hidden by raising limits silently.

## Phase 4: `diff-query` reads and prints the two properties (R7, R11, R12, D2)

Depends on: 1, 3.

**What.** The parser reads `source` and `sink`; the printed form of a result shows them. This
changes behavior: today's default and `--endpoints-only` now compare them, and
`--label-pairs-only` still does not (it drops path results before they are made canonical,
`ctadl-query-diff/src/driver.rs:185`). A file without the properties parses as before.

**Files.**
- `ctadl-query-diff/src/parse.rs:395` — `props` reads each end: `taintVertex` through
  `without_call_site` (`parse.rs:515`), `owner`, `physicalLocations` (absent is empty) through
  `physical` (`parse.rs:343`), `saturating`. A wrong shape is `Error::Property`, as for the
  other properties. Remove the `STUB` marks.
- `ctadl-query-diff/src/render.rs:154` — `props` prints `source` and `sink` under their SARIF
  names, physical locations by `physical` (`render.rs:122`).
- `ctadl-query-diff/src/tests.rs`, `ctadl-ascent/tests/integration/diff_query.rs`.

**Tests.**
- *Extends* `bad_inputs_error` (`ctadl-query-diff/src/parse.rs`): a `source` that is not an
  object, and one whose `physicalLocations` is not an array, are errors.
- *New* `ends_compared` in `ctadl-query-diff/src/tests.rs`, beside `sink_labels_compared`
  (`tests.rs:936`), which it is modelled on; new because no existing test edits a nested
  property. Under `Full` and `EndpointsOnly`: a changed `source.owner`, `sink.taintVertex`,
  `source.saturating` or physical location is one result more on each side; a reordered
  `physicalLocations` and a changed `call-arg` instruction id are identical. Under `LabelPairs`
  all are identical.
- *Extends* `shuffle` (`ctadl-ascent/tests/integration/diff_query.rs:478`) to shuffle
  `source.physicalLocations` and `sink.physicalLocations`, so `shuffled_arrays` covers them.
- Existing, now covering the ends on real output with no edit: `renumbered_ids`,
  `renumbered_callee_ids` and `renumbered_logical_locations` in `diff_query.rs` (R3 under the
  two older modes).
- *New* `changed_end_reported` in `diff_query.rs`: on `ties()` output, changing one path
  result's `sink.owner` is one row on each side under `Full` and `EndpointsOnly`
  (`assert_one_row_each_side`, `diff_query.rs:1353`). New because no existing test edits an end;
  Phase 5 widens it.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test --workspace

## Phase 5: pairs mode, not yet the default (R5-R10, R14, R15, R18, D3, D4)

Depends on: 4.

**What.** `Mode` gains `Pairs`. `Mode::Full` stays the default in this phase, so the CLI does
not change. The report records its mode and, in pairs mode, the connections. The JSON key
`endpoints_only` is replaced by `mode`, and a `Full` text report gains `flag: --strict`.

**Files.**
- `ctadl-query-diff/src/parse.rs:186` — the form of each run's query, read as P1 says, returned
  in `Parsed` (`parse.rs:94`) beside the query rows; a run with no query is `any -> any`.
  `Parsed` also keeps each notification's descriptor id beside its row (`parse.rs:124`), so the
  driver can drop rows by id.
- `ctadl-query-diff/src/driver.rs:21` — `Mode::Pairs`. A `take_connections` beside
  `take_label_pairs` (`driver.rs:172`), same shape: path results are taken out with
  `extract_if`, each gives up its two ends by move, and its code flow is dropped at once.
  The form is the two files' common form, or the full pair when forms differ or a file has
  several. It is known before the results are taken, so an end the form drops is dropped
  there and never numbered; under `any -> any` nothing is sorted. Then, per J1: make each kept
  end canonical (`canon_end_u32`, which takes the end by value and sorts its own `Vec`), keep
  its physical locations as a set (`Vec::dedup_by`; `dedup_sorted` needs `Copy`), sort the
  kept ends of both files in place with `sort_unstable_by` and `cmp_end_u32`, and number them
  in one walk, equal neighbours alike. Keep one end per number, for printing; drop the rest.
  Each connection is `(Option<u32>, Option<u32>)`, a side `None` where the form drops it.
  Collect each file's connections in an `FxHashSet` first, as `take_label_pairs` does
  (`driver.rs:183`), then build one row per distinct connection for `label_pairs_u32`, which
  returns them sorted and repeat-free; compare by `differing` (`driver.rs:206`) with
  `cmp_pair_u32`. Cost: one pass over the path results and a sort of the kept ends. That is
  more than D3's "a sort of the distinct connections", and still far below strict mode, since
  no code flow is made canonical.
  Before the rest is made canonical: clear `props.labels` on results of
  `C0003.taint-source` and `C0004.taint-sink`, and drop `CTADL0103.path-without-code-flow`
  notifications; `notifications_a` and `notifications_b` count what is left.
- `ctadl-query-diff/src/lib.rs:48` — `ErrorKind::MissingEnd`, raised per J2, with a message
  naming the file and `--strict`, `--endpoints-only`, `--label-pairs-only`. The crate doc
  (`lib.rs:1`) describes the mode.
- `ctadl-query-diff/src/report.rs:12` — `mode` replaces `endpoints_only` (`report.rs:17`);
  `connections: Option<Connections>` shaped like `LabelPairs` (`report.rs:58`);
  `connections_differ`; `identical` (`report.rs:72`) includes it. `write_only_in`
  (`report.rs:206`) takes the noun. A connection prints as one line of JSON with the sides the
  form keeps, `{}` under `any -> any`; samples are ordered by that text.
- `ctadl-query-diff/src/tests.rs`, `ctadl-ascent/tests/integration/diff_query.rs`.

**Tests.** Unit, `ctadl-query-diff/src/tests.rs`:
- *Extends* the mode lists of `query_compared` (`tests.rs:826`), `errors_are_errors`
  (`tests.rs:894`) and `old_modes_have_no_label_pairs` (`tests.rs:1570`) with `Pairs`; the last
  also asserts `connections` is `None` in the three other modes.
- *Extends* `json_matches_text` (`tests.rs:474`) and `label_pairs_json` (`tests.rs:1430`): `mode` in place of
  `endpoints_only`; under `Pairs`, `connections` and `connections_differ`.
- *Updates* `small_diff_text` (`tests.rs:266`) for the `flag: --strict` line; nothing else in
  that text changes (R15). The struct updates at `tests.rs:1281` and `diff_query.rs:1938` set
  `mode`.
- *New* `form_of_query_text` in `ctadl-query-diff/src/parse.rs` tests, a table: the four
  canonical texts, each with and without `query(`; a kind holding ` -> ` and `each `; an
  escaped quote; no separator. New because nothing parses the text today.
- *New* `connections_by_form`, a table over the four forms on hand-built files; new because the
  subject is a new mode. Rows: `each -> each` two paths with one pair count once;
  `each -> any` a changed sink is identical and a changed source is one connection only in
  each; `any -> each` the mirror; `any -> any` paths with different ends are identical, and one
  path against none differs; files of different forms differ by query and are compared by full
  pair; a missing needed end is `MissingEnd` and a missing unneeded end is accepted (R10, J2);
  two `C0003` results differing only in `taintLabels`, and a `CTADL0103` notification in one
  file only, are identical under `Pairs` and differ under `Full`.

Integration, `ctadl-ascent/tests/integration/diff_query.rs`, on `ctadl query` output (R17):
- *Extends* `assert_identical` (`diff_query.rs:343`) to loop over `Pairs` too, so
  `self_identical`, `shuffled_arrays` and the three `renumbered_*` tests cover it (R3).
- *Extends* `swapped_steps` (`diff_query.rs:1111`), `duplicated_result` (`diff_query.rs:1092`)
  and `changed_sink_labels_reported` (`diff_query.rs:1174`): each edit is identical under
  `Pairs` and still reported under `Full`. `swapped_steps` gains a second edit, a path with
  interior steps removed (another route between the same ends).
- *Extends* `changed_sink_labels_reported` with an edit of `taintLabels` on a `C0003` and on a
  `C0004` result: identical under `Pairs`, reported under `Full`.
- *Extends* `deleted_result` (`diff_query.rs:1076`): deleting a path result that alone gives
  its connection is exactly one connection only in A under `Pairs`.
- *Extends* `changed_end_reported` (Phase 4): under `Pairs`, one connection only in each file.
- *New* fixtures `ties_any()` and `ties_each_source()` beside `ties()` (`diff_query.rs:59`),
  the same project queried with `source -> sink` and `each source -> sink` through `query_one`
  (`diff_query.rs:50`); new because no fixture has those forms. *New* test
  `connections_follow_the_form`: under `any -> any`, changing the one path's `source` and
  `sink` is identical, and removing both properties is accepted; under `each -> any`, a changed
  `sink` is identical and a removed `source` is `MissingEnd`.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test --workspace

## Phase 6: pairs mode becomes the default; `--strict` (R5, R10-R13, R16 for `--help`, D4)

Depends on: 5.

**What.** The default mode flips, in the library and the CLI. `--strict` selects `Mode::Full`.

**Files.**
- `ctadl-query-diff/src/driver.rs:23` and `driver.rs:51` — `#[default]` and
  `Options::default` both name `Pairs`.
- `ctadl-ascent/src/main.rs:161` — `DiffQueryArgs` gains `--strict`; the three flags conflict
  with each other (`main.rs:193` is pairwise today). `main.rs:1043` picks the mode. The help of
  the subcommand and of each flag describes the default, `--strict`, the refusal and its three
  flags, and that the default ignores labels on source and sink results and the count of paths
  without a code flow.
- `ctadl-query-diff/src/tests.rs:150` — `diff()` and the `Options::default()` literals of the
  tests that mean today's default name `Mode::Full`.
- `ctadl-ascent/tests/integration/cli.rs`.

**Tests.**
- *Extends* `diff_query_parses` (`ctadl-ascent/src/main.rs:1604`): `--strict` parses; each pair
  of the three flags is `ArgumentConflict`; the help contains `--strict`. Its assertion that the
  help never says "refuse" (`main.rs:1663`) is replaced by one that the help names the three
  flags where it describes the refusal.
- *Extends* `diff_query_label_pairs_exit_codes` (`cli.rs:1741`): the swapped steps exit 1 under
  `--strict` and 0 with no flag; `--strict` output has the line `flag: --strict`.
- *Extends* `diff_query_exit_independent_of_limit_and_json` (`cli.rs:1639`) to run with no flag
  and with `--strict` (R13).
- *Extends* `diff_query_malformed_exit_2` (`cli.rs:1616`): a file from an `each source -> sink`
  query with `source` removed exits 2 with no flag, stderr naming the file and the three flags,
  and exits 0 or 1 under each of the three flags.
- Existing: every `ctadl-query-diff` unit test passes with only the mode named.

**Gate.**

    cargo fmt --all -- --check && cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-query-diff
    cargo test -p ctadl-ascent --bin ctadl diff_query_parses
    cargo test -p ctadl-ascent --test integration diff_query
    cargo test --workspace

## Phase 7: documents (R16, D5)

Depends on: 6.

**What.** The documents state the new default. No code changes. No document cites a
requirement, design, correction or phase number.

**Files.**
- `docs/spec.md:92` — F12: the default, `--strict`, the refusal; the sentence "No file is
  refused for lacking labels" (`docs/spec.md:99`) is narrowed. `docs/spec.md:238` — path
  results carry `source` and `sink`. `docs/spec.md:270` — the proof paragraph and the
  metamorphic-test paragraph name the default and its connections.
- `docs/debugging.md:185` — the pointer. `docs/debugging.md:239` — *Comparing two query
  outputs*: usage, what the default compares and ignores, `--strict`, the report (`mode`,
  `connections`, `connections_differ`, `flag: --strict`), the examples regenerated from real
  runs, exit code 2 for a missing end. `docs/debugging.md:329` — the sentence that a flag never
  changes whether a file is accepted states the exception.
- `docs/query.md:105` — *Reading the output* gains `source` and `sink` and that each matches
  its source or sink result. `docs/query.md:179` — *Equivalence of outputs*: two correct
  outputs of one query compare identical by default under every form.
- `ctadl-ascent/tests/integration/diff_query.rs:1` — the module doc gains the default.

**Tests.** None new. The examples in `docs/debugging.md` are pasted from runs of the built
binary.

**Gate.**

    cargo fmt --all -- --check && cargo test --workspace
    grep -nE '\b(R|D|P|J)[0-9]+\b|Phase [0-9]' docs/spec.md docs/query.md docs/debugging.md   # no new hit
    grep -rn 'endpoints_only"' docs/                                                          # empty

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/formatter.rs` | shared end helper; `source`, `sink` on path results | 1 |
| `ctadl-ascent/tests/integration/common.rs` | shape and match check of the ends | 1 |
| `ctadl-ascent/tests/integration/step_props.rs` | two rejected mutations | 1 |
| `xtask/src/assertions.rs` | the same check for the regression suite | 1 |
| `sarif-canon/src/types.rs` | `End`, `EndV`; two `Props` fields | 2 |
| `sarif-canon/src/order.rs` | `ord_end`, statements (2); code and proofs (3) | 2, 3 |
| `sarif-canon/src/canon.rs` | canonical end, endpoints cut keeps ends | 2, 3 |
| `sarif-canon/src/theorems.rs` | `end_permuted` (2); `lemma_props_permuted` (3) | 2, 3 |
| `sarif-canon/src/u32_atoms.rs` | `cmp_end_u32`, `canon_end_u32` | 2, 3 |
| `sarif-canon/src/smoke.rs` | smoke proofs | 2 |
| `sarif-canon/src/lib.rs` | what is proved | 3 |
| `ctadl-query-diff/src/parse.rs` | placeholders (2); ends (4); form, descriptor ids (5) | 2, 4, 5 |
| `ctadl-query-diff/src/render.rs` | prints the ends | 4 |
| `ctadl-query-diff/src/driver.rs` | `Mode::Pairs` (5); default (6) | 5, 6 |
| `ctadl-query-diff/src/report.rs` | `mode`, `connections` | 5 |
| `ctadl-query-diff/src/lib.rs` | `MissingEnd`, crate doc | 5 |
| `ctadl-query-diff/src/tests.rs` | per phase | 4, 5, 6 |
| `ctadl-ascent/tests/integration/diff_query.rs` | per phase; module doc | 4, 5, 7 |
| `ctadl-ascent/src/main.rs` | `--strict`, conflicts, help, its test | 6 |
| `ctadl-ascent/tests/integration/cli.rs` | default and `--strict` exit codes | 6 |
| `docs/spec.md`, `docs/query.md`, `docs/debugging.md` | the new default | 7 |

Not touched: `multiset-diff/` and `order-laws/` (the merge and its theorems are used as they
are); `sarif-canon/src/label_pairs.rs`, `sort.rs` and `prims.rs` (reused, per J1);
`scripts/verus.sh`; `ctadl-index/src/facts/query_endpoint.rs`; the rule descriptors and the
SARIF validation rules, since property bags are free-form.

## Acceptance

- `scripts/check-all.sh` passes: format, clippy, workspace tests, regression, Verus.
- `grep -n 'admit\|assume(\|STUB\|external_body' sarif-canon/src/*.rs` is empty, and the
  statements equal Phase 2's commit.
- `grep -rn 'endpoints_only' ctadl-query-diff/src/report.rs docs/` finds no JSON key.
- On `ctadl query` output, by the integration tests: R17's four ignored edits are identical by
  default and reported under `--strict`; a removed connection and a changed end are reported as
  exactly that; `any -> any` files with different pairs are identical.
- `ctadl diff-query --help` shows `--strict` and the three mutually exclusive flags.
- The `sarif_canon` proof time against Phase 0 is reported.
- Before merging, `intent.md`, `spec.md` and `plan.md` leave the tree: `scripts/no-scratch.sh`
  rejects their title marker.

## Deferred

- An owner that tells apart two callees at one call site, and two functions with no name
  (`formatter.rs:2727-2733` names the first callee, or `unknown`). The end inherits what the
  source and sink results do today.
