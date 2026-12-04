# Heavy-function notifications on an index timeout: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md`. This plans R1-R17 and D1-D5 of the spec, which wins where the
two disagree. Each phase builds, passes the gate named in it, and is one commit. Code and
user-facing text never cite the spec's or this plan's numbers (R*, D*, C*, phase numbers).

## Corrections to the spec

None open. Planning found two; review 3 decided both, and the spec now carries them (its
Background, R5, R16, D2, C7, C8):

- **A timeout drops the running SCC's stores** (spec C7, decided (a)). Stock ascent 0.8.0
  moves each SCC's relations out of `self` (`ascent_macro-0.8.0/src/ascent_codegen.rs:471-475`)
  and back only after its loop (`:500-502`, emitted at `:644`); the time check returns from
  inside the loop (`:202-203`, `:615`). The fixpoint is one looping SCC (scc 13 of the current
  build, after 13 one-pass SCCs), so after a timeout `locals`, `assign_like`, `edge_split`,
  `ext_dst`, `locals_key`, every LSM store and the hash indices are empty. Phase 1 vendors
  `ascent_macro` 0.8.0 with only the timeout fix of the `datalog-blowups` skill's patch
  (`~/.claude/skills/datalog-blowups/ascent_macro-0.8.0-ctadl.patch`), through
  `[patch.crates-io]` (the repo has none today; `Cargo.lock:469-472` takes the crate from
  crates.io).
- **The test-only stop** (spec C8, decided (a)). Neither ascent nor the fix can stop after a
  given iteration, and a 0-second limit stops after scc 0, before `locals` has a row. Phase 4
  adds the hidden `IndexConfig::force_partial: Option<usize>` (not a CLI flag), Phase 5 the
  matching `IndexOptions` field.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree: indexes, notifications, time, memory |
| 1 | 1, 2, 3 | 1 is the vendored macro, 2 the flag and the record, 3 the descriptors and the model line; disjoint files |
| 2 | 4 | the scan reads the stores 1 keeps, and the limit 2 puts in `IndexConfig` |
| 3 | 5, 6 | 5 wires 3's descriptors to 4's counts; 6 documents what 2-5 do; disjoint files |
| 4 | 7 | acceptance: `check-all`, every measurement against Phase 0 |

The macro fix (1) goes first and alone in its commit, because it is the one change that alters
what a timed-out index holds; its regression delta has one cause. The flag (2) and the
descriptors and model line (3) are additive and need nothing from 1. The scan (4) changes no
output by itself: it fills stats and `profile.json` only on a stopped run. Only 5 adds
notifications, so a change in `notifications.sarif` or a query's SARIF points at 5.

Shared files: `ctadl-index/src/index_engine/mod.rs` is edited by 2 (`IndexConfig`,
`EngineInput::new`) and 4 (the scan, `IndexStats`, `force_partial`), in different waves.
`ctadl-ascent/src/cli/mod.rs` is edited by 2 (`IndexOptions`, the `IndexConfig` and
`EngineRecord` literals) and 5 (`push_timeout_notes`, `IndexOptions::force_partial`), in
different waves. `ctadl-index/src/index_engine/cond_trie.rs` gets a test in 1 and code in 4.

Test commands used throughout (under `direnv exec .`):

    cargo test -p <crate> <filter>          # each phase's targeted tests
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression                  # the nightly cases, then diff-index vs SQL
    nix run .#check-all                     # fmt, clippy, workspace, regression, readers, lsm props, verus

**Comparing indexes.** Every comparison of two indexes uses `ctadl diff-index` (never a script
or DuckDB): `ctadl diff-index <A> <B>` on two index directories, or on two projects of one
store. It compares the parquet tables only; `notifications.sarif` is compared with `cmp`, and a
query's SARIF with `ctadl diff-query`. Two kinds of comparison recur:

- **Fixpoint identity.** On the fixpoint inputs below, the index of this phase and of Phase 0
  must be `IDENTICAL`, engine by engine (`-j 1`, `-j 8`, `--lsm`), and within one build the
  three engines must be `IDENTICAL` to each other.
- **Timed-out counts.** On the timed-out input below, each engine's run is stopped at 60 s.
  Where it stops differs by engine and by run, so these indexes are not expected to be
  identical: record `ctadl diff-index`'s per-table row counts between the three engines and
  against the same engine in Phase 0 (or the phase before), and the `locals` rows per function
  where the phase reports them.

