# A source on a sink's vertex may reach it: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This plans the order of the work, the files and the tests. R*
and D* numbers are the spec's, and the spec wins where they disagree. Each phase builds, passes the gate named in it, and is one commit.

Code, comments, test names and documents never cite R*, D*, P* or phase numbers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1 | the origin mark in the node and the graph; no start has one yet, so nothing changes |
| 2 | 2 | the searches use it: the one phase that changes answers |
| 3 | 3, 4 | 3 is the reach projection and the contract test, 4 is the documents; disjoint files |

Phase 1 is additive, so a regression after Phase 2 has one cause. Phase 3 needs Phase 2: its
fixture is checked under all forms against the answer. Phase 4 cites line ranges of
`answer.rs` that Phase 2 moves. Phases 3 and 4 share no file: Phase 3 owns `search.rs`,
`flowy.rs` and `query_contract.rs`; Phase 4 owns `docs/`.

Test commands used throughout:

    cargo fmt --all -- --check
    cargo clippy --workspace -- -Dwarnings
    cargo test -p ctadl-ascent
    cargo test --workspace
    cargo xtask regression

Before any build, check that no process runs from the target directory
(`/bin/ps -axo pid,command | grep "$CARGO_TARGET_DIR"`).

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Records what R6 is measured against.

- Run `cargo test --workspace` and `cargo xtask regression` on the unchanged tree. Both pass.
- The regression run leaves its files under `$TMPDIR/ctadl_xtask_<pid>`
  (`xtask/src/regression.rs:2926-2928`). Copy that directory to a place outside the
  repository that later runs do not clear, and note its path in the commit message of
  Phase 2, not in any file.
- Build `ctadl` once more into a second target directory (`--target-dir`, outside the
  repository) and keep the binary: Phase 2's gate uses a `ctadl diff-query` that the later
  builds do not replace.

**Gate.** Both commands pass; the copied directory holds one `.sarif` per case that ran a
query. No commit.

## Phase 1: the origin mark (D1, D4; R10 in part)

Depends on: nothing.

**What.** A node can carry an origin, successor generation passes it on or clears it, and a
small table says which vertices are shared. No start gets an origin yet, so no search changes.

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs:116-131` — `CompactNode` and `CompactState` carry
  an origin in the three bytes after `bits` (widen `bits` to `u32`: flags in the low byte, the
  origin in the high 24 bits, zero for none, `index + 1` otherwise). The size assertions at
  `:130-131` stay and still hold. `with_state` (`:170`) copies the origin; the test-only
  `CompactState::node` (`:185`) keeps it. `CompactNode::new` (`:134`) gives no origin. New:
  `origin()` and `with_origin()`.
- `compact.rs:945-953` — the `push` closure of `successors_into` gives each successor the
  node's origin, except across a call. Across a call is: a `Call` edge (`:1069`), a `Return`
  edge (`:1061`), and a summary edge. A summary edge is a step along an `assign` row, forward
  (`assign_by_src` `:971`, `addrs_by_src` `:988`, the saturating read over `loads_by_src`
  `:1029`), whose `Target` is not `Global` and whose two keys are call-argument variables
  with one instruction id. The `#value` steps (`:959-964`), the field-alias back-flow
  (`:1002`), the object hop (`:1016`) and the saturating sink step (`:1043`) keep the origin.
  Whether the node has an origin and its own key is a call-argument variable is decided once
  per node; only then is a destination's key read. So a search with no origin reads no key it
  does not read today, and one with origins reads destination keys only out of call-argument
  variables.
- `compact.rs`, new private `fn same_call(&self, a: VarId, b: VarId) -> bool`. Nothing existing
  serves: `is_call_return` (`:87-91`) reads one variable, and the formatter's `call_arg_site`
  (`formatter.rs:2124-2128`) is a closure over formatter nodes. It unpacks as they do, with
  `as_call_arg` and `CallArgId::try_from`.
- `compact.rs:936-939` — `taint_node` drops the origin. It already builds the tuple from the
  other fields; say so in its doc.
- `compact.rs`, new `pub(crate) struct SharedVertices`: the shared vertices of one answer, as
  `(VarId, Path)`, with their numbers. `new(starts, targets)` takes the start nodes and the
  target vertices; `len()`; `start(node)` returns the node with its vertex's origin, or
  unchanged; `is_home(node)` is whether the node has an origin and is on that origin's vertex.
  It asserts fewer than 2^24 shared vertices, as `:501` asserts on variables. With no shared
  vertex it allocates nothing. Why new: `answer.rs` and `search.rs` both need the same
  numbering and the same target test (D2), and neither file owns the node's bits.

