# Simple engine performance: hot spots and what we tried - Do-NOT-MERGE

Scope: dex only (firmware is out of scope for now). Profiles are the `sccs` of
`profile.json` (ascent's `scc_times_summary`, per rule with
`#![measure_rule_times]`). Relation dumps are `CTADL_DUMP_RELATIONS`; a run
stopped by `--index-timeout` dumps its partial relations. Benchmarks are 17
TaintBench apps, indexed with `--index-timeout 120`, one run at a time.

## Where the time goes

One SCC, the analysis's stratum B (`hybrid_rules`), takes 89–100% of the
fixpoint on every dex input. Its biggest relation is `points`, as it should
be: it carries what legacy split across `locals`, `call_target_assign_like`
and `const_reaches`. The goal is to make its evaluation fast, then its
storage small; its size alone is not the problem.

Fixpoint time, by commit (`*`: stopped at the timeout, partial):

| input | `points` | legacy | port (`abf7c8b80`) | now (`9ceae3f84`) |
| --- | ---: | ---: | ---: | ---: |
| fakebank | 315 K | 0.11 s | 1.6 s | 0.6 s |
| beita | 452 K | 0.19 s | 3.6 s | 1.3 s |
| backflash | 400 K | | 1.8 s | 0.7 s |
| overlaylocker2 | 946 K | | 8.8 s | 2.7 s |
| save_me | 1.62 M | 1.8 s | 25.5 s | 7.3 s |
| cajino_baidu | 1.47 M | 0.86 s | 23.7 s | 6.4 s |
| remote_control_smack | 1.96 M | 1.1 s | 26.8 s | 8.2 s |
| hummingbad | 7.25 M | 2.9 s | > 120 s* | 62 s |
| vibleaker | 13.6 M (partial) | 4.7 s | > 120 s* | > 120 s* |
| xbot | 4.3 M (partial) | 3.9 s | > 120 s* | > 120 s* |
| com.noto_54 | 31.6 M (partial) | 5.5 s | > 738 s* | not measured |

The port column for the smaller apps is the first reorder commit
(`c451347a1`), within 10% of `abf7c8b80`. Legacy times are from older runs
and are rough.

## How ascent orders a join

