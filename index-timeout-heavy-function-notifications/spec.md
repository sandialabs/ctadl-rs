# Heavy-function notifications on an index timeout: requirements and design - DO-NOT-MERGE

Source: `intent.md`. This refines how `ctadl index` reports a run that stopped before its
fixpoint, and must stay consistent with `docs/spec.md` (N2, N3, N5 and §4.5). It does not
sequence the work.

## Background

- **The timeout.** `CTADL_INDEX_TIMEOUT_SECS=<n>`, an environment variable, is the only time
  limit on indexing. It is read in `EngineInput::new`
  (`ctadl-index/src/index_engine/mod.rs:2631-2642`), defaults to `Duration::MAX`, and is passed
  to `prog.run_timeout` (`mod.rs:2956`). No CLI flag sets it (`IndexArgs`,
  `ctadl-ascent/src/main.rs:485`), and no document under `docs/` mentions it.
- **Where the run stops.** Ascent checks the time only at the end of an iteration of a looping
  SCC, after it has shifted `new` into `delta` (`ascent_macro-0.8.0/src/ascent_codegen.rs:612-615`,
  in the cargo registry). So the limit is soft: the run overshoots by up to one iteration of the
  SCC that is running, and the SCCs after it never run. A partial index is not just smaller; the
  relations those later SCCs derive are empty or incomplete.
- **What the running SCC loses.** Each SCC moves its relations out of the program into local
  variables (`ascent_codegen.rs:471-475`) and moves them back only after its loop (`:500-502`,
  emitted at `:644`). The time check is a `return false` (`:202-203`) inside the loop (`:615`),
  so stock ascent drops every relation of the SCC that was running. The fixpoint is one looping
  SCC holding `locals`, `assign_like` and the other large stores, so after a timeout today they
  are empty; only relations of SCCs that finished (`summary`, `paths`) keep rows. The
  `datalog-blowups` skill carries a patch to the macro that fixes this.
- **What a timed-out run leaves.** On a timeout the engine logs one warning, "results and stats
  below are PARTIAL" (`mod.rs:2973-2980`), and otherwise extracts and returns its result as at
  a fixpoint (`mod.rs:3074-3144`). `ctadl index` saves it as the index
  (`ctadl-ascent/src/cli/mod.rs:833`) and stamps it readable (`cli/mod.rs:852-863`). The only
  persisted trace is `"reached_fixpoint": false` and `timeout_secs` in `profile.json`
  (`ctadl-index/src/index_engine/profile.rs:24-27`, written at `mod.rs:716-723`), which nothing
  reads. `EngineRecord` (`ctadl-import/src/project.rs:237-247`) does not record the timeout.
  `ctadl query` answers on the partial index with no warning.
- **Index notifications.** `ctadl index` collects notifications in a `Notifications` set
  (`cli/mod.rs:462`), pushes its own after the fixpoint (e.g. `push_zero_assignment_notes`,
  `cli/mod.rs:283`, called at `:800`), and saves them as `notifications.sarif` next to the index
  (`cli/mod.rs:848-850`). `ctadl query` copies them unchanged into its SARIF's
  `toolExecutionNotifications` (`ctadl-ascent/src/query_engine/formatter.rs:822-828`). Index
  descriptors live in `ctadl-import/src/notifications.rs`; the last is
  `CTADL0113.invoke-custom-without-target` (`:224`), so `CTADL0114` on are free. The module's
  convention (`notifications.rs:10-13`): one fact per notification, never one per site; counts
  go in `properties`. `push` takes a descriptor, message id, level, arguments and properties
  (`notifications.rs:290-310`). `ctadl diff-query` compares notifications by descriptor, level,
  `message.id` and `properties`, not by text or arguments (`docs/debugging.md:356-365`).
