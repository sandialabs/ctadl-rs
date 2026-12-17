# BYODS layouts for the simple engine's heavy relations - Do-NOT-MERGE

Goal: change only how relations are stored and indexed, so that the
`diff-index` output stays identical and the rule text in `analysis.rs` and
`deep.rs` stays as it is. Staging relations (`raw`, `open_guard`,
`guard_alt`) may hold different rows. Nothing here was rerun. The evidence is
the stored runs under `/Volumes/Shampoo/blowups/simple-perf`, the vibleaker
relation dump `vib-instr-dump/dump` (same 13.59 M `points` rows as the
current runs), the index list Ascent embedded in the release binary
(`/Volumes/Shampoo/cargo-target/ctadl-index-simplify/release/ctadl`, built
after `4ff8bcded`), and the legacy engine on `main`.

**Status.** Landed: §5.1 (`80899300c`), the keyed deep string rule
(`fc842e29a`), §4.1 (`35a9bbe43`), §4.2 (`148cc9f84`, `f50e7f806`), §4.5
(`e73b75b81`, `b2ce1fc6f`), §4.4 (`a3d1f715a`), §4.3 (`22682aa43`), §4.8
(`b577a1878`), keyed offset congruence (§5.4, `aa1ae2fb1`), and `-j` setting
the fixpoint's threads, 4 by default (`f6d71f4b1`). Sections 1–3 describe the
layout before §4.1, with line numbers as of `871c618dc`. Every change here must pass §7.

## 1. Which indices Ascent builds, and why

How `ascent_macro` 0.8 picks indices (`third_party/ascent_macro/src/ascent_hir.rs:336-484`):

- **An index is the set of columns bound when the clause is reached.** A
  column counts as bound if it holds a variable that is already grounded,
  including one from an earlier `let`, or any non-variable expression.
  `?PtVal::Path(w)` and `_` bind nothing. So
  `let recv = …, points(m, recv, ?PtVal::Tag(l), cs)` uses `points [0,1]`,
  and a clause that comes first in its body uses `[]` (`*_indices_none`).
- **Simple join.** If the first two body items are plain clauses, the first
  is re-indexed on the variables it shares with the second. At run time
  Ascent iterates whichever side has the smaller `len_estimate()`
  (`ascent_hir.rs:462-482`, `ascent_codegen.rs:905-925`). So
  `len_estimate` steers join order: a new layout must keep its meaning
  (rows or groups) or joins will flip.
- **Semi-naive versions.** A rule with two dynamic clauses runs as
  `[Delta, Total+Delta]` and `[Total, Delta]` (`ascent_mir.rs:323-336`).
  `Total+Delta` is a `RelIndexCombined` over both
  (`ascent_codegen.rs:1348`).
- **Every index exists in all three versions** (`total`, `delta`, `new`)
  and is merged every iteration, whether or not any rule reads that
  version (`ascent_codegen.rs:471-516`). Indices read only through
  `delta` still keep a full copy in `total`.
- **Head insert.** A derived row checks `contains_key` on the full index of
  `total` and of `delta`, then calls `insert_if_not_present` on the full
  index of `new`. If that succeeds, Ascent pushes the row to the relation's
  field (`rel!`) and calls `index_insert` on every index of `new`
  (`ascent_codegen.rs:1229-1238`).
- **Shared storage: `rel_ind_common`.** Each relation version has one
  `__<rel>_ind_common` value (`ascent_codegen.rs:28-37`). Every index and
  the full index reach it through
  `ToRelIndex::to_rel_index(&self, &common)` /
  `to_rel_index_write(&mut common)`, and under `ascent_par!` writes get
  `&common`, so it needs interior locking (`ascent_codegen.rs:1340-1381`).
  The common value is merged before that relation's indices
  (`ascent_codegen.rs:471-475`). An index can therefore be a zero-sized
  view whose merge does nothing. `ascent-byods-rels`' `eqrel` works this
  way, and so did main's `locals`.
- **The provider sees the whole index list.** `rel_ind!` receives the
  literal column list (`[0, 1]`) along with every index list of the
  relation, so a provider can pick a layout per index by `macro_rules`
  matching. Main's `cond_trie` does exactly this, and an index it does not
  offer is a compile error, which is a useful guard. The `rel!` field can be
  a counter (main's `CountingVec`, `ascent-byods-rels`' `FakeVec`).

### The heavy relations' indices before §4.1

From the release binary's rule summaries. "δ only" means no rule reads that
index's `total`.

| relation | rows, vibleaker / hummingbad | indices | note |
|---|---:|---|---|
| `points` | 13.6 M / 7.25 M | `[0_1]`, `[0]`, `[]` | `[]` total read once: offset congruence, `analysis.rs:492-498` |
| `edge` | 1.67 M / 1.93 M | `[0_1]`, `[0_2]`, `[2]`, `[]` | `[]` δ only |
| `path_used` | 1.32 M / 1.44 M | `[]` | δ only, so `total` matters only for dedup |
| `root_key` | 0.84 M | `[0_1]`, `[]` | `[]` δ only |
| `points_key` | 0.84 M | `[0_1]` | same content as `root_key` (deep rules); dropped in `80899300c` |
| `store_at` | 1.19 M / 1.70 M | `[0_1]` | |
| `edge_ext`, `key_prefix`, `used_prefix`, `pub_src`, `arg_store_at` | 0.4–1.2 M each | `[0_1]` | one index each |
| `arg_points` | | `[]` | δ only |
| `raw` | 47 K vib; 4.3 M partial xbot (15.4 M recorded) | `[]` | `total` read only by the discharge rule (`analysis.rs:831-833`) |

