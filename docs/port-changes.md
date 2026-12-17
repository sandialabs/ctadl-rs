# Changes made by the port of the simple design

The index engine has been replaced by a port of the simple Hybrid Inlining design (S). ctadl's
own docs (`spec.md`, `ir.md`, `limitations.md`, `debugging.md`, `portcullis.md`) are left as
they are, except for the passages that define the condition domain. This file records instead
every place where the port's behaviour departs from what those docs say.

**The port in brief.** Everything between `IndexFacts` and the saved tables is now S's analysis,
in the crate `ctadl-index-simple` (`ctadl-index/engines/simple`): S's relations (`points`,
`edge`, `pub_edge`, `pub_points`, `resolve`, `demand`, `raw`, ...), its rules and comments, its
path matching and its tests, with only names and types changed to ctadl's. A loader reads
`IndexFacts` into S's program relations (phase 14), and the saved tables are projections of S's
relations onto the schemas the query reads, which did not change (phase 16). ctadl's own
features are attached to S's relations: models and `--summary` imports (phase 20), deep reads
(phase 21), stats, profile and dump (phase 19). Front ends, codegen (CHA included), the path set
and the query are ctadl's. The legacy engine, its hybrid inlining, `locals` and the decision
machinery are deleted (phase 28), with the options only it read (phase 29). Conditions are S's:
a `Cond` is a conjunction of guards and a fact holds under an antichain of them (`Conds`), which
is now how `docs/ir.md` S14 and `docs/spec.md`'s "Call resolution" define the condition domain.
On S's own programs the port derives S's relations row for row (phase 15). Against the legacy
engine, every difference on the phase 0 corpus is classified (phase 27); query connections are
equal on all 10 APKs and firmware with ct-bench's models. The index format is `9` (phase 29), so
an index from before the port is refused. Phase 29's section indexes the entries by the doc
they concern.

Sections are by phase, in order, and each records what was true when its phase was done. Where a
later phase changed it, the entry says so in an italic note; the history is not rewritten.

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
*(Phase 29 bumped `INDEX_FORMAT_VERSION` to `9` for this and the engine record.)*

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
  gone. *(Phase 29 deleted `IndexFacts.intent_frame` and its codegen.)*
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
  and globals only; S publishes no flow between two globals (it is a frame edge, under
  `{true}`), publishes a flow from a formal into a global under `{true}` whatever its condition,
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
  (it needs model summaries, so it is red until models are seeded). *(It passes since phase 20.)*
- **Not yet attached**: model and `--summary` summaries, `global_flow` imports and deep reads are
  not seeded, so `deep_summary` and `deep_assign` are empty; `IndexStats` has only the fact
  counts, the final table sizes and the run's stop fields. *(Attached since: stats in phase 19,
  models, `--summary` and `global_flow` in phase 20, deep reads in phase 21.)*

## Phase 17

## Phase 18

## Phase 19

**Stats, profile, dump and the heavy-function notification (spec §2.12, §2.13, §4.3, §7.5).**
*(The legacy cases below went with the legacy engine in phase 28, and `conditional_assign_like`
became `conditional_edge` there.)*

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
  hold always; the legacy engine maps `locals` and `call_site` into them. *(Phase 28 renamed the
  two fields `site_source_points_*` and deleted the legacy mapping.)*
- **Dump.** Under `CTADL_DUMP_RELATIONS` the simple engine writes the deep relations (`deep_on`,
  `deep_summary`, `deep_assign`, `deep_under`, `deep_above`, `deep_out`,
  `site_out`, `site_nest`, `site_dst`), each access path in S's notation and a site as
  `site<f y.d>`, by its key, as ctadl's dump prints one.

## Phase 22

**The simple engine is the default.** With `CTADL_INDEX_ENGINE` unset or empty, and no
`--index-engine`, `ctadl index` runs the simple engine; `CTADL_INDEX_ENGINE=legacy` or
`--index-engine legacy` still runs the legacy one. Evidence:
`simple_engine::the_default_engine_is_simple_unless_overridden` (was
`the_default_engine_is_legacy_unless_overridden`). *(Phase 28 deleted the legacy engine;
`legacy` is no longer accepted.)*

Tests that fail under the new default, marked for the triage phase that owns them:

- `index_engine_tests::deep::site_roots_never_reach_the_output` (phase 25): it compares a legacy
  run with the deep summary against a default-engine run without it; the simple engine's
  `assign_like` has the self-edges `formal 0 ⊇ formal 0` and `formal -1 ⊇ formal -1` and lacks
  the call-result edge `r ⊇ callarg(g, -1)` that the legacy run saves. *(Phase 25 made both runs
  simple and it passes; phase 27 explains the two rows, and notes the edge is printed backwards
  here.)*
