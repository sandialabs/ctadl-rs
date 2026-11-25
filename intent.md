# A label-pair mode for `ctadl diff-query`

This is step 2 of goal.md, "To change the default": the check that a smaller
search still keeps the contract of `docs/query.md`.

`ctadl diff-query` should compare two query outputs by the label pairs they
witness:

- A new mode, the default, compares `Wit(R_A)` with `Wit(R_B)`, each the
  union over a file's `C0001` path results of `taintLabels × sinkLabels`. Two
  outputs agree when the two sets are equal.
- Nothing else is compared: not paths, endpoints or result counts, and not
  the `open` or `notApplicable` result, notifications, invocation status or
  other rules.
- It compares sets, not bags: a pair witnessed twice is the same as once.
- A difference names the label pairs witnessed in one file and not the other.
- It is proved in Verus, as the other modes are, to report exactly the pairs
  in one `Wit` set and not the other: a mode parameter in place of
  `endpoints_rule` (`sarif-canon/src/canon.rs:1169`) and a new cut next to
  `spec_endpoints_result` (`canon.rs:206`).
- It refuses a file whose path results lack `sinkLabels`, one written before
  they existed: such a file does not say which pairs it witnesses.
- The full and `--endpoints-only` comparisons do not change, but the full one
  now needs a flag. Tests and docs that rely on it pass the flag.
- It never computes witnesses: it reads only the results each query wrote,
  never searches the index, and never holds a path. Its cost is linear in the
  two files plus |`taintLabels`| × |`sinkLabels`| for each distinct
  combination of the two, whatever the number of paths.
- Nothing else gets asymptotically worse in time or memory.
