# Intent

Make `ctadl diff-query` compare, by default, whether two query outputs connect
the same sources to the same sinks, according to the `query` semantics in the
Portcullis model (or the default query's equivalent semantics).

By default, `diff-query` compares what the query promises about each file's path results,
where the sources and sinks are those of the model: the set of (source, sink) pairs under
`each -> each`, the set of sources under `each -> any`, the set of sinks under `any -> each`,
and only whether there is a path under `any -> any`. A file that records no query is compared
as `source -> sink`. It ignores labels, interior steps, and how many paths give one of these.
It also ignores the kinds on the results that list each source and sink, and the
notification that counts paths with no code flow.

The `--endpoints-only` and `--label-pairs-only` flags are removed, with the code and proofs
that serve only them. The default does what they were for.

`ctadl query` records whether each side of its query is `each`, so `diff-query` reads the
form and does not parse the query text.

A path result in the SARIF does not say which source and sink it connects, and its code
flow's first and last step are not always them. So `ctadl query` writes each path result's
source and sink as properties, with the same vertex, owner and locations as that source's
and sink's own results, and `diff-query` compares those. A source's own result also says
whether it saturates, so a path's source matches exactly one of them.

A file written by an older `ctadl query` has no such properties. By default `diff-query`
refuses a file with a path result that lacks either, whatever its query, naming `--strict`,
which accepts it.

A new `--strict` flag compares each result as a whole, as the default does today.

Why: what a query finds is which sources reach which sinks. Two runs that find the same
connections should compare equal by default, even if they report different paths or labels.