- `cargo xtask regression` `apk:manifest-and-intents` (phase 26, `TRIAGE_PENDING` in
  `xtask/src/regression.rs`, not run while listed): `ctadl index` of `com.noto_54.apk` under the
  simple engine does not finish: still running after 20 minutes in release and 60 in debug, at
  10.7 GiB, mostly in `Conds::minimal`; the legacy engine indexes it in 12 s at 3.3 GiB (release).
  *(Phase 26 moved it from `TRIAGE_PENDING` to `APK_KNOWN_FAILURES`, a standing XFAIL: S does not
  converge on that APK either.)*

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
  and the implicit intent's action never resolves (`intent_pair` empty). *(Superseded by the next
  item.)*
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

**The simple engine against phase 0's legacy indexes, on the phase 0 corpus** (104 inputs: 84
`.tnt`, 10 C, 5 APKs, 5 firmware). Each input was indexed with `--index-engine simple` by a release
build of this branch, and `ctadl diff-index` compared it with phase 0's index. Per-input tables,
the classifying scripts and every differing row with its class are in the phase 27 run notes.

- **Control.** The same binary's `--index-engine legacy` index equals phase 0's on all 104
  inputs, so every difference below is the engine's.
- **Convergence.** All 104 simple runs reach a fixpoint within `--index-timeout 900`.
  `fw-AC15-bin-dhttpd` takes 647 s at 5.4 GiB peak (legacy: 3.9 s, 205 MiB). S does not converge
  on it (spec §10; absent from phase 5's `CONVERGED.txt`). Without the store rules it converges
  in 41 s at 0.9 GiB.
- **Time and peak memory** (a record, not a gate), legacy → simple:

  | input | legacy s | legacy MiB | simple s | simple MiB |
  | --- | ---: | ---: | ---: | ---: |
  | 84 `.tnt` (sum of times, largest peak) | 0.85 | 6.2 | 1.71 | 6.3 |
  | 10 C (sum, largest) | 0.20 | 11.1 | 0.31 | 11.1 |
  | `apk-roidsec` | 0.03 | 20.6 | 0.06 | 26.9 |
  | `apk-death_ring_materialflow` | 0.13 | 74.9 | 0.34 | 90.3 |
  | `apk-fakebank_android_samp` | 0.30 | 157.6 | 1.74 | 263.8 |
  | `apk-beita_com_beita_contact` | 0.51 | 242.5 | 3.61 | 359.9 |
  | `apk-cajino_baidu` | 2.09 | 780.1 | 24.81 | 1,215.3 |
  | `fw-D-Link-878-sbin-fwupload-cgi` | 0.02 | 12.5 | 0.04 | 13.0 |
  | `fw-D-Link-878-bin-web` | 0.05 | 28.3 | 0.09 | 34.4 |
  | `fw-D-Link-878-usr-sbin-goahead` | 0.13 | 79.3 | 0.81 | 120.8 |
  | `fw-XR300-usr-sbin-upnpd` | 1.42 | 398.8 | 3.32 | 524.1 |
  | `fw-AC15-bin-dhttpd` | 3.93 | 205.1 | 647.03 | 5,536.1 |

- **`diff-index`.** All 104 inputs differ. 85 differ in `assign` only and 17 in `summary` as
  well. 7 differ in other tables too (`global_flow`, `resolved_call`, `intent_pair`, `deep_*`).
  Of the 19 tables compared, `paths` and the fact tables are equal on all 104.

**Every difference, by class.** "A" rows are only in legacy, "B" rows only in simple. Rows are
printed as `diff-index` prints them: function, destination, source. Counts are summed over the
inputs that have the class. "Instance" rows are a callee's `summary` row (or deep summary)
copied between one call's vertices, so they take the callee row's class. Evidence for "store
rule": the row is absent from an index built with S's three store rules turned off
(`ctadl-index/engines/simple/src/analysis.rs:424,436,908`; an uncommitted experiment, all 104
inputs). Evidence for "congruence": the row follows from a legacy row of the same table and
function under `docs/ir.md`'s path semantics (S6 suffixes, offsets add, `#value` absorbs itself
and adjacent offsets).

