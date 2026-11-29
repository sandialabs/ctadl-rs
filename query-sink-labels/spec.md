# Honour sink labels in `ctadl query`: requirements and design - DO-NOT-MERGE

Source: `intent.md`, which takes the output half of prerequisite 1 of
`goal.md`. This makes a sink's label part of what `ctadl query` reports, and
must stay consistent with `docs/spec.md`. It does not sequence the work.

## Background

- **The search ignores sink labels.** Sources are grouped by label and searched
  one label at a time. Sinks are keyed by vertex alone and are targets of every
  search (`ctadl-ascent/src/query_engine/search.rs:637-656`, `search.rs:711-713`).
- **The sink label reaches the formatter and is not read.** Every node on a
  found path is tagged with every sink endpoint at the reached vertex
  (`search.rs:778-782`), and the formatter holds the sink endpoint of each
  result (`ctadl-ascent/src/query_engine/formatter.rs:2604-2607`,
  `formatter.rs:2658`). `taintLabels` is built from the source endpoints only
  (`formatter.rs:3206-3213`).
- **The formatter drops labels that share a vertex.** It searches each
  (source vertex, sink vertex) pair once and records only the first source
  endpoint and first sink endpoint it meets there (`formatter.rs:2610-2613`,
  `formatter.rs:2635`). A second label on the same source vertex or sink vertex
  never reaches a `C0001` result. `ctadl-ascent/tests/c/ties.json` has such a
  sink: two labels on one argument.
- **Nothing pairs by label today.** A path from any source to any sink is
  reported. Most nightly models rely on it: their sources are `UserInput` and
  their sinks `TaintedData` or `Output`.
- **User-facing text says otherwise.** `docs/portcullis.md:44-45`,
  `docs/portcullis.md:391-392` and `docs/portcullis.md:841-842` say a flow is
  reported when a source's kind reaches a sink of the same kind. So does the
  `ctadl init-model` template (`ctadl-ascent/src/main.rs:970-971`).
- **The flowy test language is a different thing.** There `sink(a, L)` asserts
  that source label `L` reaches `a` (`docs/ir.md:253`), and the harness reads
  only same-label pairs (`ctadl-ascent/src/codegen/flowy.rs:222-225`,
  `flowy.rs:150-156`, `flowy.rs:541-548`). That is a property of the test
  language, not of `ctadl query`.

## Terms

| Term | Meaning |
|---|---|
| source label, sink label | The `kind` a model gives a source or a sink. One vertex may be a source or a sink under several labels. |
| label pair | A source label with a sink label. Every label pair counts as a threat. |
| a result's source vertex, sink vertex | The first and last vertex of a `C0001` result's path. |

## Requirements

**Which paths are reported**

- R1. **Every label pair counts.** A path from a source to a sink is reported
  whatever the two labels are. No option or model syntax restricts the pairs.
- R2. **The reported paths do not change.** For the same index and models, the
  set of `C0001` results, each taken as its code flow and locations, is what it
  is today.

**What a result says**

- R3. **A `C0001` result carries its sink labels.** A new property,
  `sinkLabels`, holds the label of every sink endpoint at the result's sink
  vertex, as a sorted array of distinct strings. It is never absent or empty on
  a `C0001` result. `taintLabels` keeps its key; no property is renamed and
  none holds explicit pairs.
- R4. **A `C0001` result carries all its source labels.** `taintLabels` holds
  the label of every source endpoint at the result's source vertex, not only
  the first, which is all it holds today when several share the vertex. Its
  shape and its meaning (source labels) do not change.
- R5. **The two arrays are the pairs witnessed.** A `C0001` result witnesses
  exactly the label pairs `taintLabels × sinkLabels`.
- R6. **`sourceFunctions` and `sinkFunctions` cover the same endpoints** as
  `taintLabels` and `sinkLabels`: every source endpoint at the source vertex and
  every sink endpoint at the sink vertex.
- R7. **Labels are credited by vertex.** Where a plain and a saturating source
  with different labels share a vertex and only the saturating one reaches the
  sink, the result still carries both labels. This is a known false positive in
  the labels, not in the paths.
- R8. **Nothing else changes.** The search is as today, with sinks keyed by
  vertex. The other rules' results, their properties, the notifications and
  the profiles are as today. The `C0001` message is built as today, from the
  labels in `taintLabels`, so its text gains a label where R4 adds one. In
  particular
  `taintVertices` on `C0001`, `taintLabels` on `C0002` and `taintedFormals` on
  `C0007` still hold source and sink labels mixed.
