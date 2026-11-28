# Removing labels (kinds): requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines "remove labels (kinds) from Portcullis, from the search, and
from `diff-query`" into what must be true afterwards and how the code is shaped to make it true.
It must stay consistent with `docs/spec.md`, `docs/query.md` and `docs/portcullis.md`, each of
which it changes (R19). It does not sequence the work.

## Background

A label, also called a kind, is a string a model attaches to a source or a sink. Today it
appears in five places.

- **Portcullis heads.** `source(P, kind = "K")` and `sink(P, kind = "K")`. The head carries
  `label: String` (`ctadl-ascent/src/models/portcullis/ast.rs:185-199`), parsed with the default
  `"taint"` (`ctadl-ascent/src/models/portcullis/parse.rs:813-823`,
  `ctadl-ascent/src/models/portcullis/parse.rs:1298-1305`), and copied to `EndpointMatch.label`
  (`ctadl-ascent/src/models/matches.rs:174-175`). Matches are deduplicated with the label in the
  key (`ctadl-ascent/src/models/portcullis/emit.rs:203-206`).
- **Portcullis queries.** Each side of `query(...)` may select by kind: `Side.kinds`,
  `Side::selects` and `KindConstraint` (`ctadl-ascent/src/models/portcullis/ast.rs:106-172`).
  `selects` has two callers: `resolve`, which builds the selected sets
  (`ctadl-ascent/src/query_engine/answer.rs:118-167`), and the CLI, which computes whether each
  side selects anything for `CTADL0013.query-side-selects-nothing`
  (`ctadl-ascent/src/cli/mod.rs:1130-1138`,
  `ctadl-ascent/src/query_engine/formatter.rs:680-705`).
- **The search.** The search graph, its states and `QueryPath` hold no label. The label rides
  on `QueryEndpoint.label` (`ctadl-index/src/facts/query_endpoint.rs:30`), where it is part of
  the derived `Eq`/`Ord`/`Hash` and of `content_cmp`. It decides which endpoint tags a path's
  `taint` rows (`ctadl-ascent/src/query_engine/search.rs:648-667`), and `reach_projection` runs
  one search per label (`ctadl-ascent/src/query_engine/search.rs:741-779`).
- **SARIF.** A `C0001` path result carries `taintLabels` and `sinkLabels`, a message that names
  its labels, and `taintVertices` keyed by label
  (`ctadl-ascent/src/query_engine/formatter.rs:2490-2519`,
  `ctadl-ascent/src/query_engine/formatter.rs:2559-2564`). A `C0003`/`C0004` result carries
  `taintLabels` and names the kind in its message
  (`ctadl-ascent/src/query_engine/formatter.rs:2782-2822`).
- **`diff-query`.** `Mode::LabelPairs` (`ctadl-query-diff/src/driver.rs:20-35`) is
  `--label-pairs-only` (`ctadl-ascent/src/main.rs:187-195`). `sarif-canon` holds `labels` and
  `sink_labels` in its canonical properties (`sarif-canon/src/types.rs:72-74`) and proves the
  label-pair core in `sarif-canon/src/label_pairs.rs` and `theorem_label_pairs_diff`
  (`sarif-canon/src/theorems.rs:1310`).

Three other things use the same words and are not labels in this sense. They stay as they are:
the `kind` attribute of `allocator(F)`, a rule's numeric label in a model file's report, and the
target, class and string labels of the IR semantics (`ctadl-ir/src/semantics/mod.rs:60-71`).

## Requirements

**Portcullis**

- R1. **No `kind` on a head.** `source` and `sink` heads take no `kind` attribute. A source is a
  port with a `saturating` flag; a sink is a port with a `wildcard` flag.
- R2. **A leftover `kind` is an error.** A `kind` attribute on a `source` or `sink` head, or any
  attribute on a side of a `query`, is a parse error whose message says kinds were removed and
  the attribute should be deleted.
