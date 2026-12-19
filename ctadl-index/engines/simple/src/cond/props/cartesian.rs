//! The Cartesian properties: the merge over-approximates DNF, and the join is an upper bound.
//!
//! Property 8 calls only `from_conds_in`, which takes the mode as an argument, so it runs in the
//! test binary's threads. Properties 9 to 11 call operations that read the process-wide mode, so
//! each runs in a child process of its own, in Cartesian.

use super::*;
use crate::access_path::Show;
use crate::names;
use crate::testing::{in_own_process, with_mode};

fn cart(cs: impl IntoIterator<Item = Cond>) -> Conds {
    Conds::from_conds_in(CondMode::Cartesian, cs)
}

/// Printing in the procedure `foo`.
fn cx() -> crate::access_path::Cx<'static> {
    names::cx(names::proc_("foo"))
}

/// A guard's key: its kind and path.
fn m_key(g: &MGuard) -> (Kind, AccessPath) {
    (g.kind, g.path)
}

/// The guards of `c` on `key` with the fewest outcomes.
fn m_narrowest(c: &MCond, key: (Kind, AccessPath)) -> Vec<&MGuard> {
    let on_key: Vec<&MGuard> = c.iter().filter(|g| m_key(g) == key).collect();
    let width = on_key.iter().map(|g| g.outs.len().max(1)).min();
    on_key
        .into_iter()
        .filter(|g| Some(g.outs.len().max(1)) == width)
        .collect()
}

// -- Property 8: the Cartesian merge over-approximates DNF ----------------------------------

/// `from_conds_in(Cartesian, cs)` has at most one member, is the DNF normal form when that has
/// at most one, and is otherwise the merge: a guard on each key every minimal alternative has,
/// whose outcomes are the union of one narrowest guard of each alternative on that key. So it is
/// ≥ DNF, and it does not depend on the order of `cs`.
fn check_cartesian_merge(cs: &[Cond], shuffled: &[Cond]) -> TestCaseResult {
    let x = cart(cs.to_vec());
    let mx = m_conds(&x);
    let min = m_minimal(cs.iter().map(m_cond));
    prop_assert!(x.len() <= 1, "{:?} has {} members", x, x.len());
    prop_assert_eq!(&cart(shuffled.to_vec()), &x, "order of {:?}", cs);
    prop_assert!(m_le(&min, &mx), "{:?} is not above DNF's {:?}", x, min);
    if min.len() <= 1 {
        prop_assert_eq!(mx, min, "{:?}: one minimal alternative is itself", cs);
        return Ok(());
    }
    let merged = mx.first().expect("a merge of alternatives is not never");
    let keys: BTreeSet<_> = merged.iter().map(m_key).collect();
    let common: BTreeSet<_> = min
        .iter()
        .map(|c| c.iter().map(m_key).collect::<BTreeSet<_>>())
        .reduce(|a, b| &a & &b)
        .expect("two or more alternatives");
    prop_assert_eq!(&keys, &common, "the keys of {:?} from {:?}", x, cs);
    prop_assert_eq!(merged.len(), keys.len(), "one guard per key in {:?}", x);
    for g in merged {
        let mut widest = BTreeSet::new();
        for c in &min {
            let narrowest = m_narrowest(c, m_key(g));
            prop_assert!(
                narrowest.iter().any(|h| h.outs.is_subset(&g.outs)),
                "{:?} in {:?} holds no narrowest guard of {:?}",
                g,
                x,
                c
            );
            widest.extend(narrowest.into_iter().flat_map(|h| h.outs.iter().copied()));
        }
        prop_assert!(
            g.outs.is_subset(&widest),
            "{:?} in {:?} is wider than the union of the narrowest guards of {:?}",
            g,
            x,
            min
        );
    }
    Ok(())
}

