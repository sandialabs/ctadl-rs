# Goal: a label-pair correctness criterion for `ctadl query`

## Summary

`ctadl query` should guarantee one thing by default: a witness path for every
label pair that some source and sink connect, with no promise of which source,
which sink or which path. [docs/query.md](docs/query.md) states the guarantee.

Labels describe threat models. A source label might mean "data exposed to the
Internet" and a sink label "information leak of kind K". A witness for the pair
says that threat exists; no witness says it does not. Enumerating every instance
is expensive, so it becomes something the client asks for, through options that
make the query finer-grained, on the queries where it matters.

This gives the engine room to change algorithms. Nothing in the contract depends
on which endpoints or paths it picks.

## The criterion

The criterion is the contract of `ctadl query`, stated in
[docs/query.md](docs/query.md): the sets, the live and witnessed label pairs
`Live` and `Wit(R)`, the three clauses, their consequences and refinement by
splitting labels. The rest of this document uses its definitions.

## What the engine does today

Read from the code at `a4c10c884`.

- **Guarantee.** One forward breadth-first search per source label, all sources
  of the label as one start set. It reports one shortest path per reached sink
  vertex (`ctadl-ascent/src/query_engine/search.rs:692`, `search.rs:746-763`).
  In the terms of `docs/query.md`: `P = L × L` with sinks split per vertex. It
  is already weaker than all pairs, and a source whose flow merges into states
  first reached from another source gets no path of its own.
- **The search does not group sinks by label.** Sources are grouped by label;
  sinks are keyed by vertex alone and are targets of every label's search
  (`search.rs:637-656`, `search.rs:711-713`). While every pair counts this has
  no effect on the output, so grouping sinks by label is left to the step that
  needs it.
- **A `C0001` result carries its sink labels.** This one is read from the
  code after `a4c10c884`. A result carries the labels of every source on its
  first vertex as `taintLabels` and of every sink on its last vertex as
  `sinkLabels` (`ctadl-ascent/src/query_engine/formatter.rs:3214-3215`), so
  `Wit(R)` can be read off the output.
- **No early exit.** The search explores everything reachable and records every
  target (`ctadl-ir/src/graph/mod.rs:299-316`).
- **Pairing is in the formatter.** It re-searches each distinct (source vertex,
  sink vertex) pair over the union of found paths and emits one result per
  distinct node sequence (`formatter.rs:2608-2664`).
- **No refinement options.** `ctadl query` takes models, an output and a SARIF
  profile (`ctadl-ascent/src/main.rs:673-695`). There are no limits, filters,
  budgets, baselines or suppressions.
- **No per-label reporting.** "No flow" (`CTADL0102`, the `open` result) and the
  endpoint counts (`CTADL0100`) are run-wide (`formatter.rs:718-809`). A label
  that matched endpoints but has no flow is told apart from a flow only by the
  absence of a result.
- **`C0003`/`C0004` mean matched, not reached.** One per matched endpoint, with
  nothing saying whether it took part in a flow (`formatter.rs:3392-3516`).
- **Results have no stable identity.** No `fingerprints` or
  `partialFingerprints`. The primary location of a `C0001` is the first span
  where the pair was tested, usually but not necessarily the sink call
  (`formatter.rs:2611-2659`).

## What each step needs

The goal is to change the default: report a witness per live label pair and no
more, so the search can stop early. Some of what is needed is for that change;
the rest is for particular client options, and blocks only those options.

**To state the criterion against the output.** Done.

1. **Sink labels in the output.** Every pair counts, and a `C0001` result
   carries its sink labels, so `Wit(R)` is read off the output
   (`docs/query.md`).

**To change the default.** Today the engine does more than the contract asks.
Doing less needs:

2. **A label-pair `diff-query` mode.** Done: `ctadl diff-query A B
   --label-pairs-only` compares `Wit(R_A) = Wit(R_B)` (see *What changes
   around the query*). It is how a change to the search is checked against
   the contract, since every other comparison flags paths the contract leaves
   free. It compares `C0002` and `C0007` in full, so until open question 2 is
   answered it reports a search that stops early as `DIFFERENT` there.
3. **An early exit per label pair.** The search stops for a pair once it has
   a witness. That needs the search to group sinks by label, and an answer to
   open question 2, since `C0002` and `C0007` read everything the search
   reaches.
4. **Tests that do not assume one result per sink** (see *What changes around
   the query*). Each runs with sinks split by site, or gets one label per
   expected flow.

**For particular options.** Neither blocks the default.

5. **Let a model pin one call site.** Needed by *pin a sink to one call
   site*. Today a call-site anchor keeps only callee and caller
   (`ctadl-ascent/src/models/portcullis/emit.rs:730-735`), so it fans out to
   every call of the callee in the caller, and `EndpointMatch` has no site
   field (`ctadl-ascent/src/models/matches.rs:165`). *Split sinks by site*
   does not need it: the search already has one vertex per call site.
6. **Give results and endpoints a stable identity.** Needed by every option
   that names something from an earlier run: *exclude known endpoints and
   witness again*, *drill down* on a finding the client has looked at, and
   baselines and suppressions. Results carry no `fingerprints` or
   `partialFingerprints` today.

