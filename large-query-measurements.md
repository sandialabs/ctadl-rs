# Large-query measurements

These are measurements of `ctadl query` on Android apps and Lua projects, taken on branch `perf-query-output`, on 2026-11-22. The aim was to find where query time goes on inputs large enough for search cost to matter. The raw data lives on `/Volumes/Shampoo`; every table names the files it came from.

Every run used a 128 GiB Mac with 20 cores and no swap. Times are `/usr/bin/time -l` wall/user/sys. Memory is `peak memory footprint` from the same report, unless a row says it comes from the memory guard. A query used `-m ~/proj/ct-bench/bench/suites/android-privacy.json` (Android) or `-m ~/proj/ct-bench/bench/suites/lua-openresty.ctadl` (Lua). Search sizes are the `QUERY_SIZES` line that `CTADL_QUERY_SIZES=1` prints.

## Binaries

| Name | Path | What it is |
|---|---|---|
| `ctadl` | `/Volumes/Shampoo/ctadl-cond-global-moves/bin/ctadl` | `eece88392` (main at #216), with SARIF written unbuffered |
| `ctadl-buf` | `/Volumes/Shampoo/ctadl-cond-global-moves/bin/ctadl-buf` | adds `3d989fd6b`: SARIF and report output buffered |
| `ctadl-paths` | `/Volumes/Shampoo/ctadl-agent-profile/bin/ctadl-paths` | adds `75433e852`: the human and agent profiles list only the taint that path reports read (`TaintEmit::Paths`) |

Indexes were built with `ctadl` and `--jobs=10`, on the parallel engine. Indexing is unaffected by the query changes.

## 1. Small inputs: where query time goes

The data is in `/Volumes/Shampoo/ctadl-cond-global-moves/runs/<input>/`: `store/`, `query.time`, `query.err` (`QUERY_SIZES`) and `results.sarif`. Each query used the human profile and the unbuffered `ctadl`.

| Input | Query wall | Peak | Search states | Labels | `taint` rows | Tainted instructions |
|---|---|---|---|---|---|---|
| FX-File-Explorer | 19.4 s | 1.8 GB | 326,032 | 11 | 174,211 | 81,971 |
| hummingbad | 9.2 s | 675 MB | 154,520 | 12 | 80,928 | 34,928 |
| vibleaker | 9.3 s | 619 MB | 32,164 | 12 | 19,724 | 9,431 |
| cajino_baidu | 6.1 s | 404 MB | 82,399 | 10 | 46,555 | 20,243 |
| remote_control_smack | 5.7 s | 550 MB | 37,609 | 13 | 22,114 | 12,028 |
| save_me | 4.2 s | 322 MB | 46,620 | 10 | 27,184 | 14,195 |
| xbot | 2.9 s | 294 MB | 10,505 | 10 | 6,383 | 4,244 |
| Kong 3.9.5 | 1.1 s | 181 MB | 5,323 | 1 | 2,416 | 845 |
| APISIX 3.21.0 | 1.2 s | 190 MB | 89,472 | 1 | 38,600 | 18,779 |

A `sample` of the FX query is at `/Volumes/Shampoo/ctadl-cond-global-moves/runs/FX-File-Explorer/query.sample`. Main-thread time breaks down as follows:
- writing SARIF: about 3.7 s, nearly all in `write` syscalls;
- `build_query_endpoints`: about 2.8 s;
- `IndexResult::try_load`: about 1.2 s, of which about 1 s is `Path::parse`;
- `Notifications::load`: about 0.5 s;
- `taint_search`: about 0.85 s.

## 2. Buffered SARIF output (`3d989fd6b`)

The data is in `/Volumes/Shampoo/ctadl-cond-global-moves/bufbench/<input>/`, as `ctadl.<i>.{time,sarif}` and `ctadl-buf.<i>.{time,sarif}` for i = 1..3, plus `diff.<i>.txt`. The script is `/Volumes/Shampoo/ctadl-cond-global-moves/bufbench.sh`. Each query used the human profile, and each figure is the median of 3 runs, alternating between the two binaries.

| Input | SARIF | Wall before → after | Sys before → after | User before → after |
|---|---|---|---|---|
| FX-File-Explorer | 18.1 MB | 20.35 → 9.99 s | 10.99 → 0.36 s | 10.55 → 9.62 s |
| hummingbad | 12.8 MB | 10.43 → 2.87 s | 7.37 → 0.19 s | 3.26 → 2.95 s |
| vibleaker | 12.5 MB | 10.37 → 3.42 s | 6.74 → 0.13 s | 3.69 → 3.53 s |
| cajino_baidu | 9.4 MB | 6.56 → 1.36 s | 5.07 → 0.10 s | 1.61 → 1.40 s |
| remote_control_smack | 7.3 MB | 6.23 → 2.06 s | 4.01 → 0.14 s | 2.30 → 2.12 s |
| save_me | 6.5 MB | 5.54 → 0.93 s | 4.50 → 0.07 s | 1.15 → 0.97 s |
| xbot | 3.7 MB | 3.39 → 0.94 s | 2.42 → 0.06 s | 1.07 → 0.98 s |
| Kong | 1.0 MB | 1.34 → 0.40 s | 0.93 → 0.04 s | 0.44 → 0.40 s |
| APISIX | 1.0 MB | 1.16 → 0.46 s | 0.72 → 0.08 s | 0.44 → 0.39 s |

`ctadl diff-query` reports IDENTICAL on all 27 pairs.

On the larger apps of section 3 (`<app>/unbuffered/` against the buffered run):

| Input | Unbuffered wall / user / sys | Buffered wall / user / sys |
|---|---|---|
| AccuWeather | 128.22 / 80.64 / 32.27 s | 94.89 / 77.23 / 2.43 s |
| Telegram v0 | 93.15 / 54.04 / 30.32 s | 65.56 / 58.06 / 2.10 s |

The buffered Telegram v0 run overlapped the libtmessages Ghidra import, and was sampled heavily.

## 3. Large APKs

The data is in `/Volumes/Shampoo/ctadl-large-apks/<app>/`:
- `store/`;
- `<proj>.index.{time,err,out,exit}` and `<proj>.query.{time,err,out,exit}`;
- `<proj>.results.sarif`;
- the samples: `<proj>.query.sample.N` (windows across the run) and `<proj>.query.search.sample` (started at the "matched N sources" log line, just before the search);
- `versions.txt`, which records what each version holds.

The scripts are in `/Volumes/Shampoo/ctadl-large-apks/`: `run.sh` (full apps), `variants.sh` (Dex only, then one native lib at a time), `pipeline3.sh` (the order of runs after the switch to that plan) and `import-lib.sh` (single-lib import). The phase summaries come from `tools/phases.py` and `tools/children.py`, and `run.log` and `variants.log` are the event logs.

The inputs come from `/Volumes/Shampoo/datasets/apps` (AccuWeather and Telegram 12.9.0, re-imported because the copies in `/Volumes/Shampoo/stores` are import format v15). Google-Chrome and org-wikipedia were copied from `/Volumes/Shampoo/ctadl-perf-shared-global/runs/base/<app>/store/imports`.

Versions:
- **v0** is the Dex only: `index <proj> app --no-native-libs`.
- **v1** is the Dex indexed with `--no-native-libs --summary <libproj>` against one small native lib that was indexed on its own.

Guards and caps:
- **Memory:** indexes ran under 100 GiB and imports under 20 GiB, with `CTADL_IMPORT_MEMORY=16G` and `_JAVA_OPTIONS=-Xmx16g`. A single-lib `-l pcode` import ignores `CTADL_IMPORT_MEMORY` (`ctadl-frontends/src/apk_native.rs:268`, as reported by the run's agent and not checked).
- **Wall clock:** 3 h per index, 2 h per lib indexed on its own, 2 h per query and 2 h per import.
- **Overshoot:** a polling guard can overshoot. One sample jumped by about 21 GiB.

### Index outcomes

| App / version | Native libs | Outcome | Wall | Peak |
|---|---|---|---|---|
| AccuWeather, whole app | both (small) | ok | 52.6 s | 7.18 GiB |
| org-wikipedia, whole app | all | killed by guard | 1,730 s | 118.63 GiB (guard) |
| org-wikipedia v0 | none | ok | 32.0 s | 5.16 GiB |
| org-wikipedia v1 | `libandroidx.graphics.path` | ok | 39.8 s | 5.41 GiB |
| `libmaplibre` alone | — | killed by guard | 1,643 s | 107.48 GiB (guard) |
| Google-Chrome, whole app | all | killed by guard | 758 s | 100.98 GiB (guard) |
| Google-Chrome v0 | none | ok | 46.9 s | 6.57 GiB |
| Google-Chrome v1 | `libchromium_android_linker` | ok | 50.1 s | 6.77 GiB |
| `libelements` alone | — | killed by guard | 809 s | 102.44 GiB (guard) |
| Telegram v0 | none | ok | 104.4 s | 17.64 GiB |
| Telegram v1 | `liblanguage_id_l2c_jni` | ok | 104.4 s | 18.03 GiB |
| `liblanguage_id_l2c_jni` alone | — | ok | 280.2 s | 42.58 GiB |
| `libtmessages.49` alone | — | hit the 2 h wall cap (exit 142) | 7,201 s | 86.02 GiB |

| Import | Wall | Peak |
|---|---|---|
| AccuWeather | 10.8 s | 0.91 GiB |
| Telegram, Dex only | 0.7 s | 0.01 GiB |
| Telegram `libtmessages.49` (Ghidra, 56,838 functions) | 984.0 s | 14.20 GiB |

### Queries

All used `ctadl-buf` with the human profile. "taint" and "tainted instructions" count the rows the search emits under `TaintEmit::Closure`, the only mode `ctadl-buf` has.

| App / version | Wall / user / sys | Peak | Search states | Searches | `taint` rows | Tainted instructions | `taint_edge` | `assign_like` | paths | sources |
|---|---|---|---|---|---|---|---|---|---|---|
| AccuWeather | 94.89 / 77.23 / 2.43 s | 7.71 GiB | **58,549,959** | 10 | 18,319,678 | 11,541,255 | 2,662 | 7,347,207 | 5,109,466 | 5,432 |
| org-wikipedia v0 | 54.24 / 43.88 / 1.58 s | 5.77 GiB | **32,866,535** | 10 | 13,550,627 | 6,896,567 | 1,032 | 5,206,784 | 3,097,276 | 3,443 |
| org-wikipedia v1 | 55.35 / 46.07 / 1.59 s | 5.84 GiB | 32,866,535 | 10 | 13,550,627 | 6,896,567 | 1,032 | 5,206,799 | 4,976,066 | 3,443 |
| Google-Chrome v0 | 33.40 / 29.33 / 1.03 s | 3.26 GiB | 7,155,398 | 10 | 2,458,612 | 1,182,648 | 1,907 | 6,621,463 | 6,731,052 | 6,342 |
| Google-Chrome v1 | 36.94 / 32.19 / 1.06 s | 3.40 GiB | 7,155,398 | 10 | 2,458,612 | 1,182,648 | 1,907 | 6,621,495 | 7,547,418 | 6,342 |
| Telegram v0 | 65.56 / 58.06 / 2.10 s | 4.86 GiB | 2,491,523 | 11 | 1,196,333 | 692,424 | 2,604 | 13,741,553 | 9,757,832 | 6,785 |
| Telegram v1 | 64.81 / 57.55 / 1.89 s | 4.85 GiB | 2,491,523 | 11 | 1,196,333 | 692,424 | 2,604 | 13,741,587 | 9,757,832 | 6,785 |

Telegram's v0 and v1 query exit codes were lost to a script bug. They are inferred from the logs, as `Telegram/NOTES` explains.

### Where the query's main-thread time goes

This is the share of main-thread samples by phase, as reported by the run's agent from `tools/phases.py`:

| App / version | `try_load` | Notifications | endpoints | `taint_search` | `write_sarif` |
|---|---|---|---|---|---|
| AccuWeather | 9 % | 3 % | 9 % | **60 %** | 0.1 % |
| org-wikipedia v1 | 14 % | 4 % | 10 % | **49 %** | 0.2 % |
| Google-Chrome v1 | 32 % | 18 % | 23 % | 19 % | 0.3 % |
| Telegram v1 | 35 % | 20 % | 28 % | 11 % | 0.3 % |

What makes up `taint_search`:
- **Large searches (AccuWeather, org-wikipedia):** about 73–78% is `find_annotated_paths_from_set`, BTreeMap inserts are about 8% and a sort is 6–9%, while `TaintSearchGraph::new` is about 2%.
  - In AccuWeather, 73% of the path search is the lazy successor function. Within that function, most of the time is its own; the rest is `Vec` growth (11%), `FlowVariable::call_actual` (10%), `Path::concat` (10%) and `InsnSiteId` conversion (8%).
- **Telegram v0:** about 7.4 s in all, at about 1.55 ms per sample. Of that, the graph build is about 3.4 s, the path search about 2.3 s and freeing the graph about 1.2 s.

### Search size per label, org-wikipedia v0

This comes from `RUST_LOG=ctadl_ascent::query_engine::search=debug`, in `/Volumes/Shampoo/ctadl-agent-profile/paths/wiki-debug.err`:

| Label | Source endpoints | States | Sink vertices reached |
|---|---|---|---|
| IntentData | 225 | 10,888,075 | 43 |
| DatabaseData | 23 | 10,857,570 | 40 |
| DbData | 6 | 10,839,032 | 40 |
| UserInput | 35 | 230,955 | 3 |
| LocationData | 23 | 21,276 | 3 |
| DeviceData | 228 | 12,329 | 1 |
| FileData | 64 | 12,143 | 35 |
| ReflectionData | 68 | 4,798 | 55 |
| AssetData | 7 | 319 | 0 |
| ContactData | 1 | 38 | 0 |

The three large searches start from different endpoints, but each explores about 10.85M states, which suggests they cover the same region of the program. AccuWeather follows the same pattern: four searches of 12.8M–16.4M states each.

## 4. Agent profile: listing only the taint path reports read (`75433e852`)

The data is in `/Volumes/Shampoo/ctadl-agent-profile/`:
- `base/<input>/` is `ctadl-buf` and `paths/<input>/` is `ctadl-paths`. Each holds `time`, `err` (`QUERY_SIZES`) and `results.sarif`, and `paths/` also holds `diff.txt`.
- The script is `baseline.sh <bin> <tag>`.
- The sample is `paths/wiki.sample`, from `ctadl-paths` on org-wikipedia v0.

Each input was run once with the agent profile.

| Input | Wall before → after | User before → after | Peak before → after | `taint` rows before admission | Held (`reached`) states | `diff-query` |
|---|---|---|---|---|---|---|
| Kong | 0.55 → 2.50 s* | 0.45 → 0.49 s | 0.12 → 0.11 GiB | 149 | 2,267 | IDENTICAL |
| APISIX | 0.59 → 0.39 s | 0.42 → 0.37 s | 0.13 → 0.09 GiB | 239 | 38,361 | IDENTICAL |
| xbot | 1.14 → 1.09 s | 1.04 → 1.15 s | 0.23 → 0.23 GiB | 808 | 5,575 | IDENTICAL |
| cajino_baidu | 1.50 → 1.42 s | 1.33 → 1.47 s | 0.31 → 0.29 GiB | 4,362 | 42,193 | IDENTICAL |
| FX-File-Explorer | 10.75 → 9.53 s | 10.37 → 9.96 s | 1.34 → 1.31 GiB | 8,182 | 166,029 | IDENTICAL |
| org-wikipedia v0 | **43.08 → 30.29 s** | 42.66 → 30.57 s | 5.00 → 4.34 GiB | 7,377 | 13,543,250 | IDENTICAL |
| Telegram v0 | 55.45 → 50.26 s | 53.40 → 51.67 s | 4.84 → 4.75 GiB | 13,706 | 1,182,627 | IDENTICAL |

\* Kong's wall time is noise: its user time barely changed.

On org-wikipedia, after the change, the remaining 30 s divide like this (`paths/wiki.sample`):
- `taint_search`: about half;
- `IndexResult::try_load`: about 5–6 s, of which `schema::paths::try_load` is about 4 s, mostly `Path::parse`, and `schema::assign::try_load` is about 1.5 s;
- `build_query_endpoints`: about 2.5 s.

## 5. Related measurements

- **Conditional global-to-global summaries:** none on any of nine inputs. The data is in `/Volumes/Shampoo/ctadl-cond-global-moves/runs/<input>/dump/` (relation dumps from `CTADL_DUMP_RELATIONS`). The analysis script is `/Volumes/Shampoo/ctadl-cond-global-moves/analyze.py`, and the results table is in `PERFORMANCE.md`, under "Store global-to-global moves separately".
- **Group-size sweep** (`cargo bench -p ctadl-index --bench locals_trie`): the output is in `/Volumes/Shampoo/ctadl-cond-global-moves/locals_trie_bench.txt`, and the table is in `PERFORMANCE.md`, section 6.

## Caveats

- **Runs during the libtmessages import:** the AccuWeather and Telegram v0/v1 re-queries, and org-wikipedia's v0/v1 index and query, ran while the Ghidra import was going (17:55–18:12). Their wall times are noisy, so rely on user and sys.
- **Caps that differed:** Telegram v0's buffered re-query ran under a 95 GiB cap. The first three full-app attempts (AccuWeather, org-wikipedia, the first Chrome attempt) used `~/proj/ct-bench/bench/memguard.sh`, and the rest used `~/.claude/skills/memory-guard/memguard.sh`.
- **Section 4 is not a benchmark:** each binary ran once per input. The org-wikipedia speedup (12.8 s on 43 s) is far larger than the noise, but the small inputs' differences are within it.
- **Not run:** VLC-for-Android.
