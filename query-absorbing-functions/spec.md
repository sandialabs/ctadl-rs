# Absorbing functions in the query: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines how `ctadl query` reports absorbing functions again, in the
explicit query model of #222. It must stay consistent with `docs/spec.md` (F9, F11, F12, §4.5)
and `docs/query.md` (the contract), and it changes both, as R17 says. It does not sequence the
work.

## Background

- **What the old query did.** Before #222 the query computed `absorbing_functions:
  (FunctionId, QueryEndpoint, FormalIndex)`, "an external function that receives tainted data as
  an argument" (at `2d9b4433b^`: `ctadl-ascent/src/query_engine/mod.rs:41-44`, `:73-76`). It ran
  one forward search per source label, to the end, and emitted a `taint` row for every reached
  call-argument state (`search.rs:715-744`), then joined every such row's call site with
  `external_function` (`search.rs:797-816`). The SARIF writer grouped the rows into one
  `C0007.absorbing-function` result per function, `kind: informational`, `level: none`, with a
  logical location and a `taintedFormals` map from formal index to the labels reaching it, and
  no call site and no path (`formatter.rs:3520-3593`). Only the `agent` profile wrote it
  (`formatter.rs:3184-3190`).
- **What it got wrong or left loose.** A reached state was credited to the first source that
  discovered it in its label's search, so the `QueryEndpoint` in a row was one witness, not the
  set of sources reaching it; the labels per formal were exact only because each label had its
  own search. It counted the return position (formal `-1`) when a taint landed on a call's
  result, and it counted modelled callees: `external_function` holds bodiless functions and the
  synthetic functions models hang their summaries on (`ctadl-ascent/src/codegen/mod.rs:715-727`,
  `:851-854`).
- **What main has.** #222 removed it with `QueryFacts.external_function`
  (`2d9b4433b`). The query answers one `query(<side> -> <side>)` statement with paths
  (`ctadl-ascent/src/query_engine/answer.rs:1-31`): one demand-driven sweep search per answer
  or per source, over a compact graph built from `assign_like`, `formal_param` and `call`
  (`ctadl-ascent/src/query_engine/compact.rs:583`), stopping as soon as the form is satisfied
  (`answer.rs:357-358`). The index still saves `external_function`
  (`ctadl-index/src/index_engine/mod.rs:780`, `:819`) and `summary` (`:772`); the query loads
  `IndexResult` (`ctadl-ascent/src/cli/mod.rs:1090`) but reads neither.
- **Bodiless calls today.** At index time `CTADL0111.call-without-body` names every callee
  with neither a body nor a model, with its call count: no body when it is in
  `external_function` or has no `formal_param` row, no model when it has no `summary` row
  (`ctadl-ascent/src/cli/mod.rs:286-362`, `ctadl-import/src/notifications.rs:180-192`). It says
  nothing of taint. `docs/ir.md` S10 makes such a call zero assignments, which "the analysis
  reports, never hides" (`docs/ir.md:181-182`).
- **Sink and source functions are bodiless too.** A function the models name only as a sink
  or a source gets endpoints at query time and no `summary` row, so `CTADL0111` names it:
  AccuWeather's index does so for `ContentValues.put` and `Context.startActivity`, both
  sinks. A sink or source declared on a function is one endpoint per call site, on the
  call-argument variable (`ctadl-index/src/facts/query_endpoint.rs:147-176`), which is the
  variable an absorption is on.
- **How call arguments look to the search.** The caller copies each actual into a
  call-argument variable, `call_arg(insn, k)`, by an `assign` row; a `Call` step goes from it
  to the callee's formal (`compact.rs:625-652`). A bodiless callee has no rows past its
  formals, so a taint on `call_arg(insn, k)` of a call to it goes nowhere further. That vertex
  is where the taint is absorbed.

## Terms

| Term | Meaning |
|---|---|
| bodiless callee | A function that some call reaches (`final_call`) and that has no body and no model, by the test `CTADL0111` uses: in `external_function` or without a `formal_param` row, and without a `summary` row. |
| absorbing vertex | A vertex `(f, call_arg(insn, k), p)` with `k >= 0`, at any access path `p`, of a call in `f` one of whose callees is bodiless, whose variable holds no matched sink (R6). |
| absorption | A pair `(c, k)`: a bodiless callee `c` and an argument position `k`. An absorbing vertex gives one absorption per bodiless callee of its call. |
| absorbing function | A bodiless callee with an absorption that some selected source reaches. |

## Requirements

### Asking for them

- R1. **A query form.** A Portcullis `query` statement may name `absorbing` instead of `sink`
  on its right side: `query([each|any] source[(kind ...)] -> [each|any] absorbing);`. Every
  other part of the statement, its name, the one-query-per-run rule and the default query, is
  unchanged. `absorbing` takes no `kind` constraint; one is a load-time error.
- R2. **What each form reports.** With `S` the selected sources and `Abs` the absorptions,
  and a path to an absorption being a path, by the contract's rules for `Paths`, from a
  source to one of its absorbing vertices:

  | Form | Reports |
  |---|---|
  | `any S -> any absorbing` | one path if any source in `S` reaches an absorption |
  | `each S -> any absorbing` | one path from each source in `S` that reaches one |
  | `any S -> each absorbing` | one path to each absorption a source in `S` reaches |
  | `each S -> each absorbing` | one path for each (source, absorption) connected pair |

  "One per" is exact, as for sinks, and absence is exact about the index.
- R3. **A run answers one question.** A run whose query names `absorbing` reports no `C0001`
  path results, and a run whose query names `sink` reports no absorbing results. Sinks still
  match and still get their `C0004` results in an absorbing run.
- R4. **Needs no sink.** An absorbing run answers its query with no sink declared or matched.
  Nothing in its output says the lack of a sink stopped it: no `notApplicable` status for
  that reason, no `CTADL0013` for the right side, no `CTADL0003.no-sinks-configured`, the
  error that fails a sink run with no sink, and no `CTADL0007.no-sinks-matched`, the error
  that fails a sink run whose declared sinks match nothing.
- R5. **No cost unless asked.** A run whose query names `sink` does the same work and writes
  the same SARIF as today, byte for byte, on the same index.

### What counts

- R6. **A sink is not an absorption.** An argument that holds a matched sink, selected or
  not, at any access path, is no absorbing vertex: the models say what that argument is, and
  a flow into it is a `C0001` matter. The other arguments of a sink function still absorb.
- R7. **A source does not absorb itself.** A source on an argument of a bodiless call reaches
  that argument's absorption only by a path across a call, as a source on a sink's vertex
  reaches that sink. The step to its own `#value`, or to any other access path of the same
  argument across no call, is no path.
