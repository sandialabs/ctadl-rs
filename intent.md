# Intent

Make labels (kinds) optional in Portcullis, in the search, and in `diff-query`.

A source or a sink need not have a label, and nothing requires one: a model that gives no
`kind`, a query over unlabelled sources and sinks, and a comparison of two outputs without
labels all work. An endpoint whose model gives no `kind` has no label: there is no default
label. A label that is given keeps working as it does now.