**Tests.**
- *Extends* `a_state_key_round_trips` (`compact.rs:1180`): the loop also ranges over no
  origin, origin 0 and origin 2^24 - 2. The origin round-trips through `with_state` and
  `node`; a node with an origin and the same node without are different state keys;
  `taint_node` of the two is equal.
- *New*, `compact.rs`: `an_origin_is_kept_until_a_call`. New because no test in the file
  asserts on what `successors_into` returns; the others check numbering and layout. It builds
  on the facts of `compact_numbers_every_key_a_search_reaches` (`:1202-1260`), moved into a
  helper both tests call, plus two summary rows, `call_arg(10, RETURN) = call_arg(10, 0)` and
  `call_arg(10, 1) = call_arg(10, 0)`, and one row between call-argument variables of two
  instructions. For every variable and
  materialized path it asserts: the successors of the node with an origin are those of the
  node without, edge by edge, once the origin is dropped; the successor has no origin exactly
  when the edge is a `Call`, a `Return`, or a summary row taken forward; the object hop back
  along `call_arg(10, 1) = call_arg(10, 0)` keeps it; so the copy `y = x`, the store
  into the global, the wiring row `call_arg(10, 0) = x`, the row between two instructions, the
  `#value` step and the object hop keep it.
- *New*, `compact.rs`: `shared_vertices_number_the_vertices_on_both_sides`: a plain and a
  saturating start on one target vertex get the same origin; a start off every target gets
  none; `is_home` is true of a node on its origin's vertex at any level and scope, false of a
  node with another origin or none. New because the type is new.
- Existing, unchanged: every test of `ctadl-ascent`.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test -p ctadl-ascent`.

**As built.**
- `CompactNode::origin`, `with_origin`, `SharedVertices` and its impl carry
  `#[cfg_attr(not(test), allow(dead_code))]`: only tests use them until Phase 2, which
  removes the allows.
- `SharedVertices::new` takes the targets as `&HashSet<(VarId, Path)>`, the type of
  `answer.rs`'s `targets` and the reach projection's sink set.
- `a_state_key_round_trips` checks `taint_node` on a graph built from the shared facts
  helper (`numbering_facts`), at variable 0; the other round-trip checks stay at variable 7.
- The row between call-argument variables of two instructions is
  `call_arg(11, 0) = call_arg(10, 0)`, with no `call` row at 11.
- `an_origin_is_kept_until_a_call` ranges over both levels and both scopes, so it covers the
  saturating read too, and checks each step's origin against an oracle written apart from
  `successors_into`. It also checks that the reverse hop `y -> x` keeps the origin.

## Phase 2: one ordinary search (D2, D3; R1-R3, R6, R7, R9, R11, R12, R14, R10)

Depends on: 1.

**What.** `answer_counted` gives each start on a shared vertex its origin and runs one search
under an `any` source side, one per start under an `each` one, each with every target. A
state is a target unless it is home. This changes answers when a run has a shared vertex,
and only then.

**Files.**
- `ctadl-ascent/src/query_engine/answer.rs:217-261` — build `SharedVertices` from the starts
  and the targets (reuse `compact.rs`, Phase 1), map each start through `start()`, and drop
  `without`, the `shared`/`apart` partition and the loop over shared sinks. What is left is
  `search(&starts, ..)` or one `search(&[start], ..)` per start.
- `answer.rs:279-288` — `search_some` goes; `answer_counted` already returns early when a
  side is empty (`:215-217`).
- `answer.rs:298-301` — the assertion goes. In its place, in a debug build: when no start has
  an origin, no state of the search has one.
- `answer.rs:303-311` — the visit closure: a state is a target when its vertex is in
  `targets`, it is not home (`SharedVertices::is_home`), and its vertex is not yet in `seen`.
  A home state does not enter `seen`.
- `answer.rs:330-337` — the first state of a chain has an origin when its vertex is shared,
  so `endpoint_node(&start)` no longer equals it. Compare with the start mapped through
  `start()`.
- `answer.rs:68-80` — `AnswerStats` gets `shared_vertices`, set from `SharedVertices::len()`.
- `ctadl-ascent/src/query_engine/search.rs:164-175` — `QUERY_STATS` gets
  `shared_vertices={}`, after `sinks`.
