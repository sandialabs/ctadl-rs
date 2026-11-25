# Explicit queries in Portcullis: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines it into what must be true of `ctadl query`, the model
language, the SARIF and the tests, and how the code is shaped to get there. It must stay
consistent with `docs/spec.md`, and it changes what §4.3, §4.5, F12 and §5 of that document
say (R31). It does not sequence the work.

## Background

- **The search.** `taint_search` runs one breadth-first search per source kind, from every
  source of the kind as one start set, with every sink of any kind as a target
  (`ctadl-ascent/src/query_engine/search.rs:637-656`, `search.rs:692-713`). It never stops
  early. It keeps one path per sink vertex per search (`search.rs:755-784`).
- **The pairing.** The formatter does not report those paths. It searches again, once per
  (source vertex, sink vertex) pair, over the union of their edges, and reports one `C0001`
  result per distinct node sequence
  (`ctadl-ascent/src/query_engine/formatter.rs:2625-2682`). A result credits every source
  on its first vertex and every sink on its last (`formatter.rs:3204`).
- **So today's output** is close to `each source -> each sink` per kind over the paths the
  search kept. With one source kind and one sink kind it is `source -> each sink`.
- **Other outputs read everything the search reaches.** `C0002` and `C0007` are projections
  of every reached call-argument state (`search.rs:608-630`), and a `C0001` result's
  `taintVertices` lists every tainted vertex at its primary span (`formatter.rs:3216-3226`).
  The search runs in every profile (`ctadl-ascent/src/cli/mod.rs:1148`); the profile only
  chooses what the formatter writes (`formatter.rs:1034-1061`).
- **Dropped paths.** A path with no SARIF location, or no surviving code flow, is not
  reported (`formatter.rs:3205-3212`, `formatter.rs:3302-3306`). If every path is dropped
  the run writes the `open` result, which says no flow was found (`formatter.rs:1924-1933`).
- **The language.** A statement is a list of heads and an optional body
  (`ctadl-ascent/src/models/portcullis/parse.rs:169-172`). Head names are a fixed list
  (`parse.rs:184-190`), a head attribute takes `= literal` only, and `->` joins two ports
  (`parse.rs:203-218`). `Phase::wants` picks the heads a phase keeps
  (`ctadl-ascent/src/models/portcullis/emit.rs:155-173`).
- **What `ctadl query` loads.** Only the `--models` files (`cli/mod.rs:1017-1021`). The
  built-in defaults are propagation-only and are loaded by `ctadl index` alone. A Flowy
  import brings its own sources and sinks, with no model file (`cli/mod.rs:1062-1070`).
- **`diff-query`** finds path results by the exact rule id `C0001.tainted-path`
  (`ctadl-query-diff/src/driver.rs:19`) and reads eight named result properties
  (`ctadl-query-diff/src/parse.rs:338`). Any other property is ignored.

## Terms

| Term | Meaning |
|---|---|
| **Side** | One end of a query: a quantifier, a relation name, and an optional selection by `kind`. |
| **Selected** | A matched source or sink endpoint is selected by a side when its kind satisfies every `kind` constraint of the side. A bare side selects every matched endpoint of its direction. |
| **A source** | A search start: a vertex together with whether the source on it is saturating. Selected endpoints with the same vertex and the same saturating flag are one source. (C1) |
| **A sink** | A vertex. Selected sink endpoints on one vertex are one sink. |
| **`S`, `T`** | The sources and the sinks a query's two sides select. |
| **Path** | A valid taint path of the index: it starts at a source, with that source's saturating flag, and ends at a sink vertex. |
| **Answer** | The set of paths reported for one query. |
| **Credited** | A result is credited to each query whose answer holds its path. |
| **Reach projection** | What `C0002` and `C0007` report: everything any matched source reaches. |

## Requirements

### The statement

- R1. **Syntax.** A model file may hold statements of the form
  `query(<side> -> <side>);` and `query(<side> -> <side>, name = "<string>");`, where a
  side is `[each | any] <relation> [ ( <kind constraint>, … ) ]`. All five examples of
  `intent.md` load.
