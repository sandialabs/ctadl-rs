# Memory-limit stop for the index fixpoint: implementation plan - DO-NOT-MERGE

Source: `intent.md`, `spec.md` (approved at e76b6a9a8; review-3's two corrections folded in at
73efda2a1). This plans R1-R18 and D1-D6 of the spec, which wins where the two disagree. Each phase builds, passes the gate named in it, and is
one commit. Code, help text, docs and commit messages never cite the spec's or this plan's
numbers (R*, D*, C*, P*, phase numbers). Citations are to `origin/main` at ae50953b3.

## Corrections to the spec

None open. Planning found two; the user decided both in review-3, and both are now in the spec:

- P1. **R18 under `--lsm` at 4G may never stop for memory** (spec R18, C7). Under `--lsm` the
  large relations live in memory-mapped run files, which the footprint leaves out
  (`footprint_bytes`, `ctadl-index/src/index_engine/mod.rs:1509-1518`). The heavy-function
  acceptance measured `--lsm` at a 0.49-0.61 GiB peak after 60 s, against 5.2-7.7 GiB in
  memory, and nobody has measured how the `--lsm` footprint grows after that. Decided (1a):
  Phase 0 records the `--lsm` footprint over a 600 s run (`--index-timeout 600`); Phase 6's
  `--lsm` leg uses the footprint that run reached at about 300 s as its
  `--index-memory-limit`, with `--index-timeout 1200` as a backstop, and its report says which
  limit stopped it.
- P2. **`ctadl go` imports before it would refuse the flag** (spec R6, D2, C8). `ctadl go`
  imports every artifact (`ctadl-ascent/src/main.rs:895-910`) and only then reaches
  `cli::index` (`ctadl-ascent/src/cli/mod.rs:465`) through `index_artifacts_to_store`
  (`main.rs:913`). Decided (2a): Phase 4 runs the same check at the top of `Command::Go`
  (`main.rs:869`), before the import loop, and keeps it in `cli::index` for `ctadl index` and
  library callers.

## Order

| Wave | Phases | Why |
| --- | --- | --- |
| 0 | 0 | baseline on the unchanged tree: indexes, notifications, time, memory, the `--lsm` footprint curve |
| 1 | 1, 2 | 1 is `run_until` in the vendored macro, 2 the pure stop policy and platform check; disjoint files |
| 2 | 3 | wires 2's policy into the engine through 1's `run_until`; config and profile fields |
| 3 | 4, 5 | 4 is the flag, the refusal, the record and the notification; 5 the docs; disjoint files |
| 4 | 6 | acceptance: `check-all`, every measurement against Phase 0 |

`run_until` (1) goes first and alone, because it is the only change to generated code; it must
change nothing, and a regression then has one cause. The stop policy (2) is new code with no
caller, tested on hand-made readings. Phase 3 is the one change to the fixpoint's loop; without
a memory limit it must change nothing, and no CLI flag reaches it yet, so its output deltas
can only come from its own wiring. Phase 4 is the only phase that changes what a user sees (a
flag, record fields, a notification message), so a change in `index_config.json` or
`notifications.sarif` points at it. Docs (5) are written from the spec and the phases' texts,
and checked against Phase 4's build before wave 3 closes.

Shared files: `ctadl-index/src/index_engine/mod.rs` gets one `pub mod stop;` line in 2 and the
wiring in 3 (different waves). `ctadl-ascent/src/cli/mod.rs` gets one line in 3 (the new
`IndexConfig` field in the literal at `:863-873`, set to `None` so the workspace builds) and the
rest in 4 (different waves). `ctadl-ascent/src/main.rs` is Phase 4's alone.

Test commands used throughout (under `direnv exec .`):

    cargo test -p <crate> <filter>          # each phase's targeted tests
    cargo clippy --workspace -- -Dwarnings
    cargo test --workspace
    cargo xtask regression                  # the nightly cases, then diff-index vs SQL
    nix run .#check-all                     # fmt, clippy, workspace, regression, readers, lsm props, verus

