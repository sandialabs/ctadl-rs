# Optional labels (kinds): requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines "make labels (kinds) optional in Portcullis, in the search,
and in `diff-query`", with labels incidental to what a query does, into what must be true
afterwards and how the code is shaped to make it true. It must stay consistent with
`docs/spec.md`, `docs/query.md` and `docs/portcullis.md`, each of which it changes (R18). It
does not sequence the work.

## Background

A label, also called a kind, is a string a model attaches to a source or a sink. Today every
endpoint has exactly one, the label is part of what an endpoint is, and several places depend
on that.

- **Portcullis heads.** `source(P, kind = "K")` and `sink(P, kind = "K")`. `kind` may be left
  out, but the head still gets a label: the default `"taint"`
  (`ctadl-ascent/src/models/portcullis/parse.rs:813-823`,
  `ctadl-ascent/src/models/portcullis/parse.rs:1298-1305`). The head carries `label: String`
  (`ctadl-ascent/src/models/portcullis/ast.rs:185-199`), copied to `EndpointMatch.label`
  (`ctadl-ascent/src/models/matches.rs:174-175`).
- **The JSON format** requires `kind` on a source or sink
  (`ctadl-ascent/src/models/json_schema.rs:498-501`).
- **Portcullis queries.** A side selects by kind with `Side::selects(&str)` and
  `KindConstraint` (`ctadl-ascent/src/models/portcullis/ast.rs:106-172`), called from `resolve`
  (`ctadl-ascent/src/query_engine/answer.rs:118-167`) and from the CLI for
  `CTADL0013.query-side-selects-nothing` (`ctadl-ascent/src/cli/mod.rs:1130-1138`).
- **Endpoints.** `QueryEndpoint.label: Label` (`ctadl-index/src/facts/query_endpoint.rs:30`) is
  part of the derived `Eq`/`Ord`/`Hash` and of `content_cmp`, so two heads on one port with
  different kinds are two endpoints. Each is built from one match
  (`ctadl-ascent/src/query_engine/endpoints.rs:119-246`).
- **The search.** The search graph, its states and `QueryPath` hold no label. The label decides
  only which endpoint tags a path's `taint` rows
  (`ctadl-ascent/src/query_engine/search.rs:648-667`). `reach_projection`, which only tests
  call, runs one search per label (`ctadl-ascent/src/query_engine/search.rs:741-779`).
- **SARIF.** A `C0001` path result carries `taintLabels` and `sinkLabels`, a message naming its
  labels, and `taintVertices`, an object keyed by label whose entries all hold the same set
  (`ctadl-ascent/src/query_engine/formatter.rs:2490-2519`,
  `ctadl-ascent/src/query_engine/formatter.rs:2559-2564`). There is one `C0003`/`C0004` result
  per endpoint, so per kind, with `taintLabels: [label]` and the kind in its message
  (`ctadl-ascent/src/query_engine/formatter.rs:2782-2822`). The test suites check that both
  arrays of a path result are non-empty (`xtask/src/assertions.rs:253-300`,
  `ctadl-ascent/tests/integration/common.rs:204-291`).
- **`diff-query`.** `--label-pairs-only` (`ctadl-ascent/src/main.rs:187-195`,
  `ctadl-query-diff/src/driver.rs:20-35`) refuses a file with a path result that lacks
  `taintLabels` or `sinkLabels`. The proved core defines the witnessed pairs and the refusal in
  `spec_wit` and `spec_lacks_labels` (`sarif-canon/src/label_pairs.rs:67-82`).

Three other things use the same words and are not labels in this sense. They do not change: the
`kind` attribute of `allocator(F)`, a rule's numeric label in a model file's report, and the
target, class and string labels of the IR semantics (`ctadl-ir/src/semantics/mod.rs:60-71`).

## Terms

| Term | Meaning |
| --- | --- |
| **Endpoint** | A source or a sink: a port with its direction, its call site if anchored at one, and, for a source, whether it saturates. Its kinds are not part of what it is. |
| **Kinds of an endpoint** | The set of `kind`s the heads that matched the endpoint gave. It may be empty. |
| **Unlabelled** | An endpoint whose set of kinds is empty. |
| **`⊥`** | "No label", as an element beside the kinds when label pairs are formed. |

