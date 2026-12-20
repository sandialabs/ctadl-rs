//! A scale harness for Cartesian (and DNF) `Conds` on the shapes real runs hold, frozen against
//! live, single- and multi-threaded. Not a test of correctness beyond a plain-value spot
//! check; run by hand:
//!
//! `cargo test --profile pbt -p ctadl-index-simple --lib cond::scale_cart -- --ignored --nocapture`
//!
//! Shapes (sampled from the captured Cartesian runs' `points`): one member per antichain,
//! nearly all on one key, 1 to 40 guards on that key whose outcome sets are mostly small
//! (median 1, mean about 10) with a tail of hundreds to 1,700.
//!
//! `CONDS_SCALE_N` (pairs per op, default 100000), `CONDS_SCALE_THREADS` (default "1,8"),
//! `CONDS_SCALE_MODE` (`cartesian`, `dnf`), `CONDS_SCALE_OPS` (comma list), `CONDS_SCALE_WIDE`
//! (every guard of 300 to 1,700 outcomes, see [`wide`]).

use std::time::{Duration, Instant};

use ascent::Lattice;
use ctadl_index::facts::CallTargetObject;

use crate::access_path::AccessPath;
use crate::cond::CondMode;
use crate::cond_oracle::{GSpec, New, Old, Side};
use crate::lat::LatTop;
use crate::names;
use ctadl_index::facts::Path;
use ctadl_ir::cir::PathSegment;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }
}

/// A generated workload, as specs both sides build from.
struct Workload {
    conds: Vec<Vec<GSpec>>,
    guards: Vec<GSpec>,
    /// Pairs of condition indices.
    pairs: Vec<(usize, usize)>,
    /// Lists of condition indices, for join_all / from_conds.
    lists: Vec<Vec<usize>>,
    /// Indices into `pairs`, skewed, for "mixed".
    stream: Vec<usize>,
}

const CLASSES: u64 = 4000;

fn keys() -> Vec<AccessPath> {
    let f = |s: &str| Path::from_accesses([PathSegment::field(s)]);
    let mut v = Vec::new();
    for i in 0..3 {
        v.push(AccessPath::param(i));
        v.push(AccessPath::with_accessors(
            AccessPath::param(i).base,
            f("f"),
        ));
        v.push(AccessPath::with_accessors(
            AccessPath::param(i).base,
            Path::from_accesses([PathSegment::Deref]),
        ));
    }
    v
}

fn class(i: u64) -> CallTargetObject {
    static CLASS: std::sync::OnceLock<Vec<CallTargetObject>> = std::sync::OnceLock::new();
    CLASS.get_or_init(|| (0..CLASSES).map(|i| names::ty(&format!("C{i}"))).collect())[i as usize]
}

/// An outcome count as the captured runs have them: the wide tail only in conditions of
/// few guards (`many` is false). With `CONDS_SCALE_WIDE` set, only the tail: 300 to 1,700.
fn width(r: &mut Rng, many: bool) -> u64 {
    if wide() {
        return r.range(300, 1700);
    }
    if many {
        return match r.below(100) {
            0..40 => 1,
            40..90 => r.range(2, 6),
            _ => r.range(7, 24),
        };
    }
    match r.below(100) {
        0..30 => 1,
        30..70 => r.range(2, 8),
        70..90 => r.range(9, 64),
        90..98 => r.range(65, 256),
        _ => r.range(300, 1700),
    }
}

/// A guard whose classes cluster around `centre`, so guards of one key overlap.
fn guard(r: &mut Rng, key: &AccessPath, centre: u64, many: bool) -> GSpec {
    let w = width(r, many);
    let spread = (4 * w).max(16);
    if w == 1 {
        return GSpec::ClassIs(*key, class((centre + r.below(spread)) % CLASSES));
    }
    let ts: Vec<_> = (0..w)
        .map(|_| class((centre + r.below(spread)) % CLASSES))
        .collect();
    GSpec::ClassAny(*key, ts)
}