**Comparing indexes.** Every comparison of two indexes uses `ctadl diff-index` (never a script
or DuckDB): `ctadl diff-index <A> <B>` on two index directories, or on two projects of one
store. It compares the parquet tables only. A query's SARIF is compared with `ctadl diff-query
--strict`. `notifications.sarif` is compared with `cmp` after dropping what records the
invocation (timestamps, command line, the build's file locations); a raw `cmp` never matches.
Three kinds of comparison recur:

- **Fixpoint identity.** On the fixpoint inputs below, this phase's index and Phase 0's must be
  `IDENTICAL`, engine by engine (`-j 1`, `-j 8`, `--lsm`), and within one build the three
  engines must be `IDENTICAL` to each other.
- **Limit never reached** (from Phase 4, when the flag exists). The same input and engine with
  `--index-memory-limit 1T` and without the flag, on one build: `ctadl diff-index`
  `IDENTICAL`, notifications equal as above, query SARIF `IDENTICAL`; the record and
  `profile.json` differ only by the limit.
- **Stopped counts.** A stopped run's tables depend on where it stopped, so they are not
  expected to be identical: record `ctadl diff-index`'s per-table row counts between the
  engines and against the same engine in Phase 0 (or the phase before).

**Inputs.** The firmware sqlite3 `8853609b` (Pcode, import `bin`) and the `cmdi-firmware`
models, as the heavy-function work used them; its import store is in that work's acceptance
outputs. Its IR (`ir-program.bitcode`) is 30,949,307 B, so the 100x budget is 3.09 GB
(2.88 GiB); re-read the size whenever the import is redone.

- *Fixpoint:* sqlite3 with a model file holding `skip_analysis("FUN_004a64a4");` (fixpoint in
  about 10-15 s at about 1 GiB), plus a Lua and a C program from `nightly/tests` through
  `ctadl go`.
- *Timed out:* sqlite3 with `--index-timeout 60`.
- *Memory stop (from Phase 4):* sqlite3 with `--index-memory-limit 4G` in memory (`-j 1`,
  `-j 8`); under `--lsm` (Phase 6 only), with `--index-memory-limit` set to the footprint
  Phase 0's `--lsm` run reached at about 300 s and `--index-timeout 1200` as a backstop.

Index each engine as its own project of one store copy per build (`ctadl index sq-j1 bin -j 1`,
`sq-j8 bin -j 8`, `sq-lsm bin --lsm`), so `ctadl diff-index sq-j1 sq-lsm` compares engines and
`ctadl diff-index <phase 0 index dir> <this index dir>` compares builds.

**When the import format moves.** The heavy-function Phase 0 baseline went stale: its import
was format 16, which main refused by acceptance time. So Phase 0 records
`IMPORT_FORMAT_VERSION` and `INDEX_FORMAT_VERSION` (`ctadl-import/src/project.rs:134`, `:191`)
of its tree, keeps its `ctadl` binary, and records the import command (`ctadl --store <store>
import -n bin -j 4 <sqlite3 binary>`) and the binary's source (the operation-mango firmware
set, trendnet `FW_TWG_431BR_v1_1.0.14`, `fs/bin/sqlite3`). A later phase, or the acceptance,
whose tree has a different import format re-imports sqlite3 with its own build, and takes as
its base, in this order: (1) Phase 0's outputs, when the format did not move; (2) the commit
just before this feature's first commit on `main`, built in a base worktree and run on the new
import, when it reads that format (as the heavy-function acceptance did with 425cc084f);
(3) else current `main` with this feature's commits reverted in a detached base worktree. It
says which base it used. Comparisons within one build (engines, limit never reached) need no
base and are always made.

**Measuring.** Run each index under the `memory-guard` skill's `memguard.sh` (cap 16 GiB) and
under the shared measure lock (`/usr/bin/lockf -k <perf-repro>/measure.lock`), measure peak
physical footprint with the `measure-process-memory` skill, and time every run at least twice
and report the spread. Report every peak against the 100x budget: IR bytes, budget, peak,
peak / budget, flagged when over (every 4G memory stop is over: the limit itself is 1.4x the
budget). Keep all output (indexes, logs, `profile.json`, `notifications.sarif`, SARIF) outside
the repo, under the worktree's `$TMPDIR` volume.

**`check-all`.** Each phase's gate is its targeted tests, `clippy` and `cargo test
--workspace`. Each implementation ticket runs `nix run .#check-all` on its branch and on its
base before it reports done, last, under the check-all lock, as the orchestrator's brief
requires; Phase 6 runs it on the finished branch.

## Phase 0: baseline (no code change)

Depends on: nothing.

**What.** Record, on the tree the first implementation ticket branches from (its merge-base
with `origin/main`), what later phases compare against. No commit; outputs only. If that tree
is ae50953b3, the heavy-function acceptance's runs of `main` (fixpoint, timed out at 60 s, and
`go`, every engine, two reps) are this baseline, and only the `--lsm` curve below is new.

**Steps.**
- Build `ctadl` release; keep the binary. Record the commit and both format versions.
- Fixpoint inputs: `-j 1`, `-j 8`, `--lsm`, twice each. Keep the index directories,
  `profile.json`, `notifications.sarif`, `index_config.json`, and a query SARIF of each
  (`ctadl query` with the models used to index). `ctadl diff-index` `IDENTICAL` across the
  three engines and between reps.