#[test]
fn cartesian_over_approximates_dnf() {
    let check = |cs: Vec<Cond>| {
        let shuffled: Vec<Cond> = cs.iter().rev().cloned().collect();
        check_cartesian_merge(&cs, &shuffled).unwrap();
        cart(cs)
    };
    let y1 = || class_guard(1, &["Y"]);

    // cartesian_unions_a_key_across_alternatives
    let a = class_guard(2, &["Y"]);
    let cs = check(vec![
        cond_of([a.clone(), y1()]),
        cond_of([a.clone(), class_guard(1, &["Z"])]),
    ]);
    assert_eq!(
        cs,
        Conds::single(cond_of([a.clone(), class_guard(1, &["Y", "Z"])]))
    );
    assert_eq!(
        cs.show(cx()).to_string(),
        "{par_1@foo : {Y, Z} ∧ par_2@foo : Y}"
    );
    let ks = check(vec![
        cond_of([index_guard(1, &["a"])]),
        cond_of([index_guard(1, &["b"])]),
    ]);
    assert_eq!(ks, Conds::single(cond_of([index_guard(1, &["a", "b"])])));
    let ns = check(vec![
        cond_of([alloc_guard(1)]),
        cond_of([alloc_guard(1), a.clone()]),
    ]);
    assert_eq!(ns, Conds::single(cond_of([alloc_guard(1)])));

    // cartesian_drops_a_key_some_alternative_lacks
    assert_eq!(
        check(vec![cond_of([a.clone(), y1()]), cond_of([a.clone()])]),
        Conds::single(cond_of([a.clone()]))
    );
    assert_eq!(
        check(vec![
            cond_of([a.clone(), y1()]),
            cond_of([class_guard(2, &["Z"]), class_guard(3, &["Y"])]),
        ]),
        Conds::single(cond_of([class_guard(2, &["Y", "Z"])]))
    );
    assert_eq!(
        check(vec![cond_of([a.clone()]), cond_of([y1()])]),
        Conds::always()
    );

    // cartesian_merges_only_guards_of_one_kind_and_key
    assert_eq!(
        check(vec![cond_of([y1()]), cond_of([class_guard(2, &["Y"])])]),
        Conds::always()
    );
    assert_eq!(
        check(vec![
            cond_of([index_guard(1, &["a"])]),
            cond_of([alloc_guard(1)])
        ]),
        Conds::always()
    );

    // cartesian_unions_each_alternatives_smallest_set
    let cs = check(vec![
        cond_of([
            class_guard(1, &["Y", "Z"]),
            class_guard(1, &["W", "Y", "Z"]),
        ]),
        cond_of([class_guard(1, &["W"])]),
    ]);
    assert_eq!(
        cs,
        Conds::single(cond_of([class_guard(1, &["W", "Y", "Z"])]))
    );
    // Not from that test, whose first alternative normalizes to one guard: here `p : W` and
    // `p : {Y, Z}` both stay, and only the narrower, `p : W`, joins the union.
    let cs = check(vec![
        cond_of([class_guard(1, &["W"]), class_guard(1, &["Y", "Z"])]),
        cond_of([y1()]),
    ]);
    assert_eq!(cs, Conds::single(cond_of([class_guard(1, &["W", "Y"])])));

    // cartesian_true_absorbs_and_bottom_stays_bottom
    assert_eq!(
        check(vec![
            cond_of([a.clone(), y1()]),
            Cond::always(),
            cond_of([a.clone()])
        ]),
        Conds::always()
    );
    assert!(check(vec![]).is_empty());
    assert_eq!(check(vec![]), Conds::default());
    let c = cond_of([a.clone(), class_guard(1, &["Y", "Z"])]);
    assert_eq!(check(vec![c.clone()]), Conds::single(c));

    // cartesian_result_is_one_cond_every_alternative_implies
    let inputs: Vec<Vec<Cond>> = vec![
        vec![
            cond_of([a.clone(), y1()]),
            cond_of([a.clone(), class_guard(1, &["Z"])]),
        ],
        vec![
            cond_of([a.clone(), y1()]),
            cond_of([class_guard(3, &["Y"])]),
        ],
        vec![
            cond_of([y1(), class_guard(3, &["Y"])]),
            cond_of([class_guard(1, &["Z"]), class_guard(3, &["Z"])]),
            cond_of([
                class_guard(1, &["W"]),
                class_guard(3, &["Y"]),
                alloc_guard(4),
            ]),
        ],
        vec![
            cond_of([index_guard(4, &["a"]), a.clone()]),
            cond_of([index_guard(4, &["b"])]),
        ],
    ];
    for alts in inputs {
        let cs = check(alts.clone());
        assert_eq!(cs.len(), 1, "{}", cs.show(cx()));
        for c in &alts {
            assert!(
                cs.covers(c),
                "{} does not imply {}",
                c.show(cx()),
                cs.show(cx())
            );
        }
    }

    let alternatives = alternatives().prop_flat_map(|v| (Just(v.clone()), Just(v).prop_shuffle()));
    run(1_000, alternatives, |(cs, shuffled)| {
        check_cartesian_merge(&cs, &shuffled)
    });
}

// -- Property 9: the Cartesian join is a commutative upper bound -----------------------------

