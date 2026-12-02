# Intent

Change what `ctadl query` counts as a path when a source's vertex is also a sink: a
path from that source back to that sink counts when it has at least one step.

A step is a move of the data to a call site, not an edge of the data-flow graph: across
a call (a call edge, a return edge, or a call's effect by a summary or a model), or
onto a sink on another vertex. So a route back to the source's own vertex counts only
when it goes across a call. By edges, a copy into the vertex would make a path of the
hop to the copied variable and back, which is no flow; a loop of assignments only, or
through a global only, is given up with it.

Today such a source is no path to that sink, "with no step or by any route back to
it" (`docs/query.md:50-52`, `docs/portcullis.md:110-111`). The new rule is only that
every reported path is non-empty. When a path's source and sink are on distinct
vertices it is non-empty already. When they are on one vertex, the empty path is
still no path, but a route that leaves the vertex and returns to it is one: data
from the source does arrive at the sink.

The reason to want this is the search. Today's rule cannot be checked by one search
from all sources, since one search keeps one way into each state: the engine leaves
a sink on a selected source's vertex out of the main search and gives it a search of
its own, from the other sources
(`ctadl-ascent/src/query_engine/answer.rs:233-261`). Under the new rule, a source
and sink on one vertex can be known before the search starts, and the vertex split:
the source keeps the outgoing edges, the sink the incoming ones. Then every search
is an ordinary one, from its start set to all its sinks, with no search set apart
for a sink and no sink left out of a source's own search.

This changes results, not only how they are found. A source on a sink's vertex that
lies on a cycle becomes a connected pair, so `each source -> each sink` may report
more paths, and the other forms may report a path where they reported none or
another one. Runs with no vertex that is both a source and a sink should report
what they report today, but for what the alias hop below changes.

Found out, in `spec.md`:

- the present rule was a bug fix for the empty path and the alias hop back and forth,
  not a decision about cycles, and nothing but the engine and one test depends on it;
- no nightly case and no model in the repository has a vertex that is both a source
  and a sink, so no known answer moves; real models are not measured, and the change
  does not wait for that: the run logs the number of such vertices;
- the reach projection and the reference evaluator cannot tell the empty self-reach
  from a cycle. The reach projection is to follow the new rule; the reference
  evaluator stays as it is.

The alias hop changes too. The query's object hop, which carries a taint backward along a
copy, fires only for a field taint, as S8 of `docs/ir.md` says: a taint at the empty path or
at `#value` is about the variable's own value, and moves only forward along a copy. The hop at
those paths was left over from the Steensgaard copy classes. A `Shared` formal is the
exception: every path of it is shared with the caller, the root included, so a callee that
writes the whole value through it (`sb.append(x)` writing `sb.#value`) writes the caller's
object, and so every alias of it, including a copy made before the call. The query must
support that: a taint that returns through a `Shared` formal at the empty path or at `#value`
still hops back along the caller's copies, and back along a load to the field the argument
was read from. The field-alias back-flow along a load follows the same rule: a value taint
does not flow back along it, nor a taint that arrived by a copy. A call's effect by a summary or a model counts as
such a return: where it writes an argument at one of those paths, the index made it for a
`Shared` formal. `ctadl-ascent/tests/tnt/model_value_flow.tnt` is the test.

The hop can move the answer of any run. The regression run is to pass with it, and each answer
it moves is looked at: a lost path is a bug unless S8 says it was no flow.

The shortest-path query option (branch `shortest-path-query`) is simpler after this
change: under `any -> any` it would need one search, not one per sink on a source's
vertex.
