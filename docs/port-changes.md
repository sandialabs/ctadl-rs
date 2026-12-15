# Changes made by the port of the simple design

The index engine is being replaced by a port of the simple Hybrid Inlining design (S). ctadl's
own docs (`spec.md`, `ir.md`, `limitations.md`, `debugging.md`, `portcullis.md`) are left as
they are, except for the passages that define the condition domain. This file records instead
every place where the port's behaviour departs from what those docs say.

Each step of the port writes only under its own heading. Each entry:

- names the section of ctadl's docs, or the `limitations.md` row, it concerns;
- quotes what that doc says;
- states what the port does instead;
- cites the evidence: the test, `diff-index` row or `.tnt` expectation that shows it.

Which entries become changes to ctadl's docs is decided later.

## Baseline

Baseline at ctadl-rs `7aeb4b51d` (legacy engine) and S `simple-design` `76fc1d5`. ctadl's
`cargo test --workspace` passes (2381 passed, 4 ignored) and `cargo xtask regression` passes
(614 passed, 3 xfail, 7 skipped of 624). S's `cargo test` passes (45 unit tests, 246 integration
tests of which 3 are ignored).

The corpus is the 84 `tests/tnt` programs, the 10 `tests/c` programs (the directory's other 9
files are their query models), five TaintBench APKs that converge in S within 120 s (`roidsec`,
`death_ring_materialflow`, `fakebank_android_samp`, `beita_com_beita_contact`, `cajino_baidu`;
S 0.03–56 s, dex only) and five firmware7 binaries. Indexed by the release `ctadl` at the
defaults (no models), every input reaches its fixpoint, `AC15-bin-dhttpd` included (3.8 s).
Index wall time is under 0.03 s and 12 MiB peak footprint for every tnt and C program; the
largest are `AC15-bin-dhttpd` (3.9 s, 205 MiB), `cajino_baidu` (2.1 s, 780 MiB) and
`XR300-usr-sbin-upnpd` (1.4 s, 399 MiB). The machine was shared during the runs, so the times
are a rough baseline only. The indexes and the per-input table are kept outside the repository
for phase 27's comparison.

## Phase 0

No code change. The firmware binaries were indexed without models, so their numbers are
not comparable with the spec's firmware table, which used the command-injection models.

## Phase 1

## Phase 2

## Phase 3

## Phase 3b

**Index segments in paths (spec §7.16).** `cir::PathSegment` gains `Index(Symbol)` (`[c]`) and
`IndexUnknown` (`[π]`), S's `lv[c]` keys (`src/access_path.rs:163-176`). They are memory
accesses like a field: no equation relates them to an offset, so normal form never merges them
with one. After `#value` an index is void, as a field or `deref` is: `#value.[c]` and
`#value.[π]` denote nothing. (S treated an index after `#value` as a location; S was corrected
to match, so parity holds.) They are spelled `.[c]`
and `.[π]`; bracket contents that are decimal are an offset, as before, and a constant that
would read as decimal, start with a sign, or read as `π` escapes its first character (`.[\8]`).
`facts::Path::parse` reads them through `cir::parse_segments_with_index`; `cir::parse_segments`,
which the front ends and model loaders use, still rejects every non-decimal bracket, so models
and front ends cannot write them. No front end emits them.