| class | table, side: rows (inputs) | example |
| --- | --- | --- |
| More sound: the general store rule (§7.7) | `summary` B 747,252 (7); `assign` B 941,335 (37) and instances 1,436,476 (7), frame self-edges 747 (3); `global_flow` B 422 (3); `resolved_call` B 27 (2); `deep_summary` B 7,829 (2); `deep_assign` B 17,681 (2) | `tnt-alias_cycle` `F`: `formal(0).o ⊇ local(@p0_0)`; goahead `ejArgs`: `3.deref ⊇ 1.deref`; goahead `FUN_00415820 → FUN_004071f0` resolved |
| Congruence: rows a legacy row implies (§4.4: `pub_edge` reads every key of `points`) | `summary` B 77,845 (17); `assign` B 107 (9) and instances 180,816 (13); `global_flow` B 60 (5); `deep_summary` B 762 (2), subsumed by a deep read of a prefix | `tnt-poly` `bar1`: `-1.a ⊇ 0.a`, from `-1 ⊇ 0`; AC15 `FUN_00031a68`: `-1.[1].deref ⊇ 1.[2].deref`, from `-1 ⊇ 1.[1]` |
| Address destinations are not published (§10, S5; `pub_edge`, `analysis.rs:597-601`) | `summary` A 12,996 (1); `assign` A instances 26,062 (1) | AC15 `FUN_00031a68`: `-1.[1] ⊇ 1.[3]`. Simple has `-1 ⊇ 1.[2]` and `-1.[1].deref ⊇ 1.[3].deref` |
| Through a global: the frame read (§2.1) | `summary` B 568 (5); `assign` B instances 989 (5); `deep_summary` B 2 (1) | goahead `websGetPort`: `-1.#value ⊇ $ram.[4390960].deref`. Legacy has the step through the global in `global_flow` only |
| The parser cycle of AC15 (§10, the AC15 note) | `summary` B 4,024 (1); `assign` B instances 7,964 (1) | `FUN_0003241c`: `1.deref.[-145].deref ⊇ 0.[-100].deref` |
| S's parameter and return rules (§4.4, the formal seed row) | `assign` B 110,983 (104) | `tnt-alias1` `F`: `formal(0) ⊇ formal(0)` |
| The call-vertex wiring (§1.2): the result slot is wired one way | `assign` A 157,881 (85) | `tnt-basic1` `H`: `call-arg(H@source(..), -1) ⊇ local(%L3_1)` |
| The call-vertex wiring (§1.2): a call with no callee has no vertices | `assign` A 2,692 (65) | `tnt-basic1` `H`: `call-arg(H@?(..), 0) ⊇ local(%L6_1)` and back |
| A function-pointer callee is the actual of `CALLEE_SLOT` (§2.5) | `assign` B 1,194 (22) | goahead `websSetHost`: `call-arg(websSetHost@?() recv local(%L5_1) c_call, 32767) ⊇ local(%L5_1)` |
| An intent is the actual of `INTENT_SLOT` (§2.9) | `assign` B 511 (5) | beita `c/b.run()`: `call-arg(..@<no facts>, 32766) ⊇ local(%L2_2)` |
| σ skips an unread result vertex (§1.2, the instantiation row) | `assign` A 5,812 (5) | goahead `fmtAlloc`: `call-arg(fmtAlloc@FUN_0040bbdc(), -1) ⊇ call-arg(.., 1)` |
| A tag or string stored at a path goes through a loader temporary (phase 14) | `assign` B 103 (21) | `c-example` `main`: `local(%L0_0).x ⊇ local(<tmp:0:0>)` |
| Bodiless resolvents are dropped (§7.11) | `resolved_call` A 36 (4) | bin-web `FUN_004083b8 → <EXTERNAL>::get_lanif_name` |
| Demand lifts through resolved Java calls (§7.4), written without its condition (§7.8) | `resolved_call` B 16 (2) | cajino `EntityUtils.consume`'s `close()` resolved, decided by a caller's argument |
| Tags are `points` values, with no `tag_closure_func` gate (§7.6) | `resolved_call` B 7 (1) | cajino `BCSHttpClient.execute`'s `close()` → `EofSensorInputStream.close` |
| Intent strings are `points` values (§2.9) | `resolved_call` B 22 (2); `intent_pair` B 24 (2) | death_ring `MainOsService.onDestroy` → `Service.onStartCommand`, implicit |
| Deep reads: a key rooted at a global the function has no `points` row under (fixed since; see below) | `deep_summary` A 48 (2); `deep_assign` A instances 40 (1) | beita `IMAPStore.idle()`: `-2.#contents.#value <-* $BODY.name.length` |
| Deep reads: instances of the B deep summaries above | `deep_assign` B 1,153 (2) | cajino `JSONTokener.nextValue` at `parseObject` |

No difference is more precise by conjunctions, keyed by callee (§7.3), or §7.12 (the corpus has
no Lua). Nothing is unclassified.

**Notes on the classes.**

