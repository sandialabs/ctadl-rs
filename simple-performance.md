# Simple engine performance: hot spots and what we tried

Scope: dex only (firmware is out of scope for now). Profiles are the `sccs` of
`profile.json` (ascent's `scc_times_summary`, per rule with
`#![measure_rule_times]`). Relation dumps are `CTADL_DUMP_RELATIONS`; a run
stopped by `--index-timeout` dumps its partial relations.

## Where the time goes

One SCC, the analysis's stratum B (`hybrid_rules`, 129 rules), takes 89–100% of
the fixpoint on every dex input. Its biggest relation is `points`, as it should
be: it carries what legacy split across `locals`, `call_target_assign_like` and
`const_reaches`. The goal is to make its evaluation fast, then its storage
small; its size alone is not the problem.

| input | fixpoint | iterations | `points` | legacy |
| --- | ---: | ---: | ---: | ---: |
| fakebank | 1.5 s | 57 | 315 K | 0.11 s |
| beita | 3.3 s | 101 | 452 K | 0.19 s |
| cajino_baidu | 21.6 s | 109 | 1.47 M | 0.86 s |
| hummingbad | > 120 s | 54 | 7.1 M (partial) | 2.9 s |
| vibleaker | > 120 s | 37 | 13.4 M (partial) | 4.7 s |
| xbot | > 120 s | 31 | 11.0 M (partial) | 3.9 s |
| com.noto_54 | > 738 s | 32 | 31.6 M (partial) | 5.5 s |

## Hot spots (share of the SCC's time)

Line numbers are `ctadl-index/engines/simple/src/analysis.rs` at the commit
that adds this file.

1. **Destination-side suffix congruence** (`:476`), both delta variants. The
   `edge`-delta variant rescans all of `points` every iteration, since the key
   `k` is computed from the `points` row (`for (k, rest) in
   sub2.proper_prefixes(ps)`). The `points`-delta variant is real work: every
   proper prefix in the path set against `edge`. hummingbad 50%, vibleaker 64%,
   xbot 50%, cajino 42%, noto 41%.
2. **`pub_edge`** (`:597`), two variants that rescan all of `points` on a new
   `out_root` or `pub_root` row. vibleaker 26%, cajino 21%, hummingbad 15%,
   noto 5%, xbot 5%.
3. **Plain closure** `points ⊇ edge ∘ points` (`:453`). Volume, not rescans:
   ascent's simple join already iterates the smaller side. noto 38%, xbot 14%,
   hummingbad 10%. Deferred.
4. **Store rule** (`:424`, and its `arg_points` twin at `:436`): a new
   `points` row rescans all of `edge`, since `k` is computed from the `edge`
   row. cajino 14%, beita 12%, hummingbad 6%.
5. **Frame read** (`:865`): `frame_key ⋈ edge` per new `edge` row, and a full
   `frame_key ⋈ edge` per new frame `points` row. xbot 13%, hummingbad 9%,
   noto 4.5%.
6. Smaller: guarded staging from `raw` (xbot 6%, `raw` 4.2 M rows), source
   congruence's `path_used` scan (≤ 3%), deep reads (≈ 2%).

## How ascent orders a join

Every delta variant of a rule runs its clauses in the written order. The one
exception: when the first two body items are clauses with plain variable
arguments (no `if let` on the first, no condition on the second that reads the
first's variables), ascent iterates the smaller of the two and indexes into the
other (`third_party/ascent_macro/src/ascent_hir.rs:343`,
`ascent_codegen.rs:905`). So reordering helps only where some clause can come
first and bind the key the next is indexed on. When the key is computed from a
clause (`for … in x.proper_prefixes(ps)`, `a.base`), it cannot.

## Tried

- **Reorder `pub_points` and the frame store rule** (committed, `simple:
  pub_points and the frame store rule start from the clause their delta joins
  on`). `pub_points` now starts with `out_root`; 25–35× cheaper,
  cajino 23.7 → 21.6 s, same relations. The frame store rule now starts with
  `global_store ⋈ edge`; slightly more expensive on TaintBench (cajino
  0.012 → 0.143 s), untested on noto where the frame is large.
- **Do not seed enum constants as symbolic values** (reverted). On noto, 69%
  of `points` values are global paths, mostly Kotlin enum constants
  (`$C.\e.X`) and their source-congruence extensions (`$C.\e.X.\[]…`); one
  enum has 2.08 M rows, against 149 legacy `locals` rows. The change kept
  enum tags and dropped the seed `x ∋ $C.\e.X` for statics set to a fresh
  `C` passed to `C;-><init>(Ljava/lang/String;I…)`. Effect on TaintBench
  ≤ 3.4% of `points`, no time change; noto not measured. Unsound: the store
  rule is the engine's only aliasing, so a write through an alias of the
  constant after construction (the enum singleton idiom,
  `INSTANCE.cache.put(k, secret)`) is lost.

## Findings

- No single heavy function. noto's `points` spreads over 53 K functions; the
  top 25 hold 17%. 97% of rows hold always.
- noto: call vertices (`⟨s⟩:argN`) hold 44% of `points`, locals 30%.
- hummingbad, vibleaker, xbot: values never used in their function (never a
  store base, published, or a frame flow) are ≤ 4% of `points` for global
  paths, ≤ 13% for tags (an upper bound: use by call resolution not counted).
  The cost is how many places each value is held, not values that go nowhere.
- vibleaker is 91% symbolic parameter paths, mostly in locals (8.9 M rows):
  destination congruence pushing suffixes onto aliases.

## Next

- `pub_edge`: split by root kind. Parameter and return roots come from inputs,
  so a non-recursive `param_out(p, base, t)` leaves `points` the only
  recursive clause; global roots go first in their own rule.
- Store rule: a keyed relation `store_at(p, k, rest, src, C)`, one row per
  proper prefix of a store destination, joined with `points` on `(p, k)`.
  Measure its size on the dumps first. If it works, the same shape applies to
  destination congruence, keyed the other way over the much larger `points`.
