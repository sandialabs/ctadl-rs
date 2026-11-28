# Optional labels (kinds): requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines "make labels (kinds) optional in Portcullis, in the search,
and in `diff-query`" into what must be true afterwards and how the code is shaped to make it
true. It must stay consistent with `docs/spec.md`, `docs/query.md` and `docs/portcullis.md`,
each of which it changes (R18). It does not sequence the work.

## Background

A label, also called a kind, is a string a model attaches to a source or a sink. Today every
endpoint has exactly one, and several places depend on that.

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
- **The search.** The search graph, its states and `QueryPath` hold no label. It rides on
  `QueryEndpoint.label: Label` (`ctadl-index/src/facts/query_endpoint.rs:30`), part of the
  derived `Eq`/`Ord`/`Hash` and of `content_cmp`. `reach_projection` runs one search per label
  (`ctadl-ascent/src/query_engine/search.rs:741-779`).
- **SARIF.** A `C0001` path result carries `taintLabels` and `sinkLabels`, a message naming its
  labels, and `taintVertices` keyed by label
  (`ctadl-ascent/src/query_engine/formatter.rs:2490-2519`,
  `ctadl-ascent/src/query_engine/formatter.rs:2559-2564`). A `C0003`/`C0004` result carries
  `taintLabels: [label]` and names the kind in its message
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
| **Unlabelled** | An endpoint whose model gave no `kind`. It has no label, not a default one. |
| **`⊥`** | "No label", as an element beside the kinds when label pairs are formed. |

## Requirements

**Portcullis**

- R1. **`kind` is optional and has no default.** A `source` or `sink` head without `kind` gives
  an unlabelled endpoint. The default `"taint"` does not exist.
- R2. **A given `kind` works as now.** A head with `kind = "K"` gives an endpoint labelled `K`.
  `kind = ""` is an error: an empty string is not a kind.
- R3. **Endpoint identity.** A labelled and an unlabelled endpoint on one port are two
  endpoints, as two endpoints with different kinds are today.
- R4. **Selection.** A bare side of a query selects every endpoint, labelled or not. A side with
  constraints selects an endpoint only when it has a kind and the kind satisfies every
  constraint, so it never selects an unlabelled endpoint. Query syntax does not change.
- R5. **`allocator`'s `kind` is unchanged**, as are the shipped default models.
- R6. **`ctadl init-model`** writes a template that loads, and says `kind` is optional.
- R7. **The JSON format.** `kind` on a source or sink is optional; without it the endpoint is
  unlabelled. The migration to Portcullis writes `kind` exactly when the JSON gives one.

**The search**

- R8. **An endpoint's label is optional** in `EndpointMatch`, `TaintEndpoint` and
  `QueryEndpoint`. Every order over endpoints is total with unlabelled endpoints in it, and
  unlabelled sorts before every kind.
- R9. **The contract holds over unlabelled endpoints.** The four forms, exact absence, the cover
  and determinism of `docs/query.md` hold whether or not any endpoint has a label.
- R10. **Fully labelled runs do not change.** When every head gives a `kind`, the SARIF output
  is the same as before, byte for byte.
- R11. **`reach_projection`** runs one search per kind, and one more for the unlabelled sources
  when there are any.
- R12. **Flowy does not change.** Its `source(L)`, `sink(x, L)` and `errsink(x, L)`, the
  reference evaluator and the parity corpus stay as they are; a Flowy endpoint is labelled.

**SARIF output**

- R13. **Label properties list only kinds given.** A `C0001` path result always has
  `taintLabels` and `sinkLabels`, each a sorted array of distinct strings, empty when no
  endpoint on that end has a kind. A `C0003`/`C0004` result of an unlabelled endpoint has
  `taintLabels: []`.
- R14. **Messages name no absent kind.** With no source kind the `C0001` message is "Taint
  flow"; a `C0003`/`C0004` message of an unlabelled endpoint has no "(kind …)" part.
- R15. **`taintVertices`** has one entry per source kind, as now, and is omitted from a path
  result with no source kind.
- R16. **`CTADL0013.query-side-selects-nothing`** fires as now, including when a side with
  constraints faces only unlabelled endpoints.

**`diff-query`**

- R17. **Nothing is refused for lacking labels.** In every mode, a path result with `taintLabels`
  or `sinkLabels` absent is read as one with that array empty. With `--label-pairs-only`, an
  empty side counts as `⊥`: a path result with source kinds `A` and sink kinds `B` witnesses
  `A' × B'`, where `X' = X` if `X` is not empty and `{⊥}` otherwise. Pairs are compared as a
  set, as now. In the report a `⊥` side is `null` in JSON and `(none)` in text. Exit codes,
  `--limit`, `--json` and the other modes do not otherwise change.

**Proofs, tests, docs**

- R18. **Docs agree.** `docs/portcullis.md` (the `kind` bullet and its default, the queries
  section, the first model), `docs/query.md` (selection, *Reading the output*, *Kinds and label
  pairs* with `⊥`), `docs/spec.md` (§4.3, §4.5, F12, §5), `docs/debugging.md` (*Comparing two
  query outputs*), `docs/deprecated-json-model-generators.md` and the stale default named in
  `ctadl-ascent/src/models/portcullis/ast.rs:190-191` state the behavior above. Stale
  `path:line` citations in the passages touched are corrected.
- R19. **The Verus check passes** with the label-pair theorem restated for R17: the pairs
  computed are exactly `spec_wit` over `A' × B'`, sorted and without repeats, for every input,
  with no refusal case.
