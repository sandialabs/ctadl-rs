# Memory-limit stop for the index fixpoint: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This extends the heavy-function design (`spec.md` and `plan.md` at
3af5ed0cb on `fix/index-timeout-heavy-function-notifications`, called "the parent spec" below)
from a time limit to a memory limit. It must stay consistent with the parent spec as merged and
with `docs/spec.md` (N3, N5, N8). It does not sequence the work.

Citations are to `origin/main` at ae50953b3. The parent's phases 1-6 are merged there: the
vendored ascent stop (#263), the `--index-timeout` flag and record (#270), the `CTADL0114` and
`CTADL0115` descriptors (#274), the heavy-function scan (#278), the notifications (#283) and the
docs (#284). So is the footprint reading on Linux (#276, ticket `linux-footprint-reading`).

## Background

- **What a memory stop builds on.** A run stopped by `--index-timeout` keeps what its running
  SCC derived (`third_party/ascent_macro/CTADL.md`), saves its partial index, marks it in the
  index record (`EngineRecord.timeout_secs`, `reached_fixpoint`;
  `ctadl-import/src/project.rs:239-257`) and in `profile.json`
  (`ctadl-index/src/index_engine/profile.rs:26-29`), counts each function's `locals` rows
  whenever `reached_fixpoint` is false (`ctadl-index/src/index_engine/mod.rs:3294-3319`), and
  pushes one `CTADL0114.index-stopped` and one `CTADL0115.heavy-function` per heavy function
  (`push_timeout_notes`, `ctadl-ascent/src/cli/mod.rs:368-425`). `CTADL0114` already has a
  `memory-limit` message whose arguments are the limit and the footprint in GiB and the
  fixpoint's seconds, with properties `stopReason`, `memoryLimitBytes` and `footprintBytes`
  (`ctadl-import/src/notifications.rs:256-280`); nothing pushes it yet. `push_timeout_notes`
  always pushes message `timeout` with `stopReason` `timeout` (`cli/mod.rs:375-393`), and
  `CTADL0115`'s description says the index "stopped at its time limit"
  (`notifications.rs:291-292`).
- **Where the stop is checked.** The vendored macro defines a local macro
  `__check_return_conditions!` per entry point. In `run_timeout` it is
  `timeout < Duration::MAX && __start_time.elapsed() >= timeout`
  (`third_party/ascent_macro/src/ascent_codegen.rs:195-216`); in `run` and `ascent_run` it is
  empty (`:187`, `:223`). It is expanded once per iteration of a looping SCC that has not yet
  converged, after the delta is shifted (`:626-634`), and once at the end of every one-pass SCC
  (`:651-656`). On a stop it folds the last delta into the totals, moves every relation back
  into the program and returns `false`. The parallel engine runs the same SCC loop on one
  thread, with rules in parallel inside an iteration, so the check is never concurrent.
  `run_engine!` calls `prog.run_timeout(index_timeout)` (`mod.rs:3175`). The only stop condition
  the macro can express is elapsed time.
- **The footprint reading.** `footprint_bytes()` (`mod.rs:1509-1518`) reads macOS
  `ri_phys_footprint` (`:1520-1535`) and on Linux `RssAnon` plus `VmSwap` from
  `/proc/self/status` (`:1536-1539`, `anon_plus_swap_bytes`): anonymous memory, resident or
  swapped, without clean file-backed pages, so the LSM store's memory-mapped run files are out
  of both. Elsewhere it is `None` (`:1540-1543`). A thread started once per process reads it
  every 50 ms for `profile.json`'s `peak_footprint_bytes` (`:1552-1584`, `profile.rs:32-35`).
  `docs/spec.md` N8 (`:132-133`) makes macOS and Linux the platforms; CI tests run on Linux
  (`.github/workflows/test.yml:15`), and releases are also built for Windows
  (`.github/workflows/release.yml:149`).
- **Sizes on the command line.** `parse_size` (`ctadl-ascent/src/main.rs:684-686`) reads `512M`,
  `4G` (powers of 1024; a bare number is bytes) for `--lsm-memory-budget` (`:624-634`).
- **How far past a limit a stop lands.** From the `datalog-blowups` sweeps of the motivating
  runs (patched build that keeps partial results;
  `/Volumes/Shampoo/perf-repro/native-blowups/*/sweep` and
  `/Volumes/Shampoo/perf-repro/perf-repro-large-app-index-growth/blowups/immich/sweep`), one
  iteration of the looping SCC:

  | Run | Iterations, seconds | Peak footprint | Growth per iteration |
  |---|---|---|---|
  | sqlite3 `8853609b` | 70 at 60 s, 136 at 454 s | 2.78 → 15.63 GiB | about 0.16 GiB (1% of the footprint) |
  | nginx `2f4ee0dd` | 201 at 61 s, 428 at 451 s | 2.47 → 13.60 GiB | about 0.05-0.08 GiB |
  | lua `3dc5ac57` | 63 at 61 s, 85 at 306 s | 2.87 → 9.70 GiB | about 0.3 GiB |
  | immich | 29 at 314 s, 31 at 516 s | 37.0 → 45.7 GiB | about 4 GiB (10% of the footprint), 100 s per iteration |

  Time stops overshot by 0.5-4 s on the firmware runs and by 116 s on immich (`--index-timeout
  400` stopped at 516 s).
- **After the stop.** Extraction and save run after `run_timeout` returns. On sqlite3 in memory
  (`-j 1`, stopped at 450 s) the footprint fell from 15.5 GiB at the stop to 11.3 GiB at the
  save. Under `--lsm` the tail may rise instead, as `assign_like` is read out of the on-disk
  stores into memory; nothing has measured it yet.

## Terms

| Term | Meaning |
| --- | --- |
| **Footprint** | The process's physical memory as `footprint_bytes()` gives it: macOS `phys_footprint`, Linux anonymous resident plus swapped memory. |
| **Stopped run** | An index run whose fixpoint ended at a limit (`reached_fixpoint` false). |
| **Stop reason** | Which limit stopped the run: `timeout` or `memory-limit`, the values of `CTADL0114`'s message id and `stopReason` property. |

## Requirements

### The memory limit

- R1. **A flag sets the limit.** `ctadl index` and `ctadl go` take `--index-memory-limit
  <SIZE>`, a limit on the process footprint checked during the fixpoint, in `parse_size`'s
  syntax (`12G`, `4096M`). Without it there is no memory limit, as today: there is no default
  limit, and no environment variable sets it.
- R2. **The check sits where the time check sits.** The footprint is read at every point the
  time limit is checked: after each iteration of a looping SCC that has not converged, and after
  each one-pass SCC. Nowhere else, and never inside an iteration.
- R3. **When a run stops.** At a check, the run stops when the footprint is at or above the
  limit. There is no prediction of the next iteration's growth.
- R4. **Both limits together.** With `--index-timeout` (or `CTADL_INDEX_TIMEOUT_SECS`) and
  `--index-memory-limit` both set, the run stops at the first check where either is reached,
  and the stop reason is the one reached; time wins a tie.
- R5. **The limit covers the whole process.** The footprint includes everything the process
  holds (facts, IR, interners, the stores), not only the fixpoint's relations. A run whose
  footprint is already over the limit when the fixpoint starts stops at the first check and
  saves a nearly empty index, with the notifications of R9.
- R6. **Platforms.** On macOS and Linux the limit works the same way, on the reading of
  `footprint_bytes()`. On a platform with no reading (Windows), or if a reading taken before
  indexing fails, `ctadl index` and `ctadl go` with `--index-memory-limit` exit with an error
  saying the flag is not supported there: `ctadl index` before loading any import, and `ctadl
  go` before importing any artifact. A reading that fails mid-run does not stop the run; it is
  logged once.

### The index after a memory stop

- R7. **A memory stop is a stop.** Everything main does for a timed-out run, it does for a run
  stopped by memory: the running SCC's relations are kept, the partial index and its
  notifications are saved and readable by `ctadl query`, the heavy-function scan runs, and
  `profile.json` lists the heavy functions.
- R8. **The record says why.** The index record states the memory limit in bytes, or none, and
  the stop reason, or none for a run that reached its fixpoint, beside `timeout_secs` and
  `reached_fixpoint`. `profile.json` holds the same two, and the footprint at the stop.
- R9. **The warning says why.** A stopped run adds exactly one `CTADL0114.index-stopped`,
  level `warning`. Its message id and `stopReason` property are the stop reason. For a memory
  stop the message is `memory-limit`, with the limit and the footprint at the stop in GiB and
  the fixpoint's seconds as arguments, and properties `memoryLimitBytes` and `footprintBytes`;
  for a time stop it is `timeout` with `timeoutSecs`, as on main. `topSharePercent` is added
  when no function is heavy, whatever the reason.
- R10. **The heavy-function notification fits both.** `CTADL0115`'s description holds for a
  stop of either reason ("when it stopped before its fixpoint"); its message, arguments and
  properties do not change.

### What does not change

- R11. **No limit, no change.** A run without `--index-memory-limit` takes no footprint reading
  at the stop checks, and its outputs are as on main. A run with a limit that it never reaches
  has the same tables, `notifications.sarif` and query SARIF as a run without it; only the
  record and `profile.json` state the limit.
- R12. **The check is cheap.** One footprint reading per check: no thread, no counter in the
  rules. The fixpoint's time with a limit set and never reached is within noise of the time
  without it.
- R13. **Not a hard cap.** The limit bounds where the fixpoint stops, not the run's peak: a
  stop lands past it by up to one iteration's growth (about 4 GiB on immich), and the
  extraction and save after the stop can raise the footprint further. `--help` and the docs
  say so.
- R14. **Documented.** `docs/debugging.md`'s "Time-limited indexing" (`:201-282`) covers the
  flag, R3's rule, R5, R13, the platforms of R6, the stop reason and memory limit in the record
  and `profile.json`, and the `memory-limit` message with its properties. `docs/spec.md` N3
  (`:115-119`) says a fixpoint stopped at its time or memory limit, and N5 (`:124-126`) that the
  record holds the memory limit and the stop reason.

### Tests

- R15. **The macro stop is general.** A unit test runs the small ascent program of the existing
  macro stop test (`ctadl-index/src/index_engine/cond_trie.rs:1716-1735`) with a stop condition
  that fires at the k-th check, and checks that the run returns `false` and keeps a nonempty
  subset of what `run()` derives.
- R16. **The stop rule is tested without memory.** A unit test drives R3's rule with hand-made
  readings: under the limit, at it, over it, a failed reading, and both limits at once (R4).
  A unit test checks the refusal of R6 for a missing reading.
- R17. **A real memory stop, end to end.** On macOS and Linux, a test runs the binary with
  `--index-memory-limit 1` (one byte, so the first check stops the run) and checks that the
  record says `reached_fixpoint: false` and stop reason `memory-limit`, and that
  `notifications.sarif` holds one `CTADL0114` with message `memory-limit` and its properties;
  and that a run with `--index-memory-limit 1T` reaches its fixpoint with tables equal to a run
  without the flag. The flag parses on `index` and `go`.
- R18. **Measured on a motivating run.** On sqlite3 `8853609b`, in memory (`-j 1` and `-j 8`)
  with `--index-memory-limit 4G`, and under `--lsm` with the limit below: the run reports
  `FUN_004a64a4` as heavy, and the footprint at the stop, `peak_footprint_bytes` and the time
  from the stop to the end are reported against the limit, per engine. The in-memory runs stop
  for memory. The `--lsm` footprint leaves out the memory-mapped run files, so a 4G limit may
  never be reached there: before any change, one sqlite3 `--lsm` run with `--index-timeout 600`
  records its footprint over the 600 s, and the `--lsm` leg uses the footprint that run reached
  at about 300 s as its `--index-memory-limit`, with `--index-timeout 1200` as a backstop. The
  report says which limit stopped each run.

## Design

### D1. A general stop condition in the vendored macro (R2, R4, R15)

The vendored `ascent_macro` gains, under `#![generate_run_timeout]`, a method
`run_until(&mut self, stop: impl FnMut() -> bool) -> bool` whose
`__check_return_conditions!` is `if stop() { cleanup; return false; }`, at the same two
expansion sites as today (`third_party/ascent_macro/src/ascent_codegen.rs:626-634`,
`:651-656`). `run_timeout` keeps its signature and behavior, as a call to `run_until` with the
elapsed-time test, so the callers of `run_timeout` (`mod.rs:3175`, `cond_trie.rs:1733`) and
`run()` (`ascent_codegen.rs:174-178`) are unchanged. The hunk is marked `// ctadl patch:`, and
`third_party/ascent_macro/CTADL.md` and `THIRD_PARTY_NOTICES.md` (`:6-13`) say the copy now
differs from upstream by PR #88 and by `run_until`, which is offered upstream as its own PR;
the copy stays until an ascent release has both.

The stop closure is ctadl code, so the macro knows nothing about memory. With no memory limit
set, the closure tests only time, so a fixpoint run does the same work as on main (R11).

### D2. Where the platform check happens (R6)

`footprint_bytes()` is the reading; nothing about it changes. `cli::index`
(`ctadl-ascent/src/cli/mod.rs:465-489`), which both `ctadl index` and `ctadl go` go through,
takes one reading before loading any import when a memory limit is set, and returns an error
naming the flag and the supported platforms if it is `None`. `ctadl go` imports every artifact
before it reaches `cli::index` (`ctadl-ascent/src/main.rs:895-910`, then `:913`), so the same
check also runs at the top of `Command::Go` (`:869`), before the import loop; it stays in
`cli::index` for `ctadl index` and library callers. The check is a small function of the
reading, so R16 can test the refusal on any platform.

### D3. The stop policy (R3, R4, R12, R16)

A small pure type in `ctadl-index/src/index_engine/` (e.g. `stop.rs`), `StopPolicy`, built from
the time limit and the memory limit, with `fn check(&mut self, elapsed: Duration, footprint:
impl FnOnce() -> Option<u64>) -> Option<StopReason>`. It tests time first (R4), reads the
footprint only when a memory limit is set, and stops for memory when the reading is at or over
the limit (R3). A `None` reading is no stop, logged the first time only (R6). It records the
reason and the reading it stopped at. `run_engine!` builds it from `EngineInput` (which gains
the memory limit next to `index_timeout`, `mod.rs:2629`, `:2852-2860`), calls
`prog.run_until(|| policy.check(fixpoint_start.elapsed(), footprint_bytes).is_some())` in place
of `run_timeout` (`mod.rs:3175`), and reads the reason and the reading back after the run.

`StopReason` is an enum `{ Timeout, MemoryLimit }`, serialized as `timeout` and `memory-limit`,
the same strings as `CTADL0114`'s message ids and `stopReason`. A run that `force_partial`
treats as stopped (`mod.rs:3176`) reports reason `timeout`, as `push_timeout_notes` already
reports `stopReason` `timeout` and `timeoutSecs` 0 for it.

### D4. Config, record and profile (R1, R8)

- `IndexArgs` and `GoArgs` (`ctadl-ascent/src/main.rs:489`, `:733`) gain
  `--index-memory-limit <SIZE>` with `parse_size`, next to `--index-timeout` (`:636-644`,
  `:817-820`); its help states R5 and R13. `IndexOptions` (`cli/mod.rs:97-102`) and
  `IndexConfig` (`ctadl-index/src/index_engine/mod.rs:381-388`) gain
  `index_memory_limit: Option<u64>` (bytes) next to `index_timeout`; `ctadl go` passes it
  (`main.rs:932`), `ctadl index` sets it (`:1238`), and `dump.rs` destructures it as `_`
  (`ctadl-index/src/index_engine/dump.rs:199-200`).
- `EngineRecord` (`ctadl-import/src/project.rs:239-257`) gains `memory_limit_bytes:
  Option<u64>` and `stop_reason: Option<String>` (`timeout` or `memory-limit`), both
  `#[serde(default)]`, so records written before load with `None`; `cli::index` fills them
  where it fills `timeout_secs` (`cli/mod.rs:918-922`, `:954-955`). `reached_fixpoint` stays the
  one flag the scan and the notifications test; it is false exactly when `stop_reason` is
  `Some`.
- `IndexProfile` (`profile.rs:24-51`) gains `memory_limit_bytes`, `stop_reason` and
  `stop_footprint_bytes`, skipped when `None`, so a fixpoint run's `profile.json` keeps its keys
  (R11).
- The stop warning in `run_engine!` (`mod.rs:3193-3203`) names the reason: "index run stopped
  at its memory limit (12.0 GiB; footprint 12.3 GiB) without reaching fixpoint; results and
  stats below are PARTIAL", or the time message as today.

### D5. The notifications (R9, R10)

`push_timeout_notes` (`cli/mod.rs:368`) stays the one place that writes the stop notification,
and picks the message by `stop_reason`: `timeout` as today, or `memory-limit` with arguments
the limit and the footprint at the stop in GiB with one decimal and the fixpoint's seconds, and
properties `stopReason` (`memory-limit`), `memoryLimitBytes` and `footprintBytes` in bytes. The
descriptor already holds this message (`notifications.rs:275-278`). `ctadl diff-query` compares
`message.id`, so a time stop and a memory stop of the same project differ there, and in their
properties. The heavy notifications follow unchanged. `CTADL0115`'s description
(`notifications.rs:291-292`) becomes "One function held a large share of the index's rows when
it stopped before its fixpoint; skipping its body may let the index reach a fixpoint."

### D6. Where this meets main

Every change lands on code the parent's merged phases added: the macro, the flag, config and
record, the descriptors, the scan trigger (unchanged: it keys on `reached_fixpoint`) and the
notifications. Nothing here changes what a time stop does. Sequencing is the plan's.

## Concerns

None open. The decisions of review-1 and review-3:

- C1. **The stop notification's id.** Renamed to `CTADL0114.index-stopped` with messages
  `timeout` and `memory-limit` and a `stopReason` property; merged in #274 (R9, D5).
- C2. **The stop hook.** `run_until` in the vendored macro, with `run_timeout` built on it,
  offered upstream as its own PR (D1).
- C3. **How close to the limit a stop lands.** Stop only at or over the limit, with no growth
  prediction (R3); the overshoot of up to one iteration is documented (R13).
- C4. **Memory after the stop.** Accepted and documented: the limit is not a cap on the run's
  peak (R13); R18 measures the tail on every engine, and decides whether freeing what the save
  does not read is worth a follow-up for `--lsm`.
- C5. **Linux and Windows.** The Linux reading (`RssAnon` plus `VmSwap`) was its own ticket,
  merged in #276; Windows refuses the flag with an error (R6, D2).
- C6. **Default.** Off by default, like the time limit (R1).
- C7. **The `--lsm` leg of R18.** The footprint leaves out the LSM's memory-mapped run files,
  so a 4G limit may never stop an `--lsm` run. A 600 s `--lsm` run before any change records
  the footprint; the `--lsm` leg's limit is what it reached at about 300 s, with
  `--index-timeout 1200` as a backstop, and the report says which limit stopped it (R18).
- C8. **`ctadl go` refuses before importing.** The platform check also runs at the top of
  `Command::Go`, before any artifact is imported, and stays in `cli::index` (R6, D2).
