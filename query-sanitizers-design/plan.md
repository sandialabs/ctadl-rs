# Sanitizers in the query step: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This plans how to build query-time sanitizers: the Portcullis
`sanitizer` head, the resolution of sanitizer sites, the cut on a call's crossing, the output,
the tests and the docs. R* and D* numbers are the spec's, and
the spec wins where the two disagree, except for the corrections listed below. Each phase
builds, passes the gate named in it, and is one commit. Code, help text and docs never cite the
spec's or this plan's numbers.

Behaviour the spec pins down is built test first: a **red** phase writes the tests and the stubs
they need to compile, and a **green** phase, given to a different agent, writes the code.

Citations are to `origin/main` at `93020c292`. The design branch is 20 commits behind it;
none of the 20 touches `ctadl-ascent/src/query_engine/` or `ctadl-ascent/src/models/` but for
one line of the PHP defaults, but four move lines in `ctadl-ascent/src/cli/mod.rs`, `ctadl-ascent/src/codegen/mod.rs` and
`ctadl-index/src/index_engine/mod.rs`. Start the implementation branch from `main`, not from
this design branch.

The words used: the **index engine** and the **query engine**; an **access path** (a
`facts::Path` on a vertex) and a **flow path** (a reported source-to-sink path). No phase adds an
access path, and nothing widens one to `.*` (R6).

## Corrections to the spec

Each correction was a question for the user, and all are decided; the spec now says them
(P1 in its Terms and D3, P2 in D3 and D10, P3 in R12, P4 in D8, P6 in R15 and D9, P7 in
R17). P5 is withdrawn.

- P1. **What a crossing is.** The spec's Terms define a crossing as a summary step "along an
  `assign` row between two call-argument variables of `c`", or a `Return` step, and D3 finds
  summary steps with the `summary` closure (`ctadl-ascent/src/query_engine/compact.rs:1182-1187`).
  Two things in the code break that:
  - The index engine maps a global root to the global itself in a summary row
    (`call_arg!`, `ctadl-index/src/index_engine/mod.rs:1505-1512`, used at `:2053-2058`,
    `:2306-2324`, `:2366-2381`, `:2406-2419`). A callee that returns a global it read gives
    an `assign` row `$g -> call_arg(insn, -1)`. It crosses the call, but `same_call`
    (`compact.rs:1125-1132`) is false for it, so the spec's cut misses it.
  - The `summary` closure is asked only when its answer matters today: in the `assign` loop
    only for a node with an origin or a destination at a value access path (`compact.rs:1225`),
    and in the address and saturating-read steps only with an origin (`:1249`, `:1300`).

  Not every other row onto a call-argument variable is a crossing, either: the Android intent
  bridge writes `assign` rows onto a bridge site's arguments from the argument of another call
  (`ctadl-ascent/src/languages/android_intent.rs:163-172`), which deliver data into a call. So
  this plan defines a crossing onto a site's variable positively, as an `assign`, address or
  saturating-read step onto it that `same_call` accepts, or one from a global that is not the
  actual the call wires to the site's variable (`index_engine/mod.rs:2768-2774`), or a
  `Return` step onto it. The test runs only after a step's destination hits a barrier, so it
  costs nothing elsewhere. A global-sourced summary into a sanitized return is then cut, as
  the spec means. If the actual is itself the global the summary reads (`f(g)` with `f`
  returning `g`), that step is not cut, which reports more, never less.
  Decided: the spec's Terms and D3 say this.
- P2. **A saturating taint at a shorter access path.** R8 and D3 cut a crossing that lands at
  the port's access path or an extension of it. A saturating taint can land across the call
  at a strict prefix of a port access path `p` (a port `return.f`, the taint at `return`) and then
  reach `return.f` by a same-variable step: the saturating sink extension
  (`compact.rs:1308-1314`) or a saturating read (`:1291-1303`). Neither is a crossing, so
  the cut does not catch it. Options: (a) leave it: a sanitizer with an access path cuts only
  taint that lands at or below it, and a saturating landing above it is not cut, documented;
  (b) also cut a saturating landing at a strict prefix of `p`, which also drops the taint on
  the other fields (`return.g`), which the sanitizer says nothing about. This plan assumes
  (a). It arises only for a port with a non-empty access path.
  Decided: (a), for now; the spec's D3 says it, and D10 keeps the behaviour wanted.
- P3. **R12 is not byte-identical.** R12 says a run that matches no sanitizer site writes
  byte-identical SARIF. Two things change every run's or many runs' SARIF:
  - every run writes the full notification descriptor list into `tool.driver.notifications`
    (`ctadl-ascent/src/query_engine/formatter.rs:1594`), so `CTADL0014`'s descriptor is in
    every run, as each earlier `CTADL00xx` id was when it was added;
  - a sanitizer rule that matches no function gets `CTADL0004` (D6), and one with no site gets
    `CTADL0014` (R15).

  This plan reads R12 as: a run whose models hold no sanitizer head writes today's SARIF but
  for that one added descriptor (results, notifications, run properties and times within
  noise unchanged); and a run with sanitizer rules but no site has today's results and differs
  only in those notifications. The alternative, writing the descriptor only in runs that
  raise `CTADL0014`, makes the descriptor list vary from run to run.
  Decided: R12 now reads this way.
- P4. **The contract test's fixture.** D8 adds sanitizers to the contract test "over
  `tests/c/labels.c`". `labels.c` has no function with a body on any flow path
  (`ctadl-ascent/tests/c/labels.c:5-25`), so no summary step exists to cut. Its sinks are
  named by line (`query_contract.rs:413-418`), and its comment says to keep each function on
  its line. This plan adds a fixture of its own,
  `tests/c/sanitize.c`, and leaves `labels.c` alone.
  Decided: the spec's D8 says this.

- P5. Withdrawn. It was about the kinds of a site with several targets, and a sanitizer has
  no kind (R9).
- P6. **Modelled crossings that never touch the site.** The intent model writes Android
  extras' get and put as rows straight between the caller's actuals and the receiver's
  `<extras>` access paths (`ctadl-ascent/src/languages/android_intent.rs:453-505`), with no
  step onto the call's argument variables. A sanitizer on `getStringExtra`'s return has a
  site but nothing to cut. Decided: `CTADL0014` names the rule with a reason of its own
  (R15, Phase 7), and the docs state the limit (Phase 9). The model change that removes the
  limit is the spec's D10, not this plan's.
- P7. **R17's memory bound.** The barrier table's bit per variable (Phase 5) makes the added
  memory O(variables / 8 + sites), not O(sites). It is allocated only when there is a site,
  and it is about 3% of the graph's existing 4 bytes per variable for `block_of`
  (`compact.rs:690`).
  Decided: R17 now states this bound.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree |
| 1 | 1 | red for the head: the tests, the `Sanitizer` variant and the `SanitizerMatch` type the later stubs need |
| 2 | 2, 3 | 2 green for 1; 3 red for the query engine, on 1's `SanitizerMatch`; disjoint files |
| 3 | 4, 5, 6 | 4 green for 3's site tests, 5 green for 3's cut tests, 6 red for the run (needs 2's parser so its tests fail on results, not on loading); disjoint files |
| 4 | 7 | green for 6: needs 2's matches, 4's sites and 5's cut |
| 5 | 8, 9, 10 | 8 the Java nightly case, 9 the docs, 10 red for the absorbing cut (only if the absorbing query is on `main`); each reads 7's output; disjoint files |
| 6 | 11 | green for 10 (only with 10) |
| 7 | 12 | acceptance measurements on the finished tree |

Red and green pairs: 1 → 2 (the head), 3 → 4 (sites) and 3 → 5 (the cut), 6 → 7 (the
run and its SARIF), 10 → 11 (the absorbing cut). Phase 3 writes the red tests of two green
phases because both build on the same stubs (`SanitizerSite`, `QueryFacts::sanitizers`); its
sites tests are in `endpoints.rs` and name Phase 4, its cut tests in `answer.rs` and
`compact.rs` and name Phase 5. Phase 5 changes what the query engine answers, but only with
sanitizer sites in `QueryFacts`, which nothing fills until Phase 7, so Phase 7 is the only
phase that changes what `ctadl query` writes. Phase 8 is a nightly case, not split red and
green: `cargo xtask regression` has no expected-failure marker, and its expected output is
pinned by Phase 6's tests already.

Shared files:
- `ctadl-ascent/src/models/portcullis/{ast,emit}.rs` and `ctadl-ascent/src/models/matches.rs`
  are Phase 1's for the stubs and Phase 2's after.
- `ctadl-ascent/src/query_engine/mod.rs` and the three `QueryFacts` literals
  (`ctadl-ascent/src/codegen/flowy.rs:393-404`, `ctadl-ascent/src/codegen/tests.rs:176-188`,
  `ctadl-ascent/src/index_engine_tests.rs:1292-1310`) are Phase 3's; Phase 7 changes
  `flowy.rs` after.
- `ctadl-ascent/src/query_engine/endpoints.rs` is Phase 3's for the stub and tests, Phase 4's
  after. `compact.rs`, `answer.rs`, `search.rs` are Phase 3's for tests, Phase 5's after.
- `ctadl-ascent/tests/integration/{query_contract,flowy_tests,diff_index}.rs`, `tests/c/sanitize.*`
  and `tests/tnt/sanitizer_*` are Phase 6's, Phase 7 removes the red markers.
- `ctadl-ascent/src/cli/mod.rs` and `formatter.rs` are Phase 7's.

Red tests are marked `#[ignore = "red: phase N"]`, N the green phase. The crates this plan
touches ignore no test today (only `frontends/ctadl-c` does), so `-- --ignored` runs the red
tests alone. A tnt fixture cannot be ignored on its own, since `all_flowy_tests` loops over the
directory (`ctadl-ascent/tests/integration/flowy_tests.rs:89-114`); a red fixture is listed in
`is_known_limitation` (`:82-87`) with the comment `red: phase 7`, which keeps the loop green,
and is checked on its own with the `flowy` example. A new row for a table-driven test goes, in
the red phase, into a separate red test that calls the same helper; the green phase moves the
rows into the table and deletes the separate test.

Test commands used throughout:

    direnv exec . cargo fmt --all -- --check
    direnv exec . cargo clippy --workspace -- -Dwarnings
    direnv exec . cargo test --workspace
    direnv exec . cargo test -p ctadl-ascent <filter> -- --ignored
    direnv exec . cargo test -p ctadl-ascent --test integration <filter>
    direnv exec . cargo test -p ctadl-ascent --test portcullis <filter>
    RUST_LOG=warn direnv exec . cargo run -p ctadl-ascent --example flowy -- <file.tnt>
    direnv exec . cargo xtask regression --frontend dex,jvm --filter <name>
    direnv exec . cargo xtask regression

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record, on the unchanged tree, what later phases are measured against. Output goes to
files outside the repo.

- `cargo test --workspace`: pass/fail counts per test binary.
- The SARIF of every nightly case (`cargo xtask regression`, all front ends the machine has),
  kept per case. These are R12's reference.
- Two real inputs, each imported and indexed with the base build:
  - **DVWA**, as ct-bench's PHP suite runs it: `ctadl import -l php` of the pinned DVWA tree,
    `ctadl index`, then `ctadl query` with the suite's model (`bench/suites/php-dvwa.ctadl`
    in ct-bench) and `query(each source -> each sink);`.
  - **A large Android app**: the largest of the apps the absorbing design measured
    (Telegram, IR 890 MB), re-imported and re-indexed, since its store's import format is
    older than `main`'s. Query it with its usual models and `query(source -> each sink);`
    and `query(each source -> each sink);`.

  Run each query under the `memory-guard` skill (32 GiB) and `/usr/bin/time -l`, two rounds,
  with `RUST_LOG=debug` for the `QUERY_STATS` and `QUERY_TIME` lines
  (`ctadl-ascent/src/query_engine/search.rs:176-194`). Record search ms, searches, states,
  wall time, peak physical footprint (the `measure-process-memory` skill), and the peak
  against 100x the summed `ir-program.bitcode` bytes of the store's imports. Keep each SARIF.

**Gate.** None; the numbers and files exist.

## Phase 1: tests for the `sanitizer` head (R1-R5, D1, D6)

Depends on: nothing.
Kind: red for Phase 2.

**What.** The tests of the head, and the stubs they need to compile. No behaviour changes:
every model file that loads today loads the same, and `sanitizer` is still "expected output
relation".

**Files.**
- `ctadl-ascent/src/models/portcullis/ast.rs:191-229` — stub: `HeadKind::Sanitizer { port:
  PortExpr }`, `Sink`'s port and none of its attributes. Arms in the
  exhaustive matches: `Rule::phases` (`:67-76`), `flow()` (`:340-347`, `None`),
  `relation_name()` (`:351-359`, `"sanitizer"`). Nothing constructs it yet.
- `ctadl-ascent/src/models/portcullis/emit.rs:331-622` — stub arm in `emit_head`:
  `todo!("red: phase 2")`, unreachable until the parser builds the variant.
- `ctadl-ascent/src/models/matches.rs:164-199` — new `SanitizerMatch { function, selector_ty,
  index, path, in_function, callsite_scoped }`, the fields of `EndpointMatch` that a
  sanitizer has (no `direction`, `label`, `wildcard`, `saturating`, `local_index`). New, not an
  `EndpointMatch` with a flag, for D1's three reasons: an `EndpointMatch` becomes a
  `QueryEndpoint`, feeds the dispatch refusal (`ctadl-ascent/src/codegen/mod.rs:578`) and
  would have to be filtered at each. `ProgramModelMatches` (`:208-261`) gains
  `sanitizers: Vec<SanitizerMatch>`, and `is_empty` (`:368-378`) checks it.
- `ctadl-ascent/src/models/portcullis/tests.rs`, `ctadl-ascent/tests/portcullis.rs`,
  `ctadl-ascent/tests/integration/model_check.rs` — the red tests.