- R8. **Agrees with `CTADL0111`.** Every callee an absorbing result names is one a
  `CTADL0111.call-without-body` notification of the same index names.
- R9. **No widening.** Absorbing matches a taint on the argument at whatever access path the
  search reaches it at. It adds no access path, and no `.*` widening.

### Results

- R10. **One SARIF rule.** Each reported path is one result of rule
  `C0007.absorbing-function`, `kind: "review"`, `level: "none"` (SARIF §3.27.10 allows no
  other level when `kind` is not `fail`), with the message
  `Taint reaches argument {k} of {callee}, which has no body and no model`.
- R11. **Ends.** An absorbing result has `source`, written exactly as a `C0001` result's
  `source` end, and `absorbed`: the callee's name, the argument position `k`, the absorbing
  vertex reached, the function that holds the call, and the call's physical location.
  Under `each absorbing` it also has `callSitesReached`: the number of calls to the callee
  whose argument `k` the result's search reaches, from its source under `each source`, from
  any selected source otherwise. It is exact, and at least 1.
- R12. **Labels and flow.** An absorbing result carries `taintLabels` as a `C0001` result does
  (the kinds of every source endpoint on its source), no `sinkLabels`, and a code flow and
  `taintVertices` written as a `C0001` result's are, but for the flow's last step: where a
  `C0001` flow closes with a `sink` step, an absorbing flow closes with a step
  `absorbed <vertex> in <caller>` at the absorbing call, which names no callee and is not
  summarized, and that step's location is the result's. The kinds are the witness path's, not
  every kind that reaches the absorption; a query with a kind constraint on its source side
  asks about one kind.