- R3. **Queries are bare.** A `query` statement has exactly four forms, by the quantifier of
  each side. It keeps its optional `name`. The default query and the one-query-per-run rule do
  not change.
- R4. **One endpoint per port.** Two heads that differ only in what used to be their kind give
  one endpoint. Match counts (`CTADL0100`, the model check's per-rule counts) count it once per
  rule that matched it, as today.
- R5. **`allocator`'s `kind` is unchanged**, as are the shipped default models.
- R6. **`ctadl init-model`** writes a template with no `kind` and no text about kinds, and the
  template loads.
- R7. **The JSON format.** A deprecated JSON model generator may still give `kind` on a source
  or sink; it is not required, is ignored, and its migration to Portcullis writes none.

**The search**

- R8. **Endpoints have no label.** `QueryEndpoint`, `TaintEndpoint` and `EndpointMatch` have no
  label field, and no order, equality or hash over endpoints reads one. `facts::Label` does not
  exist.
- R9. **The contract is the same, without selection.** `S = Src` and `T = Snk` for every query.
  The four forms, exact absence, the cover and determinism hold as `docs/query.md` states them.
- R10. **Bare queries report the same paths.** For models and a query that never selected by
  kind, a run reports the same set of paths as before: the same sources, sinks and steps.
- R11. **`reach_projection` does not partition by label.** It reports what each source reaches,
  one search per source.

**SARIF output**

- R12. **No label properties.** No result has `taintLabels` or `sinkLabels`. `C0001`'s message
  names no label; `C0003` and `C0004` messages name no kind.
- R13. **`taintVertices` is an array.** On a `C0001` result it is the sorted array of vertices at
  the primary location, no longer an object keyed by label.
- R14. **One `C0003`/`C0004` result per endpoint**, where endpoints no longer differ by label.
- R15. **`CTADL0013.query-side-selects-nothing` does not exist.** A side that selects nothing is
  a side with no matched endpoint, which `CTADL0006`, `CTADL0007` and the `notApplicable`
  result already report. The id is not reused.
- R16. **The recorded query** (`runs[0].properties.query`) keeps `text`, `name` and `results`.
  `text` is one of the four bare spellings.

**`diff-query`**

- R17. **No `--label-pairs-only`.** The flag, `Mode::LabelPairs`, the report's label-pair
  section and JSON keys, and the "no labels" refusal do not exist. Full and `--endpoints-only`
  comparison, exit codes, `--limit` and `--json` do not otherwise change.
- R18. **Labels are not compared.** `taintLabels` and `sinkLabels` in a file are unread, like
  any unknown property. `taintVertices` is read in both shapes, the array and the older object,
  and compared as its set of vertices. `taintedFormals`, which only older files hold, is
  compared by its formals.

**Proofs, tests, docs**

- R19. **Docs agree.** `docs/spec.md` (the Query term, F9, F11, F12, §4.3, §4.5, §5),
  `docs/query.md` (no selection, no "Kinds and label pairs", no label properties),
  `docs/portcullis.md`, `docs/debugging.md` (*Comparing two query outputs*, and the DuckDB
  example that selects `endpoint_label`), `docs/deprecated-json-model-generators.md` and
  `README.md` state nothing about kinds or labels that is no longer true. Stale `path:line`
  citations in the passages touched are corrected.
- R20. **The Verus check passes** with no label-pair theorem. The theorems that remain,
  canonical-form invariance and "the merge reports nothing exactly when the canonical results
  are equal", are stated over properties without `labels` and `sink_labels`.
- R21. **No model file in the repository uses a taint `kind`**: the nightly cases' `.ctadl`
  models, the JSON fixtures under `ctadl-ascent/tests/c`, and models written inline in tests.
  Every nightly case keeps its expected lines.
- R22. **The contract tests remain.** For each of the four forms, the reported paths are checked
  against an independent table of which sources reach which sinks, with sources told apart
  without labels.
- R23. **Flowy's assertions keep their meaning.** In the Flowy test language `sink(x, L)` still
  asserts that a source declared `source(L)` reaches `x`, and `errsink(x, L)` that none does.
  The reference evaluator and the parity corpus are unchanged. See C1.

## Design

### D1. Model language (R1-R7)

`HeadKind::Source` and `HeadKind::Sink` lose `label`; `default_label` goes. `Builder::head_kind`
keeps a `kind` arm only to give R2's message in place of the generic unknown-attribute error.
`Side` is `{ each, span }`; `KindConstraint`, `Side::selects` and the side-attribute grammar go,
and `Builder::side` reports R2's error for any attribute or term. `Query::canonical_text`
prints only the quantifiers. `EndpointMatch` loses `label`, so the `Emitted` set and every later
dedup merge endpoints that differed only by kind (R4).

JSON: `json_schema.rs` stops requiring `kind` on a source or sink
(`ctadl-ascent/src/models/json_schema.rs:498-501`) and the schema file makes it optional;
`migrate.rs` writes heads without it and `kind_of` goes. The migration golden file is
regenerated; its only changes are the absent `kind=` fields, endpoints merged by R4, and the
case that pinned the missing-`kind` error.

### D2. Endpoints and the search (R8-R11)

`facts::Label` and the `label` field of `TaintEndpoint` and `QueryEndpoint` are deleted.
`QueryEndpoint::content_cmp` orders by function, vertex, direction, call site and saturating.

`resolve` takes every forward endpoint's start node as a selected source and every backward
endpoint's vertex as a sink. `QuerySource.endpoints` stays: it is the endpoints on the node,
the first of which tags the path's `taint` rows. `RunQuery` loses `source_selects` and
`sink_selects`, and the CLI no longer computes them (R15).

Invariant for R10: the search graph, start sets and targets of a bare query are computed from
the same nodes and vertices as before, in the same order (`node_cmp` and `index_vertex_cmp` read
no label), so the breadth-first parents, and so the paths, are the same. Only the choice of
which endpoint tags a `taint` row or stands for a call site can move, where two endpoints
differed by label alone; those two are now one endpoint.

`reach_projection` runs one search per distinct source start node, in `node_cmp` order, each to
its end with every sink as a target, and tags each reached row with that source's first
endpoint. Its callers are the Flowy check and the contract tests only.

Persisted formats: the `taint` table's `endpoint` column group loses `endpoint_label`
(`ctadl-index/src/facts/schema.rs:175-178`), and `ctadl-index-diff`'s `CanonEndpoint` loses its
label. No `ctadl index` run writes that table, so `INDEX_FORMAT_VERSION` does not change.

### D3. Flowy and the reference evaluator (R23)

Flowy keeps its label operand, `Endpoint.label` in the front end, and the persisted
requirements file, so `IMPORT_FORMAT_VERSION` does not change. `ctadl-ir`'s `Label::Taint` and
`docs/ir.md` S4 and S17 stay: there a label is the name of a source in the test language and the
reference semantics, not something the engine carries.

The label moves out of the engine and into the harness. `codegen/flowy.rs` keeps, beside the
`QueryEndpoint`s it builds, a map from each declared endpoint to its Flowy label. `paths_on`
counts a path for a declared endpoint when the path's other end is an endpoint the map gives the
same label (`ctadl-ascent/src/codegen/flowy.rs:132-160`). `engine_observable` takes
`reach_projection`'s per-source rows and unions them by the label of the source they are tagged
with.

Invariant: two Flowy sources with different labels never share a start node, since each
`source(L)` call defines its own result. The harness asserts it when it builds the map, so a
program that breaks it fails loudly and is not silently merged.

### D4. Formatter (R12-R16)

`distinct_labels` and both label properties go. The `C0001` message is a fixed text.
`taintVertices` is written from the `at_location` set directly. `C0003`/`C0004` messages end
after the owner, and their properties keep `taintVertex`. `NOTIF_QUERY_SIDE_SELECTS_NOTHING`,
its descriptor and its emission are deleted.

### D5. `diff-query` and `sarif-canon` (R17, R18, R20)

`sarif-canon`: `Props` loses `labels` and `sink_labels`; `vertices` becomes a bag of atoms;
`tainted_formals` becomes a bag of atoms, the formals; `Keyed` goes. `ord_props`,
`lemma_ord_props`, `cmp_props`, `spec_canon_props`, `spec_endpoints_result` and
`lemma_props_permuted` lose the two fields and follow the new shapes; the proof ideas do not
change. `label_pairs.rs`, `theorem_label_pairs_diff` and its three counting lemmas,
`label_pairs_u32`, `cmp_pair_u32`, `Error::NoLabels`, and `dedup_sorted` and
`lemma_push_contains` in `prims.rs`, which only the label-pair code uses, are deleted.

`ctadl-query-diff`: the parser reads `taintVertices` as an array of vertices or, for an older
file, as an object whose values it concatenates; it reads `taintedFormals` as the object's keys.
`Mode` has two variants. `Report.label_pairs`, `LabelPairs` and `ErrorKind::NoLabels` go.

Consequence, stated in `docs/debugging.md`: a file written before this change and one written
after compare equal on a path result when their paths agree. They still differ where the older
run's query selected by kind (its recorded `text` differs) and where the older file holds two
`C0003`/`C0004` results for endpoints that differed only by kind.

### D6. Tests and tooling (R21, R22)

Deleted with the feature: `tests/integration/sink_labels.rs` and its `labels.c`/`labels.json`
fixture, the label-pair tests of `diff_query.rs`, `cli.rs`, `ctadl-query-diff` and
`sarif-canon`, the label check every integration query runs (`common.rs`), and
`check_label_properties` with its callers in `xtask`.

`query_contract.rs` keeps its tables and drops selection. It tells sources apart by the source
step of a path (its `taintVertex` and location) and by `reach_projection`'s per-source rows. The
case of two sources on one vertex that differ by `saturating` stays; the case of two that differ
by kind becomes one source.

Code and user-facing text (`--help`, error messages, the model template) never cite requirement
numbers from this spec.

## Concerns

- C1. **Flowy and the reference semantics keep labels.** The intent names Portcullis, the search
  and `diff-query`. The Flowy test language's `sink(x, L)` and the reference evaluator's
  observable ("which sources' labels reach which sinks", `docs/ir.md` S17) are built on labels,
  and 39 of 93 Flowy tests use `errsink`/`errsource`. Options: (a) keep the label as a
  test-language name for a source, held by the harness and not by the engine (D3); (b) remove
  it there too, which rewrites the Flowy language, the reference observable, the parity corpus
  and the persisted requirements format. The spec assumes (a).
- C2. **A leftover `kind` in a model: error or ignore.** R2 makes it a parse error in
  Portcullis, so every existing user model fails to load until edited, with a message that says
  how. Ignoring it with a warning keeps old models loading but leaves a dead attribute in the
  language. For the deprecated JSON format R7 ignores it, since every existing JSON file has
  one and the format is on its way out. The spec assumes error in Portcullis, ignore in JSON.
- C3. **Old SARIF files in `diff-query`.** R18 reads both shapes of `taintVertices` so an old
  and a new file compare equal where their paths agree. The alternative is to read only the new
  shape and report every old path result as different, which is simpler in `sarif-canon` (one
  shape, no `taintedFormals` change). The spec assumes compatibility. Whether `taintVertices`
  should be kept at all, now that it is no longer keyed, is part of this: dropping it from the
  writer is also consistent with R12.
- C4. **`CTADL0013` is removed, not kept as an alias.** A consumer that matches on it gets
  `CTADL0006` or `CTADL0007` and a `notApplicable` result. The spec assumes removal (R15).
