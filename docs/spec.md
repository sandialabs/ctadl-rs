# CTADL: Specification, Requirements and Design

A high-level description of what CTADL is for, what it must do, and how it is built. Details
live in the code and the other documents in `docs/`; where they disagree, this document is
stale.

## 1. Purpose

CTADL (Compositional Taint Analysis in Datalog) is a static taint analyzer. Given a program
and where untrusted data enters it (**sources**) and must not arrive (**sinks**), it reports
the data-flow paths between them.

It is for security analysts examining applications and binaries, often without source and
often mixing languages (an Android app's Java and its native libraries). It is research-grade:
precision, scale and room to try new analysis ideas outrank a stable interface.

### Principles

- **Compositional throughout.** Each function is analyzed once into a summary that is reused
  at every call site, never reanalyzed per calling context. Every other part of the analysis
  follows suit: call resolution (hybrid inlining, §4.2) and separately indexed libraries
  (`--summary`).
- **Simple, explainable rules.** Branch conditions are ignored and all given code is
  analyzed, so an analyst can tell why a flow was or was not reported. Payloads hidden behind
  runtime checks, as in malware, are still reported.
- **Between under- and over-approximation.** CTADL is deliberately unsound. It reports flows
  the program text gives strong evidence for, accepting some false positives and negatives.
- **Language-independent core.** Every language is lowered to one small IR of assignments,
  loads, stores and calls; the analysis knows only that IR.
- **Defined in Datalog,** so the rules read as a specification and can be extended.

### Out of scope

- Dynamic analysis; proving a flow exists; proving no flow exists (soundness).
- Bug finding that is not about data flow (memory safety, type errors).
- Backward compatibility of commands, flags, model files or on-disk formats.

## 2. Concepts

| Term | Meaning |
| --- | --- |
| **Artifact** | An input: `.dex`, `.jar`, `.class`, APK/XAPK, a directory of C files, a native binary (via Ghidra p-code), .NET assemblies, Lua, PHP, Flowy (CTADL's test language), or a directory holding sources in several of these languages ([frontends.md](frontends.md#a-directory-in-several-languages)). |
| **Store** | Where CTADL keeps imports and projects, with their indexes, between runs. |
| **Import** | An artifact lowered to CTADL IR and saved in the store. An APK yields sub-imports for its native libraries, and a directory holding several languages one sub-import per language; those share globals by name, but their calls into each other are not connected. |
| **Project** | A named set of imports indexed together. |
| **Index** | A project's query-independent analysis result: resolved calls and function summaries. |
| **Summary** | How data flows between a function's formals (and return), and between them and the globals it reaches, as pairs of access paths. |
| **Global** | A variable a program declares outside any function, written `$name` ([ir.md](ir.md#globals)). One variable for the whole project, shared by every function and every program that declares the name. |
| **Access path** | A variable followed by a path of fields, offsets, `deref` and `#value` (`x.f.g`, `p.[8].deref`); the unit of taint. Defined, with the IR's semantics, in [ir.md](ir.md). |
| **Port** | The part of a matched program element that a model attaches to: an argument, the return, or an access path through one. |
| **Sanitizer** | A port, of a function or of one call site, whose value as the caller sees it after the call is safe for every sink: a flow path that crosses the call onto it is not reported. Declared by a model; see [query.md](query.md#sanitizers). |
| **Query** | What a run of `ctadl query` reports: one path, or one per source, per sink or per connected pair, between the sources and the sinks it selects: all of them, or those of some kinds. A model file states it; with none, a run reports one path. Defined in [query.md](query.md). |
| **Model generator** | A declarative rule that finds program elements and attaches sources, sinks, sanitizers, propagations or bridges. See [portcullis.md](portcullis.md), a guide to the current model language, not part of this spec. |

## 3. Requirements

### 3.1 Functional

**Import**

- F1. Lower each supported artifact kind to one IR, preserving data flow, calls (direct,
  virtual, indirect), constants, control flow and exceptions, with a source location (line or
  address) for every instruction.
- F2. Import an APK or XAPK whole, with its native libraries for one chosen ABI.
- F3. Persist imports, so an artifact is imported once and indexed many times; reject imports
  in an older format with a request to re-import.

**Index**

- F4. Index any set of imports as one project, resolving calls across them, with a
  selectable precision/cost trade-off for virtual and indirect calls (class hierarchy
  analysis, hybrid inlining, or a mix).
- F5. Link Java `native` methods to their implementations (by `Java_…` symbol and
  `RegisterNatives` tables), mapping arguments across the JNI ABI.
- F6. Model Android inter-component communication (intents and their receivers).
- F7. Reuse summaries from a separately indexed project (`--summary`).
- F8. Apply shipped per-language default models, user models on top, or user models alone.

**Query**

- F9. Find flows from sources to sinks given by model generators, and report as SARIF the
  paths a query asks for: one path, one per source, one per sink, or one per connected pair,
  each over all the sources and sinks or those selected by kind, each step located in the
  artifact. A source or sink needs no kind. Report, by the same forms, where the taint of the
  sources is absorbed: the arguments of calls to functions with no body and no model that it
  reaches (`query(source -> each absorbing);`), as `C0007` results, with no sink needed.
- F10. Check model files against imported programs before indexing, reporting generators and
  ports that match nothing.
- F11. Make a vacuous run visible: a query that could not be answered, or whose endpoints
  matched nothing, says so in the SARIF and exits non-zero, and a query a side of which selects
  none of the matched endpoints says so in the SARIF.

**Inspection**

- F12. Inspect the store, print imported IR, report call-graph statistics, and dump the index
  and taint graphs (Graphviz). Compare two index runs table by table, by content
  (`ctadl diff-index`), and two SARIF files by content: their results, execution notifications,
  invocation status and the query each run answered (`ctadl diff-query`), for two runs of
  `ctadl query` on one index: instruction ids, which an index numbers for itself, are compared,
  and nothing is promised of files from two indexes. By default the `C0001` path results are
  compared as the set of connections they give: each path result's `source` and `sink`, cut down
  by the form of the recorded query to the pair under `each -> each`, the source under
  `each -> any`, the sink under `any -> each`, and nothing under `any -> any`, so that only
  whether a file has a path is compared. The `C0007` absorbing results of an absorbing query are
  compared the same way, each's `source` and the callee and argument of its `absorbed`, cut down
  by the form. Labels, interior steps, `callSitesReached`, `flowPathLength` and how many results
  give one connection are ignored, as are the kinds on source and sink results and the count of
  paths with no code flow: the equivalence of outputs of [query.md](query.md), under which two
  correct outputs of one query on one index compare identical. The default refuses a file with a
  path result that lacks `source` or `sink`, or whose recorded query lacks its form, as an older
  `ctadl query` wrote, and one with an absorbing result that lacks `source` or `absorbed`;
  `--strict` accepts both, and compares every result whole.
- F13. Run import, index and query in one command (`ctadl go`).

**Experimental**

- F14. Stand in for a native library with hand-written summaries of its `native` methods
  ([jni.md](jni.md#summarizing-a-library-by-hand)): write the skeleton of a Flowy file for a
  Java import's `native` methods and the bridge rules that link it (`ctadl stub-natives`), and
  report a Flowy file's errors, its statements that do nothing, and the summaries each function
  ends up with (`ctadl check`).

### 3.2 Non-functional

- N1. **Scale.** Index real Android apps and large binaries on one workstation: large
  relations may spill to disk, and indexing may use many threads.
- N2. **Precision over volume.** Keep false positives down where it is affordable, and make
  every precision/cost knob explicit and recorded with the index.
- N3. **No silent loss.** Whatever the analysis drops (an unresolved call, an unlinked native
  method, an unmatched model, a possibly stale summary) is reported in the log or SARIF. A
  quiet result must not be mistaken for a clean one. An index whose fixpoint stopped at its
  time or memory limit is saved and queryable, but says so in its notifications, which every
  query on it carries, and names the functions, if any, that held most of its rows.
- N4. **Traceability.** Every finding, and every step of a flow, points back to the artifact
  it came from: a file, line and column for source code, an address for a binary. Locations
  survive every IR pass, and a location that cannot be confirmed against the artifact is
  flagged, not guessed.
- N5. **Reproducibility.** An index records the options it was built with, including its time
  and memory limits, whether it reached its fixpoint and, if not, which limit stopped it; known
  non-determinism, including where a run with a limit stops, is documented
  ([debugging.md](debugging.md)).
- N6. **Extensibility.** A new language needs only a front end producing IR (and a VMT); SSA,
  summaries, models and output come for free. New library behaviour or endpoints need only
  model generators; new analysis needs only Datalog rules.
- N7. **Clear errors.** User mistakes (a malformed model, a stale import, a missing
  toolchain) produce a message that says what to do.
- N8. **Portable.** One self-contained `ctadl` binary for macOS and Linux; optional tools
  (Ghidra for binaries) degrade gracefully when absent.

## 4. Design

### 4.1 Pipeline

```
 artifact ──import──▶ IR + source info ──index──▶ facts + summaries ──query──▶ SARIF
            (front end)   (store)       (SSA, codegen,    (store)    (taint search,
                                         Datalog fixpoint)            formatter)
                            ▲                   ▲                         ▲
                            │                   │                         │
                         models: propagation, bridge, dispatch      models: sources, sinks, sanitizers, query
```

Each stage reads only what the previous one saved, so stages can be rerun and debugged
separately.

1. **Import.** A front end lowers the artifact to CTADL IR (`ctadl-ir`, defined in
   [ir.md](ir.md)), a control-flow graph of assignments and calls over access paths, checks it
   with the IR verifier, and writes it to the store with a virtual method table (class
   hierarchy, symbols) and a source-info database.
2. **Index.** A fixed pass pipeline (dead temporaries, copy coalescing, stack-slot promotion,
   SSA, copy propagation) runs over the project's imports; each pass is correct, or an
   approximation, with respect to [ir.md](ir.md)'s semantics. Codegen turns IR, call-resolution policy and
   propagation models into Datalog facts; the index engine runs them to fixpoint, producing
   the call graph and summaries, saved as parquet.
3. **Query.** Source, sink and sanitizer models are matched by name and signature against the
   programs, then resolved against the index to call sites and access paths. The query engine
   answers the run's query with a search over the index, which takes no step a sanitizer cuts,
   and the formatter maps the paths it found to source locations and writes SARIF. Query
   results are not persisted.

### 4.2 Analysis

- **Engines.** Index and query rules are written as Datalog in Rust with
  [Ascent](https://s-arash.github.io/ascent/), and run on serial and parallel engines.
- **Semantics.** What the analysis computes is [ir.md](ir.md)'s least labeling: local flow is
  its assignment rules, flow- and path-insensitive, with order kept only as far as SSA keeps
  it. The engines approximate it, and every deviation is a row of the
  [approximations register](limitations.md#approximations-register), measured by
  `tests/integration/reference_parity.rs`.
- **Field propagation** is the forward and backward rules of [ir.md](ir.md#assignment) applied
  to a path's suffixes.
- **Finite access paths.** Propagation builds only paths from the program text, from models,
  and one-level concatenations of a model path with a program path (never of two program
  paths), closed under [ir.md](ir.md#normal-form)'s normal form and with `p.#value` for every
  member. This makes the fixpoint terminate (`x = x.next` would otherwise build
  `x.next.next...` forever) and is the main source of unsoundness. Which paths the program text
  has depends on how loads compose within a block, so a flow can depend on block structure
  (the `admissible paths` row of the
  [approximations register](limitations.md#approximations-register)).
- **Summaries.** Local flow between paths rooted at a function's formals, its return and the
  globals it reaches becomes a summary, instantiated at each call site by substituting actuals
  for formals. Calls and returns stay matched, and cost grows with the program, not with
  calling contexts. A flow inside a function, or a call's resolution, that holds only under a
  condition on the function's formals (which function, class or key a formal holds; see
  hybrid inlining, below) is saved with its condition, in tables of its own (`cond_edge`,
  `cond_call`, `cond_guard`). A pass after the fixpoint saves, for each call, how the caller
  meets each guard of the callee those conditions need: outright, or under a condition on the
  caller's own formals (`settle`). The query takes these flows and calls only on paths
  consistent with their conditions ([query.md](query.md#sets)).
- **Deep reads.** A model can say that a result is computed from a whole object: `y.d <-* x.s`
  gives `y.d` the labels of `x.s` and of every path under it, at any depth, and nothing to
  `y.d`'s own fields ([ir.md](ir.md#models)). The index instantiates a deep summary at each
  unconditional call as a deep read between the call's vertices, and treats its result as a
  fresh root of the caller, which ordinary flows carry like a formal; where that root reaches
  the caller's return, a formal or a global, the caller gets a deep summary of its own, so
  `r = o.toString(); return r;` summarizes as reading all of `o`. Only this one join computes
  "under", over paths the function already reached, so a deep read adds no access path
  beyond those its ports name. Per function, its rows are bounded by the deep reads at the
  function's calls times the formal and global paths the function reaches. Without deep
  models every new relation is empty and the index's results are unchanged. The query steps
  from a tainted path to the destination of each deep read whose source port is a prefix of
  it, forward only.
- **Globals** are shared by every function ([ir.md](ir.md#globals)) and are analyzed
  compositionally too: a flow between two globals holds wherever it occurs, so it is computed
  once for the program, not carried in the summary of every function that reaches it.
- **Call resolution.** Call targets (receiver types, function pointers) flow as data, and a
  target reaching an indirect call resolves it, so call graph and data flow share one
  fixpoint. Virtual calls go through a ladder: super calls, dispatch models, class hierarchy
  analysis for sites with few targets, and an implementation of hybrid inlining for the rest.
  Hybrid inlining is the compositional answer to virtual calls: a flow that depends on a call
  target passed in as a parameter is kept in the summary, and applied at the callers that pass
  that target. The summary is still computed once, without knowing the callers, and context
  sensitivity appears only where needed.
- **Aliasing** is [ir.md](ir.md#assignment)'s backward rule. The index implements it as a local
  Andersen-style analysis of each formal's and global's copy aliases, so a store through an
  alias still yields a summary (`l = p1; l.f = p2` gives `p2 -> p1.f`), and the query as a
  backward hop along whole-variable copies; both are restrictions or widenings of the rule
  recorded in the register.
- **Queries** meet forward from sources and backward from sinks. A reported path leaves
  functions through returns before entering them through calls, so it respects call/return
  matching, except across a global, which connects any two functions.
- **Cross-language.** The JNI bridge and Android intent handling (`ctadl-ascent/src/languages`)
  add call edges between a project's programs.

### 4.3 Models

A model generator selects program elements (functions or individual call sites), optionally
limited to some imports and filtered by name, signature and structure, and attaches one or
more of these to a port of each match:

- a **source** or **sink**, optionally annotated with kinds the user chooses. Heads on one
  port give one source or sink carrying all their kinds, possibly none;
- a **propagation**: how data flows through a function, standing in for code that is absent
  or too costly to analyze. It is a copy or a store between two ports, or a **deep read**
  (`return.#value <-* arg(0)`), which reads everything under its source port into one
  destination: the model for `toString`, `hashCode` or a serializer. Deep reads come only from
  models; no front end emits one;
- a **bridge**: a call edge the code does not show (a callback, a framework hook, a call into
  another import). Like a call, it maps formals and returns and nothing for globals, which both
  sides already share;
- a **dispatch**: the targets a virtual call resolves to, replacing call resolution there. Its
  summary flows may be deep reads too;
- a **sanitizer**, on the return or an argument: what the call hands back there is safe for
  every sink. It has no kind. A flow path that crosses such a call onto the port, by the
  call's summary, a propagation or a return out of its body, is not reported. A sanitizer on a
  function applies at a call only when every resolved target carries one. It cuts only the
  crossings the flow path itself takes, not a call hidden in another function's summary, so a
  wrapper is declared a sanitizer itself.
  And it cuts only an edge the index has: a function with no body and no propagation already
  stops every flow, for every sink, so a sanitizer on it cuts nothing until a propagation says
  what flows through it. Guards and validators, which act through branch conditions, are not
  sanitizers.

Propagation, bridge and dispatch models are consumed at index time; sources, sinks and
sanitizers at query time, so a sanitizer leaves the index unchanged. A model file may also
state the run's query, at most one among the files a run loads: one path in all, or one per
source, per sink or per connected pair, from the sources one side selects to the sinks the
other selects, all of them or by kind. With no query a run reports one
path from some source to some sink ([portcullis.md](portcullis.md#queries)). A kind changes
what is reported only through a query that selects by it, and a side that selects by kind never
selects a source or sink with no kind. The built-in defaults, per language
in `ctadl-ascent/src/models/defaults`, declare no source, sink, sanitizer or query.

### 4.4 Source info

Each IR instruction carries a span id into its import's source-info tables, which map it to
a byte range in a file of an original artifact, recorded by path and content hash. Front ends
record spans as they lower, and IR passes carry them along. The formatter resolves spans to
SARIF locations. For a text file it rereads the file, checks its hash, and computes line and
column. For a binary it uses the absolute and section-relative address. Every location also
gets its enclosing function as a logical location. A text file that is missing, or whose hash
no longer matches, falls back to a byte offset and a notification. Each location points to a
SARIF artifact entry carrying the content hash, so a consumer can check that the artifact in
front of them is the one that was analyzed.

### 4.5 Output

One SARIF output, one run, and three rules: `C0001` source-to-sink paths, one result per path
the query asks for, and `C0003`/`C0004`, one result per matched source and sink with its kinds
as `taintLabels`. A query whose right side names `absorbing` has `C0007` absorbing results in
place of `C0001`, and lists the `C0007` rule beside the other three. A path result has a code
flow with a step at each call the path passes through, and, for a source or sink on a global,
a `source` or `sink` step where a function first takes the taint out of it or last puts it in,
at a call's line or with the function's logical location only; each step carries its tainted
vertex as `taintVertex`, and each step but the source's and the sink's carries either `callee`,
the function entered or returned from, or `summarized`, where the path crosses the call by a
summary or a model. A call crossed by a summary shows
nothing of the callee's body, whatever language the body is in. A path with no step is still
reported, without a code flow. The result carries the kinds of the path's
source as `taintLabels` and those of the sinks on its last vertex as `sinkLabels`, each a sorted
array, empty when that end has none, and, with a code flow, its vertices at its location as the
array `taintVertices`. No message names a kind. It names its source and sink as `source` and
`sink`, each the end's vertex, owner, caller when it is at a call, and physical locations, and
for the source whether it saturates, as that source's or sink's own result does; a source result
carries `saturating` too. The run records the query it answered in its `query` property, with
`eachSource` and `eachSink`, whether each side of it is `each`, and `sanitizerSites`, the number
of sanitizer sites it applied, when there is one. A sanitizer adds no result and no property to
a flow path result. `CTADL0xxx` notifications report on the run itself, among them each sanitizer
rule that cuts nothing, and why.

A `C0007.absorbing-function` result, `kind: "review"` and `level: "none"`, is a flow path from a
source to argument `k` of a call to a callee with no body and no model, by the test of
`CTADL0111.call-without-body`: one result per absorption, the callee and `k`, that the query's
form asks for. Its message is `Taint reaches argument {k} of {callee}, which has no body and no
model`. It carries `source`, `taintLabels` and `sourceFunctions` as a `C0001` result does, and
no `sinkLabels`, `sink` or `sinkFunctions`. In place of `sink` it has `absorbed`: the absorbing
vertex reached, its owner `function {callee}`, the function holding the call as `caller`, the
call's physical locations, `callee` and `argument`. Under `each absorbing` it also has
`callSitesReached`, the number of calls to the callee whose argument `k` its search reaches. It
has no code flow and no `taintVertices`, but `flowPathLength`, the number of steps of its flow
path, and it is located at the call. An absorbing run needs no sink: when no absorption is
reported its `C0007` status result reads the sources alone, and it writes neither `CTADL0003`
nor `CTADL0007`, the errors that fail a sink run with no sink.

A file written by an older `ctadl query` may hold the rules `C0002`, `C0005` and `C0006`, a
`C0007` result of kind `informational` with a `taintedFormals` map in place of a flow path, or
come from one of the SARIF profiles that build had; this one writes none of these.
[query.md](query.md) states what the `C0001` and `C0007` results guarantee.

The file is compact JSON, with no whitespace between tokens; `ctadl query --pretty` (or
`ctadl go --pretty`) indents it, and `jq . FILE` pretty-prints a compact one. The
`notifications.sarif` that import and index write is always compact.

### 4.6 Storage

The store, `--store`, else `$CTADL_STORE`, else `$XDG_STATE_HOME/ctadl`, holds `imports/` and `projects/`. An import is
IR and VMT (`bitcode`) plus source info (parquet), stamped with a format version. A project
holds its import list, index configuration, and index facts and summaries (parquet,
inspectable with DuckDB; see [debugging.md](debugging.md)).

## 5. Verification

- Per-crate unit and integration tests (`cargo test`), including front-end lowering tests
  that run the engine.
- Golden tests for readers and front ends (`xtask`).
- A nightly regression suite (`cargo xtask regression`, or the `regression` flake check):
  small programs in every front end, each with a known answer (the source lines a flow must
  reach), built with real toolchains (javac, dx, gcc, Ghidra, the Android SDK) from Nix.
  After the cases, it checks `ctadl diff-index`'s per-table counts on the indexes they wrote
  against an independent DuckDB query.
- Machine-checked proofs (Verus, the `verus` flake check, run nightly) of the cores of
  `ctadl diff-index` and `ctadl diff-query`, for inputs of any length: the merge that compares
  two sorted sequences as multisets reports exactly the values whose counts differ, with those
  counts, once each (`multiset-diff`); two instructions, on either side, get one name exactly
  when they have one set of input facts (`index-canon`); a SARIF run's canonical
  results are unchanged by reordering what SARIF leaves unordered or renumbering its logical
  locations, and are sorted by a total order, so the merge reports nothing exactly when two
  files hold the same canonical results (`sarif-canon`), a path result's `source` and `sink`
  among what the canonical form compares; and the sequence of pairs formed for a file is
  sorted and without repeats, and the merge of two such sequences reports exactly the pairs in
  one and not the other, each once, so nothing exactly when the two sets are equal
  (`sarif-canon`). The default comparison forms each file's connections, as pairs of numbered
  ends, with that code.
- Metamorphic tests of `ctadl diff-index` on real indexes: shuffled rows, split row groups,
  renumbered function, instruction, span and import ids, and opposite interning orders report
  no difference; a deleted row or two swapped call targets are reported as exactly that.
- Metamorphic tests of `ctadl diff-query` on real `ctadl query` output: shuffled arrays
  (notifications included), renumbered logical locations and changed message text
  (notifications' included) report no difference; a deleted or duplicated result, two swapped
  steps of a flow, a changed line, a notification's changed level or property, a changed
  `executionSuccessful` or `exitCode`, and a run's query with a changed text, a name given or
  the query removed are reported as exactly that, under `--strict`; a changed count of the
  query's results is not. In the step properties `ctadl query` writes, a changed `taintVertex`,
  another instruction id in one included, a changed `callee` or a removed `summarized` is
  reported under `--strict`. A changed label or end of a path result is reported under
  `--strict`. By default: a file against itself reports as many connections as an independent
  reading of its `source` and `sink` gives; shuffled arrays, a duplicated path result, a path
  result deleted whose connection another gives, swapped steps, a changed line, another route
  between the same ends, and a changed label of a path, source or sink result report no
  difference; a path result deleted with its connection, and a changed end, are reported as
  exactly the connections they remove and add, also where the lost path comes from one of two
  calls of a source whose ends differ only in their instruction id; a changed notification,
  status or query and a deleted result of another rule are reported as `--strict` reports them
  once the path results, the labels of source and sink results and the count of paths with no
  code flow are left out; a path result without `sink` is refused, naming the file and
  `--strict`; and the connections follow the form, so under `any -> any` changing every end
  reports nothing. A file whose `taintVertices` is an object keyed by label, as an older
  `ctadl query` wrote it, compares equal to one with the same vertices as an array.
- Tests of the query's contract: for each of the four forms, bare and selecting by kind, the
  reported paths are checked against an independent table of which sources reach which sinks,
  under a model with kinds and under one with no `kind`.

## 6. Known limitations

See [limitations.md](limitations.md). Also:

- Only context-free summaries cross a `--summary` boundary, with the summary project's deep
  summaries and its program-level flows between globals.
- A native method that fails to link produces no flow and no error, only a JNI bridge log line.
- The formatter does not yet check source hashes (a file edited since import gets wrong lines,
  and a missing one fails the query), and SARIF does not yet carry artifact hashes.