- R9. **The output stays deterministic.** The same build, index, models and
  options give the same SARIF bytes.

**`diff-query`**

- R10. **`diff-query` compares `sinkLabels`.** It reads the property as it
  reads `taintLabels`, compares it as a bag, prints it, and keeps it under
  `--endpoints-only`. A file without the property compares as it does today.

**Tests**

- R11. **A test shows a cross-label flow with both labels.** A model whose
  source and sink have different labels gives a `C0001` result with the source
  label in `taintLabels` and the sink label in `sinkLabels`.
- R12. **A test shows several labels on one vertex.** A sink with two labels on
  one vertex gives both in `sinkLabels`; two sources with different labels on one
  vertex give both in `taintLabels`.
- R13. **The flowy language does not change.** `sink(x, L)` still asserts that
  source label `L` reaches `x`, and its fixtures pass unchanged.

**Documents**

- R14. **`docs/portcullis.md` no longer says the kinds must match.** The three
  statements at `docs/portcullis.md:44-45`, `:391-392` and `:841-842` are
  removed. In their place it says a flow from any source to any sink is
  reported, and that a kind names what the source or the sink is.
- R15. **The documents treat the two label sets as separate vocabularies.**
  They say that a source label names what an adversary controls, that a sink
  label names the effect of reaching the sink, and that a model should not use
  one label for both. This is a convention; nothing checks it. The examples in
  `docs/portcullis.md` (`:30`, `:34`), `README.md` (`:29`, `:33`) and the
  `ctadl init-model` template (`ctadl-ascent/src/main.rs:972`, `:979`) use
  different labels for the source and the sink.
- R16. **The `ctadl init-model` template does not say it either.** Its comment at
  `ctadl-ascent/src/main.rs:970-971` no longer says the kinds must match.
- R17. **`docs/spec.md` names the labels a path result carries.** Section 4.5
  says a `C0001` result carries its source labels as `taintLabels` and its sink
  labels as `sinkLabels`, and section 4.3 says every source label pairs with
  every sink label.
- R18. **`docs/debugging.md` describes the label properties.** It lists
  `sinkLabels` among the properties `diff-query` compares
  (`docs/debugging.md:250-253`) and among those `--endpoints-only` keeps
  (`docs/debugging.md:300-301`), and says which properties hold source labels,
  which sink labels, and which a mixture.
- R19. **`goal.md` describes the new state.** It says a `C0001` result carries
  its sink labels, and that grouping sinks by label in the search is left to the
  step that needs it.
- R20. **`docs/limitations.md` records the label false positive** of a plain
  and a saturating source on one vertex.

**`docs/query.md`**

- R21. **`docs/query.md` states the query's guarantee in set notation.** It
  holds the sets, the live and witnessed label pairs, the three clauses of the
  contract, its consequences and refinement by splitting labels, as in the
  criterion section of `goal.md`, with every label pair counting.
- R22. **It says how to read the guarantee off the output.** The witnessed
  pairs of a SARIF file are the union, over its `C0001` results, of
  `taintLabels × sinkLabels`.
- R23. **It separates the promise from what the engine does.** The contract is
  the promise. That the engine reports a path for each sink vertex a source
  label reaches is described as current behaviour and marked as not promised.
- R24. **It lists every known deviation from the contract.** At least:
  - a label credited by vertex that no flow supports (R7);
  - a path dropped for want of a location, reported by `CTADL0103`
    (`formatter.rs:3197-3203`);
  - the machine profile, which reports no paths (`formatter.rs:1034-1039`).
- R25. **There is one copy.** `goal.md` and `docs/spec.md` point to
  `docs/query.md` for the guarantee; `goal.md` does not keep its own statement
  of it.

**Cost**

- R26. **Nothing gets asymptotically worse.** The time and memory of
  `ctadl query` and of `ctadl diff-query` grow no faster than today in the size
  of the index, the number of endpoints and the number of results. In
  particular:
  - the formatter runs the same number of path searches, one per
    (source vertex, sink vertex) pair;
  - a result holds its source vertex and its sink vertex, and no copy of an
    endpoint. Its source endpoints and its sink endpoints are read as two
    sets, whose sizes add, not as pairs, whose number is their product.

## Design

Code, help text and documents never cite the requirement numbers of this spec.

