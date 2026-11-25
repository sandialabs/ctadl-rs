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
- Nothing outside the tests runs `diff-query`. The tests and
  `docs/debugging.md:244-245` use the bare command for the full comparison.

## Terms

| Term | Meaning |
|---|---|
| path result | A result with `ruleId` `C0001.tainted-path` and kind `fail`, in any run of the file. |
| `Wit(F)` | The set of pairs `(a, b)` such that some path result of file `F` has `a` in `taintLabels` and `b` in `sinkLabels`. `docs/query.md:52`. |
| label row | What the mode reads of one result: its rule, its kind, and its `taintLabels` and `sinkLabels`, each absent or a list. |

## Requirements

**The comparison**

- R1. **Default mode.** `ctadl diff-query A B` with no mode flag compares
  `Wit(A)` with `Wit(B)`. The files agree exactly when the two sets are equal.
- R2. **Nothing else is compared.** Paths, endpoints, result counts, results
  that are not path results, notifications and invocation statuses do not
  affect the report or the exit code.
- R3. **Sets.** A pair counts once however many results, runs or repeated
  labels witness it.
- R4. **Empty is not an error.** A path result with an empty `taintLabels` or
  `sinkLabels` adds no pairs. A file with no path results has `Wit = ∅`.
- R5. **Refusal.** A file with a path result that lacks `sinkLabels` or
  `taintLabels` is refused: exit 2, with a message that names the file and the
  missing property. The other file's contents do not matter.
- R6. **Other errors.** The mode also exits 2 on an unreadable file, on
  malformed JSON, and on a `ruleId`, `kind`, `taintLabels` or `sinkLabels` of
  the wrong shape. It reports no error about anything else in the file.

**The command**

- R7. **Flags.** `--full` selects today's default comparison and
  `--endpoints-only` today's endpoints comparison. Giving both is a usage
  error.
- R8. **Old modes unchanged.** Under `--full` and under `--endpoints-only`
  the text output, the exit code and the errors are what they are today. Their
  JSON gains one key, `mode`.
- R9. **Report.** The first line is `IDENTICAL` or `DIFFERENT`, then `A:` and
  `B:`, then the number of pairs in each `Wit`, then the pairs only in A and
  the pairs only in B, at most `--limit` each, ordered by label text, with how
  many were not shown. `--json` gives the same as one document with
  `"mode": "label-pairs"`.
- R10. **Exit code.** 0 when the sets are equal, 1 when they differ, 2 on an
  error. Neither `--limit` nor `--json` changes it.

**Proof**

- R11. **Proved core.** Verus proves that the pairs computed for a file are
  exactly `Wit` of its label rows, sorted and without duplicates, or the
  refusal of R5 exactly when R5 says so.
- R12. **Proved difference.** Verus proves that the merge of two such
  sequences reports exactly the pairs in one set and not the other, each once,
  and reports nothing exactly when the sets are equal.
- R13. **Checked with the rest.** The proofs are part of the `verus` flake
  check, and the existing theorems still verify.

**Cost**

- R14. **No search.** The mode reads only the two files. It never opens an
  index and never searches.
- R15. **No path held.** No step, location or code flow of any result is kept
  in memory, and neither file's bytes are held whole. Peak memory is bounded
  by the distinct label rows and the pairs formed, whatever the number or
  length of paths.
- R16. **Time.** Reading is linear in the two files. Forming pairs costs
  |`taintLabels`| × |`sinkLabels`| for each distinct label row, not for each
  result, plus sorting the pairs formed.
- R17. **Nothing else worse.** `--full` and `--endpoints-only` keep their
  asymptotic time and memory.

**Tests and documents**

- R18. **Existing tests.** Every existing `diff-query` test keeps its
  assertions and runs under the mode it was written for.
- R19. **New tests.** On real `ctadl query` output in each profile that writes
  path results: shuffled arrays, a duplicated result, a deleted result whose
  pairs another result witnesses, a changed step, a changed notification and a
  changed status report no difference. A changed sink or source label is
  reported as exactly the pairs it changes. A path result with `sinkLabels`
  removed is refused.
- R20. **Documents.** `docs/spec.md` (F12, the proofs, the metamorphic tests),
  `docs/debugging.md` (*Comparing two query outputs*), `docs/query.md`
  (*Equivalence of outputs* names the command) and the subcommand's `--help`
  describe the three modes and which is the default.

## Design

Code and help text do not cite requirement numbers.

### D1. The proved core, in `sarif-canon`