`points [0]` comes from `pub_points <-- out_root(p, ab, t), points(p, a, v, cs)`
(`analysis.rs:616`). It is a simple join on `p` alone, and each `out_root`
row walks all of `p`'s points. It also comes from the frame rules, which join
on `global_frame`.

### What one `points` row cost before §4.1 (`lat.rs` at `4ff8bcded`)

`lat.rs` gave every index its own copy (`LatFull` `lat.rs:160`, `LatIndex`
`lat.rs:212`; the commit says "no special indexing yet"), plus the
`LatVec` field (`lat.rs:370`), which keeps both `Vec<row>` and a
`Map<key, usize>`. Type sizes: `Proc` 4 B, `AccessPath` 16 B (8 + 4 +
padding), `PtVal` 24 B, `Conds` 16 B (fat `Arc`). `Conds::always()` makes a
new `Arc` on every call (`cond.rs:721`).

| copy in `total` | layout | ≈ bytes/row (hashbrown at about 1.5× load slack) |
|---|---|---:|
| full | `Map<(Proc,AP,PtVal), Conds>` | ~95 |
| `[0_1]` | `Map<(Proc,AP), Map<PtVal,Conds>>`; 73% of keys hold one value, but an inner table holds at least 4 buckets | ~80 |
| `[0]` | `Map<Proc, Map<(AP,PtVal),Conds>>` | ~85 |
| `[]` | `Map<(), Map<(Proc,AP,PtVal),Conds>>` | ~95 |
| field `LatVec` | `Vec<64 B row>` + `Map<48 B key, usize>` | ~165 |
| `Conds` `Arc` | shared by the copies of a row | ~32 |

That comes to about 550 B per row, or roughly 7 GB for vibleaker's
`points`. This is an estimate from type sizes, not a measurement: no stored
run records bytes per relation, and the stored 6.0 GiB vibleaker peak is from
`832c3588b`, which still used Ascent's own lattices. Even so, `points` is
most of the peak, and four of its five copies are redundant.

## 2. What the stored data says about `points` and `edge`

From `vib-instr-dump/dump/points.tsv` (scripts in the session scratchpad;
about 40 s each):

- **Almost every row is unconditional.** 99.9% of `points` rows are
  `{true}`; `simple-performance.md` records 97% on noto. In `edge` it is
  72%, and the conditional rows repeat: one `Conds` value appears on 57 K
  edge rows.
- **Groups are small.** There are 844 K `(p, a)` keys, 16.1 rows per key on
  average, but 73% of keys hold one value and 90% hold at most four.
  Distinct values: 205 K.
- **Points-to sets repeat.** The 844 K keys hold only **208 K distinct
  sets**, and those sets total **437 K elements, 3.2% of the rows**.
  Counting distinct sets per function instead gives 3.8%: nearly all the
  sharing is within one function. The protobuf hub dominates (39
  `zzai$*;->zzc` functions hold 10.7 M rows; one 327-value set is shared by
  3 349 keys). Without those functions it is still **16% per function**,
  about a 6× reduction.
- **`edge` groups are tiny.** 1.67 M rows over 745 K `(p, sup)` and 781 K
  `(p, sub)` keys, about 2.2 per key either way.

## 3. What main's `locals` store did, and how it carries over

Main's `cond_trie::locals` over `locals_trie` (all `path:line` on `main`):

1. **One store, indices as views.** The `ind_common` is the only real
   storage. `[]`, `[0,1]` and `[0,1,2]` are zero-sized views
   (`locals_trie.rs:683-715`), their merges do nothing, and the relation
   field is a `CountingVec` (`locals_trie.rs:157-198`). The documented
   reason: the default provider would store each tuple about 6 times
   (`locals_trie.rs:3-10`). → **Applies directly.** It is the largest and
   safest win here (§4.1).
2. **Unconditional and conditional halves** (`cond_trie.rs:159-170`). An
   `Always` row stores no condition, and reads hand back a static `ALWAYS`
   (`cond_trie.rs:56`). Only conditional rows sit in a side map, and a join
   that reaches `Always` moves the row over. This cut peaks 3–6× on
   firmware (`e1ad45c2d`). → **Applies:** 99.9% / 97% of `points` and 72%
   of `edge` are `{true}`.
3. **Group regimes** (`path_group.rs:43-55`). One inline leaf, then a flat
   small set up to 64, then a map by path. The commit reports that in the
   nested layout 53% of bytes were inner-map overhead and 13% were data
   (`locals_trie.rs:14-24`). → **Applies:** 73% of `points` keys and most
   `edge` keys hold one row. Inner hashbrown tables are the overhead
   `lat.rs` pays now.
4. **4-byte handles** (`fad6af6a2`: store 2.61 → 1.41 GB). → **Partly
   applies.** `Path` is already 4 B, but `PtVal` is 24 B and `Conds` is a
   16 B `Arc`. A provider can intern values to `u32` internally and still
   hand Ascent `&PtVal` from an append-only arena.
5. **The layout per index is chosen by matching index lists in
   `rel_ind!`**, and an index the provider does not offer fails to compile.
   → **Applies**, and it turns "a rule edit added an index" into a compile
   error instead of a silent extra copy.
6. **What main did not need:** two key orders in one relation (`edge`),
   sharing of whole points-to sets, and the guard queue.

## 4. Suggestions, in order of payoff over risk