**Tests.** All `#[ignore = "red: phase 2"]`.
- New, `tests.rs`: `a_malformed_sanitizer_is_named`, a row table shaped like
  `a_malformed_query_is_named` (`ctadl-ascent/src/models/portcullis/tests.rs:177-314`), rows
  `(text, at, message)` for: `kind = "Sql"` and `wildcard = true` (each not an attribute of
  `sanitizer`), an unknown attribute, a flow `F::return <- F::arg(0)`, no port. A separate
  table, not rows of `a_malformed_query_is_named`: that test is about `query` statements and
  checks `!err.contains("expected")`, which fits, but its rows are all one statement kind.
  Fails today: every row is a syntax error "expected output relation".
- Extends `parses_example_rules` (`tests.rs:42-134`) in a separate red test,
  `parses_sanitizer_heads`: `sanitizer(F::return) :- ...`, `sanitizer(F::arg(0).f)`,
  `sanitizer(F::arg(_))`, `sanitizer(F::arg(I))`, and a call-site anchor parse. Green moves the rows into `parses_example_rules`.
- Extends `a_self_port_is_rejected_where_a_global_cannot_be`
  (`ctadl-ascent/tests/portcullis.rs:1020-1046`) in a separate red test with rows for a
  `self` port, a `local(L)` port and a global anchor on `sanitizer`, each a load error.
- Extends `each_phase_keeps_its_own_heads_and_counts_the_rest`
  (`tests/portcullis.rs:639-702`) in a separate red test: a file with one sanitizer rule
  gives, under `Phase::Index`, the warning `ctadl index is ignoring 1 model rule(s) that
  declare only source/sink/sanitizer heads; ...` and no match; under `Phase::Query`, one
  `SanitizerMatch` and no endpoint; under `Phase::All`, the match and no
  warning. The existing Index row's text changes to `source/sink/sanitizer` in green.
- New, `tests/portcullis.rs`: `a_sanitizer_file_is_not_an_endpoint_file` — a set of a
  sink file and a sanitizer-only file: `endpoint_files()`
  (`ctadl-ascent/src/models/portcullis/mod.rs:510-526`) yields the sink file only (R4). New,
  because no test calls `endpoint_files` directly; it is one assertion.
- New, `tests/portcullis.rs`: `sanitizer_heads_on_one_port_give_one_match` (R2): two rules
  whose heads match one port of one function give one `SanitizerMatch`.
- Extends `matched_unmatched_and_scoped_out_are_distinct`
  (`ctadl-ascent/tests/integration/model_check.rs:86`) in a separate red test: a model check
  over a file with a matching and a non-matching sanitizer rule reports `CTADL0011` for the
  first and `CTADL0004` for the second (D6).
- Existing, still passing unchanged: everything else in `cargo test --workspace`.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-ascent portcullis -- --ignored`,
`cargo test -p ctadl-ascent --test portcullis -- --ignored` and
`cargo test -p ctadl-ascent --test integration model_check -- --ignored`: each red test fails,
on a parse error "expected output relation" or on its assertion, not on a compile error.

## Phase 2: the `sanitizer` head (R1-R5, D1, D6)

Depends on: 1.
Kind: green for Phase 1.

**What.** Portcullis parses, checks and emits `sanitizer` heads, in the query phase only. The
index engine sees none (R3). No output changes for a model file that has no sanitizer head,
but the index warning's wording for skipped query-phase rules (below).

This phase replaces Phase 1's stubs and removes its red markers. It may add helpers and tests
of its own. It does not weaken, delete or change the expected values of a red test; if one is
wrong, stop and report.

**Files.**
- `ctadl-ascent/src/models/portcullis/parse.rs:235-241` — `sanitizer` in `out_rel`;
  `ast.rs:592-603` — in `OUTPUT_RELATIONS`.
- `parse.rs:795-873` — `head_kind`: `"sanitizer"` joins the `source`/`sink` arm and takes no
  attribute; `kind`, `wildcard` and `saturating` are "not an attribute of 'sanitizer'" by the
  existing message (`:846-857`).
- `ctadl-ascent/src/models/portcullis/check.rs` — `Sanitizer { port, .. } => vec![port]` in
  the three port collectors that fall through to `flow()` today: `collect_head_vars`
  (`:585-589`), `check_head`'s ports (`:965-970`), and `emit.rs`'s `head_vars`
  (`:930-935`). Without them a sanitizer's anchor and `arg(I)` variables are neither
  collected nor checked. `check_local_port` (`:913-915`) rejects `local(L)`, and the
  self-port message (`:1056-1070`) names sources, sinks and propagations only, so both stand
  as R1 wants. A global anchor is rejected at `:998-1007`.
- `emit.rs:155-174` — `Phase::wants` gives `Sanitizer` to `Phase::Query`. `emit_head`'s arm,
  after the `Sink` arm (`:383-414`), builds a `SanitizerMatch` through `resolve_anchor`
  (`:705-752`) and `endpoint_base` (`:758-791`) as the `Sink` arm does, deduplicates it,
  pushes it to a new `Emitted::sanitizers` (`:203-206`) and counts
  `RuleStats::sanitizer_heads` (`:54-90`, with `total_rows` `:99` and `merge` `:109`). The head counters
  (`:228-234`) count it.
- `ctadl-ascent/src/models/portcullis/mod.rs` — `PortcullisMatcher::finish`/`finish_each`
  (`:702-779`) move `Emitted::sanitizers` into `ProgramModelMatches::sanitizers`.
  `phase_warning` (`:873-877`): the Index phase's `other` becomes `source/sink/sanitizer`.
  `endpoint_files` (`:510-526`) is unchanged.
- `ctadl-ascent/src/models/mod.rs:318-356` and `ctadl-ascent/src/cli/model_check.rs` — a
  sanitizer rule's statistics. `generator_stats` is keyed by `(file, generator,
  TaintDirection)` (`ctadl-ascent/src/query_engine/formatter.rs:175`), and a sanitizer has no
  direction, so `portcullis_endpoint_stats` gives sanitizer heads their own map,
  `sanitizer_stats: BTreeMap<(PathBuf, usize), EndpointStats>`, read by `dead_declarations`
  (`model_check.rs:104-110`) for `CTADL0004` and by `take_portcullis_inventory`
  (`:414-457`, a `declares_sanitizer` flag) and `declares_a_model` (`:530-535`) for
  `CTADL0011`. Reuses `EndpointStats`.
- `ctadl-ascent/src/cli/mod.rs:553-560` — nothing changes: the index's query-phase matcher
  now also fills `model_matches.sanitizers`, which codegen never reads
  (`codegen/mod.rs:578` reads `endpoints`). Its comment says so.
- `ctadl-ascent/tests/integration/models_loading.rs:487-488` — the expected warning text, if
  it names `source/sink`.
- Tests: move Phase 1's separate red tests' rows into the tables they name and delete the
  separate tests.

**Tests.**
- Red, from Phase 1: all of them, unchanged, in the tables they move into.
- Extends `no_shipped_default_declares_an_endpoint`
  (`ctadl-ascent/tests/integration/default_models.rs:555-580`): no shipped default declares a
  sanitizer either. Written here: it passes against the stub.
- Existing, still passing: `a_second_query_fails_the_load`
  (`tests/integration/models_loading.rs:463-500`), the dispatch refusal tests
  (`ctadl-ascent/src/codegen/tests.rs:1331`, `tests/integration/dispatch_models.rs:360-380`),
  and the rest of `cargo test --workspace`.

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent portcullis`,
`cargo test -p ctadl-ascent --test portcullis`,
`cargo test -p ctadl-ascent --test integration -- model_check models_loading default_models`,
`cargo test --workspace`; no `red: phase 2` marker or `todo!` is left in
`ctadl-ascent/src/models/`.

