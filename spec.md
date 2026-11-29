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
  and sink it connects. It carries `taintLabels`, `sinkLabels`, `sourceFunctions`,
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
  (`ctadl-ascent/src/query_engine/formatter.rs:1664-1679`); a side that is `each` begins with
  `each ` (`ctadl-ascent/src/models/portcullis/ast.rs:130-145`).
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
  owner name and physical locations as the `C0003` result of that source, and its `sink` as
  the `C0004` result of that sink.
- R3. **Ends are stable.** Two runs over indexes of the same program that differ only in
  instruction, function or logical-location numbering write ends that `diff-query` compares
  equal.
- R4. **Nothing else in the SARIF changes.** Labels, code flows, messages, other results,
  notifications and the recorded query are as before.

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
- R8. **The rest is compared as today.** Non-path results are compared whole as a multiset;
  notifications, invocation statuses and run queries as in every mode.
- R9. **Files with different queries are `DIFFERENT`**, as today. Pairs mode then compares the
  path results by (source, sink).
- R10. **A path result without ends is an error.** In pairs mode, a file with a path result
  that lacks `source` or `sink` is refused with exit code 2 and a message that names the file
  and `--strict`.

**Flags**

- R11. **`--strict` compares every result whole**, exactly as the default does today: same
  report, same exit code, for every pair of files. It reads `source` and `sink` as part of a
  path result.
- R12. **`--endpoints-only` and `--label-pairs-only` keep their meaning**, except that
  `--endpoints-only` leaves `source` and `sink` in the comparison and `--label-pairs-only`
  leaves them out. `--strict`, `--endpoints-only` and `--label-pairs-only` are mutually
  exclusive.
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
  and `--help` describe pairs mode, `--strict` and the two properties. None cites a
  requirement number.
- R17. **Tests cover the default on real output.** On `ctadl query` output: a changed
  interior step, a changed label, a duplicated path result and a path that takes another
  route between the same ends report nothing; a path result removed with its connection, and
  one with a changed end, are reported as exactly that. Under `--strict` each of the first
  four is reported. Under `any -> any`, two files whose one path connects different pairs
  compare identical.
- R18. **The proved cores stay proved.** The canonical form of a result still carries
  everything `--strict` compares, `source` and `sink` included, and the `sarif-canon` proofs
  hold of it. The comparison of connections uses the proved multiset merge on sorted,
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

`Props` (`sarif-canon/src/types.rs:70`) gains `source` and `sink`, each an optional end: the
vertex atom (rewritten as `taintVertex` is), the owner atom, the physical locations as a bag
of `Physical`, and the saturating flag. The canonical form sorts the bag, and the result
order compares the two ends like any other property, so `--strict` and `--endpoints-only`
see them. `render` prints them under their SARIF names.

### D3. Pairs mode (R5-R10)

`Mode` gains `Pairs`, the default, and `Full` is what `--strict` selects
(`ctadl-query-diff/src/driver.rs:21`, `ctadl-query-diff/src/driver.rs:47`). `Pairs` follows
the shape of `LabelPairs` (`ctadl-query-diff/src/driver.rs:90-101`,
`ctadl-query-diff/src/driver.rs:172`): the path results are taken out of the parsed runs,
each gives its connection, the rest is made canonical and compared as in `Full`.

The form comes from the parsed query text of each file: a side is `each` when it begins with
`each `. `read_runs` returns the form beside the query row
(`ctadl-query-diff/src/parse.rs:186`). When the two files' forms differ, or a file has runs
of several forms, the connection is the full (source, sink) pair; the files are `DIFFERENT`
by their queries anyway.

A connection is `(Option<End>, Option<End>)`, a side `None` where the form drops it. Under
`any -> any` every path result gives `(None, None)`, so each file has zero or one
connection. Connections are sorted by a total order on ends, made repeat-free, and compared
with `multiset_diff`, as label pairs are. Samples are ordered by their printed form.

Cost: one pass over the path results and a sort of the distinct connections. No path
result's code flow is made canonical in pairs mode, so it is cheaper than strict.

### D4. Report and CLI (R11-R15)

`Report` (`ctadl-query-diff/src/report.rs:12`) gains `connections: Option<Connections>`,
shaped like `LabelPairs` (`ctadl-query-diff/src/report.rs:58`), and a `mode` field that
replaces `endpoints_only`. `identical` (`ctadl-query-diff/src/report.rs:72`) includes the
connections. `DiffQueryArgs` (`ctadl-ascent/src/main.rs:161`) gains `--strict`, in one
conflict group with the two older flags.

### D5. Documents (R16)

`docs/spec.md` F12 and the proof paragraph (`docs/spec.md:270-281`) name pairs mode as the
default. `docs/query.md` *Equivalence of outputs* (`docs/query.md:179-186`) says that two
correct outputs of one query compare identical by default under every form.

## Concerns

- C1. **The SARIF does not say which source and sink a path connects.** The intent reads as
  a change to `diff-query` alone, but a path result's ends cannot be recovered from the file:
  the code flow's first and last step are not always the ends, and some paths have no code
  flow. Options: (a) `ctadl query` writes `source` and `sink` on each path result (R1-R4,
  D1); exact, but changes the output format and what `--strict` compares. (b) Use the first
  and last step, and the primary location when there is no code flow; no format change, but
  wrong for the cases above. The spec assumes (a).
- C2. **"According to the `query` semantics" against "the set of (source, sink) pairs".**
  Under `any -> any`, two correct runs may report paths between different pairs; under
  `each -> any`, to different sinks. Options: (a) cut the pair down by the query's form (R5),
  so two correct outputs of one query always compare identical; a real regression that moves
  the one `any -> any` path is not seen. (b) Always compare full pairs; simpler, and sees
  every change, but two correct `any -> any` outputs can be `DIFFERENT`. The spec assumes
  (a).
- C3. **Files written before this change have no ends.** Options: (a) refuse them in pairs
  mode with exit 2, pointing at `--strict` (R10); this breaks the rule that a flag never
  changes whether a file is accepted (`docs/debugging.md:329`). (b) Fall back to the thread
  flows' endpoints for such results; accepts every file, but compares something weaker
  without saying so. (c) Treat a missing end as "unknown", which equals itself; two old
  files with any paths then compare identical. The spec assumes (a).
- C4. **What else the default compares.** The intent says the default ignores labels. The
  spec keeps `C0003`/`C0004` results compared whole (R8), so a renamed kind still makes two
  files `DIFFERENT` through their `taintLabels`, and a path that loses its code flow does so
  through the `CTADL0103` notification's count. Options: (a) keep R8; the default still says
  when the matched sources and sinks changed. (b) Also drop `taintLabels` from `C0003` and
  `C0004` results, and the `CTADL0103` notification, in pairs mode. The spec assumes (a).