**Inputs.** Both come from the `native-locals-access-path-blowup` work in the orchestrator,
whose store already holds the import (Pcode, `bin`, IR `ir-program.bitcode` 33.8 MB, so the 100x
budget is 3.38 GB):

- *Timed out:* firmware `sqlite3` `8853609b`, indexed with the `cmdi-firmware` models, stopped
  at 60 s (`CTADL_INDEX_TIMEOUT_SECS=60` before Phase 2, `--index-timeout 60` after).
- *Fixpoint:* the same with a model file holding `skip_analysis("FUN_004a64a4");` (reaches its
  fixpoint in about 16 s at about 1 GiB), plus a Lua and a C program from `nightly/tests`
  through `ctadl go`.

Index each engine as its own project of one store copy per build (`ctadl index sq-j1 bin -j 1`,
`sq-j8 bin -j 8`, `sq-lsm bin --lsm`), so `ctadl diff-index sq-j1 sq-lsm` compares engines and
`ctadl diff-index <phase0 store>/.../sq-j1/index <this store>/.../sq-j1/index` compares builds.

**Measuring.** Run each index under the `memory-guard` skill's `memguard.sh` (cap 16 GiB),
measure peak physical footprint with the `measure-process-memory` skill, time every run at
least twice and report the spread. Report every peak against the 100x budget: IR bytes, budget,
peak, peak / budget, flagged when over. Keep all output (indexes, logs, `profile.json`,
`notifications.sarif`, SARIF) outside the repo, under the worktree's `$TMPDIR` volume.

**`check-all`.** Each phase's gate is its targeted tests, `clippy` and `cargo test
--workspace`. Each implementation ticket (one per wave, or per phase as filed) runs
`nix run .#check-all` on its branch and on its base before it reports done, as the
orchestrator's brief requires, and Phase 7 runs it on the finished branch.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record, on the unchanged tree (`origin/main` at the branch's base), what later phases
compare against. No commit; outputs only.

**Steps.**
- Build `ctadl` release.
- Fixpoint inputs: index with `-j 1`, `-j 8` and `--lsm`. Keep the index directories, each
  `profile.json` and `notifications.sarif`, and a query SARIF of each (`ctadl query` with the
  models used to index). Check `ctadl diff-index` says `IDENTICAL` across the three engines.
- Timed-out input: index with `-j 1`, `-j 8` and `--lsm` under `CTADL_INDEX_TIMEOUT_SECS=60`,
  twice each. Keep the same files. Record, from `profile.json`, `reached_fixpoint`,
  `fixpoint_secs` and `relations`' counts, and from `ctadl diff-index` between the engines
  each table's row counts. Expect `locals` and `assign_like` at 0 and the `assign` table empty or nearly
  so, while `summary` and `paths` hold rows (spec C7); say so in the report.
- Time and peak memory of every run, against the 100x budget.

**Gate.** The report lists every number above; `cargo test --workspace` passes on the base.

## Phase 1: keep the running SCC's stores on a timeout (R5, D2, C7)

Depends on: Phase 0.

**What.** Vendor `ascent_macro` 0.8.0 into the repo with only the timeout fix, so a timed-out
run keeps what its running SCC derived. A run that reaches its fixpoint behaves exactly as
before: with `Duration::MAX` the new checks never fire. Changes what a timed-out index holds.

**Files.**
- `vendor/ascent_macro/` (new) — ascent_macro 0.8.0 from the cargo registry, with the hunks of
  the skill's patch that carry the fix and nothing else: the `__timed_out` flag and
  `__timeout_reached!` in `run_timeout` (registry `ascent_codegen.rs:196-210`), the
  `__check_break_conditions!` that shifts the last delta into total and breaks in a looping SCC
  (`:615`), `__after_scc!` after each SCC's block (`:83-85`), and no-op definitions of both in `run` and
  `ascent_run` (`:184-190`, `:215-219`). Each hunk marked `// ctadl patch:`. Leave out the
  instrumentation (rule counts, index sizes, `CTADL_ASCENT_TRACE`). Add a short
  `vendor/ascent_macro/CTADL.md`, or a header comment in `ascent_codegen.rs`, saying what
  differs from upstream and why, and keep the crate's license file.
- `Cargo.toml` — `[patch.crates-io] ascent_macro = { path = "vendor/ascent_macro" }`.
- `Cargo.lock` — the patched source.

The comment on the timeout in `EngineInput::new` (`ctadl-index/src/index_engine/mod.rs:2631-2637`)
is Phase 2's to rewrite, since Phase 2 owns that function in wave 1.

