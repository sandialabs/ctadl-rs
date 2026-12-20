//! How the antichain operations scale with large antichains of the shape real runs build:
//! `{p : C1 | p : C2 | ...}`, one class per member on one key, and products of two such.
//! Each case runs once, cold, on the live code and on the frozen copy, and checks that they
//! agree. Ignored by default; run with
//! `cargo test --profile pbt -p ctadl-index-simple --lib cond::scale -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use crate::access_path::AccessPath;
use crate::cond::{self as live};
use crate::cond_oracle::frozen;
use crate::lat::LatTop;
use crate::names;

use ascent::Lattice;

/// The class `Cn` of a run, so each run's conditions are new to both interners.
fn class(run: &str, n: usize) -> ctadl_index::facts::CallTargetObject {
    names::ty(&format!("{run}C{n}"))
}

/// The bytes of the `Conds` interner in an `interner_stats`.
fn conds_bytes(s: [(&'static str, immortal::Stats); 2]) -> usize {
    s[1].1.bytes
}

fn time<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let t = Instant::now();
    let r = f();
    (r, t.elapsed())
}

macro_rules! antichain {
    ($m:ident, $run:expr, $param:expr, $n:expr) => {
        $m::Conds::from_conds_in(
            $m::CondMode::Dnf,
            (0..$n).map(|i| {
                $m::Cond::from_guards([$m::Guard::class_is(
                    AccessPath::param($param),
                    class($run, i),
                )])
            }),
        )
    };
}

/// An antichain of `n` set-valued guards on one key, `{p : {C0, C1} | p : {C1, C2} | ...}`.
macro_rules! wide_antichain {
    ($m:ident, $run:expr, $param:expr, $from:expr, $n:expr) => {
        $m::Conds::from_conds_in(
            $m::CondMode::Dnf,
            ($from..$from + $n).map(|i| {
                $m::Cond::from_guards([$m::Guard::class_any(
                    AccessPath::param($param),
                    [class($run, i), class($run, i + 1)],
                )])
            }),
        )
    };
}

/// Prints frozen and live times of `and` on antichains of `n` set-valued guards: on two keys,
/// and on one key, shifted by one.
fn wide_case(n: usize) {
    let run = format!("w{n}_");
    let (la, lb) = (
        wide_antichain!(live, &run, 0, 0, n),
        wide_antichain!(live, &run, 1, 0, n),
    );
    let (fa, fb) = (
        wide_antichain!(frozen, &run, 0, 0, n),
        wide_antichain!(frozen, &run, 1, 0, n),
    );
    assert_eq!(la.len(), n);
    let (lp, lt) = time(|| la.and(&lb));
    let (fp, ft) = time(|| fa.and(&fb));
    assert_eq!(lp.len(), fp.len());
    println!(
        "n={n:5} wide and     ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x",
        lp.len(),
        ft.as_secs_f64() / lt.as_secs_f64()
    );
    let (ls, fs) = (
        wide_antichain!(live, &run, 0, 1, n),
        wide_antichain!(frozen, &run, 0, 1, n),
    );
    let (lo, lt) = time(|| la.and(&ls));
    let (fo, ft) = time(|| fa.and(&fs));
    assert_eq!(lo.len(), fo.len());
    println!(
        "n={n:5} wide overlap ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x",
        lo.len(),
        ft.as_secs_f64() / lt.as_secs_f64()
    );
}

/// Prints frozen and live times of `and`, `join_mut` and `join_all` on antichains of `n`.
fn case(n: usize) {
    let run = format!("s{n}_");
    let (la, lb) = (antichain!(live, &run, 0, n), antichain!(live, &run, 1, n));
    let (fa, fb) = (
        antichain!(frozen, &run, 0, n),
        antichain!(frozen, &run, 1, n),
    );

    let (lp, lt) = time(|| la.and(&lb));
    let (fp, ft) = time(|| fa.and(&fb));
    assert_eq!(lp.len(), fp.len());
    println!(
        "n={n:5} and          ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x",
        lp.len(),
        ft.as_secs_f64() / lt.as_secs_f64()
    );

    // A product joined with one more member: the join's covers scan.
    let extra = |m: usize| (n + m) % n;
    let (lb0, fb0) = (
        conds_bytes(live::interner_stats()),
        conds_bytes(frozen::interner_stats()),
    );
    let (lj, lt) = time(|| {
        let mut x = lp.clone();
        for m in 0..64 {
            x.join_mut(live::Conds::single(live::Cond::from_guards([
                live::Guard::class_is(AccessPath::param(2), class(&run, extra(m))),
            ])));
        }
        x
    });
    let (fj, ft) = time(|| {
        let mut x = fp.clone();
        for m in 0..64 {
            x.join_mut(frozen::Conds::single(frozen::Cond::from_guards([
                frozen::Guard::class_is(AccessPath::param(2), class(&run, extra(m))),
            ])));
        }
        x
    });
    assert_eq!(lj.len(), fj.len());
    let (lbytes, fbytes) = (
        conds_bytes(live::interner_stats()) - lb0,
        conds_bytes(frozen::interner_stats()) - fb0,
    );
    println!(
        "n={n:5} 64 join_mut  ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x; Conds bytes frozen +{fbytes} live +{lbytes}",
        lj.len(),
        ft.as_secs_f64() / lt.as_secs_f64()
    );

    // Two antichains on one key that share all but one member each.
    let shifted = |m: usize| -> (live::Conds, frozen::Conds) {
        let l = live::Conds::from_conds_in(
            live::CondMode::Dnf,
            (m..n + m).map(|i| {
                live::Cond::from_guards([live::Guard::class_is(
                    AccessPath::param(0),
                    class(&run, i),
                )])
            }),
        );
        let f = frozen::Conds::from_conds_in(
            frozen::CondMode::Dnf,
            (m..n + m).map(|i| {
                frozen::Cond::from_guards([frozen::Guard::class_is(
                    AccessPath::param(0),
                    class(&run, i),
                )])
            }),
        );
        (l, f)
    };
    let (ls, fs) = shifted(1);
    let (lo, lt) = time(|| la.and(&ls));
    let (fo, ft) = time(|| fa.and(&fs));
    assert_eq!(lo.len(), fo.len());
    println!(
        "n={n:5} and overlap  ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x",
        lo.len(),
        ft.as_secs_f64() / lt.as_secs_f64()
    );

    let (lj, lt) =
        time(|| <live::Conds as LatTop>::join_all(vec![la.clone(), lb.clone(), lp.clone()]));
    let (fj, ft) =
        time(|| <frozen::Conds as LatTop>::join_all(vec![fa.clone(), fb.clone(), fp.clone()]));
    assert_eq!(lj.len(), fj.len());
    println!(
        "n={n:5} join_all     ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x",
        lj.len(),
        ft.as_secs_f64() / lt.as_secs_f64()
    );
}

/// Grows one antichain to `n * n` members by `n * n` joins of one two-guard member each, the
/// way a relation's value grows over a fixpoint, then conjoins it with a two-member
/// antichain on another key, then makes `n` joins that each evict a row of `n` members.
/// With `wide`, every `wide`th member's first guard is a set of two classes of its own, as in
/// real DNF antichains. Prints the time per join and the `Conds` interner's growth; the frozen
/// copy runs only while `n * n` is at most `frozen_max`.
fn grow(n: usize, frozen_max: usize, wide: Option<usize>) {
    let run = format!("g{n}_{wide:?}_");
    macro_rules! go {
        ($m:ident) => {{
            let pair = |k: usize| {
                let (i, j) = (k % n, k / n);
                let first = match wide {
                    Some(w) if k % w == 0 => $m::Guard::class_any(
                        AccessPath::param(0),
                        [class(&run, n + 2 * k), class(&run, n + 2 * k + 1)],
                    ),
                    _ => $m::Guard::class_is(AccessPath::param(0), class(&run, i)),
                };
                $m::Conds::single($m::Cond::from_guards([
                    first,
                    $m::Guard::class_is(AccessPath::param(1), class(&run, j)),
                ]))
            };
            // Ahead of the clock: interning the singles is not the join's work.
            let singles: Vec<_> = (0..n * n).map(pair).collect();
            let two = $m::Conds::from_conds_in(
                $m::CondMode::Dnf,
                (0..2).map(|i| {
                    $m::Cond::from_guards([$m::Guard::class_is(
                        AccessPath::param(2),
                        class(&run, i),
                    )])
                }),
            );
            let rows: Vec<_> = (0..n)
                .map(|i| {
                    $m::Conds::single($m::Cond::from_guards([$m::Guard::class_is(
                        AccessPath::param(0),
                        class(&run, i),
                    )]))
                })
                .collect();
            let b0 = conds_bytes($m::interner_stats());
            let mut x = $m::Conds::default();
            let (_, tg) = time(|| {
                for s in &singles {
                    x.join_mut(s.clone());
                }
            });
            let grown = x.len();
            let bg = conds_bytes($m::interner_stats()) - b0;
            let (anded, ta) = time(|| x.and(&two).len());
            let (_, te) = time(|| {
                for r in &rows {
                    x.join_mut(r.clone());
                }
            });
            (grown, tg, bg, anded, ta, x.len(), te)
        }};
    }
    let (lg, ltg, lbg, la, lta, le, lte) = go!(live);
    let per = |t: Duration, k: usize| t / k as u32;
    print!(
        "n={n:4} wide={wide:?} grow {lg:6} by joins: live {:>10?}/join +{lbg} B; and -> {la}: live {lta:>10?}; evict {n} rows -> {le}: live {:>10?}/join",
        per(ltg, n * n),
        per(lte, n)
    );
    if n * n <= frozen_max {
        let (fg, ftg, fbg, fa, fta, fe, fte) = go!(frozen);
        assert_eq!((lg, la, le), (fg, fa, fe));
        print!(
            "; frozen {:>10?}/join +{fbg} B ({:.1}x), and {fta:>10?} ({:.1}x), evict {:>10?}/join ({:.1}x)",
            per(ftg, n * n),
            ftg.as_secs_f64() / ltg.as_secs_f64(),
            fta.as_secs_f64() / lta.as_secs_f64(),
            per(fte, n),
            fte.as_secs_f64() / lte.as_secs_f64()
        );
    }
    println!();
}

#[test]
#[ignore]
fn antichains_grow() {
    let frozen_max = std::env::var("GROW_FROZEN_MAX")
        .ok()
        .and_then(|m| m.parse().ok())
        .unwrap_or(1024);
    for wide in [None, Some(16)] {
        for n in [16, 32, 64, 128] {
            grow(n, frozen_max, wide);
        }
    }
}

#[test]
#[ignore]
fn antichains_scale() {
    for n in [8, 32, 64, 128] {
        if std::env::var_os("SCALE_MAX").is_some_and(|m| {
            m.to_str()
                .and_then(|m| m.parse::<usize>().ok())
                .is_some_and(|m| n > m)
        }) {
            break;
        }
        case(n);
        wide_case(n);
    }
}

/// The shape of the largest real DNF antichains (Telegram's `edge_ext`: 3,087 members on one
/// key, 16 of them sets of classes): `{p : C1 | ... | p : {W1a, W1b} | ...}`. Grows it by
/// joins on the live side, builds it at once on the frozen one, then times the operations a
/// fixpoint makes on it on both.
fn one_key(n: usize, wide: usize) {
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let run = format!("k{n}_{wide}_{call}_");
    let every = n / wide.max(1);
    macro_rules! member {
        ($m:ident, $i:expr) => {{
            let i = $i;
            if wide > 0 && i % every == 0 {
                $m::Cond::from_guards([$m::Guard::class_any(
                    AccessPath::param(0),
                    [class(&run, 10 * n + 2 * i), class(&run, 10 * n + 2 * i + 1)],
                )])
            } else {
                $m::Cond::from_guards([$m::Guard::class_is(AccessPath::param(0), class(&run, i))])
            }
        }};
    }
    // The antichain, another that differs in 1% of its members, and what is asked of them.
    macro_rules! inputs {
        ($m:ident) => {{
            let y = $m::Conds::from_conds_in(
                $m::CondMode::Dnf,
                (n / 100..n + n / 100).map(|i| member!($m, i)),
            );
            let other_key = $m::Conds::single($m::Cond::from_guards([$m::Guard::class_is(
                AccessPath::param(1),
                class(&run, 20 * n),
            )]));
            let asks: Vec<_> = (0..n)
                .step_by(3)
                .map(|i| {
                    $m::Cond::from_guards([
                        $m::Guard::class_is(AccessPath::param(0), class(&run, i)),
                        $m::Guard::class_is(AccessPath::param(1), class(&run, 20 * n + 1)),
                    ])
                })
                .collect();
            let extra: Vec<_> = (n + n / 100..n + n / 100 + 64)
                .map(|i| $m::Conds::single(member!($m, i)))
                .collect();
            (y, other_key, asks, extra)
        }};
    }
    macro_rules! ops {
        ($m:ident, $x:expr, $slow:expr) => {{
            let x = $x;
            let (y, other_key, asks, extra) = inputs!($m);
            let (a1, t_and1) = time(|| x.and(&other_key).len());
            let (a2, t_and2) = if $slow {
                time(|| x.and(&y).len())
            } else {
                (0, Duration::ZERO)
            };
            let (pc, t_pc) = time(|| x.partial_cmp(&y));
            let (cv, t_cv) = time(|| asks.iter().filter(|c| x.covers(c)).count());
            let (jn, t_jn) = time(|| {
                let mut z = x.clone();
                for e in &extra {
                    z.join_mut(e.clone());
                }
                z.len()
            });
            ((a1, a2, pc, cv, jn), [t_and1, t_and2, t_pc, t_cv, t_jn])
        }};
    }
    let singles: Vec<_> = (0..n)
        .map(|i| live::Conds::single(member!(live, i)))
        .collect();
    let b0 = conds_bytes(live::interner_stats());
    let mut lx = live::Conds::default();
    let (_, t_grow) = time(|| {
        for s in &singles {
            lx.join_mut(s.clone());
        }
    });
    let grow_bytes = conds_bytes(live::interner_stats()) - b0;
    let (fx, t_build) = time(|| {
        frozen::Conds::from_conds_in(frozen::CondMode::Dnf, (0..n).map(|i| member!(frozen, i)))
    });
    assert_eq!(lx.len(), fx.len());
    println!(
        "one key n={n} wide={wide}: live grow by joins {:?}/join (+{grow_bytes} B); frozen from_conds {t_build:?}",
        t_grow / n as u32
    );
    // The frozen `and` of two antichains 1% apart takes minutes past a thousand members.
    let slow = n <= 1024 || std::env::var_os("ONE_KEY_SLOW").is_some();
    let (mut lr, lt) = ops!(live, lx, true);
    let (fr, ft) = ops!(frozen, fx, slow);
    if !slow {
        lr.1 = 0;
    }
    assert_eq!(
        (lr.0, lr.1, lr.2.is_some(), lr.3, lr.4),
        (fr.0, fr.1, fr.2.is_some(), fr.3, fr.4)
    );
    for (k, name) in [
        "and other key",
        "and 1% apart",
        "partial_cmp",
        "covers x n/3",
        "64 join_mut",
    ]
    .iter()
    .enumerate()
    {
        println!(
            "  {name:14}: frozen {:>12?} live {:>12?} {:8.1}x",
            ft[k],
            lt[k],
            ft[k].as_secs_f64() / lt[k].as_secs_f64()
        );
    }
}

#[test]
#[ignore]
fn antichains_one_key() {
    live::UNCHECKED.store(true, std::sync::atomic::Ordering::Relaxed);
    for (n, wide) in [(512, 0), (3087, 0), (3087, 16)] {
        one_key(n, wide);
    }
}

/// The share, in 1/1000ths, of each kind of `and` in the mix: from FX-File-Explorer's DNF
/// counters (6.29G calls, 292M memo hits, 60K misses), the 95% decided without the memo split
/// by a guess at how often each trivial case comes up.
const AND_MIX: [(AndKind, u32); 5] = [
    (AndKind::BothAlways, 600),
    (AndKind::OneAlways, 200),
    (AndKind::Same, 100),
    (AndKind::Never, 54),
    (AndKind::MemoHit, 46),
];

#[derive(Clone, Copy, Debug)]
enum AndKind {
    BothAlways,
    OneAlways,
    Same,
    Never,
    MemoHit,
}

/// The share, in 1/1000ths, of each kind of `join_mut` in the mix (a guess: real runs count
/// only joins).
const JOIN_MIX: [(JoinKind, u32); 5] = [
    (JoinKind::Same, 400),
    (JoinKind::Covered, 300),
    (JoinKind::SelfAlways, 100),
    (JoinKind::OtherNever, 100),
    (JoinKind::MemoHit, 100),
];

#[derive(Clone, Copy, Debug)]
enum JoinKind {
    Same,
    Covered,
    SelfAlways,
    OtherNever,
    MemoHit,
}

/// A deterministic stream of picks.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }

    fn kind<K: Copy>(&mut self, mix: &[(K, u32)]) -> K {
        let mut r = self.next(1000) as u32;
        for &(k, w) in mix {
            if r < w {
                return k;
            }
            r -= w;
        }
        unreachable!()
    }
}