A new module next to `canon.rs`. It does not go through `CanonResult`: a pair
set is not a per-result cut, since one result yields many pairs and the pool
is a set (see C1).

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
- `canon_runs` and `endpoints_rule` keep their signatures (R8, R13).

### D2. The label-only read, in `ctadl-query-diff`

A second reader beside `read_runs` (`parse.rs:94`), used only by the new mode.

- It deserializes from a buffered reader into a document type that declares
  only `runs[].results[]` with `ruleId`, `kind` and the two label properties.
  serde skips every other field without building it.
- Results are visited one at a time. Each becomes a label row of atoms, with
  each label list sorted and deduplicated, and goes into a hash set. So what
  is kept is the distinct rows (R15, R16). Dropping repeated rows is outside
  the proof and does not change `spec_wit`.
- An absent `kind` is `fail`, as in `parse.rs:185`.
- The rule and kind atoms are interned before the call, so a file with no
  path result gives the empty set, not a missing atom.

### D3. Mode, report and errors

- `Options.endpoints_only: bool` (`driver.rs:26`) becomes
  `mode: Mode { LabelPairs, Full, EndpointsOnly }`, and `Default` is
  `LabelPairs`.
- `diff_query` returns one of two reports: today's `Report`
  (`report.rs:11-40`) for the old modes, and a label-pair report with the two
  files, the limit, the two set sizes and the samples of each side. Each has
  `identical()`, `write_text` and `write_json`, so `main.rs:1036-1045` stays
  one code path.
- The label-pair text follows the shape of `report.rs:77-101`:
  `label pairs: A n, B m`, then `only in A: k label pairs, j not shown` and a
  line per pair, rendered as `{"taintLabel":"a","sinkLabel":"b"}`; then the
  same for B. Samples reuse `differing` (`driver.rs:105-126`).
- `ErrorKind` (`lib.rs:40-46`) gains the refusal, which carries the missing
  property's name.
- `DiffQueryArgs` (`ctadl-ascent/src/main.rs:151-176`) gains `--full`, which
  conflicts with `--endpoints-only`.

### D4. Tests and documents

- The helpers that build `Options` take a mode:
  `ctadl-query-diff/src/tests.rs:144-146` and
  `ctadl-ascent/tests/integration/diff_query.rs:342-348`. Their existing
  callers pass `Full` or `EndpointsOnly`. The unit fixture has no `sinkLabels`
  (`tests.rs:54-58`) and stays as it is for them.
- `ctadl-ascent/tests/integration/cli.rs:1617` passes `--full`, since it
  expects a removed result and a changed notification level to differ.
- The parse test at `main.rs:1564-1598` covers the new flag, the new default
  and the conflict.

## Concerns

- C1. **Not a cut of `canon_runs`.** The intent asks for a mode parameter in
  place of `endpoints_rule` and a cut next to `spec_endpoints_result`. A cut
  maps one result to one result; `Wit` maps one result to many pairs and
  pools them as a set, so it cannot share `canon_runs`' return type or its two
  theorems. Cutting each result to its two label lists instead would compare
  label-set combinations, and call `{a}×{x,y}` different from `{a}×{x}` plus
  `{a}×{y}`. The spec assumes a separate proved function (D1) and leaves
  `endpoints_rule` alone; the intent's sentence would change to say so.
- C2. **A label-only read sees fewer errors.** "Never holds a path" rules out
  today's parser, which keeps every step. The reader of D2 meets it, but a
  file with a malformed step or an out-of-range logical location, which
  `--full` refuses, compares cleanly in the default mode (R6). The other
  option is to reuse the parser: one reader and the same errors in every mode,
  but memory linear in every path of both files. The spec assumes the
  label-only read.
- C3. **Absent `taintLabels`.** The intent refuses only a missing
  `sinkLabels`. A path result with no `taintLabels` says as little about its
  pairs. The spec refuses both (R5); the alternative reads an absent
  `taintLabels` as empty.
- C4. **Files that cannot disagree.** A machine-profile file, or one from a
  run with the path search disabled, has no path results, so it is
  `IDENTICAL` to every file with `Wit = ∅`, including an `open` one. That
  follows from the intent, but the default mode then says nothing about such
  files and does not say so. Options: accept it; print a note when a file has
  no `C0001.tainted-path` result at all; or refuse such a file. The spec
  assumes accept.
- C5. **The flag's name, and the sorting term.** The spec names the flag
  `--full` and rejects it together with `--endpoints-only`. R16 adds a
  sorting term the intent's "linear" does not have; the merge needs sorted
  input, as in the other modes.