- Timed-out input, `--index-timeout 60`: `-j 1`, `-j 8`, `--lsm`, twice each. Keep the same
  files. Record `reached_fixpoint`, `timeout_secs`, `fixpoint_secs`, `peak_footprint_bytes`,
  the `CTADL0114` properties and the `CTADL0115` function and share.
- The `--lsm` footprint curve (P1, spec R18): one sqlite3 `--lsm` run with `--index-timeout
  600`, its footprint sampled every 10 s with the `measure-process-memory` skill. Report the
  footprint at 60, 120, 300 and 600 s, its `peak_footprint_bytes`, and the store's disk use at
  the end. The footprint at about 300 s, rounded down to a `parse_size` value (e.g. `1536M`),
  is the `--index-memory-limit` of Phase 6's `--lsm` leg; state it in the report as that
  limit.
- In memory, the footprint at the stop: from the 60 s runs' `[mem cp]` lines (logged at
  `debug`; run one rep of each in-memory engine with `RUST_LOG=ctadl_index=debug`), the
  footprint when the fixpoint returned and at the save, so Phase 6 can say how the tail of a
  memory stop compares to a time stop's.
- Time and peak memory of every run, against the 100x budget.

**Gate.** The report lists every number above; `cargo test --workspace` passes on the base.

## Phase 1: `run_until` in the vendored macro (R2, R15, D1)

Depends on: Phase 0.

**What.** The vendored `ascent_macro` gains `run_until(&mut self, stop: impl FnMut() -> bool)
-> bool`, which checks `stop()` at exactly the two places the time limit is checked today, and
`run_timeout` becomes a call to it with the elapsed-time test. No behavior change: every
caller still calls `run_timeout` or `run`.

**Files.**
- `third_party/ascent_macro/src/ascent_codegen.rs:195-216` (`run_timeout_func`) — emit
  `run_until(&mut self, mut stop: impl FnMut() -> bool) -> bool`, whose
  `__check_return_conditions!` is `if stop() { $($cleanup)* return false; }`, with the SCC code
  and `true` at the end, as `run_timeout` has them now. `run_timeout(&mut self, timeout)` keeps
  its signature and doc and becomes `let __start_time = Instant::now();
  self.run_until(|| timeout < Duration::MAX && __start_time.elapsed() >= timeout)`. The rule
  code now lives in `run_until`, so give it the `#[allow(...)]` attributes `run_timeout` has
  (`:199`). `run()` (`:172-178`) and `ascent_run` (`:218-229`) are unchanged; the two expansion
  sites (`:626-634` in a looping SCC, `:651-656` after a one-pass SCC) are unchanged. Mark the
  hunk `// ctadl patch: run_until (a caller-supplied stop condition)`. Write it so it applies to
  upstream on its own, without PR #88's hunks, for the upstream PR (see Deferred).
- `third_party/ascent_macro/CTADL.md` — the copy differs from 0.8.0 by PR #88 and by
  `run_until`, offered upstream as its own PR; drop the copy once an ascent release has both.
- `THIRD_PARTY_NOTICES.md:6-13` — "Modified" names both changes.

**Tests.**
- *Extends* `a_timed_out_run_keeps_its_partial_store`
  (`ctadl-index/src/index_engine/cond_trie.rs:1719`), which already runs `StoreLocals` (`:1503`)
  to its fixpoint and stopped: for k in 1..=3, `run_until` with a closure that counts its calls
  and returns true on the k-th returns `false`; it was called exactly k times; the kept rows
  are nonempty, each covered by a row of the fixpoint (as the test checks now), and no fewer
  than at k-1. `run_until(|| false)` returns `true` and holds exactly the fixpoint's rows.
  Extended, not new: it is the one test that stops this program, and it already holds the
  fixpoint rows to compare against.
- Existing, still passing: `cargo test --workspace` (every engine-equivalence test in
  `ctadl-ascent/src/index_engine_tests.rs` runs `run_timeout(MAX)`).

**Regression and measurement.**
- Fixpoint identity against Phase 0, every engine; notifications and query SARIF equal.
  `cargo xtask regression` pass counts as on the base.
- Timed-out input at 60 s, `-j 1` once: still stops, with the same `CTADL0114` and
  `CTADL0115` as Phase 0 (stopped counts reported).
- `fixpoint_secs` of the fixpoint input against Phase 0's spread.

