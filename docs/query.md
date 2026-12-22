# The guarantee of `ctadl query`

This document states what `ctadl query` promises about the paths it reports, in set
notation. It has three parts: the contract, which is the promise; what the engine does beyond
it, which is not promised; and the known deviations from the contract.

## The query

A run answers one query. The model files state it with a `query` statement
([portcullis.md](portcullis.md#queries)):

```
query(source -> sink);                 // one path, if any source reaches any sink
query(each source -> sink);            // one path from each source that reaches a sink
query(source -> each sink);            // one path to each sink a source reaches
query(each source -> each sink);       // one path for each connected source and sink
```

Each side is `any` (the quantifier left off) or `each`. A bare side, as above, is every source
or every sink; a side may also select by kind ([Kinds and label pairs](#kinds-and-label-pairs)).
When no loaded model file holds a `query`, the run answers `query(source -> sink);`
(`ctadl-ascent/src/models/portcullis/mod.rs:411-416`). Two `query` statements among the loaded
files are an error (`ctadl-ascent/src/models/portcullis/mod.rs:537-559`).

The right side may name `absorbing` instead of `sink`. Such a query asks where the taint of the
sources is absorbed: which arguments of calls to a function with no body and no model it reaches
([Absorbing queries](#absorbing-queries)):

```
query(source -> absorbing);            // one flow path, if any source reaches an absorption
query(each source -> absorbing);       // one flow path from each source that reaches one
query(source -> each absorbing);       // one flow path to each absorption a source reaches
query(each source -> each absorbing);  // one flow path per connected source and absorption
```

The output says which query it answered. A run on an index records it in
`runs[0].properties.query`: `text`, the query in one canonical spelling (`any` left out, set
members sorted, no name); `name`, when the query has one; `eachSource` and `eachSink`, booleans,
whether that side is `each`, `eachSink` being the right side's whichever relation it names;
`results`, the number of path results, or of absorbing results in an absorbing run; and
`sanitizerSites`, the number of sanitizer sites the run applied ([Sanitizers](#sanitizers)), only
when it is not zero (`ctadl-ascent/src/query_engine/formatter.rs:1920-1946`). A run with no index
only checks the models, answers no query and records none. A result does not name the query. A
path result's rule is always `C0001.tainted-path` and an absorbing result's always
`C0007.absorbing-function`; a run reports the one or the other, as its query names `sink` or
`absorbing`.

## The contract

The contract does not mention kinds. It holds whether or not any source or sink has one, and a
model with no `kind` anywhere is as fully served as one with kinds.

### Sets

- `V`: the taint vertices of the index.
- `Src`: the sources of the run. A source is a vertex together with whether the source
  declared on it is saturating: a saturating and a plain source on one vertex are two sources,
  since a saturating source also reads below its port. A source declared on a function is one
  source per call site of the function. Every matched source endpoint counts, from any model
  file or from the import.
- `Snk ⊆ V`: the sinks of the run. A sink is a vertex.
- `S ⊆ Src`, `T ⊆ Snk`: the sources and sinks the query's two sides select. A bare side
  selects all of `Src` or all of `Snk`; a side that selects by kind selects fewer
  ([Kinds and label pairs](#kinds-and-label-pairs)).
- `Paths`: the valid taint paths of the index that have a step and no sanitized step
  ([Sanitizers](#sanitizers)). A path `π` starts at a source `src(π)`, with that source's
  saturating flag, and ends at a sink `snk(π)`. A step is a move of the data to a call site or
  through a global, not an edge of the index: across a call, by a call edge, a return
  edge or the call's effect by a summary or a model; a read or a write of a global by a
  function, by its body or by a call's effect, or a flow between two globals, which the index
  keeps with no function ([ir.md](ir.md#globals), G6); or onto a sink on another vertex than
  the source's. So a path to a sink on another vertex has a step already, and a source whose
  vertex is also a sink reaches that sink exactly by a route that leaves the vertex and comes
  back to it across a call or through a global: a source and a sink on one global reach each
  other by a read of it and a write back, with or without a call between. The empty route,
  the step to the vertex's `#value` and back, the step from a source or sink on a global,
  named in a function, to the global itself and back, and a field taint's hop from a vertex to
  a local copied into it and the copy back go across no call and through no global: none of
  them is a path. A move back along a row, the hop or the flow back along a load below, is no
  step, even onto a global. A taint at the empty path or at `#value` does not hop at all, nor
  flow back along a load `x = a.q` to `a.q` ([ir.md](ir.md#assignment), S8), unless a call
  wrote it to an argument through a `Shared` parameter, by the callee's body or by a summary or
  a model: that write goes back to every variable the argument was copied from and every field
  it was loaded from. A field taint that arrived by a copy does not go back along a load
  either. Some steps hold only under a condition the index saved on their function's
  formals: a flow inside the function, or a call it resolved to a callee only for some of
  the functions, classes or keys a formal may hold ([spec.md](spec.md#42-analysis),
  Summaries). A valid path is consistent with these conditions. At each call the path enters
  or returns through, the index says how the caller meets the callee's condition: outright,
  or under a condition on the caller's own formals, which the path then owes in the caller
  in turn. A path that does not meet one at such a call is not valid. A condition the path
  never carries to a caller that way stays open, and an open condition is allowed: a path
  that starts inside a function, or reaches it by a return or through a global, takes the
  function's conditional steps whoever calls it, and owes their conditions only if it
  returns out of it. No step depends on how a function is reached from an entry point.
- `Reach = { (src(π), snk(π)) | π ∈ Paths } ⊆ Src × Snk`: the connected pairs.
- `R`: the set of paths the run reports, the `C0001` results of kind `fail`.

### The contract

For every form:

```
(1) R ⊆ Paths                       every reported path is real
(2) src(π) ∈ S and snk(π) ∈ T       every reported flow path starts at a selected source
    for every π ∈ R                 to a selected sink
```

and, by the form, with `Reach_ST = Reach ∩ (S × T)`:

| Form | `R` holds | One path per |
|---|---|---|
| `any S -> any T` | one path if `Reach_ST ≠ ∅`, else none | query |
| `each S -> any T` | one path from each `s` with `(s,t) ∈ Reach_ST` for some `t` | source |
| `any S -> each T` | one path to each `t` with `(s,t) ∈ Reach_ST` for some `s` | sink |
| `each S -> each T` | one path for each `(s,t) ∈ Reach_ST` | pair |

"One path per" is exact: no two paths of `R` share their source under `each -> any`, their
sink under `any -> each`, or their pair under `each -> each`, and nothing else adds a path
result. So for `each S -> each T`, `{ (src(π), snk(π)) | π ∈ R } = Reach_ST` and
`|R| = |Reach_ST|`.

### Consequences

- **Absence is exact.** Where the table gives no path, the index has none: an `each` source
  with no path reaches no sink in `T`, an `each` sink with no path is reached by no source in
  `S`, and an `any -> any` run with no path has `Reach_ST = ∅`. No form is cut short by a limit
  on paths or on search effort. This is exact about the index, which approximates the program
  ([limitations.md](limitations.md)), so the `open` result does not say the program has no
  flow.
- **A call is what the index records as one.** In the index, a call's effect by a summary or a
  model is an edge between two arguments of one call. Where a summary copies one argument of a
  call into another, a source and a sink on a field of the argument written reach each other by
  the hop back to the argument read and the copy forward: a path, though the data never leaves
  the argument. At the empty path or at `#value` they do not: a source is no write of the call,
  so it does not hop. The Android model of intent extras, which joins the call's actuals, is
  not such an edge: a route back to a source's vertex whose only crossing of a call is that
  model is no path. A call's effect by a summary on a global, which the index joins to the
  global itself, is a step as a write or a read of the global.
- **The cover.** Two runs, one of `each source -> sink` and one of `source -> each sink`, give
  a path from every source that reaches a sink and a path to every sink that is reached.
- **Determinism.** For a fixed build, index, models and options, `R` is a function of the
  input: the same SARIF every time (`docs/debugging.md:166-178`). Only across builds may `R`
  move within the contract.
- **The quality of the path is not promised.** Which path answers a query is not in the
  contract, and the engine does not seek the shortest path, the fewest summarized steps or the
  like. Promising them would take back the freedom the contract gives.

### Absorbing queries

A call to a function with no body and no model is zero assignments
([ir.md](ir.md#calls), S10): taint that reaches one of its arguments goes nowhere further. A
query whose right side names `absorbing` reports where that happens. Its sets are those above,
and:

- `B`: the bodiless callees, the functions some call reaches that have no body and no model:
  in the index's `external_function` or with no `formal_param` row, and with no `summary` row
  (`ctadl-index/src/index_engine/mod.rs:886-911`). It is the test the index's
  `CTADL0111.call-without-body` notification uses, so every callee an absorbing result names is
  one that notification of the same index names. A function with any `summary` row is
  modelled, and never in `B`: taint into an argument its model says nothing of is not reported.
- `Abs`: the absorptions, the pairs `(c, k)` of a callee `c ∈ B` and an argument position
  `k ≥ 0`. The return position is none.
- An absorbing vertex `v` is a vertex of a call-argument variable `call-arg(i, k)`, `k ≥ 0`, at
  any access path, of a call one of whose callees is in `B`, whose variable holds no matched
  sink, selected or not, at any access path. `abs(v)` is its absorptions, `(c, k)` for each
  callee `c ∈ B` of the call.
- `APaths`: the flow paths of the index from a source to an absorbing vertex `last(π)`, valid
  and with a step by the rules of `Paths`. A source on an argument of a bodiless call reaches
  that argument's absorption only by a route across a call or through a global: the step to
  its own `#value`, or to any other access path of the same variable across no call and
  through no global, is no flow path.
- `AReach = { (src(π), a) | π ∈ APaths, a ∈ abs(last(π)) } ⊆ Src × Abs`.
- `A`: what the run reports, the `C0007.absorbing-function` results of kind `review`, each a
  flow path `π(r)` and an absorption `abs(r)`.

For every absorbing form:

```
(1) π(r) ∈ APaths and abs(r) ∈ abs(last(π(r)))    every reported flow path is real, and
    for every r ∈ A                               ends at its absorption
(2) src(π(r)) ∈ S for every r ∈ A                 every reported flow path starts at a
                                                  selected source
```

and, by the form, with `AReach_S = AReach ∩ (S × Abs)`:

| Form | `A` holds | One result per |
|---|---|---|
| `any S -> any absorbing` | one result if `AReach_S ≠ ∅`, else none | query |
| `each S -> any absorbing` | one result from each `s` with `(s,a) ∈ AReach_S` for some `a` | source |
| `any S -> each absorbing` | one result to each `a` with `(s,a) ∈ AReach_S` for some `s` | absorption |
| `each S -> each absorbing` | one result for each `(s,a) ∈ AReach_S` | pair |

"One result per" is exact, as for sinks, and so is absence: an `each` source with no result
reaches no absorption, an absorption with no result under `any S -> each absorbing` is reached
by no source in `S`, and so on. So for `each S -> each absorbing`,
`{ (src(π(r)), abs(r)) | r ∈ A } = AReach_S`.

- **The unit is the absorption**, a callee and an argument position, not the call: a callee's
  argument reached at ten calls is one absorption. A call with several callees in `B`, an
  indirect one, gives its argument one absorption per such callee, so under `each absorbing`
  one result each, with the same flow path. Under `any absorbing` a source gets one result
  whatever the number of absorptions its flow path's last vertex has.
- **`callSitesReached`.** Under `each absorbing` a result also counts the calls to its callee
  whose argument `k` its search reaches, from its source under `each source` and from any source
  in `S` otherwise. The count is exact and at least 1. Under `any absorbing` the search may stop
  early, and the count is not written.
- **`flowPathLength`.** A result gives the length of its flow path `π(r)`, the number of its
  steps, at least 1: a source's value passed straight to a bodiless callee is reached in a step
  or two, and one that went through many assignments and calls first in many more. It is the
  flow path the search found, under `each absorbing` the one to the first call site it reached;
  like the flow path itself, it is not promised to be the shortest.
- **A sink is not an absorption.** An argument that holds a matched sink is no absorbing vertex:
  the models say what that argument is, and a flow into it is a `C0001` matter for a sink query.
  The other arguments of a sink's function still absorb.
- **Before and after the call are one variable.** `call-arg(i, k)` stands for the argument both
  ways. Taint that a callee with a body or a model writes back to argument `k` of a call,
  through a `Shared` formal or a summary, is on the variable a bodiless callee of the same call
  absorbs from, and counts.
- **No widening.** An absorption is matched at whatever access path the search reaches the
  argument at. Nothing adds an access path.
- **Needs no sink.** An absorbing query is answered with no sink declared or matched. Sinks
  still match, still get their `C0004` results, and still keep their arguments from absorbing.
- **Sanitizers.** `APaths` holds only unsanitized flow paths ([Sanitizers](#sanitizers)). A
  callee in `B` that a function-anchored sanitizer names, on any port, has no absorption, and an
  argument of a call that is a sanitizer site is no absorbing vertex: the sanitizer says what the
  call hands back is safe. `CTADL0014` still counts such a callee as one with no body or model.

### Sanitizers

A sanitizer ([portcullis.md](portcullis.md#sanitizers)) takes flow paths out of `Paths`; the
contract is otherwise the same.

- A **sanitizer site** is a call `c` and a port of it, at an access path `p`, where a sanitizer
  applies: a call of a function whose every resolved target carries a function-anchored
  sanitizer on the port, or a call a call-site-anchored sanitizer matches. Its vertex is `c`'s
  call-argument variable for the port.
- A **crossing** of `c` is a step that carries an output of `c` to the caller, onto one of `c`'s
  call-argument variables: the call's effect by a summary or a model, from another of `c`'s
  call-argument variables or from a global other than the actual `c` wires to that variable (a
  callee that hands back a global it read); or a return edge out of a callee at `c`. The caller's
  copy of an actual into its call-argument variable carries an input, and is no crossing.
- A **sanitized step** is a crossing of a sanitizer site's call that lands on the site's vertex
  at `p` or an access path extending `p`. A flow path with one is sanitized.

So `Reach` holds the pairs that some unsanitized flow path connects, and every form, "one path
per", absence and determinism hold over the unsanitized flow paths: a pair whose every flow path
is sanitized is not reported, and its absence is exact. A sanitizer has no kind and does not
depend on the sink: a sanitized flow path is out of `Paths` whatever its sink. With no
sanitizer site, `Paths` and every result are what they are without sanitizers.

The definition follows the rows the index writes, which leaves some flows uncut. Each reports
more, never less:

- **A sanitizer hidden in a summary.** A call into a function whose body calls a sanitizer is
  crossed by that function's summary, not by the sanitizer's call, so it is not sanitized.
- **A global handed back to itself.** When a call stores its result to the global the callee
  returns (`g = f();`, with `f` returning `g`), the summary's row and the caller's copy are one
  row from `g`, the wired actual, so it is no crossing.
- **A saturating taint above the port.** A saturating taint that crosses the call at a strict
  prefix of `p` stands for every access path under it, `p` included, but lands on no access path
  that is `p` or extends it, so it is not cut; a later read of `p` in the caller is not a
  crossing either.
- **Effects that join the caller's variables.** The Android model of intent extras joins the
  call's actuals, not its call-argument variables, so no step of those rows lands on a site
  there. Another row of the same call can: `putExtra`'s summary from receiver to return is a
  crossing, so a sanitizer on its return cuts a builder chain. `CTADL0014` names a sanitizer
  rule at such a call by the callee's name, as one that may cut nothing
  ([portcullis.md](portcullis.md#sanitizers)).

### Reading the output

`R` is the set of `C0001` results of `kind: "fail"`. When no path is reported, `C0001` has one
`open` or `notApplicable` result instead
(`ctadl-ascent/src/query_engine/formatter.rs:947-985`); it has no path and no label
properties, and is not in `R`. `notApplicable` means no source or no sink was configured or
matched at all. When both matched but a side of the query selects none of them, the run reports
`open` and the `CTADL0013.query-side-selects-nothing` notification, which names the side
(`ctadl-ascent/src/query_engine/formatter.rs:725-757`).

A path result `r` has the message `Taint flow`, whatever the kinds, and carries two
properties, each a sorted array of distinct strings, empty when that end has no kind
(`ctadl-ascent/src/query_engine/formatter.rs:2694-2697`,
`ctadl-ascent/src/query_engine/formatter.rs:2723-2726`,
`ctadl-ascent/src/query_engine/formatter.rs:2819-2827`):

- `taintLabels(r)`: the kinds of every source endpoint on its source, selected or not: the
  endpoints on its first vertex with the same saturating flag. A source that shares only the
  vertex is another source and lends no kind;
- `sinkLabels(r)`: the kinds of every sink endpoint on its last vertex.

It names its ends in two more properties, `source` for `src(r)` and `sink` for `snk(r)`
(`ctadl-ascent/src/query_engine/formatter.rs:3009-3091`). Each holds the end's `taintVertex`,
`owner`, the name of the function or global that owns it as its result's message names it,
`caller`, for an end at a call the name of the function that holds the call, and
`physicalLocations`, the end's call site or declaration, when it has any; `source` also holds
`saturating`. Each is written from the same place as that source's `C0003.taint-source` or that
sink's `C0004.taint-sink` result, below, and matches it: the same vertex, owner, physical
locations and, for a source, saturating flag. The vertex of an end at a call holds the call's
instruction id, which the index numbers, so over one index a path's source matches exactly one
source result, even where a saturating and a plain source share its vertex. The ends are what
`ctadl diff-query` compares by default; a path's first and last steps are not always its ends.

A path result with a step that has a line also has `taintVertices`: the path's vertices at the
result's location, as a sorted array of distinct strings
(`ctadl-ascent/src/query_engine/formatter.rs:3108-3127`). A file written by an older
`ctadl query` holds it as an object keyed by label, each entry holding the same vertices;
`ctadl diff-query` reads both shapes as the set of vertices.

Every matched source has one `C0003.taint-source` result and every matched sink one
`C0004.taint-sink` result. Its message names the vertex and its function, `Source of tainted
data: {vertex} in {owner}` or `Sink of tainted data: {vertex} in {owner}`, its `taintLabels`
is the endpoint's kinds, possibly empty, and its `taintVertex` the vertex. A source result also
has `saturating`, whether the source saturates; a sink result has none
(`ctadl-ascent/src/query_engine/formatter.rs:3373-3438`). Heads that match one port, with
kinds or without, give one endpoint carrying all their kinds, so one such result; only a
saturating and a plain source on one port stay two
(`ctadl-ascent/src/query_engine/endpoints.rs:228-245`).

A wildcard sink ([portcullis.md](portcullis.md#6-output-relations)) also has a `C0004` result
at each strict extension of its port where a reported flow path ends: the sink moved to that
access path, as `call-arg(17, 0).<extras>` beside `call-arg(17, 0)`
(`ctadl-ascent/src/query_engine/search.rs:214-220`,
`ctadl-ascent/src/query_engine/search.rs:317-345`). These results follow the reported paths: a
flow path that a sanitizer cuts, or that the query does not select, adds none, while the result
on the port itself stays.

A path is written with a code flow when at least one code-flow step is written for it, a step
with no line included: the `source` or `sink` step of a global endpoint is often one
([debugging.md](debugging.md), *Comparing two query outputs*). Its location is that of its last
step with a line, or with none the logical location of its sink's function. A path with no
code-flow step is still reported: it has no `codeFlows`, its location is the logical location
of its sink's function, and the `CTADL0103.path-without-code-flow` notification counts such
paths (`ctadl-ascent/src/query_engine/formatter.rs:1025-1040`,
`ctadl-ascent/src/query_engine/formatter.rs:3105-3141`). A found path is never turned into "no
flow".

**Absorbing results.** In an absorbing run, `A` is the set of `C0007.absorbing-function`
results of `kind: "review"`, and the run writes no `C0001` result. `review`, with `level:
"none"`, because an absorption is not a flaw but a place where the analysis lost the data, for
a person to look at: write a model for the callee, or accept it. Its message is `Taint reaches
argument {k} of {callee}, which has no body and no model`
(`ctadl-ascent/src/query_engine/formatter.rs:2744-2770`). It carries, as a path result does,
`source`, `taintLabels` and `sourceFunctions`; it has no `sinkLabels`, `sink` or
`sinkFunctions`. Its `taintLabels` are the kinds of its flow path's
source, not every kind that reaches the absorption: a query with a kind constraint on its source
side asks about one kind. In place of `sink` it names its absorption in `absorbed`
(`ctadl-ascent/src/query_engine/formatter.rs:3092-3145`): `taintVertex`, the absorbing vertex
reached, `call-arg(i, k)` at some access path; `owner`, `function {callee}`; `caller`, the
function that holds the call; `physicalLocations`, the call's; `callee`, the callee's name; and
`argument`, `k`. Under `each absorbing` it also has `callSitesReached`, the count that
[Absorbing queries](#absorbing-queries) defines. The `absorbed` end of one absorption names one
of the calls the search reached it at, and which one is not promised.

An absorbing result has no code flow and no `taintVertices`: it is there to show a modeler a
callee to model, not to explain a finding, so it names its ends and not the steps between them.
In their place it has `flowPathLength`, the number of steps of its flow path
([Absorbing queries](#absorbing-queries)): each an edge of the taint graph, an assignment, a
call or a return, or a crossing of a call by its summary or model. The result is located at the
absorbing call, or, when the call has no location, at the logical location of its callee
(`ctadl-ascent/src/query_engine/formatter.rs:2773-2774`).

When an absorbing run reports no absorption, `C0007` has one `open` or `notApplicable` result
in its place, as `C0001` has in a sink run. Only the source side decides it: `notApplicable`
means no source was configured or matched, or the index has no call to a bodiless callee; the
`CTADL0013` check looks at the source side alone. An absorbing run never fails for want of a
sink: it writes neither `CTADL0003.no-sinks-configured` nor `CTADL0007.no-sinks-matched`, the
errors that fail a sink run with no sink, and a declared sink that matched nothing is named by
the warnings it keeps, `CTADL0004.generator-matched-nothing` and
`CTADL0005.endpoint-function-not-indexed`. With no source configured it writes
`CTADL0002.no-sources-configured` in place of `CTADL0001.no-endpoints-configured`, and when no
sink was declared either, with the `message.id` `noSinksDeclared` and the text "No taint
sources were configured. A taint query with no source is vacuous."
(`ctadl-ascent/src/query_engine/formatter.rs:436-493`). `CTADL0102.no-paths-found` speaks of
absorbing results, `CTADL0103.path-without-code-flow` is not written, since no absorbing result
has a code flow, and `CTADL0006` and `CTADL0008` name `C0007` as their associated rule; a run
on a project with no index whose query names `absorbing` writes `C0007`'s `notApplicable`
status in place of `C0001`'s. The run's
`tool.driver` lists the `C0007` rule, and its notification descriptors carry these texts. A sink
run's lists no `C0007` rule, and its notifications and descriptors take none of these texts.

### Kinds and label pairs

A source or a sink may have kinds, the `kind`s that the model heads matching it give
([portcullis.md](portcullis.md#kinds)); it may have none. Write `K(s)` for the kinds of the
endpoints on a source `s`, those on its vertex with its saturating flag, and `K(t)` for those of
the sink endpoints on a sink `t`. A kind changes what is reported only through a query that
selects by it.

**Selection.** A side with constraints, such as `source(kind = "UserInput")`,
`sink(kind in {"A", "B"})` or `sink(kind != "Log")`, selects a source `s` when some kind in
`K(s)` satisfies every constraint of the side, and a sink likewise. So it never selects a source
or sink with no kind, `!=` included: `sink(kind != "Log")` selects neither a sink of kind `Log`
nor one with no kind. A bare side selects all of `Src` or all of `Snk`, kinds or none
(`ctadl-ascent/src/models/portcullis/ast.rs:141-150`). The right side `absorbing` takes no
constraint: it selects absorptions, which have no kind.

**Label pairs.** The label-pair contract is the account of one `any -> any` run per pair of
kinds. A source or sink with no kind takes part as `⊥`, "no label":

- `L`: the kinds the models use, and `L⊥ = L ∪ {⊥}`.
- `X′ = X` for a non-empty set of kinds `X`, and `X′ = {⊥}` for the empty one.
- `Src(a) = { s ∈ Src | a ∈ K(s)′ }`, `Snk(b) = { t ∈ Snk | b ∈ K(t)′ }` for `a`, `b` in `L⊥`.
  So `Src(⊥)` is the sources with no kind.
- `ends(X) = { (src(π), snk(π)) | π ∈ X }` for a set of paths `X`.

```
Live   = { (a,b) ∈ L⊥ × L⊥ | Reach   ∩ (Src(a) × Snk(b)) ≠ ∅ }
Wit(R) = { (a,b) ∈ L⊥ × L⊥ | ends(R) ∩ (Src(a) × Snk(b)) ≠ ∅ }
       = ⋃ { taintLabels(r)′ × sinkLabels(r)′ | r ∈ R }
```

The second line of `Wit(R)` is how it is read off a SARIF file: the union, over its `C0001`
path results, of `taintLabels × sinkLabels`, an empty array standing for `⊥`. By (1),
`Wit(R) ⊆ Live` for every run. A model with no `kind` anywhere has `L = ∅`, and its runs
witness `(⊥,⊥)` or nothing. An absorbing result has no `sinkLabels` and takes no part in
`Wit`: which kinds reach an absorption, `query(source(kind = "a") -> absorbing);` asks, one run
per kind.

For kinds `a` and `b`, the run of `query(source(kind = "a") -> sink(kind = "b"));` has
`S = Src(a)` and `T = Snk(b)`, so by the `any -> any` row it reports a path exactly when
`(a,b) ∈ Live`. One such run per pair of kinds witnesses those pairs of `Live` exactly. No side
selects just the sources or sinks with no kind, so a pair with `⊥` is asked this way only where
a whole side has no kind: then the bare side selects exactly `Src(⊥)` or `Snk(⊥)`.

- **Equivalence of outputs.** Two correct outputs of the same `any -> any` query over a single
  pair `(a,b)` agree on whether they witness `(a,b)`. The other pairs each witnesses are those
  of the other kinds on its chosen path's source and sink, which are live but depend on the path
  chosen; where no source and no sink carries a second kind there are none, and the two witness
  the same pairs. The same holds of `query(source -> sink);` over a model with no kind: both
  witness `(⊥,⊥)` or nothing. Under other queries two correct outputs may witness different
  pairs. What `ctadl diff-query A B` compares by default does not depend on the path chosen: it
  compares the ends of the path results, cut down by the form, which the contract fixes for
  every form. Under `any -> any` that is only whether there is a path; under `each -> any` the
  set of sources with a path, under `any -> each` the set of sinks, and under `each -> each` the
  set of pairs, `Reach_ST`. So two correct outputs of one query over one index compare identical
  by default, under every form, when they agree in all else, the kinds on their source and sink
  results and the count of paths with no code flow aside ([debugging.md](debugging.md),
  *Comparing two query outputs*). The absorbing results of an absorbing run are compared the
  same way, by their `source` end and their absorption `(callee, k)`, cut down by the form, so
  two correct outputs of one absorbing query over one index compare identical by default too.
- **Refinement by splitting labels.** A split is a new label set `L′` with a map
  `σ : L′⊥ → L⊥`, `σ(⊥) = ⊥`, and finer endpoint sets that partition the old ones:

  ```
  Src(a) = ⋃ { Src′(a′) | σ(a′) = a }
  Snk(b) = ⋃ { Snk′(b′) | σ(b′) = b }
  ```

  Then `Live = { (σ(a′), σ(b′)) | (a′,b′) ∈ Live′ }`. Splitting never loses a threat; it only
  says more about where it is. Giving kinds to sources or sinks that had none is a split, with
  `σ` taking the new kinds to `⊥`. Splitting sinks to one kind per vertex and running every pair
  gives a path to each reached sink per source kind, which `source(kind = "a") -> each sink`
  asks directly; splitting sources too gives a path per connected pair, which
  `each source -> each sink` asks.

## What the engine does beyond the contract

This section describes the engine as built. None of it is promised, and a client should not
depend on it.

- **The searches.** The query is resolved against every matched endpoint: `S` as the distinct
  start nodes of the selected sources, in content order, and `T` as the distinct vertices of
  the selected sinks (`ctadl-ascent/src/query_engine/answer.rs:195-259`). An `any` source side
  runs one search from all of `S`; an `each` source side runs one per source, sharing nothing
  between them. Every search has every vertex of `T` as a target, its sources' own vertices
  included. An `any` sink side stops a search at the first sink it reaches; an `each` sink
  side stops it when every vertex of `T` has been reached, or when nothing is left
  (`ctadl-ascent/src/query_engine/answer.rs:533-558`). A search that finds no sink has explored
  everything its start set reaches. A state of a search has an origin: the vertex of a source
  in `S` that is also a sink in `T`, when the state is reached from that source across no
  call and through no global, and otherwise none. A start on such a vertex has it as its
  origin, and the first step across a call or through a global clears it, a step between two
  arguments of one call included. A step through a global is one taken forward along an
  assignment, address, deep read or saturating read with a global end, or off a global onto
  another along an edge of the global frame
  (`ctadl-ascent/src/query_engine/compact.rs:434-441`,
  `ctadl-ascent/src/query_engine/compact.rs:1976-2365`, the global test at
  `ctadl-ascent/src/query_engine/compact.rs:2095-2100`). A state on its origin's vertex is no
  arrival at that sink, and the search goes on from it as from any state
  (`ctadl-ascent/src/query_engine/compact.rs:443-448`). The origin is part of the state, so a
  route back to a source's vertex across no call or global and a route to it from elsewhere
  are two states, each explored once.
- **The absorbing searches.** An absorbing query runs the same searches, with a variable's
  absorptions as the targets in place of `T`. They are a table built with the search graph,
  by variable, in callee order (`ctadl-ascent/src/query_engine/compact.rs:1688-1726`). A
  state is a target when it is the first state on its variable that is not home and the
  variable has an absorption the search has not reached; `any absorbing` stops there, and
  `each absorbing` runs to the end, counting call sites
  (`ctadl-ascent/src/query_engine/answer.rs:446-505`). A start on a variable with an
  absorption has that variable as its origin, so every access path of it is home until a step
  across a call or through a global (`ctadl-ascent/src/query_engine/compact.rs:385-408`). Of a
  target's parent chain only its length is kept, not its steps
  (`ctadl-ascent/src/query_engine/answer.rs:608-627`).
- **Sweep order.** Each function is a block, and blocks are numbered in function id order. A
  search keeps the states it has discovered but not expanded in a queue per block, and makes
  sweeps: one pass over the blocks in ascending order, skipping those with nothing queued. In a
  block it expands queued states in discovery order until none is left. A successor in a later
  block is expanded in the same sweep, one in an earlier block in the next. Successors are tried
  in adjacency order. The assignment, address, load and copy lists are in content order, some
  by function id first (`ctadl-ascent/src/query_engine/compact.rs:1057-1123`,
  `ctadl-ascent/src/query_engine/compact.rs:1398-1506`), as are the sinks an endpoint adds
  (`ctadl-ascent/src/query_engine/compact.rs:1567-1569`). Return steps are in call-site order and
  call steps in callee id order (`ctadl-ascent/src/query_engine/compact.rs:1508-1530`), and a call
  site is a function id and an instruction id. So discovery order depends only on the start set,
  function and instruction ids, and content (`ctadl-ir/src/graph/sweep.rs`).
- **The path.** A path is the parent chain of the first state a search discovers on a sink
  vertex that is an arrival there, not a state on its origin's vertex. It is a valid path from
  that search's start set, not necessarily a shortest one.
  Under `any` sources it starts at whichever source of `S` its chain leads back to, not
  necessarily the one nearest that sink. The search graph is built from every matched endpoint,
  so a path does not depend on what the query selects.
- **Order.** The paths, and so the `C0001` path results, are sorted by source, then sink
  (`ctadl-ascent/src/query_engine/answer.rs:427-431`). Absorbing results are sorted by
  source, then the absorbing vertex, then callee and argument; the absorptions one target
  reaches first share its flow path's length.
- **Cost.** `any -> any` and `any -> each` are one search, stopped early where the form allows.
  `each -> any` and `each -> each` are one search per source, and a source declared on a
  function counts once per call site. `each -> each` reports up to `|S| · |T|` paths.
  Beyond what it would discover otherwise, a search discovers only the states with an origin:
  what its sources on a sink's vertex reach across no call or global, at most once per such
  vertex. A run with no source on a sink's vertex adds none. Under an `each` sink side, a
  search from a source on a sink's vertex stops early only once it has also arrived at that
  vertex. The
  `QUERY_STATS` line of the debug log (`RUST_LOG=ctadl_ascent=debug`) gives `shared_vertices`,
  the number of vertices with a selected source and a selected sink, beside the searches and
  states.
- **Summarized calls.** A path crosses a call on the callee's summary, so its code flow shows
  the call and nothing of the callee's body, whatever language the body is in. A flow from Java
  into a JNI library and back names the Java calls only.
  [debugging.md](debugging.md), *Comparing two query outputs*, describes the steps of a code
  flow.
- **Sanitizers.** The run resolves its sanitizers to sanitizer sites once, over the resolved call
  edges, and keeps each site's wired actual (`ctadl-ascent/src/query_engine/endpoints.rs:480-491`).
  The search graph gives each site's call-argument variable a barrier: the port's access path
  and the variable of the wired actual, in a table with one bit per graph variable and the
  barriers in one flat list (`ctadl-ascent/src/query_engine/compact.rs:1727-1749`). A step onto a
  variable whose bit is set, at an access path that is a barrier's or extends it, and that is a
  crossing, is not generated; every other step pays the one bit test
  (`ctadl-ascent/src/query_engine/compact.rs:2030-2044`). The barriers are the graph's and do not
  depend on the sink, so every search of a run sees the same ones, and a run makes the searches
  it would make without sanitizers. With no site the table allocates nothing, and the successors
  are those without sanitizers, in the same order. The `QUERY_STATS` line ends with
  `sanitizer_sites` when there is a site (`ctadl-ascent/src/query_engine/search.rs:189-206`).

## Deviations

None is known. A deviation found is a bug of the engine or of this document.