- **`locals`.** `relation locals(FunctionId, FlowVariable, Path, Root, Path, Cond)`
  (`mod.rs:1630`): its first column is the function. Its store is a `CondTrie`
  (`ctadl-index/src/index_engine/cond_trie.rs:152`): `Always` rows in an `AlwaysSet`, and
  conditional rows in an in-memory map keyed by `(function, variable)`.
  - In memory (the default `Storage::Memory`, `mod.rs:561`), the `Always` rows are
    `LocalsIndCommon::fwd`, a map from `(function, variable)` to a group whose length is O(1)
    (`ctadl-index/src/index_engine/locals_trie.rs:248`; `heap_report` already walks the groups,
    `:284`). A count per function costs one pass over the groups, not the rows.
  - Under `--lsm` (`main.rs:602-611`), the `Always` rows are in an `LsmStore`: a memtable plus
    memory-mapped run files under `$TMPDIR`. It keeps no count per key prefix. Counting per
    function reads every key once (`LsmStore::scan`, `lsm/src/ascent_provider.rs:1224`), which on
    a run under memory pressure means reading the runs back from disk.
  - Nothing counts `locals` rows per function today. `context_histogram` (`mod.rs:1000`) does
    so for conditional rows only, and only logs the result.
- **Function names.** The engine gets the `IdMap` as `id_map` (`mod.rs:2898`); `func_name`
  (`mod.rs:763`) gives a function's full name. `cli::index` keeps the same map as `sites`
  (`cli/mod.rs:763`).
- **Skipping a function.** The Portcullis head `skip_analysis("<full name>");` keeps a
  function's body out of the index: its other models become its whole behavior, and flows
  through the body and its calls are lost (`docs/portcullis.md:554-579`; codegen drops the body,
  `ctadl-ascent/src/codegen/mod.rs:27-33`, `:845`). Models reach `ctadl index` with
  `--models <file>`. `quote` (`ctadl-ascent/src/models/portcullis/migrate.rs:1658`) writes a
  string literal the parser reads back.
- **Motivation** (`in-progress/native-locals-access-path-blowup.md` in the orchestrator): when
  native indexing runs away, one function or a few hold most of `locals`. sqlite3's VDBE loop
  `FUN_004a64a4` holds 91-94%, and skipping it reaches fixpoint in 16 s at 1.06 GiB. nginx's PCRE
  `match()` holds 98%, lua's VM loop 38%. In immich, three libsqlite3 functions hold 83% of
  601M rows (43%, 28%, 11%). With R7's 25% threshold, immich's first two are reported and the
  11% one is not; sqlite3's, nginx's and lua's single functions all are.

## Terms

| Term | Meaning |
| --- | --- |
| **Timed-out run** | An index run whose fixpoint stopped at the time limit (`reached_fixpoint` false). |
| **Share** | A function's `locals` rows, `Always` and conditional, divided by all `locals` rows, when the run stopped. |
| **Heavy function** | A function whose share is at or above the heavy threshold (R7). |

## Requirements

### The time limit

- R1. **A flag sets the limit.** `ctadl index` and `ctadl go` take `--index-timeout <SECS>`,
  a wall-clock limit on the fixpoint. Without it, and without `CTADL_INDEX_TIMEOUT_SECS`, the
  index runs to its fixpoint, as today.
- R2. **`CTADL_INDEX_TIMEOUT_SECS` still works.** It sets the limit when the flag is absent; the
  flag wins when both are given.
- R3. **The limit is recorded with the index.** The project's index record states the limit, or
  none, and whether the fixpoint was reached (N5 of `docs/spec.md`).
- R4. **Timed-out runs are documented.** `docs/debugging.md` documents the flag, the environment
  variable, that the limit is checked only between iterations (so a run can overshoot it), what
  a timed-out index holds, and the notifications below.

### The index after a timeout

- R5. **A timed-out run still saves its index and its notifications.** The tables hold what the
  fixpoint had derived when it stopped, including the relations of the SCC that was running
  (today they are lost, see Background), and `ctadl query` can read them. The index is marked
  as partial (R3, R6) but never refused; making `ctadl query` refuse a partial index without an
  explicit flag is out of scope. A run that reaches its fixpoint is unchanged (R12).
- R6. **A timed-out index says so.** A timed-out run adds one `CTADL0114.index-timed-out`
  notification, level `warning`, to the index's `notifications.sarif`; every `ctadl query` on
  that index carries it into its SARIF. Its message states the limit and that results are
  partial; its properties hold `timeoutSecs`. A run that reaches its fixpoint adds none.

