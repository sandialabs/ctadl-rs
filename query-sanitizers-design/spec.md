# Sanitizers in the query step: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines the query step of `docs/spec.md` (§4.1 step 3, §4.3, §4.5)
and the contract of `docs/query.md`, and must stay consistent with both. It does not sequence
the work; that is `plan.md`'s job.

## Background

- **Nothing to reuse.** No version of ctadl-rs had a sanitizer, barrier or kill feature: not
  the old query engine, the Portcullis heads, nor the JSON format. #222 (`2d9b4433b`) removed
  report-only rules (`C0002`, `C0007` absorbing functions, SARIF profiles), none of which
  blocked taint. The explicit-queries design listed "a sanitizer for one kind" as out of scope
  (`design:portcullis-explicit-queries/intent.md:126-127`).
- **Phases.** Query time keeps only `source` and `sink` heads and the `query` statement
  (`ctadl-ascent/src/models/portcullis/emit.rs:155-173`). `ctadl index` also matches sources
  and sinks, with a query-phase matcher, because a matched endpoint refuses a `dispatch` model
  (`ctadl-ascent/src/cli/mod.rs:553-560`, `ctadl-ascent/src/codegen/mod.rs:792-807`). It records a
  digest of the files that declare a source or a sink
  (`ctadl-ascent/src/models/portcullis/mod.rs:510-526`).
- **How a flow path crosses a call.** The index instantiates each callee summary, and each
  `propagation` model, as an `assign_like` row between two call-argument variables of the call
  site (`ctadl-index/src/index_engine/mod.rs:2053-2058`). In the query graph that is an `Intra`
  edge, recognised as a summary step only because both ends are call-argument variables of one
  call (`ctadl-ascent/src/query_engine/compact.rs:1124-1132`, `:1183-1187`). The row has no
  callee column; the callees of a site are in `QueryFacts::call`. The search's call/return
  discipline forbids `Return` after `Call` (`ctadl-ascent/src/query_engine/search.rs:128-138`),
  so a flow path that starts in a caller crosses a call back to the caller only by a summary step.
  A flow path also takes `Return` steps out of a callee onto a call site's variables
  (`compact.rs:1323-1341`) before any `Call` step.
- **Summaries hide callees.** A summary at an outer call already contains the flows through the
  calls inside the callee, so the query never sees those inner calls.
- **Externals do nothing.** A call to a function with no body and no index model has no summary row,
  so no edge crosses it. This is why, on DVWA, `mysqli_real_escape_string`, `intval` and
  `htmlspecialchars` cut every flow, whatever the sink (ct-bench-dvwa-suite, attempt 1). The PHP
  defaults have no propagation for them (`ctadl-ascent/src/models/defaults/php-index.ctadl:12-17`).
- **Endpoints.** Stage 2 resolves a matched port to `call_arg(insn, formal)` at each call site
  of the function, over the resolved call edges (`ctadl-ascent/src/query_engine/endpoints.rs:203-211`),
  and registers a `Shared` formal for it (`endpoints.rs:186-192`), which adds `Call`/`Return`
  edges into the modelled function.
- **The search.** A state is 12 packed bytes: variable, access path, flags and a 24-bit origin
  (`compact.rs:146-157`, `:194-195`). Each selected source runs one search (`each`) or all run
  one (`any`); a search stops at the first target, or when every target is reached
  (`ctadl-ascent/src/query_engine/answer.rs:283-360`).

## Terms

| Term | Meaning |
| --- | --- |
| sanitizer | A `sanitizer` head's match: a port (`return` or an argument, with an access path) of a function or a call site. |
| sanitizer site | A call site where a sanitizer applies, with the port's vertex there: `call_arg(insn, formal)` at the port's access path. |
| crossing of a call `c` | A step that carries an output of `c` to the caller: data the call writes, onto one of `c`'s call-argument variables. It is a summary step from another call-argument variable of `c`; a summary step from a global other than the actual `c` wires to that variable (a callee that hands back a global it read); or a `Return` step labelled `c`. The caller's own copy of an actual into its call-argument variable carries an input and is not a crossing. |
| sanitized step | A crossing of a sanitizer site's call that lands on the site's vertex: the site's variable, at the port's access path or an extension of it. |
| sanitized flow path | A flow path with a sanitized step. |

