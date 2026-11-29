# Intent

Make labels (kinds) optional in Portcullis, in the search, and in `diff-query`.

Why: the simplest query should need nothing but sources and sinks, and other queries should
have a simple interface. When every source and sink must have a label, a client has to choose
one before running a first query, and has to understand labels to understand any query.

Labels are incidental. What a query does is discover connections between sources and sinks, as
the query asks. A label is an optional annotation on a source or a sink, which a query may
select by and the output reports; nothing else is built on it.

A source or a sink need not have a label, and nothing requires one: a model that gives no
`kind`, a query over unlabelled sources and sinks, and a comparison of two outputs without
labels all work. An endpoint whose model gives no `kind` has no label: there is no default
label. A label that is given still selects and is still reported.