### 4.1 `lat` v2: the store is the `ind_common`, and every index is a view — done (`35a9bbe43`)

**Landed as proposed below, except:**
- **Non-prefix indices keep their own copy.** `edge [0_2]`, `edge [2]` and
  `edge_at_offset [1]` aren't prefixes of the primary key. They still copy
  rows as before; §4.4 covers `edge`.
- **The top value is stored as no value.** A group keeps its always keys as
  one key, a short list or a set, and other keys with their `Conds` in a side
  map made only when needed.
- **A per-thread top for reads.** A view hands out `&Conds` for always rows
  from a per-thread leaked `Conds::always()` (`LatTop::top`, `cond.rs`).
  With one shared value, every derivation from such a row cloned one `Arc`,
  and hummingbad at -j 4 took twice its serial time.
- **Parallel reads.** Under `ascent_par!` a large group is read in parallel.
- **The field and row collection.** The field (`LatRel`, `CLatRel`) counts
  rows and holds seeds. `collect_lat_rows` moves the rows into it after a run;
  the engine, `run_hybrid*`, the parallel `run_until` and the report call it.
- **Indices are picked from each relation's index list** by the provider's
  macros; an unknown list fails to compile.

**Check.** The 8 TaintBench apps and vibleaker, serial and -j 4, all reached
their fixpoint. Against `871c618dc`, `diff-index` is IDENTICAL and every
relation dumps the same set, `raw` and the staging relations included. New
-j 1 against -j 4 is IDENTICAL too.

| app | j | fixpoint s, before → after | peak GiB, before → after |
|---|---|---|---|
| vibleaker | 1 | 23.4 → 11.2 | 12.5 → 3.6 |
| vibleaker | 4 | 19.1 → 9.2 | 12.8 → 3.9 |
| hummingbad | 1 | 38.9 → 22.9 | 9.5 → 3.1 |
| hummingbad | 4 | 28.1 → 19.7 | 10.0 → 3.3 |
| remote_control_smack | 1 | 44.1 → 26.5 | 5.2 → 2.7 |
| remote_control_smack | 4 | 65.3 → 51.1 | 5.7 → 2.7 |
| cajino_baidu | 1 | 4.9 → 3.0 | 2.6 → 1.3 |
| cajino_baidu | 4 | 3.9 → 2.5 | 2.5 → 1.3 |

The runs have been deleted.

The proposal as written:


Applies to every `#[ds(crate::lat)]` relation. It is the same pattern as
`eqrel` and main's `locals`.

- **`ind_common`** holds `Map<GroupKey, Group>`, keyed by the relation's
  primary index columns (the longest index list, e.g. `[0,1]` for
  `points`). Each `Group` has an unconditional half (`One(v)`, a flat small
  set, or a set) and an optional conditional side map `v → Conds`.
- **Indices:**
  - full index: probe the group, then the value;
  - `[0_1]`: the group;
  - `[]`: iterate the groups. This makes `[]` free, including the δ-only
    `[]` indices of `edge`, `path_used`, `root_key` and `arg_points`, whose
    `total` copies are never read today.
- **A prefix of the primary key** (`points [0]`) needs the groups for `p`:
  either nest `Map<Proc, Map<AccessPath, Group>>`, or keep a per-`p` list
  of keys. Nesting by `p` also gives the shard key for `ascent_par!`
  (below).
- **Merges.** Index merges do nothing. Only the common merges, keeping
  today's semantics: `delta` holds the rows whose value grew, each with its
  whole value (`lat.rs` module doc).
- **The field** becomes a counter. A `HybridAnalysis` method in
  `analysis.rs` (the generated `__points_ind_common` field is private to
  that module) collects the rows after a run, for `report.rs`, `stats.rs`,
  `deep.rs` and the dumps. The patched macro already moves totals back on
  timeout (`third_party/ascent_macro/CTADL.md`), so partial dumps keep
  working.
- **Keep `len_estimate` meaning what it does today.** `LatIndex` reports
  the number of keys (`lat.rs:310`), and the simple joins on `points`
  (closure `analysis.rs:459-460`, frame read) choose their side by it.
- **`ascent_par!`:** shard the common by the group's hash, as `lat.rs`
  already does per index (`6e10ce6a3`), with writes locking one shard. With
  one store instead of four, the parallel merge has a quarter of the
  work.

Rough effect: `points` goes from ~550 B/row to roughly 30–40 B/row (a 4-byte
value id plus a share of the group and key overhead, with no `Conds` per
row). One insert per derived row replaces five: full, three indices and the
field.

### 4.2 A generic `grouped` provider for the plain projections — done (`148cc9f84`, `f50e7f806`)

**Landed** as `grouped.rs`, a separate module that reuses `lat.rs`' group
regimes, sharding and row collection. `lat`'s `Common` is tied to a lattice
last column, so the two weren't merged into one. It covers 30 relations, all
with one keyed index plus at most `[]` (those with only `[]` are grouped by
column 0): `eff_direct`, `crit_origin`, `dispatch_classes`, `crit_dispatch`,
`decisive_slot`, `decisive_key`, `formal_ty`, `path_used`, `call_in`,
`pub_root`, `demand`, `witness`, `witness_const`, `frame_key`,
`frame_offset_key`, `global_store`, `root_key`, `out_key`, `key_prefix`,
`used_prefix`, `open_guard`, and in `deep.rs` `deep_summary`, `deep_assign`,
`deep_str_at`, `deep_under`, `deep_above`, `deep_out`, `site_out`,
`site_nest`, `site_dst`. Left on Ascent's provider: one-column relations,
`raw` (§4.6), and those with two keyed indices (`crit_sig`, `out_root`,
`demand_arg`). `len_estimate` matches Ascent's: groups for the keyed index,
rows for the full index, 1 for `[]`.

