# A source on a sink's vertex may reach it: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This changes which paths `ctadl query` counts when a source's vertex is
also a sink, and replaces the searches set apart for such sinks by one mechanism inside an
ordinary search. It must stay consistent with `docs/query.md` (the contract), `docs/portcullis.md`
and `docs/spec.md`. It does not sequence the work.

It also changes the query's object hop: a value taint no longer hops back along a copy, except
one written through a `Shared` formal (R16 to R21, D7). That part must stay consistent with
`docs/ir.md` (S8) and the register in `docs/limitations.md`.

Line numbers in Background down to "The reach projection", and in D1 to D6, are of the tree
this branch started from (`43f457285`). Those in "The hop at a value path" and R16 to R21
are of `d3c95884b`, and those in D7 of the branch as it stands.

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

**The hop at a value path.** The object hop carries a taint on `v` back to each variable copied
into `v`. It used to fire at the empty path too, a leftover of the Steensgaard copy classes.
By S8 a taint at the empty path or at `#value` is the variable's own value and moves forward
only (`docs/ir.md:155-168`), so the hop now fires for a field taint alone
(`ctadl-ascent/src/query_engine/compact.rs:1153-1165`).

That loses one flow the index means to keep. A `Shared` formal shares every path with the
caller, the root included (`ctadl-ir/src/cir/mod.rs:882-886`), and `isout` lets a flow into
its whole value out of the callee (`ctadl-index/src/facts.rs:1921-1937`). In the caller the
taint lands on the call-argument vertex and goes forward to the actual by the call site's
reverse edge (`ctadl-index/src/index_engine/mod.rs:1775-1788`), but no further back: a copy of
the actual made before the call is not reached. `ctadl-ascent/tests/tnt/model_value_flow.tnt`
shows it: with `sb4 = sb5; r2 = append(sb4, a); sink(sb5, Aliased)`, the `Aliased` source and
sink are its only failing checks, 4 of 30. The fixture is skipped as a known limitation
(`ctadl-ascent/tests/integration/flowy_tests.rs:81-93`).

In that fixture the taint does not arrive by a `Return` edge. `append` is a model with no body,
so it arrives by the summary edge `arg(0).#value <- arg(1)`. A summary edge writes an argument
at a value path only through a `Shared` formal: a computed summary is filtered by `isout`
(`index_engine/mod.rs:1843-1850`), and a model declares every formal it names `Shared`
(`ctadl-ascent/src/codegen/model_matches.rs:164-174`).

Java and CIL references, pcode parameters, endpoints and JNI are `Shared`; C and Lua parameters
and Java primitives are `SharedFields`.

## Terms

| Term | Meaning |
|---|---|
| Shared vertex | A vertex with a selected source and a selected sink on it. |
| Step | A move of the data to a call site: across a call, or onto a sink on a vertex other than the source's. |
| Across a call | A `Call` edge, a `Return` edge, or a summary edge. |
| Summary edge | An `Intra` edge between two call-argument vertices of one call instruction: the call's effect by a summary or a model. |
| Home route | A walk from a start that has not yet gone across a call. |
| Value path | The empty path or `#value`: the variable's own value. |
| Field taint | A taint at any other path: on the object the variable holds. |
| Whole write | A taint that arrives at a call's argument at a value path, by a `Return` edge through a `Shared` formal or by a summary edge. |

## Requirements

**The rule**

- R1. **Every path has a step.** A step is a move to a call site, not an edge of the data-flow
  graph: decided, since by edges the alias round trip of `b = a` and the `#value` round trip
  would be paths. `Paths` holds the walks of the index from a source to a sink
  with at least one step. A path whose sink is on another vertex than its source has one
  already; a path whose source and sink share a vertex has one exactly when it goes across a
  call.
- R2. **No path without a call.** A source on a sink's vertex is no path to that sink with no
  edge, by the `#value` round trip, or by any other route that goes across no call, the alias
  round trip of `b = a` included.
- R3. **A loop through a call is a path.** A source on a sink's vertex that reaches that vertex
  again by a route across at least one call is a connected pair, under every form.