- R2. **Quantifier.** `each` and `any` are the quantifiers. A side with none is `any`.
- R3. **Relations.** The left side names `source` and the right side names `sink`. Any other
  name on either side is a load-time error that names the side.
- R4. **Selection.** A side's constraints are on `kind` only, with `=`, `!=` and
  `in { … }` over string literals. Several constraints on a side must all hold. Any other
  attribute, operator, variable or `_` is a load-time error.
- R5. **Shape errors.** A `query` with a body (`:-`), with an anchor (`F::query`), sharing a
  statement with another head, with an attribute other than `name`, or with `name` not a
  string, is a load-time error. Errors carry a span and are rendered like the language's
  other errors.
- R6. **No new reserved words for rules.** `each`, `any`, `query` and `name` keep whatever
  meaning they have elsewhere in a file. Every model file that loads today loads unchanged
  and means the same.
- R7. **JSON models.** The JSON format has no way to write a query. A JSON file contributes
  no query.

### What is reported

- R8. **Real paths.** Every reported `C0001` path result is a path from a source in `S` to
  a sink in `T` of some query it is credited to.
- R9. **The four forms.** For a query with sides `S` and `T`:
  - `any S -> any T`: the answer is one path if some source in `S` reaches some sink in
    `T`, and empty otherwise.
  - `each S -> any T`: the answer holds exactly one path from each source in `S` that
    reaches a sink in `T`, and nothing else.
  - `any S -> each T`: the answer holds exactly one path to each sink in `T` that a source
    in `S` reaches, and nothing else.
  - `each S -> each T`: the answer holds exactly one path for each source in `S` and sink
    in `T` with a path between them, and nothing else.
- R10. **No more than asked.** The `C0001` path results of a run are exactly the union of
  its queries' answers. Nothing else adds a path result.
- R11. **Absence is exact about the index.** Where R9 gives no path, the index has none.
  The known exceptions are the ones `docs/query.md` lists as deviations after this work
  (R28).
- R12. **Choice of path.** Which path answers a query is not promised. For a fixed build,
  index, models and options the SARIF is the same every time.
- R13. **Several queries.** Every query of every loaded file is answered. A path in the
  answers of several queries is one result, credited to all of them.
- R14. **The default.** When no loaded model file holds a `query`, the run behaves exactly
  as if `query(source -> sink);` had been written. When any loaded file holds one, the
  default does not run.
- R15. **What a bare side covers.** `source` and `sink` cover every matched endpoint of the
  run, whichever file declared it, including the endpoints a Flowy import brings. A file
  that holds only queries is a valid model file.
- R16. **Kinds are selectors.** A `kind` affects which paths are reported only through a
  query that selects by it. `kind`, `taintLabels` and `sinkLabels` stay, with their
  defaults.
- R17. **Labels on a result.** `taintLabels` holds the kinds of the source endpoints that
  are the result's source (same vertex, same saturating flag), selected or not.
  `sinkLabels` holds the kinds of every sink endpoint on its last vertex. A source that
  shares only the vertex is not credited.

### Phases and commands

- R18. **`ctadl query` reads queries.** `ctadl go` reads them in its query step.
- R19. **`ctadl index` ignores queries.** A query changes nothing an index holds. `ctadl
  index` counts a query among the statements it ignores, and its message names `query`
  statements truthfully.
- R20. **Queries are not rules.** A query is never reported as a rule that matched nothing,
  never numbered as a rule, and does not change the rule numbers diagnostics use.
- R21. **Model check.** `ctadl query` without an index checks `query` statements with the
  rest of the file and reports their errors as it reports a malformed rule (`CTADL0012`).
- R22. **CLI.** `ctadl query`, `ctadl go` and `ctadl index` gain no flag and lose none.
- R23. **Profiles.** The `machine` profile still reports no paths and says so as today. It
  answers no query.

### The SARIF

- R24. **Credit.** Every `C0001` path result names the queries it is credited to. Its
  `ruleId` stays `C0001.tainted-path`. (C5)