**Check.** On all 9 apps, -j 1 and -j 4, all reached fixpoint. Against
`35a9bbe43` (the §4.1 runs), `diff-index` is IDENTICAL and every relation
dumps the same set; new -j 1 against -j 4 is IDENTICAL too. Peak drops
7–28% (hummingbad 3.0 → 2.6–2.7 GiB, vibleaker 3.7–3.9 → 3.3). Fixpoint time
is unchanged within noise when base and new run back to back (hummingbad -j 1
~24.5 s both; vibleaker -j 1 ~12 s both). Walking `deep_assign`'s `[]` costs
about 0.2 s more on hummingbad -j 1 (groups instead of one flat list). The
runs have been deleted. `lat`'s shard pick under `ascent!` no longer hashes the
group key, as `grouped` already did.

The proposal as written:

`store_at`, `edge_ext` (lattice), `key_prefix`, `used_prefix`, `root_key`,
`pub_src`, `out_key`, `arg_store_at` and `path_used` each have
exactly one keyed index, plus `[]` at most. Ascent's default provider keeps a
`Vec<row>`, a full `HashMap<row, ()>` and `HashMap<K, Vec<V>>`
(`ascent-0.8.1/src/internal.rs:20,90`), which is three copies.

One provider, keyed by the relation's single index, serving that index, `[]`
and the full index, with a counter for the field, brings this to one copy.
Together these relations hold about 1.7× `points`' row count across the
benchmarks (by the earlier table: `path_used` 11.5 M, `root_key` /
`points_key` 7.5 M each, `edge_ext` 6.9 M, …; `points_key` has since been
dropped).

The lattice version (`store_at`, `edge_ext`, `pub_src`) is §4.1's provider,
so both can be one crate module parameterized by the group columns. Since
`35a9bbe43`, the lattice ones already keep one store.

### 4.3 `points`: interned values and shared points-to sets — done (`22682aa43`)

**Landed** as `ptset.rs`, a provider used by `points` alone, reusing `lat`'s
groups and shards.
- **`total` only.** Each `(p, a)` group is `Empty`, `One(value id)` or
  `Many(set id)`; a set is a sorted `u32` slice, hash-consed in a per-shard
  arena owned by the provider (freed with the run, so nothing goes through
  `immortal` and `tests/interning.rs` is unaffected). Dead sets are compacted
  when the arena has doubled since the last compaction. `delta` and `new` stay
  `lat`'s groups, so `delta` gets the same rows it did under `lat`.
- **Merge memo** `(old shared set, added) → new set`, cleared after each merge.
- **Shards are keyed by `p`** under `ascent_par!`. Keying by `(p, a)` broke
  sharing (10–11 M set elements against 0.4 M at -j 1) and was slower.
- **`len_estimate`** keeps its meaning: groups for `[0, 1]`, `p`s for `[0]`.
- Sizes at -j 1: hummingbad 7.25 M rows, 905 K keys, 35.8 K sets, 439 K set
  elements; vibleaker 13.6 M rows, 850 K keys, 27.9 K sets, 394 K elements.
  The sets are ~2 MB, so most of the remaining peak is elsewhere (the key
  map, and the row `Vec` built by `collect_lat_rows` after the run).
- **Cost: +3–8% fixpoint at -j 1**, consistent over back-to-back reruns, none
  at -j 4. Ascent's check that `total` already holds a derived row now hashes
  the value and binary-searches the set: ~13% of fixpoint in a sample, against
  ~3% under `lat`.

**Check** (on top of §4.4, against `bd45d1492`): all 9 apps, -j 1 and -j 4,
reached fixpoint; `diff-index` IDENTICAL, every dump the same set, new -j 1
against -j 4 IDENTICAL. §4.3 alone against the same base passed the same
checks. Fixpoint s and peak GiB, base → §4.3 + §4.4 (one pass, loaded machine):

| app | j | fixpoint s | peak GiB |
|---|---|---|---|
| hummingbad | 1 | 19.7 → 21.5 | 2.49 → 1.96 |
| hummingbad | 4 | 14.3 → 14.8 | 2.46 → 2.02 |
| vibleaker | 1 | 10.2 → 11.1 | 3.07 → 2.13 |
| vibleaker | 4 | 8.6 → 8.3 | 3.06 → 2.42 |
| remote_control_smack | 1 | 24.1 → 25.5 | 1.91 → 1.67 |
| remote_control_smack | 4 | 50.9 → 51.9 | 1.92 → 1.72 |
| cajino_baidu | 1 | 2.9 → 3.0 | 0.94 → 0.76 |
| save_me | 1 | 3.3 → 3.5 | 0.95 → 0.82 |

The proposal as written:


The §2 numbers point to the classic remedy: hash-consed points-to sets.
Keys point at an interned, immutable set, and keys with equal sets share it.
(Barbar and Sui, "Hash Consed Points-To Sets", SAS 2021, is the reference.)

- **`total`:** `(p, a) → SetRef`. `SetRef` is either `One(value id)`
  inline (73% of keys) or the id of an interned sorted `u32` set held in a
  per-shard arena. The conditional half stays a side map (0.1% of rows).
- **`delta` and `new`:** ordinary small groups. They are read by key, and
  Ascent iterates them row by row.
