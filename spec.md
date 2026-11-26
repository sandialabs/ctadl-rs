# Explicit queries in Portcullis: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines it into what must be true of `ctadl query`, the model
language, the SARIF and the tests, and how the code is shaped to get there. It must stay
consistent with `docs/spec.md`, and it changes what §4.3, §4.5, F12 and §5 of that document
say (R30). It does not sequence the work.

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
| **A source** | A search start: a vertex together with whether the source on it is saturating. Selected endpoints with the same vertex and the same saturating flag are one source. A source declared on a function is one source per call site of the function. |
| **A sink** | A vertex. Selected sink endpoints on one vertex are one sink. |
| **`S`, `T`** | The sources and the sinks a query's two sides select. |
| **Path** | A valid taint path of the index: it starts at a source, with that source's saturating flag, and ends at a sink vertex. |
| **Answer** | The set of paths reported for the run's query. |
| **Locatable** | A path is locatable when at least one step of its code flow resolves to a SARIF location. |
| **Reach projection** | Everything any matched source reaches, per kind: one search per kind that never stops early. `C0002` and `C0007` reported it. After this work only tests compute it. |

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
  a sink in `T` of the run's query.
- R9. **The four forms.** For a query with sides `S` and `T`:
  - `any S -> any T`: the answer is one path if some source in `S` reaches some sink in
    `T`, and empty otherwise.
  - `each S -> any T`: the answer holds exactly one path from each source in `S` that
    reaches a sink in `T`, and nothing else.
  - `any S -> each T`: the answer holds exactly one path to each sink in `T` that a source
    in `S` reaches, and nothing else.
  - `each S -> each T`: the answer holds exactly one path for each source in `S` and sink
    in `T` with a path between them, and nothing else.
- R10. **No more than asked.** The `C0001` path results of a run are exactly the answer of
  its query. Nothing else adds a path result.
- R11. **Absence is exact about the index.** Where R9 gives no path, the index has none.
  No form is cut short by a limit on paths or on search effort.
  `docs/query.md` lists no deviation from this after this work (R29).
- R12. **Choice of path.** Which path answers a query is not promised. For a fixed build,
  index, models and options the SARIF is the same every time.
- R13. **One query per run.** A run answers one query. A second `query` statement among
  the loaded model files, in the same file or another, is a load-time error that names
  both, whether or not the two are the same.
- R14. **The default.** When no loaded model file holds a `query`, the run behaves exactly
  as if `query(source -> sink);` had been written. The built-in model files hold no
  query.
- R15. **What a bare side covers.** `source` and `sink` cover every matched endpoint of the
  run, whichever file declared it, including the endpoints a Flowy import brings. A file
  that holds only a query is a valid model file.
- R16. **Kinds are selectors.** A `kind` affects which paths are reported only through a
  query that selects by it. `kind`, `taintLabels` and `sinkLabels` stay, with their
  defaults.
- R17. **Labels on a result.** `taintLabels` holds the kinds of the source endpoints that
  are the result's source (same vertex, same saturating flag), selected or not.
  `sinkLabels` holds the kinds of every sink endpoint on its last vertex. A source that
  shares only the vertex is not credited.

### Phases and commands

- R18. **`ctadl query` reads the query.** `ctadl go` reads it in its query step.
- R19. **`ctadl index` ignores queries.** A query changes nothing an index holds. `ctadl
  index` counts a query among the statements it ignores, and its message names `query`
  statements truthfully.
- R20. **Queries are not rules.** A query is never reported as a rule that matched nothing,
  never numbered as a rule, and does not change the rule numbers diagnostics use.
- R21. **Model check.** `ctadl query` without an index checks `query` statements with the
  rest of the file and reports their errors, R13's included, as it reports a malformed rule
  (`CTADL0012`).
- R22. **CLI.** `ctadl query` and `ctadl go` lose `--sarif-profile` (R23); passing it is a
  usage error. No other flag is gained or lost.
- R23. **No profiles.** `ctadl query` writes one output, what the `human` profile writes
  today as changed by this spec. The `agent`, `machine` and `debug` profiles are removed.
  Every run on an index answers its query. What goes with them: compact JSON and truncated
  messages (`machine`), the ids `fileSpanId`, `import`, `funcId` and `insnId` (`debug`),
  and the `CTADL0101` notification, since paths are never disabled.

### The SARIF