**Tests.**
- *Extends* the store test module of `ctadl-index/src/index_engine/cond_trie.rs`, which
  already defines small ascent programs over the `locals` store (`StoreLocals` and friends,
  `:1484-1548`, used by `the_store_reaches_the_lattice_fixpoint`, `:1657`): give one of them
  `#![generate_run_timeout]` and add a test that `run_timeout(Duration::ZERO)` returns `false`
  and leaves the looping SCC's relation non-empty and a subset of what `run()` derives. It
  fails on stock ascent (the relation is empty) and passes with the fix. New test function,
  since no test calls `run_timeout` today; it lives beside the programs it reuses.
- Existing, still passing: `cargo test --workspace` (every engine-equivalence test in
  `ctadl-ascent/src/index_engine_tests.rs` runs `run_timeout(MAX)`).

**Regression and measurement.**
- Fixpoint identity: `ctadl diff-index` against Phase 0, per engine, `IDENTICAL`; across
  engines, `IDENTICAL`. `notifications.sarif` `cmp`-equal to Phase 0's. `cargo xtask
  regression` pass counts as on the base.
- Timed-out counts: per engine, the tables are no longer empty; `profile.json` now counts
  `locals` (expect about 78M rows at 60 s, as the instrumented build measured). Report
  `ctadl diff-index`'s per-table counts against Phase 0 (`DIFFERENT`, expected: Phase 0's
  are empty) and between the engines.
- Time and peak memory of the timed-out runs against Phase 0's and the 100x budget. The
  extraction and save after the stop now drain real stores (`take_assign_like`,
  `mod.rs:3088`, and `IndexResult::try_save`), so the run's tail costs what a completed run of that size costs (an O(rows) drain, an
  O(rows log rows) sort, the parquet write) and memory no longer falls at the stop. Under
  `--lsm` the jump is largest: the `assign_like` and `call_target_assign_like` output `Vec`s
  are read out of budgeted on-disk stores into unbudgeted memory while the stores stay alive
  (`lsm_cond.rs:97-110`, `mod.rs:2849-2860`). Report the time from the stop warning to the end
  of the run, and the peak, per engine. A peak more than 25% over Phase
  0's is `needs-decision`.

**Gate.** `cargo test -p ctadl-index cond_trie`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`, and the two comparisons above.

## Phase 2: the `--index-timeout` flag and the index record (R1-R3, D1)

Depends on: Phase 0.

**What.** `ctadl index` and `ctadl go` take `--index-timeout <SECS>`; the environment variable
stays as the fallback; the index record states the limit and whether the fixpoint was reached.
Changes no table and no notification; `index_config.json` gains two fields.

**Files.**
- `ctadl-ascent/src/main.rs:484` (`IndexArgs`) and `:718` (`GoArgs`, which does not flatten
  `IndexArgs`) — `index_timeout: Option<u64>`, `--index-timeout <SECS>`, help text naming
  `CTADL_INDEX_TIMEOUT_SECS` as the fallback and that the run can overshoot the limit. Add
  it to the `IndexArgs` literal `go` builds (`:894-914`) and to the `cli::IndexOptions`
  literal in `index_artifacts_to_store` (`:1218-1233`).
- `ctadl-ascent/src/cli/mod.rs:71-97` (`IndexOptions`, its `Default` at `:99`, and the
  exhaustive destructure at `:394-406`) — `index_timeout: Option<Duration>`; into the
  `IndexConfig` literal at `:780-788`.
- `ctadl-index/src/index_engine/mod.rs:362-395` — `IndexConfig` gains
  `index_timeout: Option<std::time::Duration>`, default `None`. `IndexConfig` is a relation
  column (`relation config(IndexConfig)`, `:1618`), so the field must be `Ord` and `Hash`;
  `Duration` is.
- `ctadl-index/src/index_engine/dump.rs:189-200` — the exhaustive destructure gains
  `index_timeout: _` (the dump keeps only result-changing settings).