> Superseded: merged as CTADL0114.index-stopped, messages timeout and memory-limit, property stopReason (#274).

### The heavy-function scan

- R7. **Heavy functions are found.** After a timed-out run, the engine counts the `locals` rows
  of each function, `Always` and conditional, in the state the run stopped in. A function is
  heavy when its share is at least 25% and it holds at least 1,000,000 rows. At most the 5 with
  the most rows are reported. On the motivating runs (Background) this reports sqlite3's VDBE
  loop (91-94%), nginx's `match()` (98%), lua's VM loop (38%) and immich's top two (43%, 28%).
  Immich's third function (11%) is not reported, and a run whose growth is spread out (immich
  stopped at 150 s, 15+ functions with no clear leader) reports none and gets R10's property.
- R8. **Each heavy function gets one notification.** `CTADL0115.heavy-function`, level
  `note`, one per heavy function, in the order of R7. Arguments: the function's full name,
  its rows, all `locals` rows, its share in percent, the relation (`locals`), the seconds the
  fixpoint ran, and the model line of R9. Properties: `function`, `relation`, `rows`,
  `totalRows`, `sharePercent` (an integer), `model`. The global frame is never reported.
- R9. **The notification says how to skip the function.** Its message names the
  `skip_analysis` head and gives the exact line to add to a model file,
  `skip_analysis(<quoted full name>);`, which parses and matches that function. It says that
  skipping drops every flow through the function's body and the calls it makes, and that a
  `propagation` model on the same function can keep the flows the user knows of.
- R10. **No heavy function, no heavy notification.** When no function meets R7, only R6's
  notification is added; its properties then also hold the top function's share, `topSharePercent`, so the
  user sees growth is spread out.
- R11. **The counts are in `profile.json`.** The profile of a timed-out run lists the reported
  functions with their names, rows and share, beside `reached_fixpoint` and `timeout_secs`.
- R12. **The scan is limited to timeouts.** A run that reaches its fixpoint does no scan and
  adds no notification, and its outputs (tables, `notifications.sarif`, query SARIF) are
  byte-for-byte as today. Only a timeout triggers the scan: stopping the fixpoint at a memory
  limit, and scanning then, is out of scope here and is a separate ticket.

### Cost and engines

- R13. **The scan adds no work to the fixpoint.** No counter is kept during the run; the scan
  runs once, after `run_timeout` returns and before any store is drained.