## Requirements

### Declaring a sanitizer

- R1. **A `sanitizer` head.** Portcullis has an output relation `sanitizer(<port>)` with no
  attribute. Its port is `return`, `arg(N)`, `arg(_)` or `arg(I)`, with an optional literal
  access path, anchored at a function or a call site. A `local` or `self` port, a global
  anchor, or any attribute, `kind` included, is a load-time error (`CTADL0012`).
- R2. **One sanitizer per port.** Sanitizer heads that match one port give one sanitizer.
- R3. **Query phase only.** `ctadl query` and the query step of `ctadl go` read sanitizer heads.
  `ctadl index` ignores them and counts them in its message, as it does a `query`. Its output is
  the same whether or not its `--models` hold sanitizer heads: a sanitizer refuses no dispatch
  model.
- R4. **No digest.** A file whose only rules with query-phase heads have `sanitizer` heads is not
  in the endpoint digest, so editing it raises no rebuild warning.
- R5. **Not in JSON.** The JSON model format cannot state a sanitizer.
- R6. **No widening.** A sanitizer adds no access path to the index engine's or the query engine's access path set. Its port
  access path is put in normal form, and it covers only access paths the program already has that equal or
  extend it. There is no `.*`.

### What the query does

- R7. **Sites.** A sanitizer on a function applies at each call site all of whose resolved
  targets carry a sanitizer on that port. A sanitizer on a call site applies at that site. A
  sanitizer with no site does nothing. Every target, decided: a site's summary rows are the
  union over its targets and do not say which target gave a row, so one sanitized target
  would cut a flow through an override that does not sanitize.
- R8. **Cut.** The query reports no sanitized flow path. A sanitizer is about a call's output:
  a sanitized port is the port's value as the caller sees it after the call, and the boundary
  is that output, not the function's body. A step that is not a sanitized step is
  unaffected: data entering the sanitizer's arguments, steps inside its body, sinks inside it,
  and a source on the sanitized port itself (a start, not a step). Cut only, decided: a
  sanitized flow path is neither kept and marked nor reported as a separate result.
- R9. **Every sink.** A sanitized step cuts its flow path whatever the sink and the sink's
  kinds. No kinds, decided: a sanitizer says its output is safe, not safe for some sinks. A
  sanitizer that holds only for some sink kinds is a later follow-up (D10).
- R10. **The contract holds over unsanitized flow paths.** In `docs/query.md`, `Paths` is the valid
  taint flow paths that are not sanitized. Every form, "one path per", "absence is exact" and
  determinism hold over that set.
- R11. **Direct crossings only.** A sanitizer applies only where the flow path itself crosses the
  sanitizer site's call. A call into a function whose summary contains a call to a sanitizer is
  crossed by that summary and is not sanitized. A model declares such a wrapper a sanitizer
  itself, decided: no hint at calls that reach a sanitizer inside, and no sanitizers recorded
  in summaries, which would change the index.
- R12. **Unchanged without sanitizers.** For the same index, models and query, a run whose
  models hold no sanitizer head writes today's SARIF but for one added notification
  descriptor (R15's, which every run's `tool.driver.notifications` lists): results,
  notifications and run properties are unchanged, in the same time and memory within noise. A
  run with sanitizer rules but no sanitizer site has today's results and differs only in
  those rules' notifications. One fixed descriptor list, decided: the descriptor is not
  written only in the runs that raise it.
- R13. **Absorbing searches.** In a run whose query names `absorbing` (query-absorbing-functions),
  every sanitizer cuts the search, as it cuts a search for sinks. A bodiless callee that
  carries a sanitizer, on any port, has no absorptions, decided: a sanitizer is a
  model, and an absorption marks a call for which no modelling decision is recorded. A
  sanitizer anchored at a call site stops that site's arguments from absorbing, and no other
  site's.