- R25. **The run records its queries.** The run lists each query answered: its name, its
  text in a canonical form, and the number of path results credited to it. The default
  query is listed like a written one. (C6)
- R26. **A vacuous query is visible.** A query whose side selects no matched endpoint
  raises a notification that names the query and the side. The run-wide `open` and
  `notApplicable` results, `CTADL0100` and the exit status keep their present rules, read
  over all matched endpoints and all path results.
- R27. **No flow turned into "no flow" by formatting.** A path in an answer is reported
  even when no location resolves for it. (C4)
- R28. **Other rules.** `C0003` and `C0004` report every matched endpoint, as today.
  `C0002` and `C0007` report the reach projection, and do not depend on the queries. (C3)

### Around the query

- R29. **`diff-query`.** The full comparison reads the query credit of a path result and
  the run's query list, so two files that differ only there are `DIFFERENT`.
  `--label-pairs-only` and `--endpoints-only` compare what they compare today. (C8)
- R30. **`docs/query.md`** states the contract as the four forms of R9 with R8, R10, R11
  and R12, in its set notation. `Live`, `Wit(R)` and refinement by splitting labels remain
  only as the account of one `any -> any` query per pair of kinds. Its sections on what the
  engine does beyond the contract and on deviations describe the engine as built after
  this work.
- R31. **Other documents.**
  - `docs/portcullis.md` documents `query`, the default, several queries, the cover (`each
    source -> sink` with `source -> each sink`) and the phase. It no longer says that a
    flow from any source to any sink is reported (`docs/portcullis.md:45`, `:392`, `:845`).
  - `docs/spec.md` §4.3 (`docs/spec.md:207`), §4.5, F12 and §5 say what is true after this
    work.
  - `docs/debugging.md` (witness choice, *Comparing two query outputs*),
    `docs/deprecated-json-model-generators.md:1048`, `README.md`, `nightly/README.md` and
    the `ctadl init-model` template (`ctadl-ascent/src/main.rs:985`) make no claim this
    work makes false. The template shows a `query` statement.
  - `goal.md` is removed.
- R32. **Editor grammars.** The tree-sitter grammar
  (`ctadl-ascent/tree-sitter-portcullis/grammar.js`) and the Zed extension parse and
  highlight `query`.
- R33. **Tests state their query.** Every test that depends on how many path results there
  are, or on which sinks or sources have one, runs under a written query that promises
  what it asserts. This covers the Flowy fixtures, the integration tests, the generated CIL
  models and the nightly cases. No test relies on the engine reporting more than a query
  asks.
- R34. **Tests of the contract.** For each of the four forms, with and without `kind`
  selection, tests check R8, R9 and R10 against an independent account of which sources
  reach which sinks. Tests cover the default, several queries with a shared path, and each
  load-time error of R3 to R5.
- R35. **Reference parity is unchanged.** `tests/integration/reference_parity.rs` compares
  the same observable, per-sink reachability, and passes without a change to its corpus.
- R36. **No requirement numbers in the product.** Code, messages, help text and the
  documents of `docs/` do not cite this spec's numbers.

## Design

### D1. Syntax and AST

Satisfies R1 to R7 and R20.

- A query is its own statement, not a head. The grammar's `program` becomes a list of
  statements, each a rule (`parse.rs:169-172`) or a query. `query` is tried first, as the
  word `query` followed by `(`, so it cannot be mistaken for an identifier that starts
  with it. It is not added to `out_rel` (`parse.rs:184-190`): its argument is not a
  `head_arg`.
- The side grammar is `(("each" / "any") !name_char)? lname ("(" constraints ")")?`. The
  relation is parsed as any lowercase name and checked afterwards, which is the room the
  intent asks for. Constraints reuse the body's `attr_op` and `rhs` rules.
- To give R5's errors instead of a bare syntax error, the grammar accepts a wider shape
  (an optional anchor, further heads, a body) and the builder rejects it with a message.
