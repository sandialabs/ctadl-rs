# diff-query compares connections by default: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines F12 of `docs/spec.md` and the contract of `docs/query.md`,
and must stay consistent with both. It does not sequence the work.

## Background

- `ctadl diff-query A B` has three modes (`ctadl-query-diff/src/driver.rs:21`). `Full`, the
  default, compares every result whole. `--endpoints-only` compares a path result by the first
  and last step of each thread flow. `--label-pairs-only` compares the path results as the set
  of (`taintLabels`, `sinkLabels`) pairs they witness. The CLI picks the mode at
  `ctadl-ascent/src/main.rs:1041-1049`.
- Every mode also compares the non-path results whole, the execution notifications, the
  invocation statuses and each run's recorded query (`ctadl-query-diff/src/driver.rs:104-116`).
- A path result is a `C0001.tainted-path` result of kind `fail`. It does not say which source
  and sink it connects, so `ctadl query` must write them (decided; R1-R4). It carries `taintLabels`, `sinkLabels`, `sourceFunctions`,
  `sinkFunctions`, `taintVertices` and a code flow
  (`ctadl-ascent/src/query_engine/formatter.rs:2489-2580`). The first and last step of the code
  flow are not always the source and the sink: the sink step is left out when the step before
  it is at the same instruction, an endpoint with no call site gets no step, and a path no step
  of which resolves has no code flow at all (`docs/debugging.md:289-298`).
- A source is a vertex with a saturating flag; a sink is a vertex (`docs/query.md:40-45`). The
  formatter knows each path's source and sink endpoints
  (`ctadl-ascent/src/query_engine/formatter.rs:2091-2107`,
  `ctadl-ascent/src/query_engine/answer.rs:53-61`).
- Each matched source has a `C0003` result and each sink a `C0004` result, with the owner's
  logical location, the call's or declaration's physical location, and `taintVertex`
  (`ctadl-ascent/src/query_engine/formatter.rs:2756-2835`). They do not record the saturating
  flag, so a saturating and a plain source on one vertex give two equal results.
- A run records its query's canonical text in `runs[0].properties.query.text`
  (`ctadl-ascent/src/query_engine/formatter.rs:1664-1679`); the text is
  `query(<source> -> <sink>);`, a side that is `each` begins with `each `, and a kind
  constraint is a quoted string (`ctadl-ascent/src/models/portcullis/ast.rs:98-145`).
- A `call-arg` vertex holds a per-index instruction id, which `diff-query` replaces with `_`
  (`ctadl-query-diff/src/parse.rs:510-515`). The call site is then told apart only by the
  result's location.

## Terms

| Term | Meaning |
|---|---|
| path result | A `C0001.tainted-path` result of kind `fail`. |
| end | A path result's source or its sink, as written in the SARIF (R1). |
| connection | What a path result contributes to the default comparison: its (source, sink) pair, cut down by the query's form (R5). |
| pairs mode | The new default comparison. |
| strict mode | Today's default: every result compared whole. |

## Requirements

**What `ctadl query` writes**

- R1. **A path result names its ends.** Every path result has a `source` and a `sink`
  property. Each holds the end's `taintVertex`, the name of the function or global that owns
  it, and its physical locations when it has any; `source` also holds `saturating`.
- R2. **An end matches its endpoint result.** A path result's `source` has the same vertex,
  owner name, physical locations and saturating flag as the `C0003` result of that source, and its `sink` as
  the `C0004` result of that sink.
- R3. **Ends are stable.** Two runs over indexes of the same program that differ only in
  instruction, function or logical-location numbering write ends that `diff-query` compares
  equal.
- R4. **Nothing else in the SARIF changes**, apart from R19 and R20. Labels, code flows, messages,
  other results, notifications and the recorded query's text and name are as before.
- R19. **A run records its query's form.** `runs[].properties.query` gains `eachSource` and
  `eachSink`, booleans, always written: whether that side of the query is `each`.
- R20. **A source result says whether it saturates.** Every `C0003` result has a `saturating`
  property, a boolean. A `C0004` result has none. `diff-query` compares it as part of the
  result, in every mode.

**The default comparison**