const POOL_SINGLES: usize = 64;
const POOL_PAIRS: usize = 32;
const MIX_LEN: usize = 1 << 16;

/// The pool the mixes draw from: always, never, singles on one key, and two-member
/// antichains on another, which cover some singles.
macro_rules! pool {
    ($m:ident, $run:expr) => {{
        let mut pool = vec![$m::Conds::always(), $m::Conds::default()];
        for i in 0..POOL_SINGLES {
            pool.push($m::Conds::single($m::Cond::from_guards([
                $m::Guard::class_is(AccessPath::param(0), class($run, i)),
            ])));
        }
        for i in 0..POOL_PAIRS {
            pool.push($m::Conds::from_conds_in(
                $m::CondMode::Dnf,
                [
                    $m::Cond::from_guards([$m::Guard::class_is(
                        AccessPath::param(0),
                        class($run, 2 * i),
                    )]),
                    $m::Cond::from_guards([$m::Guard::class_is(
                        AccessPath::param(1),
                        class($run, i),
                    )]),
                ],
            ));
        }
        pool
    }};
}

fn and_pairs(mix: &[(AndKind, u32)]) -> Vec<(u16, u16)> {
    let mut r = Lcg(0x5eed);
    let any = |r: &mut Lcg| 2 + r.next(POOL_SINGLES + POOL_PAIRS) as u16;
    (0..MIX_LEN)
        .map(|_| match r.kind(mix) {
            AndKind::BothAlways => (0, 0),
            AndKind::OneAlways => {
                let x = any(&mut r);
                if r.next(2) == 0 { (x, 0) } else { (0, x) }
            }
            AndKind::Same => {
                let x = any(&mut r);
                (x, x)
            }
            AndKind::Never => {
                let x = if r.next(2) == 0 { 0 } else { any(&mut r) };
                if r.next(2) == 0 { (x, 1) } else { (1, x) }
            }
            // Singles on one key with pairs: the pairs' second member is on another key.
            AndKind::MemoHit => (
                2 + r.next(16) as u16,
                (2 + POOL_SINGLES + r.next(16)) as u16,
            ),
        })
        .collect()
}