/// Only wide guards, in conditions of one to three: the captured runs' tail of outcome sets.
fn wide() -> bool {
    std::env::var_os("CONDS_SCALE_WIDE").is_some()
}

fn guard_count(r: &mut Rng) -> u64 {
    if wide() {
        return r.range(1, 3);
    }
    match r.below(100) {
        0..50 => 1,
        50..70 => 2,
        70..80 => 3,
        80..88 => r.range(4, 6),
        88..96 => r.range(8, 20),
        _ => r.range(21, 40),
    }
}

/// Conditions come in families: a base and variants of it (a guard dropped, added or
/// widened), as a fact's alternatives derived along different paths are. Pairs and lists
/// mostly meet within a family, then within a key.
fn workload(seed: u64, n_conds: usize, n_pairs: usize) -> Workload {
    let mut r = Rng(seed | 1);
    let keys = keys();
    let mut by_key: Vec<Vec<usize>> = vec![Vec::new(); keys.len()];
    let mut family_of = Vec::with_capacity(n_conds);
    let mut families: Vec<(usize, usize)> = Vec::new();
    let mut conds: Vec<Vec<GSpec>> = Vec::with_capacity(n_conds);
    while conds.len() < n_conds {
        let k = r.below(keys.len() as u64) as usize;
        let centre = r.below(CLASSES);
        let n = guard_count(&mut r);
        let mut base: Vec<GSpec> = (0..n)
            .map(|_| guard(&mut r, &keys[k], centre, n > 3))
            .collect();
        if r.below(100) < 5 {
            let k2 = r.below(keys.len() as u64) as usize;
            base.push(guard(&mut r, &keys[k2], centre, false));
        }
        let start = conds.len();
        let size = r.range(1, 8) as usize;
        for v in 0..size {
            let mut gs = base.clone();
            if v > 0 {
                match r.below(3) {
                    0 if gs.len() > 1 => {
                        gs.remove(r.below(gs.len() as u64) as usize);
                    }
                    1 => {
                        let i = r.below(gs.len() as u64) as usize;
                        if let GSpec::ClassAny(_, ts) | GSpec::ClassIn(_, ts) = &mut gs[i] {
                            for _ in 0..r.range(1, 4) {
                                ts.push(class((centre + r.below(64)) % CLASSES));
                            }
                        } else {
                            gs.push(guard(&mut r, &keys[k], centre, n > 3));
                        }
                    }
                    _ => gs.push(guard(&mut r, &keys[k], centre, n > 3)),
                }
            }
            by_key[k].push(conds.len());
            family_of.push(families.len());
            conds.push(gs);
        }
        families.push((start, conds.len()));
    }
    let key_of = |i: usize| {
        (0..keys.len())
            .find(|&k| by_key[k].binary_search(&i).is_ok())
            .unwrap_or(0)
    };
    let pick_near = |r: &mut Rng, a: usize| -> usize {
        let (s, e) = families[family_of[a]];
        match r.below(100) {
            0..80 => s + r.below((e - s) as u64) as usize,
            80..95 => {
                let ks = &by_key[key_of(a)];
                ks[r.below(ks.len() as u64) as usize]
            }
            _ => r.below(conds.len() as u64) as usize,
        }
    };
    let pairs = (0..n_pairs)
        .map(|_| {
            let a = r.below(conds.len() as u64) as usize;
            (a, pick_near(&mut r, a))
        })
        .collect();
    let lists = (0..n_pairs / 4)
        .map(|_| {
            let a = r.below(conds.len() as u64) as usize;
            let mut l = vec![a];
            l.extend((0..r.range(2, 7)).map(|_| pick_near(&mut r, a)));
            l
        })
        .collect();
    let guards = (0..n_pairs)
        .map(|_| {
            let k = r.below(keys.len() as u64) as usize;
            let c = r.below(CLASSES);
            guard(&mut r, &keys[k], c, false)
        })
        .collect();
    let stream = (0..4 * n_pairs)
        .map(|_| {
            let u = (r.next() >> 11) as f64 / (1u64 << 53) as f64;
            ((n_pairs as f64) * u.powi(3)) as usize
        })
        .collect();
    Workload {
        conds,
        guards,
        pairs,
        lists,
        stream,
    }
}

