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
  sink: two kinds on one argument.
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
  the first. Its shape and its meaning (source labels) do not change.
- R5. **The two arrays are the pairs witnessed.** A `C0001` result witnesses
  exactly the label pairs `taintLabels × sinkLabels`.
- R6. **`sourceFunctions` and `sinkFunctions` cover the same endpoints** as
  `taintLabels` and `sinkLabels`: every source endpoint at the source vertex and
  every sink endpoint at the sink vertex.
- R7. **Nothing else changes.** The search is as today, with sinks keyed by
  vertex. The other rules' results, their properties, the notifications, the
  profiles and the `C0001` message text are as today.
- R8. **The output stays deterministic.** The same build, index, models and
  options give the same SARIF bytes.

**`diff-query`**

- R9. **`diff-query` compares `sinkLabels`.** It reads the property as it
  reads `taintLabels`, compares it as a bag, prints it, and keeps it under
  `--endpoints-only`. A file without the property compares as it does today.

**Tests**

- R10. **A test shows a cross-label flow with both labels.** A model whose
  source and sink have different kinds gives a `C0001` result with the source
  kind in `taintLabels` and the sink kind in `sinkLabels`.
- R11. **A test shows several labels on one vertex.** A sink with two kinds on
  one vertex gives both in `sinkLabels`; two sources with different kinds on one
  vertex give both in `taintLabels`.
- R12. **The flowy language does not change.** `sink(x, L)` still asserts that
  source label `L` reaches `x`, and its fixtures pass unchanged.

**Documents**

- R13. **`docs/portcullis.md` no longer says the kinds must match.** The three
  statements at `docs/portcullis.md:44-45`, `:391-392` and `:841-842` are
  removed. In their place it says a flow from any source to any sink is
  reported, and that a kind names what the source or the sink is.
- R14. **The `ctadl init-model` template says the same.** Its comment at
  `ctadl-ascent/src/main.rs:970-971` no longer says the kinds must match.
- R15. **`docs/spec.md` names the labels a path result carries.** Section 4.5
  says a `C0001` result carries its source labels as `taintLabels` and its sink
  labels as `sinkLabels`, and section 4.3 says every source kind pairs with
  every sink kind.
- R16. **`docs/debugging.md` lists `sinkLabels`** among the properties
  `diff-query` compares (`docs/debugging.md:250-253`) and among those
  `--endpoints-only` keeps (`docs/debugging.md:300-301`).
- R17. **`goal.md` describes the new state.** It says a `C0001` result carries
  its sink labels, and that grouping sinks by label in the search is left to the
  step that needs it.

## Design

Code, help text and documents never cite the requirement numbers of this spec.

### D1. Pairing keeps every endpoint (R3–R6)

The formatter still searches each (source vertex, sink vertex) pair once
(`formatter.rs:2610-2613`). When the search finds a path, the result records
every source endpoint at the source vertex and every sink endpoint at the sink
vertex, not only the pair that triggered the search (`formatter.rs:2654-2658`).
Global sinks (`formatter.rs:2598-2602`) are sink endpoints of their vertex like
any other.

A result is still keyed by its node sequence (`formatter.rs:2604-2607`), so the
number of results does not change. The source and sink steps of the code flow
are still deduplicated by location (`formatter.rs:2886-2905`,
`formatter.rs:3027-3048`), so endpoints that share a call site add no steps.

The third field of a result's detail triple, a label taken from the tainted
instruction (`formatter.rs:2618`), may be a source or a sink label and is not
used for output. It is removed.

### D2. The properties (R3–R7)

In the `C0001` loop (`formatter.rs:3206-3280`):

- `taintLabels`: the distinct labels of the result's source endpoints, sorted.
- `sinkLabels`: the distinct labels of the result's sink endpoints, sorted.
- `sourceFunctions`, `sinkFunctions`: as today, over the same endpoints.
- `taintVertices` and the message are built as today.

The comment at `formatter.rs:3240-3241` states what both label properties hold.

### D3. `diff-query` and the canonical form (R9)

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

### D4. The flowy harness (R12)

The harness keeps its same-label filters (`flowy.rs:150-156`, `flowy.rs:222-225`,
`flowy.rs:541-548`). `find_endpoint_paths` (`formatter.rs:1637-1691`) already
returns every (source endpoint, sink endpoint) pair with both labels, and does
not change. The comments at `flowy.rs:215-221` and
`frontends/ctadl-flowy/src/lib.rs:65-66` say the rule is the test language's.

## Concerns

- C1. **`taintLabels` changes on some results.** R4 adds source labels that are
  dropped today when two sources with different kinds share a vertex. It is
  needed for R5 to be exact, but it is a change the intent does not ask for, and
  `diff-query` will report it against older files.
- C2. **A plain and a saturating source on one vertex.** The search tells them
  apart; the formatter's graph does not (`search.rs:694-709`). If only the
  saturating source reaches the sink, R4 also credits the plain source's label.
  Today's formatter has the same flaw: it credits whichever comes first. The
  spec assumes this stays; fixing it means the search hands the formatter the
  reached pairs.
- C3. **Other properties still mix source and sink labels.** `taintLabels` on
  `C0002`, `taintVertices` on `C0001` and `taintedFormals` on `C0007` are built
  from tags of both directions (`search.rs:802-816`, `formatter.rs:3078-3093`,
  `formatter.rs:3215-3224`), so a label there may be either kind. The spec
  leaves them alone (R7). Splitting them is more work in the formatter and in
  the canonical form.
- C4. **The verified canonical form grows a field.** R9 means re-proving the
  order lemmas of `sarif-canon` for eight fields instead of seven. Leaving
  `sinkLabels` out of `diff-query` avoids that, but then two runs that differ
  only in sink labels compare IDENTICAL (`docs/debugging.md:377-378`).