## Phase 3: tests for sanitizer sites and the cut (R6-R11, D2-D4, P1, P2)

Depends on: 1.
Kind: red for Phases 4 and 5.

**What.** The query engine tests on hand-built `QueryFacts`, with the stubs they need. No
behaviour changes.

**Files.**
- `ctadl-ascent/src/query_engine/mod.rs:26-49` — stub: `QueryFacts::sanitizers:
  Vec<SanitizerSite>`, `#[builder(default)]`, read by nothing. `SanitizerSite { caller:
  FunctionId, site: PackedInsnSiteId, formal: FormalIndex, path: Path }` (D2), with a `rule`
  for R15's notification (the model file and generator, as `generator_stats` keys them). New:
  no type holds a call site and a formal without an endpoint's direction and kinds; it uses
  `FormalIndex`, `Path` and `PackedInsnSiteId` as `QueryEndpoint` does.
- The three `QueryFacts` literals gain `sanitizers: Vec::new()`: `codegen/flowy.rs:393-404`,
  `codegen/tests.rs:176-188`, `index_engine_tests.rs:1292-1310`.
- `ctadl-ascent/src/query_engine/endpoints.rs` — stub: `build_sanitizer_sites(&[SanitizerMatch],
  &IdMap, arity, call, actual_param) -> BuiltSanitizers { sites, skipped,
  unresolved_functions }`, body `todo!("red: phase 4")`. `skipped` lists each rule that matched
  a function but no site, with its reason (R15).
- `endpoints.rs` `mod tests` (`:248`), `answer.rs` `mod tests`, `compact.rs` tests — the red
  tests.

**Tests.** Sites tests are `#[ignore = "red: phase 4"]`, the others `#[ignore = "red: phase 5"]`.
- New, `endpoints.rs`: `sanitizer_sites_resolve_like_endpoints`, a row table over one
  `call` relation with function 1 calling `esc` (2) at sites 10 and 11, and a virtual site 12
  whose targets are `esc` and `other` (3). Rows: a function anchor on `return` gives sites 10
  and 11 and records site 12 as skipped, "a target that is not sanitized" (R7); with `other`
  sanitized too, site 12 is a site; a call-site anchor filtered to caller 1 gives its sites
  with no target test; `arg(_)` gives one site per argument up to the arity; two matches on
  one port give one site (R2); a name not in the index joins `unresolved_functions`
  (`CTADL0005`); a function with no call gives no site and is skipped, "no call site". The
  formals list of `build_query_endpoints` is not touched: no `Shared` formal is registered
  for a sanitizer, or a `Copied` formal would become `Shared` and gain `Return` steps
  (`compact.rs:551`, `:609-613`). New: no test covers `build_query_endpoints` but
  `merge_unions_kinds_and_keeps_identity` (`endpoints.rs:271`), which is about merging.
  Fails on `todo!()`.
- New, `answer.rs`: `a_sanitizer_cuts_the_crossing`, a row table shaped like
  `a_whole_write_reaches_a_copy_made_before_the_call` (`answer.rs:808-945`), under
  `each -> each`, on `call_facts` (`:968-977`) with summary rows and `sanitizers` rows.
  Each row asserts the reported `(start, sink)` pairs. The rows:
  - a summary step from the argument to the sanitized return: cut; the same with no
    sanitizer: reported;
  - sinks of kinds `{Sql}`, `{Html}`, `{Sql, Html}` and none behind that sanitized return:
    all cut (R9);
  - a `Return` step from a `Shared` formal onto a sanitized argument port: cut;
  - taint entering the sanitizer's argument, and a sink inside its body: not cut (R8);
  - a source on the sanitized port itself: not cut (R8);
  - a port at access path `.f`: a landing at `.f.g` is cut, at `.h` is not (R6, by
    `Path::is_extension_of`, `ctadl-index/src/facts.rs:404-413`);
  - a saturating landing at the empty access path under a port at `.f`: not cut (P2);
  - a summary row from a global into the sanitized return: cut (P1);
  - an `assign` row onto the site's argument from another call's argument, as the intent
    bridge writes: not cut (P1);
  - a callee `w` whose summary includes its call to a sanitizer: not cut at `w`'s call (R11).

  A new test because the subject differs from every table in `answer.rs`; it is one table.
  Fails on the rows that expect a cut.
- New, `answer.rs`: `each_form_answers_its_table_with_a_sanitizer`: the pattern of
  `each_form_answers_its_table` (`:564-591`) on facts with one sink reachable only through a
  sanitized return and one reachable around it: the four forms give exactly one flow path per
  unit of the form, and none to the first sink (R10). A separate test after green:
  `each_form_answers_its_table` writes its answers inline, and a parallel one keeps both
  readable. Fails today on the cut sink being reported.
- Extends `the_answer_does_not_depend_on_endpoint_order` (`answer.rs:947-964`) — in Phase 5,
  not here: against the stub every order gives the same uncut answer, so it could not fail.