**Gate.** `cargo test -p ctadl-index cond_trie`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`, and the comparisons above.

## Phase 2: the stop policy and the platform check (R3, R4, R6, R16, D2, D3)

Depends on: Phase 0.

**What.** Additive: a pure module that decides when a run stops and why, and the check that
refuses the flag where there is no footprint reading. No caller yet; no output changes.

**Files.**
- `ctadl-index/src/index_engine/stop.rs` (new; nothing existing decides a stop: today it is
  inline in the macro) —
  - `StopReason { Timeout, MemoryLimit }`, `Serialize` as `timeout` and `memory-limit`, with
    `as_str()`, the same strings as `CTADL0114`'s message ids and `stopReason`
    (`ctadl-import/src/notifications.rs:269-280`).
  - `StopPolicy::new(time_limit: Duration, memory_limit: Option<u64>)` (`Duration::MAX` is no
    time limit, as `EngineInput::index_timeout` has it, `mod.rs:2629`), and
    `check(&mut self, elapsed: Duration, footprint: impl FnOnce() -> Option<u64>) ->
    Option<StopReason>`: time first (`elapsed >= limit`, never with `MAX`), so time wins a tie;
    then, only when a memory limit is set, call `footprint` and stop when the reading is at or
    over the limit. A `None` reading is no stop, and logs a `warn` the first time only. It keeps
    the reason and, for a memory stop, the reading it stopped at: `reason()`,
    `stop_footprint_bytes()`.
  - `check_memory_limit_supported(reading: Option<u64>) -> Result<(), String>`: `Err` with a
    message naming `--index-memory-limit` and saying it needs a footprint reading, which ctadl
    has on macOS and Linux, when `reading` is `None`.
- `ctadl-index/src/index_engine/mod.rs:63-75` — `pub mod stop;` in the module list.

**Tests.**
- *New*, `stop.rs`'s test module (a new pure type has no neighbour): with a 10-byte limit,
  readings 9 (no stop), 10 (memory, reading 10), 11 (memory, 11); a `None` reading then 11
  (no stop, then memory); time and memory reached at one check (time); time limit `MAX` and no
  memory limit never stops and never calls `footprint` (a closure that panics); with no memory
  limit, `footprint` is never called at any check. `check_memory_limit_supported(None)` is an
  error naming the flag, `Some(0)` is fine.

**Gate.** `cargo test -p ctadl-index stop`, `cargo clippy --workspace -- -Dwarnings`,
`cargo test --workspace`.

## Phase 3: stop the engine at the memory limit (R2-R5, R7, R8, R11, R12, D3, D4)

Depends on: Phases 1 and 2.

**What.** `IndexConfig` gains the memory limit; `run_engine!` runs the fixpoint with
`run_until` and a `StopPolicy`, and the profile states the limit, the reason and the footprint
at a memory stop. A memory stop runs the same scan and save as a time stop, because both key on
`reached_fixpoint`. No CLI flag yet, so no user-visible output changes; with no limit, the
fixpoint does exactly what it did.

**Files.**
- `ctadl-index/src/index_engine/mod.rs:363-389` (`IndexConfig`) and its `Default`
  (`:391-404`) — `index_memory_limit: Option<u64>` (bytes) next to `index_timeout`, default
  `None`, with a doc comment: a limit on the process's footprint, checked between iterations,
  not a hard cap. `IndexConfig` is a relation column, so the field must be `Ord` and `Hash`;
  `Option<u64>` is.
- `ctadl-index/src/index_engine/dump.rs:191-201` — the exhaustive destructure gains
  `index_memory_limit: _` (it changes where a run stops, not what a run to fixpoint derives).
- `ctadl-index/src/index_engine/mod.rs:2617-2638` (`EngineInput`) and `:2849-2861`
  (`EngineInput::new`) — `index_memory_limit: Option<u64>` from `config`; the comment on the
  limits (`:2849-2851`) covers both.
- `run_engine!` (`mod.rs:3101-3123`, the exhaustive destructure) — take `index_memory_limit`.
  At `:3174-3177`, build `StopPolicy::new(index_timeout, index_memory_limit)` and run
  `prog.run_until(|| policy.check(fixpoint_start.elapsed(), footprint_bytes).is_some())`;
  `reached_fixpoint` stays `ran_to_fixpoint && force_partial.is_none()`. The stop reason is
  the policy's, or `Timeout` when `force_partial` treated a finished run as stopped (D3).
- `run_engine!`'s stop warning (`mod.rs:3193-3203`) — by reason: the time message as now, or
  "index run stopped at its memory limit (12.0 GiB; footprint 12.3 GiB) without reaching
  fixpoint; results and stats below are PARTIAL".
- `run_engine!`'s profile (`mod.rs:3237-3239`) and `IndexProfile`
  (`ctadl-index/src/index_engine/profile.rs:24-51`) — `memory_limit_bytes: Option<u64>`,
  `stop_reason: Option<StopReason>` and `stop_footprint_bytes: Option<u64>` (the reading a
  memory stop stopped at; `None` for a time stop, since a run without a memory limit takes no
  reading at the checks), each `#[serde(skip_serializing_if = "Option::is_none")]`, so a
  fixpoint run without a limit keeps its keys. Update the module and field docs (`:1-6`,
  `:26-29`) to name both limits.