## Requirements

**Portcullis**

- R1. **`kind` is optional and has no default.** A `source` or `sink` head without `kind`
  contributes no kind to the endpoints it matches. The default `"taint"` does not exist, so a
  model that relied on it no longer shows `"taint"` in its output, and `kind = "taint"` in a
  query no longer selects its endpoints.
- R2. **A given `kind` still annotates.** A head with `kind = "K"` adds `K` to the kinds of each
  endpoint it matches.
- R3. **Kinds do not make endpoints.** Heads that match one port, with any kinds or none, give
  one endpoint carrying the union of their kinds. The model check's per-rule counts still count
  each rule's matches. `CTADL0100`'s `sourcesMatched` and `sinksMatched` in a query run count
  endpoints, as now, so they equal the number of `C0003` and `C0004` results and are lower than
  before where a port had several kinds.
- R4. **Selection.** A bare side of a query selects every endpoint. A side with constraints
  selects an endpoint when one of its kinds satisfies every constraint, so it never selects an
  unlabelled endpoint. This holds for `!=` too: an unlabelled endpoint is selected by neither
  `kind = "K"` nor `kind != "K"`. Query syntax does not change.
- R5. **`allocator`'s `kind` is unchanged**, as are the shipped default models.
- R6. **`ctadl init-model`** writes a template that loads and has no `kind` and no text about
  kinds.
- R7. **The JSON format.** `kind` on a source or sink is optional. The migration to Portcullis
  writes `kind` exactly when the JSON gives one.

**The search**

- R8. **An endpoint's kinds are a set, outside its identity.** No equality, hash or order that
  decides whether two endpoints are the same, or which comes first, reads a kind.
- R9. **The contract holds without labels.** The four forms, exact absence, the cover and
  determinism of `docs/query.md` hold whether or not any endpoint has a kind.
- R10. **Paths do not change.** For the same models and query, a run reports the same set of
  paths as before: the same sources, sinks and steps. A query that selected the default
  `"taint"` is the exception (R1).
- R11. **`reach_projection` does not partition by label.** It reports what each source reaches,
  one search per source.
- R12. **Flowy does not change.** Its `source(L)`, `sink(x, L)` and `errsink(x, L)` keep their
  meaning, and the reference evaluator and the parity corpus stay as they are.

**SARIF output**

- R13. **Label properties list the kinds given.** A `C0001` path result always has `taintLabels`
  and `sinkLabels`, each a sorted array of distinct strings, empty when that end has no kind.
  There is one `C0003`/`C0004` result per endpoint, whose `taintLabels` is its kinds, possibly
  empty.
- R14. **Messages name no kind.** The `C0001` message and the `C0003`/`C0004` messages are the
  same text whether or not the endpoints have kinds.
- R15. **`taintVertices` is an array**: the sorted, distinct vertices at the primary location of
  a `C0001` path result. It is no longer keyed by label, and every path result that has it
  today still has it.
- R16. **`CTADL0013.query-side-selects-nothing`** fires as now, including when a side with
  constraints faces only unlabelled endpoints.

**`diff-query`**

- R17. **Nothing is refused for lacking labels.** With `--label-pairs-only`, an absent
  `taintLabels` or `sinkLabels` is read as empty, and an empty side counts as `⊥`: a path
  result with source kinds `A` and sink kinds `B` witnesses `A' × B'`, where `X' = X` if `X` is
  not empty and `{⊥}` otherwise. Pairs are compared as a set, as now. In the report a pair is
  printed as now, as `{"taintLabel":…,"sinkLabel":…}` in both the text and the JSON form, and a
  `⊥` side is `null`. `taintVertices` is read in both shapes, the array and
  the older object, and compared as its set of vertices, in every mode that compares it. Exit
  codes, `--limit`, `--json` and the modes themselves do not otherwise change.

**Proofs, tests, docs**