- New, `compact.rs`: `a_barrier_removes_only_the_crossings`, built on the oracle of
  `a_step_keeps_the_origin_until_a_call_and_makes_a_whole_write` (`compact.rs:1569-1813`,
  its `summary_row` oracle `:1602-1611`): over every node of its facts, the successors of a
  graph built with one barrier are those of the graph built without it, minus exactly the
  crossings (P1) onto the barrier's variable at or below its access path, in the same order
  (R12). Fails on the nodes whose successors cross.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-ascent query_engine -- --ignored`: the sites test fails on `todo!()`,
every other red test on its assertion.

## Phase 4: sanitizer sites (R2, R6, R7, R15, D2)

Depends on: 3.
Kind: green for Phase 3 (its `endpoints.rs` tests).

**What.** `build_sanitizer_sites` resolves `SanitizerMatch` rows to `SanitizerSite`s. Nothing
calls it yet. This phase replaces Phase 3's `todo!` and removes the `red: phase 4` markers;
it does not change a red test; if one is wrong, stop and report.

**Files.**
- `ctadl-ascent/src/query_engine/endpoints.rs` — `build_sanitizer_sites`:
  - name to `FunctionId` and the caller filter as `build_query_endpoints` does
    (`endpoints.rs:95-119`), selector to formals (`:122-181`, `arg(_)` over
    `compute_arg_arity`), the access path as matched (already in normal form).
  - Fan-out over the resolved call graph (`final_call`, which holds the resolved virtual
    targets, `ctadl-index/src/index_engine/mod.rs:928-941`) in two linear passes, for
    function and call-site anchors alike: the first collects the sites whose callee is in a
    hash set of the matched functions, the second every target of those sites. O(|call|)
    time and O(sites) space, run only when there is a sanitizer match; no sort or index of
    `call`. Not `anchored_at_callsites_filtered`, which scans `call` once per match
    (`ctadl-index/src/facts/query_endpoint.rs:187-222`). Reuses `InsnSiteId` and
    `PackedCallArg` as it does.
  - Function anchor: a site of the function is a site when every target of it carries a
    sanitizer on that formal and access path; otherwise it goes to `skipped` (R7).
  - Rows on one `(site, formal, path)` are one site (R2). The result is sorted by content.
  - For each site, the wired actual: the `actual_param` row of `(site, formal)`, found by
    one streaming pass over `index_facts.actual_param` that probes a hash map keyed by the
    sites' `(site, formal)`: O(|actual_param|) time, O(sites) space, no copy. Each
    producer writes one row per `(site, formal)` (`ctadl-ascent/src/codegen/mod.rs:1220-1234`);
    `debug_assert` it. A site with none (a return the caller drops) has no wired actual.
- `ctadl-ascent/src/query_engine/mod.rs` — re-export.

**Tests.**
- Red, from Phase 3: `sanitizer_sites_resolve_like_endpoints` — remove the marker; must pass
  unchanged.
- Existing: `merge_unions_kinds_and_keeps_identity`, the rest of `query_engine`.

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent query_engine`, `cargo test --workspace`; no
`red: phase 4` marker and no `todo!` left in `endpoints.rs`.

## Phase 5: the cut (R8-R12, R17, D3, D4, P1, P2, P7)

Depends on: 3.
Kind: green for Phase 3 (its `answer.rs` and `compact.rs` tests).

**What.** The query engine honours `QueryFacts::sanitizers`. With none, it does exactly what it
does today. This phase removes the `red: phase 5` markers; it does not change a red test; if
one is wrong, stop and report.

1. **The barrier table.** `CompactGraph::new` (`compact.rs:583`) turns each site into a
   barrier: its variable `(caller, call_actual(insn, formal))` looked up through the `id`
   closure (`compact.rs:729`) before `drop(num)` (`:933`), its access path, and its wired
   actual's `VarId` (P1), looked up through `home` (`compact.rs:73`) so a global actual gets
   the global frame's key as `assign` ends do (`:597-603`). A site whose variable has no
   number has no step onto it and no barrier. The table is one flat `Vec` of barriers and a
   hash map from a variable to its `(start, len)` in it, plus a bit per variable,
   `has_barrier`, allocated only when there is a site (P7), so a step to a variable without
   barriers costs one bit test. If
   query-absorbing-functions' Phase 5 is on `main`, its side table from a call-argument
   `VarId` to absorptions is this layout; make it one generic type over the entry and use it
   for both, built in the same pass after `sink_ext_by_var` (`:882-899`). Otherwise add the
   generic type here, for that plan to reuse. Add the table to `sizes()` (`:980-1017`, the
   array length) and `log_sizes`.
2. **The cut.** In `successors_into` (`compact.rs:1150-1347`), when the graph has a barrier: a
   step onto a variable with `has_barrier`, at an access path that `is_extension_of` a
   barrier's (`ctadl-index/src/facts.rs:404`), is not pushed when it is a crossing (P1): an
   `assign` step (`:1220-1236`), address step (`:1241-1252`) or saturating read
   (`:1291-1303`) that `same_call` (`:1125-1132`) accepts, or one from a global other than
   the barrier's wired actual; or a `Return` step (`:1323-1340`). The test runs after the bit
   hits. A graph with no barrier takes one untaken branch per call of `successors_into` and
   gives today's successors, in today's order (R12). The barriers are the graph's, the same
   for every search, so the sweep, its traits and `answer`'s searches do not change (D4).
3. **Stats.** The `QUERY_STATS` line (`search.rs:176-188`) gains `sanitizer_sites`, only when
   there is a sanitizer site, so the line is today's otherwise.
4. `reach_projection` (`search.rs:328-383`) walks the same graph, so it honours the barriers
   as the searches do, and the tnt parity check (`codegen/flowy.rs:453`) compares like with
   like on a fixture with a sanitizer.