- R13. **Recorded query and status.** The run's `query` property records the canonical text
  (`query(... -> each absorbing);`), `eachSource`, `eachSink` (the right side's quantifier) and
  `results`, the number of absorbing results. With no absorbing result `C0007` reports one
  status result as `C0001` does today: `notApplicable` when no source was configured or
  matched, or the index has no bodiless call, otherwise `open`, with
  `CTADL0013.query-side-selects-nothing` when the source side selects none of the matched
  sources. Its notifications name its rule, not `C0001`'s: with no source configured it
  reports `CTADL0002.no-sources-configured` in place of `CTADL0001.no-endpoints-configured`,
  and without the clause on declared sinks when none were; `CTADL0102` and `CTADL0103` speak
  of absorbing results; the notifications that name an associated rule name `C0007`, and so
  does the status of a run on a project with no index. A sink run's notifications are
  unchanged (R5).
- R14. **Deterministic.** For a fixed build, index and models, the absorbing results are the
  same every time, in content order.

### Comparison and checks

- R15. **diff-query.** `ctadl diff-query` compares absorbing results by default as it compares
  path results: as connections, each result's `source` end and its absorption `(callee, k)`,
  cut down by the recorded form; `--strict` compares them whole, `absorbed` and
  `callSitesReached` included. Both modes compare them through the verified `sarif-canon`,
  whose proofs cover the new fields.
- R16. **Tests.** The query contract test covers the four absorbing forms against a table, as
  it covers the sink forms; a unit test covers the definition (a modelled callee, a callee
  with a body, the return position, an argument at a field path, an argument that holds a
  sink, and a source on an argument of a bodiless call); and the C and Java integration
  suites each hold a case with an absorbed and an unabsorbed flow.
- R17. **Docs.** `docs/query.md` states the absorbing forms and their contract;
  `docs/portcullis.md` documents `absorbing` in the `query` statement; `docs/spec.md` F9, F12
  and §4.5 name the absorbing query and `C0007`.

### Cost

- R18. **Bounded by the form.** An absorbing query costs no more search than the sink query of
  the same form would with every absorbing vertex a sink: `any -> any` stops at the first
  absorption, `any -> each` is one search, and `each source` is one search per source. No
  `taint` row or other per-state table is kept beyond the search's own states, the reached
  call sites of each absorption, and the reported paths.
- R19. **Memory.** On the inputs of the cost table (D7), an `any source` absorbing query's
  peak physical footprint stays within the 100x IR budget. An `each source` absorbing query's
  searches discover the states `each source -> each sink`'s do on the same input, so its
  search memory is the same (AccuWeather's is already 1.12x over). All four forms are
  allowed, with no cap on results. What writing the results of `each source -> each absorbing`
  adds, 17K-37K paths on the apps (D7), is measured: its peak at format time, apart from the
  search's, on these inputs, AccuWeather first. The SARIF is written as a stream only if that
  peak is over the budget; otherwise it is written as today.

## Design

### D1. The query statement

`Side` keeps its quantifier and kinds (`ctadl-ascent/src/models/portcullis/ast.rs:110-140`).
The right side gains what it names: `sink` or `absorbing`, an enum on `Query` and on
`QuerySpec` (`ctadl-ascent/src/models/portcullis/ast.rs:87-92`,
`ctadl-ascent/src/models/portcullis/mod.rs:401-407`). The parser already accepts any
relation name on a side (`ctadl-ascent/src/models/portcullis/parse.rs:221-227`); the
builder's check (`parse.rs:563-570`) admits `absorbing` on the right and rejects a `kind`
constraint on it. `canonical_text` (`ast.rs:98-104`) spells the right side's relation. The
default query (`mod.rs:538-542`) stays `query(source -> sink);`. (R1)

Absorbing is its own query, decided: not an attribute on the sink side, a second statement
or a CLI flag. A user who wants paths and absorptions runs `ctadl query` twice. A right side
that names both can be added later without changing this.

### D2. Which calls absorb

One function, shared with `push_zero_assignment_notes`
(`ctadl-ascent/src/cli/mod.rs:331-345`), computes the bodiless callees from `final_call`,
`external_function`, the functions with a `formal_param` row and the functions with a
`summary` row. `CTADL0111` and the query both call it, so they agree (R8). Query-time
`formal_param` rows that endpoints add (`cli/mod.rs:1188`) are not "declared": the set is
computed from `index_facts.formal_param`, as the index did.

`QueryFacts` (`ctadl-ascent/src/query_engine/mod.rs:26-49`) gains `bodiless:
Vec<(FunctionId,)>`, filled only when the query names `absorbing` (R5). A modelled callee is
never bodiless: a synthetic dispatch function has a `summary` row, so the old over-report of
modelled calls is gone. Modelled is a property of the function, decided: any `summary` row
makes it so, and taint into an argument its model says nothing of is not reported.

### D3. Targets

`CompactGraph::new` (`compact.rs:583`) pairs each call with the formals of its callees
(`compact.rs:625-652`), but only formals with a `formal_param` row, which a callee that was
never declared lacks. So with `bodiless` non-empty it also joins the `call` rows whose callee
is bodiless with the call's numbered call-argument variables, `call_actual(insn, k)` for
`k >= 0` (every one is an `assign` end, the copy of the actual), into a side table from
`VarId` to the absorptions of its call, sorted, empty for every other variable. A variable
that holds a matched sink endpoint, wildcard or not, gets no entry (R6). Its size is at most
the number of actuals of bodiless calls, 171K-563K on the apps of the cost table; it is built
once per run, and only for an absorbing query.

`answer::Targets` (`ctadl-ascent/src/query_engine/answer.rs:226-271`) becomes one of two
kinds:

- **Sinks**, as today.
- **Absorptions.** A state is on a target when its variable has absorptions, at any path. The
  unit a search counts is the absorption, not the vertex: the `seen` set of the search
  (`answer.rs:346-359`) holds absorptions, a state is a target on the first visit that adds
  one, and an `each absorbing` search runs until nothing is left, so that its counts are
  exact. The path the state closes is reported once per absorption it adds. An
  `each absorbing` search also keeps, per absorption seen, the set of call sites it was
  reached at, by every state on an absorbing vertex that is not home; its size is the
  result's `callSitesReached`. The sets hold at most the reached call-site arguments, 12K-22K
  on the apps of the cost table, and are dropped with the search. The unit of a result is
  the absorption, decided: one result per callee argument, not per call site.
  `answer_counted` returns no path when the query selects no sink
  (`answer.rs:294-296`); for absorptions the test is an empty side table instead (R4).

Two points of the definition:

- **Home is the variable.** For sinks a state is home on its origin's vertex
  (`compact.rs:355-358`). A source on an argument of a bodiless call starts on an absorbing
  vertex, and its step to its own `#value` (`value_of_source`, `compact.rs:568-570`) lands
  on another vertex of the same variable, which is absorbing too, at any path. So for
  absorptions a start is shared when its variable has absorptions, and a state with an
  origin is home on any vertex of its origin's variable. The first step across a call
  clears the origin, as today. (R7)
- **Before and after the call are one variable.** `call_arg(insn, k)` stands for the
  argument both ways. A taint that a callee with a body or a model writes back to argument
  `k` of a call, by a `Return` from a `Shared` formal or a summary step, is on the variable
  that a bodiless callee of the same call absorbs from, and counts. A sink on a call
  argument is as flow-insensitive.

The rest of answering is shared: `resolve`, the `each source` loop, the origin of a state and
its clearing, the path chain and `QueryPath`. `QueryPath` gains the absorption it ends at, `None` for a sink path.
No search state is kept past its search, and no `taint` row is added for absorbing vertices
beyond the path rows `answer_query` already builds (`search.rs:237-252`). Those tag each
path vertex with its source and with the sink on its last vertex; an absorbing path has no
sink endpoint, so its rows carry the source tag alone, and `wildcard_hits` skips it. (R2, R18)

### D4. SARIF

The formatter writes a `QueryPath` with an absorption as a `C0007.absorbing-function` result
(R10-R12). The `source` end, `taintLabels`, code flow and `taintVertices` come from the code
that writes them for `C0001` (`ctadl-ascent/src/query_engine/formatter.rs:2497-2602`). The
`absorbed` end is built like an `EndpointPlace` (`formatter.rs:2789-2834`, `endpoint_place`
at `:2826`) at a call-argument vertex: the vertex, the function holding the call as `caller`, and the call's location, which
the formatter already resolves for call-argument vertices; plus `callee` and `argument`. The
rule is listed in the driver's rules only in an absorbing run. `path_status_result`
(`formatter.rs:879-902`) reports the rule's `open` / `notApplicable` state for `C0007` in an
absorbing run, for `C0001` otherwise. The recorded query (`formatter.rs:1668-1690`) needs no
new field: its `text` names `absorbing`. (R13)

The code flow closes at the absorbing call (R12). A `C0001` flow closes with a `sink` step
built from the sink endpoint (`formatter.rs:2426-2444`), and skips the call-argument step at
its last vertex because that vertex is an endpoint's (`formatter.rs:2335`, `:2389-2391`); an
absorbing flow path has no sink endpoint, so written that way its flow would stop one step short
and its primary location, the last step's (`formatter.rs:2573-2574`), would be the wrong
line. So an absorbing flow's last vertex counts as an end, and the flow closes with a step at
its call whose message is `absorbed <vertex> in <caller>`, with neither `callee` nor
`summarized`. Its call site is an end's site (`endpoint_sites`, `formatter.rs:2336`), so no
interior step at another argument of the same call comes first. The checkers that read a
step's first word take a step with neither `callee` nor `summarized` to be a `source` or
`sink` step (`xtask/src/assertions.rs:152-205`, `:224-250`;
`ctadl-ascent/tests/integration/common.rs:223`, `:532`); they accept `absorbed` as a third
end word, and a flow from a `source` step to an `absorbed` step connects its ends.

`kind: "review"` because an absorbing result is not a flaw but a place where the analysis
lost the data, which a person should look at: write a model, declare a sanitizer, or accept
it. Its level is `none`, as for every result that is not `fail` (`formatter.rs:898-899`).
`C0001` stays the only `fail` rule. The kind is decided: not `informational`, not `fail`.

In an absorbing run the sink side takes no part in the status (R4): `empty_end_reason`
(`formatter.rs:856-871`) reads the source counts alone and adds "the index has no bodiless
call"; and the `CTADL0013` loop (`formatter.rs:683-705`) checks the source side alone.

The other notifications that assume a sink run name the absorbing run's rule instead (R4,
R13):

- **`CTADL0003`.** `CTADL0003.no-sinks-configured` (`formatter.rs:437-452`) is an `error`,
  and any error fails the run (`formatter.rs:831-834`). An absorbing run does not write it.
- **`CTADL0007`.** `CTADL0007.no-sinks-matched` (`formatter.rs:663-678`), written when sinks
  were declared and none matched, is an `error` too. An absorbing run does not write it
  either. What it would say is already said by warnings an absorbing run keeps, with their
  sink run's text: `CTADL0004.generator-matched-nothing` (`formatter.rs:454-500`) names each
  sink model rule that matched nothing, and `CTADL0005.endpoint-function-not-indexed`
  (`formatter.rs:623-635`) each function a rule matched that the index lacks. A sink run
  writes `CTADL0007` as today (R5), and its descriptor (`formatter.rs:1206-1212`) stays listed
  in every run.
- **`CTADL0001` and `CTADL0002`.** `CTADL0001.no-endpoints-configured`
  (`formatter.rs:407-421`) says "no taint sources or sinks", of which only the sources matter
  here. With no source configured an absorbing run writes `CTADL0002.no-sources-configured`
  (`formatter.rs:422-436`) instead. When sinks were declared its text is a sink run's; when
  none were it drops ", but N sink port(s) were declared": "No taint sources were configured.
  A taint query with no source is vacuous."
- **`CTADL0102` and `CTADL0103`.** `CTADL0102.no-paths-found` (`formatter.rs:786-804`) and
  `CTADL0103.path-without-code-flow` (`formatter.rs:806-821`) say "source-to-sink". In an
  absorbing run they read "Absorbing search completed over {0} source endpoints and found no
  absorption." and "{0} absorbing result(s) were reported without a code flow, because no step
  of them resolves to a source location." Their ids do not change; diff-query finds
  `CTADL0103` by id (`ctadl-query-diff/src/driver.rs:27`).
- **The associated rule.** `CTADL0006` and `CTADL0007` (`associate_c0001`,
  `formatter.rs:639-646`) and `CTADL0008` (`formatter.rs:373-377`) name `C0001` as their
  associated rule. Of these an absorbing run writes only `CTADL0006` and `CTADL0008`, and
  they name `C0007`. A run on a project with no index writes `C0001`'s `notApplicable`
  status (`format_model_check_sarif`, `formatter.rs:1421-1431`); when its query names
  `absorbing` it writes `C0007`'s.
- **The descriptors.** A notification's `message.id` resolves to its descriptor's message
  string, and the descriptors are listed in `tool.driver.notifications`
  (`formatter.rs:1129-1151`, `:1274-1287`). So in an absorbing run the descriptors of
  `CTADL0102` and `CTADL0103` carry the absorbing run's text, and `CTADL0002`'s gains a
  second message string for the text with no sink, which its notification selects by
  `message.id`, as `CTADL0004`'s reasons do (`notification_with_message_id`,
  `formatter.rs:490`; `notification_descriptor_multi`, `:1152`). The same argument of
  `ctadl_tool` (`formatter.rs:1545`) that lists `C0007` chooses them. A sink run's
  notifications and descriptors stay byte for byte as they are (R5).

