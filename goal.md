# Goal: a label-pair correctness criterion for `ctadl query`

## Summary

`ctadl query` should guarantee one thing by default: for every pair of a source
label and a sink label, if any source with the first label reaches any sink with
the second, the output holds a witness path between some such source and some
such sink. It does not promise which source, which sink or which path.

Labels describe threat models. A source label might mean "data exposed to the
Internet" and a sink label "information leak of kind K". A witness for the pair
says that threat exists; no witness says it does not. Enumerating every instance
is expensive, so it becomes something the client asks for, through options that
make the query finer-grained, on the queries where it matters.

This gives the engine room to change algorithms. Nothing in the contract depends
on which endpoints or paths it picks.

## The criterion

### Sets

- `V`: the taint vertices of the index.
- `L`: the labels the models use.
- `P = L × L`: the label pairs that count as a threat. Every source label paired
  with every sink label counts.
- `Src(a) ⊆ V`: the vertices the models declare as sources with label `a`.
- `Snk(b) ⊆ V`: the vertices the models declare as sinks with label `b`.
- `Paths`: the valid taint paths of the index. A path `π` has a first vertex
  `src(π)` and a last vertex `snk(π)`.
- `ends(X) = { (src(π), snk(π)) | π ∈ X }` for a set of paths `X`.
- `Reach = ends(Paths) ⊆ V × V`: the connected vertex pairs.
- `R`: the set of paths the query reports (the `C0001` results).

### Live and witnessed label pairs

```
Live   = { (a,b) ∈ P | Reach   ∩ (Src(a) × Snk(b)) ≠ ∅ }
Wit(R) = { (a,b) ∈ P | ends(R) ∩ (Src(a) × Snk(b)) ≠ ∅ }
```

### The contract

```
(1) R ⊆ Paths                                   every reported path is real
(2) ends(R) ⊆ ⋃ { Src(a) × Snk(b) | (a,b) ∈ P } every reported path witnesses a threat
(3) Live ⊆ Wit(R)                               every live threat is witnessed
```

(1) gives `Wit(R) ⊆ Live`, so with (3) the contract is `Wit(R) = Live`. `R` may
be any set of paths between those bounds: a smallest `R` has `|Live|` paths or
fewer, and `R = Paths` restricted to labelled endpoints is the all-pairs answer.

### Consequences

- **Absence is exact.** `(a,b) ∉ Wit(R)` implies
  `Reach ∩ (Src(a) × Snk(b)) = ∅`. Only enumeration is given up; the claim that
  a threat is absent is as strong as under all-pairs.
- **Equivalence of outputs.** Outputs `A` and `B` agree iff
  `Wit(R_A) = Wit(R_B)`. Two engines that meet the contract on the same index
  and models always agree.
- **Determinism is separate.** For a fixed build, index, models and options, `R`
  is a function of the input: the same SARIF every time
  (`docs/debugging.md:175`). Only across builds may `R` move within the contract.
- **Witness quality is not in the contract.** Shortest path, fewest summarized
  steps and the like are best effort. Promising them would take back the freedom
  the criterion gives.

### Refinement by splitting labels

A split is a new label set `L′` with a map `σ : L′ → L` and finer endpoint sets
that partition the old ones:

```
Src(a) = ⋃ { Src′(a′) | σ(a′) = a }
Snk(b) = ⋃ { Snk′(b′) | σ(b′) = b }
P′     = { (a′,b′) | (σ(a′), σ(b′)) ∈ P }
```

Then `Live = { (σ(a′), σ(b′)) | (a′,b′) ∈ Live′ }`. Splitting never loses a
threat; it only says more about where it is. The same contract, applied to the
split labels, gives every stronger guarantee discussed:

| Split | What the contract then guarantees |
|---|---|
| none | one witness per live label pair (the default) |
| sinks, one label per vertex | every reached sink has a witness, per source label |
| sources, one label per vertex | every source that reaches a sink has a witness, per sink label |
| both, one label per vertex | a witness for every connected pair: `ends(R) = Reach` on labelled endpoints |

So the client controls granularity through one dial, and pays for the resolution
they ask for.

## What the engine does today

Read from the code at `a4c10c884`.

- **Guarantee.** One forward breadth-first search per source label, all sources
  of the label as one start set. It reports one shortest path per reached sink
  vertex (`ctadl-ascent/src/query_engine/search.rs:692`, `search.rs:746-763`).
  In the terms above: `P = L × L` with sinks split per vertex. It is already
  weaker than all pairs, and a source whose flow merges into states first
  reached from another source gets no path of its own.
- **Sink labels are ignored.** Sources are grouped by label; sinks are keyed by
  vertex alone and are targets of every label's search (`search.rs:637-656`,
  `search.rs:711-713`). `docs/portcullis.md:391` says a flow needs the same kind
  on both ends; the code does not enforce it. A `C0001` result's `taintLabels`
  holds source labels only (`ctadl-ascent/src/query_engine/formatter.rs:3207`).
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

## Prerequisites

1. **Honour sink labels.** Partition sinks by label in the search, apply `P`,
   and write the sink label on the `C0001` result. Without this the criterion
   cannot be stated against the output.
2. **Let a model pin one call site.** Today a call-site anchor keeps only callee
   and caller (`ctadl-ascent/src/models/portcullis/emit.rs:730-735`), and
   `EndpointMatch` has no site field (`ctadl-ascent/src/models/matches.rs:165`),
   so the finest sink is (callee, caller, argument, path). "Is this particular
   sink reachable with label X" needs the site carried through.
3. **Give results a stable identity.** Exclusion, drill-down and baselines all
   need to name a result or an endpoint from a previous run.

## Options for clients

Ways a client makes a query finer or its results better. "Cheap" means the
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
| Exclude known endpoints and witness again | cheap after prerequisite 3 | start set `search.rs:697`, target test `search.rs:711` |
| Pin a sink to one call site | medium (prerequisite 2) | `emit.rs:730` |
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

- **`diff-query`.** The default comparison should be `Wit(R_A) = Wit(R_B)`, so
  nothing the contract leaves free is compared and nothing comes to depend on
  it. `--endpoints-only` stays for comparing witness-path changes only. The
  canonical form is proved with Verus; a label-pair mode means a mode parameter
  in place of `endpoints_rule: Option<A>` (`sarif-canon/src/canon.rs:1162`), a
  new cut next to `spec_endpoints_result` (`canon.rs:205`), a sink-label field
  in `Props` (`sarif-canon/src/types.rs:70`), and set rather than multiset
  comparison.
- **Record the guarantee in the run.** Write the criterion and any split keys
  into the SARIF so a diff can refuse, or drop to the weaker level, when two
  files were made under different guarantees. Nothing records this today.
- **Tests.** Many assume one result per sink: about 14 of 48 flowy fixtures
  (`ctadl-ascent/src/codegen/flowy.rs:262`), `reference_parity.rs`, several
  `cli.rs` tests (`ctadl-ascent/tests/integration/cli.rs:304`, `cli.rs:1149`),
  and the nightly `expected_lines` cases (`xtask/src/regression.rs:1296`). Each
  either runs with sinks split by site or gets one label per expected flow.
  Nearly all test models use a single label today.
- **Docs.** `docs/portcullis.md:391` (same kind), `docs/debugging.md:163-181`
  (witness choice) and `docs/spec.md` section 4.5 state the old behaviour.

## Open questions

1. **What is `P`?** Decided: all pairs `L × L`. A source label and a sink label
   are independent threat-model halves. The diagonal `{ (a,a) }` that
   `docs/portcullis.md:391` documents is wrong, and a relation the model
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