struct Built<S: Side> {
    conds: Vec<S::Cond>,
    singles: Vec<S::Conds>,
    guards: Vec<S::Guard>,
}

fn build<S: Side>(w: &Workload) -> (Built<S>, Duration) {
    let t = Instant::now();
    let conds: Vec<S::Cond> = w
        .conds
        .iter()
        .map(|gs| S::from_guards(gs.iter().map(S::guard).collect()))
        .collect();
    let singles = conds.iter().cloned().map(S::single).collect();
    let guards = w.guards.iter().map(S::guard).collect();
    (
        Built {
            conds,
            singles,
            guards,
        },
        t.elapsed(),
    )
}

/// Runs `f` over `0..n` split across `threads`, returning the wall time.
fn par(threads: usize, n: usize, f: impl Fn(usize) + Sync) -> Duration {
    let t = Instant::now();
    if threads == 1 {
        (0..n).for_each(&f);
    } else {
        std::thread::scope(|s| {
            for th in 0..threads {
                let f = &f;
                s.spawn(move || {
                    // Interleaved, so threads meet on the same inputs at about the same time.
                    let mut i = th;
                    while i < n {
                        f(i);
                        i += threads;
                    }
                });
            }
        });
    }
    t.elapsed()
}

fn ops() -> Vec<String> {
    std::env::var("CONDS_SCALE_OPS")
        .map(|s| s.split(',').map(str::to_owned).collect())
        .unwrap_or_else(|_| {
            [
                "join",
                "and",
                "and_guard",
                "covers",
                "join_all",
                "from_conds",
                "partial_cmp",
                "mixed",
            ]
            .map(str::to_owned)
            .to_vec()
        })
}

/// Times `op` twice (cold memos, then the same inputs warm) for side `S`.
fn run_op<S: Side>(b: &Built<S>, w: &Workload, threads: usize, op: &str) -> (Duration, Duration)
where
    S::Cond: Send + Sync,
    S::Conds: Send + Sync + Clone + PartialOrd,
    S::Guard: Send + Sync,
{
    {
        let once = || -> Duration {
            match op {
                "join" => par(threads, w.pairs.len(), |i| {
                    let (a, c) = w.pairs[i];
                    let mut x = b.singles[a].clone();
                    x.join_mut(b.singles[c].clone());
                    std::hint::black_box(x);
                }),
                "and" => par(threads, w.pairs.len(), |i| {
                    let (a, c) = w.pairs[i];
                    std::hint::black_box(S::and(&b.singles[a], &b.singles[c]));
                }),
                "and_guard" => par(threads, w.pairs.len(), |i| {
                    let (a, _) = w.pairs[i];
                    std::hint::black_box(S::and_guard(&b.singles[a], b.guards[i].clone()));
                }),
                "covers" => par(threads, w.pairs.len(), |i| {
                    let (a, c) = w.pairs[i];
                    std::hint::black_box(S::covers(&b.singles[a], &b.conds[c]));
                }),
                "partial_cmp" => par(threads, w.pairs.len(), |i| {
                    let (a, c) = w.pairs[i];
                    std::hint::black_box(b.singles[a].partial_cmp(&b.singles[c]));
                }),
                "join_all" => par(threads, w.lists.len(), |i| {
                    let ls = w.lists[i].iter().map(|&j| b.singles[j].clone()).collect();
                    std::hint::black_box(S::Conds::join_all(ls));
                }),
                "from_conds" => par(threads, w.lists.len(), |i| {
                    let cs = w.lists[i].iter().map(|&j| b.conds[j].clone()).collect();
                    std::hint::black_box(S::from_conds(cs));
                }),
                // A skewed stream over the pairs (a few hot, a long cold tail), mixing the
                // ops a fixpoint makes, so they compete for the memos as in a real run.
                "mixed" => par(threads, w.stream.len(), |i| {
                    let (a, c) = w.pairs[w.stream[i]];
                    match i % 10 {
                        0..5 => {
                            std::hint::black_box(S::and(&b.singles[a], &b.singles[c]));
                        }
                        5..8 => {
                            let mut x = b.singles[a].clone();
                            x.join_mut(b.singles[c].clone());
                            std::hint::black_box(x);
                        }
                        8 => {
                            std::hint::black_box(S::covers(&b.singles[a], &b.conds[c]));
                        }
                        _ => {
                            std::hint::black_box(b.singles[a].partial_cmp(&b.singles[c]));
                        }
                    }
                }),
                other => panic!("unknown op {other}"),
            }
        };
        let cold = once();
        let warm = once();
        (cold, warm)
    }
}