**Saved format change (for phase 29's version bump).** Parquet path columns are canonical path
strings, so a saved path may now hold `.[c]` or `.[π]`. A reader from before this change rejects
such a column ("corrupt access path ... re-run `ctadl index`"), and saved paths whose bracket
held a non-decimal constant could not exist before. No format version was bumped here.

**Grammar note.** Through `Path::parse`, `.[foo]` used to be an `InvalidOffset` error and is
now the index `foo`. Through `parse_segments` (models, front ends) it is still the error.

## Phase 4

## Phase 5

## Phase 6

## Phase 7

## Phase 8

## Phase 9

## Phase 10

## Phase 11a

## Phase 11b

## Phase 11c

## Phase 12

## Phase 13

## Phase 14

**The loader (spec §1.1, §2.9, §7.11, §7.12, §7.17, §10).** The simple engine reads
`IndexFacts` into S's program relations (`ctadl-index/engines/simple/src/load.rs`). Differences
from ctadl's engine:

- **Lua under the mixed strategy is critical only (§7.12).** ctadl's codegen says "the sound CHA
  set is always emitted, with `callee_info` on top" (`ctadl-ascent/src/codegen/mod.rs:1125-1131`).
  The loader drops the `call` rows of every site that has `callee_info`, so S's witnesses alone
  decide such a site. An undecided one has no callees, which loses flows ctadl finds through the
  CHA edges. Evidence: `simple_load_tests::a_lua_mixed_site_keeps_callee_info_and_loses_its_cha_calls`.
- **Bodiless resolvents are dropped (§7.11).** A `callee_resolvents` target with no
  `formal_param` row (an abstract method), or an external function with no model summary, is
  not a `lookup` row. ctadl lists abstract methods as resolvents. Evidence:
  `simple_load_tests::a_bodiless_resolvent_is_dropped`.
- **No CHA in the engine (§7.17).** `call` is taken as already resolved, and every
  `callee_info` site is critical.
- **Intents (§2.9).** `intent_send` becomes a critical statement at its bridge, with the intent
  on `INTENT_SLOT`. `intent_frame` and `android_call_site` are not read, and `const_reaches` is
  gone.
- **Address destinations (§10).** The loader panics on an `assign` destination that ends in an
  offset, as ctadl's verifier rejects one.
- **Tags and strings stored at a path.** S's `alloc` and `const_assign` name a local. A
  `call_target_assign` or `const_str_assign` row at `v.p` (with `p` not empty) or at a global
  goes into a temporary `<tmp:insn:n>` that the same statement stores into `v.p`, as S's apks
  front end lowers `y.d = new C`.
- **Corpus.** All 104 corpus inputs (84 tnt, 10 C, 5 APKs, 5 firmware) load and validate. 21
  of them need a loader temporary for a tag or string stored at a path, at most 21 rows
  (`cajino_baidu`).

## Phase 15

**S parity on the whole corpus.** Fed S's own dumped programs (`HI_CONDS=dnf`), the port
derives S's relations row for row on all 103 converged inputs: 84 `.tnt`, 10 C, 5 APK and 4
firmware inputs (`AC15-bin-dhttpd` did not converge in S). Five runs gave the same result. No
rule, helper or reader changed in this phase.

**Time and memory (baseline only).** Summed analysis time was 16.1 s for the port against S's
63.4 s, both serial `ascent!`. The largest inputs:

| input | S s | port s | port peak MiB | S peak MiB |
| --- | ---: | ---: | ---: | ---: |
| `cajino_baidu` | 42.9 | 10.0 | 2192 | 2014 |
| `beita_com_beita_contact` | 6.1 | 1.8 | 521 | 587 |
| `XR300-usr-sbin-upnpd` | 8.0 | 2.6 | 737 | 1585 |
| `D-Link-878-usr-sbin-goahead` | 4.0 | 1.1 | 174 | 390 |

Every `.tnt` and C input takes under 0.003 s.

**Loader comparison (non-gating).** ctadl's import, through the loader and the port's rules
(no models yet), against S's own front end on the same APKs and firmware (nine inputs; AC15
excluded). Differences by class:

| class | `pub_edge` only S | only port | conds differ | `resolve` only S | only port |
| --- | ---: | ---: | ---: | ---: | ---: |
| CHA threshold (codegen K=4, S K=1) | 8 | 504 | 107 | 1837 | 25 |
| CHA target set | 0 | 0 | 0 | 2 | 0 |
| front end: dex statics | 8334 | 36 | 0 | 0 | 0 |
| front end: intent models | 253 | 113 | 0 | 69 | 0 |
| front end: library models | 2 | 1 | 1 | 121 | 1 |
| front end: a body lowered differently | 696 | 144 | 0 | 0 | 0 |
| propagated from a callee | 41 | 371 | 117 | 0 | 0 |
| bodiless `$fnptr` resolvents (spec §7.11) | 0 | 0 | 0 | 6 | 0 |
| Lua mixed (§7.12; no Lua in the corpus) | 0 | 0 | 0 | 0 | 0 |
| unexplained | 0 | 0 | 0 | 0 | 0 |