- **The known difference of `site_roots_never_reach_the_output`** (phase 22) is two of these
  classes. Phase 22 printed the missing row backwards.
  - The self-edges `formal 0 ⊇ formal 0` and `formal -1 ⊇ formal -1` come from S's parameter and
    return rules (`ctadl-index/engines/simple/src/analysis.rs:445-449`). They write
    `v ⊇ Formal(i)` and `Ret(i) ⊇ v`, and the loader's `v` is the formal itself. Legacy's formal
    is its own vertex and needs no copy.
  - The missing row is `call-arg(digest, -1) ⊇ local r`, the result slot's back edge. Legacy
    wires every `actual_param` both ways, results included
    (`ctadl-index/engines/serial/src/prepass.rs:80-85`). S wires actuals both ways but a result
    one way, `r ⊇ ArgRet(s, i)` (`analysis.rs:526-529`).
  - The self-edge is trivial. The back edge would carry a write into the result variable back to
    the call's result slot, which no instance reads. No query connection differs (below).
- **A call with no callee** (`H@?(…)` with no receiver) is neither known nor critical, so
  `call_in` (`analysis.rs:515-517`) gives it no vertices. Legacy wires its actuals anyway.
- **Address destinations on AC15.** Nothing is lost one `deref` down. For each of the 12,996
  legacy rows `d.p.[a] ⊇ s.q.[b]`, simple has `d.p.[x].deref ⊇ s.q.[x+b-a].deref` for the same
  offset difference. The bases' labels are equal, since an address's labels are its base's
  (`docs/ir.md`).
- **Congruence on AC15** needs offset arithmetic. The parser functions' legacy summaries hold
  `ret.[a] ⊇ par_1.[b]` for about 6.7k pairs each, all address destinations. Read as an
  address destination is read, each is `ret ⊇ par_1.[b-a]`. By congruence that gives
  `ret.[x].t ⊇ par_1.[x+b-a].t` for every `x` in the path set. Legacy keeps only `x = a`;
  simple has the other `x` too.
- **The parser cycle** is the four functions spec §10 describes (`FUN_0003241c`, `FUN_000325b0`,
  `FUN_000328ac`, `FUN_00032ea4`): `deref`-level flows between offsets of `par_0`, `par_1` and
  `ret`. They are present without the store rules, and no legacy row implies them by congruence.
  The spec leaves open whether these writes are real flow or a precision bug of the store rule.
  This run does not settle it.
- **Global deep keys lose rows.** Legacy makes every global a function mentions a root of
  `locals` there (`ctadl-index/src/index_engine/mod.rs:1284-1297`). A deep read `y <-* $g.k` then
  finds `$g.k` under its own key. The simple engine's `deep_under` joins `root_key`
  (`ctadl-index/engines/simple/src/deep.rs:92-98`), and a function that reaches `$g` only through
  the deep read has no `points` row rooted at `$g`. So it reads nothing, and the caller's deep
  summary is lost. Example: `IMAPStore.idle()` gets `idleStart()`'s deep summaries at its call.
  This was a soundness loss (48 deep summaries in beita and cajino). Fixed after phase 27 (commit
  "simple: a deep read keyed at a global reads the global"): a key rooted at a global is itself
  a `deep_out` of its site. The fix keeps all 48, and goes further than legacy, which roots only the
  globals a function mentions: a global read by a callee's deep summary now composes up every
  caller (`a_deep_read_of_a_global_composes_up_the_calls`). After the fix, beita's `deep_summary`
  has 0 rows only in legacy and 1,573 only in simple (was 40 and 93). Cajino's has 0 and 8,893
  (was 8 and 8,500). Every other table is unchanged.
- **Tags (§7.6).** Legacy's `call_target_assign_like` has
  `EofSensorInputStream` at `BasicManagedEntity.getContent`'s `formal(-1)`. It does not have it at
  the caller's `call-arg(73796, -1)`, only on its fields. Simple's summary carries the returned
  tag in `pub_points`, so the receiver of `close()` resolves.

**Queries.** On the 5 APKs and 5 firmware binaries, `ctadl query` ran on both indexes, and then
`ctadl diff-query` compared the outputs.
- **With the default models.** No `--models`, so 0 sources and 0 sinks, and both runs exit 1.
  The connections are equal (none). 5 inputs differ only in the counts of the
  `CTADL0111.call-without-body` and `CTADL0110.unresolved-indirect-call` notifications.
- **With ct-bench's models.** Each app's `taintbench/apps/<app>/model.json`, and
  `firmware-eval/models/cmdi-firmware.json5` for the firmware. The connections are equal on all
  10 inputs. The same 5 differ in the same notification counts. These are the inputs whose
  `resolved_call` differs:
  - §7.11's dropped bodiless resolvents leave calls unresolved;
  - new resolutions resolve others.