- `ctadl-index/src/index_engine/mod.rs:2631-2642` (`EngineInput::new`) — the limit is
  `config.index_timeout`, else `CTADL_INDEX_TIMEOUT_SECS`, else `Duration::MAX`. Rewrite the
  comment (`:2631-2637`): the flag or the variable sets the limit, and a stopped run keeps
  what it derived (Phase 1's fix).
- `ctadl-index/src/index_engine/profile.rs:1-5, :25` — doc comments name the flag beside the
  variable.
- `ctadl-import/src/project.rs:234-247` (`EngineRecord`) — `timeout_secs: Option<u64>` and
  `reached_fixpoint: bool`, both `#[serde(default)]`, `reached_fixpoint` defaulting to `true`
  (a record written before this change is of a run that reached its fixpoint). Without the
  defaults an older `index_config.json` stops parsing and `index_config()` (`:985-989`)
  returns `None`. No `INDEX_FORMAT_VERSION` bump: additive fields do not bump it, as the doc on
  `import_hashes` says (`:223-224`).
- `ctadl-ascent/src/cli/mod.rs:858-863` — fill both from `result.stats.profile`
  (`reached_fixpoint`, `timeout_secs`; `profile.rs:24-27`).

**Tests.**
- *Extends* `index_jobs_default_to_four` (`ctadl-ascent/src/main.rs:1555`), the parse test of
  `index` and `go`'s index options: `--index-timeout 30` parses on both, absent is `None`.
- *Extends* `an_index_config_without_import_hashes_loads` (`ctadl-import/src/project.rs:1300`):
  a JSON `engine` record without the two new fields loads with `timeout_secs: None` and
  `reached_fixpoint: true`.
- *New*, `ctadl-ascent/tests/integration/cli.rs`: `index_timeout_flag_and_variable`. Builds a
  small project with `crate::common::indexed_project` (`common.rs:46`), then runs the binary
  (`CARGO_BIN_EXE_ctadl`, as `run_diff_index` does at `cli.rs:1479`) as child processes:
  `--index-timeout 0` records `timeout_secs: 0, reached_fixpoint: false`;
  `CTADL_INDEX_TIMEOUT_SECS=0` with no flag records the same; the variable at 0 with
  `--index-timeout 100000` records `100000, true` (the flag wins); neither records `None,
  true`. New because no test runs `ctadl index` through the binary, and the variable must be
  set on a child process, not on the shared test process.

**Regression and measurement.**
- Fixpoint identity: `ctadl diff-index` against Phase 0, per engine and across engines,
  `IDENTICAL`; `notifications.sarif` `cmp`-equal.
- Timed-out counts: `--index-timeout 60` and `CTADL_INDEX_TIMEOUT_SECS=60` give the same
  record and the same `profile.json` `timeout_secs`; per-table counts from `ctadl diff-index`
  between the two runs reported (they stop at different moments, so not identical).

**Gate.** `cargo test -p ctadl-ascent index_jobs_default_to_four`, `cargo test -p ctadl-import`,
`cargo test -p ctadl-ascent --test integration index_timeout_flag_and_variable`,
`cargo clippy --workspace -- -Dwarnings`, `cargo test --workspace`.

## Phase 3: the descriptors and the model line (R9, R17, D3)

Depends on: Phase 0.

**What.** Additive: the two descriptors and the function that writes the model line, with no
caller yet. Changes no output.

**Files.**
- `ctadl-import/src/notifications.rs`, after `INVOKE_CUSTOM_WITHOUT_TARGET` (`:224-235`) —
  `INDEX_TIMED_OUT` (`CTADL0114.index-timed-out`, "Index stopped before its fixpoint") and
  `HEAVY_FUNCTION` (`CTADL0115.heavy-function`, "Function dominates the index"), each with one
  `DEFAULT_MESSAGE` template, worded as D3 gives them, and a doc comment saying when each is
  pushed. Follows the module's convention (`:10-13`): one fact per notification, counts in
  `properties`.
- `ctadl-ascent/src/models/portcullis/migrate.rs:1658` — beside `quote`, `pub fn
  skip_analysis_line(full_name: &str) -> String` returning
  `format!("skip_analysis({});", quote(full_name))`. It lives here because `quote` does and
  `ctadl-index` and `ctadl-import` cannot depend on `ctadl-ascent`.

**Tests.**
- *Extends* `mode_heads_mark_their_functions` (`ctadl-ascent/tests/portcullis.rs:1861`), which
  already checks what `skip_analysis` marks: for the names `FUN_004a64a4`,
  `<EXTERNAL>::system@00101008`, `Lc/App;->handle()V`, `a"b` and `a\b`, parse
  `skip_analysis_line(name)` with its `run` helper (`:170`) and assert `m.skip_analysis` holds
  exactly that name. A literal head is matched by its exact string (`emit.rs:601-624`), so no
  program needs to declare the function.
- *Extends* the notifications unit tests (`mod tests`, `ctadl-import/src/notifications.rs:503`): each
  new descriptor renders its template with all its arguments (no `{n}` left).

**Gate.** `cargo test -p ctadl-import notifications`, `cargo test -p ctadl-ascent --test
portcullis mode_heads`, `cargo clippy --workspace -- -Dwarnings`, `cargo test --workspace`.

## Phase 4: the heavy-function scan (R7, R11, R13-R16, D2, C8)

Depends on: Phases 1 and 2.

**What.** After a run that did not reach its fixpoint, count each function's `locals` rows,
select the heavy ones, and put them in `IndexStats` and `profile.json`. A run that reaches its
fixpoint scans nothing and its outputs do not change. Adds the hidden `force_partial` option
(R16, D2).

**Files.**
- `ctadl-index/src/index_engine/cond_trie.rs:71-138` (`AlwaysSet`) — a defaulted
  `group_lens(&self) -> impl Iterator<Item = (&K1, usize)>` that counts each group of
  `groups()` (`:124`). `CondTrie` (`:152-163`) gains `rows_by_k1(&self, f: impl FnMut(&K1,
  usize))`: the `Always` group lengths, then for the conditional map `self.cond` each
  `(k1, _)`'s `leaves.values().map(Map::len).sum()`.
- `ctadl-index/src/index_engine/locals_trie.rs:1004` (`AlwaysSet for LocalsIndCommon`) —
  override `group_lens` with `fwd.iter()` and `PathGroup::len()`, which is O(1)
  (`path_group.rs:100-107`), the loop `heap_report` already runs (`:284-318`).
- `ctadl-index/src/index_engine/c_cond_trie.rs:59-130` (`CAlwaysSet`, a separate trait) and
  `:162-172` (`CCondTrie`) — the same default and method; conditional rows through
  `CMap::for_each` (`c_locals_trie.rs:187-192`).
- `ctadl-index/src/index_engine/c_locals_trie.rs:1224` (`CAlwaysSet for CLocalsIndCommon`) —
  override over `fwd` (`:293-306`), matching `CMap::Frozen` and `CMap::Unfrozen` as
  `heap_report` does (`:476-479`). The override is required, not an optimization: the default
  goes through `groups()`, which calls `fwd.frozen()` (`:1301-1306`) and panics on an
  unfrozen map (`:145-150`), and the map's state at the stop depends on which SCC stopped.
  Count conditional rows with `CMap::for_each`, never `map_entries` or `rows()`
  (`c_cond_trie.rs:151-159`, `:411-423`), which build a `Vec` per entry.
- `ctadl-index/src/index_engine/lsm_cond.rs:31-94`, `:112-192` (`LsmStore` impls) — keep the
  default (one pass over `prefix_groups`). The function is word 1 of the key, not word 0
  (`lsm/src/ascent_provider.rs:963-1030`), so keys are not ordered by function; the pass sums
  into the per-function table regardless of order. `LsmStore::scan` does not read the
  parallel `pending` writes (`ascent_provider.rs:1224-1229`; `freeze` drains them, `:1287`):
  check the stopped store has none, or freeze it before counting, and assert the total
  (below).
- `ctadl-index/src/index_engine/mod.rs:1102-1119` (`CondStores`) and the `cond_stores!` impl
  (`:1133-1227`) — `locals_rows_by_function(&self) -> FunctionRows`, where `FunctionRows` holds
  a `Vec<usize>` indexed by function id, sized from the `IdMap`'s function count (ids are
  dense, handed out in order by `IdMap::get_or_add_function`, `facts.rs:2149-2159`;
  `num_functions`, `:2448-2454`, counts only functions with formals or external, so it cannot
  size the table), and the rows of `GLOBAL_FRAME` (`facts.rs:972`, id `(1 << 28) - 1`) apart, since indexing the table by it would grow it to about 2 GiB. Its total, global
  frame included, equals `cond_sizes().locals.0`; `debug_assert` it.