- Doc comments that state the present rule: `answer.rs:1-21` (module), `:39-41`
  (`QueryPath`), `:289-290` (`search`), `:615-617` (the test), and `search.rs:37-39` (a path
  is the first state that is a target on a target vertex). They state the new rule and that
  the searches are one or one per start.

**Tests.** All in the test module of `answer.rs`.
- *Extends* `assert_walk` (`answer.rs:397`), which `run` calls on every path of every test:
  a path has at least one step, and a path whose sink is its start's vertex has a `Call` or
  `Return` step, or a step between two call-argument variables of one instruction.
- *Extends* `a_source_on_a_sink_vertex_is_not_a_path` (`:619`) into a table of fixtures, each
  with the pairs expected under each of the four forms, and renamed for what it now says
  (for example `a_source_on_a_sink_vertex_reaches_it_only_across_a_call`). `name` (`:459`)
  is widened to print a call-argument variable. It runs `answer_counted` and also asserts
  `searches` is 1 under an `any` source side and the number of sources under an `each` one,
  and `shared_vertices`. Rows:
  1. The fixture as it is (`b = a`; sources `a`, `b`, `c`; sinks `b`, `c`): `(a, b)` alone
     under all four forms; two shared vertices. This is also the shared vertex reached from
     another source across no call.
  2. Only the `#value` round trip: a source and a sink on `b`, `b.#value` materialized, no
     row: no path.
  3. A loop through an entered callee: `v` a source and a sink in function 1;
     `actual(1) = v`; `call_facts`' call at site 1 (`:664`); in the callee `$g = formal(0)`;
     in function 1 `v = $g`: `(v, v)` under all four forms.
  4. A loop through a summary edge: `call_arg(10, 0) = v`,
     `call_arg(10, 1) = call_arg(10, 0)`, `v = call_arg(10, 1)`, with no `call` row: `(v, v)`.
  5. The round trip across a summary: a source and a sink on `call_arg(10, 1)` with the one
     row `call_arg(10, 1) = call_arg(10, 0)`: that vertex reaches itself.
  6. Row 4 with a plain and a saturating source on `v`: two paths under an `each` source
     side, one from each; one under an `any` one. And row 2 with both: no path.
  7. Two shared vertices and `c = b`, sources and sinks on both: `(b, c)` by the copy and
     `(c, b)` by the object hop under the three forms with an `each` side, and neither
     reaches itself. Under `source -> sink` the one path is `(b, c)`, where the unchanged
     tree reports `(c, b)`: the pair is connected either way, and which path is reported may
     differ (R7). Confirm the unchanged tree's answers before editing.
  8. A loop through a global only (`$g = v`, `v = $g`): no path.
- Fixtures do not put a shared vertex on a formal that has callers. Such a formal reaches
  itself by a `Return` to a caller's argument and the `Call` back from it; no run builds it,
  since an endpoint stays on a formal only when its function has no call
  (`ctadl-index/src/facts/query_endpoint.rs:147-176`).
- Existing, unchanged: every other test of the module, `query_contract.rs`,
  `reference_parity.rs`, `determinism.rs`, `step_props.rs`, the goldens.
- Regression: every case's known answer as in Phase 0, and the same connections in every
  SARIF: no nightly model has a shared vertex.

**Cost (R10).** A search adds only states with an origin. Under an `any` source side with
`k` shared vertices that is up to `k` home routes, each explored once, and they may overlap:
the bound is their sum, not their union. The spec leaves this without a limit;
`shared_vertices` in `QUERY_STATS` is what shows it. Nothing is added per state or per edge
when no start has an origin.