/// In Cartesian, `a ⊔ b` has at most one member, every member of `a` and `b` implies it, it is
/// `b` exactly when `a ≤ b`, `join_mut` reports a change exactly when the value changed, and the
/// join is commutative and idempotent.
fn check_cartesian_join(a: &Conds, b: &Conds) -> TestCaseResult {
    let mut j = a.clone();
    let changed = j.join_mut(b.clone());
    prop_assert!(j.len() <= 1, "{:?} ⊔ {:?} = {:?}", a, b, j);
    prop_assert_eq!(
        changed,
        j != *a,
        "{:?} ⊔ {:?} = {:?} reports the change",
        a,
        b,
        j
    );
    prop_assert!(
        *a <= j && *b <= j,
        "{:?} ⊔ {:?} = {:?} is an upper bound",
        a,
        b,
        j
    );
    for x in a.iter().chain(b.iter()) {
        prop_assert!(
            j.covers(x),
            "{:?} does not imply {:?} ⊔ {:?} = {:?}",
            x,
            a,
            b,
            j
        );
    }
    prop_assert_eq!(
        *a <= *b,
        j == *b,
        "{:?} ≤ {:?} iff the join is the second",
        a,
        b
    );
    prop_assert_eq!(&join(b, a), &j, "commutative: {:?} ⊔ {:?}", a, b);
    prop_assert_eq!(&join(a, a), a, "idempotent");
    Ok(())
}

/// The pinned case on which the Cartesian join depends on the order of its operands: classes
/// `W < Y < Z` by id, `a = {p : {Y, Z} ∧ p : {W, Z}}`, `b = {p : Y}` and `c = {p : {Y, Z}}`. The
/// classes are three of the pool's, sorted by id when the test runs, since ids follow hashing;
/// they print with their own names, which the returned string maps to the roles.
fn join_order_case() -> ([Conds; 3], String) {
    let mut classes = ["W", "Y", "Z"].map(names::ty);
    classes.sort();
    let [w, y, z] = classes;
    let p = |cs: &[CallTargetObject]| Guard::class_any(AccessPath::param(1), cs.iter().copied());
    let roles = format!(
        "W, Y, Z by id are {}, {}, {}",
        names::object_name(w),
        names::object_name(y),
        names::object_name(z)
    );
    let cases = [
        cart([cond_of([p(&[y, z]), p(&[w, z])])]),
        cart([cond_of([p(&[y])])]),
        cart([cond_of([p(&[y, z])])]),
    ];
    (cases, roles)
}

#[test]
#[allow(clippy::cloned_ref_to_slice_refs)] // `&[y1.clone()]` reads like the samples of two guards
fn cartesian_join_is_a_commutative_upper_bound() {
    in_own_process(
        "cond::props::cartesian::cartesian_join_is_a_commutative_upper_bound",
        || {
            with_mode(CondMode::Cartesian, || {
                // the_cartesian_join_is_an_upper_bound_and_reports_change: its samples
                // pairwise, then its examples.
                let c = |gs: &[Guard]| Cond::from_guards(gs.iter().cloned());
                let (y1, z1) = (class_guard(1, &["Y"]), class_guard(1, &["Z"]));
                let (y2, z2) = (class_guard(2, &["Y"]), class_guard(2, &["Z"]));
                let samples = [
                    Conds::default(),
                    Conds::always(),
                    cart([c(&[y1.clone()])]),
                    cart([c(&[z1.clone()])]),
                    cart([c(&[y1.clone(), y2.clone()])]),
                    cart([c(&[z1.clone(), z2.clone()])]),
                    cart([c(&[class_guard(1, &["Y", "Z"])])]),
                    cart([c(&[class_guard(1, &["Y", "Z"]), y2.clone()])]),
                    cart([c(&[y2.clone()])]),
                ];
                for a in &samples {
                    for b in &samples {
                        check_cartesian_join(a, b).unwrap();
                    }
                }
                let mut j = cart([c(&[y1.clone(), y2.clone()])]);
                assert!(j.join_mut(cart([c(&[z1.clone(), y2.clone()])])));
                assert_eq!(
                    j,
                    Conds::single(c(&[class_guard(1, &["Y", "Z"]), y2.clone()]))
                );
                assert!(!j.join_mut(cart([c(&[z1, y2.clone()])])));
                assert!(j.join_mut(cart([c(&[y2.clone()])])));
                assert_eq!(j, Conds::single(c(&[y2])));

                // The case property 11 fails on: each join is still an upper bound.
                let ([a, b, c], _) = join_order_case();
                let (ab, bc) = (join(&a, &b), join(&b, &c));
                for (x, y) in [(&a, &b), (&b, &c), (&ab, &c), (&a, &bc)] {
                    check_cartesian_join(x, y).unwrap();
                }

                let operands = (conds(CondMode::Cartesian), conds(CondMode::Cartesian));
                run(256, operands, |(a, b)| check_cartesian_join(&a, &b));
            })
        },
    );
}

