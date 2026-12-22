# Logging

`RUST_LOG` is the only verbosity knob, in both directions. There is no `-q` flag and no
`-v` flag.

| Want                                   | Run                          |
| -------------------------------------- | ---------------------------- |
| More: internals, per-item detail       | `RUST_LOG=warn,ctadl=debug`  |
| Even more                              | `RUST_LOG=warn,ctadl=trace`  |
| Default: phase status plus warnings    | *(unset)*                    |
| Less: warnings only, no status         | `RUST_LOG=warn`              |
| One module only                        | `RUST_LOG=warn,ctadl_ascent::languages::jni=debug` |

Keep the leading `warn,` in each of these. `RUST_LOG=debug` on its own turns *every*
dependency up to `debug` too, which buries CTADL's own output under datafusion's and
Ghidra's; `warn,ctadl=debug` raises this project alone and leaves everything else at
`warn`. The `ctadl` prefix matches every crate here whose name starts with it
(`ctadl-ascent`, `ctadl-ir`, `ctadl-flowy`), which is what the default filter
(`warn,ctadl=info`) selects as well.

What goes where:

- **stdout** is command *output* -- the `inspect` listing, the `--dump-ir` /
  bitcode dumps, the parquet record dump. `RUST_LOG` never affects it, so
  `ctadl inspect | jq` keeps working at any verbosity.
- **stderr** is progress, status and warnings, all through the `log` crate, plus the
  final error if the program fails.
- At `info` and `warn` the format is bare -- no timestamp, no module path -- because it
  is meant to be read while a run goes by. A warning is printed under a `Warning:`
  heading. At `debug` and `trace` the timestamp and module path come back, because
  those are read while debugging.
- `error` has no producers by design: a failure propagates up through `Result` and is
  printed once, by `anyhow`, at the top. An `ERROR` line in the output is a bug -- it
  should have been a `log::warn!` or a propagated error.

Roughly, a default run says one thing per phase and a few things per artifact and
sub-import; it does not scale with the size of the program being analyzed. Anything
that scales with functions, call sites or relation rows is at `debug` or below.

# Inspecting an index with duckdb

```
cd ~/.local/state/ctadl/projects/backflash/index && duckdb
```

See summaries from the index:

```sql
select * from summary.parquet join function_id.parquet on summary.func_id = function_id.id limit 10;
```

`ctadl inspect <index>/function_id.parquet` prints the same function table without duckdb,
one `<id> function(<name>)` per line.

A summary row relates two *roots*, each a formal or a global, written as two columns: `dst_index`
and `dst_global` (one of them null), and likewise `src_index` and `src_global`. A formal index is
`-1` for the return. The rows rooted at a global:

```sql
select f.name, s.* from summary.parquet s join function_id.parquet f on s.func_id = f.id
where s.dst_global is not null or s.src_global is not null;
```