- R20. **Tests.** The label checks of the regression suite and the integration tests accept an
  empty array and still reject an absent one, an unsorted one and a repeated label. New tests
  cover: a model with no `kind` reporting its flow under each of the four query forms; a side
  with constraints selecting no unlabelled endpoint; a labelled and an unlabelled source on one
  vertex; `--label-pairs-only` on unlabelled output, where a run with a path and a run with none
  differ. No existing model fixture needs a `kind` added or removed, except those that relied on
  the default `"taint"` being written.

## Design

### D1. Model language (R1-R7)

`HeadKind::Source` and `HeadKind::Sink` hold `label: Option<String>`; `default_label` goes.
`Builder::head_kind` starts from `None` and rejects the empty string. `EndpointMatch.label` is
`Option<facts::Str>`. `Side::selects` takes `Option<&str>` and is
`kinds.is_empty() || kind.is_some_and(|k| kinds.iter().all(|c| c.holds(k)))`; `KindConstraint`
and the canonical query text do not change.

JSON: `json_schema.rs` no longer requires `kind`, the schema file makes it optional, and
`kind_of` in `migrate.rs` returns an `Option`. The migration golden file changes only in the
case that pinned the missing-`kind` error.

### D2. Endpoints and the search (R8-R11)

`TaintEndpoint.label` and `QueryEndpoint.label` are `Option<Label>`. The derived orders and
`content_cmp` compare it in place, `None` first. `resolve` and the CLI pass
`ep.label.as_ref()` to `selects`. The search itself is untouched: it never read a label.

Invariant for R10: with every label `Some`, each comparison, dedup and selection gives the
result it gave on the bare `Label`, so the endpoint order, the tags, the paths and the output
are unchanged.

`reach_projection` keys its start sets by `Option<Label>`; the `None` set is searched first.
The Flowy check (`ctadl-ascent/src/codegen/flowy.rs:132-160`) keeps comparing labels and always
builds `Some`.

Persisted formats: the `taint` table's `endpoint_label` column becomes nullable
(`ctadl-index/src/facts/schema.rs:175-178`), and `ctadl-index-diff`'s `CanonEndpoint` label
becomes optional. No `ctadl index` run writes that table, so `INDEX_FORMAT_VERSION` does not
change. Flowy's persisted requirements do not change, so neither does `IMPORT_FORMAT_VERSION`.

### D3. Formatter (R13-R16)

`distinct_labels` skips unlabelled endpoints. The `C0001` message is built from the kinds when
there are any. `taintVertices` is inserted only when `taint_labels` is not empty, which follows
from its construction, one entry per label. `C0003`/`C0004` build their message and
`taintLabels` from the optional label.

### D4. `diff-query` and `sarif-canon` (R17, R19)

`sarif-canon`: `Props.labels` and `Props.sink_labels` stay `Option<Vec<A>>` for the full and
endpoints-only comparison, where absent and empty remain different values, as the parser reads
them. For label pairs, `LabelRow` holds each side as a bag of `Option<A>`: the driver maps an
absent or empty array to the one-element bag `[None]` and a non-empty one to its labels in
`Some`. `spec_wit` is the product of the two bags over path rows; `spec_lacks_labels` and
`Error::NoLabels` go, and `theorem_label_pairs_diff` loses its refusal branch. The pair order
compares `Option<A>` with `None` first, so the output stays strictly sorted.

`ctadl-query-diff`: `take_label_pairs` no longer fails; `ErrorKind::NoLabels` goes. The report
prints a `None` side as `null` (JSON) or `(none)` (text). The `--label-pairs-only` help says
what an empty side means and no longer mentions refusal.

Code and user-facing text (`--help`, error messages, the model template) never cite requirement
numbers from this spec.

## Concerns

- C1. **What "optional" means, given `kind` can already be left out.** Today a head without
  `kind` gets `"taint"`. Options: (a) no default: the endpoint has no label, and the output
  shows none (R1); (b) keep the default and only stop requiring labels elsewhere (JSON,
  `diff-query`'s refusal). Under (b) the engine and SARIF do not change at all. The spec
  assumes (a), which changes the output of every model that relied on the default: `"taint"`
  no longer appears in `taintLabels`, and `kind = "taint"` in a query no longer selects them.
- C2. **`kind != "K"` and unlabelled endpoints.** R4 says a side with any constraint selects no
  unlabelled endpoint, so `sink(kind != "Log")` skips unlabelled sinks. The other reading, that
  an endpoint with no kind is "not `Log`" and is selected, makes `!=` the complement of `=`.
  The spec assumes R4: it is one rule for all three operators and matches the contract's "has a
  kind that satisfies every constraint".
- C3. **How SARIF spells "no label".** R13 uses empty arrays, and R15 omits `taintVertices`
  when there is no source kind, which drops the vertices at the primary location for unlabelled
  flows. Alternatives: omit `taintLabels`/`sinkLabels` when empty; or give `taintVertices` an
  entry under a reserved key. Empty arrays cannot say that an end has both labelled and
  unlabelled endpoints. The spec assumes R13 and R15.
- C4. **Label pairs without labels.** With no `⊥`, two unlabelled outputs would always compare
  equal under `--label-pairs-only`, even when one found a path and the other none, which hides
  a difference. R17 adds `⊥` so the pair `(⊥, ⊥)` is witnessed exactly when a path exists. It
  also reads an absent property as empty, so files from before labels existed are accepted
  where they were refused. The alternative is to keep refusing absent properties and accept
  only empty arrays. The spec assumes R17.