- **Merge:** for each key in `new`, compute `old ∪ added` and intern it.
  Memoize `(old set, added) → new set` for the merge, so the thousands of
  keys that receive the same additions to the same set cost one union.
  Without the memo, growing a 300-value set means each key copies 300
  elements.
- **`contains_key`:** look up the key, then find the value in the set
  (binary search).
- **Index reads** hand Ascent `&PtVal` from the value arena and `&ALWAYS`.
- **Sharding:** shard and intern by `p`. Sharing across functions adds
  almost nothing (3.2% vs 3.8%), so no cross-shard interner is needed.

Expected size for vibleaker's `total`: about 845 K keys × ~24 B + 437 K set
elements × 4 B + 208 K set headers + 205 K values × 24 B, which is tens of
MB, against gigabytes now. Without the hub the ratio is about 6× better than
§4.1 alone.

Two limits. First, this does not reduce time: Ascent still enumerates every
`(p, a, v)` row in the closure (`analysis.rs:459-460`). That is the "volume,
not rescans" hot spot, and no layout removes it while the rules stay as
they are. Second, it is the most complex item, so do it after §4.1 and only
if memory still matters. It also needs `stats.rs`' heavy-function count and
the dumps to iterate through the sets.

### 4.4 `edge`: two key orders over one store — done (`a3d1f715a`)

**Landed** as `lat/edge.rs`, a child module of `lat`.
- **Primary** `(p, sub) → Group<sup>`, `lat`'s store, serving the full index,
  `[0, 2]` and `[]`.
- **Secondary** `(p, sup) → subs`, **with the `Conds` handle stored inline**
  (4 B per row), not looked up in the primary: the lookup made the
  `global_store` rule 3.3 → 16.7 s and hummingbad -j 1 19.7 → 33.8 s. The
  merge keeps the inline values current; a debug build checks after each
  merge that the secondary holds exactly the rows of `delta` and `total`.
- **`[2]` in full, as a view:** `sub → p` of each group, one entry per group,
  rebuilt like `points [0]`'s list. The global-rooted invariant isn't needed.
- **`edge_at_offset [1]`** keeps its copy (offsets are rare in dex; unmeasured).
- **Shards are keyed by `p`**, so a row's two keys land in one shard.
- **`len_estimate`:** groups per index, distinct `sub`s for `[2]`.

**Check.** Against `bd45d1492`, all 9 apps, -j 1 and -j 4, reached fixpoint:
`diff-index` IDENTICAL, every dump the same set, new -j 1 against -j 4
IDENTICAL. Peak drops 5–21% (hummingbad -j 1 2.49 → 2.09 GiB, vibleaker -j 1
3.07 → 2.79); fixpoint time unchanged within noise back to back (hummingbad
-j 1 19.9 → 19.3 s, vibleaker -j 1 10.6 → 9.8 s).

The proposal as written:


`edge` needs `(p, sup)`, `(p, sub)` and `sub` alone. A layout that serves
all three:

- **Primary:** `(p, sub) → Group<sup>` with the unconditional and
  conditional halves (`[0_2]`, full index, and `[]` as iteration).
- **Secondary:** `(p, sup) → small set of sub` (`[0_1]`). The
  condition is looked up in the primary, and it is `ALWAYS` for 72% of
  rows.
- **`[2]`, by `sub` alone:** read only by `frame_edge`
  (`analysis.rs:963`), whose key `k` is always a prefix of a frame
  `points` key, which is global-rooted. The index only needs rows whose
  `sub` is global-rooted, which is far fewer.
  - This builds a rule invariant into the provider.
  - Make it `debug_assert!` on lookups, or skip it and keep a full `[2]`.

`edge` is about an eighth of `points`, so this matters after §4.1 for
memory, and for `ascent_par!` merge time.

### 4.5 Conditions: intern them, and join them in batches — done (`e73b75b81`, `b2ce1fc6f`)

**Landed.**
- **Interning (`e73b75b81`).** `Cond` is an optional `GuardsId` and `Conds` a
  `NonZeroU32`, both `immortal::id_handle!` interners with 64 shards. Never
  and always are reserved handles, so `Conds::always()` is a `const`, and
  `LatTop::top` is now one static. `Conds::and` is memoized in a lock-free
  cache per `CondMode`. `Cond` is still ordered by its guards, not by handle.
  The condition interners are not frozen ones, so `tests/interning.rs` is
  unchanged; their sizes go to `profile.json` `memory.interned` as `Cond` and
  `Conds`.
- **Batched joins (`b2ce1fc6f`).** `lat`'s `new` collects a row's incoming
  conditions and joins them once at the merge (one minimization in DNF).
  Cartesian mode still joins one at a time, since its result can depend on
  order. The join itself is not memoized.
- **Cost: interned conditions are never freed.** On the 9 apps the interners
  hold 100–30 K entries (2–8 MB). On xbot at 300 s they reached 25.6 M `Cond`
  entries, 11.3 GiB: the distinct conditions of `raw` rows, which `raw` holds
  anyway, but that memory stays if `raw` later drops rows (§4.6).