### D5. diff-query

`ctadl-query-diff` treats `C0007.absorbing-function` results of kind `review` like path
results (`ctadl-query-diff/src/driver.rs:20-40`): a connection is the `source` end and the
`(callee, argument)` of `absorbed`, cut down by the recorded form, whose right side the text
names. `callSitesReached` is no part of a connection; `--strict` compares it. (R15)

diff-query compares a result through `sarif-canon`, its Verus-verified core: it parses a
result's properties into `sarif-canon`'s `Props` (`ctadl-query-diff/src/parse.rs:448-481`),
dropping every property `Props` has no field for, and a connection is a pair of numbered
`End`s (`ctadl-query-diff/src/driver.rs:214`). `Props` (`sarif-canon/src/types.rs:84-108`)
and `End` (`:67-80`) have no field for `absorbed` or `callSitesReached`, so as it stands
`--strict` would drop both. `sarif-canon` therefore gains an `absorbed` end, with `callee`
and `argument`, and `callSitesReached`, in `Props`; the order on `Props` (`ord_props`,
`sarif-canon/src/order.rs:168`, its `source` and `sink` arms at `:189-190`), the
canonical form (`spec_canon_props`, `canon.rs:148`) and the theorems over them
(`theorems.rs`) cover them as they cover `sink`, with smoke tests (`smoke.rs`) that the new
statements are not vacuous; and `scripts/verus.sh` passes. The comparison is not done
outside the verified core, and `--strict` does not ignore the new fields.

