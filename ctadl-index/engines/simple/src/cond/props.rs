//! Property tests of conditions against a model built from sets of guards.
//!
//! The model reads guards only through their accessors and decides implication and the normal
//! forms by brute force; it calls none of the normalizing code it checks. Every property here
//! calls nothing that reads the process-wide mode, so they run in DNF in the test binary's
//! threads. Each test first checks its pinned examples, the inputs and values of the unit tests
//! of the same laws, then its generated cases.

mod cartesian;
mod memo;

use std::collections::BTreeSet;
use std::fmt;
use std::panic::Location;

use ctadl_index::facts::RootKind;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{TestCaseResult, TestRunner};

use super::*;
use crate::lat::LatTop;
use crate::testing::{
    Renaming, alloc_guard, alternatives, class_guard, cond, cond_of, conds, config, guard, guards,
    index_guard, renaming,
};

/// Runs `test` on `quick` cases of `strategy` (scaled by [`config`]), failing with proptest's
/// report of the shrunk case.
#[track_caller]
fn run<S>(quick: u32, strategy: S, test: impl Fn(S::Value) -> TestCaseResult)
where
    S: Strategy,
    S::Value: fmt::Debug,
{
    let mut config = config(quick);
    config.source_file = Some(Location::caller().file());
    let mut runner = TestRunner::new(config);
    if let Err(e) = runner.run(&strategy, test) {
        panic!("{e}\n{runner}");
    }
}

fn dnf(cs: impl IntoIterator<Item = Cond>) -> Conds {
    Conds::from_conds_in(CondMode::Dnf, cs)
}

// -- The model -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Class,
    Const,
    Alloc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Atom {
    Class(CallTargetObject),
    Const(Str),
}

/// A guard: its key (kind and path) and its outcomes, empty for an allocation guard.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct MGuard {
    kind: Kind,
    path: AccessPath,
    outs: BTreeSet<Atom>,
}

/// A conjunction of guards; empty is `true`.
type MCond = BTreeSet<MGuard>;

/// A disjunction of conditions; empty is never, `{true}` is always.
type MConds = BTreeSet<MCond>;

fn m_guard(g: &Guard) -> MGuard {
    let (kind, outs) = if g.is_index_alloc() {
        (Kind::Alloc, BTreeSet::new())
    } else if !g.classes().is_empty() {
        (
            Kind::Class,
            g.classes().iter().map(|&c| Atom::Class(c)).collect(),
        )
    } else {
        (
            Kind::Const,
            g.consts().iter().map(|&s| Atom::Const(s)).collect(),
        )
    };
    MGuard {
        kind,
        path: *g.path(),
        outs,
    }
}

fn m_cond(c: &Cond) -> MCond {
    c.guards().iter().map(m_guard).collect()
}

fn m_conds(cs: &Conds) -> MConds {
    cs.iter().map(m_cond).collect()
}

/// `h` implies `g`: one key, and `h`'s outcomes a subset of `g`'s.
fn m_guard_implied_by(g: &MGuard, h: &MGuard) -> bool {
    g.kind == h.kind && g.path == h.path && h.outs.is_subset(&g.outs)
}

/// `d` implies `c`: each guard of `c` is implied by one of `d`'s.
fn m_cond_implied_by(c: &MCond, d: &MCond) -> bool {
    c.iter().all(|g| d.iter().any(|h| m_guard_implied_by(g, h)))
}

/// `a ≤ b`: each member of `a` implies some member of `b`.
fn m_le(a: &MConds, b: &MConds) -> bool {
    a.iter().all(|c| b.iter().any(|k| m_cond_implied_by(k, c)))
}

/// The normal form of a conjunction: no guard another, distinct, guard implies.
fn m_norm(gs: impl IntoIterator<Item = MGuard>) -> MCond {
    let all: BTreeSet<MGuard> = gs.into_iter().collect();
    all.iter()
        .filter(|g| !all.iter().any(|h| h != *g && m_guard_implied_by(g, h)))
        .cloned()
        .collect()
}

