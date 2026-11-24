# Honour sink labels in `ctadl query`

This is prerequisite 1 of goal.md. Without it the label-pair criterion cannot be
stated against the query output.

`ctadl query` should treat a sink's label as it treats a source's:

- The search partitions sinks by label, as it already groups sources by label.
- Every source label paired with every sink label counts as a threat, so a path
  from a source to a sink is reported whatever their labels are. This settles
  goal.md's open question 1.
- Each `C0001` result carries the sink labels it witnesses, alongside the source
  labels it carries today.
