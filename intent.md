# A label-pair mode for `ctadl diff-query`

This is step 2 of goal.md, "To change the default": the check that a smaller
search still keeps the contract of `docs/query.md`.

`ctadl diff-query` should compare two query outputs by the label pairs they
witness:

- A new mode compares `Wit(R_A)` with `Wit(R_B)`, each the union over a file's
  `C0001` path results of `taintLabels × sinkLabels`. Two outputs agree when
  the two sets are equal; nothing else the contract leaves free (which paths,
  which endpoints, how many results) is compared.
- It compares sets, not bags: a pair witnessed twice is the same as once.
- A difference names the label pairs witnessed in one file and not the other.
- The comparison is proved in Verus, as the other modes are: a mode parameter
  in place of `endpoints_rule` (`sarif-canon/src/canon.rs:1169`) and a new cut
  next to `spec_endpoints_result` (`canon.rs:206`).
- The existing full and `--endpoints-only` comparisons do not change.
- It never computes witnesses. It reads only the results each query wrote,
  never searches the index, and never holds a path. Its cost is linear in the
  two files plus the label pairs witnessed, which are at most
  |source labels| × |sink labels| whatever the number of paths. Results with
  the same `taintLabels` and `sinkLabels` count once, so a pair is not formed
  again for every result that witnesses it.
- Nothing else gets asymptotically worse in time or memory.

Open:

- Is the new mode the default, as goal.md says it should be, or a flag first?
- A file whose path results lack `sinkLabels` (written before they existed):
  refuse it, or compare it on source labels alone?
- Should the mode also compare the rule-level verdicts (the `open` or
  `notApplicable` `C0001` result, the notifications), or only `Wit(R)`?
