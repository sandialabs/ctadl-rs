# Global steps: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This makes a move of a flow path through a global a step in the query
engine's "at least one step" rule, as a call is, and places the ends of a flow path that runs
from or to a global in its SARIF code flow: a global source's code flow opens with a `source`
step where a function first takes the taint out of the global, and a global sink's closes with
a `sink` step where a function last puts it in. A move through a global in the middle of a flow
path writes no step, as now. The index does not change. It must stay consistent with
`docs/spec.md` (the index and query model), `docs/query.md` (the query's contract) and
`docs/ir.md` (G1-G8). It changes `docs/query.md`'s definition of a step (R1, R18). It does not
sequence the work.

## Background

Measured on main 5eb608713 (release build; scratch files are named in the ticket's checkpoint).

- **A global is a variable of the global frame.** Every global key of the query engine's graph
  lives in one pseudo-function, `GLOBAL_FRAME` (`ctadl-index/src/facts.rs:1078`), whose block
  comes last in sweep order (`ctadl-ascent/src/query_engine/compact.rs:21-25`). An edge of the
  graph is `FlowEdge::Global` when its two ends are in different blocks
  (`ctadl-ascent/src/query_engine/compact.rs:894-896`), so a `Global` edge is any move between a
  function's variable and a global. It carries no instruction:
  `FlowEdge::{Intra, Call(site), Return(site), Global}` (`ctadl-index/src/facts.rs:1839-1848`).
- **Where `Global` edges come from.** All of them come from `assign` rows with one global end:
  - a direct read `x = $g.q` or write `$g.p = x` of a function body;
  - a call's effect on a global by a summary or a model, or a global passed as an actual. The
    global stands for itself at the call (`ctadl-index/src/facts.rs:1380-1388`), so the row is
    between a call-argument variable, whose key holds the call's instruction, and the global;
  - the step from an endpoint's own key to its homed key, when the endpoint's variable is a
    global and its function is not the frame (`ctadl-ascent/src/query_engine/compact.rs:1070-1113`).
    That is not a read or a write.

  The graph builds forward, load back-flow and object-hop steps from these rows
  (`ctadl-ascent/src/query_engine/compact.rs:910-1035`).
- **Global-to-global flows are edges of the frame.** A flow from one global access path to
  another that a function's body derives is no function's summary (G6). The index engine writes
  it under `GLOBAL_FRAME` (`ctadl-index/src/index_engine/mod.rs:2354-2360`, `:2383-2386`), and it
  is also the `global_flow` table (`ctadl-index/src/index_engine/mod.rs:1139-1145`). Both of its
  ends are in the frame's block, so in the query engine it is an `Intra` edge. The function that
  derived it is not recorded.
- **The instruction is dropped when the index engine starts.** Codegen gives every `assign`
  fact its site `(function, instruction)` (`ctadl-ascent/src/codegen/mod.rs:1008`).
  `EngineInput::new` keeps only the function (`ctadl-index/src/index_engine/mod.rs:2973-2979`),
  and the output `assign` table is `(func_id, dst_var, dst_path, src_var, src_path)`
  (`ctadl-index/src/facts/schema.rs:135-138`).
- **The step rule.** `docs/query.md:65-74`: a reported flow path must have a step, a move
  across a call. In the query engine, a state started on a vertex that is both a selected
  source and a selected sink carries that vertex as its origin, and only a `Call` step, a
  `Return` step or a summary step between two arguments of one call clears it
  (`ctadl-ascent/src/query_engine/compact.rs:1408-1516`; the `summary` test at `:1499-1503`
  excludes every `Global` edge). A `Global` edge keeps the origin, and `docs/query.md:120-123`
  states that a route back to a source's vertex whose only crossing is a summary's effect on a
  global is no flow path.
- **The code flow.** The formatter opens a code flow with a `source` step at each source
  endpoint's call site (`ctadl-ascent/src/query_engine/formatter.rs:2680-2697`, using
  `endpoint_sites_of` at `:3056-3066`), writes a `call` or `return` step for each `Call` or
  `Return` edge (`:2720-2745`), a `call` step where the flow path lands on a call-argument
  variable (`:2763-2798`), and closes with `sink` steps (`:2801-2818`). A `Global` edge writes
  nothing. A source or sink on a global has no call site, so it gets no step
  (`docs/debugging.md:506-510`).
- **The result's ends.** A flow path result's `source` and `sink` properties name the endpoint, and
  for a global endpoint its physical locations are the global's declaration spans
  (`ctadl-ascent/src/query_engine/formatter.rs:3264-3316`, `:2279-2348`). They match the
  endpoint's `C0003`/`C0004` result (`docs/query.md:276-285`).
- **Reproductions** (from php-global-source-step; scratch, as above):
  - C: `char *secret;` read in `get()` at line 4 and returned to `sink(x)`. Code flow:
    `call call-arg(3, -1) in get` (line 8), `sink call-arg(4, 0) in sink` (line 9). No step at
    line 4, no `source` step.
  - Lua: `local y = secret` (line 2) in `f`, returned to `print`. Code flow: `call` (line 5),
    `sink` (line 6). The `source` property spans the whole chunk, lines 1-6.
  - PHP: `$a = $_GET['a']` in `f` (line 3) echoed, and `$b = $_GET['b']` in `g` (line 7)
    returned to `echo g()` (line 11). The flow paths are `sink` at line 4 alone, and `call`
    then `sink` at line 11. Both give their `source` as line 3, the first use of `$_GET` in the
    import (`global_ref`, `frontends/ctadl-php/src/lib.rs:1396-1402`).
  - wp-admin: 227 flow paths, none with a `source` step; 51 have the `sink` step alone. Their
    `source` properties name 3 lines: 117 `$_POST` at admin-ajax.php:165, 56 `$_REQUEST` at
    admin-ajax.php:31, 54 `$_GET` at about.php:381.
  - All of WordPress: 2128 flow paths, none with a `source` step; 62 have one step.
- **Tests.** The Lua, C, pcode, JVM/Dex and JNI runners require a code flow with a `source` and
  a `sink` step (`xtask/src/assertions.rs:166`, e.g. `xtask/src/regression.rs:1611`). The PHP
  runner does not (`xtask/src/regression.rs:1666-1736`). The PHP oracle comparator keys a flow
  on the `source` property's line (`xtask/src/oracle/mod.rs:197-224`).

### Sizes (main 5eb608713)

Rows of `assign` with exactly one global end, outside the frame, split by the other end:

| Input | IR bytes | `assign` rows | direct (local) | at a call (call-argument) | frame rows | IR read/write instructions |
|---|---:|---:|---:|---:|---:|---:|
| wp-admin (PHP) | 4,690,864 | 253,100 | 45,688 | 4,814 | 767 | 71,903 |
| WordPress (PHP) | 15,993,180 | 1,182,998 | 65,535 | 78,498 | 3,035 | 102,015 |
| Telegram (Dex, no native libs) | 224,256,061 | 13,857,990 | 103,889 | 252,346 | 3,629 | not counted |

"IR read/write instructions" counts the `assign` and `store` lines of `ctadl inspect --dump-ir`
that name a global, before SSA. One row of `assign` with a function-global end and no
call-argument end stands for 1.57 (wp-admin) and 1.56 (WordPress) such instructions on average,
the rest being instructions with the same content after SSA, or lines a row does not keep. A
row with a global at both ends outside the frame is rare: 1 in wp-admin, 1 in WordPress, 0 in
Telegram (a conditional global-to-global summary applied at a caller,
`ctadl-index/src/index_engine/mod.rs:2535-2555`).

Peak physical footprint, each run under its own hold of `measure.lock`, `memguard 32`,
`/usr/bin/time -l`; budget is 100x the IR bytes:

| Run | Wall (s) | Peak | Budget | Peak / budget |
|---|---:|---:|---:|---:|
| wp-admin import | 1.10 | 225.7 MB | 469.1 MB | 0.48 |
| wp-admin index | 0.69 | 206.4 MB | 469.1 MB | 0.44 |
| wp-admin query (2 runs) | 0.60, 0.61 | 151.8, 154.9 MB | 469.1 MB | 0.32, 0.33 |
| WordPress import | 5.41 | 911.0 MB | 1.599 GB | 0.57 |
| WordPress index | 5.69 | 1.116 GB | 1.599 GB | 0.70 |
| WordPress query (2 runs) | 4.58, 4.29 | 788.4, 784.7 MB | 1.599 GB | 0.49, 0.49 |
| Telegram query, `source -> each sink` (2 runs) | 26.51, 24.24 | 4.405, 4.362 GB | 22.43 GB | 0.20, 0.19 |

No run was over budget. The Telegram index (peak 16.6 GB, 0.74x, measured by qsan-baseline at
93020c292) was reused, not rebuilt: the index format is the same (version 8). The
implementation rebuilds it at its baseline, because the index engine changed after 93020c292
(deep reads #311, absorbing searches #315).

## Terms

| Term | Meaning |
|---|---|
| **Global step** | A move of a flow path along an `assign` row of a function `f` with exactly one global end. A *read* moves the taint out of the global; a *write* moves it into the global. |
| **Frame edge** | An edge of the global frame: a flow between two global access paths, with no function (G6). |
| **Unattributed step** | A move of a flow path along a frame edge. The index does not record which function made the flow. |
| **Global endpoint** | A source or sink on a global's vertex. It has no call site. |
| **Take-out step** | Of a flow path from a global source: its first step from a vertex on a global to one that is not. Its *function* is the destination's. |
| **Put-in step** | Of a flow path to a global sink: its last step from a vertex not on a global to one on a global. Its *function* is the source's. |

## Requirements

### The query engine

- R1. **A global move is a step.** In the "at least one step" rule of `docs/query.md`, a
  global step and an unattributed step each count as a step, as a move across a call does. So
  a source and a sink on one global vertex are connected by a flow path that reads the global
  and writes it back, with no call between. The absorbing searches follow the same rule: an
  absorbed variable's access paths are home until a step across a call or a global step.
- R2. **What is not a step.** The move from an endpoint's own key to its homed key is neither a
  global step nor a step, as now. Nor is a move backward along a row with a global end: the
  load back-flow and the object hop to a global go across no call, so a field taint on `x`
  with `x = $g.q` does not reach itself by the hop to `$g.q` and the read back
  (`docs/query.md:72-74`).
- R3. **The search is unchanged otherwise.** Which states the search discovers, and in which
  order, changes only through R1 (fewer states keep an origin). The search graph's edge arrays
  and `SearchState` keep their sizes.
- R4. **No `.*` widening.** No access path is widened to `.*` or to any wildcard, and no new
  access path enters the access path set (`paths`).

### The code flow

- R5. **A global source opens at its take-out step.** The code flow of a flow path from a
  global source opens with a `source` step at its take-out step: message
  `source <vertex> in <function>`, where `<vertex>` is the step's vertex on the global and
  `<function>` the step's function, `kinds` `["taint"]`, and the property `taintVertex` only,
  as a call-site `source` step has.
- R6. **A global sink closes at its put-in step.** Likewise, the code flow of a flow path to a
  global sink closes with a `sink` step at its put-in step, `sink <vertex> in <function>`.
- R7. **Where an endpoint step is placed.** When the step's function end is a call-argument
  variable `call-arg(i, n)` (a call's effect on a global, by a summary or a model, a global
  passed as an actual, or a call's return written to a global), the step is at call `i`'s
  location, and it takes the place of the `call` step the code flow would write there.
  Otherwise its location has the function's logical location and no physical location: the
  index keeps no instruction for a direct read or write (see *Deferred*).
- R8. **Other global moves write nothing.** A move through a global in the middle of a flow
  path, an unattributed step, and an endpoint's own-to-homed step write no step, as now.
  Sources and sinks at a call site keep their `source` and `sink` steps as now.
- R9. **Code-flow integrity.** Every reported flow path's code flow has a `source` step and a
  `sink` step (`xtask/src/assertions.rs:166`), a global endpoint's included, in every
  language whose regression runner checks it.
- R9a. **A path with any step has a code flow.** A flow path has a code flow when it has any
  step, a step with no line included. Its primary location is its last step with a line, or
  with none its sink's logical location, as now for a path with no code flow. `CTADL0103`
  counts the paths with no step at all.
- R10. **The result's ends do not change.** A flow path result's `source` and `sink`
  properties, and the `C0003`/`C0004` results, are as on main: a global endpoint is placed at
  its declaration, and a global with no declaration has only its logical location.

### Languages

- R11. **Every front end that declares globals gets R1 and R5-R7**, with no front-end
  change beyond R12: JVM and Dex (static fields), CIL (static fields), C (`$g.deref`), pcode
  (`$<import>::ram` cells), Lua (`$_ENV` names and cell globals), PHP (superglobals,
  `$GLOBALS`, function statics, static properties), Python (module names on `$python`) and
  flowy.
- R12. **A PHP superglobal has no declaration.** The PHP front end declares `$GLOBALS`,
  `$_SERVER`, `$_GET`, `$_POST`, `$_FILES`, `$_COOKIE`, `$_SESSION`, `$_REQUEST` and `$_ENV`
  with no span, so an endpoint on one has only a logical location, not the first use of its
  name in the import. Every other PHP global keeps the span it has now.

### Index and tools

- R13. **The index does not change.** No table, relation or rule of the index engine changes,
  and the index format stays version 8. `ctadl diff-index` reports no difference from main on
  wp-admin and WordPress.
- R14. **`ctadl diff-query`** compares the new endpoint steps under `--strict` by `kinds`,
  location (a logical-only one included) and `taintVertex`, as it does other steps. Its default
  comparison, the ends of flow path results, is unchanged (R10).
- R15. **The PHP oracle keeps flows with no source line.** The oracle comparator keeps a
  reported flow whose `source` property has no line, with no source line, so it is compared
  on its sink line and argument alone, as an oracle flow with no source line is.

### Tests

- R16. **check-all passes.** The PHP regression runner checks code-flow integrity
  (`codeflow_connects_source_and_sink`) on every case that expects a flow, as the Lua runner
  does. Every regression expectation that changes (a code-flow line in `expected_lines` or
  `unexpected_lines`, a SARIF fixture) is listed for the user with its cause.
- R17. **The reproductions are regression cases.** The PHP case's two flow paths open with a
  `source` step in `f` and in `g` naming `$_GET`; the C case's with a `source` step in `get`
  naming `secret`; the Lua case's with a `source` step in `f` naming `secret`. Each asserts
  the step's message, not a line, by a new optional case-config key, `expected_steps`: the
  messages some code flow of the run must contain, checked by the PHP, Lua and C-source
  runners (the pcode runner, which shares a C case's config, ignores it: it names the global
  differently). Each fails on main.

### Documents

- R18. **The documents say it.** `docs/query.md` defines a step to include a global step and an
  unattributed step, drops the exception for a summary's effect on a global, and says an
  absorbing search's home ends at a global step too;
  `docs/debugging.md` says that a global source's code flow opens with a `source` step where a
  function first takes the taint out of it, and a global sink's closes likewise, with a line
  only when that happens at a call; that other moves through globals write no step; and that a
  PHP superglobal endpoint has only a logical location. `docs/flowy.md` F13 says a loop
  through a global is a flow path.

### Cost

- R19. **Query cost.** The query engine's peak footprint on wp-admin, WordPress and Telegram
  (`source -> each sink`) is within 2% of main's and its wall time within 5% (two runs each;
  Telegram's two runs on main differ by 9%, so its wall time is compared over more runs).
  Every run stays under 100x the input's IR bytes, as on main.
- R20. **Endpoint steps with no line are counted.** On wp-admin and WordPress, the number of
  reported flow paths whose `source` or `sink` step has no line is reported. It decides
  whether a later change gives global moves lines (see *Deferred*); this spec does not.

## Design

### D1. The step rule (R1, R2)

Whether a step clears the origin is decided where each successor is pushed, in
`successors_into` (`ctadl-ascent/src/query_engine/compact.rs:1423-1697`):

- The forward pushes built from `assign` rows (forward assign, address, saturating load;
  `:1542-1551`, `:1566`, `:1647`) and the deep read, built from `deep_assign` rows
  (`:1576-1599`), clear the origin when their edge is `Global`, as well as when they are a
  summary step, as now. The backward ones, load back-flow and the object hop
  (`:1615`, `:1628`), keep it (R2): off a function row's global they start from the
  endpoint's own key, in the function's block, so their edge is `Intra` anyway
  (`ctadl-ascent/src/query_engine/compact.rs:899-908`), and clearing them off a frame row
  alone would make the rule depend on where the row is.
- A push along a frame edge clears the origin too. Its edge is `Intra` (both ends are in the
  frame's block), so it is told apart by its source being a variable of the frame's block,
  which comes last in sweep order (`ctadl-ascent/src/query_engine/compact.rs:21-25`): one
  comparison of variable ids, with no bit added to `Target`.
- The pushes of an endpoint's own-to-homed step (the wildcard hit, `value_of_source`,
  `sink_of_value`, the saturating sink extension; `:1484`, `:1523`, `:1526`, `:1658`) keep the
  origin, though their edge may be `Global`. Their edge stays `Global`, so `state_after`
  (`ctadl-ascent/src/query_engine/search.rs:128`) still resets the call/return state on them.

The `summary` predicate (`:1499-1503`) is unchanged: it alone decides that a step onto a value
access path of an argument is a whole write (`ObjectScope::Whole`). A global step clears the
origin but is not a whole write, so a `Global` successor keeps the scope rule it has now. A
`Whole` successor still has no origin (`:1511-1514`). `assert_walk`
(`ctadl-ascent/src/query_engine/answer.rs:648`) accepts a global step and an unattributed step
as across, and the graph's test oracle (`compact.rs:2093-2095`, `:2149-2155`) learns which
steps clear the origin.

An absorbing search numbers its origins by variable (`SharedVertices::by_variable`,
`compact.rs:357-380`) and clears them at the same pushes, so a global step ends home there too
(R1).

### D2. Writing the endpoint steps (R5-R9a)

Nothing new is carried by the search or its edges: everything a step needs is on the reported
flow path. A path's sources are all on its start vertex and its sinks on its last
(`ctadl-ascent/src/query_engine/formatter.rs:2902-2917`), so a path's sources are all global
endpoints or none are, and likewise its sinks.

Before the step walk (`:2720-2745`), the formatter finds a global source's take-out step and a
global sink's put-in step from the path's vertices, by `FlowVariable::is_global`
(`ctadl-index/src/facts.rs:1399-1405`): the first step `i` with `nodes[i]` on a global and
`nodes[i + 1]` not, and the last step with the reverse. A frame edge or an own-to-homed step
has a global at both ends, so it is neither. The steps before a take-out step and after a
put-in step are all between globals, so they write nothing, and the endpoint step is first or
last.

- The take-out step is written as the `source` step, the put-in step as the `sink` step, with
  `StepCallee::Endpoint`, the word `source` or `sink`, and the vertex of its global end.
- When the step's function end is `call-arg(i, n)` (`call_arg_site`, `:2487-2491`), it is
  written by `push_site_step` (`:2592-2673`) at call `i`, as an endpoint step. The landing
  `call` step at that call-argument vertex (`:2763-2798`) is not written, so the endpoint step
  is not deduplicated against it.
- Otherwise a new writer puts it with a location that carries the message and the function's
  logical location, built as `endpoint_logical_location` builds a function's
  (`:3165-3198`), and no physical location.

The opening and closing steps of endpoints with a call site (`:2680-2697`, `:2801-2818`) are
unchanged.

A code flow is written when any step is (`:2820` writes one only when a step has a site), and
the result's primary location is the last located step's (`:3003`), else the sink's logical
location (`:3022-3029`); `path_stats.without_code_flow` counts paths with no step (R9a). A
step with no line resets the location dedup key; it does not change the last site.

The SARIF checks, `step_problem` in `xtask/src/assertions.rs:565-597` and its copy in
`ctadl-ascent/tests/integration/common.rs:546-580`, already accept a `source` or `sink` step
with `taintVertex` only; they need only accept one with no physical location, if they do not.
`codeflow_connects_source_and_sink` is unchanged.

### D3. PHP superglobals and the oracle (R12, R15)

`global_ref` declares a global at the node of its first use
(`frontends/ctadl-php/src/lib.rs:1395-1402`). For `$GLOBALS` (`:1578`, `:1961`, `:2016`,
`:2141`, `:2153`) and the names of `is_superglobal` (`:139-144`, used at `:2019`) it declares
the global with no span (`declare_global(name, None)`), as Python does for every global. The
formatter then gives the endpoint no physical location
(`ctadl-ascent/src/query_engine/formatter.rs:2279-2348` skips a global with no span), which
`ends_problem` accepts (`xtask/src/assertions.rs:364-500`; `physicalLocations` is optional,
`docs/query.md:280`). Function statics (`:1599`, at their `static` declaration), class
static properties (`:1950`) and closures (`:1407`) keep their spans.

`reported_flows` (`xtask/src/oracle/mod.rs:197-224`) now skips a result whose `source`
property has no line. It keeps it instead, with `source_line: None`, which `agree` matches
against any oracle source line (`xtask/src/oracle/mod.rs:78-85`).

### D4. Tests (R16, R17)

- The PHP runner calls `codeflow_connects_source_and_sink` for a case that expects a flow, as
  `run_lua` does (`xtask/src/regression.rs:1609-1612`).
- New regression cases from the reproductions: PHP (`nightly/tests/php`), C and Lua, each
  asserting its `source` step's message.
- Query engine unit tests: a source and a sink on one global, connected through a read in one
  function and a write in another, and through a frame edge (R1); an endpoint's own-to-homed
  step and a backward hop do not clear the origin (R2).
- Formatter tests: a global source's code flow opens with a `source` step in the reading
  function, with a logical location and no physical one; a global sink's closes with a `sink`
  step; at a call, the step is at the call (R5-R7); a path whose only steps have no line has a
  code flow (R9a).
- PHP front-end test: an endpoint on `$_GET` or `$GLOBALS` has no physical location, and one
  on a function static keeps its declaration (R12). Oracle test: a reported flow with no
  `source` line is kept and matched on its sink (R15).

### D5. What is not changed

- The index engine, its tables and the index format (version 8); `ctadl diff-index`.
- No front end changes but PHP's superglobal declarations (D3), and no import format change.
- The search graph's edge arrays, `Target` and `SearchState`.
- The result ends, `C0003`/`C0004`, and `ctadl diff-query`'s default comparison.

### Deferred

**Steps for global moves in the middle of a flow path.** A read or write of a global between
the ends of a flow path, and a frame edge, write no step (R8). Writing them (`read`/`write`
steps, and a step with no function for a frame edge) was the earlier scope of this spec; it
was narrowed to the ends, which is where the reported problem is.

**Lines for direct global moves.** Placing a direct read or write at its line needs the
instruction of an `assign` row, which `EngineInput::new` drops
(`ctadl-index/src/index_engine/mod.rs:2973-2979`). A new index table, `global_access(func_id,
insn_id, dst_var, dst_path, src_var, src_path)`, one row per direct read or write of a global
in a function body (at most the IR's global read and write instructions: wp-admin 71,903,
WordPress 102,015), written before the instruction is dropped, with the index format going to
9, would keep it. The graph would read it as it reads `call`
(`ctadl-ascent/src/query_engine/compact.rs:788-805`) and put the site on each direct `Global`
edge, in an adjacency of its own; when several instructions give one row, the lowest. A frame
edge would still have no function: the frame rule drops it
(`ctadl-index/src/index_engine/mod.rs:2354-2360`, `:2383-2386`), and a record-only relation
`frame_origin(f, g, p1, h, p2)` written beside it could keep it. R20's count decides whether
either is worth doing.

## Concerns

None.