fn join_pairs(mix: &[(JoinKind, u32)]) -> Vec<(u16, u16)> {
    let mut r = Lcg(0x7015);
    let any = |r: &mut Lcg| 2 + r.next(POOL_SINGLES + POOL_PAIRS) as u16;
    (0..MIX_LEN)
        .map(|_| match r.kind(mix) {
            JoinKind::Same => {
                let x = any(&mut r);
                (x, x)
            }
            // Pair `i` holds single `2i`.
            JoinKind::Covered => {
                let i = r.next(POOL_PAIRS);
                ((2 + POOL_SINGLES + i) as u16, (2 + 2 * i) as u16)
            }
            JoinKind::SelfAlways => (0, any(&mut r)),
            JoinKind::OtherNever => (any(&mut r), 1),
            JoinKind::MemoHit => (2 + r.next(16) as u16, 2 + 16 + r.next(16) as u16),
        })
        .collect()
}

/// Nanoseconds per call of `f` over `pairs`, `rounds` times, on each of `threads` threads at
/// once (wall time over one thread's calls).
fn per_call(
    threads: usize,
    rounds: usize,
    pairs: &[(u16, u16)],
    f: impl Fn(u16, u16) + Sync,
) -> f64 {
    let t = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                for _ in 0..rounds {
                    for &(a, b) in pairs {
                        f(a, b);
                    }
                }
            });
        }
    });
    t.elapsed().as_nanos() as f64 / (rounds * pairs.len()) as f64
}