The largest class is dex statics: ctadl's dex front end makes one global per class with the
field as a path (`$Lc;.\e` at `.f`), where S makes one global per field. A path below a static
is one segment longer in ctadl, and ctadl's path set does not admit it, so rows such as
`ret.<g> ⊇ $Lc;.f.<g>` are lost (8,155 of `cajino_baidu`'s 8,757 S-only `pub_edge` rows). The
"body lowered differently" class is weak evidence: S read imports by ctadl `b72bb5ed7`, the port
by `7aeb4b51d`, so no procedure's facts are identical on both sides.

## Phase 16

**The engine run and the saved tables (spec §4.1, §4.5, §2.12, §7.8).** `--index-engine simple`
runs S's analysis (`ctadl-index/engines/simple/src/engine.rs`) on ctadl's computed path set, and
builds the saved tables from S's relations (`ctadl-index/engines/simple/src/output.rs`). Schemas
are unchanged. Differences from ctadl's engine:

- **`summary` is `pub_edge` where it holds always.** It holds flows between formals, returns
  and globals only; S publishes no unconditional flow between two globals (it is a frame edge)
  and no allocation or constant (those are `pub_points`, which no saved table holds). Evidence:
  `simple_engine::only_rows_that_hold_always_are_saved`.
- **`assign` is `edge` where it holds always**: the program's assignments, the call-arg wiring,
  summary instances between a call's own vertices, and the frame's edges, grouped by function
  with `GLOBAL_FRAME` last. Evidence:
  `simple_engine::assign_is_sorted_by_function_with_the_frame_last`,
  `simple_engine::an_instantiated_summary_joins_two_call_arg_vertices_of_one_insn`.
- **`resolved_call` is every `resolve` row, its condition dropped (§7.8)**, intent decisions
  included. ctadl's "conditional resolutions are written too" carries over. Evidence:
  `simple_engine::resolved_call_includes_conditional_resolutions`.
- **`intent_pair` is the intent sends' `resolve` rows**, explicit when the component's name
  decided them and implicit when a filter did. A send decided through its function's parameter,
  from a caller's constant, is paired too; ctadl pairs only constants local to the sender (or in
  globals). Evidence: `simple_engine::intent_pair_is_the_projection_of_intent_decisions`
  (it needs model summaries, so it is red until models are seeded).
- **Not yet attached**: model and `--summary` summaries, `global_flow` imports and deep reads are
  not seeded, so `deep_summary` and `deep_assign` are empty; `IndexStats` has only the fact
  counts, the final table sizes and the run's stop fields.

## Phase 17

## Phase 18

## Phase 19

**Stats, profile, dump and the heavy-function notification (spec §2.12, §2.13, §4.3, §7.5).**

- `IndexStats.final_locals` → `final_points`: rows of `points` that hold always (under legacy,
  still the always-holding `locals` rows).
- `IndexStats.locals_total` → `points_total`: every `points` row on a stopped run, by function,
  the global frame included.
- `IndexStats.conditional_locals` → `conditional_points`: `points` rows that don't hold always.
- New `IndexStats.final_resolve`, `final_demand` and `final_raw`: row counts of `resolve`,
  `demand` and `raw` (0 under legacy).
- `hybrid_critical_summary`, `hybrid_resolvent` and `final_call_target_assign_like` are 0
  under simple. Under simple, `conditional_assign_like` counts `edge` and
  `conditional_summary` counts `pub_edge`.
- The `HEAVY_FUNCTION` SARIF notification's `relation` property is `"points"` under simple
  (`"locals"` under legacy); its share and total are over `points` rows per function. This is
  SARIF-visible. On `jni_summary.rs`'s fixture the main chunk also crosses the 25% threshold
  under simple, so two heavy functions are reported.
- In `profile.json`, the `relations` keys are the simple program's relation names (`points`,
  `edge`, `pub_edge`, `resolve`, ...) in place of `locals`, `assign_like`, `summary`, ....
- `xtask deep_eval` reads `relations.points` where it read `relations.locals`.
- Under `CTADL_DUMP_RELATIONS`, the simple engine writes one TSV per relation of the analysis
  (`points.tsv` in place of `locals.tsv`, ...), in the simple design's notation, with functions
  named from the id map and conditions printed by content.

## Phase 20

**Model summaries and `--summary` imports (spec §2.2, §2.6).** ctadl seeded model `summary`
rows into `summary` as Always and `global_flow` as frame edges. The port seeds them into
`pub_edge` at always, and into frame `edge` rows of the global frame; S's call-site
instantiation does the rest, with no new rule. A summary row has no tag column, so no model
seeds `pub_points`. Evidence: `simple_models.rs` (4 tests) and
`intent_pair_is_the_projection_of_intent_decisions` pass.