**Files.**
- `ctadl-ascent/src/query_engine/compact.rs` — items 1-2; tests: `a_barrier_removes_only_the_crossings`
  passes. New type: the generic side table (unless absorbing's is on `main`), new because no
  type in the query engine is a per-variable table of this shape. Reuses
  `Path::is_extension_of`, `HashMap` (FxHash) as the file does.
- `ctadl-ascent/src/query_engine/answer.rs` — its tests only.
- `ctadl-ascent/src/query_engine/search.rs:176-188` — item 3.

**Tests.**
- Red, from Phase 3: `a_sanitizer_cuts_the_crossing`,
  `each_form_answers_its_table_with_a_sanitizer`, `a_barrier_removes_only_the_crossings` —
  remove the markers; must pass unchanged.
- Extends `the_answer_does_not_depend_on_endpoint_order` (`answer.rs:947-964`) with a
  sanitizer row: the answer does not depend on the order of `sanitizers` either.
- Existing, unchanged: every test in `answer.rs`, `search.rs`, `compact.rs`, among them
  `a_source_on_a_sink_vertex_reaches_it_only_across_a_call`'s search and shared-vertex
  counts (`answer.rs:781-787`); `query_contract`, `reference_parity`, `step_props`.

**Gate.** fmt, clippy, `cargo test -p ctadl-ascent query_engine`,
`cargo test -p ctadl-ascent --test integration -- query_contract reference_parity step_props`,
`cargo test --workspace`; no `red: phase 5` marker and no `todo!` left in
`ctadl-ascent/src/query_engine/`.

## Phase 6: tests for the run with sanitizers (R3, R4, R10, R12-R16, R20, P3, P4)

Depends on: 2.
Kind: red for Phase 7.

**What.** End-to-end tests through `ctadl index` and `ctadl query`, and the tnt fixtures. No
code changes, so nothing to stub: today a sanitizer file loads (Phase 2) and does nothing.

**Files.**
- New fixture `ctadl-ascent/tests/c/sanitize.c` and its model `sanitize.ctadl` (P4). Each
  function on its own line, named by what it shows, each with its own source function:
  - `int esc(int x) { return x; }` and `int wrap(int x) { return esc(x); }`;
  - sinks `sink_sql` (kind `Sql`) and `sink_html` (`Html`), bodiless;
  - callers: `sql_escaped` (`sink_sql(esc(s))`, cut), `sql_raw` (`sink_sql(s)`, reported),
    `html_escaped` (`sink_html(esc(s))`, cut: a sanitizer cuts for every sink, R9),
    `wrapped` (`sink_sql(wrap(s))`, reported: R11), and `ext_escaped`
    (`sink_sql(ext_escape(s))` with `int ext_escape(int x);` bodiless: no flow path, the
    index has no edge across it);
  - `int esc_unused(int x) { return x; }`, called by nobody.
  - `sanitize.ctadl` declares the sources and sinks; a second file, written by the test,
    declares `sanitizer(F::return) :- fun(F, name = "esc");`. It is
    passed to `ctadl query` only, as the contract test passes its query file
    (`query_contract.rs:336-355`), so the index is built without it (R3).
  New, because `labels.c` cannot serve (P4); the table code (`Table`, `check_forms`,
  `forms`, `query_contract.rs:115-221`) is reused.
- `ctadl-ascent/tests/integration/query_contract.rs` — a `SanitizeModel`, the counterpart of
  `LabelsModel` (`:225-320`): `project()`, `table()` with the pairs left after the cut, a
  `sanitize_answer` like `labels_answer` (`:360-372`). Separate red tests:
  `sanitized_forms_follow_from_the_table`, which runs `check_forms` over `labels_forms()`'s
  kinds for this fixture (R10), and `sanitizers_do_not_change_a_run_without_sites`: with a
  sanitizer file whose rule names no function in the fixture, the flow path results equal the
  run without it, and its notifications differ only by `CTADL0004` (P3). Green folds the
  first into `every_form_follows_from_the_table` (`:862`) as a loop over both models.
- `ctadl-ascent/tests/integration/query_contract.rs` — `a_sanitized_run_is_recorded`: the
  SARIF of the fixture with sanitizers has `runs[0].properties.query.sanitizerSites` equal
  to the sites (R16), and the same property on `CTADL0100` (R15, see Phase 7); without
  sanitizers neither key is present (R12). And `a_sanitizer_without_a_site_is_named`: a
  rule on `esc_unused` (no call site), and a rule on `ext_escape` (bodiless, so a site no
  step crosses), each get `CTADL0014.sanitizer-without-site` with its reason, and the descriptor
  is in the driver's notifications (`xtask/src/sarif.rs:178-203` resolves every message id).
  New: no test there reads `CTADL0100`'s properties or a per-rule notification.
- `ctadl-ascent/tests/integration/diff_index.rs` — `a_sanitizer_file_does_not_change_the_index`:
  `index_project` (`:77-95`) the fixture with and without the sanitizer file, then
  `assert_identical` (`:183-191`) (R3). Extends that file's helpers; new test because none
  varies the models.
- New tnt fixtures `ctadl-ascent/tests/tnt/sanitizer_cut.tnt` with
  `sanitizer_cut.models.ctadl`: a callee with a body that returns its argument, declared a
  sanitizer in the models file; `errsink(r, S)` after the call, `errsink(r, T)` for
  another label through the same call (R9), `sink(x, S)` around the call, and a wrapper whose
  summary hides the sanitizer (`sink(w, S)`, R11). Listed in `is_known_limitation`
  (`flowy_tests.rs:82-87`) as `red: phase 7`. New: no fixture has a sanitizer.

**Tests.** All `#[ignore = "red: phase 7"]` but the tnt fixture, marked as above.
- The red tests above, and the tnt fixture through the `flowy` example.
- Existing, still passing unchanged: `cargo test --workspace`.

**Gate.** fmt, clippy, `cargo test --workspace` passes. Then
`cargo test -p ctadl-ascent --test integration -- --ignored query_contract diff_index`: each
red test fails on its assertion (a cut pair reported, no `sanitizerSites`, no `CTADL0014`),
not on loading a model. `diff_index`'s test passes already (the index ignores sanitizers since
Phase 2); it stays, unmarked, as a guard. `RUST_LOG=warn cargo run -p ctadl-ascent --example
flowy -- ctadl-ascent/tests/tnt/sanitizer_cut.tnt` fails on the `errsink`.

## Phase 7: sanitizers in the run (R3, R12-R16, D2, D5, D7, P3)

Depends on: 2, 4, 5, 6.
Kind: green for Phase 6.

**What.** `ctadl query` builds the sanitizer sites, the query engine cuts, and the SARIF reports
them. This is the only phase that changes what `ctadl query` writes, and only for a run whose
models hold a sanitizer head. This phase removes Phase 6's red markers; it does not change a red
test; if one is wrong, stop and report.

**Files.**
- `ctadl-ascent/src/cli/mod.rs` — after `build_query_endpoints` (`:1221-1232`), when
  `model_matches.sanitizers` is not empty, `build_sanitizer_sites` with the resolved `final_call`
  (`:1226`, as `build_query_endpoints` takes it) and `index_facts.actual_param`; its unresolved names join
  `unresolved_functions` (`:1229`); the sites go to the `QueryFacts` builder
  (`:1282-1294`). For R15's third reason, a site none of whose callees has a body or a
  model: the bodiless set of `CTADL0111`'s test. If query-absorbing-functions' Phase 2 is
  on `main`, call its `IndexResult::bodiless_callees`; otherwise make that move here, as
  that plan's Phase 2 describes (`push_zero_assignment_notes`, `cli/mod.rs:297`), so both
  designs call one function. Its `declared` set comes from `index_facts.formal_param` as the
  index saw it, before the query appends its endpoints' formals (`:1231`); otherwise a
  function an endpoint names would count as having a body. Test only the sites' callees:
  collect them, then one membership pass over `summary` and `external_function`, which
  `IndexResult::try_load` has already loaded (`ctadl-index/src/index_engine/mod.rs:845-866`).
  Computed only when there is a sanitizer site.
- `ctadl-ascent/src/languages/android_intent.rs` — a `pub(crate)` function that says whether
  a function name is one whose calls the model rewrites as field reads and writes:
  `JavaSig::parse` (`:530`) then `extras_op` (`:680-711`), the test `emit_extras_assigns`
  applies (`:447-450`). `cli/mod.rs` calls it on the names of the sites' callees, only when
  there is a sanitizer site. A rule with such a site is named whether or not the callee also
  has a `propagation`. New, a wrapper: both pieces are private to that module.
- `ctadl-ascent/src/query_engine/formatter.rs`:
  - `QueryDiagnostics` (`:168-196`) gains `sanitizer_sites: usize` and
    `sanitizers_without_site`, each entry a rule and its reason. The reasons: no call site;
    a target that is not sanitized; the call's model writes past its arguments; no body and
    no `summary` row. A rule gets the first that holds for it, in that order after the first
    two.
  - `NOTIF_SANITIZER_WITHOUT_SITE = "CTADL0014.sanitizer-without-site"` with the
    configuration ids (`:146-161`), a descriptor in `notification_descriptors()`
    (`:1127-1289`), and one `warning` per rule in `build_invocation`'s
    `config_notifications`, with properties `file`, `generator` and `reason`. The
    descriptor is in every run's driver (`:1594`), the one change to a run without
    sanitizers (P3).
  - `CTADL0100`'s `unmatchedDeclarations` is "one per `CTADL0004`"; it counts a sanitizer
    rule's `CTADL0004` too.
  - `CTADL0100` (`:707-784`): a `sanitizerSites` property when non-zero; the message and
    its five arguments are unchanged. A property always present would show as a difference
    in `ctadl diff-query` against an older build, which compares execution notifications'
    properties (`ctadl-query-diff/src/parse.rs:157-164`).
  - The `query` run property (`:1668-1688`): `sanitizerSites` when non-zero.
  - `CTADL0004`/`CTADL0011` read Phase 2's `sanitizer_stats`.
