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
                $m::Cond::from_guards([$m::Guard::class_is(AccessPath::param($param), class($run, i))])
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
    let (la, lb) = (wide_antichain!(live, &run, 0, 0, n), wide_antichain!(live, &run, 1, 0, n));
    let (fa, fb) = (wide_antichain!(frozen, &run, 0, 0, n), wide_antichain!(frozen, &run, 1, 0, n));
    assert_eq!(la.len(), n);
    let (lp, lt) = time(|| la.and(&lb));
    let (fp, ft) = time(|| fa.and(&fb));
    assert_eq!(lp.len(), fp.len());
    println!("n={n:5} wide and     ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x", lp.len(), ft.as_secs_f64() / lt.as_secs_f64());
    let (ls, fs) = (wide_antichain!(live, &run, 0, 1, n), wide_antichain!(frozen, &run, 0, 1, n));
    let (lo, lt) = time(|| la.and(&ls));
    let (fo, ft) = time(|| fa.and(&fs));
    assert_eq!(lo.len(), fo.len());
    println!("n={n:5} wide overlap ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x", lo.len(), ft.as_secs_f64() / lt.as_secs_f64());
}

/// Prints frozen and live times of `and`, `join_mut` and `join_all` on antichains of `n`.
fn case(n: usize) {
    let run = format!("s{n}_");
    let (la, lb) = (antichain!(live, &run, 0, n), antichain!(live, &run, 1, n));
    let (fa, fb) = (antichain!(frozen, &run, 0, n), antichain!(frozen, &run, 1, n));

    let (lp, lt) = time(|| la.and(&lb));
    let (fp, ft) = time(|| fa.and(&fb));
    assert_eq!(lp.len(), fp.len());
    println!("n={n:5} and          ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x", lp.len(), ft.as_secs_f64() / lt.as_secs_f64());

    // A product joined with one more member: the join's covers scan.
    let extra = |m: usize| (n + m) % n;
    let (lb0, fb0) = (conds_bytes(live::interner_stats()), conds_bytes(frozen::interner_stats()));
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
                live::Cond::from_guards([live::Guard::class_is(AccessPath::param(0), class(&run, i))])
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
    println!("n={n:5} and overlap  ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x", lo.len(), ft.as_secs_f64() / lt.as_secs_f64());

    let (lj, lt) = time(|| <live::Conds as LatTop>::join_all(vec![la.clone(), lb.clone(), lp.clone()]));
    let (fj, ft) = time(|| <frozen::Conds as LatTop>::join_all(vec![fa.clone(), fb.clone(), fp.clone()]));
    assert_eq!(lj.len(), fj.len());
    println!("n={n:5} join_all     ({:7} members): frozen {ft:>12?} live {lt:>12?} {:6.1}x", lj.len(), ft.as_secs_f64() / lt.as_secs_f64());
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
                    $m::Cond::from_guards([$m::Guard::class_is(AccessPath::param(2), class(&run, i))])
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
    let frozen_max = std::env::var("GROW_FROZEN_MAX").ok().and_then(|m| m.parse().ok()).unwrap_or(1024);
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
        if std::env::var_os("SCALE_MAX").is_some_and(|m| m.to_str().and_then(|m| m.parse::<usize>().ok()).is_some_and(|m| n > m)) {
            break;
        }
        case(n);
        wide_case(n);
    }
}