- R24. **The run records its query.** The run states the query it answered: its text in a
  canonical form, its `name` when it has one, and the number of path results. The default
  query is recorded like a written one. A path result does not name the query, and its
  `ruleId` stays `C0001.tainted-path`.
  A run with no index, which only checks the models (R21), answers no query: it records
  none, and writes no notification of R25.
- R25. **A vacuous query is visible.** When a side of the query selects no matched
  endpoint, a notification says so and names the side. The `open` and `notApplicable`
  results, `CTADL0100` and the exit status keep their present rules, read over all matched
  endpoints and all path results.
- R26. **A path with no location is still reported.** The path R9 gives is the first the
  search finds, whether or not it is locatable. A locatable path is written with a code
  flow. A path that is not locatable is reported without a code flow, and `CTADL0103` counts
  it. A found path is never turned into "no flow", and the search does not look for another
  path because the first has no location.
- R26a. **Native steps.** A path that crosses a call on the callee's summary, from code
  outside native code into a callee whose body leads into native code (code located by
  address), has a code flow that shows the located steps of a flow through that body: each
  call in native code that the flow passes, as a `call` step at its address. The flow is
  found after the path is chosen, through the body the index holds; when none is found the
  code flow is as it would be without this requirement. The path, the answer, reach and the
  number of results do not change, and no code flow that crosses no call into native code
  changes.
- R27. **Other rules.** `C0003` and `C0004` report every matched endpoint, as today.
  `C0002` and `C0007` reported the reach projection, which no run computes any more.
  `C0002`, `C0005`, `C0006` and `C0007` are removed: no result, no rule descriptor. The
  run's rules are `C0001`, `C0003` and `C0004`, none is ever disabled, and the run writes
  no `ruleConfigurationOverrides`.

### Around the query

- R28. **`diff-query`.** Every comparison reads the run's recorded query, so two files that
  answered different queries are `DIFFERENT`. `--label-pairs-only` and `--endpoints-only`
  otherwise compare what they compare today. No mode is added.
- R29. **`docs/query.md`** states the contract of this spec and describes the engine as
  built after this work:
  - The contract is the four forms of R9 with R8, R10, R11 and R12, in the document's set
    notation, over `S` and `T` with a source and a sink as the Terms define them.
  - It says that a run answers one query, what the default is, and that the run's `query`
    property is where the output states the query (R24).
  - `Live`, `Wit(R)`, reading `Wit(R)` off the output and refinement by splitting labels
    remain only as the account of one `any -> any` run per pair of kinds. The equivalence
    of outputs through `--label-pairs-only` is claimed only between such runs.
  - Determinism and "the quality of the path is not promised" stay as consequences.
  - The section on what the engine does beyond the contract no longer says the engine
    reports a path per sink vertex per source label, or one result per distinct path of a
    second search. It says the run reports exactly the query's answer, and keeps only what
    is true and unpromised, such as that a path is breadth-first shortest when it is the
    first found.
  - The deviation "a label credited by vertex that no flow supports" is removed (R17).
  - The deviation "a path dropped for want of a location" is removed; the document states
    R26 in its place, including that a path may be reported without a code flow.
  - The deviation "the `machine` profile reports no paths" is removed with the profile
    (R23), and the contract is no longer stated "for the profiles that report paths". No
    deviation is left to list.
  - Its `path:line` citations point at the code as built.
- R30. **Other documents.**
  - `docs/portcullis.md` documents `query`, the default, one query per run, the cover (a
    run of `each source -> sink` and a run of `source -> each sink`) and the phase. It advises
    keeping the query in a file of its own, and says why: the re-index warning. It no longer says that a
    flow from any source to any sink is reported (`docs/portcullis.md:45`, `:392`, `:845`).
  - `docs/spec.md` §4.3 (`docs/spec.md:207`), §4.5, F12 and §5 say what is true after this
    work, including which rules exist (R27) and that there is one output (R23).
  - `docs/debugging.md` (witness choice, *Comparing two query outputs*),
    `docs/deprecated-json-model-generators.md:1048`, `README.md`, `nightly/README.md` and
    the `ctadl init-model` template (`ctadl-ascent/src/main.rs:985`) make no claim this
    work makes false, and no document names a SARIF profile, `--sarif-profile` or a removed
    rule except to say that a file written before this work may hold them. The template
    shows a `query` statement in a comment, saying what runs when none is written and that a query belongs
    in a file of its own; a live one would collide with a separate query file (R13).
  - `goal.md` is removed.