## Options for clients

Ways a client makes a query finer or its results better. The splits are the
refinement by splitting labels of `docs/query.md`. "Cheap" means the
information or hook is already there.

| Option | Status | Where |
|---|---|---|
| Narrow the model: function attributes, caller-scoped call sites, ports, exact paths, distinct kinds | exists | `docs/portcullis.md:241` |
| Prune at index time: skip a body, skip a dispatch, value-only flow, bound access paths | exists, needs a re-index | `docs/portcullis.md:409` |
| Split sinks by site, caller or callee | cheap | dedup key at `search.rs:755`; relabel after `ctadl-ascent/src/query_engine/endpoints.rs:259` |
| Split sources by site, caller or callee | cheap to write; one search per part, losing the shared visited set | partition at `search.rs:637` |
| Verdict per label pair: witnessed, no flow, no endpoints matched | cheap | run-wide `PathOutcome` at `formatter.rs:318` |
| Reached-sink count per label; a "reached" flag on `C0004` | cheap; computed and only logged | `search.rs:785` |
| Drill down: all sinks one source reaches | cheap | a single-start search |
| `k` witnesses with distinct sinks | cheap | target list at `search.rs:757` |
| Exclude known endpoints and witness again | cheap after a stable identity (step 6) | start set `search.rs:697`, target test `search.rs:711` |
| Pin a sink to one call site | medium (step 5) | `emit.rs:730` |
| Time or count budget, with a truncation notification | medium | the search loop has no cancel (`ctadl-ir/src/graph/mod.rs:354`); breadth-first order makes a partial answer well defined |
| Split by file | medium | source info is loaded only in the formatter (`formatter.rs:2738`) |
| Drill down: all sources reaching one sink; exact reached-source count | hard | there is no backward search |
| Sanitizers: models that block taint | missing | no such model head (`docs/portcullis.md:378-389`) |

Notes:

- "Split sinks by site" reproduces today's output, so it is the migration path
  for anything that depends on one result per sink.
- The split keys are the same mechanism with a different partition key. Sources
  and sinks split independently, so a client can enumerate sinks for one threat
  without multiplying by sources.
- The verdict and the reached-sink count tell a client whether one witness
  stands for one flow or hundreds, which is what tells them to split.
- Drill-down is where enumeration should usually happen: on a finding the client
  has looked at, not across the whole query.

## What changes around the query

- **`diff-query`.** Done: `--label-pairs-only` compares the `C0001` path
  results as `Wit(R_A) = Wit(R_B)` (`docs/query.md`) and everything else in
  full, so a check of the contract compares nothing the contract leaves free.
  The default stays the full comparison: it compares everything, and a flag
  only makes the check looser. The label pairs are computed and compared by
  `label_pairs` (`sarif-canon/src/label_pairs.rs`) and
  `theorem_label_pairs_diff` (`sarif-canon/src/theorems.rs`), proved with
  Verus next to `canon_runs`, which did not change. A file with a path result
  lacking `taintLabels` or `sinkLabels` is refused (`docs/debugging.md`,
  *Comparing two query outputs*). Left for later: the label-pair mode is to
  replace `--endpoints-only`.
- **Record the guarantee in the run.** Write the criterion and any split keys
  into the SARIF so a diff can refuse, or drop to the weaker level, when two
  files were made under different guarantees. Nothing records this today.
- **Tests.** Many assume one result per sink: about 14 of 48 flowy fixtures
  (`ctadl-ascent/src/codegen/flowy.rs:262`), `reference_parity.rs`, several
  `cli.rs` tests (`ctadl-ascent/tests/integration/cli.rs:304`, `cli.rs:1149`),
  and the nightly `expected_lines` cases (`xtask/src/regression.rs:1296`). Each
  either runs with sinks split by site or gets one label per expected flow.
  Nearly all test models use a single label today.
- **Docs.** `docs/debugging.md:163-171` (witness choice) states the current
  behaviour. `docs/portcullis.md` and `docs/spec.md` section 4.5 no longer say
  a source's kind must match a sink's.

## Open questions

1. **What is `P`?** Decided: all pairs `L × L`. A source label and a sink label
   are independent threat-model halves. The diagonal `{ (a,a) }` that
   `docs/portcullis.md` used to document was wrong, and a relation the model
   declares is not needed.
2. **Does the speedup survive the other outputs?** The saving needs an early
   exit, but `C0002` tainted instructions and `C0007` absorbing functions are
   projections of everything the search reaches (`search.rs:628-630`). Either
   those profiles keep the full search, or they get their own contract.
3. **Is the default witness count exactly one per pair, or at least one?** "At
   least" lets the engine emit what it finds for free; "exactly" keeps clients
   from depending on extras.
4. **Flag names and where splits live:** query options, model syntax, or both.
5. **Is a backward search worth building?** It is what "all sources reaching
   this sink" and exact reached-source counts need.

## Not goals

- All-pairs enumeration by default.
- Stable choice of source, sink or path across builds.
- A promise about witness quality.

## Note

Remember to merge all the design docs to the design branch when this hits main.