### D6. Ways to compute them, and the one built

Four ways were compared. Costs are in the table below.

1. **The old full closure.** One forward search per source label, run to the end, with a
   `taint` row per reached call-argument state, then a join with the bodiless callees. Exact
   per label, one witness source per state. Its search alone is at least one exhaustive
   search from all sources (the `any -> each` row of the table), times the number of labels
   whose reach overlaps, plus rows for every reached call argument, bodiless or not.
2. **A forward search per form (built).** D3: the existing sweep search from the selected
   sources, with absorptions as targets, stopping when the form is satisfied. `any -> any`
   costs what today's default query costs; `any -> each` is one exhaustive search with no rows
   beyond its states; `each source` is one search per source, as `each source -> each sink` is
   today. It gives up nothing against the index's semantics: each form is exact (R2), and the
   user picks how much work by picking the form. It gives up the old report's label sets per
   formal, which only `each source -> each absorbing`, or one kind-constrained run per kind,
   recovers. That is decided: a result's kinds are its witness path's.
3. **A backward search from the absorbing arguments.** Its start set is every actual of a
   bodiless call: on the apps 171K-563K vertices against 568-2,177 sources (table). One
   multi-start backward search from all of them visits everything that reaches any of them,
   which is most of an Android app, to answer a question whose answer has 1.6K-2.6K absorptions;
   attributing a source to each absorption needs one search per bodiless callee argument,
   tens of thousands of searches. Only where bodiless calls are few, as on sqlite3 (9 actuals
   against 23 sources), is its start set the smaller one. The engine also has no backward search: the compact graph's edges,
   the `ObjectScope` hops and the call/return annotation are all forward
   (`compact.rs:1150`, `search.rs:73-110`, `:125-138`), and a backward version of each is new
   work with its own soundness argument. Not built.