/// The minimal antichain: the members no other, distinct, member is implied by.
fn m_minimal(cs: impl IntoIterator<Item = MCond>) -> MConds {
    let all: BTreeSet<MCond> = cs.into_iter().collect();
    all.iter()
        .filter(|d| !all.iter().any(|c| c != *d && m_cond_implied_by(c, d)))
        .cloned()
        .collect()
}

fn m_and(a: &MConds, b: &MConds) -> MConds {
    m_minimal(
        a.iter()
            .flat_map(|c| b.iter().map(move |d| m_norm(c.iter().chain(d).cloned()))),
    )
}

fn m_join(a: &MConds, b: &MConds) -> MConds {
    m_minimal(a.iter().chain(b).cloned())
}

#[test]
fn model_by_hand() {
    let g = |i, cs: &[&str]| m_guard(&class_guard(i, cs));
    fn c<const N: usize>(gs: [MGuard; N]) -> MCond {
        gs.into_iter().collect()
    }
    let (y, z) = (g(1, &["Y"]), g(1, &["Z"]));
    let (yz, wz, wy) = (g(1, &["Y", "Z"]), g(1, &["W", "Z"]), g(1, &["W", "Y"]));
    let q = g(2, &["Y"]);

    // Set-valued guards on one key: a subset implies, incomparable sets both stay.
    assert!(m_guard_implied_by(&yz, &y));
    assert!(!m_guard_implied_by(&y, &yz));
    assert!(!m_guard_implied_by(&y, &q), "another path is another key");
    let alloc = m_guard(&alloc_guard(1));
    let konst = m_guard(&index_guard(1, &["a"]));
    assert!(m_guard_implied_by(&alloc, &alloc));
    assert!(
        !m_guard_implied_by(&alloc, &konst),
        "another kind is another key"
    );
    assert_eq!(m_norm([yz.clone(), y.clone()]), c([y.clone()]));
    assert_eq!(
        m_norm([yz.clone(), wz.clone()]),
        c([yz.clone(), wz.clone()])
    );
    assert_eq!(m_norm([]), MCond::new());

    // A longer condition weaker than a shorter one: `p : {Y, Z} ∧ p : {W, Z}` is implied by
    // `p : Z`, not the other way around.
    let long = c([yz.clone(), wz.clone()]);
    let short = c([z.clone()]);
    assert!(m_cond_implied_by(&long, &short));
    assert!(!m_cond_implied_by(&short, &long));
    assert!(
        m_cond_implied_by(&MCond::new(), &short),
        "`true` is implied by anything"
    );

    // An antichain whose shortest member is not minimal: `p : Y` implies the longer
    // `p : {Y, Z} ∧ p : {W, Y}`, so only the longer stays.
    let longer = c([yz.clone(), wy.clone()]);
    assert_eq!(
        m_minimal([c([y.clone()]), longer.clone()]),
        MConds::from([longer.clone()])
    );
    // `true` absorbs every alternative; never is empty.
    assert_eq!(
        m_minimal([c([y.clone()]), MCond::new()]),
        MConds::from([MCond::new()])
    );
    assert_eq!(m_minimal([]), MConds::new());

    // The order, join and meet.
    let ys = MConds::from([c([y.clone()])]);
    let zs = MConds::from([c([z.clone()])]);
    let yzs = MConds::from([c([yz.clone()])]);
    assert!(m_le(&ys, &yzs) && !m_le(&yzs, &ys));
    assert!(!m_le(&ys, &zs) && !m_le(&zs, &ys));
    assert!(m_le(&MConds::new(), &ys) && m_le(&ys, &MConds::from([MCond::new()])));
    assert_eq!(
        m_join(&ys, &zs),
        MConds::from([c([y.clone()]), c([z.clone()])])
    );
    assert_eq!(m_join(&ys, &yzs), yzs);
    assert_eq!(m_and(&ys, &zs), MConds::from([c([y.clone(), z.clone()])]));
    assert_eq!(m_and(&ys, &yzs), ys);
    assert_eq!(m_and(&ys, &MConds::new()), MConds::new());
    assert_eq!(m_and(&ys, &MConds::from([MCond::new()])), ys);
}

// -- Property 1: canonical form and conjunction ---------------------------------------------