- R31. **Editor grammar.** The tree-sitter grammar
  (`ctadl-ascent/tree-sitter-portcullis/grammar.js`) parses and highlights `query`, and its
  checked-in parser is regenerated. The Zed extension, `ctadl-ascent/zed-portcullis/`, is
  deleted, and the grammar's README no longer names it.
- R32. **Tests state their query.** Every test that depends on how many path results there
  are, or on which sinks or sources have one, runs under a written query that promises
  what it asserts. This covers the Flowy fixtures, the integration tests, the generated CIL
  models and the nightly cases. No test relies on the engine reporting more than a query
  asks.
- R33. **Tests of the contract.** For each of the four forms, with and without `kind`
  selection, tests check R8, R9 and R10 against an independent account of which sources
  reach which sinks. Tests cover the default, and each load-time error of R3 to R5 and R13.
- R34. **Reference parity is unchanged.** `tests/integration/reference_parity.rs` compares
  the same observable, per-sink reachability read from the reach projection, and passes
  without a change to its corpus.
- R35. **No requirement numbers in the product.** Code, messages, help text and the
  documents of `docs/` do not cite this spec's numbers.

## Design

### D1. Syntax and AST

Satisfies R1 to R7 and R20.

- A query is its own statement in the AST, not a head. `query` is matched as the word
  `query` followed by `(`, so it cannot be mistaken for an identifier that starts with it.
  It is not added to `out_rel` (`parse.rs:184-190`): its argument is not a `head_arg`.
- The side grammar is `(("each" / "any") !name_char _ &lname)? lname ("(" constraints ")")?`.
  The lookahead keeps `each` or `any` written alone from being taken as a quantifier with
  no relation, so R3's error names the side. The relation is parsed as any lowercase name
  and checked afterwards, which is the room the intent asks for. Constraints reuse the
  body's `rel_arg`, `attr_op` and `rhs` rules (`parse.rs:280-297`).
- To give R5's errors instead of a bare syntax error, the grammar accepts a wider shape and
  the builder rejects it with a message: a query-shaped head anywhere in a statement's head
  list (`parse.rs:169-181`), an optional anchor, a body, and any attribute or term the
  body's rules accept.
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
  constraints in written order, set members sorted, no `name`. It is the text of R24.

### D2. From files to the run's query

Satisfies R13 to R15, R18, R19, R21.

- `PortcullisModelSet` gains `queries()`, every query of every file in file order then
  statement order. `cli::query` reads it after `scan` (`cli/mod.rs:1017`): none gives the
  default query, one gives that query, and more is the error of R13, raised with the
  file's other load-time errors. The result is one `QuerySpec`: the optional name, the
  canonical text, and the two sides.
- `QueryFacts` carries the `QuerySpec` to the engine beside `endpoints`.
- `ctadl index` reads `queries().count()` only, to add to its ignored count. It does not
  raise R13's error. `phase_warning` (`ctadl-ascent/src/models/portcullis/mod.rs:780-795`)
  words the index message to cover `query` statements.
- The model check reports builder errors for queries, and R13's error, through the path
  it uses for rules. A query has no generator state and no match count.
- The endpoint digest is unchanged: the files with a `source` or `sink` head, hashed whole
  (`mod.rs:469-483`, `cli/mod.rs:894-910`). An edit to a query in such a file therefore
  raises the re-index warning though the index does not depend on it. A file that holds
  only a query is never hashed.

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

A new function in `query_engine` takes the search graph and the resolved query and returns
its answer as explicit paths. It builds on `find_annotated_paths_from_set`
(`ctadl-ir/src/graph/mod.rs:317`), which gains a stop condition. A path is always the
parent chain of a target state, as today.

| Form | Searches | Stops | Paths |
|---|---|---|---|
| `any -> any` | one, from all of `S` | at the first target | that target's |
| `any -> each` | one, from all of `S` | when every vertex of `T` has a target, or nothing is left | the first target's per vertex |
| `each -> any` | one per source in `S` | at the first target | that target's |
| `each -> each` | one per source in `S` | when every vertex of `T` has a target, or nothing is left | the first target's per vertex |

Invariants:

- A search for one source starts from that source's start node alone, so a path it finds
  is real for that source, and R17 credits exactly the endpoints the path is real for.