- R4. **A round trip across a summary is a path.** Where a summary copies one argument of a
  call into another, a shared vertex at a field path of the written argument reaches itself by
  the hop back and the copy forward. This is accepted as an imprecision, and `docs/query.md`
  names it. A shared vertex at a value path of that argument does not: its seed is no whole
  write (R18).
  In the other direction, a call's effect that is not a summary edge (D4) is not across a
  call, so a loop home whose only crossing is such an effect is no path: decided, and
  `docs/query.md` names it too.
- R5. **The contract is otherwise as it is.** `Reach`, the four forms, "one path per", exact
  absence and determinism are stated as today over the new `Paths`.

**What does not change**

- R6. **Runs with no shared vertex.** The shared-vertex rule changes nothing in a run with no
  shared vertex: it writes the same SARIF and discovers the same states in the same order as
  the same engine would without origins. The hop rule (R16, R17) is apart from this: it may
  change the answer of any run (R22).
- R7. **Pairs on distinct vertices.** Arriving at a sink on another vertex is a step, so such a
  path needs no call: decided, to keep today's answers. A source and a sink on distinct vertices are connected
  exactly when they are today, in a run with shared vertices too. Which path is reported for
  them may differ.
- R8. **The output format.** The SARIF format, the query language, the CLI and
  `ctadl diff-query` do not change. A path result whose `source` and `sink` name one vertex is
  valid.

**The search**

- R9. **No search set apart.** An `any` source side runs one search, from every start to every
  target. An `each` source side runs one search per start, with every target, the start's own
  vertex included.
- R10. **Cost.** Beyond today's states, a search discovers at most the home routes of its starts
  on shared vertices. No search explores more than once what its starts reach across a call.
  The home routes have no limit: decided, to be measured if it proves costly.

**Tests and observation**

- R11. **The pinned test.** The fixture of `a_source_on_a_sink_vertex_is_not_a_path` still
  answers `(a, b)` alone under all four forms.
- R12. **New fixtures.** Tests cover, under all four forms: a shared vertex with a loop through
  an entered callee, one with a loop through a summary edge, one with only the `#value` round
  trip, one reached from another source by a route across no call, and a plain and a
  saturating source on one shared vertex.
- R13. **The reach projection follows the rule.** `reach_projection` lists a source as reaching
  a sink on its own vertex exactly when R1 does, and the contract test checks at least one
  fixture with a shared vertex against it.
- R14. **Shared vertices are counted.** The `QUERY_STATS` log line gives the number of shared
  vertices of the run.
  No measurement on outside models is required before the change: decided.

**Documents**