### Output

- R14. **Results.** Flow path results are unchanged in shape and rule (`C0001`), with no new
  property. Sanitizers do not appear in `source`, `sink`, `taintLabels` or `sinkLabels`.
- R15. **Notifications.** The model check and `CTADL0004`/`CTADL0011` treat sanitizer rules as
  they treat source and sink rules. `CTADL0100` counts the matched sanitizer sites. A new
  notification names each sanitizer rule that matched a function but no sanitizer site, and
  says why: no call site in the index; a site with a target that is not sanitized; or every
  site's callees have no body and no `summary` row (`CTADL0111`'s test), so no step crosses the call
  and the sanitizer cuts nothing until the index has a `propagation` for it. It also names a
  rule with a site at a call whose built-in model writes its rows past the call's arguments,
  between the caller's own variables (Android's intent extras, D9): the sanitizer cuts
  nothing there, and a `propagation` would not help. This reason comes before the bodiless
  one. A function behind a `dispatch` model, whose calls the model replaced, is named as
  having no call site, decided: the index does not refuse a dispatch model for a sanitizer
  (R3).
- R16. **Record.** `runs[0].properties.query` records `sanitizerSites`, the number of sanitizer
  sites the run applied, when it is non-zero.

### Cost

- R17. **Bounded overhead.** Sanitizers add no search: a run does today's searches, over a
  graph with fewer steps. Memory grows by one bit per graph variable plus O(sanitizer
  sites), and by nothing in a run with no sanitizer site. A bit per variable, decided: a
  step onto a variable with no barrier then costs one bit test, where a table of O(sites)
  alone would cost a hash probe or a binary search on every step. The search state and its
  key do not change. That the state does not grow describes this design; it does not bind
  later work (D10).
- R18. **Measured.** The query's search time and its peak physical footprint are measured
  with and without sanitizers on DVWA and on a large Android app, and the peak is reported
  against 100 times the IR size.

### Docs and tests

- R19. **Docs.** `docs/portcullis.md` (the head, the phase table, Kinds, Phases),
  `docs/query.md` (the sets, the query engine section) and `docs/spec.md` (§2, §4.3, §4.5) describe
  sanitizers, their limits (R11, the non-goals in D9) and how they relate to unmodelled
  externals. Code and help text cite no requirement number of this spec.
- R20. **Tests.** Parser tests for R1 and its errors; tnt fixtures with a sanitized and an
  unsanitized flow path to one sink, a sanitizer that cuts flow paths to sinks of two kinds,
  and a summary that hides a sanitizer (R11); a contract test over every query form with
  sanitizers; R3's index output with and without sanitizer heads; and a front-end regression
  case (Java, D8) with a sanitized and an unsanitized flow path to the same sink. Where the
  absorbing query exists, a test that a sanitizer cuts an absorbing search, and that a
  bodiless callee with a sanitizer is not reported as absorbing (R13).

## Design

### D1. The head (R1-R6)

`HeadKind::Sanitizer { port: PortExpr }`
(`ctadl-ascent/src/models/portcullis/ast.rs:192-229`), `sanitizer` in `out_rel`
(`ctadl-ascent/src/models/portcullis/parse.rs:234-241`) and `OUTPUT_RELATIONS`, parsed by
`head_kind` like a sink that takes no attribute. `Phase::wants` gives it to `Phase::Query`
(`emit.rs:155-173`).

It is emitted as its own match type, `SanitizerMatch` (function or call-site anchor, port
selector, index, access path), not as an `EndpointMatch`
(`ctadl-ascent/src/models/matches.rs:165-199`), for three reasons:

- it must not become a `QueryEndpoint`, which would make it a source or sink and register a
  `Shared` formal (`endpoints.rs:186-192`);