A loader fix came with it: at a site with `callee_info`, only the `call` rows to the CHA
targets of its key are dropped (Lua's mixed strategy). A `call` to a dispatch model's synthetic
function at such a site (`resolve: inline` with a propagation) stays a direct call, so
`dispatch_models::inline_with_a_propagation_also_carries_the_summary` passes under simple.

## Phase 21

**Deep reads (spec §2.4, §7.9).** The simple engine reads deep summaries over `points`
(`ctadl-index/engines/simple/src/deep.rs`). What a deep read derives is what ctadl's engine
derives, with these differences:

- **A site is a `FlowVariable`** (`FlowVariable::site`, a `DeepResultId` under the uninit tag
  with a non-zero payload), not only a `Root`. It is no local, formal, call vertex or global,
  `as_root` gives it no root, and `FlowVariable::is_uninit` is now true only for the zero
  payload. Serializing one is an error, so no saved table can hold it. Evidence:
  `facts::tests::site_flow_variable_round_trips`,
  `simple_deep::a_site_root_never_reaches_the_output`.
- **`deep_assign` is made only at a call whose condition holds always**, as in ctadl
  (`limitations.md` row "deep reads unconditional" is unchanged). A call the analysis resolves
  only under a guard makes none, even where the guard is discharged in a caller. Evidence:
  `simple_deep::a_conditional_call_makes_no_deep_assign`.
- **A site flows by S's rules, so a store through a deep read's result lands on the site**
  (`*r = v` with `r = g(o)` gives the edge `site.deref ⊇ v`). ctadl's aliasing rule moved a
  store only onto a formal its base aliases. The edge stays in the run: `assign` leaves out every edge at a site. Evidence:
  `simple_deep::a_store_through_a_site_stays_in_the_run`.
- **A site's out-roots are S's `out_root`**: a parameter by its formal type, a return, and every
  global the function mentions outside the global frame, as for `pub_edge`. ctadl read
  `formal_param` and globals; the sets are the same.
- **`deep_summary` holds the input deep summaries and the derived ones**, each once, as ctadl's.
  Evidence: `simple_deep::a_deep_read_into_the_return_is_summarized`.
- **Profile.** `site_source_locals_always` and `site_source_locals_conditional` count the
  `points` rows whose value is a site (the field names keep `locals`); `site_out_scans`,
  `max_sites_per_function` and the `deep_counts` fields are computed as ctadl's, from `points`.
  `deep_counts::record` now takes `points` rows (`PointsRow`) and calls reduced to whether they
  hold always; the legacy engine maps `locals` and `call_site` into them.
- **Dump.** Under `CTADL_DUMP_RELATIONS` the simple engine writes the deep relations (`deep_on`,
  `deep_summary`, `deep_assign`, `points_key`, `deep_under`, `deep_above`, `deep_out`,
  `site_out`, `site_nest`, `site_dst`), each access path in S's notation and a site as
  `site<f y.d>`, by its key, as ctadl's dump prints one.

## Phase 22

**The simple engine is the default.** With `CTADL_INDEX_ENGINE` unset or empty, and no
`--index-engine`, `ctadl index` runs the simple engine; `CTADL_INDEX_ENGINE=legacy` or
`--index-engine legacy` still runs the legacy one. Evidence:
`simple_engine::the_default_engine_is_simple_unless_overridden` (was
`the_default_engine_is_legacy_unless_overridden`).

Tests that fail under the new default, marked for the triage phase that owns them:

- `index_engine_tests::deep::site_roots_never_reach_the_output` (phase 25): it compares a legacy
  run with the deep summary against a default-engine run without it; the simple engine's
  `assign_like` has the self-edges `formal 0 ⊇ formal 0` and `formal -1 ⊇ formal -1` and lacks
  the call-result edge `r ⊇ callarg(g, -1)` that the legacy run saves.
- `cargo xtask regression` `apk:manifest-and-intents` (phase 26, `TRIAGE_PENDING` in
  `xtask/src/regression.rs`, not run while listed): `ctadl index` of `com.noto_54.apk` under the
  simple engine does not finish: still running after 20 minutes in release and 60 in debug, at
  10.7 GiB, mostly in `Conds::minimal`; the legacy engine indexes it in 12 s at 3.3 GiB (release).

## Phase 23

The `.tnt` harness, `doc_examples_hold` and `reference_parity.rs` run the default engine: each
indexes with `IndexConfig::default()` (`ctadl-ascent/src/codegen/flowy.rs:342`,
`ctadl-ascent/tests/integration/flowy_tests.rs:175`,
`ctadl-ascent/tests/integration/reference_parity.rs:100`), whose engine is `Engine::default()`,
which is simple unless `CTADL_INDEX_ENGINE` says otherwise
(`ctadl-index/src/index_engine/mod.rs:411-435`). No test pins the legacy engine. All three pass
under simple with no `.tnt` expectation changed.

- **`funcptr_field_forward.tnt`, `call` and `fwd`: `return </- b` (spec §6 step 7, the expected
  `.tnt` entry).** `docs/spec.md`'s "Call resolution" keeps a flow through an undecided call out
  of the intermediate frames' summaries and derives it at the deciding caller. The port keeps it
  in those frames under a guard: `pub_edge` has `ret@call ⊇ par_1@call if par_0@call.op ⇝ id`
  and `ret@fwd ⊇ par_1@fwd if par_0@fwd.op ⇝ id`, and `wrap`, which stores `ptr<id>` in `.op`,
  has `ret ⊇ par_1` always. `summary` is `pub_edge` where it holds always, so the absence
  requirements still hold and the file is unchanged; they now mean "no row that holds always".
  Evidence: `CTADL_DUMP_RELATIONS` on the `flowy` example, `pub_edge.tsv`.
- **`substitute_prefix_demo.tnt` is no longer skipped** (`is_known_limitation`,
  `ctadl-ascent/tests/integration/flowy_tests.rs:46`). The skip said the `paths` gate stops the
  offset-arithmetic flow `result.c.[50].b.[50] <- p_val.a.[100].b.[50]`; the sink is reached
  under simple (4 checks pass), and under legacy too at `f6564e8a7`, so the entry was stale
  before the port. The engines agree with the reference on it (`reference_parity.rs`, which reads
  the file, has no `// parity:` line for it). The `admissible paths` register row still holds:
  `s06_store_load_across_blocks.flowy`'s `admissible paths loses` line is still matched.
- `path_composition_store.tnt` (`F`: `@p0.f.g <- @p1` absent) and `alias_cycle.tnt` (`F`:
  `return.o <- @p0` absent) still fail under simple, as under legacy; they stay skipped.
- **`tests/tnt-aspirational/` is wired in.** `alias3.tnt` (1 check) and `alias5.tnt` (2 checks)
  pass under simple and move to `tests/tnt`. `alias4.tnt` did not parse (`recv_entry` and
  `Paths` had no block label or `return`); with `s:` and `return;` added it passes (6 checks)
  and moves too. Its goals left in comments still fail under simple, as under legacy:
  - `alias4.tnt` `runnable_run`, `sink(r, Taint)` ("Eventual goal"): not reached; the taint is
    at `r8v0.mName` and reaches `r` only through the alias `r8v0.mEng.runnable.this0 = r8v0.mEng`
    that `recv_init` builds.
  - `alias4.tnt` `recv_init`, `r3v0.mEng.runnable.this0 <- r3v0.mEng`: absent; the file calls it
    "the summary that doesn't hold".

## Phase 24

**`index_engine_tests.rs` runs the simple engine** (top level, `mod globals` and the shared
helpers). The tests that called the legacy engine directly now call `index_simple`, which runs
`ctadl_index_simple::engine::run` and reads the analysis's relations (`points`, `edge`,
`pub_edge`, `pub_points`, `call_site`, `resolve`, `demand`, `raw`) off a second analysis of the
same input. `assert_same_index` and `assert_same_rows` compare those relations and the counts
`final_resolve`, `final_demand` and `final_raw` instead of `call_target_assign_like`,
`const_reaches`, `critical_summary` and `resolvent`, which the simple engine does not have
(spec §6 step 2, tests on internal relations). Restated over S's relations, same property:

- `a_stopped_run_counts_every_locals_row` is `a_stopped_run_counts_every_points_row`: the
  fixture's resolution check reads `resolve` (was the legacy `hybrid_resolvent` count, 0 under
  the simple engine); `conditional_assign_like` counts conditional `edge` rows.
- `assert_same_index_reports_const_reaches` is `assert_same_index_reports_points`: it drops a
  `points` row whose value is a constant (was a `const_reaches` row). The fixture no longer needs
  an intent frame: S's `points` holds constants in any function.
- `class_tags_nothing_resolves_are_not_propagated`: "`Plain`'s tag goes nowhere" is now no
  `points` row holding the tag outside the function that tags it (was no
  `call_target_assign_like` row). S propagates every tag with no `tag_closure_func` gate (§7.6),
  but `Plain`'s stays in the main chunk: at `read`'s call, resolution reads the caller's argument
  (`witness`), and S copies no tag into `read`.
- `globals::labels_come_down_at_the_paths_a_function_reads`: "`fire_b` holds no label" is now no
  `points` row of `fire_b` with a tag value (was no `call_target_assign_like` row); `fire_a`'s and
  `fire_copy`'s `points` hold the target's tag.
- `a_memory_limit_stops_the_engine` runs the simple engine; its assertions are unchanged.