- AST, beside `Program.rules` (`ctadl-ascent/src/models/portcullis/ast.rs:41-45`):

  ```rust
  pub struct Program { pub rules: Vec<Rule>, pub queries: Vec<Query> }
  pub struct Query { pub name: Option<String>, pub source: Side, pub sink: Side, pub span: Span }
  pub struct Side { pub each: bool, pub kinds: Vec<KindConstraint>, pub span: Span }
  pub enum KindConstraint { Eq(String), Ne(String), In(Vec<String>) }
  ```

- `Rule.index` stays the position among rules. `plans` and the JSON origin table stay
  parallel to `rules`. `HeadKind`, `Phase::wants`, `RuleEmitter` and the matcher do not
  learn about queries, so no exhaustive match changes.
- `Query::canonical_text()` renders a query in one fixed spelling: `any` left out,
  constraints in written order, set members sorted, no `name`. It is the text of R25.

### D2. From files to the query list

Satisfies R13 to R15, R18, R19, R21.

- `PortcullisModelSet` gains `queries()`, every query of every file in file order then
  statement order. `cli::query` builds the run's `Vec<QuerySpec>` from it after `scan`
  (`cli/mod.rs:1017`); if it is empty, the list is the one default query. `QuerySpec` is
  the name, the canonical text, and the two sides.
- `QueryFacts` carries the list to the engine beside `endpoints`.
- `ctadl index` reads `queries().count()` only, to add to its ignored count.
  `phase_warning` (`ctadl-ascent/src/models/portcullis/mod.rs:780-795`) words the index
  message to cover `query` statements.
- The model check reports builder errors for queries through the path it uses for rules.
  A query has no generator state and no match count.
- The endpoint digest is unchanged: the files with a `source` or `sink` head, hashed whole
  (`mod.rs:469-483`, `cli/mod.rs:894-910`). (C9)

### D3. Resolving a query

Satisfies R15 to R17.

- Selection runs on `QueryEndpoint.label` after endpoints are built, so it covers model
  and Flowy endpoints alike.
- `S` is the set of distinct start nodes `(infunc, vertex, level)` of the selected source
  endpoints, `level` from `saturating` as today (`search.rs:699-704`). Each start node
  keeps the list of all source endpoints on it, not only the first, for R17.
- `T` is the set of distinct vertices of the selected sink endpoints. A state is a target
  when its vertex is in `T`, whatever its level, scope or call/return annotation
  (`search.rs:711-713`).

### D4. Answering a query

Satisfies R8 to R12.

A new function in `query_engine` takes the search graph and one resolved query and returns
its answer as explicit paths. It builds on `find_annotated_paths_from_set`
(`ctadl-ir/src/graph/mod.rs:317`), which gains two things: a stop condition, and an option
to record every explored transition between states, not only the one that first reached
each state (`mod.rs:364-366` drops the others today).

| Form | Exploration | Paths |
|---|---|---|
| `any -> any` | from all of `S`; stops at the first target | the parent chain of that target |
| `any -> each` | from all of `S`; stops when every vertex of `T` has a target or nothing is left | the parent chain of the first target per vertex |
| `each -> any` | from all of `S`, to the end, recording every transition | one backward breadth-first pass over the recorded transitions from all targets gives each state its next hop toward a target; each start state that has one yields a path |
| `each -> each` | as `each -> any` | one backward pass per reached vertex of `T`; each start state it reaches yields a path to that vertex |

Invariants:

- A recorded transition is a transition the forward search made, between two (node,
  annotation) states. Every start state has the start annotation. So any walk over
  recorded transitions from a start state is a valid path, and a state reaches a target in
  the recorded graph exactly when it does in the index.
- A path's source is its start state's start node, so R17 credits exactly the endpoints
  the path is real for.
- An answer never holds two paths for the same unit of its form: the same query, the same
  source for `each -> any`, the same sink for `any -> each`, the same pair for
  `each -> each`.
- Order is fixed: queries in list order, starts in endpoint content order, adjacency in
  content order, queues first-in first-out.