/// `from_guards` is the model's normal form, whatever the order, and idempotent; `and` and `with`
/// are `from_guards` of the union; `and` is commutative, associative and idempotent, with `true`
/// its identity.
fn check_cond_canonical(
    gs: &[Guard],
    shuffled: &[Guard],
    hs: &[Guard],
    ks: &[Guard],
    g: &Guard,
) -> TestCaseResult {
    let c = Cond::from_guards(gs.to_vec());
    prop_assert_eq!(
        m_cond(&c),
        m_norm(gs.iter().map(m_guard)),
        "from_guards({:?})",
        gs
    );
    prop_assert_eq!(
        &Cond::from_guards(shuffled.to_vec()),
        &c,
        "order of {:?}",
        gs
    );
    prop_assert_eq!(&Cond::from_guards(c.guards().to_vec()), &c, "idempotent");

    let d = Cond::from_guards(hs.to_vec());
    let e = Cond::from_guards(ks.to_vec());
    let cd = c.and(&d);
    let union = || c.guards().iter().chain(d.guards()).cloned();
    prop_assert_eq!(&cd, &Cond::from_guards(union()), "{:?} ∧ {:?}", c, d);
    prop_assert_eq!(m_cond(&cd), m_norm(union().map(|g| m_guard(&g))));
    prop_assert_eq!(&d.and(&c), &cd, "commutative");
    prop_assert_eq!(&cd.and(&e), &c.and(&d.and(&e)), "associative");
    prop_assert_eq!(&c.and(&c), &c, "idempotent");
    prop_assert_eq!(&c.and(&Cond::always()), &c);
    prop_assert_eq!(&Cond::always().and(&c), &c);

    let with = c.with(g.clone());
    let plus = c.guards().iter().cloned().chain([g.clone()]);
    prop_assert_eq!(&with, &Cond::from_guards(plus), "{:?} ∧ {:?}", c, g);
    prop_assert_eq!(&with, &c.and(&Cond::from_guards([g.clone()])));
    Ok(())
}

/// The guards and a shuffle of them.
fn guards_and_shuffle() -> impl Strategy<Value = (Vec<Guard>, Vec<Guard>)> {
    guards().prop_flat_map(|v| (Just(v.clone()), Just(v).prop_shuffle()))
}

#[test]
fn cond_canonical_form_and_conjunction() {
    let check = |gs: Vec<Guard>, hs: &[Guard]| {
        let shuffled: Vec<Guard> = gs.iter().rev().cloned().collect();
        check_cond_canonical(&gs, &shuffled, hs, &[], &class_guard(1, &["W", "Y"])).unwrap();
    };
    let y = || class_guard(1, &["Y"]);
    let z = || class_guard(1, &["Z"]);
    let yz = || class_guard(1, &["Y", "Z"]);
    let wz = || class_guard(1, &["W", "Z"]);
    let ab = || index_guard(1, &["a", "b"]);
    let a = || index_guard(1, &["a"]);

    // a_conjunction_drops_a_guard_another_implies
    check(vec![z(), y(), y()], &[yz()]);
    check(vec![yz(), y()], &[class_guard(1, &["W", "Y"])]);
    check(vec![ab(), a()], &[]);
    let c = cond_of([z(), y(), y()]);
    assert_eq!(c, cond_of([y(), z()]));
    assert_eq!(c.guards().len(), 2);
    assert!(Cond::always().is_always());
    assert_eq!(Cond::always().and(&c), c);
    let ycond = cond_of([y()]);
    assert_eq!(cond_of([yz(), y()]), ycond);
    assert_eq!(cond_of([y(), yz()]), ycond);
    assert_eq!(ycond.with(class_guard(1, &["W", "Y"])), ycond);
    assert_eq!(cond_of([class_guard(1, &["W", "Y"])]).and(&ycond), ycond);
    assert_eq!(cond_of([ab(), a()]), cond_of([a()]));

    // a_conjunction_keeps_incomparable_guards_on_one_key
    check(vec![yz(), wz()], &[z()]);
    let c = cond_of([yz(), wz()]);
    assert_eq!(c.guards().len(), 2);
    assert_ne!(c, cond_of([z()]));
    assert!(c.implied_by(&cond_of([z()])));
    assert_eq!(cond_of([y(), z()]).guards().len(), 2);

    run(
        1_000,
        (guards_and_shuffle(), guards(), guards(), guard()),
        |((gs, shuffled), hs, ks, g)| check_cond_canonical(&gs, &shuffled, &hs, &ks, &g),
    );
}