Every delta variant of a rule runs its clauses in the written order. The one
exception: when the first two body items are clauses with plain variable
arguments (no `if let` on the first, no condition on the second that reads the
first's variables), ascent iterates the smaller of the two and indexes into the
other (`third_party/ascent_macro/src/ascent_hir.rs:343`,
`ascent_codegen.rs:905`). So reordering helps only where some clause can come
first and bind the key the next is indexed on. When the key is computed from a
clause (`for … in x.proper_prefixes(ps)`, `a.base`), it cannot, and that
clause's relation is scanned whole each time the other one changes.

The fix used below: a relation that holds the computed key as a column, so
the rule that reads it is a two-clause join keyed the same way on both sides.
These relations live in their own section of the rules, *keyed joins
(performance)*, at the end of `hybrid_rules`
(`ctadl-index/engines/simple/src/analysis.rs:897`); each is a projection of
the relations in its body and holds nothing new.

## Done (committed)

1. **Reorder `pub_points` and the frame store rule** (`c451347a1`).
   `pub_points` starts with `out_root`: 25–35× cheaper, cajino 23.7 → 21.6 s.
   The frame store rule starts with `global_store ⋈ edge`: slightly more
   expensive on TaintBench (cajino 0.012 → 0.143 s), untested on noto.
2. **Store rule via `store_at` / `arg_store_at`** (`ff922df82`), keyed on
   `(p, k)`. Store-rule time 2–26× lower; converging apps 7–16% faster.
   `store_at` is up to 0.9× `edge`.
3. **Frame read via `frame_edge` / `frame_points`** (`2252c659f`), keyed on
   `w`. Frame-read time 2–3× lower where it mattered (hummingbad 9.8 → 3.1 s,
   xbot 16.8 → 7.7 s); about 3% slower on cajino, where it cost 0.13 s.
4. **`pub_edge` via `root_key` / `out_key` / `pub_src`** (`98511b972`), keyed
   on `(p, r)`. The `pub_edge` rules' time 25–30× lower; 11 of 14 converging
   apps 14–38% faster. The chain adds iterations (backflash 60 → 82).
5. **Destination congruence via `key_prefix` / `edge_ext`** (`9ceae3f84`),
   keyed on `(p, sub2)`. All converging apps 1.7–2.9×
   faster; hummingbad converges. `key_prefix` and `edge_ext` are 0.1–0.25×
   `points`.
6. **Deep string rule via `deep_str_at`** (`fc842e29a`), keyed on `(f, a)`.
   The rule 12.8 → 1.0 s on hummingbad, fixpoint 50.4 → 40.2 s; peak up at
   most 0.06 GiB.

Every change kept `points` identical on every app that converges.

## Tried and reverted

- **Do not seed enum constants as symbolic values.** On noto, 69% of `points`
  values are global paths, mostly Kotlin enum constants (`$C.\e.X`) and their
  source-congruence extensions (`$C.\e.X.\[]…`); one enum has 2.08 M rows,
  against 149 legacy `locals` rows. The change dropped the seed
  `x ∋ $C.\e.X` for statics set to a fresh `C` passed to
  `C;-><init>(Ljava/lang/String;I…)`, keeping the tags. Effect on TaintBench
  ≤ 3.4% of `points`, no time change. Unsound: the store rule is the engine's
  only aliasing, so a write through an alias of the constant after
  construction is lost (`Registry.INSTANCE.cache.put(k, secret)`). The
  reference is constant; the object is not.

## Hot spots now

- **Plain closure** `points ⊇ edge ∘ points` (`analysis.rs:445`). Volume, not
  rescans: ascent already iterates the smaller side. vibleaker: 161 s of its
  stopped run, one long iteration of new edges into huge `points` sets, from a
  protobuf hub (`com/google/android/gms/internal/zzai$zz*;->zzc([B[B)V`, about
  1 M used paths under one key in one function), which will be modeled.
  Deferred.
- **Closing guarded facts** (`raw` → `points`, `edge`, `arg_points`,
  `analysis.rs:816-821`). xbot: 165 + 55 + 11 s of its stopped run; `raw`
  reached 15.4 M rows after `pub_edge` got faster (5.6 M before), peak
  9.6–13.6 GiB. The per-row cost is `Cond::is_closed_in` and the `Conds`
  lattice join.
- **Deep reads** (`ctadl-index/engines/simple/src/deep.rs`): were hummingbad's
  top rule, 9.9 s of 58 s; the string rule is keyed now (Done, 6), and the
  remaining `deep_assign ⋈ root_key` joins take about 0.26 s.
- **Source congruence** (`path_used` scan, `analysis.rs:497`): cajino 1.1 s
  of 4.7 s, now its top rule. Same shape as the ones fixed: the key `k` is
  computed from `path_used`.
- **Iterations.** Each keyed join adds a step before its consumer sees a row,
  so runs take more, cheaper iterations (cajino 109 → 235). Ascent's
  per-iteration overhead is now visible on the smallest apps.

## Findings

- No single heavy function. noto's `points` spreads over 53 K functions; the
  top 25 hold 17%. 97% of rows hold always.
- noto: call vertices (`⟨s⟩:argN`) hold 44% of `points`, locals 30%.
- hummingbad, vibleaker, xbot: values never used in their function (never a
  store base, published, or a frame flow) are ≤ 4% of `points` for global
  paths, ≤ 13% for tags (an upper bound: use by call resolution not counted).
  The cost is how many places each value is held, not values that go nowhere.
- vibleaker is 91% symbolic parameter paths, mostly in locals (8.9 M rows).
