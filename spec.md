# A source on a sink's vertex may reach it: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This changes which paths `ctadl query` counts when a source's vertex is
also a sink, and replaces the searches set apart for such sinks by one mechanism inside an
ordinary search. It must stay consistent with `docs/query.md` (the contract), `docs/portcullis.md`
and `docs/spec.md`. It does not sequence the work.

## Background

**The present rule.** A source whose vertex is also a sink is no path to that sink, "with no
step or by any route back to it" (`docs/query.md:50-52`, `docs/portcullis.md:110-111`). The
engine keeps it by leaving the sink out: under an `each` source side a source's own vertex is
dropped from its targets, and under an `any` source side each sink on a start's vertex gets a
search of its own from the other starts (`ctadl-ascent/src/query_engine/answer.rs:230-261`).
A search asserts no start is on a target (`answer.rs:298-301`).

**Why it was chosen.** One commit, `1113438c0` (2026-11-29, merged in #222), a bug fix. Before
it a port that was both was reported as a path with no step, and under `source -> sink` it
could be the one path reported in place of a real flow. Leaving out only the empty path was not
enough: "a copy into the port makes the copied variable its alias, so the search finds the port
again by a hop back and forth". With `b = a` and `b` both a source and a sink, the object hop
goes `b -> a` (`ctadl-ascent/src/query_engine/compact.rs:1015-1019`) and the copy returns
`a -> b` (`compact.rs:970-981`). The test `a_source_on_a_sink_vertex_is_not_a_path` pins this
(`answer.rs:615-641`). Nothing in the history argues about real cycles.

**A second round trip.** The engine adds steps of its own at endpoints: a source on `v.p`
steps to `v.p.#value`, and `v.p.#value` steps to a sink on `v.p` (`compact.rs:959-964`). A
vertex that is both has the route `v.p -> v.p.#value -> v.p` with no program step in it.

**What depends on the rule.** Only the engine code above, that one test, and the two documents.
The formatter looks up a path's sources and sinks separately and does not assume they differ.
`ctadl diff-query` and `sarif-canon` have no check that a path's two ends differ. The
`shortest-path-query` branch holds design documents that work around the rule; they are
outside this spec and need updating after it.

**How often a vertex is both.** Never in this repository. Every nightly model puts sources on
a return (one on `arg(2)`) and sinks on `arg(0)` or `arg(1)`; a return and an argument are
never one vertex. The default models declare no source or sink. Flowy lowers each `source` and
each `sink` call to its own fresh temporary (`frontends/ctadl-flowy/src/lib.rs:828-835`,
`:857-880`), so no Flowy fixture can share a vertex. So no known answer moves. In outside
models a vertex is both when a source and a sink are declared on the same port and path of one
function, on one global, on one local, or on the same port of two callees of one dispatching
call site. No log line counts such vertices today.

**The reach projection and the reference evaluator.** Neither can tell the empty self-reach
from a cycle, and both count the empty one as a reach:

- `reach_projection` emits a seed row per endpoint at its own vertex
  (`ctadl-ascent/src/query_engine/search.rs:131-146`, `:296`), and the contract test takes any
  source row on a sink vertex as a connected pair
  (`ctadl-ascent/tests/integration/query_contract.rs:669-678`). A cycle back emits the same
  tuple, or nothing when it returns in the start's own state.
- The reference evaluator (`ctadl-ir/src/semantics/mod.rs`) computes a set of labels per cell.
  A seed on an observer's own cell is observed with no step, and a cycle adds nothing to a set
  that already holds the label.

The contract tests pass today only because no fixture has a shared vertex.

## Terms

| Term | Meaning |
|---|---|
| Shared vertex | A vertex with a selected source and a selected sink on it. |
| Step | A move of the data to a call site: across a call, or onto a sink on a vertex other than the source's. |
| Across a call | A `Call` edge, a `Return` edge, or a summary edge. |
| Summary edge | An `Intra` edge between two call-argument vertices of one call instruction: the call's effect by a summary or a model. |
| Home route | A walk from a start that has not yet gone across a call. |

## Requirements

**The rule**

- R1. **Every path has a step.** `Paths` holds the walks of the index from a source to a sink
  with at least one step. A path whose sink is on another vertex than its source has one
  already; a path whose source and sink share a vertex has one exactly when it goes across a
  call.
- R2. **No path without a call.** A source on a sink's vertex is no path to that sink with no
  edge, by the `#value` round trip, or by any other route that goes across no call, the alias
  round trip of `b = a` included.
- R3. **A loop through a call is a path.** A source on a sink's vertex that reaches that vertex
  again by a route across at least one call is a connected pair, under every form.
- R4. **The contract is otherwise as it is.** `Reach`, the four forms, "one path per", exact
  absence and determinism are stated as today over the new `Paths`.

**What does not change**

- R5. **Runs with no shared vertex.** A run with no shared vertex writes the same SARIF as
  today and discovers the same states in the same order.
- R6. **Pairs on distinct vertices.** A source and a sink on distinct vertices are connected
  exactly when they are today, in a run with shared vertices too. Which path is reported for
  them may differ.
- R7. **The output format.** The SARIF format, the query language, the CLI and
  `ctadl diff-query` do not change. A path result whose `source` and `sink` name one vertex is
  valid.

**The search**

- R8. **No search set apart.** An `any` source side runs one search, from every start to every
  target. An `each` source side runs one search per start, with every target, the start's own
  vertex included.
- R9. **Cost.** Beyond today's states, a search discovers at most the home routes of its starts
  on shared vertices. No search explores more than once what its starts reach across a call.

**Tests and observation**

- R10. **The pinned test.** The fixture of `a_source_on_a_sink_vertex_is_not_a_path` still
  answers `(a, b)` alone under all four forms.
- R11. **New fixtures.** Tests cover, under all four forms: a shared vertex with a loop through
  an entered callee, one with a loop through a summary edge, one with only the `#value` round
  trip, one reached from another source by a route across no call, and a plain and a
  saturating source on one shared vertex.
- R12. **The reach projection follows the rule.** `reach_projection` lists a source as reaching
  a sink on its own vertex exactly when R1 does, and the contract test checks at least one
  fixture with a shared vertex against it.
- R13. **Shared vertices are counted.** The `QUERY_STATS` log line gives the number of shared
  vertices of the run.

**Documents**

- R14. **The documents state the new rule.** `docs/query.md` (the `Paths` entry, "The
  searches" and "Cost"), `docs/portcullis.md` (the sentence at `:110-111`) and the doc comments
  of `answer.rs` state R1 to R3 and R8, and no longer the present rule. `docs/spec.md` needs no
  change unless it is found to state the present rule.

## Design

### D1. The origin mark (R1, R2, R3, R8)

A search node carries an *origin*: nothing, or the shared vertex whose home route it is on.
`CompactNode` and `CompactState` are a variable id, a path and one byte in 12 bytes
(`compact.rs:116-131`), so the origin fits in the three spare bytes and neither grows.

- A start on a shared vertex begins with that vertex as its origin. Every other start has none.
  A plain and a saturating source on one vertex have the same origin.
- An edge keeps the origin, except an edge across a call, which clears it. The engine's own
  `#value` steps, the object hop and the field-alias back-flow keep it.
- The origin is part of the node, so it is part of the visited key: a node with an origin and
  the same node without one are two states, each expanded once.
- Successor generation ignores the origin except to pass it on or clear it. A node with an
  origin has the successors the node without has.
- `taint_node` drops the origin. A `QueryPath` and everything after it never see one.

Invariant: a state has origin `v` exactly when some walk from a start on `v` reaches it across
no call, and its parent chain is such a walk.

### D2. Targets (R1, R2, R6)

A state on a target vertex `t` is a target when its origin is nothing or is another vertex
than `t`. A state on `t` with origin `t` is not: it is the start, or a home route come back.
The search goes on from it as from any state.

One path per target vertex is kept as today, by the first state that is a target on it
(`answer.rs:303-311`), not the first state on it.

This is where "one way into a state" stops mattering: a route home and a route from elsewhere
into one node are two states, since their origins differ.

### D3. The searches (R8, R9)

`answer_counted` loses `without`, the `shared`/`apart` partition, the loop of searches for
shared sinks and `search_some` (`answer.rs:230-261`, `:279-288`). It runs one search under an
`any` source side and one per start under an `each` one, each with every target. The assertion
that no start is on a target (`answer.rs:298-301`) goes.

A run with no shared vertex gives no start an origin, so no state has one and the search is
today's (R5).

The extra states are those with an origin. They end at the first edge across a call, so they
are bounded by the sum, over the shared vertices, of what a start on each reaches across no
call. `Global` edges are not across a call, so a home route may leave its function through a
global.

### D4. The summary edge (R3)

An edge is a summary edge when it is `Intra` and its two ends are call-argument variables of
one call instruction in one function. The graph decides this when it generates the successor,
from the two variable keys. The formatter already reads a call-argument vertex inside a path as
the call crossed by a summary or a model (`docs/debugging.md:338-340`).

### D5. The reach projection (R12)

`reach_projection` runs each source's search with D1 and D2: a start on a sink vertex gets an
origin, and a state on a sink vertex is emitted for that source only when it is a target by
D2. A seed row says an endpoint exists; the contract test no longer reads a source's seed row
on its own vertex as a reach. Call-argument rows are emitted as today, whatever the origin.

Flowy cannot build a shared vertex, so the shared-vertex fixture of the contract test is
hand-built `QueryFacts` with a hand-written table, as `labels.c` has one
(`query_contract.rs:280-314`).

The reference evaluator does not change. It observes labels, not routes, so it cannot state
R1. Fixtures with a shared vertex are left out of reference parity.

### D6. The formatter (R7)

No change. A path on a shared vertex has both ends on one vertex and at least one edge across
a call between them. Its sink step is still left out when the step before it is at the same
instruction, which `docs/debugging.md:345-349` already allows; the result's `source` and
`sink` name the ends either way.

## Concerns

- C1. **What a step is.** The intent says "at least one step" and means an edge of the
  data-flow graph. By that reading the alias round trip `b -> a -> b` and the `#value` round
  trip are paths, so nearly every shared vertex with a copy into it reaches itself: the bug the
  present rule fixed. The other reading, a step to a call site, makes both empty. Its cost: a
  loop of assignments only, or through a global only, with no call in it, is not a path to a
  shared vertex. Both readings search equally well, with the origin mark; they differ in which
  edge clears it. The spec assumes the call-site reading.
- C2. **Not one rule for both cases.** Under the call-site reading a path between distinct
  vertices needs no call (`x = source(); sink(x)` crosses none), and a path on a shared vertex
  needs one. Applying "across a call" to every path would drop today's paths that cross no
  call. The spec keeps them, by counting arrival at a sink on another vertex as a step. So the
  shared vertex is still told apart in the definition, though not in the searches.
- C3. **Alias round trips across a summary.** A summary may copy one argument of a call into
  another, `arg_j = arg_i`. With `arg_j` a shared vertex, the hop back to `arg_i` and the copy
  forward is a route across a call by D4, with no real loop. A copy into a call's return is
  already kept out of the hop (`compact.rs:383-390`); a copy into another argument is not.
  Options: accept it as an imprecision of the index; or let a summary edge clear the origin
  only when it does not return to the origin's vertex directly. The spec assumes it is
  accepted. It also assumes summary effects reach the query graph only as `Intra` edges between
  a call's argument vertices; the plan must check that.
- C4. **Cost when shared vertices are many or home routes are large.** The states with an
  origin are bounded by shared vertices times the size of a home route, and a home route can be
  a whole copy group, or more through globals. With the few shared vertices expected this is
  small. The alternative, today's search per shared sink, costs a whole search each. The spec
  assumes the origin mark with no cap.
- C5. **The reference evaluator stays blind to the rule.** It counts the empty self-reach, so
  it disagrees with the engine on any shared vertex, today and after. Options: leave such
  fixtures out of parity (assumed); or extend the reference semantics to record whether a label
  arrived across a call, which changes `docs/ir.md`.
- C6. **Frequency in outside models is unmeasured.** The repository has no shared vertex, so
  nothing here shows how often real models have one. R13 makes it measurable; the spec does not
  require a measurement before the change.