- the index's query-phase endpoint matcher (`cli/mod.rs:553-560`) feeds dispatch refusal; it
  must not see sanitizers (R3), so codegen's refusal reads `EndpointMatch` only;
- `endpoint_files` (`portcullis/mod.rs:510-526`) tests for `Source`/`Sink` heads and stays as
  it is (R4).

`ctadl migrate-models` has nothing to migrate (R5).

### D2. Resolving sanitizer sites (R6, R7)

Beside `build_query_endpoints` (`endpoints.rs:47-226`), a `build_sanitizer_sites` resolves each
`SanitizerMatch` as an endpoint is resolved: name to `FunctionId` (an unresolved name joins
`CTADL0005`), selector to a formal (`arg(_)` over the arity), access path to a `facts::Path` in normal
form. It then fans out over `QueryFacts::call`:

- function anchor: each site of the function whose every target has a sanitizer on that
  formal and access path. A site with another target is recorded for R15;
- call-site anchor: the sites `anchored_at_callsites_filtered` gives
  (`ctadl-index/src/facts/query_endpoint.rs:147-222`), with no target test.

The result is `QueryFacts::sanitizers: Vec<SanitizerSite>`, a site being the caller, the call
instruction, the formal (the return included) and the port access path. Rows on one (site,
formal, access path) are one site (R2). The list is in content order. An access path that is not in the query engine's access path set is kept: R6 tests by prefix, so
it still covers the access paths that extend it.

### D3. The cut in the graph (R8, R11)

`CompactGraph::new` (`compact.rs:583`) numbers each site's variable (the call-argument variable
`call_arg(insn, formal)` of the caller, already numbered when the call has a summary row or a
returning formal) and keeps a table from that `VarId` to its barriers, each a port access
path. In `successors_into` (`compact.rs:1150-1347`), before `push`:

- a step onto a variable that has barriers, at an access path equal to or extending a
  barrier's,
- that is a crossing: an `assign`, address or saturating-read step that `same_call`
  (`compact.rs:1125-1132`) accepts, or one from a global that is not the actual the call
  wires to the variable, or a `Return` step (`compact.rs:1323-1341`),

is not generated. The crossing test runs last, only for a step whose destination hits a
barrier, so every other step pays nothing. Each site keeps the variable of its wired actual,
from `actual_param`, for the global case. With no sanitizer site the table is empty and the
successors are exactly today's, in the same order, which is what makes R12 hold. The table is
part of the graph, which stays shared and immutable: a barrier does not depend on the sink,
so every search of a run sees the same barriers.

The cut is on the crossing, not on the vertex, because a call-argument variable carries data
both ways: the caller's copy between an actual and its call-argument variable is written in
both directions (`ctadl-index/src/index_engine/mod.rs:2766-2767`). Dropping states at the
site's vertex would stop data going into the call:

```c
void esc(char *buf) { audit(buf); /* a sink */ /* ... escapes buf in place ... */ }
void use(void) { char *s = src(); esc(s); }      /* sanitizer(F::arg(0)) */
```

The flow `s` → `call_arg(insn, 0)` → `buf` → `audit` is an input to `esc` and is reported; only
what `esc` writes back to argument 0 is cut. The Android intent bridge's delivery rows, from
the intent argument of a `startActivity` call onto a synthetic bridge site's arguments
(`ctadl-ascent/src/languages/android_intent.rs:163-172`), are inputs in the same way.

Two limits follow from how the index writes its rows:

- A callee that returns a global it read gives the caller a summary row
  `$g -> call_arg(insn, return)`: the index maps a global root to the global itself
  (`index_engine/mod.rs:1506-1512`). It is a crossing, by the global case above.
- When the wired actual is that same global (`g_input = esc_input();` with `esc_input`
  returning `g_input`), the summary row and the caller's copy are one row, and it is not cut.
  The query then reports more, never less.

A third limit concerns a port with a non-empty access path and a source declared
`saturating = true`. A saturating taint on a variable stands for taint on every access path
under it, in one state. When it crosses the call above the port, it is not cut, decided:

```c
struct msg { char *hdr; char *body; };
struct msg *read_msg(void);                        /* saturating source on its return */
struct msg *esc_body(struct msg *m) { return m; }  /* sanitizer(F::return.body) */
void use(void) {
  struct msg *r = esc_body(read_msg());
  sink_sql(r->body);                               /* reported, though .body is declared safe */
  sink_sql(r->hdr);                                /* reported */
}
```

The crossing lands one saturating state on the call's return at the empty access path, which
neither equals nor extends `.body`. The load `r->body` then reads it in the caller
(`compact.rs:1291-1303`), which is not a crossing. The query reports more, never less, and
the docs say so (R19). A plain source is unaffected: taint at `return.body` is cut and taint
at `return.hdr` passes. D10 has the behaviour wanted.

### D4. The searches (R9, R10, R17)

`answer` runs the searches it runs today, form by form (`answer.rs:283-360`), over the graph of
D3. Nothing in `resolve`, the targets, the shared vertices or the origins changes, because a
barrier does not depend on the sink. A flow path a search reports is a valid flow path with no
sanitized step, so it is unsanitized; and a search that finds nothing has explored everything
its start set reaches without a sanitized step, so absence stays exact (R10). An absorbing
query (R13) searches the same graph, so every sanitizer cuts it. The `QUERY_STATS` debug line
(`search.rs:176-194`) gains `sanitizer_sites`.

### D5. Output (R14-R16)

`QueryDiagnostics` (`ctadl-ascent/src/query_engine/formatter.rs:172-196`) gains the sanitizer
counts. `CTADL0100` (`formatter.rs:712-784`) adds the matched sanitizer sites. The new
notification, `CTADL0014.sanitizer-without-site`, lists the rules of R15 with their reason.
The reason for a call whose model writes past its arguments is worded by that row shape, not
by Android, and is found by the model's own signature test on the names of the sites' callees.
The `query` run property (`formatter.rs:1668-1688`) gains `sanitizerSites` when non-zero, so a
run without sanitizers has today's run properties. The new descriptor is in every run's
`tool.driver.notifications`, the one difference R12 allows. Flow path results are untouched.

### D6. Model check

`ctadl query` without an index runs every phase (`cli/model_check.rs:222`), so a sanitizer rule
is counted by `CTADL0004` and `CTADL0011` like a source or sink rule, through the same per-rule
statistics. A model check cannot say which sites a sanitizer covers, as it cannot for
call-site anchors today.

### D7. Relation to unmodelled externals and to absorbing functions

- **Accidental sanitizers.** An unmodelled external cuts every flow through it, for every sink,
  because the index has no edge across it. An explicit sanitizer cuts an edge that exists. So
  a sanitizer on such a function does nothing until the index has a `propagation` for it, and
  the two together say "data flows through `htmlspecialchars`, and what comes out is safe".
  That holds for every sink (R9): the declaration also cuts its flows to SQL sinks, as the
  accident does today. A model that must report those leaves the function a plain
  `propagation`, at the cost of reporting its XSS uses too.
  Adding those propagations to `php-index.ctadl` is an index-time change and outside this work.
  It is its own ticket, filed separately (php-default-sanitizer-propagations), after this
  work: it changes DVWA's results, with more flows unless the suite's model declares
  sanitizers.
- **Insufficient escapes.** DVWA's sqli medium level escapes an id that it does not quote. A
  sanitizer on `mysqli_real_escape_string` would miss it, as today's accident
  does. Telling a quoted from an unquoted use needs the sink's string context, which the query
  does not have. A model can leave the function a plain propagation (no sanitizer), and the
  medium flow is found, at the cost of reporting properly quoted uses too.