- R14. **The scan is cheap next to the run.** In memory it is one pass over the
  `(function, variable)` groups of `locals` plus its conditional rows, with memory O(functions).
  Under `--lsm` it is one sequential read of the `Always` keys plus the conditional rows, with
  memory O(functions). The time it takes is logged. On the sqlite3 `8853609b` repro stopped at
  60 s it takes under 5% of the fixpoint's time in memory. Under `--lsm` its cost is accepted
  as it is and measured on the same repro; if it takes over a minute there, the scan counts by
  run file instead (C5's option (b), a change in the `lsm` crate).
- R15. **Every engine reports the same functions.** The serial, parallel and LSM engines give
  the same counts for the same stopped state.

### Tests

- R16. **Tested end to end.** A test indexes a small program with a function built to dominate
  `locals` under a hidden, test-only setting (D2's `force_partial`, not a CLI flag): the run
  goes to its fixpoint and is then treated as stopped, and the setting's value replaces R7's
  1M-row floor, which a small program cannot reach. It checks that `notifications.sarif` holds
  R6's notification and R8's for that function, with the model line of R9, and that indexing
  again with that line in a model file, without the setting, reaches the fixpoint and adds
  neither notification. A real timeout (`--index-timeout 0`, and the variable at 0) is tested
  through the binary: it records the stop and adds R6's notification.
- R17. **Model line round trip.** A unit test checks that R9's line parses and names the
  function for names that need escaping (a `"`, a `\`) and for native and Java full names.

## Design

### D1. The time limit (R1-R4)

`IndexArgs` and `GoArgs` gain `--index-timeout`. `IndexConfig` carries the limit as
`Option<Duration>`; `EngineInput::new` (`mod.rs:2631-2642`) takes it from the config, and falls
back to the environment variable only when the config has none. `EngineRecord`
(`project.rs:237-247`) gains `timeout_secs: Option<u64>` and `reached_fixpoint: bool`, written
by `cli::index` at `cli/mod.rs:852-863` from the engine's stats.

### D2. The scan (R5, R7, R11, R13-R16)

**Keeping the stopped state.** The repo vendors `ascent_macro` 0.8.0 with only the
`datalog-blowups` skill's timeout fix, through `[patch.crates-io]` in `Cargo.toml` (today
`Cargo.lock:469-472` takes it from crates.io). On a timeout the patched macro sets a flag,
shifts the last delta into total, breaks out of the SCC's loop, runs the SCC's epilogue (which
moves its relations back), and then returns `false`. With no limit (`Duration::MAX`) the new
checks never fire, so a fixpoint run is unchanged. The vendored crate says what differs from
upstream, and goes away once upstream takes the fix. A timed-out run now saves the partial
`assign` table and drains real stores after the stop, so its tail costs what a completed run
of that size costs.

A new `CondStores` method (trait at `mod.rs:1101-1119`, impl in `cond_stores!`, `:1131`),
`locals_rows_by_function(&self) -> Vec<(FunctionId, usize)>`, counts each function's rows.

- Memory stores: sum each `(function, variable)` group's length from `AlwaysSet` without
  visiting leaves. `AlwaysSet` (`cond_trie.rs:71`) gains a defaulted
  `group_lens(&self) -> impl Iterator<Item = (&K1, usize)>` (or a fold by `K1`); the default
  counts rows of `groups()`, and `LocalsIndCommon` (and its concurrent twin in
  `c_locals_trie.rs`) override it with the O(1) group lengths. Conditional rows are counted
  from the conditional map.
- LSM store: the default, one pass over `scan()`-ordered keys, reading only the function word.
- Accumulate into a `Vec<usize>` indexed by `FunctionId`, not a hash map, sized from the
  `IdMap`'s function count: ids are dense, handed out in order (`facts.rs:2146`), while
  `num_functions` (`mod.rs:2448-2454`) counts only functions with formals or external ones.
  The global frame (`GLOBAL_FRAME`, `facts.rs:972`, id `(1 << 28) - 1`) is counted apart: in
  the total, never reported.

`IndexConfig` gains a hidden `force_partial: Option<usize>` (`#[doc(hidden)]`, default `None`,
set through `cli::IndexOptions`, never a CLI flag) for R16's test. When set, a run that reaches
its fixpoint is treated as stopped (`reached_fixpoint` false in the stats, the profile, the
record and the notifications), and the value replaces R7's 1M-row floor. Every engine reaches
the same fixpoint, so the engine-equivalence tests use the same setting to check R15.

`run_engine!` calls it once, after the relation census (`mod.rs:2985-3037`) and before
`take_assign_like` (`:3088`), and only when `reached_fixpoint` is false. It selects the heavy
functions by R7 and stores them, with `total`, in a new `IndexStats` field
`heavy_functions: Vec<HeavyFunction>` (`HeavyFunction { function: FunctionId, name: String,
rows: usize }`; `IndexStats`, `mod.rs:580-604`). The same list, with names from `func_name`,
goes into `IndexProfile` as `heavy_functions` (`profile.rs:24-41`), so it reaches
`profile.json`. The scan's wall time is logged at `info`.

### D3. The notifications (R6, R8-R10)

Two descriptors in `ctadl-import/src/notifications.rs`, after `CTADL0113`:

- `CTADL0114.index-timed-out`, "Index stopped before its fixpoint". One message, `default`:
  "the index stopped at its {0} s limit before reaching a fixpoint; every result from it may be
  missing flows". Arguments: limit, then fixpoint seconds. Properties: `timeoutSecs`, and, when no function is
  heavy, `topSharePercent`.

> Superseded: merged as CTADL0114.index-stopped, messages timeout and memory-limit, property stopReason (#274).
- `CTADL0115.heavy-function`, "Function dominates the index". One message, `default`:
  "{0} holds {1} of {2} `{4}` rows ({3}%) when the index stopped after {5} s. To index without
  its body, losing every flow through it and the calls it makes unless a propagation model
  keeps them, add to a model file: {6}".

`cli::index` pushes them right after `push_zero_assignment_notes` (`cli/mod.rs:800`), with a
new `push_timeout_notes(&mut notes, &result.stats, &sites)`, from the stats D2 filled. The model
line is `format!("skip_analysis({});", quote(name))`, with `quote` from
`migrate.rs:1658` (moved somewhere shared if the dependency points the wrong way). The level of
`CTADL0114` is `warning`, so `cli::index`'s warning count (`cli/mod.rs:836-847`) points the user
at the file; `CTADL0115` is `note`, since it explains the warning rather than adding one.

The counts in `CTADL0115`'s properties depend on where the run stopped, which varies from run to
run. Two `ctadl diff-query` runs on two timed-out indexes of one project can differ there; the
docs say so (R4), beside the existing notes on non-determinism (N5).

### D4. What does not change (R5, R12)

The engine still extracts, and `cli::index` still saves and stamps, a timed-out index as today
(`mod.rs:3074-3144`, `cli/mod.rs:833-863`); with D2's macro fix, the stores it extracts from
now hold the running SCC's rows. `docs/spec.md` gains, in N3 or §4.5, that a
timed-out index says so in its notifications, and in N5 that its record holds the limit.

### D5. Fit with the access-path blowup work

The scan counts rows per function and names a model the user can already write; it does not
depend on how `locals` is shaped. Under that ticket's option B (caps per function) fewer runs
time out, and those that do still report where rows are. Under option C (two passes with a row
budget), D2's counts are the input that option needs. Under option A (shared label sets) the
row count becomes a count of logical rows; `locals_rows_by_function` is the one place to adapt.

## Concerns

All accepted in review 1 (2026-12-03).

- C1. **Flag or env var.** Accepted: (a). `ctadl index` and `ctadl go` take
  `--index-timeout <SECS>`, and `CTADL_INDEX_TIMEOUT_SECS` stays as a fallback the flag
  overrides (R1-R2), so the `datalog-blowups` skill's sweeps keep working.
- C2. **What a timed-out index is.** Accepted: (a). A timed-out index is still saved and
  readable, marked by R6's warning and R3's record, and `ctadl query` answers with the warning
  in its SARIF (R5); refusing a partial index unless given `--allow-partial-index` is left to a
  follow-up, if partial results get mistaken for complete ones.
- C3. **What counts as heavy.** Accepted with a 25% share threshold instead of the 10%
  recommended: a function is heavy at a share of at least 25% and at least 1M rows, at most 5
  are reported, and R6's notification carries `topSharePercent` when none is heavy (R7, R10).
  So immich's 11% function is no longer reported; every single dominant function of the
  motivating runs (38-98%) still is.
- C4. **Scan only on timeout?** Accepted: timeout only (R12). A run that reaches its fixpoint
  does no scan; D2 keeps the scan one method, so a fixpoint report is a small later change.
- C5. **Scan cost under `--lsm`.** Accepted: (a). Under `--lsm` the scan reads every `Always`
  key, logs its time, and is measured on the sqlite3 repro; counting by run file (option (b),
  an `lsm` crate change) only if it takes over a minute (R14).
- C6. **Only a timeout triggers it.** Accepted: timeout only (R12). Every motivating run ran
  out of memory, and a kill leaves nothing to scan; stopping the fixpoint at a memory limit
  (checked at the same iteration boundary through `phys_footprint`) and scanning then is out
  of scope here, a separate ticket.

Raised by the plan, accepted in review 3 (2026-12-03):

- C7. **A timeout drops the running SCC's relations** (Background). Accepted: (a), vendor
  `ascent_macro` 0.8.0 with only the timeout fix through `[patch.crates-io]` (R5, D2), rather
  than depend on a git fork or wait for an upstream release.
- C8. **The test-only stop.** Neither ascent nor the fix can stop after a given iteration, and a
  0-second limit stops before `locals` has a row. Accepted: (a), the hidden `force_partial`
  setting (R16, D2), rather than an iteration cap in the vendored macro.
