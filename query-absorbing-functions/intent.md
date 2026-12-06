# Intent: the query reports absorbing functions again

## The user's words

> File a ticket for ctadl that establishes a way for the query to produce absorbing functions.
> The old way use to compute a complete closure over the taint graph from the sources. If we can
> get away with less than that, all the better

## What that means here

An absorbing function is an external function that receives tainted data: a function the
program calls but the index has no body for, so taint that reaches its arguments goes no
further. The query used to report them as SARIF rule `C0007.absorbing-function` ("Absorbing
functions"), one result per function with the tainted formals and their labels, derived from
the full taint closure from the sources intersected with the external functions
(at `2d9b4433b^`: `ctadl-ascent/src/query_engine/search.rs:618-628`, `:797-816`;
`ctadl-ascent/src/query_engine/formatter.rs:3520-3590`). #222 (`2d9b4433b`, explicit queries in
Portcullis) removed it when the query became "answer the run's query".

The import and index already say which callees have no body and no model
(`CTADL0111.call-without-body`), but not whether taint reaches them.

## What is wanted

- A way to ask the query, in the explicit query model, for the absorbing functions: a Portcullis
  query form, an option, or a fixed report.
- What each result carries, and how it shows in SARIF.
- A comparison of at least two ways to compute them, with their cost: the old full closure from
  the sources, and something less (a backward search from each external call's arguments, or
  reusing what the index computes), with the precision each gives up, and which one is built.
- Cost estimated on real inputs (large Android apps and a C firmware input) against the query's
  current time and the 100x IR memory budget.
- Less than a full closure from the sources where it can be had.
- No `.*` access-path widening.
- A related design, sanitizers in the query step, is separate; this design says how the two
  relate (shared machinery, ordering) without designing sanitizers.