**`cargo xtask regression --compare-paths`** against phase 0's run root:
613 passed, 7 skipped, 0 failed, 4 xfail of 624 cases, exit 0. The path sets of all 581 indexes
equal phase 0's, and `diff-index` agrees with SQL on all 580 pairs.

## Phase 28

**The legacy engine is deleted (spec §6 step 6, §1.2, §2.8, §2.9).** The simple engine is the
only one.

Deleted:

- The crate `ctadl-index-serial` (`ctadl-index/engines/serial`: the run, the `alias_of_formal`
  pre-pass, `HybridInliningRelations` and `context_histogram`, the dump list) and its workspace
  and `ctadl-ascent` entries.
- In `ctadl-index/src/index_engine/mod.rs`: `index_rules`, `hybrid_inlining_rules` and
  `rules_prelude`, so every relation §1.2 lists as replaced (`locals`, the `assign_like` and
  `summary` lattices, `call_target_assign_like`, `const_reaches`, the `intent_frame` relation,
  `prog_store`, `alias_of_formal`, `critical_summary`, `resolvent`, `establishes_*`,
  `critical_reach`, `tag_closure_func`, `resolvable_target`, `fnptr_call`, `critical_call`, the
  aliasing rule, ...); the helpers only they or the serial crate used (`tag_splits`,
  `call_arg!`, `COMPONENT_PATH`, `TYPE_PATH` and their pre-run interning, `always_rows`,
  `conditional_count`, the function `reached_variables`, `locals_rows_by_function`,
  `site_source_counts`, and the row types `LocalsCondRow`, `AssignLikeCondRow`,
  `SummaryCondRow`, `CallTargetAssignLikeRow`, `CriticalSummaryRow`, `ResolventRow`).
- `decision.rs`: `Decision`, `DecisionId`, `DecisionSet`, ctadl's `Cond`, their interner and
  `interner_stats`, and their `DumpCol` impls. `profile.json`'s `memory.interned` no longer has
  a `DecisionSet` entry. The simple crate's own `Cond`, `Conds` and `Decision` are S's and stay.
- `IndexStats.final_call_target_assign_like`, `hybrid_critical_summary` and `hybrid_resolvent`.
- `Engine::Legacy`. `legacy` is no longer a value of `--index-engine` or `CTADL_INDEX_ENGINE`;
  either fails, and the message names only `simple`. Evidence:
  `simple_engine::the_default_engine_is_simple_unless_overridden`.

Renamed, so that no field says `locals`:

- `profile.json` `site_source_locals_always` and `site_source_locals_conditional` →
  `site_source_points_always` and `site_source_points_conditional` (they counted `points` rows
  since phase 21). `xtask deep_eval` reads the new names.
- `IndexStats.conditional_assign_like` → `conditional_edge` (it counted `edge` rows since
  phase 19).
- `xtask deep_eval` reads `relations.pub_edge` and `relations.edge` where it read
  `relations.summary` and `relations.assign_like`, which the simple program has no relation of;
  its report's columns are named after them.
- The `IndexStats` debug log names `assign`, `edge` and `pub_edge`; the `--alias-rule` help no
  longer names `locals`.

Kept, and why:

- `EngineRecord.engine`, which always records `simple`, with the `Engine` enum (one variant),
  `--index-engine` and `CTADL_INDEX_ENGINE`, which accept `simple` only.
- `IndexConfig.alias_rule` and `context_insensitive`, and `--alias-rule` and
  `--context-insensitive`. Only the legacy rules read them, so they no longer change anything;
  their docs say so. They are kept because the index record (`index_config.json`) states them;
  removing them is a CLI and record change for the user to decide. *(Phase 29 deleted them.)*
- `IndexFacts.intent_frame`: codegen (`ctadl-ascent/src/languages/android_intent.rs`) still
  emits it and its tests assert it; the simple loader ignores it. *(Phase 29 deleted it.)*
- `IndexResult.assign_like` and `IndexStats.final_assign_like`: the saved `assign` table and its
  row count.