// -- Property 2: implication is the model's order -------------------------------------------

fn check_guard_implication(g: &Guard, h: &Guard) -> TestCaseResult {
    prop_assert_eq!(
        g.implied_by(h),
        m_guard_implied_by(&m_guard(g), &m_guard(h)),
        "{:?} implied by {:?}",
        g,
        h
    );
    prop_assert!(g.implied_by(g));
    Ok(())
}

/// `Cond::implied_by` is the model's on every pair of `cs`, a preorder, and antisymmetric.
fn check_cond_implication(cs: &[Cond]) -> TestCaseResult {
    for c in cs {
        prop_assert!(c.implied_by(c), "reflexive: {:?}", c);
        for d in cs {
            let le = c.implied_by(d);
            prop_assert_eq!(
                le,
                m_cond_implied_by(&m_cond(c), &m_cond(d)),
                "{:?} implied by {:?}",
                c,
                d
            );
            prop_assert!(
                !(le && d.implied_by(c)) || c == d,
                "antisymmetric: {:?}, {:?}",
                c,
                d
            );
            for e in cs {
                prop_assert!(
                    !(le && d.implied_by(e)) || c.implied_by(e),
                    "transitive: {:?}, {:?}, {:?}",
                    c,
                    d,
                    e
                );
            }
        }
    }
    Ok(())
}

#[test]
fn implication_is_the_model_order() {
    let y = || class_guard(1, &["Y"]);
    let z = || class_guard(1, &["Z"]);
    let yz = || class_guard(1, &["Y", "Z"]);
    let ab = || index_guard(1, &["a", "b"]);
    let b = || index_guard(1, &["b"]);

    // a_guard_is_implied_by_a_smaller_set_on_the_same_key
    let cases = [
        (yz(), y(), true),
        (yz(), yz(), true),
        (y(), yz(), false),
        (y(), z(), false),
        (yz(), class_guard(2, &["Y"]), false),
        (ab(), b(), true),
        (b(), ab(), false),
        (ab(), index_guard(2, &["b"]), false),
        (alloc_guard(1), alloc_guard(1), true),
        (alloc_guard(1), alloc_guard(2), false),
        (alloc_guard(1), index_guard(1, &["a"]), false),
        (ab(), alloc_guard(1), false),
        (ab(), class_guard(1, &["a"]), false),
    ];
    for (g, h, implied) in cases {
        check_guard_implication(&g, &h).unwrap();
        assert_eq!(g.implied_by(&h), implied, "{g:?} implied by {h:?}");
    }

    // a_cond_is_implied_guard_by_guard
    let ycond = cond_of([y()]);
    let yz2 = cond_of([y(), class_guard(2, &["Z"])]);
    let c = cond_of([yz(), class_guard(2, &["Y"])]);
    let d2 = cond_of([z(), class_guard(2, &["Y"]), class_guard(3, &["Y"])]);
    let e = cond_of([z(), class_guard(2, &["Y", "Z"])]);
    check_cond_implication(&[
        ycond.clone(),
        yz2.clone(),
        c.clone(),
        d2.clone(),
        e.clone(),
        Cond::always(),
    ])
    .unwrap();
    assert!(ycond.implied_by(&yz2));
    assert!(!yz2.implied_by(&ycond));
    assert!(Cond::always().implied_by(&ycond));
    assert!(ycond.implied_by(&ycond));
    assert!(c.implied_by(&d2));
    assert!(!d2.implied_by(&c));
    assert!(Cond::always().implied_by(&c));
    assert!(!c.implied_by(&Cond::always()));
    assert!(!c.implied_by(&e));

    // A guard on the first's key, so that two guards often share one; and conditions with a
    // conjunction of two of them, which implies both.
    let guards = (guard(), guard()).prop_map(|(g, h)| {
        let same_key = h.with_path(*g.path());
        (g, h, same_key)
    });
    run(
        1_000,
        (guards, cond(), cond(), cond()),
        |((g, h, k), c, d, e)| {
            check_guard_implication(&g, &h)?;
            check_guard_implication(&g, &k)?;
            check_guard_implication(&k, &g)?;
            let cd = c.and(&d);
            check_cond_implication(&[c, d, e, cd, Cond::from_guards([g, k])])
        },
    );
}