A search from a start on a shared vertex may also run longer than today's. Under an `each`
sink side it stops early only when every target is reached, its own vertex included, so
unless the start loops home it runs to its end; and a start whose only target is its own
vertex is searched, where today it is skipped. Each is at most one ordinary search, and
`searches_without_sink` and `states_without_sink` rise with them. Runs with no shared vertex
are not affected.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`, `cargo xtask regression`. Then, with the `ctadl` kept in Phase 0,
`ctadl diff-query --strict <baseline>.sarif <new>.sarif` for each case's SARIF of the Phase 0
copy against this run's: no difference. `grep -n "search_some\|without\|apart" answer.rs`
finds nothing.

**As built.**
- The grep finds `searches_without_sink` and `states_without_sink`: existing `AnswerStats`
  fields that `QUERY_STATS` prints and the cost note above names, kept rather than renamed.
  No `search_some`, `apart` or `without` closure remains.
- Phase 1's `dead_code` allows are all gone: `answer.rs` uses every item.
- `search` takes the `SharedVertices`. The debug assertion that a search with no origin at
  its starts reaches none runs per state in the visit closure, not after the search.
  `shared_vertices` accumulates with `+=` like the other `AnswerStats` fields.
- `name` prints a call-argument variable as `insn.index` (`10.1`).
- Row 6 is two rows (row 4 with both levels; row 2 with both). Row 8 adds a sink `w = $g`, so
  it expects `(v, w)` under all four forms and no `(v, v)`: the global is crossed and still
  brings `v` no path home. Every row also asserts that no pair is reported twice; row 2 checks
  that the `#value` round trip is in the graph.
- Row 7's baseline was confirmed by running the fixture on the unchanged `answer.rs`:
  `[(c, b)]` under `source -> sink`, `[(b, c), (c, b)]` under the other three.
- Gate: `diff-query --strict` of the 638 SARIF files of the Phase 0 copy against this
  run's: all identical.

## Phase 3: the reach projection and the contract (D5, R13)

Depends on: 2.

**What.** `reach_projection` follows the rule and emits no seed rows, and the contract test
checks a fixture with shared vertices against it. For fixtures with no shared vertex the
readers see what they saw.

**Files.**
- `ctadl-ascent/src/query_engine/search.rs:273-326` — `reach_projection`: build
  `SharedVertices` from the sources and the sinks (reuse, Phase 1) and start each search
  through `start()`. A state on a sink vertex is emitted unless it is home; a call-argument
  state is emitted as today, home or not. `taint` starts empty instead of from `seed_rows`;
  `seed_rows` stays for `answer_query` (`:204`). The doc comment (`:273-279`) and the
  module doc (`:41-42`) say what the rows are.
- `ctadl-ascent/src/codegen/flowy.rs:452-461` — `engine_observable` needs no change in code;
  fix its doc if it mentions seed rows.
- `ctadl-ascent/tests/integration/query_contract.rs:669-678` — the comment about endpoints
  reaching themselves goes. `Flowy::table` and `Flowy::answer_on` (`:650-720`) are split so
  the part that reads the projection and the part that names a path's ends take the facts
  and a naming function, and the hand-built fixture calls the same code.

**Tests.**
- *Extends* `each_each_is_the_reach_table` and `every_form_follows_from_the_table`
  (`query_contract.rs:765`, `:822`) with one more fixture beside `labels.c` and the Flowy
  ones: hand-built `QueryFacts` with a hand-written `Table`, as `labels.c` has one
  (`:280-314`). The facts are in one function, every endpoint with a kind of its own:
  - `v`, a source and a sink, with the summary loop of Phase 2's row 4: reaches itself;
  - `w`, a source and a sink, with `w = u` and a source on `u`: `u` reaches `w`, `w` does not
    reach itself;
  - `t`, a sink only, with `t = v`: `v` reaches `t`.

  It asserts the table read from `reach_projection` equals the hand-written one, and
  `check_forms` over `forms(..)` with kinds of this fixture, answered by `taint_analysis`.
  It is left out of the comparison with `engine_observable` and the reference evaluator,
  which are computed from a Flowy file.
- Existing, unchanged: the Flowy fixtures and `labels.c` in both tests, `reference_parity.rs`,
  the tests of `flowy.rs`.

**Gate.** `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test -p ctadl-ascent`.

**As built.**
- Call-argument states are emitted whatever their origin, except a home state: a home state
  is on its origin's vertex, a sink vertex, and a row there would list the source as reaching
  itself across no call. The start state is skipped as before; with no seed row, a source on a
  call-argument vertex has no row at its own vertex. The one reader outside the contract test,
  `engine_observable`, reads only rows on sink vertices, so neither changes what it sees.
- `projected_table` and `engine_answer` in `query_contract.rs` take the facts and one naming
  function (a source by its kind, a sink by its vertex), not two. `projected_table` also
  asserts every row on a sink vertex belongs to a source. `Table` derives `PartialEq, Eq`; the
  unused `Flowy::endpoints` is gone.
- The hand-built fixture (`Shared`) catches seed rows (checked by putting them back) but not
  a missing home skip: in it no route comes home in a state other than the start's, which is
  already visited. The table test of `answer.rs` covers that skip for answers.