/// Spot check: the sides agree on the joins and ands of the first pairs. Prints the guard
/// counts of the inputs and of the joins, to compare with the captured runs'.
fn spot_check(w: &Workload) {
    let (o, _) = build::<Old>(w);
    let (n, _) = build::<New>(w);
    let hist = |xs: &mut dyn Iterator<Item = usize>| {
        let mut h = [0usize; 8];
        for x in xs {
            h[match x {
                0 => 0,
                1 => 1,
                2 => 2,
                3..=4 => 3,
                5..=8 => 4,
                9..=20 => 5,
                21..=40 => 6,
                _ => 7,
            }] += 1;
        }
        h
    };
    println!(
        "guards/cond [0,1,2,3-4,5-8,9-20,21-40,>40] inputs {:?}",
        hist(&mut n.conds.iter().map(|c| New::guards(c).len()))
    );
    let joined: Vec<usize> = w
        .pairs
        .iter()
        .take(5000)
        .map(|&(a, c)| {
            let mut y = n.singles[a].clone();
            y.join_mut(n.singles[c].clone());
            New::members(&y)
                .iter()
                .map(|c| New::guards(c).len())
                .max()
                .unwrap_or(0)
        })
        .collect();
    println!("guards/cond joins {:?}", hist(&mut joined.into_iter()));
    let anded: Vec<usize> = w
        .pairs
        .iter()
        .take(5000)
        .map(|&(a, c)| {
            let y = New::and(&n.singles[a], &n.singles[c]);
            New::members(&y)
                .iter()
                .map(|c| New::guards(c).len())
                .max()
                .unwrap_or(0)
        })
        .collect();
    println!("guards/cond ands {:?}", hist(&mut anded.into_iter()));
    for l in w.lists.iter().take(2000) {
        let x = <Old as Side>::Conds::join_all(l.iter().map(|&j| o.singles[j].clone()).collect());
        let y = <New as Side>::Conds::join_all(l.iter().map(|&j| n.singles[j].clone()).collect());
        assert_eq!(Old::plain_conds(&x), New::plain_conds(&y), "join_all {l:?}");
    }
    for &(a, c) in w.pairs.iter().take(2000) {
        let mut x = o.singles[a].clone();
        x.join_mut(o.singles[c].clone());
        let mut y = n.singles[a].clone();
        y.join_mut(n.singles[c].clone());
        assert_eq!(Old::plain_conds(&x), New::plain_conds(&y), "join {a} {c}");
        assert_eq!(
            Old::plain_conds(&Old::and(&o.singles[a], &o.singles[c])),
            New::plain_conds(&New::and(&n.singles[a], &n.singles[c])),
            "and {a} {c}"
        );
    }
}