- What the simple engine, its loader, output and stats, or the tests use: `EngineInput`,
  `IndexResult`, `IndexFacts`, `compute_paths` and `with_value_paths`, the `Rows` trait,
  `distinct_seed`, `distinct_rows`, `global_flow_rows`, `max_sites_per_function`,
  `unpack_site`, `mime_matches`, `ACTION_PATH` (the tests' intent models), the heavy-function
  helpers, `deep_counts`, `dump`, `profile`, `site::DeepOn` and `stop`.
- `debugging.md` still cites `ctadl-index/engines/serial/src/dump.rs` as the dump list (`:704`);
  ctadl's docs are not edited. The list is now `ctadl-index/engines/simple/src/stats.rs`.

Tests that pinned the legacy engine, reduced to the simple case:

- `simple_engine::the_engine_choice_is_recorded_in_index_config` indexes once, with `simple`.
- `simple_engine::the_default_engine_is_simple_unless_overridden`: `"legacy"` no longer parses,
  and `CTADL_INDEX_ENGINE=legacy`, like `fast`, fails naming only `simple`.
- `jni_summary::heavy_function_is_reported_and_its_model_line_skips_it` loses its legacy arm
  (`len == 1`, relation `"locals"`).
- `profile::tests::memory_reports_each_interner` no longer mints a decision or expects a
  `DecisionSet` interner; it checks `memory.points` is absent where it checked `memory.locals`.

Renames only, in tests: `index_engine_tests.rs` (`conditional_edge`,
`site_source_points_*`), `profile::tests::summaries` (a sample relation name),
`xtask deep_eval`'s tests (the profile keys and column names above).

## Phase 29

**The condition domain (spec §6 step 7, the one exception to not editing ctadl's docs).** Only
the passages that define it are rewritten, for S's `Cond` (a conjunction of guards) and `Conds`
(an antichain of them, read as a disjunction), `ctadl-index/engines/simple/src/cond.rs:1-35`:

- `docs/ir.md` S14 said a flow that exists only because a target label reaches a formal path "is
  *guarded* by that requirement. Instantiating the summary at a call site substitutes actuals
  for formals and fires a guarded flow only when the actuals carry its targets." It now says
  what a guard names, that a flow's condition is a conjunction of guards, that a flow keeps only
  its weakest conditions and holds when any one holds, and that instantiation drops each guard
  the caller meets and renames the rest onto the caller's formals.
- `docs/spec.md` §4.2 "Call resolution" said such a flow "is kept in the summary, conditional on
  that target (a *decision*), and applied at callers that establish it." It now says the flow is
  kept under a condition, a conjunction of guards, possibly under several, and that a caller
  drops the guards it meets, carries the rest onto its parameters, and applies the flow where
  none is left.

Everything else in both passages is unchanged; behaviour changes there are the entries below.

**Index of the entries spec §6 step 7 expects.** Each points at the phase entries that hold its
evidence.

- **`docs/spec.md` §4.2 "Call resolution", beyond the condition domain.**
  - "applied at callers that establish it": the port keeps the flow in every intermediate
    frame's `pub_edge` under a guard and saves only rows that hold always. The `.tnt` absence
    requirements now mean "no row that holds always". Evidence: phase 23,
    `funcptr_field_forward.tnt`.
  - Conjunctions. ctadl's `Cond::and` dropped a flow that needed two decisions at once (deleted
    with `decision.rs`, phase 28). The port keeps it. Evidence:
    `simple/tests/path_assign.rs` `a_store_on_an_instantiated_edge_conjoins_both_conditions`
    (`par_2@k2.g ⊇ par_3@k2 if par_0@k2 ⇝ Y.poly ∧ par_1@k2 ⇝ Y.poly`),
    `simple/tests/intents.rs` `an_action_and_a_type_through_a_parameter_are_a_conjunction`, and
    the parity fixture `tnt-decision_set_precision` (`pub_edge.tsv`). No corpus row differed by
    a conjunction (phase 27).
  - A guard is keyed by the callee, not by ctadl's target object (spec §7.3), so classes that
    share an implementation share a condition. No corpus row differed by it (phase 27).
    *Changed after the port: a dispatch guard names the receiver's classes, keyed by the
    receiver alone; see "After the port" below.*
  - The ladder: super calls, dispatch models and CHA stay in codegen (spec §7.17). The engine
    takes `call` as resolved and every `callee_info` site as critical. Lua's mixed strategy is
    critical only, and bodiless resolvents are dropped (phase 14; phase 27 `resolved_call` A 36
    rows). Demand lifts through every resolved critical call, Java included (spec §7.4; phase 27
    `resolved_call` B 16 rows).
  - `resolved_call` holds every resolution, its condition dropped, intents included (phase 16,
    `simple_engine::resolved_call_includes_conditional_resolutions`).
- **`docs/ir.md` S8 (the store rule), `docs/spec.md` §4.2 "Aliasing", and the register row
  `backward alias rule`.** The row says the backward rule runs "only along whole-variable copy
  chains from a formal and at program-store destinations: `l = p.f; l.g = a` reaches `p.f.g`
  only when `l` is a temporary [...] `y.f = p; y.f.g = a` never reaches `p.g`", and spec §4.2
  calls it "a local Andersen-style analysis of each formal's and global's copy aliases". The
  port has no aliasing rule of its own. S's store rule
  (`ctadl-index/engines/simple/src/analysis.rs:414-432`, and the frame's at `:904`) moves a
  store `y.d ⊇ src` onto every symbolic path `w.rest` for each prefix `k` of `d` with
  `w ∈ points(k)`, so both of the row's examples reach the formal, and it also runs on
  instantiated edges. Evidence: `tests/tnt/alias3.tnt` (`this = p.f; this.g = q` summarizes
  `p.f.g <- q`), which was aspirational and passes since phase 23; `simple/tests/hybrid_inlining.rs`
  `suffix_congruence_carries_a_store_through_an_alias`; phase 27's largest class, "More sound:
  the general store rule" (747,252 `summary` rows only in simple on 7 inputs). It is not S8
  itself: `path_composition_store.tnt` and `alias_cycle.tnt` still fail and stay skipped
  (phase 23), and spec §10 leaves open whether AC15's parser-cycle rows are real flow
  (phase 27).
- **The register row `hybrid context`.** It left `docs/limitations.md` before the port (ctadl
  `67eadcc47`, which deleted the widening modes). Its one remaining mode,
  `--context-insensitive` (`IndexConfig.context_insensitive`), was read only by the legacy
  rules, was inert from phase 28 and is deleted here. The port has no widening: conditions are
  exact (`CondMode::Dnf`, `cond.rs:51-60`; no engine path sets `Cartesian`).
- **The register row `deep reads unconditional`.** Unchanged in substance: a deep read is
  instantiated only at a call whose condition holds always, and a call resolved only under a
  guard (the row's "hybrid-inlining decision") makes none. Evidence: phase 21,
  `simple_deep::a_conditional_call_makes_no_deep_assign`. The row's report still exists:
  `deep_skip_calls` and `deep_skip_matches` are computed from `points`
  (`ctadl-index/src/index_engine/deep_counts.rs:202-203`). Phase 27's global-key fix
  (`simple_deep::a_deep_read_of_a_global_composes_up_the_calls`) is outside the row.
- **`docs/debugging.md`'s relation names and dump list.** Each passage that names a legacy
  relation, and what it now is:
  - `:80-81`, "`call_target_assign_like` and `const_reaches`, the labels pooled at global
    paths": the frame's `points` rows (`<globals>`), whose values include tags and strings.
  - `:271` (`topSharePercent`), `:281-298` (heavy functions): rows are `points` rows, and the
    notification's `relation` property is `"points"` (phase 19; `ctadl-ascent/src/cli/mod.rs:430`).
  - `:698-704` (the relation dump): the relations are S's (`points.tsv`, `edge.tsv`,
    `pub_edge.tsv`, ...), a condition prints by its guards instead of "a decision set by its
    decisions", and the list is `dump_relations` at
    `ctadl-index/engines/simple/src/stats.rs:132`. `debugging.md:704` still points at
    `ctadl-index/engines/serial/src/dump.rs`, which phase 28 deleted. The `config` relation now
    prints only `deref_paths` (`ctadl-index/src/index_engine/dump.rs:170`), since
    `alias_rule` and `context_insensitive` are gone.
  - `:725`, "`locals` alone is tens of millions of rows": `points` is the largest relation.
  - `:752-757` (the deep dump): phase 21's list, which adds `deep_on` and `deep_summary`.
  - `:764-768` (profile keys): `site_source_locals_*` is `site_source_points_*` (phase 28), and
    `site_out_scans` and `deep_skip_matches` count `points` rows.
- **Format version and the saved tables**: below.

**Legacy leftovers deleted.** Backward compatibility with ctadl is not a goal, so the options
and facts only the legacy engine read go:

- `--alias-rule` and `--context-insensitive` (`ctadl-ascent/src/main.rs`, `IndexArgs`), with
  `IndexConfig.alias_rule` and `context_insensitive` (`ctadl-index/src/index_engine/mod.rs:319`,
  which now derives `Default`), `cli::IndexOptions`'s two fields, and `EngineRecord.alias_rule`
  and `context_insensitive` (`ctadl-import/src/project.rs:254`). `ctadl index` rejects either
  flag as unknown, `index_config.json` no longer states them, and the dump's `config` row is
  `deref_paths=…` only. A record that still has them parses (serde ignores the fields;
  `project.rs` `an_index_config_without_import_hashes_loads` still feeds one), but the version
  gate refuses its index first. The `cil:taint` known-miss kind `engine:alias-rule` is a label,
  not the flag, and stays.
- `IndexFacts.intent_frame` (`mod.rs:62`), read by nothing since phase 28 (the loader ignored it
  since phase 14), with codegen's `emit_intent_frames` and the two predicates only it used,
  `is_intent_api` and `is_send_api` (`ctadl-ascent/src/languages/android_intent.rs`). It was
  never saved: `IndexFacts` is built by codegen at index time and is in no import or index
  format, so `IMPORT_FORMAT_VERSION` is unchanged. `AndroidIntentStats.intent_frames` becomes
  `send_sites`, the number of send sites `emit_send_sites` found
  (`android_intent.rs:32,150`); the `android intent api` log line loses its frame count and the
  `android intent linking` line counts send sites.
- `ACTION_PATH` stays: `simple_engine.rs` and `index_engine_tests.rs` build intent models with
  it.

Test changes for this cleanup: `android_intent::tests::observed_send_sites_emit_intent_send_and_delivery`
asserted `facts.intent_frame.contains(&(caller,))` and now asserts `stats.send_sites == 1`.
`simple_engine::intent_pair_is_the_projection_of_intent_decisions`,
`simple_models.rs`'s `add_activity_sends` and `index_engine_tests.rs`'s `intent_facts` no longer
push `intent_frame` rows. No expected value changed.

**Format version.** `INDEX_FORMAT_VERSION` is `9` (`ctadl-import/src/project.rs:206`, with its
history comment), bumped once for the port: phase 3b's index segments in saved paths, and the
engine record without `alias_rule` and `context_insensitive`. Every other saved table keeps its
schema. Tests: `cli.rs` `index_version_gate_rejects_an_index_from_before_declared_globals` now
expects `("7", "9")`, and the new `index_version_gate_rejects_an_index_from_the_legacy_engine`
expects a format-8 index to be refused with `("8", "9")`.

**An index from before the port is refused, as the gate refuses any other format.** A copy of
phase 0's index of `tnt-basic1`, written by the legacy engine at `7aeb4b51d` (format `8`, its
engine record with `alias_rule` and `context_insensitive`), run with this build:

- `ctadl inspect tnt-basic1` exits 0 and reports "Status: unreadable -- index format 8, this
  build expects 9; re-run `ctadl index tnt-basic1`", listing the tables' row counts;
- `ctadl query tnt-basic1` exits 1: "the index for project 'tnt-basic1' was created by an
  incompatible version of ctadl (index format 8, this build expects 9); re-run `ctadl index
  tnt-basic1`";
- `ctadl diff-index` of the copy against itself exits 2: "… is in index format 8, and this
  build reads only format 9; re-run `ctadl index` to compare it";
- `ctadl index tnt-basic1` on the same store (its import is still readable) writes a format-9
  index with `"engine":"simple"` and no `alias_rule` or `context_insensitive`, and `ctadl query`
  then runs (1 source, 1 sink, exit 0).

## After the port: a dispatch guard names the receiver's classes

S's dispatch guard `Dispatch { recv, sig, callees }` (`p ⇝ Y.poly`) was keyed by `(recv, sig)`,
so calls of different methods on one receiver got independent guards, and a function making `n`
such calls with two targets each held conditions of up to `2^n` alternatives, though the receiver
has one dynamic class. The guard is now `Class { recv, classes }` (`p : Y`,
`ctadl-index/engines/simple/src/cond.rs`): `pt(recv)` holds an object of one of `classes`. A
critical call's dispatch to `f` is decided under the classes whose `lookup` of its signature is
`f` (`dispatch_classes`, `analysis.rs`), and a guard is discharged by an allocation whose type is
in the set. The key is `recv` alone, so guards from different calls on one receiver imply one
another (`p : Y` implies `p : {Y, Y2}`) or are the same guard; the `2^n` alternatives become as
many as the receiver's classes.

This is the design of ctadl's legacy engine, whose `Decision` was "formal `n.p` holds call target
`t`", keyed by the target object (the class), not the method (`decision.rs`, deleted in
`b6ed94ca6`; S's spec §7.3 chose S's callee key instead). Unlike that `Decision`, a guard names
the set of classes that dispatch to one callee, so classes sharing an implementation still share
one condition.

The requirement is the same as S's: "`pt(recv)` holds an object whose class dispatches `sig` to
`f`" is "`pt(recv)` holds an object of a class in `{C | lookup(C, sig) = f}`". What changes is
that the antichain can now see that two calls' guards agree. Parity with S
(`simple/tests/parity.rs`) rewrites each of S's `p ⇝ f` as `p : <classes of f>` from S's own
`lookup` before comparing; every fixture is equal after the rewrite. Tests whose expected text
named a callee now name its class (`⇝ Y.poly` is `: Y`); no expected fact changed.
