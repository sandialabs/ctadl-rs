# A label-pair mode for `ctadl diff-query`: requirements and design - DO-NOT-MERGE

Source: `intent.md`. It refines step 2 of `goal.md` and must stay consistent
with `docs/query.md` (the contract) and `docs/spec.md` (F12 and the proofs and
metamorphic tests of §3.2). It does not sequence the work.

## Background

- `ctadl diff-query A B` parses both files whole, makes each a sorted
  `Vec<CanonResult>`, and reports the results, notifications and invocation
  statuses whose counts differ (`ctadl-query-diff/src/driver.rs:48-101`).
  `--endpoints-only` cuts results of `C0001.tainted-path` to their first and
  last steps (`driver.rs:15`, `sarif-canon/src/canon.rs:241-255`).
- The parser reads the file's bytes and a full `serde-sarif` document, and
  keeps every step of every result (`ctadl-query-diff/src/parse.rs:94-100`).
- A path result is a `C0001.tainted-path` result of kind `fail`; an absent
  `kind` reads as `fail` (`parse.rs:185`). `ctadl query` writes `taintLabels`
  and `sinkLabels` on every one, each a sorted array of distinct strings
  (`ctadl-ascent/src/query_engine/formatter.rs:3214-3215`, `3263-3264`). The
  `open` and `notApplicable` results carry no properties
  (`formatter.rs:916-940`).
- Only the human, debug and agent profiles write path results
  (`formatter.rs:1034-1039`).
- The parser tells an absent label property (`None`) from an empty one
  (`sarif-canon/src/types.rs:66-74`).
- The default compares everything, and a flag makes the check looser:
  `--endpoints-only` is the one such flag today
  (`ctadl-ascent/src/main.rs:170-175`).

## Terms

| Term | Meaning |
|---|---|
| path result | A result with `ruleId` `C0001.tainted-path` and kind `fail`, in any run of the file. |
| `Wit(F)` | The set of pairs `(a, b)` such that some path result of file `F` has `a` in `taintLabels` and `b` in `sinkLabels`. `docs/query.md:52`. |
| label row | What the mode reads of one result: its rule, its kind, and its `taintLabels` and `sinkLabels`, each absent or a list. |

## Requirements

**The comparison**

- R1. **The mode.** `ctadl diff-query A B --label-pairs-only` compares the
  path results of the two files as `Wit(A)` and `Wit(B)`, and everything else
  as the full comparison does. The files agree exactly when the two sets are
  equal and the full comparison finds no difference in the rest.
- R2. **Path results.** Of the path results only `Wit` is compared: not their
  paths, endpoints, locations, other properties or number.
- R3. **The rest.** Results that are not path results, the `open` and
  `notApplicable` `C0001.tainted-path` results among them, notifications and
  invocation statuses are compared exactly as without the flag. That
  includes `C0002` and `C0007`, which read everything the search reaches: a
  search that stops early and changes them is reported as `DIFFERENT`, until
  `goal.md`'s open question 2 says whether they may change.
- R4. **Sets.** A pair counts once however many results, runs or repeated
  labels witness it.
- R5. **Empty is not an error.** A path result with an empty `taintLabels` or
  `sinkLabels` adds no pairs. A file with no path results has `Wit = ∅`.
- R6. **Refusal.** A file with a path result that lacks `sinkLabels` or
  `taintLabels` is refused: exit 2, with a message that names the file and the
  missing property. The other file's contents do not matter.
- R7. **Other errors.** The mode exits 2 on every parse error the full
  comparison does (`ctadl-query-diff/src/parse.rs:24-41`), and on the errors
  of the canonical form (`sarif-canon/src/types.rs:225-232`) in a result that
  is not a path result. A path result is not made canonical, so those errors
  are not reported for it.

**The command**

- R8. **Flags.** The full comparison stays the default. `--label-pairs-only`
  selects the new mode; giving it with `--endpoints-only` is a usage error.
  `--endpoints-only` stays in this work; the new mode is to replace it in a
  later change.
- R9. **Old modes unchanged.** Without `--label-pairs-only`, the text and JSON
  output, the exit code and the errors are what they are today.
- R10. **Report.** The report is the full comparison's, with a
  `flag: --label-pairs-only` line, a results section that covers the results
  that are not path results, and after it a label-pairs section: the number
  of pairs in each `Wit`, then the pairs only in A and the pairs only in B, at
  most `--limit` each, ordered by label text, with how many were not shown.
  `--json` carries the same.
- R11. **Exit code.** 0 when the first line is `IDENTICAL`, 1 when it is
  `DIFFERENT`, 2 on an error. Neither `--limit` nor `--json` changes it.

**Proof**

- R12. **Proved core.** Verus proves that the pairs computed for a file are
  exactly `Wit` of its label rows, sorted and without duplicates, or the
  refusal of R6 exactly when R6 says so.
- R13. **Proved difference.** Verus proves that the merge of two such
  sequences reports exactly the pairs in one set and not the other, each once,
  and reports nothing exactly when the sets are equal.
- R14. **Checked with the rest.** The proofs are part of the `verus` flake
  check, and the existing theorems still verify.

**Cost**

- R15. **No search.** The mode reads only the two files. It never opens an
  index and never searches.
- R16. **Memory.** No more than the full comparison holds, plus the distinct
  label rows and the pairs formed.
- R17. **Time.** Parsing, and comparing what is not a path result, cost what
  they cost the full comparison. Forming pairs costs
  |`taintLabels`| × |`sinkLabels`| for each distinct label row, not for each
  path result, plus sorting the pairs formed.