- An answer never holds two paths for the same unit of its form: the same query, the same
  source for `each -> any`, the same sink for `any -> each`, the same pair for
  `each -> each`.
- Order is fixed: sources in endpoint content order, adjacency in
  content order, queues first-in first-out.
- Searches do not share state. Memory is that of one search at a time.

Cost, for `V` states and `E` transitions reached from `S`: `any -> any` and `any -> each`
are `O(E)` time, less when they stop early. `each -> any` and `each -> each` are
`O(|S| · E)` time, and `|S|` counts call sites. Every form is `O(V)` memory beyond its
output. The output of `each -> each` is up to `|S| · |T|` paths. No form has a limit on
paths or on search effort.

**Locatable paths (R26).** The engine does not read source info and is not told which steps
resolve. Each search runs once, as in the table.

### D5. The engine's result

Satisfies R10 and R27.

- `QueryResult` (`ctadl-ascent/src/query_engine/mod.rs:54-77`) gains `paths`: each path is
  its start node, its sink vertex, and its sequence of (edge, vertex) steps. Paths are sorted by
  content.
- `taint_edge` becomes the union of the edges of `paths`. It remains what
  `--dump-taint-graph` draws.
- The reach projection is today's per-kind exploration without its path reporting
  (`search.rs:692-744`). It produces the `taint` rows `engine_observable` reads
  (`ctadl-ascent/src/codegen/flowy.rs:484`). `cli::query` never computes it. It stays in the
  engine for the tests that call it: reference parity and the contract tests.
- `tainted_insn` and `absorbing_functions` are removed from `QueryResult`, with the code
  that derives them (`search.rs:796-816`), `QueryFacts.external_function`, which only that
  code reads (`search.rs:798`), and `tests/integration/absorbing_functions.rs`. They fed
  `C0002` and `C0007` only.
- `cli::query` always answers the query.
- `taint` stays. From the reach projection it is today's rows. From a run that answers a
  query it is one seed row per matched endpoint, plus at most one forward-tagged and one
  backward-tagged row per distinct state on a reported path. That is what `C0003`, `C0004`
  (`formatter.rs:2571-2587`) and `--dump-taint-graph` (`cli/mod.rs:1303`) read, and it is
  bounded by the graph, not by the number of paths. Results are credited from `paths`.
- `cli::query` no longer runs the Flowy check (`cli/mod.rs:1149-1154`). It only logged, and
  under a query that asks for one path its warnings would be false. The Flowy fixtures are
  checked by their own tests (D8).

### D6. The formatter

Satisfies R10, R17, R24 to R27, R26a.

- One `C0001` path result per entry of `paths`, in their order. The pairing loop and its
  second search go (`formatter.rs:2608-2682`), with `find_endpoint_paths`
  (`formatter.rs:1637`) and its use in the Flowy check (`flowy.rs:205-213`), which reads
  `paths` instead.
- The code flow is built from the path's own steps. The primary location is the location
  of the last step that resolves, which is the sink's when it has one.
- **Native steps (R26a).** The engine expands a path's summarized calls into native code with
  one function, `NativeSteps::expand_path` (`ctadl-ascent/src/query_engine/native_steps.rs`),
  which takes the path as its start vertex and its sequence of (edge, vertex) steps, which is
  the shape of a `QueryPath`, and returns the extra call-argument vertices per step. For a step
  on a summary edge at a call outside native code into a callee that reaches native code, it
  searches the callee's body (its own edges and the global frame's, the summaries of its
  calls, no call or return edge) from where the tainted actual binds to where the summary
  edge reached, and expands the summarized calls on that flow the same way. Each summary edge
  is expanded once. The native functions are those with an instruction from a pcode import
  (`index_source_map`), read only when an import is pcode. The formatter writes the returned
  steps that resolve to an address after the step that takes the edge. Once the code flow is
  built from an entry of `paths` (D5), it calls `expand_path` on that path's steps.
- The formatter loads source info for the sites of the
  reported paths and of the matched endpoints, with the filtered load it has
  (`formatter.rs:2747-2769`). It no longer loads the span of every tainted instruction
  (`formatter.rs:1859`, `formatter.rs:2684`), which the reach projection supplied.