// -- Property 3: covers and partial_cmp are the order ---------------------------------------

/// `covers` and `partial_cmp` are the model's order on every pair of `xs`, and `Equal` exactly
/// for equal handles; `≤` is a preorder.
fn check_conds_order(xs: &[Conds], cs: &[Cond]) -> TestCaseResult {
    for a in xs {
        let ma = m_conds(a);
        for c in cs.iter().chain(xs.iter().flat_map(|x| x.iter())) {
            let model = ma.iter().any(|k| m_cond_implied_by(k, &m_cond(c)));
            prop_assert_eq!(a.covers(c), model, "{:?} covers {:?}", a, c);
        }
        for b in xs {
            let mb = m_conds(b);
            let want = match (m_le(&ma, &mb), m_le(&mb, &ma)) {
                (true, true) => Some(Ordering::Equal),
                (true, false) => Some(Ordering::Less),
                (false, true) => Some(Ordering::Greater),
                (false, false) => None,
            };
            let got = a.partial_cmp(b);
            // The one-way comparisons are partial_cmp's.
            prop_assert_eq!(
                [a <= b, a >= b, a < b, a > b],
                [
                    matches!(got, Some(Ordering::Less | Ordering::Equal)),
                    matches!(got, Some(Ordering::Greater | Ordering::Equal)),
                    got == Some(Ordering::Less),
                    got == Some(Ordering::Greater),
                ]
            );
            prop_assert_eq!(got, want, "{:?} against {:?}", a, b);
            prop_assert_eq!(
                got == Some(Ordering::Equal),
                a == b,
                "{:?} against {:?}",
                a,
                b
            );
            for c in xs {
                prop_assert!(
                    !(a <= b && b <= c) || a <= c,
                    "transitive: {:?}, {:?}, {:?}",
                    a,
                    b,
                    c
                );
            }
        }
    }
    Ok(())
}

fn any_conds() -> impl Strategy<Value = Conds> {
    prop_oneof![conds(CondMode::Dnf), conds(CondMode::Cartesian)]
}

#[test]
fn covers_and_partial_cmp_are_the_order() {
    let y = cond_of([class_guard(1, &["Y"])]);
    let z = cond_of([class_guard(1, &["Z"])]);
    let yz = cond_of([class_guard(1, &["Y", "Z"])]);
    let pinned = [
        Conds::default(),
        Conds::always(),
        Conds::single(y.clone()),
        Conds::single(yz.clone()),
        dnf(vec![y.clone(), z.clone()]),
    ];
    check_conds_order(&pinned, &[y.clone(), z.clone(), yz.clone(), Cond::always()]).unwrap();
    assert!(Conds::single(y.clone()) < Conds::single(yz.clone()));
    assert!(Conds::single(y.clone()) < Conds::always());
    assert_eq!(
        Conds::single(y.clone()).partial_cmp(&Conds::single(z.clone())),
        None
    );

    // A join of two operands, so that comparable pairs are common.
    let xs = (any_conds(), any_conds(), any_conds()).prop_map(|(a, b, c)| {
        let ab = Conds::from_conds_in(CondMode::Dnf, a.iter().chain(b.iter()).cloned());
        [a, b, c, ab]
    });
    run(1_000, (xs, cond()), |(xs, c)| check_conds_order(&xs, &[c]));
}

// -- Property 4: renaming and discharge -----------------------------------------------------

/// The image of a guard's root under `r`; `None` when it has none.
fn image(r: &Renaming, g: &Guard) -> Option<FlowVariable> {
    r.apply(g.path().base.as_root()?)
}