- R18. **Docs put connections first and kinds last.**
  - `README.md`, the first model of `docs/portcullis.md` and its queries section show sources,
    sinks and queries with no `kind`. `kind` is introduced afterwards, as an optional
    annotation a query can select by.
  - `docs/query.md` states the contract without kinds, then selection by kind, then label
    pairs with `⊥`. *Reading the output* describes R13-R15.
  - `docs/spec.md` (the Query term, F9, F12, §4.3, §4.5, §5), `docs/debugging.md` (*Comparing
    two query outputs*, and the DuckDB example that selects `endpoint_label`) and
    `docs/deprecated-json-model-generators.md` state the behavior above.
  - The stale default named in `ctadl-ascent/src/models/portcullis/ast.rs:190-191` and stale
    `path:line` citations in the passages touched are corrected.
- R19. **The Verus check passes** with the label-pair theorem restated for R17: the pairs
  computed are exactly `spec_wit` over `A' × B'`, sorted and without repeats, for every input,
  with no refusal case. The canonical-form theorems hold with `taintVertices` as a bag of
  vertices; the parser, outside the proof, gives it a list without repeats.
- R20. **Tests.**
  - The label checks of the regression suite and the integration tests accept an empty array
    and still reject an absent one, an unsorted one and a repeated label.
  - New tests cover: a model with no `kind` reporting its flow under each of the four query
    forms; a side with constraints selecting no unlabelled endpoint; two heads on one port, one
    with a kind and one without, giving one source and one `C0003` result;
    `--label-pairs-only` on unlabelled output, where a run with a path and a run with none
    differ; and an older file's keyed `taintVertices` comparing equal to the array with the
    same vertices.
  - No model fixture needs a `kind` added or removed, except those that relied on the default
    `"taint"` being written.

## Design

### D1. Model language (R1-R7)

`HeadKind::Source` and `HeadKind::Sink` hold `label: Option<String>`; `default_label` goes and
`Builder::head_kind` starts from `None`. `EndpointMatch.label` is `Option<facts::Str>`: a match
is still one head's match, so it carries at most one kind, and match counts are unchanged.

`Side::selects` takes an endpoint's kinds and is
`self.kinds.is_empty() || kinds.iter().any(|k| self.kinds.iter().all(|c| c.holds(k)))`.
`KindConstraint` and the canonical query text do not change.

JSON: `json_schema.rs` no longer requires `kind`, the schema file makes it optional, and
`kind_of` in `migrate.rs` returns an `Option`, and a head with no attribute is written with no
trailing comma, `source(F::return)`.

The migration golden file is a frozen record of the retired JSON matcher, which required
`kind`. Its one case of a source with no `kind`, `model_source_without_kind`, is deleted with
its entry, by hand; a migration unit test checks instead that such a source migrates to a head
with no `kind` and loads. No other entry changes: the golden records rule matches, which the
merge of D2 does not touch.

### D2. Endpoints and the search (R3, R8-R11)

`QueryEndpoint` and `TaintEndpoint` replace `label: Label` with `labels: Vec<Label>`, sorted
and distinct. The type's `Eq`, `Ord`, `Hash` and `content_cmp` are over the other fields only;
they are written by hand where they are derived today.

`build_query_endpoints` (`ctadl-ascent/src/query_engine/endpoints.rs:119-246`) builds endpoints
from matches as now. A run's whole endpoint list is then merged: endpoints equal under the new
identity become one, with the union of their kinds. The merge is one function, called wherever
a run's list is completed: in `ctadl query`, over Flowy and model endpoints together
(`ctadl-ascent/src/cli/mod.rs:1063-1092`), and at the Flowy sites that build a list without
`build_query_endpoints` (`ctadl-ascent/src/codegen/flowy.rs:348-359`,
`ctadl-ascent/src/codegen/flowy.rs:479-486`). Invariant: after it, no two endpoints of a run
are equal, so every later dedup that today separates endpoints by label is a no-op on kinds and
never drops one.

`resolve` and the CLI pass `&ep.labels` to `selects`. The search itself is untouched: it never
read a label.