#[test]
#[ignore]
fn scale() {
    let mode = match std::env::var("CONDS_SCALE_MODE").as_deref() {
        Ok("dnf") => CondMode::Dnf,
        _ => CondMode::Cartesian,
    };
    let n: usize = std::env::var("CONDS_SCALE_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let threads: Vec<usize> = std::env::var("CONDS_SCALE_THREADS")
        .unwrap_or_else(|_| "1,8".into())
        .split(',')
        .map(|s| s.parse().expect("a thread count"))
        .collect();
    let seed = std::env::var("CONDS_SCALE_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5eed);
    crate::cond_oracle::set_modes(mode);
    // For a profiler: live only, `op` cold over fresh workloads, until killed.
    if let Ok(op) = std::env::var("CONDS_SCALE_PROFILE") {
        for i in 0.. {
            // Many pairs per condition, so most of the time is the op's.
            let w = workload(seed + 1000 + i, n / 5, 20 * n);
            let (b, _) = build::<New>(&w);
            println!("profile start");
            let (c, _) = run_op::<New>(&b, &w, threads[0], &op);
            println!("profile {op} cold {:.1} ms", c.as_secs_f64() * 1e3);
        }
    }
    // Each thread count gets fresh inputs (a new seed), so its cold pass is cold.
    let w = workload(seed, n / 5, n);
    spot_check(&w);
    println!(
        "mode {mode:?} conds {} pairs {} lists {}",
        w.conds.len(),
        w.pairs.len(),
        w.lists.len()
    );
    // Each repetition takes fresh inputs (a new seed), so its cold pass is cold; the minimum
    // over repetitions is reported, to stand against a loaded machine.
    let reps: u64 = std::env::var("CONDS_SCALE_REPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    for (ti, &t) in threads.iter().enumerate() {
        let ops = ops();
        // Per op: frozen cold, warm, live cold, warm; and-memo hits and misses per side.
        let mut best = vec![[Duration::MAX; 4]; ops.len()];
        let mut hits = vec![[0u64; 4]; ops.len()];
        for rep in 0..reps {
            let w = workload(seed + 1 + ti as u64 + 100 * rep, n / 5, n);
            let (bo, _) = build::<Old>(&w);
            let (bn, _) = build::<New>(&w);
            for (k, op) in ops.iter().enumerate() {
                let (o0, n0) = (crate::cond_oracle::frozen::work(), crate::cond::work());
                let (oc, ow) = run_op::<Old>(&bo, &w, t, op);
                let (nc, nw) = run_op::<New>(&bn, &w, t, op);
                let (o1, n1) = (crate::cond_oracle::frozen::work(), crate::cond::work());
                for (b, d) in best[k].iter_mut().zip([oc, ow, nc, nw]) {
                    *b = (*b).min(d);
                }
                hits[k][0] += o1.and_memo_hits - o0.and_memo_hits;
                hits[k][1] += o1.and_memo_misses - o0.and_memo_misses;
                hits[k][2] += n1.and_memo_hits - n0.and_memo_hits;
                hits[k][3] += n1.and_memo_misses - n0.and_memo_misses;
            }
        }
        for (k, op) in ops.iter().enumerate() {
            let [oc, ow, nc, nw] = best[k];
            let rate = |h: u64, m: u64| h as f64 / (h + m).max(1) as f64;
            println!(
                "T{t:<2} {op:<12} cold frozen {:>8.1} ms live {:>8.1} ms ({:>5.2}x)  warm frozen {:>8.1} ms live {:>8.1} ms ({:>5.2}x)  and-hit {:.2}/{:.2}",
                ms(oc),
                ms(nc),
                ms(oc) / ms(nc),
                ms(ow),
                ms(nw),
                ms(ow) / ms(nw),
                rate(hits[k][0], hits[k][1]),
                rate(hits[k][2], hits[k][3]),
            );
        }
    }
}
