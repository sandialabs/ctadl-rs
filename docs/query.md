# The guarantee of `ctadl query`

This document states what `ctadl query` promises about the paths it reports, in set
notation. It has three parts: the contract, which is the promise; what the engine does beyond
it, which is not promised; and the known deviations from the contract.

The contract is stated for the profiles that report paths: `human`, `agent` and `debug`
(`ctadl-ascent/src/query_engine/formatter.rs:1034-1039`).

## The contract

### Sets

- `V`: the taint vertices of the index.
- `L`: the labels the models use. A label is the `kind` a model gives a source or a sink.
- `P = L × L`: the label pairs that count as a threat. Every source label paired
  with every sink label counts.
- `Src(a) ⊆ V`: the vertices the models declare as sources with label `a`.
- `Snk(b) ⊆ V`: the vertices the models declare as sinks with label `b`.
- `Paths`: the valid taint paths of the index. A path `π` has a first vertex
  `src(π)` and a last vertex `snk(π)`.
- `ends(X) = { (src(π), snk(π)) | π ∈ X }` for a set of paths `X`.
- `Reach = ends(Paths) ⊆ V × V`: the connected vertex pairs.
- `R`: the set of paths the query reports (the `C0001` results).

By convention source labels and sink labels are separate vocabularies: a source label names
what an adversary controls, a sink label names the effect of reaching the sink. Nothing
checks it, and `P` pairs any two labels whatever their names.

### Live and witnessed label pairs

```
Live   = { (a,b) ∈ P | Reach   ∩ (Src(a) × Snk(b)) ≠ ∅ }
Wit(R) = { (a,b) ∈ P | ends(R) ∩ (Src(a) × Snk(b)) ≠ ∅ }
```

### Reading `Wit(R)` off the output

`R` is the set of `C0001` results that report a path: those of `kind: "fail"`. When no path is
found, `C0001` has one `open` or `notApplicable` result instead
(`ctadl-ascent/src/query_engine/formatter.rs:916-940`); it has no path and no label properties,
and is not in `R`.

A path result `r` carries two properties:

- `taintLabels(r) = { a | src(r) ∈ Src(a) }`: the labels of every source on its first vertex;
- `sinkLabels(r) = { b | snk(r) ∈ Snk(b) }`: the labels of every sink on its last vertex

(`ctadl-ascent/src/query_engine/formatter.rs:3214-3215`). Since every pair counts,

```
Wit(R) = ⋃ { taintLabels(r) × sinkLabels(r) | r ∈ R }
```

So the witnessed pairs of a SARIF file are the union, over its `C0001` path results, of
`taintLabels × sinkLabels`.

### The contract

```
(1) R ⊆ Paths                                   every reported path is real
(2) ends(R) ⊆ ⋃ { Src(a) × Snk(b) | (a,b) ∈ P } every reported path witnesses a threat
(3) Live ⊆ Wit(R)                               every live threat is witnessed
```

(1) gives `Wit(R) ⊆ Live`, so with (3) the contract is `Wit(R) = Live`. `R` may
be any set of paths between those bounds: a smallest `R` has `|Live|` paths or
fewer, and `R = Paths` restricted to labelled endpoints is the all-pairs answer.
With `P` all pairs, (2) says only that every reported path runs from a source to a sink.

### Consequences

- **Absence is exact.** `(a,b) ∉ Wit(R)` implies
  `Reach ∩ (Src(a) × Snk(b)) = ∅`. Only enumeration is given up; the claim that
  a threat is absent is as strong as under all-pairs. It is exact about the index, which
  approximates the program ([limitations.md](limitations.md)), so the `open` result does not
  say the program has no flow.
- **Equivalence of outputs.** Outputs `A` and `B` agree iff
  `Wit(R_A) = Wit(R_B)`. Two engines that meet the contract on the same index
  and models always agree. `ctadl diff-query A B --label-pairs-only` checks it,
  and that the outputs agree in everything but their paths
  ([debugging.md](debugging.md), *Comparing two query outputs*).