- **Absorbing functions** (query-absorbing-functions; its spec at `ce9a3e89f`, its plan at
  `78e372085` on `fix/query-absorbing-functions`) report bodiless callees that receive tainted
  data: the places where flow stops because nothing is known. A sanitizer marks a place where
  flow stops because something is known. That design leaves to this one what a sanitizer does
  to an absorbing search; R13 decides it:
  - **Every sanitizer cuts an absorbing search.** The barriers are in the graph (D3), which
    an absorbing search walks as a search for sinks does.
  - **Sanitizers first.** A sanitizer removes steps in `successors_into`; absorption is a test
    on the states a search reaches. A flow a sanitizer cuts reaches no absorption after it.
    That design's D8 says the same.
  - **A sanitized callee does not absorb.** A sanitizer is a model, like a source, a sink or
    a propagation, and an absorption marks a call for which the models record no decision.
    So a bodiless callee that any sanitizer rule matches, on any port, has no
    absorptions, as that design's D8 says: it "is not bodiless, and its calls are never
    absorptions". The index does not read sanitizers (R3), so `CTADL0111` still names the
    callee, and its test is unchanged; the query step takes the sanitized callees out of the
    bodiless set the absorbing search reads, and skips the call of a sanitizer anchored at a
    call site. On such a call there is still no step to cut, and R15's notification names
    the rule as cutting nothing.
  - **Shared code.** That plan's Phase 2 moves `CTADL0111`'s test into one function,
    `IndexResult::bodiless_callees`; R15's third reason reads it. Its Phase 5 builds, in
    `CompactGraph::new`, a side table from a call-argument `VarId` to its absorptions: one
    flat `Vec` and a hash map from the variable to its `(start, len)`, filled after
    `sink_ext_by_var` and before `drop(num)`. The barrier table of D3 has the same key, the
    same layout and the same place, so one generic table serves both, built in one pass over
    the call-argument variables. Whichever design lands second reuses the first's function
    and table; neither blocks the other.

### D8. Tests (R20)

- **Parser and loading**: `ctadl-ascent/src/models/portcullis/tests.rs` (the head, every
  error of R1), and the phase message.
- **tnt**: the runner loads a sibling `<stem>.models.ctadl` for the index only
  (`ctadl-ascent/tests/integration/flowy_tests.rs:28-46`), and `check_with_config` takes its
  endpoints from the Flowy program (`ctadl-ascent/src/codegen/flowy.rs:348-360`). The harness
  also resolves the sibling file's sanitizer matches into `QueryFacts::sanitizers`
  (`flowy.rs:393`). `sanitizer(F::return)` on a callee cuts the flow paths through its call
  to a sink of any label, and `errsink(x, S)` asserts it. The fixtures need a callee with a
  body or a propagation so a summary row exists to cut.
- **Contract**: `ctadl-ascent/tests/integration/query_contract.rs`, which checks every form
  against a reachability table over `tests/c/labels.c`, gains a second fixture,
  `tests/c/sanitize.c`, with its own model with sanitizers and its own table of unsanitized
  pairs, checked by the same table code (`query_contract.rs:115-221`). A new fixture,
  decided: in `labels.c` every flow path goes from a bodiless source straight into one
  bodiless sink (`ctadl-ascent/tests/c/labels.c:5-25`), so it has no call to cut, and its
  sinks are named by line.
- **Index unchanged**: index a project with and without a sanitizer file and compare the index
  (`ctadl diff-index`).
- **Front end**: a Java case in `nightly/tests/java/` (a `.java`, a `.ctadl` and a `.json`):
  `escape(s)` with a body that returns its argument, a sanitizer on its return, and two
  calls of one sink: `sqlSink(escape(data))` (cut, in `unexpected_lines`) and `sqlSink(data)`
  (reported, in `expected_lines`). It runs as
  both a Dex case and a `Jvm:` case (`xtask/src/discovery.rs:335-365`). A PHP case is left out: the PHP
  oracle tracks a marker string that an identity sanitizer carries, so it would see the cut
  sink reached and fail the case (`xtask/src/regression.rs:1707-1715`).

### D9. Non-goals