- `ctadl-ascent/src/codegen/flowy.rs:291-435` — `check_with_config` builds the sanitizer
  sites from the sibling models' `model_matches.sanitizers` (`:319-338`, loaded with
  `Phase::All`) into its `QueryFacts` (`:393-404`). Its endpoints still come from the Flowy
  program (`:348-360`).
- `ctadl-ascent/tests/integration/flowy_tests.rs:82-87` — drop the fixture from
  `is_known_limitation`.
- `ctadl-ascent/tests/integration/query_contract.rs` — fold
  `sanitized_forms_follow_from_the_table` into `every_form_follows_from_the_table`.

**Tests.**
- Red, from Phase 6: all, unchanged; `all_flowy_tests` runs `sanitizer_cut.tnt` under the
  three configurations.
- New, `android_intent.rs`: a row table over function names for the new wrapper:
  `Intent.getStringExtra`, `Intent.putExtra`, `Bundle.getString` and `Bundle.putInt` are
  rewritten calls; `Intent.getAction`, a `String` method and a name that is no Java
  signature are not. Written here, not red first: the C fixture of Phase 6 has no such call,
  and the wrapper adds no behaviour of its own.
- New, `endpoints.rs`: `a_skipped_sanitizer_gets_the_first_reason_that_holds`, a row table
  over the function that picks a rule's reason: a rule with a rewritten call among its sites
  gets "writes past its arguments" whether or not the callee is bodiless; a rule whose
  sites' callees are all bodiless gets the bodiless reason; a rule with one site that a step
  can cross gets none. The choice is a pure function there so that it can be tested without
  an index.
- Existing, still passing unchanged: `every_form_follows_from_the_table` over `labels.c`,
  `determinism`, `diff_query`, `step_props`, `jni_summary` (`CTADL0111`), the rest of
  `cargo test --workspace`.
- Regression: `cargo xtask regression` passes, and every case's SARIF is Phase 0's but for
  invocation times and the `CTADL0014` descriptor (R12, P3: no nightly case declares a
  sanitizer).

**Gate.** fmt, clippy, `cargo test --workspace`, `cargo xtask regression`; no `red: phase`
marker left in the tree, and `is_known_limitation` is as on `main`.

## Phase 8: the Java nightly case (R20, D8)

Depends on: 7.

**What.** A case with a sanitized and an unsanitized flow path to the same sink, run as Dex and
Jvm (`xtask/src/discovery.rs:335-365`). Not split red and green (see Order).

**Files.**
- New `nightly/tests/java/SanitizerFlow.java`, `sanitizer-flow.ctadl`, `sanitizer-flow.json`:
  `static String escape(String s) { return s; }`; a source; `sqlSink(escape(data))` on
  its own line (cut, in `unexpected_lines`); `sqlSink(data)` (reported, in
  `expected_lines`). The `.ctadl` declares the source, the sink,
  `sanitizer(F::return) :- fun(F, name = "escape");` and
  `query(each source -> each sink);`, as `loop-flow.ctadl` does. `run_dex` indexes with no
  models and queries with the case's `.ctadl` (`xtask/src/regression.rs:1109-1151`), so the
  sanitizer is read at query time only. `unexpected_lines` is checked against every line a
  code flow visits (`regression.rs:1320-1322`), so the cut call's line must be one no
  reported flow path visits. New: no Java case has a sanitizer.

**Tests.** `cargo xtask regression --frontend dex,jvm --filter SanitizerFlow` passes both. With
the sanitizer line removed from the `.ctadl`, the case fails on `unexpected_lines` (checked by
hand, not committed).

**Gate.** That command; `cargo xtask regression --frontend dex,jvm`.

## Phase 9: docs (R19)

Depends on: 7.

**What.** Document sanitizers. No code. Docs cite no spec or plan number.

**Files.**
- `docs/portcullis.md`: the head in §6 Output relations (`:494-597`, the heads table
  `:498-509`, the `kind` bullet `:511-521`); the command table (`:57-61`); Kinds
  (`:157-182`: a sanitizer has no kind and cuts for every sink); §8 Phases
  (`:830-848`); the notification table (`:220-228`, `CTADL0014`); a recipe in §11
  (`:957-975`): a sanitizer on an external needs a `propagation` too.
- `docs/query.md`: `Paths` is the unsanitized valid flow paths (`:50-63`); the contract
  (`:67-89`); the query engine section (`:243-299`): the cut on a crossing; the run property
  (`:25-31`).