- **Determinism is separate.** For a fixed build, index, models and options, `R`
  is a function of the input: the same SARIF every time
  (`docs/debugging.md:175-176`). Only across builds may `R` move within the contract.
- **Witness quality is not in the contract.** Shortest path, fewest summarized
  steps and the like are best effort. Promising them would take back the freedom
  the contract gives.

### Refinement by splitting labels

A split is a new label set `L′` with a map `σ : L′ → L` and finer endpoint sets
that partition the old ones:

```
Src(a) = ⋃ { Src′(a′) | σ(a′) = a }
Snk(b) = ⋃ { Snk′(b′) | σ(b′) = b }
P′     = { (a′,b′) | (σ(a′), σ(b′)) ∈ P }
```

Then `Live = { (σ(a′), σ(b′)) | (a′,b′) ∈ Live′ }`. Splitting never loses a
threat; it only says more about where it is. The same contract, applied to the
split labels, gives each stronger guarantee:

| Split | What the contract then guarantees |
|---|---|
| none | one witness per live label pair (the default) |
| sinks, one label per vertex | every reached sink has a witness, per source label |
| sources, one label per vertex | every source that reaches a sink has a witness, per sink label |
| both, one label per vertex | a witness for every connected pair: `ends(R) = Reach` on labelled endpoints |

So the client controls granularity through one dial, and pays for the resolution
they ask for. Today a model splits labels by giving its endpoints different kinds; the query
has no option for it.

## What the engine does beyond the contract

This section describes the engine as built. None of it is promised, and a client should not
depend on it.

- **A path for each sink vertex a source label reaches.** The search runs once per source
  label, from all sources of the label as one start set, and keeps one shortest path per
  sink vertex it reaches (`ctadl-ascent/src/query_engine/search.rs:692`,
  `search.rs:746-763`). In the terms above, this is the contract with sinks split per vertex.
- **Not one path per source.** A source whose flow merges into states first reached from
  another source of the same label gets no path of its own.
- **One result per distinct path.** The formatter searches each (source vertex, sink vertex)
  pair once over the union of the paths found, and reports one `C0001` result per distinct
  node sequence (`ctadl-ascent/src/query_engine/formatter.rs:2625-2682`).

## Deviations

Each deviation names the clause it breaks.

- **A label credited by vertex that no flow supports.** Breaks (1) read per label, and so
  `Wit(R) ⊆ Live`. The sets above take a source as a vertex, but a saturating source reads
  below its port and a plain one does not, so a path can be real from one and not from the
  other. A result credits every source on its first vertex
  (`ctadl-ascent/src/query_engine/formatter.rs:2588-2606`). Where a plain source with label
  `a` and a saturating source with label `a′` share a vertex and only the saturating one
  reaches a sink with label `b`, the result's `taintLabels` holds both, so `Wit(R)` holds
  `(a,b)` though no flow from a source labelled `a` reaches the sink. The path itself is real.
- **A path dropped for want of a location.** Breaks (3). A path the formatter found is not
  reported when no SARIF location can be resolved for it, or no code flow survives to describe
  it (`ctadl-ascent/src/query_engine/formatter.rs:3205-3212`, `formatter.rs:3302-3306`). A pair
  only that path witnesses is live and not witnessed. The run reports the number of dropped
  paths in the `CTADL0103` notification (`formatter.rs:826-841`).
- **The `machine` profile reports no paths.** Breaks (3) for every live pair. It does not run
  the path search (`ctadl-ascent/src/query_engine/formatter.rs:1034-1039`), so `R` is empty.
  The run says so with a `ruleConfigurationOverride` for `C0001` (`formatter.rs:1046-1048`)
  and the `CTADL0101` notification (`formatter.rs:793-805`). It is why the contract is stated
  for the other profiles.