/// `map_roots` is `None` exactly when some root has no image, and otherwise the model's normal
/// form of the renamed guards; with every root mapped, it commutes with `and`.
fn check_map_roots(c: &Cond, d: &Cond, r: &Renaming) -> TestCaseResult {
    let f = |root| r.apply(root);
    let mapped = c.map_roots(f);
    prop_assert_eq!(
        mapped.is_none(),
        c.guards().iter().any(|g| image(r, g).is_none()),
        "{:?} under {:?}",
        c,
        r
    );
    if let Some(m) = &mapped {
        let renamed = c.guards().iter().map(|g| {
            let mut mg = m_guard(g);
            mg.path = g.path().rebase(image(r, g).unwrap());
            mg
        });
        prop_assert_eq!(m_cond(m), m_norm(renamed), "{:?} under {:?}", c, r);
    }
    if let (Some(mc), Some(md)) = (mapped, d.map_roots(f)) {
        prop_assert_eq!(
            c.and(d).map_roots(f),
            Some(mc.and(&md)),
            "({:?} ∧ {:?}) under {:?}",
            c,
            d,
            r
        );
    }
    Ok(())
}

/// `discharge(g, by, extra)` is `from_guards` of `c`'s other guards, `by` and `extra`'s guards.
fn check_discharge(c: &Cond, g: &Guard, by: &Option<Guard>, extra: &Cond) -> TestCaseResult {
    let rest = || {
        c.guards()
            .iter()
            .filter(|h| *h != g)
            .chain(by)
            .chain(extra.guards())
            .cloned()
    };
    let got = c.discharge(g, by, extra);
    prop_assert_eq!(
        &got,
        &Cond::from_guards(rest()),
        "{:?} discharging {:?} by {:?} ∧ {:?}",
        c,
        g,
        by,
        extra
    );
    prop_assert_eq!(m_cond(&got), m_norm(rest().map(|h| m_guard(&h))));
    Ok(())
}

#[test]
fn map_roots_and_discharge() {
    // discharge_and_rename, but for its rendering.
    let (foo, bar) = (FunctionId::new(0), FunctionId::new(1));
    let g = class_guard(1, &["Y"]);
    let h = class_guard(2, &["Y"]);
    let c = cond_of([g.clone(), h.clone()]);
    assert_eq!(c.first_open(foo, bar), Some(g.clone()));
    assert!(c.is_closed_in(foo, foo));
    check_discharge(&c, &g, &None, &Cond::always()).unwrap();
    assert_eq!(
        c.discharge(&g, &None, &Cond::always()),
        cond_of([h.clone()])
    );
    let renamed = c
        .map_roots(|r| match r.kind() {
            RootKind::Formal(i) if *i >= 0 => Some(Base::Param(*i).pack()),
            _ => None,
        })
        .unwrap();
    assert!(renamed.is_closed_in(bar, bar));
    assert!(c.map_roots(|_| None).is_none());

    let discharged = (
        cond(),
        any::<prop::sample::Index>(),
        guard(),
        prop::option::of(guard()),
        cond(),
    );
    run(
        1_000,
        (cond(), cond(), renaming(), discharged),
        |(c, d, r, (e, i, g, by, extra))| {
            check_map_roots(&c, &d, &r)?;
            check_discharge(&e, &g, &by, &extra)?;
            // A guard the condition has, which `discharge` removes.
            if !e.guards().is_empty() {
                let own = i.get(e.guards()).clone();
                check_discharge(&e, &own, &by, &extra)?;
            }
            Ok(())
        },
    );
}

// -- Property 6: the DNF normal form --------------------------------------------------------

/// `from_conds_in(Dnf, cs)` is the model's minimal antichain, whatever the order, and idempotent.
fn check_dnf_normal_form(cs: &[Cond], shuffled: &[Cond]) -> TestCaseResult {
    let x = Conds::from_conds_in(CondMode::Dnf, cs.to_vec());
    prop_assert_eq!(m_conds(&x), m_minimal(cs.iter().map(m_cond)), "{:?}", cs);
    prop_assert_eq!(
        &Conds::from_conds_in(CondMode::Dnf, shuffled.to_vec()),
        &x,
        "order of {:?}",
        cs
    );
    prop_assert_eq!(
        &Conds::from_conds_in(CondMode::Dnf, x.iter().cloned()),
        &x,
        "idempotent"
    );
    Ok(())
}