- `ctadl-ascent/src/cli/mod.rs:863-873` — `index_memory_limit: None` in the `IndexConfig`
  literal, only so the workspace builds; Phase 4 passes the option.

**Tests.**
- *New*, `ctadl-ascent/src/index_engine_tests.rs`: `a_memory_limit_stops_every_engine`. On
  `SRC`, over the five engine configurations `fixpoint_interns_nothing` loops (`:539`), on
  macOS and Linux: with `index_memory_limit: Some(1)` every run stops at its first check, with
  `reached_fixpoint` false, `stop_reason` `MemoryLimit` and `stop_footprint_bytes` at least 1;
  being stopped at the same check, every engine's result is the same as the serial one's under
  `assert_same_index` (`:245`). With `Some(u64::MAX)` every run reaches its fixpoint with no
  stop reason, the same as with `None` under `assert_same_index`. New because no test stops an
  engine through the policy: `stopped_config` (`:233`) uses `force_partial`, which skips it,
  and `fixpoint_interns_nothing` runs in a child process about interning.
- *Extends* `memory_reports_each_interner` (`profile.rs:226`), which serializes a profile: the
  three keys are absent when `None`; set, they serialize as bytes and as `"memory-limit"`.
- Existing, still passing: `a_timed_out_run_keeps_its_partial_store`,
  `heavy_function_is_reported_and_its_model_line_skips_it`
  (`ctadl-ascent/tests/integration/jni_summary.rs:384`, still `stopReason` `timeout` under
  `force_partial`), `index_timeout_flag_and_variable`.

**Regression and measurement.**
- Fixpoint identity against Phase 0, every engine; notifications and query SARIF equal;
  `profile.json` has none of the three keys. `cargo xtask regression` pass counts as on the
  base.
- Timed-out input at 60 s, every engine once: `profile.json` `stop_reason` `"timeout"`, no
  `stop_footprint_bytes`; `CTADL0114` and `CTADL0115` as in Phase 0; stopped counts reported.
- `fixpoint_secs` of the fixpoint and timed-out inputs against Phase 0's spread; peak against
  Phase 0 and the 100x budget.

**Gate.** `cargo test -p ctadl-index`, `cargo test -p ctadl-ascent index_engine_tests`,
`cargo clippy --workspace -- -Dwarnings`, `cargo test --workspace`.

## Phase 4: the flag, the refusal, the record and the notification (R1, R6, R8-R10, R13, R17, D2, D4, D5)

Depends on: Phase 3.

**What.** `ctadl index` and `ctadl go` take `--index-memory-limit <SIZE>`; it is refused where
there is no footprint reading; the index record states the limit and the stop reason; a memory
stop pushes `CTADL0114` with message `memory-limit`. Changes the record of every index (two new
fields) and `notifications.sarif` of a memory-stopped index only.

**Files.**
- `ctadl-ascent/src/main.rs` — `IndexArgs` (`:489`): `index_memory_limit: Option<usize>`,
  `#[arg(long, value_name = "SIZE", value_parser = parse_size)]` (`parse_size`, `:686`) after
  `--index-timeout` (`:636-644`), with help: a limit on the process's memory footprint, checked
  between fixpoint iterations, where the run stops and saves what it derived as
  `--index-timeout` does; not a hard cap (a run lands past it by up to one iteration's growth,
  and saving can use more); it counts the whole process; macOS and Linux only; the record and
  `profile.json` state it. `GoArgs` (`:733`) the same after `:817-820`, help "See `ctadl index
  --help`". Pass it in `go`'s `IndexArgs` literal (`:913-933`) and in the `IndexOptions` literal
  of `index_artifacts_to_store` (`:1222-1240`) as `u64`. At the top of `Command::Go` (`:869`),
  before the import loop (`:895-910`), when the limit is set, run the same check as
  `cli::index` (`check_memory_limit_supported(footprint_bytes())`, the same error), so `go`
  refuses before importing any artifact (P2); `cli::index` keeps its check for `ctadl index`
  and library callers.
- `ctadl-ascent/src/cli/mod.rs` — `IndexOptions` (`:71-103`), its `Default` (`:105-123`) and the
  destructure in `index` (`:472-486`): `index_memory_limit: Option<u64>`. In `index`, first
  thing after the destructure (`:486`), when the limit is set: `check_memory_limit_supported(
  footprint_bytes())`, mapped to `Error::Context { context: <its message>, source:
  std::io::Error::from(ErrorKind::Unsupported) }` (`ctadl-index/src/error.rs:239-243`; no
  variant fits better, and this one prints the message as is). Into the `IndexConfig` literal
  (`:863-873`, replacing Phase 3's `None`).
- `ctadl-import/src/project.rs:239-257` (`EngineRecord`) — `memory_limit_bytes: Option<u64>`
  and `stop_reason: Option<String>` (`timeout` or `memory-limit`; a `String` because
  `ctadl-import` cannot depend on `ctadl-index`), both `#[serde(default)]`, documented beside
  `timeout_secs` and `reached_fixpoint`. No `INDEX_FORMAT_VERSION` bump: additive fields do not
  bump it (`:225-227`).