Invariant for R10: start nodes, sink vertices and their orders (`node_cmp`,
`index_vertex_cmp`) never read a label, and under a query without constraints the merged
endpoints give the same nodes and vertices as the unmerged ones. Under a query with
constraints, an endpoint is selected exactly when one of the endpoints merged into it was. So
the search's inputs, and its paths, are the same.

`reach_projection` runs one search per distinct source start node, in `node_cmp` order, each to
its end with every sink as a target, and tags each reached row with that source's endpoint. The
Flowy check (`ctadl-ascent/src/codegen/flowy.rs:132-160`) tests `labels.contains` where it
tested equality, and `engine_observable` unions the per-source rows by the kinds of the source
they are tagged with. A Flowy declaration always has its one kind; a merged Flowy endpoint
has the kinds of every declaration on its vertex, as `sink(z, Hit)` and `errsink(z, Extra)`
give one sink with both. The check counts a path by the kinds on its other end, so it reads the
same.

Persisted formats: the `taint` table's `endpoint_label` column becomes `endpoint_labels`
(`ctadl-index/src/facts/schema.rs:175-178`), a text column holding the kinds as a JSON array of
strings in content order, `[]` when there is none. It is one string and not a list column
because the Parquet layer has no list columns and no run of `ctadl` writes the table.
`ctadl-index-diff`'s `CanonEndpoint` holds the same text, interned, so it stays `Copy` and two
endpoints have equal text exactly when they have the same set of kinds. No `ctadl index` run writes that table, so
`INDEX_FORMAT_VERSION` does not change. Flowy's persisted requirements do not change, so
neither does `IMPORT_FORMAT_VERSION`.

### D3. Formatter (R13-R16)

`distinct_labels` flattens the kinds of the endpoints on an end. The `C0001` message is a fixed
text. `taintVertices` is written from the `at_location` set directly. `C0003`/`C0004` have one
result per merged endpoint, a message that ends after the owner, and `taintLabels` from the
endpoint's kinds.

What changes in the output of a fully labelled model: the three messages, the shape of
`taintVertices`, and, where a port had several kinds, one `C0003`/`C0004` result and the
matched counts of `CTADL0100`. Nothing else.

### D4. `diff-query` and `sarif-canon` (R17, R19)

`sarif-canon`: `Props.vertices` becomes a bag of atoms. `Props.labels` and `Props.sink_labels`
stay `Option<Vec<A>>`, and `Keyed` stays for `taintedFormals`, which only older files hold. For
label pairs, `LabelRow` holds each side as a bag of `Option<A>`: the driver maps an absent or
empty array to the one-element bag `[None]` and a non-empty one to its labels in `Some`.
`spec_wit` is the product of the two bags over path rows; `spec_lacks_labels` and
`Error::NoLabels` go, and `theorem_label_pairs_diff` loses its refusal branch. The pair order
compares `Option<A>` with `None` first, so the output stays strictly sorted.

`ctadl-query-diff`: the parser reads `taintVertices` as an array of vertices or, for an older
file, as an object whose values it concatenates. In both shapes it sorts the list and drops
repeats, since an older file holds the same vertices under each of its labels; that is what
makes the comparison one of sets, and the proved core compares the list it is given as a bag.
`take_label_pairs` no longer fails, and `ErrorKind::NoLabels` goes. A pair is rendered once, as
JSON text, for both forms of the report, so a `None` side prints as `null` in both. The
`--label-pairs-only` help says what an empty side means and no longer mentions
refusal.

In the full and endpoints-only comparison, labels are compared as now, and an absent label
array still differs from an empty one. So a file written before this change and one written
after differ on a path result only if their paths or kinds differ, and on `C0003`/`C0004`
results where a port had several kinds.

Code and user-facing text (`--help`, error messages, the model template) never cite requirement
numbers from this spec.

## Concerns

None open. Decided: no default label; kinds are a set on an endpoint and not part of its
identity; a side with constraints never selects an unlabelled endpoint; `taintVertices` is a
plain array; and under `--label-pairs-only` an empty or absent side counts as `⊥` and no file is
refused.
