# A label-pair mode for `ctadl diff-query`

This is step 2 of goal.md, "To change the default": the check that a smaller
search still keeps the contract of `docs/query.md`.

`ctadl diff-query` should be able to compare two query outputs by the label
pairs they witness, as one check with one answer:

- A new mode, `--label-pairs-only`, compares the `C0001` path results of the
  two files as `Wit(R_A)` and `Wit(R_B)`, each the union over a file's path
  results of `taintLabels × sinkLabels`. They agree when the two sets are
  equal.
- Of the path results nothing else is compared: not paths, endpoints or how
  many there are.
- Everything else is compared as the full comparison does: the other rules,
  the `open` or `notApplicable` `C0001` result, notifications and invocation
  status. So `IDENTICAL` from one run says a change to path finding kept the
  contract and moved nothing else.
- It compares sets, not bags: a pair witnessed twice is the same as once.
- A difference names the label pairs witnessed in one file and not the other.
- The label-pair comparison is proved in Verus, as the other modes are, to
  report exactly the pairs in one `Wit` set and not the other: a separate
  proved function next to `canon_runs` (`sarif-canon/src/canon.rs:351`),
  which does not change.
- It refuses a file with a path result that lacks `sinkLabels`, as one
  written before they existed does, or `taintLabels`: such a file does not say
  which pairs it witnesses.
- The full comparison stays the default: it compares everything, and a flag
  only makes the check looser. `--endpoints-only` does not change in this
  work; the new mode replaces it later.
- It never computes witnesses: it reads only the results each query wrote,
  with the parser the other modes use, and never searches the index. Past
  parsing, the path results cost |`taintLabels`| × |`sinkLabels`| for each
  distinct combination of the two, whatever the number of paths.
- Nothing else gets asymptotically worse in time or memory.