No expected value changed and no test failed under the simple engine.

## Phase 25

**`index_engine_tests::deep` runs the simple engine.** Every test there called the legacy engine
(`ctadl_index_serial`); they now run `ctadl_index_simple::engine::run`, and the ones that read
relations the engine does not save use the shared `index_simple`. Changes:

- `site_roots_never_reach_the_output`: no expectation changed. It compared a legacy run with the
  deep summary against a default-engine run without it, so it differed by every legacy/simple
  difference in `assign_like` (phase 22's entry). Both runs are now the simple engine's, and the
  saved tables with and without the deep summary are equal.
- `deep_out_redundancy_is_measured`, `subsumed_rows_are_counted` (S more sound; spec §4.4, the
  "S6 source" row: source congruence driven by used paths). With `x = self; x->a = self->b`,
  `points` holds `x.deref.a ∋ self.deref.a`, which the legacy `locals` lacked, so a deep read
  of `x` has one more `deep_out` row and `f` one more deep summary, `ret <-* self.deref.a`, both
  subsumed by `(self, [])`: `deep_out` 3 → 4, `f`'s deep summaries gain `.deref.a`,
  `deep_out_subsumed` and `deep_summary_subsumed` 2 → 3.
- `a_failed_concatenation_is_not_counted` (fixture, no expectation changed; §7.11): its
  resolvent `id` is a C declaration with a hand-pushed model summary and no `formal_param` row,
  which the loader drops (phase 14, "Bodiless resolvents are dropped"), so the indirect call
  never resolved and no conditional row existed. The test now gives `id` `formal_param` rows,
  so its model summary is its body.
- `a_constant_object_crosses_a_deep_read`, `a_constant_field_does_not_cross` (legacy
  internals): `const_reaches` is gone (§2.9); they state the property over `points` string
  values held always. `a_constant_field_does_not_cross` passes.
  `a_constant_object_crosses_a_deep_read` is left marked (reported as a port bug): the simple
  engine has no rule that carries a string across a deep site, as the legacy rule
  `ctadl-index/src/index_engine/mod.rs:1486-1498` does, so `to_string(7)` holds only the site
  and the implicit intent's action never resolves (`intent_pair` empty).
- `a_constant_object_crosses_a_deep_read` now passes, unchanged: the deep-site constant rule was
  ported (`ctadl-index/engines/simple/src/deep.rs`). S has no deep reads, so the rule is
  ctadl's: a string at `x.key` or `x.key.#value` crosses a deep site `y.d <-* x.key` onto `y.d`
  without the trailing `#value`, and the new `points` row holds always.

## Phase 26

- `cargo xtask regression` `apk:manifest-and-intents` is a standing XFAIL (user, 2026-12-14): it moved from phase 22's `TRIAGE_PENDING` to `APK_KNOWN_FAILURES` (`xtask/src/regression.rs`), and the check is not run; `apk:merged-classes` still runs. It is not a
  port bug: S does not converge on `com.noto_54.apk` either. All runs below are release builds,
  under DNF. S's rules on the EDB and path set that T's loader builds (1,602,542 suffixes, without
  T's model and deep seeding) are not converged after 1,833 s, at 10.9 GiB peak, with 4.4 M
  `points` rows. With only the syntactic paths (24,675) it is still not converged after 1,266 s
  (7.4 GiB). S's own front end with its default path set had not built the path set after 200 s,
  at 19 GiB. With only syntactic paths (19,032) it ran 6,502 s, past a 900 s budget, because S
  checks the budget only between rounds, and was stopped (9.5 GiB). T, stopped at 738 s with models,
  holds 31.6 M `points` rows (20 GiB peak) and saves 8 explicit and 5 implicit intent pairs, where
  legacy saves 5 and 1.

## Phase 27

## Phase 28

## Phase 29