- R15. **The documents state the new rule.** `docs/query.md` (the `Paths` entry, "The
  searches" and "Cost"), `docs/portcullis.md` (the sentence at `:110-111`) and the doc comments
  of `answer.rs` state R1 to R3 and R9, and no longer the present rule. `docs/spec.md` needs no
  change unless it is found to state the present rule.

**The hop**

- R16. **A value taint does not hop.** A taint at a value path moves along a whole-variable
  copy, or a load `x = a.q`, forward only. A field taint hops back along a copy as before, and
  flows back along a load from `x.p` to `a.q.p` when it may hop: not when it arrived by a copy
  (`Fixed`), as S8 says of any copy.
- R17. **A whole write hops.** A whole write is also a taint, at the same path, on every
  variable the argument was copied from and every field it was loaded from, by any chain of
  whole-variable copies and loads, and flows forward from each. So
  `sb4 = sb5; append(sb4, a)` with `append` writing `arg(0).#value` reaches a sink on `sb5`,
  and `sb4 = o.f; append(sb4, a)` reaches a sink on `o.f`.
- R18. **Nothing else at a value path hops.** A source seed, a store to `v.#value`, a taint
  that arrived by a copy, and a taint on a call's return vertex do not hop, or flow back along
  a load, at a value path. A `SharedFields` or `Copied` formal lets no value path out, as today.
- R19. **Cost of the hop.** A search node stays 12 bytes. Beyond the states of R10, a search
  discovers at most one more state per variable, value path and level, and only on variables
  reached back along copies from a call's argument.
- R20. **Tests.** `model_value_flow.tnt` passes under the three context joins and is no longer
  a known limitation. Engine tests cover a whole write by a `Return` edge and one by a summary
  edge, each at the empty path and at `#value`, reaching a copy made before the call; a store
  to `v.#value` and a return value, which do not hop; and the rows of
  `a_source_on_a_sink_vertex_reaches_it_only_across_a_call`, whose answers do not move. For
  the load: a whole write reaching the field the argument was loaded from, at the empty path
  and at `#value`; a seed at `x.#value` after `x = a.q`, which does not reach `a.q`; and a
  `Fixed` field taint through `x = phi(a.q, y)`, which does not reach `a.q`.
- R21. **Documents.** The `shared formals` row of `docs/limitations.md:67` names the query
  beside the index. `docs/query.md:56-58` and `:95-98` say which taints hop.
  `docs/portcullis.md:691-692` says a `Shared` formal's `#value` does flow back. The doc
  comment of `ObjectScope` (`ctadl-ascent/src/query_engine/search.rs:71-100`) states R16 to
  R18. `docs/ir.md` does not change: S8 is as it is, and `Shared` stays a registered widening.
- R22. **Answers the hop moves are examined.** `cargo xtask regression` passes with the hop
  rule in place. Each answer it moves is examined: decided. A lost path is a bug unless S8
  says it was no flow, and then the known answer changes with it.

## Design

### D1. The origin mark (R1, R2, R3, R9)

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

### D2. Targets (R1, R2, R7)

A state on a target vertex `t` is a target when its origin is nothing or is another vertex
than `t`. A state on `t` with origin `t` is not: it is the start, or a home route come back.
The search goes on from it as from any state.

One path per target vertex is kept as today, by the first state that is a target on it
(`answer.rs:303-311`), not the first state on it.

This is where "one way into a state" stops mattering: a route home and a route from elsewhere
into one node are two states, since their origins differ.

### D3. The searches (R9, R10)

`answer_counted` loses `without`, the `shared`/`apart` partition, the loop of searches for
shared sinks and `search_some` (`answer.rs:230-261`, `:279-288`). It runs one search under an
`any` source side and one per start under an `each` one, each with every target. The assertion
that no start is on a target (`answer.rs:298-301`) goes.

A run with no shared vertex gives no start an origin, so no state has one and the search is
today's (R6).

The extra states are those with an origin. They end at the first edge across a call, so they
are bounded by the sum, over the shared vertices, of what a start on each reaches across no
call. `Global` edges are not across a call, so a home route may leave its function through a
global.

### D4. The summary edge (R3, R4)

An edge is a summary edge when it is `Intra` and its two ends are call-argument variables of
one call instruction in one function. The graph decides this when it generates the successor,
from the two variable keys. Summary effects reach the query graph as such edges, from the
index's `assign_like` (`ctadl-ascent/src/query_engine/formatter.rs:2119-2123`). The formatter already reads a call-argument vertex inside a path as
the call crossed by a summary or a model (`docs/debugging.md:338-340`).

Two effects of a call are not summary edges, and neither can be told from an ordinary row by
its two keys:

- a summary with a global root: the global stands for itself at the call
  (`ctadl-index/src/facts.rs:1274-1281`), so the row is between a call-argument vertex and a
  global, or between two globals, as the wiring of a global actual also is
  (`ctadl-index/src/index_engine/mod.rs:1783-1798`);
- the Android extras model, whose rows are between the actuals themselves
  (`ctadl-ascent/src/languages/android_intent.rs:453-506`).

They keep the origin (R4). The intent send bridge and model bridges are not summary edges
either, but each is followed by a `Call` edge. No ordinary instruction gives a row between two
call-argument vertices of one call.

### D5. The reach projection (R13)

`reach_projection` runs each source's search with D1 and D2: a start on a sink vertex gets an
origin, and a state on a sink vertex is emitted for that source only when it is a target by
D2. It emits no seed rows: a seed row on a shared vertex is the same tuple as a reach of it,
so no reader could tell them apart, and no reader uses a seed row for anything else. A row
then always says a search arrived there. Call-argument rows are emitted as today, whatever
the origin.

Flowy cannot build a shared vertex, so the shared-vertex fixture of the contract test is
hand-built `QueryFacts` with a hand-written table, as `labels.c` has one
(`query_contract.rs:280-314`).

The reference evaluator does not change. It observes labels, not routes, so it cannot state
R1. Fixtures with a shared vertex are left out of reference parity. Decided: extending the
reference semantics is not worth a change to `docs/ir.md` for this case.

### D6. The formatter (R8)

No change. A path on a shared vertex has both ends on one vertex and at least one edge across
a call between them. Its sink step is still left out when the step before it is at the same
instruction, which `docs/debugging.md:345-349` already allows; the result's `source` and
`sink` name the ends either way.

### D7. The whole write (R16, R17, R18, R19)

`ObjectScope` gets a third value, `Whole`, beside `All` and `Fixed`
(`ctadl-ascent/src/query_engine/search.rs:99-123`): the taint is about the object the variable
holds, its whole value included. It takes the spare flag bit beside `FIXED_BIT`
(`compact.rs:121-123`), so `CompactNode` and `CompactState` do not grow.

A node becomes `Whole` in two places of `successors_into`, both only when the path it lands on
is a value path and the vertex it lands on is an argument of the call, not a return:

- the `Return` step (`compact.rs:1247-1270`), when the formal's type is `Shared`. `isout`
  already lets nothing else out at a value path;
- a summary step (D4): a step forward along an `assign` row between two call-argument
  variables of one call (`compact.rs:1140-1162`). No formal type is looked up: decided. The
  index derives such a row at a value path only for a `Shared` formal (Background), and a
  model makes its formals `Shared` whatever the front end said, so a modeled C function that
  writes `arg(0).#value` is a whole write too.

Every other successor has the scope it has today.

The object hop (`compact.rs:1203-1213`) fires for an `All` or `Whole` node at a field path, as
today, and for a `Whole` node at a value path. The successor of a hop from a `Whole` node at a
value path is `Whole`, so the hop chains up the copies; the forward copy steps bring it down to
sibling copies as `Fixed`. Everywhere else `Whole` acts as `All`. The steps that keep the
scope, the endpoint `#value` steps and the saturating sink step, keep `Whole`.

The field-alias back-flow along a load (`compact.rs:1185-1201`) follows the same rule as the
hop: none from a `Fixed` node; from an `All` node at a field path, an `All` successor as
today; none from an `All` node at `#value`; from a `Whole` node at a value path `p`, a
`Whole` successor at `a.(q·p)`, the empty `p` included: the callee wrote the object `x` holds,
which is the one `a.q` holds. An `All` node at the empty path still takes no step back, as
today (`callsite_smear_field.tnt`). Before this, the back-flow fired at `#value` and from a
`Fixed` node, against S8.

`copies_by_dst` is unchanged (`compact.rs:513-521`, `:798-816`). It leaves out a copy into a formal, so a
whole write does not hop out of a function by its formals, and a copy into a call's return, so
nothing hops off a return vertex.

The summary test is made today only for a node with an origin (`compact.rs:1104-1113`). It is
now made whenever the node is on a call-argument variable and the row lands on a value path,
so a destination's key is still read only out of a call-argument variable.

Invariants:

- A `Whole` node at a value path is reached from a whole write by hops and the endpoint
  `#value` steps only. The back-flow along a load gives a `Whole` node at a field path, which
  acts as `All`.
- A `Whole` node has no origin: both steps that make one go across a call, and no step gives
  an origin back. So R2 stands, and a home route never hops at a value path.

The scope is part of the node and so of the visited key (D1). `taint_node` passes it on
(`compact.rs:1065-1069`); nothing after the search tells `Whole` from `All`. The reach
projection searches the same graph, so it follows without a change of its own.

The reference evaluator does not model `Shared`, so a fixture that shows R17 differs from it
under the `shared formals` row, as the index's write-back already does.

## Concerns

None is open. The decisions taken are recorded in the requirements and the design.