**Check.** Against `f50e7f806` (§4.2's runs), on all 9 apps, -j 1 and -j 4,
all reached fixpoint: `diff-index` IDENTICAL, every relation dumps the same
set, new -j 1 against -j 4 IDENTICAL.

| app | j | fixpoint s, before → after | peak GiB, before → after |
|---|---|---|---|
| hummingbad | 1 | 27.1 → 20.8 | 2.62 → 2.53 |
| hummingbad | 4 | 20.8 → 13.7 | 2.73 → 2.55 |
| vibleaker | 1 | 13.2 → 9.8 | 3.34 → 3.10 |
| vibleaker | 4 | 10.4 → 7.9 | 3.28 → 3.19 |
| remote_control_smack | 1 | 28.4 → 24.5 | 2.06 → 1.94 |
| remote_control_smack | 4 | 52.6 → 50.9 | 2.12 → 1.90 |

The "before" times were taken under load (back to back, §4.2's base and new
were both ~24.5 s on hummingbad -j 1 and ~12 s on vibleaker -j 1). The runs
have been deleted.

xbot, -j 1 against `35a9bbe43`, no dumps (neither reaches fixpoint): to
iteration 45 of the main SCC, 137.6 s / 16.5 GiB before, 91–93 s / 9.3–9.7 GiB
after. `points <-- raw` 20.9 → 7.3 s, `edge <-- raw` 77.9 → 53.4 s. (Runs
deleted.)

The proposal as written:

- **Interning.** Hash-cons `Cond` and `Conds` to 4-byte ids, as main's
  `DecisionSet` does (`decision.rs:7-11` on main). Make `Conds::always()` a
  constant, not a fresh `Arc` per call (`cond.rs:721`), and memoize `and`.
  Since §4.1, reads of always rows already share a per-thread value
  (`LatTop::top`). Making it one global constant would bring back the
  cross-thread `Arc` contention that one fixed.
  This touches `cond.rs`, not the rules.
- **Batched joins.** `Conds::join_mut` rebuilds the antichain on every
  growth (`cond.rs:874-882`), so a fact that receives many conditions in one
  iteration pays quadratically. That is the per-row cost
  `simple-performance.md` names for closing `raw` on xbot (165 s into
  `points`). In the provider's `new`, append incoming conditions
  unminimized; check coverage against `total` and `delta` only; minimize
  once per fact at merge. The joined value is the same, because the join is
  associative and commutative.

### 4.6 `raw` as a worklist provider

The rules read `raw` as follows: `open_guard` and the three closing rules
read only `delta`. The discharge rule (`analysis.rs:831-833`) reads
`total`, and only rows with an open guard (`first_open` is `Some`), which
closed rows never satisfy.

- **Closed rows never enter `total`.** A raw provider can keep them in
  `delta` for their one iteration and then drop them. Its full index then
  no longer dedups them, so a closed row derived again is closed again into
  `edge`/`points`, where it is absorbed. Same results; `raw` dumps shrink.
  In the vibleaker dump 13% of `raw` rows look closed. For xbot, where
  `raw` is big, no dump is stored, so this is unmeasured.
- **Not safe as stated: dropping a raw row whose condition is a superset of
  another row's for the same `(q, f)`.** The closed results it leads to
  would be absorbed. But its first open guard also derives an `open_guard`
  row, and `open_guard` feeds `path_used` (`analysis.rs:477`), which can
  change `points`. Leave this out unless that link is shown not to matter.
- **Not reachable from a provider: the discharge rule's full scan.**
  Whenever `guard_alt` has a delta, the `[Total, Delta]` variant iterates
  all of `raw` `total` (the first clause has an `if let`, so it is not a
  simple join). Only a keyed relation, i.e. a rule change, removes that
  scan.

### 4.7 Smaller items

- **A packed key inside the provider.** `(Proc, AccessPath)` as
  `{ base: u64, acc: u32, p: u32 }` is 16 B where the tuple is 24 B.
- **Report bytes per index.** Give each provider a `bytes()` and log it in
  `profile.json` next to `relations`. No stored run has bytes per relation
  or index, so §1's cost table cannot be checked against data today.

### 4.8 Small parallel reads stay on the calling thread — done (`b577a1878`)

On remote_control_smack, -j 4 took 51.8 s against 24.9 s at -j 1. One rule,
destination-side offset congruence, cost 16.3 s at -j 1 and 44.9 s at -j 4:
its `[points total, edge_at_offset delta]` variant reads all of `points` (3.46 M
rows) in each of 550 iterations, and the simple join reads the one-row
`path_set` once per `points` row. Under `ascent_par!`, Ascent's default `[]`
storage keeps one vector per pool thread and reads them with a nested
`par_iter`, so each of those reads was a full rayon split and join for one
row: 79% of busy samples at -j 4 were rayon plumbing.

- **`small_scan`** (`small_scan.rs`): Ascent's own provider, except that its
  parallel `[]` read is sequential below `PAR_MIN` (64) rows. Used for
  `path_set`, `global_frame` and `deep_on`, the default-provider relations
  the profiles show full-scanned as a second clause. Writes, merges and
  `len_estimate` are Ascent's.
- **Keyed reads over a list of groups** (`lat` and `ptset` `[0]`, `lat::edge`
  `[2]`) walk a list shorter than `PAR_MIN` sequentially (`lat::groups_par`).
- `lat`, `ptset` and `grouped` full scans were already fine: a small group
  is a `SeqPar`, which never enters rayon's split/join.

**Check.** All 9 apps, -j 1 and -j 4, against `a4ab717db`: IDENTICAL, dumps the
same, rules unchanged. Back to back, 3 runs each (median s): remote_control_smack
-j 4 51.8 → 17.0, -j 1 unchanged (24.9 → 25.1); hummingbad -j 4 15.1 → 14.5;
vibleaker unchanged. rayon plumbing went from 79% to 2% of busy samples.

**What -j 4 still pays:** a mutex in `insert_shared_new` (`lat`, `ptset`,
`lat::edge`) on inserts, about 3.6 K samples on vibleaker -j 4; and every
`total+delta` probe goes through Ascent's combined index, whose rayon `Chain`
costs a `join` per probe (hummingbad's store rules, +0.4–0.7 s each at -j 4).
The second needs a change to the `ascent` crate.

## 5. Rule changes, done first so the rules stay fixed while providers change

Rule time from the stored `-recv` profiles: hummingbad 58 s, vibleaker 23 s,
xbot 39 s (partial run), cajino 5.5 s.

1. **Done (`80899300c`): drop `points_key`; the deep rules read `root_key`.** Both hold
   `(p, root, key)` for every key of `points` (`root_key(p, a.base, a)`,
   `analysis.rs:984`; `points_key(f, w.base, w.accessors)`, `deep.rs:85`).
   The two deep rules (`deep.rs:63-75`, `deep.rs:93-100`) become
   `root_key(f, x.base, a)` with `k` replaced by `a.accessors` and
   `AccessPath::with_accessors(x.base, *k)` replaced by `*a`. The index
   stays `[0_1]` (`x.base` is an expression, so the column is bound), and
   these rules were not simple joins before either. `root_key` is filled
   with or without `deep_on`, so the deep rules see the same rows. This
   removes a relation of 0.84 M rows on vibleaker, 7.5 M over the
   benchmarks, plus its derivation (0.1–0.6 s). It also touches
   `stats.rs:192`, `dump.rs:429`, `tests/parity.rs:83` and the mentions in
   `docs/port-changes.md`.
2. **Decided against: keying the `raw` discharge** (`analysis.rs:831-833`). Add
   `raw_open(q, g, f, c) <-- raw(q, f, c), if let Some(g) = c.first_open(q, q)`,
   and rewrite the discharge as
   `raw_open(q, g, f, c), guard_alt(q, g, by, ds), for d in ds.iter()`, a
   simple join on `(q, g)`. **Keep `open_guard` and the closing rules on
   `raw`.** Moving `open_guard` would give `raw_open` a `[]` index, a whole
   extra copy that is only read through delta.
   - **What it buys:** time, not memory. The full scan of `raw` `total`
     costs 3.45 s of xbot's 38.6 s and about 0 elsewhere. xbot has only
     ~10 K `(q, g)` keys (`open_guard` 9.9 K).
   - **Memory, estimated by the checking agent:**
     - today, about 240 B per `raw` row: field, full index and `[]`;
     - with this rule change on default storage, about 510;
     - with providers for both `raw` (open rows in `delta` only) and
       `raw_open` (one store), about 85–90;
     - with a provider on `raw` alone and no rule change, about 85.

     So the change pays back its copy only once `raw_open` also has a
     single-store provider, and it never saves memory over the
     provider-only path.
   - **Dedup of `raw`:** not needed for correctness or termination, since
     `raw_open` dedups the discharge loop and the lattices absorb repeated
     closed rows. But dropping it re-runs the closing path, xbot's hottest
     cost, on every re-emitted row. Keep closed rows in `total` as the dedup
     set; open rows may live in `delta` only.
   - **Side effects:**
     - each discharge takes one more iteration, so partial (timed-out) dumps
       change;
     - `raw_open` must join `stats::derived_relations` (`stats.rs:133`);
     - changing `raw`'s field means making `to_par`/`from_par` generic
       (`analysis.rs:1403-1413`) and repointing `h.raw()`, `final_raw`, the
       dump and the tests that read `raw`.
3. **Skip for now: `pub_points` through `root_key`.** Its scan of
   `points [0]` costs 0.1–0.5 s. The rewrite would not retire `points [0]`,
   which the frame rules use (`analysis.rs:868`, `:885`, `frame_points`).
4. **Done (`aa1ae2fb1`): keyed offset congruence.** This said "skip for dex,
   0.00 s on every stored dex run"; remote_control_smack is a dex app on which
   it was 16.3 s of 24.1 s (-j 1). The scanning rule is gone; its rows go
   through `edge_ext`, like plain congruence:
   `offset_key(p, k, sub2) <-- root_key(p, _, sub2), path_set(ps), for k in sub2.offset_prefixes(ps)`
   (keyed `(p, k)`), and
   `edge_ext(p, sub2, sup2, ce) <-- edge_at_offset(p, k, m, sup, ce), offset_key(p, k, sub2), …adjusted_rest, admitted`.
   The existing `points <-- edge_ext, points` join covers the rest.
   - A separate `edge_off_ext` relation instead of `edge_ext` measured the
     same (8.1 / 8.3 s against 8.2 / 8.0 s); folding is one rule and one
     relation fewer.
   - Same fixpoint: `root_key` holds every `points` key, and `sup2` does not
     depend on the value. The main SCC takes 553 iterations instead of 550.
   - `edge_ext` gains 48 K rows on remote_control_smack, all new
     `(p, sub2, sup2)` triples. `offset_key` holds 15–470 K rows on every app
     (Java `#value` keys); only remote_control_smack has `edge_at_offset` rows.
   - **Check.** All 9 apps, -j 1 and -j 4: IDENTICAL, dumps the same except
     `offset_key` and remote_control_smack's `edge_ext`. On remote_control_smack
     the old rule's 17.7 s (-j 1) and 45.8 s (-j 4) become about 0.15 s.

Not a rule change, but nearby: the deep rules' probe of `points_key`
(`root_key` after change 1) is hummingbad's top cost, 11.7 s of 58 s. It
walks every key under `x.base` to find those under `x.key`. Change 1 leaves
that cost as it is.

## 6. Order and checks

0. **Done: rule changes §5.1 (`80899300c`) and the keyed deep string rule
   (`fc842e29a`).** The rules are frozen.
1. **§4.1 (`lat` v2): done (`35a9bbe43`).** **§4.2 (`grouped`): done
   (`148cc9f84`, `f50e7f806`).**
   - Check `diff-index` on the 8 TaintBench apps used for `4ff8bcded`, plus
     hummingbad and vibleaker; every dump should match except `raw`.
   - Watch fixpoint time for join-order changes (`len_estimate`).
2. **§4.5** (condition interning, batched join): done. **§4.6** (closed rows
   kept out of `raw` `total`). Measure on xbot.
3. **§4.4** (`edge`): done (`a3d1f715a`). **§4.3** (shared sets): done
   (`22682aa43`).
4. **§4.8** (small parallel reads, `b577a1878`) and **§5.4** (keyed offset
   congruence, `aa1ae2fb1`): done. Then **`-j` sets the fixpoint's threads**
   as well as SSA's, 4 by default (`f6d71f4b1`; it was 4 and 1). Against
   `a4ab717db`, back to back, 3 runs each, fixpoint median s (peak barely moves):

   | app | j | before | after |
   |---|---|---|---|
   | remote_control_smack | 1 | 25.8 | 7.7 |
   | remote_control_smack | 4 | 52.0 | 6.3 |
   | hummingbad | 1 | 20.9 | 21.0 |
   | hummingbad | 4 | 15.0 | 15.0 |
   | vibleaker | 1 | 10.4 | 10.5 |
   | vibleaker | 4 | 9.8 | 9.5 |

   After both, -j 4 is no slower than -j 1 on any of the 9 apps here.
5. With **§4.7**'s `bytes()`, measure before and after each step.

## 7. Acceptance checks for each provider change

A change is done only when it passes all of these. Put them in the brief of
any agent doing the work.

1. **No Ascent rule changes.** Nothing inside an `ascent!`, `ascent_par!` or
   `ascent_source!` block may change: no rule's head, body, clause order or
   guards, and no rules added or removed. A relation's `#[ds(...)]` and the
   provider code may change. If a rule change seems needed, stop and ask.
   Check it yourself, not from the agent's report:
   `scripts/ascent-rules-diff.py <parent> <new>` must print
   `rules unchanged`.
2. **`ctadl diff-index` is IDENTICAL.** Compare base and new on the 8
   TaintBench apps of `4ff8bcded` and on vibleaker, at -j 1 and -j 4. Base is
   a release build of the parent commit.
   - A run counts only if it reached its fixpoint (`reached_fixpoint` in
     `profile.json`). Run each once with a generous timeout; don't rerun with
     longer ones.
   - Base didn't finish: exempt. Both finished: must be IDENTICAL, or fix the
     provider and rerun every app. Base finished and new didn't: a
     regression; flag it and diagnose it.
   - Rerun `diff-index` yourself on every pair before accepting; don't rely on
     the agent's summary.
3. **Also checked so far** (added by the lead, not asked for): new -j 1
   against -j 4 with `diff-index`; relation dumps (`CTADL_DUMP_RELATIONS`)
   as sorted sets, allowed to differ only in `raw`, `open_guard` and
   `guard_alt`; the binary used for the runs matches the committed tree;
   fixpoint time and peak footprint for base and new.
4. **Builds hit sccache.**
   - Every worktree gets a copy of `.envrc.local` and `direnv allow`.
   - Every cargo command runs as `direnv exec <worktree> cargo`, with no
     `CARGO_TARGET_DIR` or `--target-dir` override.
   - Build the base binary in a worktree that is at the parent commit, not
     in a second target dir.
   - After the first build, `sccache --show-stats` must show no dependency
     (datafusion, arrow, …) misses.
   - If you stop a build, check within 2 minutes that the next one makes
     progress.

The harness is at `/Volumes/Shampoo/tmp/byods-harness`: `run-app.sh <bin>
<out> <app> <j>` indexes a fresh copy of the imported store
(`index -j N --index-timeout 1800 -m <model.json>`) under `memguard.sh` with
`CTADL_DUMP_RELATIONS` set; `run-all.sh <bin> <out>` does all 9 apps at -j 1
and -j 4; `compare.sh <base> <new>` prints fixpoint, time and peak for both,
`diff-index`, and the dumps as `sort -u` sets under `LC_ALL=C` (a UTF-8 locale
merges distinct CJK strings). memguard sometimes kills ctadl as it exits,
after it wrote its index (`no footprint for the tree`, `exit=137`); rerun that
app. Imported stores:
`/Volumes/Shampoo/tmp/ctadl-index-simplify/byods/stores/<app>/store` for the 8
TaintBench apps, `/Volumes/Shampoo/blowups/simple-perf/stores/tb-vibleaker_android_samp`
for vibleaker; models: `/Volumes/Shampoo/deep-reads-work/taintbench/apps/<app>/model.json`.
Runs are under `/Volumes/Shampoo/tmp/byods-runs`: `base` (`bd45d1492`), `edge`,
`points-sets`, `combined` (§4.4 + §4.3, `a4ab717db`), `parread` (§4.8),
`offext` and `edgeext` (the two §5.4 variants), `final` (§4.8 + §5.4,
`aa1ae2fb1`) and `final-timing`.