### D1. Pairing keeps every endpoint (R3–R7, R26)

The formatter still searches each (source vertex, sink vertex) pair once
(`formatter.rs:2610-2613`). When the search finds a path, the result records
every source endpoint at the source vertex and every sink endpoint at the sink
vertex, not only the pair that triggered the search (`formatter.rs:2654-2658`).
Global sinks (`formatter.rs:2598-2602`) are sink endpoints of their vertex like
any other.

A result keeps its source vertex and its sink vertex, in place of today's list
of (source, sink) pairs (`formatter.rs:2604-2607`). Its two sets, the source
endpoints and the sink endpoints, are borrowed from an index when the code flow
and the properties are built; no endpoint is copied into a result. The
endpoints at a vertex come from a new index of the deduplicated endpoint list
(`formatter.rs:2584-2587`), keyed by each endpoint's own vertex and split by
direction. The map the formatter already builds (`formatter.rs:2571-2582`)
will not do: it is keyed by tainted vertex, and holds every endpoint whose
taint reached the vertex. Building the index costs the number of endpoints,
once (R26).

The formatter's graph has one node per vertex and no taint level, so it
cannot tell a plain source from a saturating one on the same vertex
(`search.rs:694-709` is where the search does). Both are recorded.

A result is still keyed by its node sequence (`formatter.rs:2604-2607`), so the
number of results does not change. The source and sink steps of the code flow
are still deduplicated by location (`formatter.rs:2886-2905`,
`formatter.rs:3027-3048`), so endpoints that share a call site add no steps.

The third field of a result's detail triple, a label taken from the tainted
instruction (`formatter.rs:2618`), may be a source or a sink label and is not
used for output. It is removed.

### D2. The properties (R3–R8)

In the `C0001` loop (`formatter.rs:3206-3280`):

- `taintLabels`: the distinct labels of the result's source endpoints, sorted.
- `sinkLabels`: the distinct labels of the result's sink endpoints, sorted.
- `sourceFunctions`, `sinkFunctions`: as today, over the same endpoints.
- `taintVertices` and the message are built as today.

The comment at `formatter.rs:3240-3241` states what both label properties hold.

### D3. `diff-query` and the canonical form (R10)

`Props` gains a field for `sinkLabels`, a bag of atoms, next to `labels`
(`sarif-canon/src/types.rs:68-86`). Every place that lists the fields of
`Props` gains it: the view and its spec type, `spec_canon_props` and
`canon_props`, `ord_props`, `cmp_props` and `lemma_ord_props`,
`props_permuted` and its lemma, and the test models. `spec_endpoints_result`
(`sarif-canon/src/canon.rs:205`) keeps the field, as it keeps `labels`. The
Verus proofs hold for the extended type.

`ctadl-query-diff` reads the key in `props` (`ctadl-query-diff/src/parse.rs:338`)
and prints it in `render.rs`. The metamorphic test that shuffles label arrays
(`ctadl-ascent/tests/integration/diff_query.rs:511`) shuffles `sinkLabels` too.

### D4. The flowy harness (R13)

The harness keeps its same-label filters (`flowy.rs:150-156`, `flowy.rs:222-225`,
`flowy.rs:541-548`). `find_endpoint_paths` (`formatter.rs:1637-1691`) already
returns every (source endpoint, sink endpoint) pair with both labels, and does
not change. The comments at `flowy.rs:215-221` and
`frontends/ctadl-flowy/src/lib.rs:65-66` say the rule is the test language's.

### D5. `docs/query.md` (R21–R25)

The criterion section of `goal.md` (`goal.md:19-91`) moves to `docs/query.md`
and is made to describe the query as built: `P` is all pairs, and `Wit(R)` is
defined on the SARIF properties of R3 and R4 as well as on paths. The rest of
`goal.md` (what the engine does today, prerequisites, options, open questions)
stays, and refers to the document for the definitions.

The document has three parts, in this order: the contract; what the engine
currently does beyond it; the deviations. A deviation names the clause it
breaks. The contract is stated for the profiles that report paths.

## Concerns

None open. Decided: sink labels go in a new `sinkLabels` property; the search
is left alone; `taintLabels` becomes complete; labels are credited by vertex;
the mixed-label properties stay; `diff-query` compares `sinkLabels` in this
work; disjoint source and sink labels are a documented convention, not a check;
`docs/query.md` states the goal's contract as the promise, with current
behaviour and deviations apart.