- A path that is not locatable is still written: no `codeFlows`, and for `locations` the
  logical location of the sink's function. `CTADL0103` counts these and its text says the paths were reported
  without a code flow. Its id becomes `CTADL0103.path-without-code-flow` (it was
  `CTADL0103.path-dropped-no-location`, `formatter.rs:204`) and its property
  `pathsWithoutCodeFlow` (it was `droppedPaths`). `PathStats.reported` counts them, so the `open` result can no
  longer contradict a found path.
- Result properties are those of today. `taintVertices` on a `C0001` result keeps its shape,
  a map from kind to vertices (`formatter.rs:3217-3226`). Each kind in the result's
  `taintLabels` keys the vertices of the path at the primary location, since the reach
  projection does not run. A result with no code flow has no `taintVertices`.
- `SarifProfile` (`formatter.rs:68-75`) and every branch on it go, with the code that
  writes `C0002` (`formatter.rs:3071-3153`) and `C0007` (`formatter.rs:3551-3625`),
  `PathOutcome::Disabled` and `CTADL0101`. The descriptors of `C0002`, `C0005`, `C0006`
  and `C0007` leave the rules array (`formatter.rs:1954-2065`), and `disabled_rules`
  (`formatter.rs:1044-1061`) goes with the overrides it fed (`formatter.rs:856-868`).
- Run properties gain `query`: `{ "text", "name", "results" }`, with `name` present only
  when the query has one. The run has no property bag today; the one that holds
  `parquet_dir` is the log's (`formatter.rs:2091-2100`). The run gets its own,
  `runs[0].properties`, and the log's is unchanged.
- A new notification, `CTADL0013.query-side-selects-nothing`, level `warning`, for each
  side of the query that selects nothing, with properties `side` (`source` or `sink`) and
  `query` (the query's text), and a descriptor beside the others.

### D7. `diff-query`

Satisfies R28.

- `ENDPOINTS_RULE` still matches, because the rule id does not change. Results gain no
  property, so the Verus-proved canonical form of `sarif-canon` does not change.
- The parser reads the run's `query` property into a row compared like the invocation
  status (`ctadl-query-diff/src/parse.rs:147-157`), in every mode. `results` is left out
  of the row: the results themselves are compared. A file with no `query` property, written
  before this work, has no such row, and differs from a file that has one.
- No reader is removed: `diff-query` still reads the properties and rules a file written
  before this work may hold.
- `--label-pairs-only` keeps its definition. Its documentation says it is a check of the
  contract only between runs of one `any -> any` query that selects a single pair of
  kinds; under other queries two correct outputs may differ in it.

### D8. Tests

Satisfies R32 to R34.

- Integration tests reach `ctadl query` through one helper
  (`ctadl-ascent/tests/integration/common.rs:121`). A test that needs more than the default
  passes a model file holding its query; R15 makes that work for JSON models and Flowy
  imports too. A test that asserts on both sources and sinks runs once per query.
- The Flowy check counts paths per endpoint (`flowy.rs:262-276`). It runs under a stated
  query, `each source -> each sink`, the nearest to what it checks today. It calls the
  engine with no model file (`flowy.rs:435`), so it builds that query in code. Its presence,
  absence and count checks read `paths`. The test language is per kind (`flowy.rs:214-228`),
  so the check counts a path only when an endpoint on its start node and one on its sink
  vertex share a kind. `engine_observable` reads the reach projection.
- The nightly harness no longer runs a second, `machine` query for the DEX, JVM and JNI
  cases (`xtask/src/regression.rs:1137`, `:1268`, `:2332`). A case's expected lines are
  checked against the code flows of its one run only (`xtask/src/regression.rs:1380-1390`).
  A line that is on no reported path under the case's query is removed from the case's
  expected lines.
- Every nightly case runs under `each source -> each sink`, the nearest to what the engine
  reports today. Each case's model file states it, the shared `nightly/tests/c/query.ctadl`
  included, and the CIL case generator writes it (`xtask/src/cil/cases.rs:64`). A CIL
  `<name>-query.ctadl` therefore holds no query (R13).
- The contract tests compute, for a fixture, which sources reach which sinks by answering
  `each -> each` and checking it against the reach projection, then check every other form
  against that table. The reach projection is per kind (`search.rs:695-724`), so the
  fixtures are ones where every source has its own kind; reach per kind is then reach per
  source. The Flowy fixtures among them are also checked against the reference evaluator of
  `reference_parity.rs`.

## Concerns

None open. Each was settled with the user and folded into the requirements and design.
