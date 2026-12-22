# The query sees the index's conditional edges, with their conditions - DO-NOT-MERGE

## Intent

The user's words:

- 2026-12-18: "this looks like it's because the query doesn't load
  conditional edges. is that right?" (confirmed: the index's saved tables
  keep only edges whose condition always holds,
  `ctadl-index/engines/simple/src/output.rs:37`, so a flow that holds only
  under a function-pointer choice is lost to the query).
- 2026-12-07: "We are absolutely not going to throw away the precision of
  those edges during the relatively cheap query step."
- 2026-12-18, on the options for how the query carries an edge's condition
  (a: one frame of entry context; b: exact condition state in the query;
  c: the index enumerates contexts): "I like 1b but before I commit give me
  the relations of the index that need to be persisted. Also we will need
  to register this as an intent and enter the intent-requirements-design-plan
  flow"
- 2026-12-18: "*all code* is analyzed and entry points aren't considered
  anywhere. What the query has to do is simply follow paths *consistent with
  the conditions as presented by the index*. [...] for the query step, the
  index produces constraints on traversals of its graph and we have to make
  sure they're honored. There should be no entry point analysis or concept.
  The point of the results isn't "this is reachable from entry" it's "we
  found that a data flow path is feasible, and by the way it required the
  following conditions"." For now the conditions are used only to prune;
  showing them in SARIF may come later.

## What option 1b is

From the parent ticket's first pass (funcptr-callee-local-sink-lost): the
index saves its conditional edges with their conditions, plus the tables
that say which call sites up the call chain settle each condition; on
entering a callee, the query's search computes which of the callee's
conditions hold on the calls the path has taken (a small bitset, interned to one id per
state), and takes a conditional edge only if its condition holds. Exact at
any call depth; costs extra states only in functions that have conditional
edges.

The user has not yet committed to 1b: they asked first to see the index
relations it would persist (`relations.md`).

## The case that started it

`ctadl-ascent/tests/tnt/funcptr_callee_local_sink.tnt` (on the parent's
worktree, untracked): `h(x1, u, v) { t = x1(u, v); sink(t, U); }` called
with `x1 = ptr<first>`, where `first` returns its first argument. The
reference interpreter finds the flow to `sink(t, U)`; the index and query
do not. A second caller passes `ptr<second>` with `W` in `u`, so
`errsink(t, W)` and `errsink(t, V)` must stay silent.

## Assumptions

- No entry points: every function is analysed, and the query has no notion
  of reachability from an entry. A path is valid when its steps are
  consistent with the conditions the index attached to them; conditions it
  leaves open are allowed.