#[test]
fn dnf_normal_form() {
    let check = |cs: Vec<Cond>| {
        let shuffled: Vec<Cond> = cs.iter().rev().cloned().collect();
        check_dnf_normal_form(&cs, &shuffled).unwrap();
        Conds::from_conds_in(CondMode::Dnf, cs)
    };

    // conds_keep_only_the_minimal_conditions
    let y = cond_of([class_guard(1, &["Y"])]);
    let yz = cond_of([class_guard(1, &["Y"]), class_guard(2, &["Z"])]);
    let z = cond_of([class_guard(2, &["Z"])]);
    let cs = check(vec![yz.clone(), y.clone(), z.clone()]);
    assert_eq!(cs.len(), 2, "{cs:?}");
    assert!(cs.covers(&yz));
    let all = check(vec![yz, Cond::always(), y]);
    assert_eq!(all, Conds::always());
    assert!(all.holds_always());

    // dnf_keeps_the_weakest_of_comparable_conditions
    let y = cond_of([class_guard(1, &["Y"])]);
    let yz = cond_of([class_guard(1, &["Y", "Z"])]);
    assert_eq!(
        check(vec![y.clone(), yz.clone()]),
        Conds::single(yz.clone())
    );
    assert_eq!(
        check(vec![yz.clone(), y.clone()]),
        Conds::single(yz.clone())
    );
    let yw = cond_of([class_guard(1, &["Y"]), class_guard(2, &["W"])]);
    assert_eq!(check(vec![yw, yz.clone()]), Conds::single(yz));

    let alternatives = alternatives().prop_flat_map(|v| (Just(v.clone()), Just(v).prop_shuffle()));
    run(1_000, alternatives, |(cs, shuffled)| {
        check_dnf_normal_form(&cs, &shuffled)
    });
}

// -- Property 7: DNF is a distributive lattice ----------------------------------------------

fn join(a: &Conds, b: &Conds) -> Conds {
    let mut j = a.clone();
    j.join_mut(b.clone());
    j
}

fn meet(a: &Conds, b: &Conds) -> Conds {
    let mut m = a.clone();
    m.meet_mut(b.clone());
    m
}

/// The lattice laws on `a`, `b` and `c`, each result against the model.
fn check_lattice(a: &Conds, b: &Conds, c: &Conds) -> TestCaseResult {
    let (never, always) = (Conds::default(), Conds::always());
    let (ma, mb) = (m_conds(a), m_conds(b));

    let mut j = a.clone();
    let changed = j.join_mut(b.clone());
    prop_assert_eq!(m_conds(&j), m_join(&ma, &mb), "{:?} ⊔ {:?}", a, b);
    prop_assert_eq!(
        changed,
        j != *a,
        "{:?} ⊔ {:?} = {:?} reports the change",
        a,
        b,
        j
    );
    let mut m = a.clone();
    let changed = m.meet_mut(b.clone());
    prop_assert_eq!(m_conds(&m), m_and(&ma, &mb), "{:?} ∧ {:?}", a, b);
    prop_assert_eq!(
        changed,
        m != *a,
        "{:?} ∧ {:?} = {:?} reports the change",
        a,
        b,
        m
    );

    prop_assert_eq!(&join(b, a), &j, "⊔ commutative");
    prop_assert_eq!(&meet(b, a), &m, "∧ commutative");
    prop_assert_eq!(&join(&j, c), &join(a, &join(b, c)), "⊔ associative");
    prop_assert_eq!(&meet(&m, c), &meet(a, &meet(b, c)), "∧ associative");
    prop_assert_eq!(&join(a, a), a, "⊔ idempotent");
    prop_assert_eq!(&meet(a, a), a, "∧ idempotent");
    prop_assert_eq!(&join(a, &m), a, "absorption");
    prop_assert_eq!(&meet(a, &j), a, "absorption");
    prop_assert_eq!(
        &meet(a, &join(b, c)),
        &join(&m, &meet(a, c)),
        "∧ distributes over ⊔"
    );
    prop_assert_eq!(
        &join(a, &meet(b, c)),
        &meet(&j, &join(a, c)),
        "⊔ distributes over ∧"
    );

    prop_assert_eq!(&join(a, &never), a);
    prop_assert_eq!(&join(&never, a), a);
    prop_assert_eq!(&meet(a, &never), &never);
    prop_assert_eq!(&meet(&never, a), &never);
    prop_assert_eq!(&meet(a, &always), a);
    prop_assert_eq!(&meet(&always, a), a);
    prop_assert_eq!(&join(a, &always), &always);
    prop_assert_eq!(&join(&always, a), &always);

    prop_assert!(
        *a <= j && *b <= j,
        "{:?} ⊔ {:?} = {:?} is an upper bound",
        a,
        b,
        j
    );
    prop_assert!(
        m <= *a && m <= *b,
        "{:?} ∧ {:?} = {:?} is a lower bound",
        a,
        b,
        m
    );
    prop_assert_eq!(
        *a <= *b,
        j == *b,
        "{:?} ≤ {:?} iff the join is the second",
        a,
        b
    );
    prop_assert_eq!(
        *a <= *b,
        m == *a,
        "{:?} ≤ {:?} iff the meet is the first",
        a,
        b
    );
    Ok(())
}