No row has two global roots: a flow between two globals is no function's (G6 of
[ir.md](ir.md#globals)) but an edge of the *global frame*, the reserved function `<globals>`
(the largest function id, `GLOBAL_FRAME`), which `function_id.parquet` does not list.
`global_flow.parquet` holds those edges, `(dst, dst_path, src, src_path)` over global names, and
`assign.parquet` holds them too, under the frame's id. A vertex variable may be a global, tag 4 in
the `*_var_tag` columns, with its name in `*_var_ref_name`. `globals.parquet` lists each global and
an import that declares it, with `source_span_id`, the declaration's span in that import's
source-info tables when the front end recorded one: a C declarator, a flowy `var`, a Lua chunk
(`_ENV`), a class header (JVM), `class_def_item` (dex) or `TypeDef` row (CIL), or the image
itself, offset 0 (pcode).

```sql
select g.name, i.name as import, g.source_span_id
from globals.parquet g join import_id.parquet i on g.import_id = i.id;
```

`CTADL_DUMP_RELATIONS` (below) prints the frame's rows under `<globals>`, among them
`call_target_assign_like` and `const_reaches`, the labels pooled at global paths.

Get functions endpoints are in:

```sql
SELECT DISTINCT f.name AS endpoint_function, t.endpoint_labels
FROM read_parquet('taint.parquet')      AS t
JOIN read_parquet('function_id.parquet') AS f
ON t.endpoint_infunc = f.id;
```

`endpoint_labels` holds the endpoint's kinds as the text of a JSON array, `[]` when it has none.

# Dumping the index graph

`assign` holds one row per flow between two access paths: a copy when the destination path is
empty, a store otherwise (see [ir.md](ir.md)); there is no separate relation for a load or a
store. The index graph --- the `assign` relation, drawn --- comes out of a *finished* index:

```
ctadl index app
ctadl inspect app --dump-index-graph app.dot
```

`NAME` here is an analysis project, not an import: the flag reads `assign.parquet` and
`function_id.parquet` out of the project's `index/`, so nothing is re-indexed and nothing is
written back to the store. The project must have been indexed; if it was not, or if the index was
written by an incompatible build, this fails the same way `ctadl query` would.

An edge `A -> B` is the assignment `B = A`. A node is the triple (function, variable, access
path), so `local(t)` and `local(t).x` are distinct; the file opens with a legend saying so.

Two dumps of the same program are byte-identical, and `diff` between them is meaningful. This is
the one thing in the post-fixpoint output that is --- see the next section for why the tables
themselves are not. `inspect` gets it by sorting `assign` by content before rendering
(`graphviz::index_edge_cmp`), which is also why node ids and variable names are compared as text
rather than by their string-table ids.

Two things to know before pointing this at a real target. The whole `assign` table is loaded into
memory, and on a large program it is the biggest thing in the index. And the resulting graph has
millions of nodes, which Graphviz will not lay out usefully --- there is no filtering flag yet, so
this is a tool for small inputs and for reduced test cases.

# `index` is not deterministic

Running `index` twice on the same unchanged artifacts does not give you the same
index, and re-querying it does not give you the same SARIF. This is expected, not
a bug to chase. Read this before comparing two runs of anything.

What is stable and what is not:

- **Deterministic:** everything written before the fixpoint --- `formal_param`,
  `actual_param`, `call`, `call_target_assign`, `callee_info`,
  `callee_resolvents`, `external_function`, and the `function_id` IdMap --- as
  facts about functions and call sites. Instruction ids are not part of that
  promise: a front end may number instructions in any order (in parallel, say),
  even across two imports of one artifact, so do not compare instruction ids, or
  the vertex numbers in SARIF that carry them, across indexes. `ctadl diff-index`
  (next section) names instructions by content instead.
- **Nondeterministic:** the row *order* of `summary`, `deep_summary`,
  `deep_assign` and `paths` (written post-fixpoint by `IndexResult::try_save`),
  of `index_source_map`, and of `assign` within one function: `assign` is saved
  in ascending function order, and its rows for one function are in no
  particular order. The *contents* are identical --- these tables are stable as
  sets and unstable as sequences.

Three causes, in ascending depth. The first two are cheap to fix if the seed
order ever matters; the third is not.

1. `IndexSourceInfo::source_map` (`index_engine/source_info.rs`) is a
   `hashbrown::HashMap` with the default hasher --- randomly seeded per process
   --- and `try_save` serializes it with `into_iter()`.
2. `program_paths` and `summary_paths` (`index_engine/mod.rs`) are collected into
   default-hasher `HashSet`s and then `.into_iter().collect()`ed straight into
   the seed relations. Ascent relations are `Vec`s, so a randomized seed order
   propagates into derivation order. Sorting these two makes `paths.parquet`
   byte-stable, and nothing else.
3. Interned keys hash by address or id: `Symbol = ArcIntern<str>`
   (`ctadl-ir/src/cir/mod.rs`) hashes `get_pointer()`, and `Path` hashes its
   interner id, which depends on the order paths were first interned. Every hash
   container keyed by a path or a field symbol therefore iterates in an
   order that moves per process. This is hasher-independent: ascent's relation
   indices and the BYODS tries both use `FxHasher` and are still id-ordered.
   Hashing `Path` by contents does not help, because that recurses into
   `PathSegment::Symbol(ArcIntern<str>)`, which hashes the pointer again.

How this reaches the SARIF: a path is the parent chain of the first state the
search discovers on a sink, and discovery order follows block order and
adjacency order. Block order is `FunctionId` order: a block is a function.
Adjacency order is content order: `CompactGraph::new`
(`query_engine/compact.rs`) sorts each adjacency list by content, so that order
is not the index's row order. The sources of a query are taken in content order too,
both as one start set and, under `each source`, one search at a time, and the
query's output is sorted by content.
`tests/integration/determinism.rs` checks that the graphviz, the relation
dumps and the SARIF come out byte-identical, timestamps aside, whatever order
values were interned in. Without that sort, a different index would pick a different
*witness* path for the same source/sink pair, so the rendered code flow would change
while the finding did not.

Consequences for measurement:

- Endpoint-level and flow-rendering counters are both reproducible: two indexes
  of identical input give the same SARIF, timestamps aside.
- Regression cases must still assert set-level properties --- reached lines,
  whether a code flow connects a source and a sink --- never the shape of a
  rendered flow.
  The `nightly` harness does this today; keep it that way. To compare two query outputs
  this way, use `ctadl diff-query`, which by default compares which sources reach which
  sinks (see *Comparing two query outputs*).

All of this holds for indexes that reached their fixpoint. Two indexes of one project that
stopped at a time or memory limit (next section) also differ in where each run stopped: a time
limit is wall-clock time, so a run on a busier machine derives more or fewer rows in the same
time. `ctadl diff-index` then reports tables that
differ, the run that went on longer usually holding a superset of the other's rows.
`ctadl diff-query` reports any result only one of them found, and their execution
notifications differ even when the results do not, because their properties hold the row
counts at the stop (`rows`, `totalRows`, `sharePercent`, `topSharePercent`). To check a change,
compare indexes that reached their fixpoint.

# Time- and memory-limited indexing

`ctadl index` and `ctadl go` take `--index-timeout <SECS>`, a wall-clock limit on the index
fixpoint. Without the flag, the limit comes from `CTADL_INDEX_TIMEOUT_SECS`; when both are
given, the flag wins. Without either, the index runs to its fixpoint.

```
ctadl index app --index-timeout 600
CTADL_INDEX_TIMEOUT_SECS=600 ctadl index app      # the same, when the flag is absent
ctadl go --index-timeout 600 app.apk
```

The limit covers the fixpoint only, not import, SSA or saving. It is checked between
iterations of the fixpoint, never inside one, so a run overshoots the limit by however long its
last iteration took. Ascent runs the fixpoint as a sequence of SCCs; the one running when the
limit passes stops after its iteration, and the SCCs after it never run.

They also take `--index-memory-limit <SIZE>`, a limit on the process's memory footprint, in
`12G` or `4096M` (powers of 1024; a bare number is bytes).
There is no default and no environment variable for it.

```
ctadl index app --index-memory-limit 12G
ctadl go --index-memory-limit 12G app.apk
```

The footprint is read at the same checks as the time limit, and the run stops at the first
check where it is at or over the limit. It is the whole process's footprint, not only the
fixpoint's relations: the facts, the IR and the index's stores count too. On macOS it is
`phys_footprint`; on Linux, anonymous memory, resident or swapped (`RssAnon` plus `VmSwap`).
A run whose footprint is already over the limit when the fixpoint starts stops at the first check
and saves a nearly empty index.

The memory limit is not a hard cap on the run. It decides where the fixpoint stops, and a run
lands past it by up to one iteration's growth, which is about 4 GiB on a large APK. Saving the
index after the stop can use more.

The memory limit works on macOS and Linux only. Elsewhere, `ctadl index` and `ctadl go` refuse
the flag before doing any work (`ctadl go` before importing anything): "--index-memory-limit
needs a reading of the process's memory footprint, which ctadl has only on macOS and Linux". A
reading that fails during the run does not stop it; ctadl logs a warning the first time.

With both limits set, the run stops at the first check where either is reached; when both are
reached at the same check, the stop is reported as a time stop.

A run that stops still saves its index. Its tables hold every row the fixpoint had derived when
it stopped, including those of the SCC that was running, and `ctadl query` reads it as it reads
any index. Every result from it may be missing flows: a flow that needs rows the run had not yet
derived is not there. The index says it is partial in three places:

- **Its record.** The `engine` object of `index_config.json` holds `timeout_secs` and
  `memory_limit_bytes`, the two limits (`null` for none); `reached_fixpoint`, `false` for a run
  that stopped; and `stop_reason`, the limit that stopped it, `timeout` or `memory-limit`
  (`null` for a run that reached its fixpoint).
- **Its profile.** `profile.json` holds `reached_fixpoint` and `timeout_secs`, and
  `memory_limit_bytes` when a memory limit is set. For a run that stopped it also holds
  `stop_reason` and `heavy_functions` (below), and for a memory stop `stop_footprint_bytes`, the
  footprint at the check that stopped it.
- **Its notifications.** `notifications.sarif` gets one `CTADL0114.index-stopped` notification,
  level `warning`. Its message id and its `stopReason` property are the stop reason.
  - Message `timeout`: "the index stopped at its N s limit before reaching a fixpoint; every
    result from it may be missing flows". Its arguments are the limit and the seconds the
    fixpoint ran; its `timeoutSecs` property is the limit (0 when no limit was set).
  - Message `memory-limit`: "the index stopped at its memory limit of L GiB (F GiB in use)
    before reaching a fixpoint; every result from it may be missing flows". Its arguments are
    the limit and the footprint at the stop, in GiB with one decimal, and the seconds the
    fixpoint ran; its `memoryLimitBytes` and `footprintBytes` properties are the two sizes in
    bytes.

  When no function is heavy, it also holds `topSharePercent`, the largest share of `points`
  rows any one function had, so a low number tells you the growth is spread out. Being a
  warning, it is counted in the warnings `ctadl index` logs at the end, and every `ctadl query`
  on the index copies it into its SARIF. A run that reaches its fixpoint adds none of this.

All three files are in the project's index directory, such as
`~/.local/state/ctadl/projects/app/index/`.

## Heavy functions

After a run stops, the engine counts the `points` rows of each function, conditional ones
included, in the state the run stopped in. A function is heavy when it holds at least 25% of
all `points` rows and at least 1,000,000 of them; at most the 5 with the most rows are reported,
most rows first. The global frame counts in the total but is never reported. A function that
dominates `points` this way is usually the cause of the blowup, such as sqlite3's VDBE loop or
Lua's VM loop.

Each heavy function gets one `CTADL0115.heavy-function` notification, level `note`, after the
`CTADL0114`. On a sqlite3 binary indexed with `--index-timeout 60 -j 1`, its message
reads as below (wrapped here; the numbers are from an earlier index engine, so they only show the
form):

```
FUN_004a64a4 holds 197858644 of 205326584 `points` rows (96%) when the index stopped after 66 s.
To index without its body, losing every flow through it and the calls it makes unless a
propagation model keeps them, add to a model file: skip_analysis("FUN_004a64a4");
```

Its properties are `function` (the full name), `relation` (`points`), `rows`, `totalRows`,
`sharePercent` (an integer, rounded down) and `model`, the line to add to a model file. The line
names the function by its full name, quoted as a Portcullis string, so it parses and matches
that function as written:

```
jq -r '.runs[].invocations[].toolExecutionNotifications[]
       | select(.descriptor.id == "CTADL0115.heavy-function") | .properties.model' \
  ~/.local/state/ctadl/projects/app/index/notifications.sarif > skip.ctadl
ctadl index app --models skip.ctadl
```

Pass the model files the earlier run used too; `--models` names every file the index reads
besides the built-in defaults.

Skipping a function is not free. `skip_analysis` keeps the function's body out of the index, so
every flow through its body and through the calls it makes is lost, and the calls are gone from
the call graph. A `propagation` model on the same function keeps the flows you know of; see
`skip_analysis` in [portcullis.md](portcullis.md). Treat the notification as a pointer to where
the index spends its rows, and decide per function whether its flows matter.

`profile.json` lists the same functions under `heavy_functions`, each with `name`, `rows` and
`share_percent`; the key is absent for a run that reached its fixpoint. The counts depend on
where the run stopped, so they vary from run to run (see *`index` is not deterministic*).

## Condition work

The conditions under which a fact holds (`--conds`) cost work of their own. `profile.json`'s
`conds_work` counts what the fixpoint did with them, stopped or not, and `ctadl index` logs the
same counts at debug level (`conds work: …`, target `ctadl_index::index_engine`):

| key | what it counts |
| --- | --- |
| `and_calls` | conjunctions of two sets of conditions, the trivial ones (one side always or never, or both equal) included |
| `and_memo_hits`, `and_memo_misses` | the non-trivial conjunctions found in the memo, and those computed |
| `and_memo_lost_stores` | the misses whose result was not stored, because another thread held the memo slot |
| `joins` | joins of two sets of conditions in a lattice row; `n` values joined at once count `n - 1` |
| `cartesian_merges` | the times two or more alternatives were merged into one condition under `--conds cartesian`; 0 under `dnf` |

# Comparing two index runs

To check whether two `ctadl index` runs wrote the same index (serial and parallel, before and
after a change, two builds), use `ctadl diff-index`. Do not write a comparison script: the
command already avoids the ways a fresh one goes wrong (comparing rows in file order, comparing
ids a run numbers for itself, losing NULLs in tagged columns, leaving tables out, comparing
indexes of different formats, cutting output short without saying so).

```
ctadl diff-index app app-par                    # two projects in the store
ctadl diff-index before/index after/index       # two index directories
ctadl diff-index A B --table call --function onCreate --limit 50
ctadl diff-index A B --json
```

Each side is a project name or an index directory. Both must be in the index format this build
reads; otherwise the command exits 2 without comparing anything. Every table either index holds
is compared as a multiset of rows. Row order, row groups, function numbering, instruction
numbering and the order values were interned in do not matter, span ids are not compared, and
import ids are compared by the import's name. A `.parquet` file that holds no known table is
listed as not compared. `profile.json`, the index configuration and relation dumps are not
compared.

`deep_summary` and `deep_assign` ([Deep reads in an index](#deep-reads-in-an-index)) are newer
than the index format, so an index written before them has no such files. For these two tables
only, a missing file counts as an empty table when the other side has the file, so an older
index and a new one without deep models compare `IDENTICAL`. A file that is present but cannot be
read is still an error. The conditional tables ([Conditional flows in an
index](#conditional-flows-in-an-index)) are not like these two: every index of this format has
them, and a missing one is never read as empty.

The first line is `IDENTICAL`, or `DIFFERENT: N of M tables differ:` and their names. Then each
table gets a line: its row counts, and how many distinct rows are only in A, only in B, or on
both sides a different number of times. Each differing table prints at most `--limit` rows per
side (20 by default), first by content, each as `[A n, B m]` followed by the row, and says how
many it did not show. `--json` prints the same report as one JSON document. The exit code is 0
for the same, 1 for different, 2 for an error.

An instruction is named by its facts: its function, and its rows of `call`, `actual_param`,
`call_target_assign` and `callee_info`, printed as `caller@callee(arguments)`. An instruction
whose input facts change, an added argument for example, gets a new name, so every row about it
shows up as removed and added. Instructions of one function with the same facts share a name,
and the diff counts how many rows land on it. In particular, every instruction with no input
facts in a function shares one name (`caller@<no facts>`). Android intent sends are the common
case: each send gets a bridge instruction whose facts are all derived, so if two sends in one
function swap their receivers, `intent_pair` holds the same rows and the diff does not see it.

A condition id is numbered per run too, so a condition is named by its guards, each the set of
its `cond_guard` rows without the id and guard number, and printed as `f: g1 & g2`, with a guard
of several outcomes as `o1 | o2`. A null `settle.cond_id` prints as `true`. A condition id that
`cond_edge`, `cond_call` or `settle` names with no `cond_guard` rows is an error (exit 2).

For ad-hoc questions the command does not answer, query the tables with DuckDB. This recipe
compares raw ids as sets, so it only means something between indexes whose function and
instruction ids agree, and it does not count repeated rows (0/0 means an order-only
difference):

```sql
SELECT
  (SELECT count(*) FROM (SELECT * FROM read_parquet('A/assign.parquet')
                         EXCEPT SELECT * FROM read_parquet('B/assign.parquet'))) AS only_in_a,
  (SELECT count(*) FROM (SELECT * FROM read_parquet('B/assign.parquet')
                         EXCEPT SELECT * FROM read_parquet('A/assign.parquet'))) AS only_in_b;
```

# Comparing two query outputs

To check whether two `ctadl query` runs on one index found the same things (before and after a
model change or a change to the query engine, two builds of it), use `ctadl diff-query`. The two
files must come from the same index: a taint vertex at a call names the call by an instruction
id that an index numbers for itself, and those ids are compared, so files from two indexes, even
of one program, differ throughout. Nothing checks that the index is the same. Do not compare the
files with `diff` or `jq`: they compare arrays in the order they were written, and logical
location indexes that each run numbers for itself. Microsoft's `sarif diff` is no better: it
counts results per rule, so a result that moves is no change.

```
ctadl diff-query before.sarif after.sarif
ctadl diff-query A.sarif B.sarif --limit 50
ctadl diff-query A.sarif B.sarif --strict
ctadl diff-query A.sarif B.sarif --json
```

By default `diff-query` compares which sources reach which sinks, or which absorptions. A path
result, a `C0001.tainted-path` result of kind `fail` (an absent kind is `fail`), names its
source and its sink in its `source` and `sink` properties. Each holds the end's `taintVertex`,
the name of the function or global that owns it as `owner`, for an end at a call the name of the
function that holds the call as `caller`, and its `physicalLocations` when it has any; `source`
also holds `saturating`. An end on a global is located at the global's declaration. A PHP
superglobal (`$_GET`, `$GLOBALS` and the like) has none, so an end on one has no
`physicalLocations`, and its `C0003` or `C0004` result only a logical location. Each end
matches the `C0003.taint-source` or `C0004.taint-sink` result of that source or sink
([query.md](query.md), *Reading the output*). A path result's connection is its ends, cut down by
the form of the query the run records: `eachSource` and `eachSink` in the run's `query`
property say whether each side is `each`.

The run of a query whose right side names `absorbing`, which its recorded `text` says, has
absorbing results in place of path results: `C0007.absorbing-function` results of kind
`review`. One names its source in `source`, as a path result does, and its absorption in
`absorbed`, whose `callee` and `argument` are the callee whose argument the taint reached and
the argument's position. An absorbing result's connection is its source and its absorption, the
pair `(callee, argument)`, cut down by the form in the same way. The rest of `absorbed`, the
vertex, the call and its location, is not part of it: the same absorption reached at another
call is the same connection.

| Form | Connection |
|---|---|
| `each source -> each sink` | the source and the sink |
| `each source -> sink` | the source |
| `source -> each sink` | the sink |
| `source -> sink` | nothing: only whether the file has a path result |
| `each source -> each absorbing` | the source and the absorption |
| `each source -> absorbing` | the source |
| `source -> each absorbing` | the absorption |
| `source -> absorbing` | nothing: only whether the file has an absorbing result |

A run that records no query is read as `source -> sink`, the default query. When the runs of
the two files record more than one form, a connection is both its ends; the files then differ
anyway, since their queries do. The two files' connections, pooled over every run, are compared
as sets. Two ends are equal when their vertex, the instruction id of a `call-arg` vertex
included, owner, caller, set of physical locations and, for a source, saturating flag are equal.
So two calls of one function are two ends, with or without a physical location. Two
absorptions are equal when their callee and argument are.

So the default ignores a path result's labels (`taintLabels`, `sinkLabels`), its
`sourceFunctions` and `sinkFunctions`, its code flows and primary location, its
`taintVertices`, and how many path results give one connection: two runs that pick different
paths between the same ends, or give them other labels, compare equal. It ignores the same of an
absorbing result, and its `callSitesReached` and `flowPathLength`. This is the equivalence of
outputs of [query.md](query.md): two correct outputs of one query compare identical, under
every form.
Every other result, the `open` or `notApplicable` `C0001.tainted-path` or
`C0007.absorbing-function` result among them, and the `C0007` results of kind `informational`
that an older `ctadl query` wrote, is compared whole as under `--strict`, except the
`taintLabels` of `C0003.taint-source` and `C0004.taint-sink` results: their vertex, owner and
locations are compared, so a source or sink that appears or disappears is reported, but a
changed kind is not. The `CTADL0103.path-without-code-flow` notification, which counts the
results with no code flow, is not compared either.

The default refuses a file with a path result that lacks `source` or `sink`, or a run whose
recorded query lacks `eachSource` or `eachSink`, whatever its query, as a file an older
`ctadl query` wrote may, and a file with an absorbing result that lacks `source` or `absorbed`.
It exits 2, naming the file and `--strict`; here `old.sarif` is the `a.sarif` of the example
below with `source` removed from its path result:

```
Error: old.sarif: a path result has no `source` or no `sink` property, as in a file an older `ctadl query` wrote, or an absorbing result no `source` or no `absorbed`; `--strict` compares it
```

`--strict` compares each result whole, path and absorbing results included. The results of every
run in a file are compared as one multiset, each by its content: its rule, kind and level
(absent compares equal to SARIF's default), its locations, its code flows, and the properties
ctadl writes (`taintLabels`, `sinkLabels`, `taintVertex`, `taintVertices`, `sourceFunctions`,
`sinkFunctions`, `source`, `sink`, `saturating`, `absorbed`, `callSitesReached`,
`flowPathLength`), and the `taintedFormals` and `import` that files written by an older
`ctadl query` may hold.
`taintLabels` on a `C0001` result holds the kinds of the path's source, `sinkLabels` those of
its sink, either empty when that end has no kind, and `taintVertices` the path's vertices at the
result's location; `taintLabels` on a `C0003` or `C0004` result holds the kinds of that source
or sink, possibly none, and `saturating` on a `C0003` result whether that source saturates.
`source` and `sink` are compared by the same fields as the default compares ends, except that
an end's physical locations are compared as written, repeats included; absent compares equal
only to absent, so `--strict` accepts a file an older `ctadl query` wrote. `absorbed` is
compared by the same fields and by its `callee` and `argument`, so the call an absorbing result
reached its absorption at counts here, and so do `callSitesReached` and `flowPathLength`.
`taintVertices` is read as an array or, as a file written by an older `ctadl query` holds it,
an object that maps each label to the same vertices, and is compared as its set of vertices in
either shape. In a file written by an older `ctadl query`, `taintLabels` on a `C0002` result
and `taintedFormals` hold source and sink labels mixed. A logical location is compared by the name it resolves to, not by its index; a
physical location by its `uriBaseId` name, `uri`, region and address. The order of results, of a
result's locations and code flows, of a code flow's thread flows, of a location's logical
locations and of the set- and map-valued properties does not matter. The steps of a thread flow
are compared in order, each by its `kinds`, its location, and the `taintVertex`, `callee` and
`summarized` in its `properties` (absent compares equal only to absent).

`ctadl query` writes a step at each call the path passes through, and says in its
`properties` what the step is:

- Every step has `taintVertex`, the tainted vertex its message names, as
  `<variable><path>`.
- A call step, where the path enters a callee, has `callee`: the function entered, which its
  message names too.
- A return step has `callee`: the function returned from. Its message names the function
  returned into, the caller.
- A summarized step, where the path crosses a call by a summary or a model without entering a
  callee, has `summarized: true` and no `callee`: nothing records which callee's summary
  carried the taint.
- A source or sink step has `taintVertex` only. Every callee of its call site is in the
  result's `sourceFunctions` or `sinkFunctions`, sorted by name.

A source or sink on a global has no call site. A global source's code flow opens with a
`source` step where a function first takes the taint out of the global, and a global sink's
closes with a `sink` step where a function last puts it in, as `source $g.deref in take`: the
vertex on the global, and the function. When that happens at a call (the call's effect on the
global by a summary or a model, a global passed as an argument, or a call's return written to
the global), the step is at the call's line, names the call's callee, and takes the place of
the `call` step there. Otherwise it is a read or a write in the function's body, of which the
index keeps no instruction, and the step has the function's logical location and no physical
location (`ctadl-ascent/src/query_engine/formatter.rs:2760-2783`,
`ctadl-ascent/src/query_engine/formatter.rs:2788-2831`). Every other move through a global, one
in the middle of a flow or between two globals, writes no step.

A flow has one source and one sink, but its first or last step is not always the source or
sink step. The sink step is not written when the step before it is at the same instruction (a
return into the sink's own vertex, or a source and sink at one call with nothing between),
unless it is a global sink's. A source or sink at a function with no callers gets no step, nor
does a global one whose flow never leaves the globals. The path result's `source` and `sink`
name its ends either way, which is why the default compares those and not the steps. Files
written by an older `ctadl query` have no step properties, and their steps are compared by
`kinds` and location. An absorbing result has no code flow at all: its `source` and `absorbed`
name its ends, and `flowPathLength` the number of steps between them.

A path with any step has a code flow, even when no step of it has a line. Its location is its
last step with a line, or with none the logical location of its sink's function. A path with no
step is still reported, with no `codeFlows`, at that logical location, and the
`CTADL0103.path-without-code-flow` notification counts such results.

In both modes, the execution notifications (`toolExecutionNotifications`) of every invocation
of every run in a file are compared as one multiset, each by everything it holds but
`message.text` and `message.arguments`: its `descriptor`, `level`, `message.id` and
`properties`. The invocations of every run are compared as one multiset too, each by its
`executionSuccessful` and `exitCode` (absent compares equal only to absent). So are the queries
the runs answered, each run's `properties.query` by its `text` and `name` (an absent `name`
compares equal only to absent): two files that answered different queries are `DIFFERENT`, and
so are a run that records no query, such as one written by an older `ctadl query`, and one that
does. The query's `results` count and its `eachSource` and `eachSink` are not compared as part
of the query, since the results themselves are and the text gives the form.

Not compared: the rest of the run's metadata and properties, the tool and its rules, message
text anywhere, a notification's `message.arguments`, `toolConfigurationNotifications`, the rest
of an invocation (`commandLine`, `arguments`, times, `exitCodeDescription`,
`ruleConfigurationOverrides`), `executionOrder` (checked to increase, then dropped), the
`sourceCallee` and `sinkCallee` that files written by an older `ctadl query` hold, the
`fileSpanId`, `funcId` and `insnId` that files written by an older `ctadl query` may hold, and
the value a `uriBaseId` stands for. Equal results, notifications or invocations count
separately: a result written twice in A and once in B is a difference. The canonical form of a
result and the merge that compares two multisets are proved with Verus (`sarif-canon`,
`multiset-diff`), and so are the order on ends and the code that forms a file's sorted
connections without repeats from pairs of numbers. The parser that picks the fields out of a
file, and the code that cuts ends down by the form and numbers them, are not proved: they are
tested, on real `ctadl query` output among others.

The first line is `IDENTICAL` or `DIFFERENT`. Then the two files, `flag: --strict` under
`--strict`, and how many results each file holds (by default, not counting path or absorbing
results). Then, for each side that holds some results more often than the other,
`more in A: N results, K not shown` (N distinct results) and at most `--limit` of them (20 by
default), first by their printed form, each as `[A n, B m]` followed by the result as one line
of JSON: SARIF's key names, logical locations as their names, absent fields and empty
collections left out, and a step's `taintVertex`, `callee` and `summarized` under `properties`.
By default a source or sink result is printed without its `taintLabels`. By default, then
`connections: A n, B m`, the number of distinct connections each file gives, and for each side
that gives connections the other does not, `only in A: k connections, j not shown` and at most
`--limit` of them, each as one line of JSON with the `source` and `sink` the form keeps, `{}`
under `source -> sink`. An absorbing connection prints its absorption as
`"absorbed":{"callee":…,"argument":…}` after its `source`, and is `{}` under
`source -> absorbing`. Then `notifications: A n, B m`, `invocations: A n, B m` and
`queries: A n, B m`, each with its own `more in A` and `more in B` rows in the same form and the
same `--limit`: a notification as its JSON without `message.text` and `message.arguments`, keys
sorted, an invocation as `{"executionSuccessful":…,"exitCode":…}`, and a query as
`{"name":…,"text":…}`, without `name` when it has none. For example, on one index of `xfer.c`
from `ctadl-ascent/tests/c`, A is `ctadl go -m xfer.json -m q.ctadl xfer.c`, where `q.ctadl`
holds `query(source -> each sink);`, and B is
`ctadl query xfer.c -m xfer.json -m more.ctadl -m q.ctadl`, where `more.ctadl` makes the second
argument of `transfer` a sink too:

```
DIFFERENT
A: a.sarif
B: b.sarif
results: A 2, B 3
more in B: 1 results, 0 not shown
  [A 0, B 1] {"ruleId":"C0004.taint-sink","kind":"informational","level":"none","locations":[{"physicalLocation":{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":12,"startColumn":3,"endLine":12,"endColumn":21}},"logicalLocations":["transfer"]}],"properties":{"taintVertex":"call-arg(6, 1)"}}
connections: A 1, B 2
only in B: 1 connections, 0 not shown
  {"sink":{"taintVertex":"call-arg(6, 1)","owner":"function transfer","caller":"main","physicalLocations":[{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":12,"startColumn":3,"endLine":12,"endColumn":21}}]}}
notifications: A 3, B 3
more in A: 1 notifications, 0 not shown
  [A 1, B 0] {"descriptor":{"id":"CTADL0100.endpoint-match-summary"},"level":"note","message":{"id":"default"},"properties":{"portsDeclared":2,"portsUnmatched":0,"sinksDeclared":1,"sinksMatched":1,"sourcesDeclared":1,"sourcesMatched":1,"unmatchedDeclarations":0}}
more in B: 1 notifications, 0 not shown
  [A 0, B 1] {"descriptor":{"id":"CTADL0100.endpoint-match-summary"},"level":"note","message":{"id":"default"},"properties":{"portsDeclared":3,"portsUnmatched":0,"sinksDeclared":2,"sinksMatched":2,"sourcesDeclared":1,"sourcesMatched":1,"unmatchedDeclarations":0}}
invocations: A 1, B 1
queries: A 1, B 1
```

B reaches one more sink, the call of `transfer` at line 12, so it has one more connection,
which under `source -> each sink` is that sink. Its `C0004.taint-sink` result is new too. The
path results are counted only as connections: A has one, B two. Both answered the same query,
so no query differs. The endpoint summary differs: B declares and matches one more sink.

`--strict` reports the new path result whole instead of its connection, and the counts include
the path results. Its report on the same files begins:

```
DIFFERENT
A: a.sarif
B: b.sarif
flag: --strict
results: A 3, B 5
more in B: 2 results, 0 not shown
  [A 0, B 1] {"ruleId":"C0001.tainted-path","kind":"fail","level":"warning","locations":[{"physicalLocation":{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":12,"startColumn":3,"endLine":12,"endColumn":21}},"logicalLocations":["main"]}],"codeFlows":[{"threadFlows":[{"locations":[{"kinds":["taint"],"location":{"physicalLocation":{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":11,"startColumn":3,"endLine":11,"endColumn":15}},"logicalLocations":["main"]},"properties":{"taintVertex":"call-arg(5, -1)"}},{"kinds":["taint"],"location":{"physicalLocation":{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":12,"startColumn":3,"endLine":12,"endColumn":21}},"logicalLocations":["main"]},"properties":{"taintVertex":"call-arg(6, 1)"}}]}]}],"properties":{"taintLabels":["xfer"],"sinkLabels":[],"taintVertices":["call-arg(6, 1)"],"sourceFunctions":["source"],"sinkFunctions":["transfer"],"source":{"taintVertex":"call-arg(5, -1)","owner":"function source","caller":"main","saturating":false,"physicalLocations":[{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":11,"startColumn":3,"endLine":11,"endColumn":15}}]},"sink":{"taintVertex":"call-arg(6, 1)","owner":"function transfer","caller":"main","physicalLocations":[{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":12,"startColumn":3,"endLine":12,"endColumn":21}}]}}}
  [A 0, B 1] {"ruleId":"C0004.taint-sink","kind":"informational","level":"none","locations":[{"physicalLocation":{"artifactLocation":{"uriBaseId":"IMPORT_xfer.c","uri":"xfer.c"},"region":{"startLine":12,"startColumn":3,"endLine":12,"endColumn":21}},"logicalLocations":["transfer"]}],"properties":{"taintLabels":[],"taintVertex":"call-arg(6, 1)"}}
```

and goes on as the default's does from `notifications:`. A change that keeps every connection
is a difference only under `--strict`. With `relabel.sarif`, A with its path result's
`sinkLabels` set to `["other"]`:

```
$ ctadl diff-query a.sarif relabel.sarif
IDENTICAL
A: a.sarif
B: relabel.sarif
results: A 2, B 2
connections: A 1, B 1
notifications: A 3, B 3
invocations: A 1, B 1
queries: A 1, B 1
$ ctadl diff-query a.sarif relabel.sarif --strict --limit 0
DIFFERENT
A: a.sarif
B: relabel.sarif
flag: --strict
results: A 3, B 3
more in A: 1 results, 1 not shown
more in B: 1 results, 1 not shown
notifications: A 3, B 3
invocations: A 1, B 1
queries: A 1, B 1
```

`--json` prints the same report as one JSON document, each row's printed form as a string.
`mode` is `"pairs"` by default and `"full"` under `--strict`. By default it also has
`connections_differ` after `queries_differ`, and at the end `connections`, with
`connections_a`, `connections_b`, and `only_in_a` and `only_in_b` in the form of `more_in_a`;
under `--strict` neither key is written. On the first example, with rows cut short:

```
{"result":"DIFFERENT","results_differ":1,"notifications_differ":2,"invocations_differ":0,
 "queries_differ":0,"connections_differ":1,"a":"a.sarif","b":"b.sarif","mode":"pairs",
 "limit":20,"results_a":2,"results_b":3,
 "more_in_a":{"rows":[],"not_shown":0},
 "more_in_b":{"rows":[{"row":"{\"ruleId\":\"C0004.taint-sink\",...}","count_a":0,"count_b":1}],
 "not_shown":0},
 "notifications_a":3,"notifications_b":3,
 "notifications_more_in_a":{"rows":[{"row":"{\"descriptor\":{\"id\":\"CTADL0100.endpoint-match-summary\"},...}",
 "count_a":1,"count_b":0}],"not_shown":0},
 "notifications_more_in_b":{"rows":[{"row":"{\"descriptor\":{\"id\":\"CTADL0100.endpoint-match-summary\"},...}",
 "count_a":0,"count_b":1}],"not_shown":0},
 "invocations_a":1,"invocations_b":1,"invocations_more_in_a":{"rows":[],"not_shown":0},
 "invocations_more_in_b":{"rows":[],"not_shown":0},
 "queries_a":1,"queries_b":1,"queries_more_in_a":{"rows":[],"not_shown":0},
 "queries_more_in_b":{"rows":[],"not_shown":0},
 "connections":{"connections_a":1,"connections_b":2,"only_in_a":{"rows":[],"not_shown":0},
 "only_in_b":{"rows":[{"row":"{\"sink\":{\"taintVertex\":\"call-arg(6, 1)\",...}}","count_a":0,
 "count_b":1}],"not_shown":0}}}
```

`results_differ`, `notifications_differ`, `invocations_differ`, `queries_differ` and
`connections_differ` count the distinct rows that differ in each, shown or not. The exit code is
0 when results, notifications, invocations and queries are all equal as multisets and, by
default, the connections as sets, 1 when any differ, and 2 on an error, which goes to stderr
with nothing on stdout: a missing or unreadable file; a file that is not SARIF 2.1.0 (an unknown
`kind` or `level` included); a result property of a shape ctadl does not write; a step
`taintVertex` or `callee` that is not a string, or a step `summarized` that is not a boolean; a
run `query` that is not an object, whose `text`, or `name` when present, is not a string, or
whose `eachSource` or `eachSink`, when present, is not a boolean; a logical location with
neither `fullyQualifiedName` nor `name`; a logical location `index` that is negative or past the
end of the run's `logicalLocations`; a thread flow with no steps; `executionOrder` values that
do not increase; and, by default, a file the default refuses, as above. By default a path result
is not made canonical, so an out-of-range logical location index, a thread flow with no steps or
a non-increasing `executionOrder` in one is an error only under `--strict`. Nothing is an error
for lacking labels. Neither `--limit`, even 0, nor `--json` changes the exit code.

A result is compared by the locations ctadl writes. Where ctadl writes a source or sink result
(`C0003.taint-source`, `C0004.taint-sink`) with only a logical location, naming the function,
and no physical location at its call site, results at different call sites of one function still
differ in the instruction id of their `taintVertex`. A field ctadl starts writing later is not
compared until `diff-query` reads it.

# Comparing every relation: `scripts/fact-dump-diff.sh`

The parquet tables hold only the index's outputs. To check that a change derives the same
fixpoint, including the propagation relations and the contextual ones, set
`CTADL_DUMP_RELATIONS=<dir>` on a `ctadl index` run. Once the fixpoint is reached, the engine
writes every relation of the index engine to `<dir>/<relation>.tsv`, one row per line with tabs
between columns, and every column printed by content: a function by its name, a path, string
or call target by its text, a decision set by its decisions, sorted. No intern id is printed, so
two builds that intern in different orders print the same rows. The dump panics if a relation
in the program is missing from `dump_relations` (`ctadl-index/engines/simple/src/stats.rs:215`); the
dump itself is `ctadl-index/src/index_engine/dump.rs`.

`scripts/fact-dump-diff.sh` runs the command, sorts each relation (`LC_ALL=C sort -u`), and
compares the dumps as sets:

```
# Record a reference with the build on PATH
scripts/fact-dump-diff.sh record ref -- ctadl index app

# Later, compare a candidate build against the reference
scripts/fact-dump-diff.sh compare -k cand ref -- target/release/ctadl index app

# Or compare two saved dumps
scripts/fact-dump-diff.sh diff ref cand
```

It exits 0 if every relation is the same set. Otherwise it exits 1 and prints, for each
differing relation, the row count on each side, how many rows only one side has, and the first
few of them (`-n N`, default 5). A relation that only one side dumped counts as a difference.

The dump and the sort scale with the index: the largest relations are millions of rows on a large
target. Raw dumps and sort's temporary files go under `$TMPDIR`, so point it at a disk with room
for a few times the dump. A reference is only as good as the build that wrote it: record it with
a build that has `CTADL_DUMP_RELATIONS`, and pass the same index flags on both sides.

# Conditional flows in an index

A flow inside a function, or a call's resolution, that holds only under a condition on the
function's formals ([spec.md](spec.md#42-analysis), Summaries) is in four tables of its own,
written on every run and empty when nothing is conditional:

- `cond_edge.parquet`: the conditional flows, with the columns of `assign` and a `cond_id`; a
  flow that holds under either of two conditions has a row for each. `assign` does not hold them.
- `cond_call.parquet`: the calls and intent sends resolved to `target_id` only under
  `cond_id`. `resolved_call` holds them too, without the condition.
- `cond_guard.parquet`: the conditions, one row per outcome of each guard. `guard` numbers a
  condition's guards from 0. A condition holds when all its guards do, and a guard when one of
  its outcomes does.
- `settle.parquet`: at call `insn_id` in `caller_id`, the callee's guard (the one-guard
  condition `callee_guard_cond_id`) holds when the caller's condition `cond_id` does (null:
  always) and, if `by_cond_id` is set, the caller's own guard `by_cond_id` does.

Loading an index for `ctadl query` checks that every condition these tables name has
`cond_guard` rows, with guard numbers that leave no gap and each guard over one access path, and
refuses the index otherwise (`ctadl-index/src/index_engine/mod.rs:753`). `profile.json`'s
`settle_secs` is the time of the pass that writes `settle`. When the index has a conditional
flow or call, the query's debug log has a `QUERY_CONTEXTS contexts=N transitions=M` line: how
many contexts (sets of guards) its search states carried, and how many steps between them it
computed.

`ctadl query --check-paths`, or `CTADL_QUERY_CHECK_PATHS=true`, is hidden from `--help`. After
the query it replays every path reported, except those ending at an absorption, in a second,
naive graph built from the same facts, and checks that it is a path of the index consistent
with the index's conditions ([query.md](query.md#sets)). It logs one `PATH_CHECK` line with the
counts, an error line for each rejected path saying why, and fails the run if it rejected any
(`ctadl-ascent/src/cli/mod.rs:1579`). The second graph costs time and memory, so do not measure
a run that has the check on.

# Deep reads in an index

A deep read (`return.#value <-* arg(0)`, see [portcullis.md](portcullis.md#deep-reads)) leaves
two tables of its own in the index, written on every run and empty without deep models:

- `deep_summary.parquet`: each function's deep summaries, with the columns of `summary`:
  `dst.dst_path` gets the labels of every location under `src.src_path`. It holds the models'
  rows and the derived ones, each once. `--summary` imports this table too, remapped by function name, so a
  consuming project gets deep reads at its own calls.
- `deep_assign.parquet`: each deep read inside a function, between two vertices, with the
  columns of `assign`. These are the rows the query steps over. A call gets one where its
  callee has a deep summary and the call holds unconditionally.

```sql
select f.name, d.* from deep_summary.parquet d join function_id.parquet f on d.func_id = f.id;
```

`ctadl index` logs how many deep summary rows the models gave (`models: … deep summary row(s)`)
and how many deep reads the Portcullis rules stated. To check that a deep model composes,
look for the summary of a function that wraps the modeled call: `r = digest(o); return r;`
should have the deep summary `return.#value <-* o`.

`CTADL_DUMP_RELATIONS` dumps the relations behind these tables: `deep_assign` (a deep read at
one call), `deep_under` and `deep_above` (the paths under or above a site's source port that
the function reached), `site_out` and `site_dst` (where a site's result goes), `site_nest`
(a site reading another's result) and `deep_out` (the formal and global paths a site reads).
The index engine treats a site's result as a root of its own, which a dump prints by its key,
`site<f y.d>`: the function and the deep read's destination, the callee's deep-summary
destination at the call.

`profile.json` has these keys only in a run with deep reads:

| key | what it counts |
| --- | --- |
| `site_source_points_always`, `site_source_points_conditional` | `points` rows whose source is a site's result, unconditional and conditional |
| `max_sites_per_function` | the most deep sites in one function |
| `site_out_scans` | scans of `points` by the rule that finds a site's result; absent when the rule never ran |
| `deep_skip_calls` | distinct `(caller, insn, callee)` whose call holds only under a hybrid-inlining decision, with a callee that has a deep summary: calls that got no deep read |
| `deep_skip_matches` | distinct `(function, site, points row)` for which a deep-read rule would derive a row if that conditional `points` row held unconditionally |
| `deep_out_subsumed` | `deep_out` rows `(f, s, n, q·r)` whose `(f, s, n, q)` is also a row |
| `deep_summary_subsumed` | the same for `deep_summary`, keyed by `(f, dst, dst_path, src)` |
| `deep_bounds` | per-function checks of `deep_assign`, `site_out` and `deep_out` against their bounds: `{functions, violations, worst}` each, `worst` naming the function with the largest rows-to-bound ratio. `violations` is 0 unless the index engine has a bug |

The two skip counts measure what the [approximations register](limitations.md#approximations-register)'s
`deep reads unconditional` row loses; the two subsumed counts measure rows a pruning pass could
drop.

## Measuring deep models on real apps: `cargo xtask deep-eval`

`deep-eval` imports each app once, indexes it twice into two projects of one store (`control`
and `deep`), queries both with the app's query model, and tabulates per run the relation and
deep-read counts above, index wall time, peak footprint and findings by rule; per app, the
import's size on disk, deep over control, a cost budget, and `ctadl diff-index` of the two
indexes.

```
cargo xtask deep-eval --apk app.apk --query-model android-privacy.json \
  --deep-models my-deep.ctadl --no-native-libs \
  --memguard <ct-bench>/bench/memguard.sh --mem-cap 16 --out /big/disk/deep-eval
```

- Inputs: `--apk <file>` with `--query-model <file>` (repeatable), ct-bench suite lists with
  `--suite <file>` and `--suite-model <file>` (each input's sha256 is checked, and a missing or mismatched input is skipped with a note), and TaintBench
  with `--taintbench <dir>` and `--taintbench-apks <dir>` (each app with its own
  `model.json`). `--only <name>` or `--only <suite>/<name>` narrows the set.
- Runs: `--ctadl <binary>` for the deep run (default `$CTADL_BIN`, else the current release
  build), `--control-ctadl <binary>` for the control (default `--ctadl`), and `--deep-models
  <file>` for models only the deep run's index gets. Both binaries are copied to `<out>/bin`
  first, so a rebuild during a sweep cannot replace a running one.
- Environment: every `ctadl` step runs as ct-bench runs it, in a clean environment with
  `RAYON_NUM_THREADS=4` and ct-bench's timeouts. `--memguard <script>` and `--mem-cap <GiB>`
  (default 16) cap each step's memory. `--ghidra-home <dir>` (default `$GHIDRA_HOME`) is needed
  for native libraries, and `--no-native-libs` imports only each APK's Dex, which is much
  faster and is all a measurement of the index needs.
- Each step is recorded as `ok`, `partial` (the index stopped before its fixpoint), `oom`,
  `timeout` or `failed`, and none of them stops the sweep. `--resume` keeps an app's
  `record.json` from an earlier run into the same `--out`.
- `--compare-to <dir>` checks each control run against an earlier output directory: its index
  by `ctadl diff-index`, its findings as multisets of SARIF results with store paths and
  result order normalized away (`compare-findings-diff.txt`).

`--out` is required and belongs outside the repository: it holds each app's store, logs, SARIF
and `record.json`, and at the top `deep-eval.md` and `deep-eval.json`. A counter that a binary
does not write reads `n/a`.

# Pcode

## Ghidra output

A headless Ghidra run prints thousands of lines of analyzer progress. None of it
goes to your terminal by default; it is captured verbatim, both streams
interleaved, in

```
~/.local/state/ctadl/imports/<name>/ghidra.log
```

The child writes it there directly, so `tail -f` on it follows a running import.
An APK's native libraries are each their own sub-import
(`<parent>__<abi>__<stem>`), so each gets its own `ghidra.log`.

When Ghidra fails, or succeeds but exports no facts, the error names that path and
quotes the last 20 lines, so a failed import points you at the log without your
having to know it exists.

## Duckdb

Print high PCode in Duckdb. Ids are numbers; `HFUNC_FUNC` names each function and
`VNODE_NAME` each varnode:

```sql
SELECT
    fn."column1" AS function,
    printf('%x', target."column1") AS addr,
    o."column1" AS output,
    mnem."column1",
    i0."column2" AS in0,
    i1."column2" AS in1,
    i2."column2" AS in2
FROM read_csv("BB_PCODE_INDEX.facts", header=false) idx -- block, index, op
JOIN read_csv("PCODE_MNEMONIC.facts", header=false) mnem ON (mnem."column0" = idx."column2")
JOIN read_csv("PCODE_TARGET.facts", header=false) target ON (target."column0" = idx."column2")
JOIN read_csv("BB_HFUNC.facts", header=false) bbf ON (bbf."column0" = idx."column0")
JOIN read_csv("HFUNC_FUNC.facts", header=false) fn ON (fn."column0" = bbf."column1")
LEFT JOIN read_csv("PCODE_OUTPUT.facts", header=false) o ON (o."column0" = idx."column2")
LEFT JOIN read_csv("PCODE_INPUT.facts", header=false) i0 ON (i0."column0" = idx."column2" AND i0."column1" = 0)
LEFT JOIN read_csv("PCODE_INPUT.facts", header=false) i1 ON (i1."column0" = idx."column2" AND i1."column1" = 1)
LEFT JOIN read_csv("PCODE_INPUT.facts", header=false) i2 ON (i2."column0" = idx."column2" AND i2."column1" = 2)
-- Function to fetch:
-- WHERE fn."column1" = 'main@1400014d2'
ORDER BY target."column1", idx."column1";
```

## Sqlite

```
cd ~/.local/state/ctadl/imports/ls/facts
cat pcode_schema.sql | sqlite3 facts.db
```

# Debugging Android apps

The dev shell carries an emulator, adb, frida, jdb and a native lldb. The flake
comments next to `androidDebugSdk` have the command sequences; these are the
things that do not work the obvious way.

- **The SDK is read-only.** It lives in the Nix store, so `sdkmanager --install`
  fails. Add components to `androidDebugSdk` in `flake.nix` instead.
- **jdb needs a debuggable app, even on the userdebug emulator image.** A release
  APK gets `Not starting debugger since process cannot load the jdwp agent` in
  logcat, `adb jdwp` lists nothing, and `jdb -attach` fails its handshake. Setting
  `persist.debug.dalvik.vm.jdwp.enabled` does not help. Repack the APK instead:

  ```
  apktool d -o app app.apk
  # add android:debuggable="true" to <application> in app/AndroidManifest.xml
  apktool b -o app-unsigned.apk app
  zipalign -p -f 4 app-unsigned.apk app-aligned.apk
  keytool -genkeypair -keystore dbg.keystore -storepass android -keypass android \
    -alias dbg -keyalg RSA -validity 10000 -dname CN=dbg
  apksigner sign --ks dbg.keystore --ks-pass pass:android --out app-debug.apk app-aligned.apk
  adb uninstall <pkg>; adb install app-debug.apk
  ```

  The `-p` matters for apps with native code: without it the install fails with
  `Failed to extract native libraries`. The new signature means the original app
  has to be uninstalled first. Frida needs none of this: after `adb root` it
  works on any app.
- **`am start -D` waits only until a debugger attaches.** Once jdb connects the
  app runs on, so a breakpoint typed a few seconds later can miss startup code
  like `onCreate`/`onResume`. Set it as jdb's first command.
- **jdb only invokes methods from a thread stopped at an event.** After a plain
  `suspend`, `print Foo.bar()` fails with `IncompatibleThreadStateException` or
  `Name unknown`. Stop at a breakpoint first. A dotted nested class does not resolve:
  `android.os.Build.VERSION.SDK_INT` gives `No static field or method with the
  name VERSION`.
- **jdb's thread and object ids change between sessions.** An id from one
  `jdb -attach` is meaningless in the next, so script a single session rather than
  re-attaching for each command.
- **Use `android-lldb`, not the NDK's lldb or `lldb`.** The NDK's host lldb needs a
  `libpython3.11.dylib` the Nix package leaves out, so it dies in dyld.
  `/usr/bin/lldb` is an xcrun shim that cannot find Xcode inside the shell.
  `android-lldb` is nixpkgs' lldb 21, which segfaults attaching to an Android
  process while it loads modules in parallel; the wrapper runs
  `settings set target.parallel-module-load false` for you. The device side is
  `$ANDROID_LLDB_SERVER`.
- **frida-server must match the host frida exactly.** `$FRIDA_SERVER` is the
  matching build; do not download one by hand.