4. **Reuse the index.** The index computes no source-dependent fact: sources are matched at
   query time. What it has is per-function summaries, `(f, root, path, root, path)` flows
   between a function's formals and globals (`ctadl-index/src/index_engine/mod.rs:101`). An
   index-time "absorbing summary", the formals of `f` whose taint reaches an absorbing vertex
   in `f` or its callees, would let a search report absorptions at a call without entering
   the callee. But it is a new relation of up to functions x absorptions rows, computed in the
   index, where the memory blowups are, for every index whether or not anyone asks; the search
   still has to enter callees to follow flows that come back out; and summaries already carry
   the index's context-insensitivity. Not built; worth revisiting only if `any -> each
   absorbing` proves too slow on some input, which the table does not show.

The plan builds way 2. It is the only one that costs nothing when not asked, lets the user
get away with less than a closure (`any -> any`, `each -> any`), never costs more than one
closure per search, and reuses the search, its path contract and its tests unchanged.

### D7. Cost on real inputs

Measured with the stock binaries the stores were indexed with (`aaf21eaa6` for the Android
apps, `80773b4f2` for sqlite3); both read import format 16 and index format 8, and main
(import format 17) cannot read these stores. The query-engine commits since (#253 non-empty
paths, #265 flowy, #272 wildcard sinks) change what counts as a target, not what a search
reaches. `any -> each` sinks stands in for `any ->
each absorbing`: a search that does not reach every sink runs to exhaustion, and its reach does
not depend on its targets. Absorption counts come from an uncommitted probe on `aaf21eaa6`
that counts, in that exhaustive search, the reached argument positions of bodiless calls.
Under `/usr/bin/lockf -k /Volumes/Shampoo/perf-repro/measure.lock`, memguard 32 GiB and
`/usr/bin/time -l`, two rounds each; the data and scripts are under
`/Volumes/Shampoo/perf-repro/query-absorbing-functions/`.

Cost of each form (search ms per round; wall s and peak physical footprint over the rounds;
budget is 100x the summed `ir-program.bitcode` bytes of the store's imports):

| Input (IR, budget) | Form | Search ms | States | Wall s | Peak GB (x budget) |
|---|---|---|---|---|---|
| sqlite3 firmware (33.8 MB, 3.38 GB) | `any -> any` | 32, 32 | 71K | 1.8-6.4 | 0.31 (0.09x) |
| | `any -> each` | 5,873, 6,927 | 10.0M | 7.5-8.7 | 0.87 (0.26x) |
| | `each -> each` | 14,820, 12,358 | 19.9M | 14.0-16.4 | 1.04 (0.31x) |
| Google-Chrome (128.1 MB, 12.8 GB) | `any -> any` | 0, 0 | 1.7K | 40.5-41.2 | 2.41 (0.19x) |
| | `any -> each` | 631, 889 | 3.7M | 24.1-30.9 | 2.51 (0.20x) |
| | `each -> each` | 1,959-4,641 | 12.3M | 26.0-58.4 | 2.70 (0.21x) |
| Telegram (890.4 MB, 89.0 GB) | `any -> any` | 0, 0 | 3.0K | 59.6-64.6 | 4.10 (0.05x) |
| | `any -> each` | 498, 502 | 2.0M | 46.8-58.2 | 4.31 (0.05x) |
| | `each -> each` | 2,141-2,269 | 9.8M | 50.3-58.1 | 4.52 (0.05x) |
| org-wikipedia (585.5 MB, 58.5 GB) | `any -> any` | 0, 0 | 2.4K | 13.9-20.4 | 1.92 (0.03x) |
| | `any -> each` | 2,876, 2,437 | 11.2M | 16.8-25.5 | 2.40 (0.04x) |
| | `each -> each` | 16,270-18,543 | 86.6M | 33.1-40.9 | 3.75 (0.06x) |
| AccuWeather (65.5 MB, 6.55 GB) | `any -> any` | 0, 0 | 1.3K | 20.4-23.6 | 2.15 (0.33x) |
| | `any -> each` | 8,677, 8,411 | 29.5M | 29.2-32.7 | 4.09 (0.62x) |
| | `each -> each` | 63,864-113,084 | 288M | 84.6-133.3 | 7.34 (1.12x, OVER) |

What an absorbing query would find (the probe, in the exhaustive `any -> each` search):

| Input | Sources (kinds) | Bodiless callees | Bodiless call sites | Their actuals | Absorptions reached | Call-site arguments reached |
|---|---|---|---|---|---|---|
| sqlite3 firmware | 23 (3) | 2 | 9 | 9 | 2 | 2 |
| Google-Chrome | 1,220 (10) | 16,307 | 251,481 | 413,819 | 2,630 | 17,098 |
| Telegram | 2,177 (11) | 13,725 | 321,579 | 563,416 | 1,602 | 22,099 |
| org-wikipedia | 568 (10) | 8,539 | 110,474 | 171,120 | 1,649 | 12,019 |
| AccuWeather | 1,212 (10) | 8,713 | 136,651 | 203,317 | 2,067 | 15,045 |

A second probe (`absorb-probe2.patch`, `scripts/probe2.sh`, one round) counts by the
definition: it leaves out arguments that hold a sink (R6) and, for R7, the arguments a
search starts on, and counts per search. Under `each source -> each sink`, the sum over the
searches is the number of results `each source -> each absorbing` reports:

| Input | Absorptions reached | Call-site arguments reached | Pairs, `each -> each` | Most from one source | Sources absorbed |
|---|---|---|---|---|---|
| sqlite3 firmware | 2 | 2 | 4 | 2 | 2 of 23 |
| Google-Chrome | 2,614 | 16,935 | 18,797 | 1,342 | 1,135 of 1,220 |
| Telegram | 1,587 | 21,820 | 20,051 | 580 | 1,961 of 2,177 |
| org-wikipedia | 1,630 | 11,850 | 16,747 | 1,254 | 526 of 568 |
| AccuWeather | 2,048 | 14,774 | 36,951 | 1,500 | 1,037 of 1,212 |

Reading it:

- **Sinks and starts are about 1% of the absorptions.** The first probe counts every search
  state on an argument of a bodiless call, sink arguments and a source's own start included;
  the second leaves them out and finds 0.6-1.2% fewer absorptions on the apps. On sqlite3
  the two bodiless callees are `fclose` and `pclose`, neither a sink.
- **`each -> each absorbing` reports 17K-37K results on the apps**, 7-18x what
  `source -> each absorbing` reports, not the product of sources and absorptions. 86-93% of
  the apps' sources reach an absorption.
- **Less than a closure is cheap when asked for.** `any -> any` to a sink stops within the
  first few thousand states (0-32 ms of search). The probe saw 1-31 absorptions by then, but
  some may be the sink reached or a source's start, so it does not show that
  `source -> absorbing` stops as soon. It stops no later than `any -> each` does. An
  `each absorbing` search never stops early: it runs to the end for its call-site counts.
- **The closure itself is affordable.** One exhaustive search from all sources (`any -> each`)
  is 0.5-8.7 s of search on the apps and 6-7 s on sqlite3, at most 0.62x the budget, and 2-8x
  less search than the `each -> each` query the bench runs today. Wall time is dominated by
  loading the index and writing SARIF (14-65 s). The measured runs wrote 148-446 path results
  on the apps; an `any -> each absorbing` run writes 1.6K-2.6K, 3.6-11x as many, so its
  search costs what the sink run's does and its SARIF more, by an amount not measured.
- **The old way cost more.** It ran one such exhaustive search per source kind (10-11 on the
  apps, each reaching at most what the all-source search reaches), and kept a row per reached
  call argument, bodiless or not.
- **`each source` absorbing searches what `each -> each` searches today**, AccuWeather's 1.12x
  over budget included: that overrun is today's, not this design's. Its results are more,
  as the second probe's table shows, and the form is allowed all the same, decided.
- **Backward would start from 170-340x more vertices** than forward on the apps (the actuals
  of bodiless calls against the sources). On sqlite3, whose libc calls are modelled, it would
  start from 9 against 23.
- **The probe itself**, which keeps every reached call-site argument in a hash set, peaked at
  4.56 GB on AccuWeather (0.70x budget), and at most 0.32x elsewhere (sqlite3).

The apps' `each -> each` rows are from `perf-repro-query-search-hotspots` (three rounds, same
binary and stores); sqlite3's was measured here.

### D8. Relation to sanitizers

`query-sanitizers-design` (query step only) will declare functions or argument positions that
make tainted data safe. The two meet at the same place, a call whose argument is tainted, and
share machinery:

- **The call-site table.** Both classify a call's arguments by its callees at query time, in
  `CompactGraph::new`, into a per-`VarId` side table (D3). Sanitizers add their own entries to
  the same pass, so a call's argument is classified once.
- **What counts as modelled.** D2's bodiless test is the one place that says a callee has no
  model. A callee declared as a sanitizer has one: it is not bodiless, and its calls are never
  absorptions. A sanitizer declared on a callee with a body changes nothing here.
- **Where each acts.** A sanitizer changes the graph's edges, what a search can reach, in
  `successors_into` (`compact.rs:1150`) or by marking states; absorption is a target test on
  the states the search reaches (`answer.rs:357`). So the order is fixed: sanitizers first,
  absorption on what is left. A flow a sanitizer cuts never reaches a bodiless call after it.
  An absorbing search has no sink kind, so what a sanitizer that holds only for some sink
  kinds does to it is undefined here. That is decided: this spec assumes nothing, and the
  sanitizer spec says which sanitizers cut an absorbing search.
- **Accidental sanitizers.** Today an unmodelled external cuts every flow through it
  (`docs/ir.md` S10); ct-bench-dvwa-suite's `mysqli_real_escape_string`, `intval` and
  `htmlspecialchars` are such. `query(source -> each absorbing);` lists them, among the other
  bodiless callees taint reaches, each with a path, so it is the input for deciding which to declare as sanitizers and which to
  model as propagations.

Neither design blocks the other. Absorbing can land first; the sanitizer plan then reuses
D2's function and D3's table rather than building its own.

## Concerns

None is open. Each was decided, and the decision is in the requirement or design part it
bears on.