// -- Property 10: Cartesian operations are above DNF -----------------------------------------

/// In Cartesian, `and`, `and_guard`, `join_mut` and `from_conds` each give a result ≥ the same
/// operation in DNF, computed with `from_conds_in(Dnf, …)` and `Cond::and`; `and` and
/// `and_guard` equal it on operands of at most one member.
fn check_above_dnf(a: &Conds, b: &Conds, g: &Guard, cs: &[Cond]) -> TestCaseResult {
    let small = a.len() <= 1 && b.len() <= 1;

    let and = a.and(b);
    let want = dnf(a.iter().flat_map(|x| b.iter().map(move |y| x.and(y))));
    prop_assert!(
        m_le(&m_conds(&want), &m_conds(&and)),
        "{:?} ∧ {:?} = {:?} is below DNF's {:?}",
        a,
        b,
        and,
        want
    );
    if small {
        prop_assert_eq!(&and, &want, "{:?} ∧ {:?}", a, b);
    }

    let and_guard = a.and_guard(g.clone());
    let want = dnf(a.iter().map(|c| c.with(g.clone())));
    prop_assert!(
        m_le(&m_conds(&want), &m_conds(&and_guard)),
        "{:?} ∧ {:?} = {:?} is below DNF's {:?}",
        a,
        g,
        and_guard,
        want
    );
    if a.len() <= 1 {
        prop_assert_eq!(&and_guard, &want, "{:?} ∧ {:?}", a, g);
    }

    let j = join(a, b);
    let want = dnf(a.iter().chain(b.iter()).cloned());
    prop_assert!(
        m_le(&m_conds(&want), &m_conds(&j)),
        "{:?} ⊔ {:?} = {:?} is below DNF's {:?}",
        a,
        b,
        j,
        want
    );

    let from = Conds::from_conds(cs.to_vec());
    prop_assert_eq!(
        &from,
        &cart(cs.to_vec()),
        "from_conds({:?}) follows the mode",
        cs
    );
    prop_assert!(
        m_le(&m_minimal(cs.iter().map(m_cond)), &m_conds(&from)),
        "from_conds({:?}) = {:?} is below DNF",
        cs,
        from
    );
    Ok(())
}

#[test]
fn cartesian_operations_are_above_dnf() {
    in_own_process(
        "cond::props::cartesian::cartesian_operations_are_above_dnf",
        || {
            with_mode(CondMode::Cartesian, || {
                let strategy = (any_conds(), any_conds(), guard(), alternatives());
                run(256, strategy, |(a, b, g, cs)| {
                    check_above_dnf(&a, &b, &g, &cs)
                });
            })
        },
    );
}

// -- Property 11: the Cartesian join is associative (red) -----------------------------------

/// `(a ⊔ b) ⊔ c = a ⊔ (b ⊔ c)`, printed in the engine's notation when not.
fn check_associative(a: &Conds, b: &Conds, c: &Conds) -> TestCaseResult {
    let left = join(&join(a, b), c);
    let right = join(a, &join(b, c));
    prop_assert!(
        left == right,
        "(a ⊔ b) ⊔ c = {} against a ⊔ (b ⊔ c) = {}, with a = {}, b = {}, c = {}",
        left.show(cx()),
        right.show(cx()),
        a.show(cx()),
        b.show(cx()),
        c.show(cx())
    );
    Ok(())
}

#[test]
#[ignore = "red: the Cartesian join depends on the order of its operands"]
fn cartesian_join_is_associative() {
    in_own_process(
        "cond::props::cartesian::cartesian_join_is_associative",
        || {
            with_mode(CondMode::Cartesian, || {
                let ([a, b, c], roles) = join_order_case();
                if let Err(e) = check_associative(&a, &b, &c) {
                    panic!("the pinned case ({roles}): {e}");
                }

                let operands = (
                    conds(CondMode::Cartesian),
                    conds(CondMode::Cartesian),
                    conds(CondMode::Cartesian),
                );
                run(256, operands, |(a, b, c)| check_associative(&a, &b, &c));
            })
        },
    );
}