- `ctadl-index/src/index_engine/mod.rs` — a pure `heavy_functions(rows: &FunctionRows, min_rows:
  usize) -> Vec<(FunctionId, usize)>`: share = rows / total (global frame in the total), heavy
  at share >= 25% and rows >= `min_rows` (1,000,000 unless `force_partial` gives one), never
  the global frame, at most 5, by rows descending then id ascending. Also the top share, for
  R10. With no `locals` rows (a run stopped before the SCC that fills them) it reports no
  heavy function and no top share, and never divides by zero.
- `ctadl-index/src/index_engine/mod.rs:579-604` (`IndexStats`) — `heavy_functions:
  Vec<HeavyFunction>` (`HeavyFunction { function, name, rows }`), `locals_total: usize` and
  `top_share_percent: Option<u32>`, filled only on a stopped run; `IndexStats::default()` at
  `:751` needs nothing more.
- `ctadl-index/src/index_engine/mod.rs:362-395` (`IndexConfig`) — `#[doc(hidden)] pub
  force_partial: Option<usize>`, default `None`; `dump.rs:189-200` destructures it as `_`.
- `run_engine!` (`mod.rs:2882-3146`) — `let reached_fixpoint = prog.run_timeout(..) &&
  config.force_partial.is_none();` (read the option before the config moves into `prog.config` at
  `:2945`); the stop warning at `:2973-2980` says when it was forced. Then, only when
  `!reached_fixpoint`, after the census and before `take_assign_like` (between `:3037` and
  `:3088`): `locals_rows_by_function`, `heavy_functions`, names from `func_name(id_map, f)`
  (`:763`), the scan's wall time logged at `info`. Into `IndexStats` (`:3103-3124`) and the
  profile.
