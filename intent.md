# Explicit queries in Portcullis

`ctadl query` should report what a query asks for, and a model file should be
able to state the query. Today the models say only what the sources and sinks
are, and how many paths come back is a property of the engine that
`docs/query.md` describes through labels. A `query` statement says it directly,
and labels leave the contract.

This replaces the default that goal.md aims for, one witness per live label
pair. That default becomes one query among those a model can write.

## The statement

```
// One path from some source to some sink. Also what runs when no query is written.
query(source -> sink);

// One path for each source that reaches a sink.
query(each source -> sink);

// One path for each sink that is reached.
query(source -> each sink);

// One path for each connected pair.
query(each source -> each sink);

// Restricted by kind, and named.
query(each source(kind = "UserInput") -> sink(kind in {"CommandInjection", "SqlInjection"}),
      name = "injection");
```

- A query is a head with no body, ended by `;` like any fact
  (`docs/portcullis.md:128-138`). A `query` with `:-` is a load-time error.
- Its argument is two endpoint sets joined by `->`, the source side on the
  left. `->` reads as it does in a flow (`docs/portcullis.md:573-577`).
- Each side has a quantifier, `each` or `any`. Leaving it off means `any`.
- Each side names a relation: `source` on the left, `sink` on the right. Bare,
  it is every source or every sink the models derive
  (`docs/portcullis.md:378-381`).
- A side may select by `kind` with the attribute operators of a body atom:
  `=`, `!=`, `in { … }` (`docs/portcullis.md:316-336`). `kind` is the only
  attribute a side takes.
- `name` is an optional attribute of the query, a string. Each result says
  which query it answers.

## What each form promises

Write `S` and `T` for the sources and sinks the two sides select.

| Query | Reports | Nothing reported means |
|---|---|---|
| `any S -> any T` | one path, if any source in `S` reaches any sink in `T` | no source in `S` reaches a sink in `T` |
| `each S -> any T` | for each source in `S` that reaches a sink in `T`, one path from it | that source reaches no sink in `T` |
| `any S -> each T` | for each sink in `T` that a source in `S` reaches, one path to it | no source in `S` reaches that sink |
| `each S -> each T` | for each source in `S` and sink in `T` with a flow, one path between them | that pair has no flow |

- One source is a vertex together with whether the source on it is saturating.
  A saturating and a plain source on one vertex are two sources, since they can
  reach different sinks. A source declared on a function is one source per call
  site. One sink is a vertex.
- Every reported path is a real path of the index from a source in `S` to a
  sink in `T`.
- Which path is reported is not promised beyond that. The output stays a
  function of the input: the same SARIF every time.
- These claims are about the index, which approximates the program
  (`docs/limitations.md`).
- A query may report more paths than its form asks for only if the spec says
  so; the intent is that it reports what is asked and no more.

## Rules around it

- **The default is a single path.** When no loaded model file has a `query`,
  `query(source -> sink);` runs. A written query replaces it; it does not add
  to it.
- **Several queries.** Each is answered and the output is their union. A path
  that answers two queries is reported once and credited to both.
- **Phase.** `ctadl query` reads `query` statements. `ctadl index` treats them
  as it treats a rule that contributes nothing to its phase
  (`docs/portcullis.md:692-709`).
- **Kinds are selectors.** A `kind` still names what a source or a sink is
  (`docs/portcullis.md:391-397`), and its only effect on what is reported is
  through a query that selects by it. The label-pair contract of
  `docs/query.md` is one `any -> any` query per pair of kinds.
- **Cost.** A form with `each source` runs one search per source, so its time
  grows with the number of sources. `each -> each` reports up to one path per
  pair. No form has a limit.
- **The cover** is two queries: `each source -> sink` and
  `source -> each sink`.

## What changes around it

- `docs/query.md` states the contract as the four forms. `Live`, `Wit(R)` and
  refinement by splitting labels go, or stay only as the account of a query
  per pair of kinds.
- `docs/portcullis.md` documents `query`, and stops saying that a flow from
  any source to any sink is reported (`docs/portcullis.md:45`,
  `docs/portcullis.md:392`, `docs/portcullis.md:845`).
- goal.md is rewritten or dropped: its summary and its steps assume the
  label-pair default.
- The default output shrinks to one path. Tests that count results state the
  query they mean. A test that wants a result per sink writes
  `source -> each sink`; it no longer needs a kind per sink.
- `C0002` and `C0007` read everything a full search reaches, so no profile
  that reports paths writes them. `debug` loses `C0002` and `agent` loses
  `C0007`; `machine` keeps `C0002`. Every profile that reports paths can then
  stop a search early.
- `ctadl diff-query --label-pairs-only` compares label pairs
  (`docs/query.md:78-82`). What it compares under explicit queries is for the
  spec.

## Not in this work

- User-defined relations. The sides of a query name `source` and `sink` only.
  The grammar leaves room for another relation name in the same place.
- Kinds that change which paths are valid, such as a sanitizer for one kind.
- Removing `kind`, `taintLabels` or `sinkLabels`.

## Open

1. **A path with no location.** A path is dropped when no SARIF location
   resolves for it (`docs/query.md:143-147`). Under the default that turns a
   flow into "no flow". Either the search picks another path or the result is
   reported without a code flow.
2. **How the query name reaches SARIF.** Every path result is `C0001` today. A
   property on the result, or a sub-rule id such as `C0001/injection`.
3. **A query with no name.** Whether it gets a generated one, and what a
   result credited to it says.
4. **The built-in models.** Whether they ship queries of their own
   (`docs/portcullis.md:69`), so that a run with only the defaults reports
   more than one path.