Cost, for `V` states and `E` transitions reached from `S`: `any -> any` and `any -> each`
are `O(E)` time and `O(V)` memory, less when they stop early. `each -> any` is `O(E)` time
and `O(E)` memory. `each -> each` is `O(|T| · E)` time and its output is up to `|S| · |T|`
paths. (C2)

Queries may share an exploration when they have the same `S`; nothing requires it.

### D5. The engine's result

Satisfies R10, R13, R28.

- `QueryResult` (`ctadl-ascent/src/query_engine/mod.rs:54-77`) gains `paths`: each path is
  its start node, its sink vertex, its sequence of (edge, vertex) steps, and the set of
  queries it is credited to. Paths are deduplicated across queries by start node and step
  sequence, and sorted by content.
- `taint_edge` becomes the union of the edges of `paths`. It remains what
  `--dump-taint-graph` draws.
- The reach projection is today's per-kind exploration without its path reporting
  (`search.rs:692-744`). It produces `tainted_insn` and `absorbing_functions`, and the
  rows the Flowy checks and `engine_observable` read
  (`ctadl-ascent/src/codegen/flowy.rs:484`). `cli::query` computes it only when the profile
  writes `C0002` or `C0007`; tests call it directly. (C3)
- Queries are answered only when the profile reports paths (`formatter.rs:1034-1039`).

### D6. The formatter

Satisfies R10, R17, R24 to R28.

- One `C0001` path result per entry of `paths`, in their order. The pairing loop and its
  second search go (`formatter.rs:2608-2682`), with `find_endpoint_paths`
  (`formatter.rs:1637`) and its use in the Flowy check (`flowy.rs:205-213`), which reads
  `paths` instead.
- The code flow is built from the path's own steps. The primary location is the location
  of the last step that resolves, which is the sink's when it has one.
- When no step resolves, the result is still written: no `codeFlows`, and for `locations`
  the logical location of the sink's function. `CTADL0103` counts these and its text says
  the paths were reported without a code flow. `PathStats.reported` counts them, so the
  `open` result can no longer contradict a found path. (C4)
- Result properties: `queries`, the sorted names of the credited queries, beside
  `taintLabels`, `sinkLabels`, `sourceFunctions` and `sinkFunctions`. `taintVertices` on a
  `C0001` result lists the vertices of the path at the primary location, since the reach
  projection may not have run. (C3)
- Run properties gain `queries`: an array of `{ "name", "text", "results" }` in list
  order. A query's name is its `name` attribute, or its canonical text when it has none.
  (C6)
- A new notification, level `warning`, per query side that selects nothing, with the
  query's name and the side as properties, and a descriptor beside the others.

### D7. `diff-query`

Satisfies R29.

- `ENDPOINTS_RULE` still matches, because the rule id does not change.
- The parser reads `queries` on a result into the canonical result, as it reads
  `sinkLabels`, and the run's `queries` list into a row compared like notifications and
  invocation status. This changes the Verus-proved canonical form of `sarif-canon` the way
  adding `sinkLabels` did.
- `--label-pairs-only` keeps its definition. Its documentation says it is a check of the
  contract only for runs whose queries are one `any -> any` per pair of kinds; under other
  queries two correct outputs may differ in it.

### D8. Tests

Satisfies R33 to R35.

- Integration tests reach `ctadl query` through one helper
  (`ctadl-ascent/tests/integration/common.rs:121`). A test that needs more than the default
  passes a model file holding its query; R15 makes that work for JSON models and Flowy
  imports too.
- The Flowy check counts paths per endpoint (`flowy.rs:262-276`). It runs under a stated
  query, `each source -> each sink`, the nearest to what it checks today; its presence and
  absence checks read the reach projection or `paths` as each does now.
- The CIL case generator writes the query once (`xtask/src/cil/cases.rs:64`). Each nightly
  case's model states its query, or the harness adds one shared query file.
- The contract tests compute, for a fixture, which sources reach which sinks by answering
  `each -> each` and checking it against per-source reach from the reach projection, then
  check every other form against that table.

## Concerns