- `ctadl-index/src/index_engine/profile.rs:23-41` (`IndexProfile`) — `heavy_functions:
  Vec<HeavyFunctionProfile>` (name, rows, share percent) with
  `#[serde(skip_serializing_if = "Vec::is_empty")]`, so a fixpoint run's `profile.json` keeps
  its keys.

**Tests.**
- *New* unit test in `mod.rs`'s test module (`:3149`): `heavy_functions` on hand-made counts:
  25% and 1M exactly is heavy, just under either is not; the global frame at 90% is not
  reported and still counts in the total; six heavy candidates report five; ties order by id;
  no heavy function gives the top share; no rows at all gives neither. New because the selection is a new pure function
  with no neighbour.
- *Extends* the shared helper `assert_same_index` (`ctadl-ascent/src/index_engine_tests.rs:229`):
  compare `heavy_functions`, `locals_total` and `top_share_percent`. *Extends*
  `parallel_engine_matches_serial` (`:75`) and `lsm_storage_matches_memory` (`:109`, which
  loops threads 1, 2, 4 and three memtable and budget settings, so many runs and merges) to
  run both sides with `force_partial: Some(1)`: every engine then scans the same fixpoint
  state and must report the same functions and counts (R15), and `locals_total` equals
  `final_locals + hybrid_context_locals`.
- *Extends* `fixpoint_interns_nothing` (`:508`), which loops all five engine configurations and
  asserts `reached_fixpoint`: also assert `heavy_functions` is empty without `force_partial`.
- *Extends* `memory_reports_each_interner` (`profile.rs:207`), which serializes a profile:
  `heavy_functions` absent when empty, present with name, rows and share otherwise.
- *Extends* the Phase 1 timeout test in `cond_trie.rs`: on the stopped store,
  `rows_by_k1`'s total equals `len()`, and `group_lens` equals the default count.

**Regression and measurement.**
- Fixpoint identity: `ctadl diff-index` against Phase 0 and across engines, `IDENTICAL`;
  `notifications.sarif` `cmp`-equal; `profile.json` has no `heavy_functions` key.
- Timed-out counts, `--index-timeout 60`, `-j 1`, `-j 8`, `--lsm`, twice each:
  `profile.json`'s `heavy_functions` per engine (expect `FUN_004a64a4` alone, about 91% of
  about 78M rows); `ctadl diff-index`'s per-table counts between the engines and against
  Phase 1. The scan's logged time: under 5% of `fixpoint_secs` in memory (R14); under `--lsm`
  report it, and if it is over a minute, say so in the report (the run-file count is then a
  follow-up, not this phase).
- Peak memory against Phase 1's timed-out runs (the scan adds O(functions)) and the 100x
  budget.

**Gate.** `cargo test -p ctadl-index`, `cargo test -p ctadl-ascent index_engine_tests`,
`cargo clippy --workspace -- -Dwarnings`, `cargo test --workspace`.

## Phase 5: the notifications on a stopped run (R6, R8-R10, R12, R16)

Depends on: Phases 3 and 4.

**What.** `cli::index` pushes `CTADL0114` on a stopped run and one `CTADL0115` per heavy
function. Changes `notifications.sarif` and every query's SARIF for a timed-out index only.

**Files.**
- `ctadl-ascent/src/cli/mod.rs` — `push_timeout_notes(&mut notes, &result.stats)`, called
  right after `push_zero_assignment_notes` (`:800-807`), beside it (`:283`). When
  `!stats.profile.reached_fixpoint`: one `INDEX_TIMED_OUT`, level `Warning`, arguments the
  limit and the fixpoint seconds, properties `timeoutSecs` and, with no heavy function,
  `topSharePercent` (0 when `locals` is empty). Then per heavy function, in order, one
  `HEAVY_FUNCTION`, level `Note`, arguments as D3's template orders them, properties
  `function`, `relation` (`"locals"`), `rows`, `totalRows`, `sharePercent` (integer, rounded
  down), `model` (`skip_analysis_line(name)`). Under `force_partial` there is no limit:
  `timeoutSecs` is 0.