- R18. **Nothing else worse.** The full and `--endpoints-only` comparisons
  keep their asymptotic time and memory.

**Tests and documents**

- R19. **Existing tests.** Every existing `diff-query` test passes with its
  assertions unchanged.
- R20. **New tests.** On real `ctadl query` output in each profile that writes
  path results: shuffled arrays, a duplicated path result, a deleted path
  result whose pairs another witnesses, and a changed step or line of a path
  result report no difference. A changed sink or source label is reported as
  exactly the pairs it changes. A changed notification, a changed status, and
  a deleted result of another rule are reported as the full comparison
  reports them. A path result with `sinkLabels` removed is refused.
- R21. **Documents.** `docs/spec.md` (F12, the proofs, the metamorphic tests),
  `docs/debugging.md` (*Comparing two query outputs*), `docs/query.md`
  (*Equivalence of outputs* names the command) and the subcommand's `--help`
  describe the new mode beside the two it joins.

## Design

Code and help text do not cite requirement numbers.

### D1. The proved core, in `sarif-canon`

A new module next to `canon.rs`. It does not go through `CanonResult`: a pair
set is not a per-result cut, since one result yields many pairs and the pool
is a set. Cutting each result to its two label lists would compare label-set
combinations, and call `{a}×{x,y}` different from `{a}×{x}` plus `{a}×{y}`.

- `LabelRow<A> { rule: Option<A>, kind: A, labels: Option<Vec<A>>,
  sink_labels: Option<Vec<A>> }`, with a view as the other raw types have.
- `spec_wit(rule, fail, rows) -> Set<(A, A)>`: the pairs `(a, b)` with a row
  whose rule is `Some(rule)`, whose kind is `fail`, and whose `labels` holds
  `a` and `sink_labels` holds `b`. Being a set, it cannot depend on the order
  of rows or labels or on repeats.
- `label_pairs(rows, rule, fail, cmp) -> Result<Vec<(A, A)>, Error>`. It
  returns `Err(Error::NoLabels)`, a new variant, exactly when some row of the
  rule and kind has `labels` or `sink_labels` absent. Otherwise the result is
  strictly increasing under `ord_pair(oa, oa)`
  (`sarif-canon/src/order.rs:277`) and its elements are exactly `spec_wit`.
- It forms each selected row's product, sorts with the crate's verified sort
  (`sarif-canon/src/sort.rs:72`), and drops equal neighbours. The crate has no
  dedup today (`prims.rs:63`); this adds one, with its proof.
- The difference theorem instantiates
  `theorem_reports_exactly_count_differences`
  (`multiset-diff/src/proofs.rs:555`), as `theorem_diff_empty_iff_equal` does
  (`sarif-canon/src/theorems.rs:1164`). With no duplicates every reported
  count is 1 against 0, so the reported rows are the symmetric difference.
- A `u32` entry point beside `canon_runs_u32`
  (`sarif-canon/src/u32_atoms.rs:72`).
- `canon_runs` and `endpoints_rule` keep their signatures (R9, R14).

### D2. Splitting a parsed file, in `ctadl-query-diff`

- Each file is read by `read_runs` (`parse.rs:94`), as in the other modes.
- In the new mode the driver takes the path results out of each parsed run.
  What is left goes to `canon_runs_u32` with no endpoints rule, and from there
  through the code path of the full comparison (`driver.rs:65-82`).
- Each path result taken out is projected to a label row, with each label
  list sorted and deduplicated, and the rows go into a hash set. So what
  reaches the proved core is the distinct rows (R17), and a path result's
  steps are dropped once its row is taken (R16).
- The split, the projection and the dropping of repeated rows are outside the
  proofs. Dropping repeats does not change `spec_wit`.
- The rule and kind atoms are interned before the split, so a file without
  them gets atoms no result holds.

### D3. Mode, report and errors

- `Options.endpoints_only: bool` (`driver.rs:26`) becomes
  `mode: Mode { Full, EndpointsOnly, LabelPairs }`, and `Default` stays the
  full comparison.
- `Report` (`report.rs:11-40`) gains an optional label-pairs section: the two
  set sizes and the samples of each side. It is absent in the old modes and
  left out of their JSON, so their output does not change (R9).
- `identical()` (`report.rs:45-49`) also requires the two sets to be equal
  when the section is present.
- In the text the section follows the results (`report.rs:84-86`):
  `label pairs: A n, B m`, then `only in A: k label pairs, j not shown` and a
  line per pair, rendered as `{"taintLabel":"a","sinkLabel":"b"}`; then the
  same for B. Samples reuse `differing` (`driver.rs:105-126`).
- `ErrorKind` (`lib.rs:40-46`) gains the refusal, which carries the missing
  property's name.
- `DiffQueryArgs` (`ctadl-ascent/src/main.rs:151-176`) gains
  `--label-pairs-only`, which conflicts with `--endpoints-only`.

### D4. Tests and documents

- The places that build `Options` as a struct literal name the mode:
  `ctadl-ascent/src/main.rs:1024-1027`,
  `ctadl-ascent/tests/integration/diff_query.rs:342-348`, and the unit tests
  that set `endpoints_only` (`ctadl-query-diff/src/tests.rs:514`, `661`,
  `786`, `829`); `tests.rs:857` reads the field and prints the mode instead.
  No assertion changes. Tests that use only `Options::default()` or set only
  `limit` do not change.
- The unit fixture has no `sinkLabels` (`ctadl-query-diff/src/tests.rs:54-58`);
  the new mode's unit tests need one that does.
- The parse test at `main.rs:1564-1598` covers the new flag and the conflict.

## Concerns

None open.