## Phase 4: the documents (R15; R4, D4)

Depends on: 2.

**What.** The documents state the new rule. No code.

**Files.**
- `docs/query.md:50-52` — the `Paths` entry: every path has a step; what a step is; a source
  on a sink's vertex reaches it exactly by a route across a call; no path by the `#value`
  round trip or the alias round trip.
- `docs/query.md:228-237` — "The searches": one search under an `any` source side, one per
  source under an `each` one, each with every sink; the sentences about a sink left out and a
  search of its own go. A short account of the origin mark: a search keeps, for a state
  reached from a source on a sink's vertex across no call, that vertex, and such a state is no
  arrival at it.
- `docs/query.md:246-250` — "The path": the first state that arrives at a sink vertex.
- `docs/query.md:253-255` — "Cost": what the origin adds, and `shared_vertices` in
  `QUERY_STATS`.
- `docs/query.md`, where the engine's imprecisions are described: the round trip across a
  summary is a path (R4); a loop whose only crossing of a call is a summary's effect on a
  global or the Android extras model is none (R4, D4).
- `docs/query.md:230`, `:234`, `:252` — the line ranges of `answer.rs`, refreshed.
- `docs/portcullis.md:110-111` — the sentence about a source on a sink's own vertex.
- `docs/spec.md` — no statement of the present rule was found (`:199-201` is about
  call/return matching); no change.

**Tests.** None. `docs/debugging.md:345-349` already allows a path whose two ends are one
vertex.

**Gate.** `grep -rn "no step or by any route back\|is no path to that sink\|left out of that" docs`
finds nothing. Every `path:line` in the edited passages points at what it names.

**As built.**
- `docs/query.md` has no section on the engine's imprecisions ("Deviations" says none is
  known), and both cases follow from the definition of `Paths`. They are a new bullet under
  "Consequences", "A call is what the index records as one", beside "Absence is exact".
- The origin account in "The searches" cites `compact.rs` (`SharedVertices` and
  `successors_into`), not `search.rs`.
- The alias round trip is described in words, not by `b = a`.
- No document mentions the reach projection's seed rows, so none changed for Phase 3.
- A citation outside the edited passages is stale from before this branch: "Sweep order"
  cites `compact.rs:514-647`, which no longer holds the content-ordered adjacency lists. Left
  as is.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/query_engine/compact.rs` | origin in the node and state; passed on or cleared; `same_call`; `SharedVertices`; tests | 1 |
| `ctadl-ascent/src/query_engine/answer.rs` | one search or one per start; targets by origin; `shared_vertices`; doc comments; tests | 2 |
| `ctadl-ascent/src/query_engine/search.rs` | `QUERY_STATS`; doc | 2 |
| `ctadl-ascent/src/query_engine/search.rs` | `reach_projection` | 3 |
| `ctadl-ascent/src/codegen/flowy.rs` | doc of `engine_observable`, if needed | 3 |
| `ctadl-ascent/tests/integration/query_contract.rs` | hand-built fixture; shared helpers | 3 |
| `docs/query.md`, `docs/portcullis.md` | the new rule | 4 |

Not touched: `ctadl-ir/src/graph/sweep.rs` (the origin is in the node and so in the visited
key already); `ctadl-ir/src/semantics` and `docs/ir.md` (D5); `formatter.rs` (D6);
`ctadl-query-diff`, `sarif-canon` (R8); `docs/spec.md`, `docs/debugging.md`; the nightly
models; `frontends/ctadl-flowy`.

## Acceptance

- `cargo fmt --all -- --check`, `cargo clippy --workspace -- -Dwarnings`,
  `cargo test --workspace` and `cargo xtask regression` pass on the last commit.
- R6: Phase 2's `ctadl diff-query --strict` against the Phase 0 copy shows no difference, and
  the debug assertion that a search with no origin at its starts has none in its states held
  through every test.
- R11, R12: the table test of `answer.rs`. R13: the hand-built fixture of `query_contract.rs`.
  R14: `RUST_LOG=ctadl_ascent=debug ctadl query ...` on any project prints
  `shared_vertices=` in `QUERY_STATS`.
- `grep -rn "search_some" ctadl-ascent/src` and the grep of Phase 4's gate find nothing.

## Deferred

- The design documents of the `shortest-path-query` branch, which work around the present
  rule.
- A limit on home routes, if `shared_vertices` shows them costly on outside models.