/// `join_all` is the fold of `join_mut`.
fn check_join_all(xs: &[Conds]) -> TestCaseResult {
    let mut fold = xs[0].clone();
    for x in &xs[1..] {
        fold.join_mut(x.clone());
    }
    prop_assert_eq!(&Conds::join_all(xs.to_vec()), &fold, "join_all({:?})", xs);
    Ok(())
}

/// `and_guard(g)` is `and` with `{g}`.
fn check_and_guard(a: &Conds, g: &Guard) -> TestCaseResult {
    let want = a.and(&Conds::single(Cond::from_guards([g.clone()])));
    prop_assert_eq!(&a.and_guard(g.clone()), &want, "{:?} ∧ {:?}", a, g);
    Ok(())
}

#[test]
fn dnf_is_a_distributive_lattice() {
    // join_grows_and_reports_change
    let y = cond_of([class_guard(1, &["Y"])]);
    let z = cond_of([class_guard(1, &["Z"])]);
    let mut cs = Conds::single(y.clone());
    for x in [
        Conds::single(y.clone()),
        Conds::single(y.and(&z)),
        Conds::single(z.clone()),
    ] {
        check_lattice(&cs, &x, &Conds::always()).unwrap();
    }
    assert!(!cs.join_mut(Conds::single(y.clone())));
    assert!(
        !cs.join_mut(Conds::single(y.and(&z))),
        "a superset adds nothing"
    );
    assert!(cs.join_mut(Conds::single(z.clone())));
    assert_eq!(cs.len(), 2);
    assert!(cs.join_mut(Conds::always()));
    assert_eq!(cs, Conds::always());
    assert!(Conds::single(y.clone()) < Conds::always());

    // and_distributes_over_the_antichain
    let w = cond_of([class_guard(2, &["Y"])]);
    let a = dnf(vec![y.clone(), z.clone()]);
    let b = Conds::single(w.clone());
    check_lattice(&a, &b, &Conds::always()).unwrap();
    assert_eq!(a.and(&b), dnf(vec![y.and(&w), z.and(&w)]));
    assert_eq!(a.and(&Conds::always()), a);

    // partial_order_agrees_with_join_in_dnf: its samples, pairwise and as a fold.
    let yw = cond_of([class_guard(1, &["Y"]), class_guard(2, &["W"])]);
    let samples = [
        Conds::default(),
        Conds::always(),
        Conds::single(y.clone()),
        Conds::single(z.clone()),
        Conds::single(yw.clone()),
        dnf(vec![y.clone(), z.clone()]),
        dnf(vec![yw, z]),
        Conds::single(cond_of([class_guard(1, &["Y", "Z"])])),
    ];
    for a in &samples {
        for b in &samples {
            for c in &samples {
                check_lattice(a, b, c).unwrap();
            }
        }
    }
    for n in 1..=samples.len() {
        check_join_all(&samples[..n]).unwrap();
    }

    let operands = (
        conds(CondMode::Dnf),
        conds(CondMode::Dnf),
        conds(CondMode::Dnf),
    );
    let all = vec(conds(CondMode::Dnf), 1..=4);
    run(1_000, (operands, all, guard()), |((a, b, c), all, g)| {
        check_lattice(&a, &b, &c)?;
        check_join_all(&all)?;
        check_and_guard(&a, &g)
    });
}