- C1. **What one source is.** `each source` counts sources (intent, open 1). A model port
  fans out to a vertex per call site, and a saturating and a plain source can share a
  vertex and reach different sinks. Options: (a) vertex plus saturating flag, the finest
  unit with its own reachability; (b) vertex, which mixes the two and keeps today's wrong
  credit; (c) the model's port or function, coarser, which the engine cannot recover today
  because an endpoint does not record the rule it came from. The spec assumes (a), which
  also removes the label-credit deviation of `docs/query.md`. Under it `each source` on a
  function-anchored source means each call site.
- C2. **Cost of the `each source` forms, and limits.** (Intent, open 7.) The forward search
  cannot answer `each source -> any sink`: a source whose flow joins states first reached
  from another gets no path. Options: (a) record every explored transition and walk back
  from the targets, `O(E)` time but `O(E)` memory where today is `O(V)`; (b) one forward
  search per source, `O(|S| · E)` time and `O(V)` memory; (c) a backward search over the
  program, which needs reverse indexes that do not exist and has no bounded preimage for
  saturating reads. `each -> each` is `O(|T| · E)` with quadratic output under any of them.
  The spec assumes (a), and no limit on any form: a model that writes `each -> each` asks
  for it, and can narrow it by kind. The risk is memory on firmware-sized indexes.
- C3. **`C0002`, `C0007` and `taintVertices`.** (Intent, open 6.) They read everything the
  search reaches, so they cannot come from a search that stops at one path. Options: (a)
  they stay the reach of every matched source, independent of the queries, computed only
  in the profiles that write them (`machine`, `debug`, `agent`), so only `human` gets the
  early exit; (b) they follow the queries' selected sources; (c) they are dropped from the
  profiles that report paths. The spec assumes (a), and that `taintVertices` on a path
  result narrows to the path's own vertices at its primary location.
- C4. **A path with no location.** (Intent, open 2.) Options: (a) report the result with
  no code flow and a logical location; (b) have the search pick another path, which needs
  source info in the search and may find none; (c) keep dropping, which breaks R11. The
  spec assumes (a). SARIF allows it; `diff-query` and SARIF viewers must accept a path
  result with no `codeFlows`.
- C5. **How the query name reaches SARIF.** (Intent, open 3.) Options: (a) a `queries`
  property on the result; (b) a sub-rule id such as `C0001.tainted-path/injection`. A
  result has one `ruleId`, so (b) cannot credit one path to two queries, and it breaks
  every consumer that matches the rule id exactly, `diff-query` included. The spec assumes
  (a).
- C6. **A query with no name, and a name used twice.** (Intent, open 4.) Options for the
  unnamed: (a) its canonical text, e.g. `source -> sink`; (b) its file and line; (c) a
  counter. (a) is stable when files are reordered and the same in two runs with the same
  queries. For two queries with one name: (d) allow it, and the name stands for both; (e)
  a load-time error unless the two are the same query. The spec assumes (a) and (d).
- C7. **Built-in queries.** (Intent, open 5.) The defaults declare no source or sink and
  `ctadl query` loads no defaults, so a run with only the defaults has no endpoints and a
  built-in query would report nothing. The spec assumes the built-in models ship no query.
- C8. **What `diff-query` compares.** (Intent, *What changes around it*.) Under an arbitrary
  query, two correct outputs can witness different label pairs, so `--label-pairs-only` is
  no longer a general check of the contract. Options: (a) read `queries` in the full
  comparison and leave the two loose modes as they are; (b) also add a mode that compares,
  per query, only what its form fixes (whether a path exists, or the set of sources, sinks
  or pairs that have one), which needs a comparable identity for a source and a sink in
  the SARIF and new Verus proofs; (c) change nothing, so `queries` is not compared. The
  spec assumes (a), and leaves (b) for later; R34 checks the contract in tests instead.
- C9. **The endpoint digest.** `ctadl query` warns to re-index when the files that declare
  endpoints differ from those the index was built with, by a hash of the whole files. An
  edit to a query in such a file changes nothing the index depends on and still raises the
  warning. Options: (a) leave it, and document keeping queries in a file of their own; (b)
  hash those files without their `query` statements. The spec assumes (a).