- `ctadl-ascent/src/cli/mod.rs:918-922` and `:949-956` — fill both from `result.stats.profile`
  where `timeout_secs` is filled (`stop_reason` via `StopReason::as_str`).
- `ctadl-ascent/src/cli/mod.rs:364-425` (`push_timeout_notes` and its doc) — by
  `profile.stop_reason`: `Timeout` as now; `MemoryLimit` pushes message `memory-limit`, level
  `Warning`, arguments the limit and `stop_footprint_bytes` in GiB with one decimal and the
  fixpoint's seconds, properties `stopReason` `memory-limit`, `memoryLimitBytes`,
  `footprintBytes` and, with no heavy function, `topSharePercent` as now. The `CTADL0115`
  notes after it are unchanged.
- `ctadl-import/src/notifications.rs:291-292` — `CTADL0115`'s description: "One function held a
  large share of the index's rows when it stopped before its fixpoint; skipping its body may
  let the index reach a fixpoint." Its doc (`:283-287`) already fits both reasons.

**Tests.**
- *Extends* `index_jobs_default_to_four` (`ctadl-ascent/src/main.rs:1550`), whose `timeout`
  closure (`:1583-1597`) parses `--index-timeout` on `index` and `go`: the same for
  `--index-memory-limit 4G` (4 << 30) and absent (`None`).
- *Extends* `an_index_config_without_import_hashes_loads` (`ctadl-import/src/project.rs:1328`):
  the old `engine` record loads with `memory_limit_bytes: None` and `stop_reason: None`.
- *Extends* `index_timeout_flag_and_variable` (`ctadl-ascent/tests/integration/cli.rs:1583`),
  whose `record` helper runs the binary as a child and reads the record and notifications:
  give the helper the memory flag, and return `memory_limit_bytes`, `stop_reason` and the
  `CTADL0114` message id. The existing time cases now also expect `stop_reason` `timeout` or
  `None`. On macOS and Linux (`cfg`): `--index-memory-limit 1` records `reached_fixpoint:
  false`, stop reason `memory-limit`, limit 1, one `CTADL0114` with message `memory-limit` and
  `stopReason`, `memoryLimitBytes` 1, `footprintBytes` > 0; `--index-memory-limit 1T` and
  `--index-timeout 0` together stop for time (time wins at the first check); a run with `1T`
  reaches its fixpoint, and `run_diff_index` (`:1662`) between a copy of it
  (`crate::common::copy_index`) and the run without the flag says `IDENTICAL`. Rename the test
  to `index_limits_flags_and_variable` and widen its doc. Extended, not new: it already indexes
  this project through the binary with each limit and reads exactly these files.
- The refusal itself (in `index` and at the top of `go`) cannot fire on macOS or Linux, which
  have a reading; Phase 2's test of `check_memory_limit_supported(None)` covers it, and
  review checks that both call sites run it before any import.
- Existing, still passing: `stop_descriptors_fill_every_placeholder`
  (`ctadl-import/src/notifications.rs:642`, already renders `memory-limit`),
  `heavy_function_is_reported_and_its_model_line_skips_it`.

**Regression and measurement.**
- Fixpoint identity against Phase 0, every engine; query SARIF `IDENTICAL`; notifications
  equal; `index_config.json` differs from Phase 0's only by `memory_limit_bytes: null` and
  `stop_reason: null`.
- Limit never reached: fixpoint input with `--index-memory-limit 1T`, every engine, twice:
  identical to the run without the flag; `fixpoint_secs` within the two runs' spread (R12).
- Memory stop: sqlite3 at `--index-memory-limit 4G`, `-j 1` and `-j 8`, twice each: stops for
  memory, `CTADL0114` `memory-limit`, `CTADL0115` for `FUN_004a64a4`; the footprint at the stop,
  `peak_footprint_bytes`, `fixpoint_secs` and the time from the stop warning to the end, against
  the limit and the 100x budget.