- R5. **Pairs mode is the default.** With no mode flag, `diff-query` compares the two files'
  path results as sets of connections. A path result's connection is, by the form of the
  query the files record:

  | Form | Connection |
  |---|---|
  | `each -> each` | (source, sink) |
  | `each -> any` | source |
  | `any -> each` | sink |
  | `any -> any` | nothing: only whether the file has a path result |

  A file that records no query is read as `any -> any`, the default query.
- R6. **What pairs mode ignores.** Of path results: labels, source and sink functions, code
  flows, primary location, `taintVertices`, and how many path results give one connection.
- R7. **End identity.** Two ends are equal when their vertex (with a `call-arg` instruction id
  replaced, as today), owner name, set of physical locations and, for a source, saturating
  flag are equal.
- R8. **The rest is compared as today, with two exceptions.** Non-path results are compared
  whole as a multiset; notifications, invocation statuses and run queries as in every mode.
  In pairs mode only:
  - `taintLabels` on `C0003` and `C0004` results is not compared. Their vertex, owner and
    locations are, so a source or sink that appears or disappears is reported.
  - The `CTADL0103.path-without-code-flow` notification is not compared.
- R9. **Files with different queries are `DIFFERENT`**, as today. Pairs mode then compares the
  path results by (source, sink).
- R10. **A missing end is an error.** In pairs mode, a file with a path result that lacks
  `source` or `sink` is refused with exit code 2 and a message that names the file and
  `--strict`, whatever the form of its query. So a file written by an older `ctadl query` is
  refused unless it has no path result. A recorded query without `eachSource` or `eachSink`
  is refused the same way. `--strict` accepts every file the default accepts today.

**Flags**

- R11. **`--strict` compares every result whole**, exactly as the default does today: same
  report, same exit code, for every pair of files. It reads `source` and `sink` as part of a
  path result.
- R12. **`--endpoints-only` and `--label-pairs-only` are removed.** So are the library modes
  behind them, the report's `label_pairs`, and in `sarif-canon` the endpoints cut with its
  statements and proofs. Giving either flag is a usage error. The proved code that forms
  sorted, repeat-free pairs stays, since connections use it (D3).
- R13. **Exit codes do not change**: 0 identical, 1 different, 2 error, independent of
  `--limit` and `--json`.

**Report**

- R14. **The report says what was compared.** The text report prints the connection counts of
  each file and the connections only in each, at most `--limit` per side, each as one line of
  JSON. The JSON report has the same under a `connections` key, and a `connections_differ`
  count. Under `--strict` the text report prints `flag: --strict`.
- R15. **The strict report is unchanged** apart from the `flag: --strict` line and the JSON
  field that records the mode.

**Documents and tests**

- R16. **The documents state the new default.** `docs/spec.md` F12, `docs/debugging.md`
  (*Comparing two query outputs*, and the pointer at `docs/debugging.md:185`), `docs/query.md`
  (*Reading the output* gains `source` and `sink`; *Equivalence of outputs* names the default)
  and `--help` describe pairs mode, `--strict`, the two properties and the recorded form, and
  no longer describe the two removed flags or the label-pair report. None cites a requirement
  number.
- R17. **Tests cover the default on real output.** On `ctadl query` output: a changed
  interior step, a changed label on a path, source or sink result, a duplicated path result and a path that takes another
  route between the same ends report nothing; a path result removed with its connection, and
  one with a changed end, are reported as exactly that. Under `--strict` each of the first
  four is reported. Under `any -> any`, two files whose one path connects different pairs
  compare identical.
- R18. **The proved cores stay proved.** The canonical form of a result still carries
  everything `--strict` compares, `source` and `sink` included, and the `sarif-canon` proofs
  hold of it, with the endpoints cut gone from its statements. The comparison of connections uses the proved multiset merge on sorted,
  repeat-free sequences.

## Design

### D1. The two properties (R1-R4)

In the loop that writes path results (`ctadl-ascent/src/query_engine/formatter.rs:2489`),
`sources` and `sinks` are the endpoints on the path's first and last vertex. They share one
vertex and, for sources, one saturating flag, so each list names one end. Write:

```json
"source": {"taintVertex": "call-arg(12, 0).f", "owner": "function read",
           "saturating": false, "physicalLocations": [ ... ]},
"sink":   {"taintVertex": "local(x)", "owner": "function main"}
```

`owner` and `physicalLocations` come from the code that builds the `C0003`/`C0004` result
(`ctadl-ascent/src/query_engine/formatter.rs:2756-2835`), factored so both callers get the
same values. `owner` is a name, not a logical-location index, so the property needs no table
to resolve. `physicalLocations` is left out when empty. Invariant: an end is a function of
the endpoint's vertex, saturating flag and call site only, never of the path.

### D2. Parsing and the canonical form (R7, R11, R18)

`Props` (`sarif-canon/src/types.rs:70`) gains `saturating`, an optional boolean (R20), and
`source` and `sink`, each an optional end: the
vertex atom (rewritten as `taintVertex` is), the owner atom, the physical locations as a bag
of `Physical`, and the saturating flag. The canonical form sorts the bag, and the result
order compares the two ends like any other property, so `--strict` sees
them. `render` prints them under their SARIF names.

### D3. Pairs mode (R5-R10)

`Mode` gains `Pairs`, the default, and `Full` is what `--strict` selects
(`ctadl-query-diff/src/driver.rs:21`, `ctadl-query-diff/src/driver.rs:47`). `Pairs` replaces
`LabelPairs` and takes its shape (`ctadl-query-diff/src/driver.rs:90-101`,
`ctadl-query-diff/src/driver.rs:172`): the path results are taken out of the parsed runs,
each gives its connection, the rest is made canonical and compared as in `Full`.

The form comes from `eachSource` and `eachSink` of each run's recorded query (R19), which
`ctadl query` writes from the query it answered
(`ctadl-ascent/src/query_engine/formatter.rs:1664-1679`). The query text is not parsed.
`read_runs` returns the form beside the query row
(`ctadl-query-diff/src/parse.rs:186`). When the two files' forms differ, or a file has runs
of several forms, the connection is the full (source, sink) pair; the files are `DIFFERENT`
by their queries anyway.

A connection is `(Option<End>, Option<End>)`, a side `None` where the form drops it. Under
`any -> any` every path result gives `(None, None)`, so each file has zero or one
connection. Connections are sorted by a total order on ends, made repeat-free, and compared
with `multiset_diff`, as label pairs were. Samples are ordered by their printed form.

Before the rest is made canonical, pairs mode clears `labels` on results of the source and
sink rules, and drops the `CTADL0103` rows from the notifications `read_runs` returns, by
descriptor id. Two `C0003` results that differed only in labels then count as two equal
results, in both files alike.

Cost: one pass over the path results and a sort of the ends the form keeps. No path
result's code flow is made canonical in pairs mode, so it is cheaper than strict.

### D4. Report and CLI (R11-R15)

`Report` (`ctadl-query-diff/src/report.rs:12`) gains `connections: Option<Connections>`,
shaped like `LabelPairs` (`ctadl-query-diff/src/report.rs:58`), and a `mode` field that
replaces `endpoints_only`. `identical` (`ctadl-query-diff/src/report.rs:72`) includes the
connections. `Connections` replaces `LabelPairs`. `DiffQueryArgs` (`ctadl-ascent/src/main.rs:161`) gains
`--strict` and loses the two older flags.

### D5. Documents (R16)

`docs/spec.md` F12 and the proof paragraph (`docs/spec.md:270-281`) name pairs mode as the
default. `docs/query.md` *Equivalence of outputs* (`docs/query.md:179-186`) says that two
correct outputs of one query compare identical by default under every form.

### D6. What is removed (R12)

`Mode::EndpointsOnly` and `Mode::LabelPairs` (`ctadl-query-diff/src/driver.rs:21`), their CLI
flags, and `Report::label_pairs`. In `sarif-canon`: `CanonThreadFlow::Endpoints`
(`sarif-canon/src/types.rs:198`), the `endpoints_rule` argument of `canon_runs` and of the
specs and theorems that carry it, and the endpoints functions of `canon.rs` and `prims.rs`.
`sarif-canon/src/label_pairs.rs` stays as it is.

## Concerns

None open. Each was decided and folded into the requirements.