- Guards and validators (`is_numeric`, an `in_array` whitelist): they act through branch
  conditions, which the analysis ignores (`docs/spec.md` §1, Principles).
- Sanitizing an argument in place: memory is flow-insensitive, so taint already in a buffer
  before `escape_in_place(buf)` stays there. An argument port cuts only what the call writes
  to that argument.
- Sanitizers by source kind; sanitizers seen through a callee's summary (R11); a global port.
- A sanitizer on a call whose built-in model writes past the call's arguments. For
  `Intent.get*Extra`, `Intent.putExtra`, `Bundle.get*` and `Bundle.put*` (`extras_op`,
  `ctadl-ascent/src/languages/android_intent.rs:680-711`), the Android intent model treats
  the call as a field read or write on the receiver: it adds one `assign` row between the
  caller's variables (`android_intent.rs:481-486`), for example `q <- b.q` for
  `String q = b.getString("q");`. No step lands on `call_arg(insn, return)`, so a sanitizer
  on the getter's return has a site and cuts nothing: `sqlSink(q)` is still reported. The
  default `Bundle` getters also have a `propagation` `return <- arg(0)`
  (`ctadl-ascent/src/models/defaults/java-index.ctadl:233-239`), whose step is cut, but the
  extras row still delivers. R15 names the rule, decided; D10 has the fix.
- A sanitizer on a function behind a `dispatch` model. The default dispatch models
  (`ctadl-ascent/src/models/defaults/java-index.ctadl:473-635`) cover `Object` methods
  (`toString`, `equals`, ...) and the collection interfaces, not escaping functions; a
  sanitizer on a `toString` override is the case this loses. R15 names the rule.

### D10. Later follow-ups

- **Sanitizers by sink kind.** A sanitizer that holds only for some sink kinds (a SQL escape
  protects SQL sinks, not XSS sinks) is left out until a model needs it (R9). This spec
  designed it before that decision, at `bbf9a7d0b`:
  - a `kind` attribute on the head; heads on one port accumulate their kinds;
  - a sanitizer applies to a sink when it has no kind, or when the sink has kinds and the
    sanitizer has all of them, so two sanitizers along a flow path do not add up;
  - the sinks are grouped by the set of sanitizers that apply to them, and each group gets its
    own searches with its own barriers, so the searches grow by up to one group per sink kind
    set that some sanitizer covers;
  - at a call with several targets, the kinds are those every target sanitizes;
  - a reported flow path's step could carry a `sanitizer` property where it crosses a
    sanitizer for another kind.
- **Extras rows through the call's arguments.** The Android intent model could write an
  extras row between the call's argument variables,
  `call_arg(insn, return) <- call_arg(insn, 0).q`, instead of between the caller's variables,
  `q <- b.q` (D9). That is the shape a `propagation` gives at a call site; it is not a plain
  `propagation` because the field path comes from the constant key at each site. The
  caller's copies carry the data the rest of the way, and a sanitizer on the getter then cuts
  it by D3's rule, so R15's reason for these calls goes away. It is an index-time change,
  outside this work, and its own ticket; whether taint on `b.q` reaches
  `call_arg(insn, 0).q` through the caller's copy is for that ticket to check.
- **A saturating taint above a port's access path.** In D3's `esc_body` example the result
  wanted is that `sink_sql(r->body)` is not reported and `sink_sql(r->hdr)` is. Two ways, neither
  chosen:
  - an "except this access path" component in the search state, carried from the crossing
    to the later read. A state is 12 bytes today, a variable, an access path and a word of
    flags and origin with two spare flag bits (`compact.rs:145-196`), so it has no room for a
    second access path and would grow;
  - splitting the landing: replace the saturating taint at `return` by a saturating taint at
    each child access path of `return` the program has, except `.body`. The state does not
    grow, but a read below `return` through an access path the program's set lacks is lost,
    and whether a sink on the whole value still sees the taint is unchecked.

## Concerns

None open. Each concern was decided with the user; `intent.md` records the decisions.