- `ctadl-ascent/src/cli/mod.rs:71-97`, `:394-406`, `:780-788` — `IndexOptions` gains
  `#[doc(hidden)] force_partial: Option<usize>`, passed into `IndexConfig`.

**Tests.**
- *New*, `ctadl-ascent/tests/integration/jni_summary.rs`, beside
  `zero_assignment_calls_are_reported` (`:295`), whose inline-Lua helper `import_lua` (`:11`)
  it reuses: `heavy_function_is_reported_and_its_model_line_skips_it`. A Lua program where one
  function holds most `locals` rows (many locals and fields, others one-liners), indexed with
  `IndexOptions { force_partial: Some(1), .. }`. Asserts: `notifications.sarif` holds one
  `CTADL0114` (warning, `timeoutSecs`) and one `CTADL0115` naming that function with its
  `model` property; the index record says `reached_fixpoint: false`; `ctadl query`'s SARIF
  carries both (as `zero_assignment_calls_are_reported` checks, `:320-341`). Then writes the
  `model` value to a file, indexes again with it and without `force_partial`: the fixpoint is
  reached and neither descriptor appears. New because no test makes a timed-out index; it
  shares the file and helper of the closest one.
- *Extends* `index_timeout_flag_and_variable` (Phase 2): the `--index-timeout 0` and the
  variable runs hold one `CTADL0114` with `timeoutSecs: 0` and `topSharePercent`, no
  `CTADL0115` (the 1M floor); the runs that reach the fixpoint hold neither.

**Regression and measurement.**
- Fixpoint identity (R12): `ctadl diff-index` against Phase 0 and across engines,
  `IDENTICAL`; `notifications.sarif` `cmp`-equal to Phase 0's; the query SARIF `IDENTICAL`
  under `ctadl diff-query --strict` and equal under `cmp` after dropping its timestamps.
  `cargo xtask regression` pass counts as on the base.
- Timed-out counts, `--index-timeout 60`, each engine: `notifications.sarif` holds `CTADL0114`
  and one `CTADL0115` for `FUN_004a64a4`, whose `model` is `skip_analysis("FUN_004a64a4");`.
  Index again with that line added to a model file: the fixpoint is reached (about 16 s, about
  1 GiB; time and peak against the 100x budget), no `CTADL0114` or `CTADL0115`, and
  `ctadl diff-index` against Phase 0's fixpoint input (the same line) is `IDENTICAL`.
- `ctadl diff-query` between a query SARIF on the timed-out index and Phase 1's: only the two
  notifications differ.