- `docs/spec.md`: §2 (`:38-52`), §4.3 (`:213-235`), §4.5 (`:249-268`).
- The limits: R11 (a wrapper is declared itself), the non-goals of D9, P2 (a saturating
  taint above a port's access path), P6 (a sanitizer on a call whose model writes past its
  arguments, such as Android's intent extras, cuts nothing), and how an explicit sanitizer
  relates to an unmodelled external (D7).

**Gate.** `cargo test --workspace` (doc tests); a read-through against the built behaviour.

## Phase 10: tests for sanitizers and absorbing (R13)

Depends on: 7. Only when query-absorbing-functions' Phases 5 and 7 are on `main`; otherwise this
phase and Phase 11 move to that plan's follow-up.
Kind: red for Phase 11.

**What.** A sanitizer cuts an absorbing search, and a bodiless callee that carries a sanitizer,
on any port, has no absorptions.

**Files and tests.** `#[ignore = "red: phase 11"]`, but the first row, which passes already.
- `answer.rs`: rows in a separate red test, for the absorbing design's
  `absorption_is_the_definition`: a flow path through a sanitizer to a bodiless call is not
  reported (it passes once Phase 5 and the absorbing query are both in: the search walks the
  same graph; it stays, unmarked, as a guard); a bodiless callee with a sanitizer, on its
  return or on an argument, has no absorption on any argument; a bodiless call with a
  sanitizer anchored at that call site has none there, and the same callee's other sites
  still absorb (R13).
- `query_contract.rs`: `sanitize.c` under `query(source -> each absorbing);` with the
  sanitizer file: `esc`'s flow paths reach no absorption past it. And `ext_escape` argument 0
  is an absorption without a sanitizer rule on `ext_escape`, and is not one with
  `sanitizer(F::return)` on it.

**Gate.** `cargo test --workspace` passes; the red tests fail on their assertions.

## Phase 11: a sanitized callee does not absorb (R13)

Depends on: 10.
Kind: green for Phase 10.

**What.** The absorption targets lose the sanitized callees:
`build_sanitizer_sites` also returns the functions a function-anchored sanitizer matched, and
the query step removes them from the bodiless set it gives the absorbing search
(`QueryFacts::bodiless`), after R15's third reason has read the unreduced set (Phase 7). The
absorption table's pass in `CompactGraph::new` skips a call that has a sanitizer anchored at
its call site. The cut itself needs no code here. Removes the markers; moves the rows into
the tables they name; does not change a red test.

**Files.** `ctadl-ascent/src/query_engine/{compact,endpoints}.rs`,
`ctadl-ascent/src/cli/mod.rs`; `answer.rs` for the moved rows.

**Gate.** fmt, clippy, `cargo test --workspace`; no `red: phase 11` marker left.

## Phase 12: acceptance (R12, R17, R18)

Depends on: 8, 9 (and 11 when it runs).

**What.** Phase 0's inputs again, on the finished tree, under the memory guard, two rounds each.

**Checks.**
- R12: every nightly case's SARIF and each real input's SARIF without sanitizers are Phase 0's
  but for times and the `CTADL0014` descriptor (P3); search ms, states, wall time and peak within Phase 0's spread.
- R18: on DVWA, a sanitizer file with a sanitizer on each escaping function the suite's
  flows meet (`mysqli_real_escape_string`, `htmlspecialchars`, `escapeshellarg`, ...), with
  `propagation`s for those functions in an index model so there is a crossing to cut (the
  defaults have none; that is php-default-sanitizer-propagations); and on the Android app, a
  file with sanitizers on a few functions with bodies that its flow paths cross. For each:
  searches, search ms, states and peak, against Phase 0 and against 100x IR. Flag any run
  over budget. The searches are no more than Phase 0's (R17).
- The barrier table's size from `sizes()`, against the sites.
- `cargo test --workspace` and the whole `cargo xtask regression`.
- The tree has no `red: phase` marker, and `is_known_limitation` is as on `main`.
- The branch's diff against `main` cites no spec or plan number (R*, D*, C*, P*) in code, help
  text or docs.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `ctadl-ascent/src/models/portcullis/ast.rs` | `Sanitizer` variant (1); `OUTPUT_RELATIONS` (2) | 1, 2 |
| `ctadl-ascent/src/models/portcullis/{parse,check}.rs` | the head, its port checks | 2 |
| `ctadl-ascent/src/models/portcullis/emit.rs` | stub arm (1); phase, emit, stats (2) | 1, 2 |
| `ctadl-ascent/src/models/portcullis/mod.rs` | matches out, warning text | 2 |
| `ctadl-ascent/src/models/matches.rs` | `SanitizerMatch`, `ProgramModelMatches::sanitizers` | 1 |
| `ctadl-ascent/src/models/mod.rs`, `ctadl-ascent/src/cli/model_check.rs` | sanitizer stats, `CTADL0004`/`CTADL0011` | 2 |
| `ctadl-ascent/src/models/portcullis/tests.rs`, `ctadl-ascent/tests/portcullis.rs` | red tests (1); folded (2) | 1, 2 |
| `ctadl-ascent/tests/integration/{model_check,models_loading,default_models}.rs` | red test (1); text, guard (2) | 1, 2 |
| `ctadl-ascent/src/query_engine/mod.rs` | `QueryFacts::sanitizers`, `SanitizerSite` | 3 |
| `ctadl-ascent/src/{codegen/tests.rs,index_engine_tests.rs}` | `sanitizers` in literals | 3 |
| `ctadl-ascent/src/query_engine/endpoints.rs` | stub and test (3); `build_sanitizer_sites` (4); a rule's reason (7); the sanitized callees (11) | 3, 4, 7, 11 |
| `ctadl-ascent/src/query_engine/{compact,answer}.rs` | red tests (3); barriers and the cut (5); absorbing (10, 11) | 3, 5, 10, 11 |
| `ctadl-ascent/src/query_engine/search.rs` | stats line | 5 |
| `ctadl-ascent/tests/c/sanitize.{c,ctadl}` | new fixture | 6 |
| `ctadl-ascent/tests/tnt/sanitizer_cut.{tnt,models.ctadl}` | new fixture | 6 |
| `ctadl-ascent/tests/integration/{query_contract,diff_index,flowy_tests}.rs` | red tests (6); folded (7); absorbing (10) | 6, 7, 10 |
| `ctadl-ascent/src/codegen/flowy.rs` | literal (3); sites in `check_with_config` (7) | 3, 7 |
| `ctadl-ascent/src/cli/mod.rs` | sites, diagnostics, bodiless set (7); sanitized callees leave it (11) | 7, 11 |
| `ctadl-index/src/index_engine/mod.rs` | `IndexResult::bodiless_callees`, unless absorbing's Phase 2 landed | 7 |
| `ctadl-ascent/src/query_engine/formatter.rs` | `CTADL0014`, `CTADL0100` and `query` properties | 7 |
| `ctadl-ascent/src/languages/android_intent.rs` | the rewritten-call test, exposed | 7 |
| `nightly/tests/java/SanitizerFlow.java`, `sanitizer-flow.{ctadl,json}` | new case | 8 |
| `docs/{portcullis,query,spec}.md` | docs | 9 |

Not touched: the index engine's rules and saved tables (no new relation, no format bump; the
one index-crate change is a function the query calls, moved out of `cli`); the JSON model format
and `ctadl migrate-models` (`ctadl-ascent/src/models/json_schema.rs:416-429` already rejects an
unknown `model` key, R5); `endpoint_files` (R4); codegen's dispatch refusal
(`codegen/mod.rs:792-807`, which reads `endpoints` only); `reach_projection`; the PHP oracle;
`ctadl-query-diff` (it ignores unknown `query` keys, `ctadl-query-diff/src/parse.rs:221-269`).

## Acceptance

- `cargo test --workspace` and the whole `cargo xtask regression` pass, with no test this
  branch ignored and no `todo!()` it added.
- For each red and green pair, the test files' diff from the red phase's commit to the green
  phase's is only removed markers and rows folded into the tables they name.
- Phase 12's measurements meet R12, R17 and R18 against Phase 0.
- `sanitize.c` passes every form against its table; `SanitizerFlow` passes as Dex and Jvm;
  `sanitizer_cut.tnt` passes under the three configurations.
- A run with no sanitizer head writes Phase 0's SARIF on every nightly case, but for the
  `CTADL0014` descriptor.

## Deferred

- Sanitizers by sink kind, and with them grouped searches and a `sanitizer` property on a
  reported code-flow step that crosses a sanitizer for another kind (spec D10).
- A PHP regression case. The oracle sees an identity sanitizer's cut sink reached and fails the
  case (`xtask/src/regression.rs:1707-1715`, `xtask/src/oracle/mod.rs:266-285`). A sanitizer
  whose body really changes the value (a cast to `int`) would agree with the oracle on the
  cut sink, and could make a PHP case later.
- Sharing the fan-out over `call` with `build_query_endpoints`, which scans it once per
  endpoint (`query_endpoint.rs:147-176`); a cost of today's, not this plan's.
- Dropping the copy of `actual_param` into `QueryFacts` (`ctadl-ascent/src/cli/mod.rs:1290`)
  and `FormatFacts`, which nothing in the query engine reads; Phase 4 reads
  `index_facts.actual_param` in place. Today's cost (1.25M rows on a mid-size app).