/// The `and` and `join_mut` calls of a fixpoint: mostly trivial, then memo hits. Prints
/// ns/call, frozen and live, on 1 and 8 threads, and checks the live results against the
/// frozen ones.
#[test]
#[ignore]
fn trivial_mix() {
    use std::hint::black_box;
    let run = "mix_";
    let (lp, fp) = (pool!(live, run), pool!(frozen, run));
    let (ands, joins) = (and_pairs(&AND_MIX), join_pairs(&JOIN_MIX));
    // Warm the memos, and check.
    for &(a, b) in &ands {
        let (l, f) = (
            lp[a as usize].and(&lp[b as usize]),
            fp[a as usize].and(&fp[b as usize]),
        );
        assert_eq!(l.len(), f.len());
    }
    for &(a, b) in &joins {
        let (mut l, mut f) = (lp[a as usize].clone(), fp[a as usize].clone());
        assert_eq!(
            l.join_mut(lp[b as usize].clone()),
            f.join_mut(fp[b as usize].clone())
        );
        assert_eq!(l.len(), f.len());
    }
    let rounds: usize = std::env::var("MIX_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(200);
    for threads in [1, 8] {
        let fa = per_call(threads, rounds, &ands, |a, b| {
            black_box(fp[a as usize].and(&fp[b as usize]));
        });
        let la = per_call(threads, rounds, &ands, |a, b| {
            black_box(lp[a as usize].and(&lp[b as usize]));
        });
        println!(
            "and  mix, {threads} threads: frozen {fa:6.2} ns/call live {la:6.2} ns/call {:6.1}x",
            fa / la
        );
        let fj = per_call(threads, rounds, &joins, |a, b| {
            let mut x = fp[a as usize].clone();
            black_box(x.join_mut(fp[b as usize].clone()));
            black_box(x);
        });
        let lj = per_call(threads, rounds, &joins, |a, b| {
            let mut x = lp[a as usize].clone();
            black_box(x.join_mut(lp[b as usize].clone()));
            black_box(x);
        });
        println!(
            "join mix, {threads} threads: frozen {fj:6.2} ns/call live {lj:6.2} ns/call {:6.1}x",
            fj / lj
        );
        // A relation's "already holds" check, `new <= old`, on the join mix's pairs.
        let fl = per_call(threads, rounds, &joins, |a, b| {
            black_box(fp[b as usize] <= fp[a as usize]);
        });
        let ll = per_call(threads, rounds, &joins, |a, b| {
            black_box(lp[b as usize] <= lp[a as usize]);
        });
        println!(
            "<=   mix, {threads} threads: frozen {fl:6.2} ns/call live {ll:6.2} ns/call {:6.1}x",
            fl / ll
        );
    }
    // Each kind alone, on one thread.
    for (k, _) in AND_MIX {
        let ands = and_pairs(&[(k, 1000)]);
        let f = per_call(1, rounds, &ands, |a, b| {
            black_box(fp[a as usize].and(&fp[b as usize]));
        });
        let l = per_call(1, rounds, &ands, |a, b| {
            black_box(lp[a as usize].and(&lp[b as usize]));
        });
        println!(
            "  and  {:10}: frozen {f:6.2} ns/call live {l:6.2} ns/call {:6.1}x",
            format!("{k:?}"),
            f / l
        );
    }
    for (k, _) in JOIN_MIX {
        let joins = join_pairs(&[(k, 1000)]);
        let f = per_call(1, rounds, &joins, |a, b| {
            let mut x = fp[a as usize].clone();
            black_box(x.join_mut(fp[b as usize].clone()));
            black_box(x);
        });
        let l = per_call(1, rounds, &joins, |a, b| {
            let mut x = lp[a as usize].clone();
            black_box(x.join_mut(lp[b as usize].clone()));
            black_box(x);
        });
        println!(
            "  join {:10}: frozen {f:6.2} ns/call live {l:6.2} ns/call {:6.1}x",
            format!("{k:?}"),
            f / l
        );
        let f = per_call(1, rounds, &joins, |a, b| {
            black_box(fp[b as usize] <= fp[a as usize]);
        });
        let l = per_call(1, rounds, &joins, |a, b| {
            black_box(lp[b as usize] <= lp[a as usize]);
        });
        println!(
            "  <=   {:10}: frozen {f:6.2} ns/call live {l:6.2} ns/call {:6.1}x",
            format!("{k:?}"),
            f / l
        );
    }
}