**Gate.** `cargo test -p ctadl-ascent --test integration -- heavy_function
index_timeout_flag_and_variable zero_assignment`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`.

## Phase 6: documentation (R4, D4)

Depends on: Phase 2 (the flag), and the texts of Phases 3-5.

**What.** Docs only; written from the spec and the phases' texts, checked against Phase 5's
output before the wave closes. No spec or plan numbers in the docs.

**Files.**
- `docs/debugging.md` — a section on time-limited indexing, beside *Comparing two index runs*
  (`:191`): `--index-timeout` and `CTADL_INDEX_TIMEOUT_SECS` (the flag wins), that the limit
  is checked between iterations so a run overshoots it, and that the SCCs after the stopped
  one never run; what a timed-out index holds (the derived rows so far, saved and queryable,
  marked in its record and by `CTADL0114`); `CTADL0115`, its properties and the model line,
  and that skipping a function drops every flow through its body and its calls unless a
  `propagation` model keeps them; `profile.json`'s `reached_fixpoint`, `timeout_secs` and
  `heavy_functions`; and, beside the notes on non-determinism (`:130-190`), that two timed-out
  indexes of one project differ in where they stopped, so `ctadl diff-index` and
  `ctadl diff-query` report differences there.
- `docs/spec.md:115-117` (N3) or §4.5 (`:245-264`, the `CTADL0xxx` sentence at `:260-261`) —
  a timed-out index says so in its notifications; `:122-123` (N5) — its record holds the
  limit and whether it reached its fixpoint.

**Tests.** None (docs).

**Gate.** `cargo test --workspace` (doc tests); the commands the docs show run as written on
the Phase 5 build.

## Phase 7: acceptance (no code change)

Depends on: Phases 5 and 6.

**What.** Prove the whole spec on the finished branch against Phase 0.

**Steps.**
- `nix run .#check-all` on the branch and on its base: fmt, clippy, workspace tests, `cargo
  xtask regression` (with its diff-index vs SQL check), readers, LSM properties, Verus. Same
  pass counts but the new tests.
- Fixpoint identity on every fixpoint input and engine: `ctadl diff-index` against Phase 0
  `IDENTICAL`, across engines `IDENTICAL`; `notifications.sarif` `cmp`-equal; query SARIF
  `IDENTICAL` under `ctadl diff-query --strict`.
- Timed-out counts at 60 s, `-j 1`, `-j 8`, `--lsm`, twice each: the heavy functions and their
  shares per engine, `ctadl diff-index` per-table counts between engines and against Phase 0,
  scan time against R14's 5%, `--lsm` scan time, the rerun with the model line reaching its
  fixpoint.
- Time and peak memory of every run against Phase 0's and the 100x budget, every run over it
  flagged.
- Greps: no `R[0-9]`, `D[0-9]` or `C[0-9]` citation of the spec or plan in code or docs; no
  `CTADL_INDEX_TIMEOUT_SECS` reader but `EngineInput::new`.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `vendor/ascent_macro/**` | ascent_macro 0.8.0 with the timeout fix | 1 |
| `Cargo.toml`, `Cargo.lock` | `[patch.crates-io]` for it | 1 |
| `ctadl-index/src/index_engine/cond_trie.rs` | timeout test (1); `group_lens`, `rows_by_k1` (4) | 1, 4 |
| `ctadl-ascent/src/main.rs` | `--index-timeout` on index and go | 2 |
| `ctadl-ascent/src/cli/mod.rs` | `IndexOptions`, record fields (2); `push_timeout_notes`, `force_partial` (5) | 2, 5 |
| `ctadl-index/src/index_engine/mod.rs` | `IndexConfig.index_timeout`, `EngineInput::new` and its comment (2); scan, stats, `force_partial` (4) | 2, 4 |
| `ctadl-index/src/index_engine/dump.rs` | destructure the new config fields | 2, 4 |
| `ctadl-index/src/index_engine/profile.rs` | docs (2); `heavy_functions` (4) | 2, 4 |
| `ctadl-import/src/project.rs` | `EngineRecord` fields | 2 |
| `ctadl-import/src/notifications.rs` | `CTADL0114`, `CTADL0115` | 3 |
| `ctadl-ascent/src/models/portcullis/migrate.rs` | `skip_analysis_line` | 3 |
| `ctadl-index/src/index_engine/{locals_trie,c_cond_trie,c_locals_trie,lsm_cond}.rs` | per-function counts | 4 |
| `ctadl-ascent/src/index_engine_tests.rs` | engine equivalence of the counts | 4 |
| `ctadl-ascent/tests/integration/cli.rs` | `index_timeout_flag_and_variable` | 2, 5 |
| `ctadl-ascent/tests/integration/jni_summary.rs` | heavy-function end-to-end test | 5 |
| `ctadl-ascent/tests/portcullis.rs` | model line round trip | 3 |
| `docs/debugging.md`, `docs/spec.md` | timed-out indexes | 6 |

Not touched: the `lsm` crate (the scan reads the store through `AlwaysSet`; the run-file
count is a follow-up only if the `--lsm` scan takes over a minute);
`ctadl-ascent/src/query_engine/formatter.rs` (it already copies index notifications,
`:822-828`); `ctadl-index-diff` (it compares tables, not notifications); `docs/limitations.md`
(its register lists approximations of the analysis, not a run cut short);
`INDEX_FORMAT_VERSION`.

## Acceptance

Phase 7, with these thresholds: fixpoint indexes, `notifications.sarif` and query SARIF
unchanged against Phase 0 on every engine (R12); a timed-out sqlite3 `8853609b` run reports
`FUN_004a64a4` with its model line on every engine, and the rerun with that line reaches its
fixpoint with neither notification (R7-R9, R16); the scan under 5% of the fixpoint's time in
memory, and its `--lsm` time reported (R14); `check-all` green.

## Deferred

- Counting `locals` per function by run file under `--lsm` (C5's option (b)), if Phase 4 or 7
  measures the scan over a minute.
- Refusing a partial index in `ctadl query` without an explicit flag (C2).
- Sending the Phase 1 fix upstream to ascent, so the vendored copy can go.