**Gate.** `cargo test -p ctadl-ascent index_jobs_default_to_four`, `cargo test -p ctadl-import`,
`cargo test -p ctadl-ascent --test integration -- index_limits_flags_and_variable heavy_function`,
`cargo clippy --workspace -- -Dwarnings`, `cargo test --workspace`.

## Phase 5: documentation (R13, R14)

Depends on: Phase 3, and the texts of Phase 4. Runs beside Phase 4; checked against Phase 4's
build before wave 3 closes.

**What.** Docs only, written from the spec and the phases' texts. No spec or plan numbers.

**Files.**
- `docs/debugging.md:201-282` — retitle the section "Time- and memory-limited indexing" (no
  other doc links to its anchor) and add: `--index-memory-limit <SIZE>` with an example; it
  stops at the first check where the footprint is at or over the limit; the footprint is the
  whole process's (macOS `phys_footprint`, Linux anonymous resident plus swapped memory, so an
  `--lsm` run's memory-mapped run files are not counted), and a run already over the limit
  stops at the first check with a nearly empty index; it is not a hard cap (a run lands past it
  by up to one iteration's growth, about 4 GiB on a large APK, and saving can use more);
  macOS and Linux only, refused elsewhere; with both limits the first reached stops the run,
  time on a tie. In the three places a stopped index says so: the record's
  `memory_limit_bytes` and `stop_reason`, `profile.json`'s `memory_limit_bytes`, `stop_reason`
  and `stop_footprint_bytes`, and the `memory-limit` message of `CTADL0114` with its arguments
  and its properties `stopReason`, `memoryLimitBytes` and `footprintBytes`. The heavy-function
  text (`:240-282`) says "stopped" where it says the time limit.
- `docs/spec.md:115-119` (N3) — "stopped at its time or memory limit"; `:124-126` (N5) — the
  record holds the time and memory limits, whether it reached its fixpoint, and why not.

**Tests.** None (docs).

**Gate.** `cargo test --workspace` (doc tests); every command the docs show runs as written on
the Phase 4 build.

## Phase 6: acceptance (no code change)

Depends on: Phases 4 and 5.

**What.** Prove the whole spec on the finished branch, or on `main` after the phases merge,
against Phase 0 (or the base chosen under *When the import format moves*).

**Steps.**
- `nix run .#check-all` on the branch and on its base, last, under the check-all lock: fmt,
  clippy, workspace tests, `cargo xtask regression` (with its diff-index vs SQL check),
  readers, LSM properties, Verus. Same pass counts but the new tests.
- Fixpoint identity on every fixpoint input and engine, twice: `ctadl diff-index` against the
  base `IDENTICAL`, across engines `IDENTICAL`; notifications equal; query SARIF `IDENTICAL`
  under `ctadl diff-query --strict`.
- Limit never reached, every fixpoint input and engine: `--index-memory-limit 1T` against no
  flag `IDENTICAL`, `fixpoint_secs` within noise (R11, R12).
- Time stops unchanged: sqlite3 at `--index-timeout 60`, every engine, twice: `CTADL0114`
  `timeout` with the same properties as the base, `CTADL0115` for `FUN_004a64a4`, record
  `stop_reason` `timeout`; stopped counts against the base.
- Memory stops (R18): sqlite3 at `--index-memory-limit 4G`, `-j 1` and `-j 8`; under `--lsm`
  at `--index-memory-limit` set to the footprint Phase 0's `--lsm` run reached at about 300 s,
  with `--index-timeout 1200` as a backstop (P1); twice each. Per run: which limit stopped it
  (the record's `stop_reason`, `timeout` or `memory-limit`), the footprint at the stop
  against the limit (overshoot), `peak_footprint_bytes`, `fixpoint_secs`, the time from the
  stop to the end, the heavy functions; then the rerun with the reported model line reaches
  its fixpoint and is `IDENTICAL` to the fixpoint input's index. Set the tail of a memory stop
  beside Phase 0's time stops; if `--lsm`'s tail raises the peak more than 25% over the
  footprint at the stop, say so: that is the evidence the spec's follow-up (freeing what the
  save does not read) waits on.
- Time and peak memory of every run against the base and the 100x budget, every run over it
  flagged.
- Greps: no `R[0-9]`, `D[0-9]`, `C[0-9]` or `P[0-9]` citation of the spec or plan in code,
  help text or docs; `run_until` is called only by `run_timeout` and `run_engine!`; the
  strings `memory-limit` and `timeout` as stop reasons come only from `StopReason` and the
  descriptor.

## Files that change

| File | Change | Phase |
| --- | --- | --- |
| `third_party/ascent_macro/src/ascent_codegen.rs` | `run_until`; `run_timeout` built on it | 1 |
| `third_party/ascent_macro/CTADL.md`, `THIRD_PARTY_NOTICES.md` | the second change from upstream | 1 |
| `ctadl-index/src/index_engine/cond_trie.rs` | stop at the k-th check test | 1 |
| `ctadl-index/src/index_engine/stop.rs` (new) | `StopReason`, `StopPolicy`, the platform check | 2 |
| `ctadl-index/src/index_engine/mod.rs` | `pub mod stop` (2); config, `EngineInput`, `run_engine!` (3) | 2, 3 |
| `ctadl-index/src/index_engine/profile.rs` | three profile fields and docs | 3 |
| `ctadl-index/src/index_engine/dump.rs` | destructure the new config field | 3 |
| `ctadl-ascent/src/index_engine_tests.rs` | every engine stops at the limit | 3 |
| `ctadl-ascent/src/cli/mod.rs` | the literal's `None` (3); options, refusal, record, notification (4) | 3, 4 |
| `ctadl-ascent/src/main.rs` | the flag on index and go, `go`'s early refusal, parse test | 4 |
| `ctadl-import/src/project.rs` | `EngineRecord` fields | 4 |
| `ctadl-import/src/notifications.rs` | `CTADL0115`'s description | 4 |
| `ctadl-ascent/tests/integration/cli.rs` | the end-to-end limits test | 4 |
| `docs/debugging.md`, `docs/spec.md` | memory-limited indexes | 5 |

Not touched: `footprint_bytes` and the peak watcher (`mod.rs:1509-1584`; the reading is #276's,
unchanged); the heavy-function scan and its trigger (`mod.rs:3292-3322`; it keys on
`reached_fixpoint`); `CTADL0114`'s descriptor (its `memory-limit` message exists); the `lsm`
crate; `ctadl-index-diff` (it compares tables); `INDEX_FORMAT_VERSION`; the engine crates
(`ctadl-index/engines/*`, which only invoke `run_engine!`).

## Complexity and memory

Phases 1 and 3 touch the fixpoint loop; the rest is plumbing, a pure type, or docs. Checked
against the current code:

- **The check's cost.** One closure call per check: once per non-converged iteration of a
  looping SCC and once per one-pass SCC (`ascent_codegen.rs:626-634`, `:651-656`), on the SCC
  thread, never inside the rayon scope of an iteration (`:595`). sqlite3 runs about 140
  iterations in 450 s and immich about 30 in 500 s, so even a slow reading is noise. Without a
  memory limit the policy takes no reading (tested in Phase 2). With one, a macOS reading is
  one `proc_pid_rusage` call; a Linux one reads and parses `/proc/self/status`, tens of
  microseconds. No new thread, no counter in the rules, nothing per tuple.
- **No new materialization.** `run_until` moves no relation; the cleanup on a stop is PR #88's,
  unchanged. A memory stop goes through the same scan (O(functions) table), drain, sort and
  save as a time stop.
- **Memory after a memory stop is not bounded** (decided: the limit is not a cap). Phase 6
  measures it per engine. The known jump: the drain and sort of `assign_like` into an output
  `Vec` (`take_assign_like`, `mod.rs:3349`) while the stores are alive, and under `--lsm` the
  read-out of on-disk rows into unbudgeted memory.
- **A late stop on the last SCC.** The check also runs after the last one-pass SCC, so a run
  whose footprint crosses the limit only there is reported stopped although nothing was left
  to derive. A time stop does the same today; this plan keeps it.

## Acceptance

Phase 6, with these thresholds: fixpoint indexes, notifications and query SARIF unchanged
against the base on every engine, and unchanged by a limit never reached (R11); fixpoint time
with an unreached limit within the run-to-run spread (R12); a 1-byte limit stops every engine
at its first check and the binary reports it in record, profile and `CTADL0114` (R15-R17);
sqlite3 `8853609b` stops for memory at 4G on every in-memory engine and reports
`FUN_004a64a4`; under `--lsm`, at the limit Phase 0's 300 s footprint sets with a 1200 s
backstop, it reports `FUN_004a64a4` and which limit stopped it; overshoot, peak and tail per
engine reported against the limit and the 100x budget (R18);
time stops as before (D6); `check-all` green.

## Deferred

- Offering `run_until` to upstream ascent as its own PR (spec D1). It needs the user's GitHub
  account, so it follows Phase 1's merge as a step for the user, with the hunk Phase 1 writes.
- Freeing the stores the save does not read before extracting, on a memory stop (spec C4),
  if Phase 6 shows `--lsm`'s tail raising the peak well past the limit.
- A default memory limit (spec C6), once Phase 6 has the overshoot and tail numbers.
