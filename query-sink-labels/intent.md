# Honour sink labels in `ctadl query`

This is the output half of prerequisite 1 of goal.md. Without it the label-pair
criterion cannot be stated against the query output.

`ctadl query` should report a sink's label as it reports a source's:

- Every source label paired with every sink label counts as a threat, so a path
  from a source to a sink is reported whatever their labels are. This settles
  goal.md's open question 1.
- Each `C0001` result carries the sink labels it witnesses, in a new
  `sinkLabels` property, alongside the source labels it carries today.
- `ctadl diff-query` compares `sinkLabels` like the other label properties.
- The documents treat source labels and sink labels as separate vocabularies: a
  source label says what an adversary controls, a sink label says what effect
  reaching the sink has. A model should not use one label for both. This is a
  convention; the query does not check it.
- A new `docs/query.md` states the guarantee of the query in set notation: the
  contract of goal.md as the promise, what the engine does beyond it, marked as
  not promised, and the known deviations. It is the one copy; goal.md points to
  it.
- Nothing gets asymptotically worse than it is now, in time or memory.

In the query, only the formatter changes. Grouping sinks by label in the search has no effect
on the output while every pair counts, so it is left to the step of goal.md that
needs it.
