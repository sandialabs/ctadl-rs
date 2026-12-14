//! End-to-end tests for the Hybrid Inlining analysis.
//!
//! The headline acceptance test is Figure 1: the analysis must compute
//! `pt(second) = {l37} = pt(first)` and `pt(third) = {l14}` in `service()`,
//! and must *not* admit the spurious call edge `bar1 → … → Z.poly`.

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index_simple::access_path::{AccessPath, BaseExt, Constraint, PtVal, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, render_summary, run_hybrid};
use ctadl_index_simple::cond::{Cond, Conds, Guard, HybridSummary};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{alloc, cnst, cx, names, sig, stmt, ty, var};
use ctadl_index_simple::{families, figure1, figure5};
use ctadl_ir::cir::PathSegment;

mod common;

fn p(x: &str) -> Proc {
    ctadl_index_simple::names::proc_(x)
}

/// `pt(v)` for a local of `p`, rendered for readable assertions.
fn pt(h: &HybridAnalysis, proc_: &str, v: &str) -> BTreeSet<String> {
    h.points_to(&p(proc_), v)
        .iter()
        .map(|x| x.show(cx(p(proc_))).to_string())
        .collect()
}

fn rendered(summaries: &BTreeMap<Proc, HybridSummary>, proc_: &str) -> Vec<String> {
    summaries
        .get(&p(proc_))
        .map(|s| render_summary(&p(proc_), s))
        .unwrap_or_default()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The decisions running `proc_` may make for `stmt`, rendered as
/// `callee` or `callee if guard`.
fn decisions(h: &HybridAnalysis, proc_: &str, stmt: &str) -> BTreeSet<String> {
    h.report()
        .decisions_of(&p(proc_), &ctadl_index_simple::names::stmt(stmt))
        .iter()
        .map(|(d, c)| {
            let cx = cx(p(proc_));
            if c.is_always() {
                d.show(cx).to_string()
            } else {
                format!("{} if {}", d.show(cx), c.show(cx))
            }
        })
        .collect()
}

/// The context-insensitive (`k = 0`) baseline. It needs the ⊤ fallback —
/// every critical statement summarized over all its CHA targets where it
/// stands — which the conditional design does not implement yet.
fn context_insensitive(_prog: &Program) -> HybridAnalysis {
    unimplemented!("the ⊤ fallback is not implemented in the conditional design")
}

// =========================================================================
// Milestone 3: the monotone core, before any critical statement is involved
// =========================================================================

#[test]
#[ignore = "red: phase 13"]
fn id_publishes_exactly_figure_2b() {
    // `X id(X x) { X tv = x; return tv; }` — both locals eliminated.
    let h = run_hybrid(&figure1::program());
    assert_eq!(
        rendered(&h.summaries(), "FacadeImpl.id"),
        ["ret@FacadeImpl.id ⊇ par_1@FacadeImpl.id"]
    );
}

#[test]
#[ignore = "red: phase 13"]
fn published_summaries_never_mention_a_local() {
    let h = run_hybrid(&figure1::program());
    for (owner, summary) in h.summaries() {
        for guarded in &summary {
            for path in guarded.constraint.paths() {
                assert!(
                    path.base.is_param_of(owner, owner) || path.base == AccessPath::ret().base,
                    "non-parameter root in summary of {}: {}",
                    names().function_name(owner),
                    guarded.show(cx(owner))
                );
            }
            // Guards, too, speak only of the holder's own parameters.
            assert!(
                guarded.cond.is_closed_in(owner, owner),
                "open guard in {}: {}",
                names().function_name(owner),
                guarded.show(cx(owner))
            );
        }
    }
}

// =========================================================================
// Milestone 4: the k = 0 baseline is the context-insensitive analysis
// =========================================================================

#[test]
#[ignore = "needs the ⊤ fallback (a context-insensitive mode), not implemented yet"]
fn k_zero_reproduces_figure_2_exactly() {
    // With no propagation allowed, every critical statement is
    // ⊤-summarized where it occurs — which is precisely what a
    // compositional, context-insensitive analysis does. The oracle is the
    // hand-written Figure 2 already in the repo.
    let h = context_insensitive(&figure1::program());
    let plain: BTreeMap<Proc, BTreeSet<Constraint>> = h
        .summaries()
        .into_iter()
        .map(|(q, s)| (q, s.into_iter().map(|g| g.constraint).collect()))
        .collect();
    assert_eq!(plain, figure1::figure2_summaries());
}

#[test]
#[ignore = "needs the ⊤ fallback (a context-insensitive mode), not implemented yet"]
fn k_zero_top_summarizes_the_critical_call_at_its_origin() {
    let h = context_insensitive(&figure1::program());
    assert_eq!(
        h.report().callees_of(&p("FacadeImpl.foo"), &stmt("L25")),
        BTreeSet::from([p("Y.poly"), p("Z.poly")]),
        "without context both implementations must be admitted"
    );
}

// =========================================================================
// Milestone 5: the full pipeline on Figure 1
// =========================================================================

fn l25() -> Stmt {
    stmt("L25")
}

/// `par_i@q ⇝ callee` for Figure 1's `poly(Obj)`.
fn dispatch(_q: &str, i: ArgIdx, callee: &str) -> Guard {
    Guard::dispatch_to(AccessPath::param(i), sig("poly(Obj)"), p(callee))
}

#[test]
#[ignore = "red: phase 13"]
fn service_verifies_both_assertions() {
    let h = run_hybrid(&figure1::program());

    let first = pt(&h, "FacadeImpl.service", "first");
    let second = pt(&h, "FacadeImpl.service", "second");
    let third = pt(&h, "FacadeImpl.service", "third");

    assert_eq!(first, set(&["{l37}"]));
    assert_eq!(second, set(&["{l37}"]), "assert(first == second)");
    assert_eq!(third, set(&["{l14}"]), "assert(first != third)");
    assert!(first.is_disjoint(&third));
}

#[test]
#[ignore = "red: phase 13"]
fn foo_and_mid_decide_the_critical_call_conditionally() {
    // Figure 3(a) and 3(b), with the deferred call written as what it does
    // under each outcome instead of a placeholder: one guarded constraint per
    // implementation, each guarded on the receiver parameter.
    let h = run_hybrid(&figure1::program());
    let summaries = h.summaries();

    assert_eq!(
        rendered(&summaries, "FacadeImpl.foo"),
        [
            "ret@FacadeImpl.foo ⊇ par_2@FacadeImpl.foo if par_1@FacadeImpl.foo ⇝ Y.poly",
            "ret@FacadeImpl.foo ⊇ {l14} if par_1@FacadeImpl.foo ⇝ Z.poly",
        ]
    );
    // mid has no critical statement of its own; the guard was renamed onto
    // mid's parameter through the callsite L28.
    assert_eq!(
        rendered(&summaries, "FacadeImpl.mid"),
        [
            "ret@FacadeImpl.mid ⊇ par_2@FacadeImpl.mid if par_1@FacadeImpl.mid ⇝ Y.poly",
            "ret@FacadeImpl.mid ⊇ {l14} if par_1@FacadeImpl.mid ⇝ Z.poly",
        ]
    );
    for q in ["FacadeImpl.foo", "FacadeImpl.mid"] {
        assert_eq!(
            decisions(&h, q, "L25"),
            set(&[
                &format!("Y.poly if par_1@{q} ⇝ Y.poly"),
                &format!("Z.poly if par_1@{q} ⇝ Z.poly"),
            ]),
        );
    }
}

#[test]
#[ignore = "red: phase 13"]
fn bar1_and_bar2_match_figures_3c_and_3f() {
    // Once the receiver is pinned, the guard is discharged and only the
    // matching outcome survives. bar1 is the identity, bar2 always returns
    // l14.
    let h = run_hybrid(&figure1::program());
    let summaries = h.summaries();

    assert_eq!(
        rendered(&summaries, "FacadeImpl.bar1"),
        ["ret@FacadeImpl.bar1 ⊇ par_1@FacadeImpl.bar1"]
    );
    assert_eq!(
        rendered(&summaries, "FacadeImpl.bar2"),
        ["ret@FacadeImpl.bar2 ⊇ {l14}"]
    );
    assert_eq!(decisions(&h, "FacadeImpl.bar1", "L25"), set(&["Y.poly"]));
    assert_eq!(decisions(&h, "FacadeImpl.bar2", "L25"), set(&["Z.poly"]));
}

#[test]
#[ignore = "red: phase 13"]
fn the_spurious_call_edge_is_never_derived() {
    // The precision claim of Figure 1: no path from bar1 reaches Z.poly, and
    // none from bar2 reaches Y.poly — not even conditionally.
    let h = run_hybrid(&figure1::program());

    assert_eq!(
        h.report().callees_of(&p("FacadeImpl.bar1"), &l25()),
        BTreeSet::from([p("Y.poly")])
    );
    assert_eq!(
        h.report().callees_of(&p("FacadeImpl.bar2"), &l25()),
        BTreeSet::from([p("Z.poly")])
    );
    assert_eq!(
        h.report().decisions_of(&p("FacadeImpl.bar1"), &l25()).len(),
        1
    );
    assert_eq!(
        h.report().decisions_of(&p("FacadeImpl.bar2"), &l25()).len(),
        1
    );

    for (holder, _, callee) in h.report().dispatches() {
        assert!(
            !(names().function_name(holder) == "FacadeImpl.bar1"
                && names().function_name(callee) == "Z.poly"),
            "spurious edge {} → {}",
            names().function_name(holder),
            names().function_name(callee)
        );
    }
}

#[test]
#[ignore = "red: phase 13"]
fn the_receiver_is_what_keeps_a_decision_conditional() {
    // foo and mid cannot decide the call: the receiver holds a path rooted
    // at a parameter, i.e. `pt(recv) ∩ free(𝔞) ≠ ∅`. So every decision they
    // hold is guarded. bar1 and bar2 can, and hold none that is.
    let h = run_hybrid(&figure1::program());
    for q in ["FacadeImpl.foo", "FacadeImpl.mid"] {
        assert!(
            h.report()
                .decisions_of(&p(q), &l25())
                .iter()
                .all(|(_, c)| !c.is_always()),
            "{q} decided L25 outright"
        );
    }
    for q in ["FacadeImpl.bar1", "FacadeImpl.bar2"] {
        let ds = h.report().decisions_of(&p(q), &l25());
        assert_eq!(ds.len(), 1, "{q}: {ds:?}");
        assert!(
            ds.iter().all(|(_, c)| c.is_always()),
            "{q} still holds a guarded decision"
        );
    }
}

#[test]
#[ignore = "red: phase 13"]
fn resolution_happens_inside_the_one_fixpoint() {
    // `resolve` is ordinary IDB, derived in the same stratum as the `points`
    // fixpoint it reads and feeds. foo decides L25 for Y.poly under a guard,
    // inlines Y.poly's summary onto the placeholder under the same guard, and
    // bar1 discharges it — all in one `run()`.
    let h = run_hybrid(&figure1::program());
    let guard_y = Conds::single(Cond::from_guards([dispatch("FacadeImpl.foo", 1, "Y.poly")]));

    assert!(
        h.resolve()
            .contains(&(p("FacadeImpl.foo"), l25(), p("Y.poly"), guard_y.clone()))
    );
    // instantiation put `ret@Y.poly ⊇ par_1@Y.poly` onto the call's vertices ...
    assert!(h.edge().contains(&(
        p("FacadeImpl.foo"),
        AccessPath::arg_ret(l25()),
        AccessPath::arg(l25(), 1),
        guard_y,
    )));
    // ... and the discharged result reached bar1's summary in the same run.
    assert_eq!(
        rendered(&h.summaries(), "FacadeImpl.bar1"),
        ["ret@FacadeImpl.bar1 ⊇ par_1@FacadeImpl.bar1"]
    );
}

#[test]
#[ignore = "red: phase 13"]
fn there_is_one_decision_per_context_root_and_no_call_strings() {
    // The call-string design derived a fresh instance of L25 per callsite it
    // crossed, and duplicates at `service`. Here a decision settles at the
    // procedure that discharges its last guard and goes no further: bar1 and
    // bar2 each hold one, and `service` holds no copy of either.
    let h = run_hybrid(&figure1::program());
    let edges: BTreeSet<(String, String)> = h
        .report()
        .dispatches()
        .into_iter()
        .map(|(q, _, callee)| {
            (
                names().function_name(q).to_string(),
                names().function_name(callee).to_string(),
            )
        })
        .collect();
    assert_eq!(
        edges,
        BTreeSet::from([
            ("FacadeImpl.bar1".to_string(), "Y.poly".to_string()),
            ("FacadeImpl.bar2".to_string(), "Z.poly".to_string()),
        ])
    );
    assert!(
        h.report()
            .decisions_of(&p("FacadeImpl.service"), &l25())
            .is_empty()
    );
}

// =========================================================================
// N1: a virtual call with a single CHA target is not critical
// =========================================================================

#[test]
#[ignore = "red: phase 13"]
fn a_monomorphic_virtual_call_is_devirtualized_not_deferred() {
    // Same shape as Figure 1's foo, but the interface has one implementor,
    // so `|dispatch(⊤, proc)| = 1` and the site is an ordinary direct call.
    let mut prog = Program::default();
    prog.procedure = vec![(p("Y.poly"),), (p("caller"),)];
    prog.entry = vec![(p("caller"),)];
    prog.lookup = vec![(ty("Y"), sig("poly(Obj)"), p("Y.poly"))];

    prog.formal = vec![
        (p("Y.poly"), 0, var("this@Y.poly")),
        (p("Y.poly"), 1, var("obj@Y.poly")),
        (p("caller"), 0, var("this@caller")),
        (p("caller"), 1, var("recv")),
        (p("caller"), 2, var("arg")),
    ];
    prog.ret = vec![
        (p("Y.poly"), 0, var("obj@Y.poly")),
        (p("caller"), 0, var("r")),
    ];
    prog.in_proc = vec![(stmt("C1"), p("caller"), 0)];
    prog.virtual_call = vec![(stmt("C1"), var("recv"), sig("poly(Obj)"))];
    prog.actual_arg = vec![
        (stmt("C1"), 0, var("recv"), fields(&[])),
        (stmt("C1"), 1, var("arg"), fields(&[])),
    ];
    prog.bind_ret = vec![(stmt("C1"), 0, var("r"))];

    prog.apply_cha_k1();
    let h = run_hybrid(&prog);
    assert!(
        h.critical().is_empty(),
        "single-target site is not critical"
    );
    assert_eq!(h.eff_direct().len(), 1, "it is an effectively direct call");
    assert!(h.report().reach().is_empty(), "nothing critical to decide");
    assert_eq!(
        rendered(&h.summaries(), "caller"),
        ["ret@caller ⊇ par_2@caller"],
        "the callee was inlined outright"
    );
}

// =========================================================================
// Recursion: a fixpoint over finite summaries, with no k-limit
// =========================================================================

/// A recursive identity, with no critical statement in sight:
/// `Obj rid(Obj x) { if (..) return x; Obj t = rid(x); return t; }`.
///
/// The summary of `rid` is defined by a cycle through `rid`'s own published
/// summary. Nothing special is needed for that: S2 is monotone, so the
/// Ascent fixpoint handles recursive summaries natively.
#[test]
#[ignore = "red: phase 13"]
fn a_recursive_summary_is_just_a_fixpoint() {
    let mut prog = Program::default();
    prog.procedure = vec![(p("rid"),)];
    prog.entry = vec![(p("rid"),)];
    prog.formal = vec![(p("rid"), 0, var("x"))];
    prog.ret = vec![(p("rid"), 0, var("x")), (p("rid"), 0, var("t"))];
    prog.in_proc = vec![(stmt("D1"), p("rid"), 0)];
    prog.direct_call = vec![(stmt("D1"), p("rid"))];
    prog.actual_arg = vec![(stmt("D1"), 0, var("x"), fields(&[]))];
    prog.bind_ret = vec![(stmt("D1"), 0, var("t"))];

    let h = run_hybrid(&prog);
    assert_eq!(rendered(&h.summaries(), "rid"), ["ret@rid ⊇ par_0@rid"]);
    assert!(
        h.report().reach().is_empty(),
        "no critical statements, so nothing to decide"
    );
}

/// ```text
/// Obj rec(X x, Obj o) {
///   R0:  if (..) return o;          // base case
///   R1:  Obj t = rec(x, o);
///   R2:  Obj r = x.poly(t);         // critical
///   R3:  return r;
/// }
/// main() { y = new Y(); o = new Obj(); res = rec(y, o); }
/// ```
///
/// The receiver of the critical call is `rec`'s own parameter, so `rec`
/// decides it conditionally, and the recursive call at `R1` instantiates
/// `rec`'s own guarded summary, renaming the guard back onto the same
/// parameter. Nothing grows: the guards range over a finite set.
fn recursive_program() -> Program {
    let mut prog = Program::default();
    prog.procedure = vec![(p("Y.poly"),), (p("Z.poly"),), (p("rec"),), (p("main"),)];
    prog.entry = vec![(p("main"),)];
    prog.lookup = vec![
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    prog.alloc_type = vec![
        (alloc("ly"), ty("Y")),
        (alloc("lo"), ty("Obj")),
        (alloc("l14"), ty("Obj")),
    ];

    prog.formal = vec![
        (p("Y.poly"), 0, var("this@Y")),
        (p("Y.poly"), 1, var("obj@Y")),
        (p("Z.poly"), 0, var("this@Z")),
        (p("Z.poly"), 1, var("obj@Z")),
        (p("rec"), 0, var("x@rec")),
        (p("rec"), 1, var("o@rec")),
        (p("main"), 0, var("this@main")),
    ];
    prog.ret = vec![
        (p("Y.poly"), 0, var("obj@Y")),
        (p("Z.poly"), 0, var("z14")),
        (p("rec"), 0, var("o@rec")), // the base case
        (p("rec"), 0, var("r")),
    ];

    prog.in_proc = vec![
        (stmt("Z1"), p("Z.poly"), 0),
        (stmt("R1"), p("rec"), 0),
        (stmt("R2"), p("rec"), 1),
        (stmt("M1"), p("main"), 0),
        (stmt("M2"), p("main"), 1),
        (stmt("M3"), p("main"), 2),
    ];
    prog.alloc = vec![
        (stmt("Z1"), var("z14"), alloc("l14")),
        (stmt("M1"), var("y"), alloc("ly")),
        (stmt("M2"), var("o"), alloc("lo")),
    ];

    prog.direct_call = vec![(stmt("R1"), p("rec")), (stmt("M3"), p("rec"))];
    prog.virtual_call = vec![(stmt("R2"), var("x@rec"), sig("poly(Obj)"))];
    prog.actual_arg = vec![
        (stmt("R1"), 0, var("x@rec"), fields(&[])),
        (stmt("R1"), 1, var("o@rec"), fields(&[])),
        (stmt("R2"), 0, var("x@rec"), fields(&[])),
        (stmt("R2"), 1, var("t"), fields(&[])),
        (stmt("M3"), 0, var("y"), fields(&[])),
        (stmt("M3"), 1, var("o"), fields(&[])),
    ];
    prog.bind_ret = vec![
        (stmt("R1"), 0, var("t")),
        (stmt("R2"), 0, var("r")),
        (stmt("M3"), 0, var("res")),
    ];
    prog.apply_cha_k1();
    prog
}

#[test]
#[ignore = "red: phase 13"]
fn recursion_terminates_without_a_k_limit() {
    let h = run_hybrid(&recursive_program());
    // `rec` holds the call conditionally, guarded on its own receiver, and
    // only for the implementation `main`'s `new Y()` witnesses: the demand on
    // `par_0@rec` is traced through the recursive callsite back onto itself,
    // and out to `main`.
    assert_eq!(
        decisions(&h, "rec", "R2"),
        set(&["Y.poly if par_0@rec ⇝ Y.poly"])
    );
    assert!(
        h.demand()
            .contains(&(p("rec"), stmt("R2"), AccessPath::param(0)))
    );
    // Sound: `o` reaches the result via the base case.
    assert!(pt(&h, "main", "res").contains("{lo}"));
}

#[test]
#[ignore = "red: phase 13"]
fn a_receiver_the_recursion_passes_down_is_decided_at_main() {
    // The call-string design gave up at the k-limit inside `rec` and
    // ⊤-summarized, admitting Z.poly and leaking `l14`. Conditionally, the
    // guard rides the recursion unchanged and is discharged by `new Y()` in
    // `main`: Z.poly is never admitted.
    let h = run_hybrid(&recursive_program());

    assert_eq!(decisions(&h, "main", "R2"), set(&["Y.poly"]));
    assert_eq!(pt(&h, "main", "res"), set(&["{lo}"]));
}

// =========================================================================
// Field and constant-index constraints (Figure 4 definitions 6-8)
// =========================================================================

/// `Obj through(Obj a, Obj x) { Obj b = a; a.f = x; return b.f; }` — reading
/// the result back through an *alias* of the base needs suffix congruence,
/// `b ⊇ a ⟹ b.f ⊇ a.f`.
#[test]
#[ignore = "red: phase 13"]
fn suffix_congruence_carries_a_store_through_an_alias() {
    let mut prog = Program::default();
    prog.procedure = vec![(p("through"),)];
    prog.entry = vec![(p("through"),)];
    prog.formal = vec![
        (p("through"), 0, var("this")),
        (p("through"), 1, var("a")),
        (p("through"), 2, var("x")),
    ];
    prog.ret = vec![(p("through"), 0, var("y"))];
    prog.in_proc = vec![
        (stmt("F1"), p("through"), 0),
        (stmt("F2"), p("through"), 1),
        (stmt("F3"), p("through"), 2),
    ];
    prog.push_assign(stmt("F1"), "b", fields(&[]), "a", fields(&[])); // b = a
    prog.push_assign(stmt("F2"), "a", fields(&["f"]), "x", fields(&[])); // a.f = x
    prog.push_assign(stmt("F3"), "y", fields(&[]), "b", fields(&["f"])); // y = b.f

    // Weak updates: after `a.f = x` the field may still hold whatever the
    // caller left in it, so the summary names both sources.
    let h = run_hybrid(&prog);
    assert_eq!(
        rendered(&h.summaries(), "through"),
        [
            "par_1@through.f ⊇ par_2@through",
            "ret@through ⊇ par_1@through.f",
            "ret@through ⊇ par_2@through"
        ],
    );
}

#[test]
#[ignore = "red: phase 13"]
fn a_constant_index_behaves_like_a_field() {
    let mut prog = Program::default();
    prog.procedure = vec![(p("cell"),)];
    prog.entry = vec![(p("cell"),)];
    prog.formal = vec![
        (p("cell"), 0, var("this")),
        (p("cell"), 1, var("arr")),
        (p("cell"), 2, var("x")),
    ];
    prog.ret = vec![(p("cell"), 0, var("y"))];
    prog.in_proc = vec![(stmt("I1"), p("cell"), 0), (stmt("I2"), p("cell"), 1)];
    let zero: Path = Path::from_accesses([PathSegment::Index("0".into())]);
    prog.push_assign(stmt("I1"), "arr", zero, "x", fields(&[])); // arr[0] = x
    prog.push_assign(stmt("I2"), "y", fields(&[]), "arr", zero); // y = arr[0]

    let h = run_hybrid(&prog);
    assert_eq!(
        rendered(&h.summaries(), "cell"),
        [
            "par_1@cell[0] ⊇ par_2@cell",
            "ret@cell ⊇ par_1@cell[0]",
            "ret@cell ⊇ par_2@cell"
        ],
    );

    // The path the value took really is `par_1@cell[0]`, not a bare root.
    let indexed = AccessPath::param(1).index("0");
    assert!(h.points().iter().any(|(q, w, v, _)| q == &p("cell")
        && w == &AccessPath::var("y")
        && v == &PtVal::Path(indexed)));
    assert_eq!(indexed.show(cx(p("cell"))).to_string(), "par_1@cell[0]");
}

// =========================================================================
// The published summaries really are set constraints
// =========================================================================

#[test]
#[ignore = "red: phase 13"]
fn every_published_constraint_is_well_formed() {
    let h = run_hybrid(&figure1::program());
    let prog = figure1::program();
    let sites: BTreeSet<&Alloc> = prog.alloc.iter().map(|(_, _, l)| l).collect();

    for (owner, summary) in h.summaries() {
        assert!(
            prog.procedure.iter().any(|(q,)| *q == owner),
            "summary for unknown proc {}",
            names().function_name(owner)
        );
        for guarded in &summary {
            if let Constraint::Tag { sub, .. } = &guarded.constraint {
                assert!(
                    sites.contains(sub),
                    "unknown allocation site {}",
                    ctadl_index_simple::names::object_name(*sub)
                );
            }
        }
    }
}

// =========================================================================
// Milestone 7: `lv[v]` criticals and N4 — Figure 5, reproducing Figure 6
// =========================================================================

#[test]
#[ignore = "red: phase 13"]
fn getp_and_setp_decide_their_map_access_per_candidate() {
    // Figure 6(a), conditionally: the index lives in `par_2`, so each access
    // is decided once per value some caller actually passes — `"cur"` for
    // getP, `"old"` for setP — under the guard that `par_2` really holds it.
    // Constants and allocations no caller passes are never materialized.
    let h = run_hybrid(&figure5::program());
    let summaries = h.summaries();

    assert_eq!(
        rendered(&summaries, "getP"),
        [r#"ret@getP ⊇ par_1@getP["cur"] if par_2@getP ∋ "cur""#]
    );
    assert_eq!(
        rendered(&summaries, "setP"),
        [r#"par_1@setP["old"] ⊇ par_3@setP if par_2@setP ∋ "old""#]
    );
    assert!(h.witness_const().contains(&(stmt("L2"), cnst("\"cur\""))));
    assert!(
        h.witness_alloc().is_empty(),
        "no caller passes an object as a key"
    );
    // Guarded on the *index*, not the base: that is N4's decisive operand.
    assert!(
        h.report()
            .decisions_of(&p("getP"), &stmt("L2"))
            .iter()
            .all(|(_, c)| c.guards().iter().all(|g| *g.path() == AccessPath::param(2)))
    );
}

#[test]
#[ignore = "red: phase 13"]
fn build_is_index_and_context_sensitive() {
    // Figure 6(d). `build` supplies the constants, which discharge exactly
    // one guard per access, and the summary relates `par_1@build["cur"]` to
    // `ret@build["old"]` — the precise, index-sensitive answer.
    let h = run_hybrid(&figure5::program());

    assert_eq!(
        rendered(&h.summaries(), "build"),
        [
            "ret@build[\"old\"] ⊇ par_1@build[\"cur\"]",
            "ret@build ⊇ {l8}",
        ]
    );

    assert_eq!(
        h.report().accessors_of(&p("build"), &stmt("L2")),
        BTreeSet::from([PathSegment::Index("\"cur\"".into())])
    );
    assert_eq!(
        h.report().accessors_of(&p("build"), &stmt("L5")),
        BTreeSet::from([PathSegment::Index("\"old\"".into())])
    );
    // And nothing guarded is left over in `build`: every guard was decided.
    assert_eq!(decisions(&h, "build", "L2"), set(&[r#"["cur"]"#]));
    assert_eq!(decisions(&h, "build", "L5"), set(&[r#"["old"]"#]));
}

#[test]
#[ignore = "needs the ⊤ fallback (a context-insensitive mode), not implemented yet"]
fn k_zero_loses_index_sensitivity_to_pi() {
    // The contrast the paper draws: with no propagation, `key` is never
    // pinned, so Definition (5) of Figure 4 falls back to the undecidable
    // index `[π]` and every map slot is merged.
    let h = context_insensitive(&figure5::program());

    assert_eq!(
        rendered(&h.summaries(), "getP"),
        ["ret@getP ⊇ par_1@getP[π]"]
    );
    assert_eq!(
        rendered(&h.summaries(), "build"),
        ["ret@build[π] ⊇ par_1@build[π]", "ret@build ⊇ {l8}"]
    );
}

#[test]
#[ignore = "red: phase 13"]
fn an_index_that_is_not_a_constant_is_undecidable() {
    // N4 proper: nothing free reaches the index in `build`, but `pt(key)`
    // holds an allocation site rather than constants, so the guard that
    // discharges is `par_2@getP ∋ new` and the access uses `[π]`.
    let mut prog = figure5::program();
    prog.const_assign.retain(|(s, ..)| *s != stmt("L9a"));
    prog.alloc.push((stmt("L9a"), var("c_cur"), alloc("lk")));
    prog.alloc_type.push((alloc("lk"), ty("Obj")));

    let h = run_hybrid(&prog);

    assert_eq!(
        h.report().accessors_of(&p("build"), &stmt("L2")),
        BTreeSet::from([PathSegment::IndexUnknown])
    );
    assert_eq!(decisions(&h, "build", "L2"), set(&["[π]"]));

    // The write still resolves precisely: `"old"` is untouched.
    assert_eq!(
        h.report().accessors_of(&p("build"), &stmt("L5")),
        BTreeSet::from([PathSegment::Index("\"old\"".into())])
    );
}

/// `cell(this, arr, x, src) { k = "a"; t = arr; t[k] = x; q = src; u = q[k];
/// m = new M; v = new V; w = new W; v.h = w; m[k] = v; y = m[k]; z = y.h;
/// r = t[k]; return r; }`: a decided `lv[v]` access on a local base acts as
/// a field does. The store through the alias `t` reaches `par_1["a"]`, a
/// value stored at `m["a"]` comes back out with its own fields, and the
/// load-only base `q` holds `src`'s symbolic `par_3["a"]` at `q["a"]`, as
/// `u = q.f` would make `q.f` hold `par_3.f`.
#[test]
#[ignore = "red: phase 13"]
fn a_variable_index_on_a_local_base_acts_as_a_field() {
    let mut b = common::B::default();
    b.proc_("cell", &["this", "arr", "x", "src"]);
    b.prog.entry.push((p("cell"),));
    let store = |b: &mut common::B, st: &str, base: &str, from: &str| {
        b.stmt(st, "cell");
        b.prog
            .store_index_var
            .push((stmt(st), var(base), var("k"), var(from)));
    };
    let load = |b: &mut common::B, st: &str, to: &str, base: &str| {
        b.stmt(st, "cell");
        b.prog
            .load_index_var
            .push((stmt(st), var(to), var(base), var("k")));
    };
    b.stmt("C0", "cell");
    b.prog
        .const_assign
        .push((stmt("C0"), var("k"), cnst("\"a\"")));
    b.assign("C1", "cell", "t", &[], "arr", &[]);
    store(&mut b, "C2", "t", "x");
    b.assign("C3", "cell", "q", &[], "src", &[]);
    load(&mut b, "C4", "u", "q");
    b.alloc("C5", "cell", "m", "lm", "M");
    b.alloc("C6", "cell", "v", "lv", "V");
    b.alloc("C7", "cell", "w", "lw", "W");
    b.assign("C8", "cell", "v", &["h"], "w", &[]);
    store(&mut b, "C9", "m", "v");
    load(&mut b, "C10", "y", "m");
    b.assign("C11", "cell", "z", &[], "y", &["h"]);
    load(&mut b, "C12", "r", "t");
    b.ret("cell", "r");

    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h.summaries(), "cell"),
        [
            r#"par_1@cell["a"] ⊇ par_2@cell"#,
            r#"ret@cell ⊇ par_1@cell["a"]"#,
            "ret@cell ⊇ par_2@cell"
        ],
    );
    assert_eq!(pt(&h, "cell", "y"), set(&["{lv}"]));
    assert_eq!(pt(&h, "cell", "z"), set(&["{lw}"]));
    assert_eq!(pt(&h, "cell", "u"), set(&[r#"par_3@cell["a"]"#]));
    let at = |v: &str| {
        h.points_to_path(&p("cell"), &AccessPath::var(v).index(r#""a""#))
            .iter()
            .map(|x| x.show(cx(p("cell"))).to_string())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(at("m"), set(&["{lv}"]));
    assert_eq!(at("t"), set(&[r#"par_1@cell["a"]"#, "par_2@cell"]));
    assert_eq!(at("q"), set(&[r#"par_3@cell["a"]"#]));
}

// =========================================================================
// The EDB schema is shared; the facts still have to be copied
// =========================================================================

/// `include_source!` guarantees `Program` and `HybridAnalysis` *declare* the
/// same relations, but [`HybridAnalysis::for_program`] still copies the facts
/// one relation at a time, and a forgotten line would leave one silently
/// empty. So: build a program in which every EDB relation holds a tuple, and
/// check every one of them survives the copy.
///
/// The facts are nonsense — this program is never run, only copied.
#[test]
#[ignore = "red: phase 13"]
fn every_edb_relation_is_copied_into_the_analysis() {
    let mut prog = Program::default();

    prog.procedure = vec![(p("q"),)];
    prog.proc_type = vec![(p("q"), ty("T"))];
    prog.proc_sig = vec![(p("q"), sig("g"))];
    prog.entry = vec![(p("q"),)];
    prog.in_proc = vec![(stmt("s"), p("q"), 0)];
    prog.alloc = vec![(stmt("s"), var("x"), alloc("l"))];
    prog.alloc_type = vec![(alloc("l"), ty("T"))];
    prog.const_assign = vec![(stmt("s"), var("x"), cnst("c"))];
    prog.push_assign(stmt("s"), "x", fields(&["f"]), "y", fields(&["g"]));
    prog.push_assign(stmt("s"), global("T", "f"), fields(&[]), "y", fields(&[]));
    prog.load_index_var = vec![(stmt("s"), var("x"), var("y"), var("i"))];
    prog.store_index_var = vec![(stmt("s"), var("x"), var("i"), var("y"))];
    prog.direct_call = vec![(stmt("s"), p("q"))];
    prog.virtual_call = vec![(stmt("s"), var("x"), sig("g"))];
    prog.indirect_call = vec![(stmt("s"), var("x"))];
    prog.actual_arg = vec![(stmt("s"), 0, var("x"), fields(&[]))];
    prog.intent_send = vec![(stmt("s"), IntentKind::Activity)];
    prog.intent_component = vec![(cnst("c"), IntentKind::Activity, p("q"))];
    prog.intent_filter = vec![(cnst("a"), cnst(""), IntentKind::Receiver, p("q"))];
    prog.bind_ret = vec![(stmt("s"), 0, var("x"))];
    prog.formal = vec![(p("q"), 0, var("x"))];
    prog.formal_type = vec![(p("q"), 0, FormalType::Copied)];
    prog.ret = vec![(p("q"), 0, var("x"))];
    prog.direct_subtype = vec![(ty("T"), ty("U"))];
    prog.lookup = vec![(ty("T"), sig("g"), p("q"))];

    fn sizes(summary: &str) -> BTreeMap<&str, usize> {
        summary
            .lines()
            .filter_map(|line| line.split_once(" size: "))
            .map(|(name, n)| (name.trim(), n.trim().parse().unwrap()))
            .collect()
    }

    let analysis = HybridAnalysis::for_program(&prog);
    let (declared, copied) = (
        prog.relation_sizes_summary(),
        analysis.relation_sizes_summary(),
    );
    let (declared, copied) = (sizes(&declared), sizes(&copied));

    assert_eq!(
        declared.len(),
        24,
        "the edb schema changed; update this test"
    );
    for (name, n) in &declared {
        assert_eq!(
            copied.get(name),
            Some(n),
            "{name} is in the shared schema but HybridAnalysis::for_program does not copy it"
        );
    }
}

// =========================================================================
// Chained criticals: what the single fixpoint buys, and where it still pays
// =========================================================================

/// ```text
/// main() {                       // entry, and nothing calls it
///   M1: g   = new P();
///   M2: r   = g.get();           // critical A: get() has two CHA targets
///   M3: o   = new Obj();
///   M4: res = r.poly(o);         // critical B: its receiver *is* A's result
/// }
/// P.get()  { return new Y(); }   Q.get()  { return new Z(); }
/// Y.poly(o){ return o; }         Z.poly(o){ return new Obj(); }  // l14
/// ```
///
/// B's receiver is fed by A's placeholder. A pins `P.get`, `P.get`'s
/// `new Y()` flows through the placeholder into B's receiver, and B
/// dispatches on what actually arrives. The round-based analysis had to
/// treat that placeholder as free and admitted *both* `poly`
/// implementations.
fn chained_critical_program() -> Program {
    let mut prog = Program::default();
    prog.procedure = [
        (p("P.get"),),
        (p("Q.get"),),
        (p("Y.poly"),),
        (p("Z.poly"),),
        (p("main"),),
    ]
    .to_vec();
    prog.entry = vec![(p("main"),)];
    prog.lookup = vec![
        (ty("P"), sig("get()"), p("P.get")),
        (ty("Q"), sig("get()"), p("Q.get")),
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    prog.alloc_type = vec![
        (alloc("lp"), ty("P")),
        (alloc("ly"), ty("Y")),
        (alloc("lz"), ty("Z")),
        (alloc("lo"), ty("Obj")),
        (alloc("l14"), ty("Obj")),
    ];

    prog.formal = vec![
        (p("P.get"), 0, var("this@P")),
        (p("Q.get"), 0, var("this@Q")),
        (p("Y.poly"), 0, var("this@Y")),
        (p("Y.poly"), 1, var("obj@Y")),
        (p("Z.poly"), 0, var("this@Z")),
        (p("Z.poly"), 1, var("obj@Z")),
        (p("main"), 0, var("this@main")),
    ];
    prog.ret = vec![
        (p("P.get"), 0, var("gy")),
        (p("Q.get"), 0, var("gz")),
        (p("Y.poly"), 0, var("obj@Y")),
        (p("Z.poly"), 0, var("z14")),
    ];
    prog.in_proc = vec![
        (stmt("G1"), p("P.get"), 0),
        (stmt("G2"), p("Q.get"), 0),
        (stmt("Z1"), p("Z.poly"), 0),
        (stmt("M1"), p("main"), 0),
        (stmt("M2"), p("main"), 1),
        (stmt("M3"), p("main"), 2),
        (stmt("M4"), p("main"), 3),
    ];
    prog.alloc = vec![
        (stmt("G1"), var("gy"), alloc("ly")),
        (stmt("G2"), var("gz"), alloc("lz")),
        (stmt("Z1"), var("z14"), alloc("l14")),
        (stmt("M1"), var("g"), alloc("lp")),
        (stmt("M3"), var("o"), alloc("lo")),
    ];
    prog.virtual_call = vec![
        (stmt("M2"), var("g"), sig("get()")),
        (stmt("M4"), var("r"), sig("poly(Obj)")),
    ];
    prog.actual_arg = vec![
        (stmt("M2"), 0, var("g"), fields(&[])),
        (stmt("M4"), 0, var("r"), fields(&[])),
        (stmt("M4"), 1, var("o"), fields(&[])),
    ];
    prog.bind_ret = vec![(stmt("M2"), 0, var("r")), (stmt("M4"), 0, var("res"))];
    prog.apply_cha_k1();
    prog
}

#[test]
#[ignore = "red: phase 13"]
fn a_chained_critical_resolves_from_what_actually_flows() {
    let h = run_hybrid(&chained_critical_program());
    let a = stmt("M2");
    let b = stmt("M4");

    assert_eq!(
        h.report().callees_of(&p("main"), &a),
        BTreeSet::from([p("P.get")])
    );
    assert_eq!(
        h.report().callees_of(&p("main"), &b),
        BTreeSet::from([p("Y.poly")]),
        "B dispatches on what A's callee returned"
    );
    // And so `Z.poly`'s l14 never enters the answer.
    assert_eq!(pt(&h, "main", "res"), set(&["{lo}"]));
}

/// A critical statement whose receiver is fed by another critical
/// statement, one procedure up:
///
/// ```text
/// main()          { M1: y = new P(); M2: res = mid(y); }   // entry
/// mid(g)          { A: a = g.get();  N: t = helper(a); return t; }
/// helper(z)       { H1: ho = new Obj(); B: b = z.poly(ho); return b; }
/// ```
///
/// The call-string design needed `k = 2` here: at `k = 1`, `B` reached the
/// limit in `mid` while its feeder `A` could still travel to `main`, so `B`
/// had to ⊤-summarize. Conditionally there is no limit. `B`'s guard on
/// `helper`'s parameter is renamed onto `a` in `mid`, whose values come from
/// `A`'s callees — each under `A`'s own guard on `par_1@mid`. So `mid` ends up
/// with `B`'s outcome guarded on which `get` its argument dispatches to, and
/// `main` discharges that.
fn chained_guard_program() -> Program {
    let mut prog = Program::default();
    prog.procedure = [
        (p("P.get"),),
        (p("Q.get"),),
        (p("Y.poly"),),
        (p("Z.poly"),),
        (p("helper"),),
        (p("mid"),),
        (p("main"),),
    ]
    .to_vec();
    prog.entry = vec![(p("main"),)];
    prog.lookup = vec![
        (ty("P"), sig("get()"), p("P.get")),
        (ty("Q"), sig("get()"), p("Q.get")),
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    prog.alloc_type = vec![
        (alloc("lp"), ty("P")),
        (alloc("ly"), ty("Y")),
        (alloc("lz"), ty("Z")),
        (alloc("lho"), ty("Obj")),
        (alloc("l14"), ty("Obj")),
    ];

    prog.formal = vec![
        (p("P.get"), 0, var("this@P")),
        (p("Q.get"), 0, var("this@Q")),
        (p("Y.poly"), 0, var("this@Y")),
        (p("Y.poly"), 1, var("obj@Y")),
        (p("Z.poly"), 0, var("this@Z")),
        (p("Z.poly"), 1, var("obj@Z")),
        (p("helper"), 0, var("this@helper")),
        (p("helper"), 1, var("z@helper")),
        (p("mid"), 0, var("this@mid")),
        (p("mid"), 1, var("g@mid")),
        (p("main"), 0, var("this@main")),
    ];
    prog.ret = vec![
        (p("P.get"), 0, var("gy")),
        (p("Q.get"), 0, var("gz")),
        (p("Y.poly"), 0, var("obj@Y")),
        (p("Z.poly"), 0, var("z14")),
        (p("helper"), 0, var("b")),
        (p("mid"), 0, var("t")),
    ];
    prog.in_proc = vec![
        (stmt("G1"), p("P.get"), 0),
        (stmt("G2"), p("Q.get"), 0),
        (stmt("Z1"), p("Z.poly"), 0),
        (stmt("H1"), p("helper"), 0),
        (stmt("B"), p("helper"), 1),
        (stmt("A"), p("mid"), 0),
        (stmt("N"), p("mid"), 1),
        (stmt("M1"), p("main"), 0),
        (stmt("M2"), p("main"), 1),
    ];
    prog.alloc = vec![
        (stmt("G1"), var("gy"), alloc("ly")),
        (stmt("G2"), var("gz"), alloc("lz")),
        (stmt("Z1"), var("z14"), alloc("l14")),
        (stmt("H1"), var("ho"), alloc("lho")),
        (stmt("M1"), var("y"), alloc("lp")),
    ];
    prog.virtual_call = vec![
        (stmt("B"), var("z@helper"), sig("poly(Obj)")),
        (stmt("A"), var("g@mid"), sig("get()")),
    ];
    prog.direct_call = vec![(stmt("N"), p("helper")), (stmt("M2"), p("mid"))];
    prog.actual_arg = vec![
        (stmt("B"), 0, var("z@helper"), fields(&[])),
        (stmt("B"), 1, var("ho"), fields(&[])),
        (stmt("A"), 0, var("g@mid"), fields(&[])),
        (stmt("N"), 0, var("this@mid"), fields(&[])),
        (stmt("N"), 1, var("a"), fields(&[])),
        (stmt("M2"), 0, var("this@main"), fields(&[])),
        (stmt("M2"), 1, var("y"), fields(&[])),
    ];
    prog.bind_ret = vec![
        (stmt("B"), 0, var("b")),
        (stmt("A"), 0, var("a")),
        (stmt("N"), 0, var("t")),
        (stmt("M2"), 0, var("res")),
    ];
    prog.apply_cha_k1();
    prog
}

#[test]
#[ignore = "red: phase 13"]
fn a_chained_guard_is_rewritten_in_terms_of_the_feeder() {
    let h = run_hybrid(&chained_guard_program());
    assert_eq!(
        decisions(&h, "mid", "B"),
        set(&["Y.poly if par_1@mid ⇝ P.get"]),
        "B's guard is restated over the operand that decides A"
    );
    // Q.get is never witnessed — nothing of type Q reaches A's receiver — so
    // its `new Z()` never reaches B, and Z.poly is not even decided under a
    // guard.
    assert_eq!(
        h.witness().iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([(stmt("A"), p("P.get")), (stmt("B"), p("Y.poly"))])
    );
    assert_eq!(decisions(&h, "main", "A"), set(&["P.get"]));
    assert_eq!(decisions(&h, "main", "B"), set(&["Y.poly"]));
    assert_eq!(pt(&h, "main", "res"), set(&["{lho}"]));
}

// =========================================================================
// Milestone 6: derivation cost no longer scales with the decision count
// =========================================================================

/// A cascade of `n` critical statements, each one's receiver being the
/// previous one's result:
///
/// ```text
/// main() { M0: g0 = new T0(); S0: g1 = g0.step(); ... S<n-1>: gn = ...; }
/// T<i>.step() { A<i>: return new T<i+1>(); }        // plus a decoy D.step
/// ```
///
/// Every `S<i>` can only be decided once `S<i-1>` has been, so the
/// round-based driver needed `n + 1` complete re-derivations of the whole
/// IDB. Resolution is now ordinary positive recursion, so one semi-naive
/// fixpoint discovers the entire cascade.
fn cascade_program(n: usize) -> Program {
    let mut prog = Program::default();
    let step = sig("step()");

    // A decoy implementor keeps every callsite genuinely critical: with a
    // single CHA target the site would be devirtualized instead (N1).
    prog.procedure.push((p("D.step"),));
    prog.lookup.push((ty("D"), step, p("D.step")));
    prog.formal.push((p("D.step"), 0, var("this@D")));

    for i in 0..n {
        let proc_ = p(&format!("T{i}.step"));
        let site = stmt(&format!("A{i}"));
        let result = var(&format!("r@T{i}"));
        let site_alloc = alloc(&format!("l{}", i + 1));

        prog.procedure.push((proc_,));
        prog.lookup.push((ty(&format!("T{i}")), step, proc_));
        prog.formal.push((proc_, 0, var(&format!("this@T{i}"))));
        prog.ret.push((proc_, 0, result));
        prog.in_proc.push((site, proc_, 0));
        prog.alloc.push((site, result, site_alloc));
        prog.alloc_type
            .push((site_alloc, ty(&format!("T{}", i + 1))));
    }

    prog.procedure.push((p("main"),));
    prog.entry.push((p("main"),));
    prog.formal.push((p("main"), 0, var("this@main")));
    prog.in_proc.push((stmt("M0"), p("main"), 0));
    prog.alloc.push((stmt("M0"), var("g0"), alloc("l0")));
    prog.alloc_type.push((alloc("l0"), ty("T0")));
    for i in 0..n {
        let site = stmt(&format!("S{i}"));
        prog.in_proc.push((site, p("main"), i + 1));
        prog.virtual_call.push((site, var(&format!("g{i}")), step));
        prog.actual_arg
            .push((site, 0, var(&format!("g{i}")), fields(&[])));
        prog.bind_ret.push((site, 0, var(&format!("g{}", i + 1))));
    }
    prog.apply_cha_k1();
    prog
}

#[test]
#[ignore = "red: phase 13"]
fn a_cascade_of_decisions_is_one_fixpoint() {
    const N: usize = 24;
    let h = run_hybrid(&cascade_program(N));

    for i in 0..N {
        assert_eq!(
            h.report().callees_of(&p("main"), &stmt(&format!("S{i}"))),
            BTreeSet::from([p(&format!("T{i}.step"))]),
            "S{i} should be pinned by the allocation S{} produced",
            i.wrapping_sub(1)
        );
    }
    assert_eq!(
        h.report().dispatches().len(),
        N,
        "exactly one callee per site: no ⊤ fan-out anywhere in the cascade"
    );
}

// =========================================================================
// Placeholders are vertices, never values
// =========================================================================

// A critical statement's operand and result placeholders are nodes values
// flow through. They may key `points` rows, but no row may hold one as a
// value: only published roots (`par_i@p`, `ret@p`) are symbolic values.
// Every program here has a critical call or map access.
#[test]
#[ignore = "red: phase 13"]
fn no_program_holds_a_placeholder_as_a_value() {
    common::assert_no_placeholder_values([
        ("figure1", run_hybrid(&figure1::program())),
        ("figure5", run_hybrid(&figure5::program())),
        ("recursive", run_hybrid(&recursive_program())),
        ("chained_critical", run_hybrid(&chained_critical_program())),
        ("chained_guard", run_hybrid(&chained_guard_program())),
        ("cascade(4)", run_hybrid(&cascade_program(4))),
        ("families::chain(3, 2)", run_hybrid(&families::chain(3, 2))),
        (
            "families::fanout(2, 2)",
            run_hybrid(&families::fanout(2, 2)),
        ),
        ("families::fanin(2, 2)", run_hybrid(&families::fanin(2, 2))),
        (
            "families::branching(2, 2)",
            run_hybrid(&families::branching(2, 2)),
        ),
        (
            "families::dead_receiver",
            run_hybrid(&families::dead_receiver()),
        ),
    ]);
}

// =========================================================================
// A vertex per argument for every call
// =========================================================================

/// ```text
/// foo(a, b) { r = a.f; return r; }      // ret@foo ⊇ par_0@foo.f
/// main() {
///   M1: a = new A;  M2: x = new X;  M3: a.f = x;  M4: b = new B;
///   M5: r = foo(a, b);
/// }
/// ```
fn known_call_program() -> Program {
    let mut prog = Program::default();
    prog.procedure = vec![(p("foo"),), (p("main"),)];
    prog.entry = vec![(p("main"),)];
    prog.formal = vec![(p("foo"), 0, var("a@foo")), (p("foo"), 1, var("b@foo"))];
    prog.ret = vec![(p("foo"), 0, var("r@foo"))];
    prog.in_proc = vec![
        (stmt("F1"), p("foo"), 0),
        (stmt("M1"), p("main"), 0),
        (stmt("M2"), p("main"), 1),
        (stmt("M3"), p("main"), 2),
        (stmt("M4"), p("main"), 3),
        (stmt("M5"), p("main"), 4),
    ];
    prog.push_assign(stmt("F1"), "r@foo", fields(&[]), "a@foo", fields(&["f"])); // r = a.f
    prog.alloc = vec![
        (stmt("M1"), var("a"), alloc("la")),
        (stmt("M2"), var("x"), alloc("lx")),
        (stmt("M4"), var("b"), alloc("lb")),
    ];
    prog.alloc_type = vec![
        (alloc("la"), ty("A")),
        (alloc("lx"), ty("X")),
        (alloc("lb"), ty("B")),
    ];
    prog.push_assign(stmt("M3"), "a", fields(&["f"]), "x", fields(&[])); // a.f = x
    prog.direct_call = vec![(stmt("M5"), p("foo"))];
    prog.actual_arg = vec![
        (stmt("M5"), 0, var("a"), fields(&[])),
        (stmt("M5"), 1, var("b"), fields(&[])),
    ];
    prog.bind_ret = vec![(stmt("M5"), 0, var("r"))];
    prog
}

/// The conditions `edge(proc_, sup, sub, _)` holds under in `h`, if any.
fn edge_conds(
    h: &HybridAnalysis,
    proc_: &str,
    sup: &AccessPath,
    sub: &AccessPath,
) -> Option<Conds> {
    h.edge()
        .iter()
        .find(|(q, a, b, _)| *q == p(proc_) && a == sup && b == sub)
        .map(|(_, _, _, cs)| cs.clone())
}

/// Every edge of `proc_` whose two ends are rooted at program variables,
/// rendered.
fn var_to_var_edges(h: &HybridAnalysis, proc_: &str) -> BTreeSet<String> {
    use ctadl_index_simple::access_path::Base;
    h.edge()
        .iter()
        .filter(|(q, a, b, _)| {
            *q == p(proc_)
                && matches!(a.base.base(), Base::Var(_))
                && matches!(b.base.base(), Base::Var(_))
        })
        .map(|(q, a, b, _)| format!("{} ⊇ {}", a.show(cx(*q)), b.show(cx(*q))))
        .collect()
}

// The query constraint: an instantiated summary is an edge between two per-call vertices of one call, never rebased onto
// the actuals. At `r = foo(a, b)`, `ret@foo ⊇ par_0@foo.f` becomes
// `⟨M5⟩:res ⊇ ⟨M5⟩:arg0.f`, and the call is wired both ways to its actuals.
#[test]
#[ignore = "red: phase 13"]
fn a_known_call_instantiates_its_summary_between_its_argument_vertices() {
    let h = run_hybrid(&known_call_program());
    assert_eq!(rendered(&h.summaries(), "foo"), ["ret@foo ⊇ par_0@foo.f"]);

    let s = stmt("M5");
    let always = Some(Conds::always());
    let (arg0, arg1, res) = (
        AccessPath::arg(s, 0),
        AccessPath::arg(s, 1),
        AccessPath::arg_ret(s),
    );
    let (a, b, r) = (
        AccessPath::var("a"),
        AccessPath::var("b"),
        AccessPath::var("r"),
    );

    // The summary instance.
    assert_eq!(edge_conds(&h, "main", &res, &arg0.field("f")), always);
    // The wiring.
    assert_eq!(edge_conds(&h, "main", &arg0, &a), always);
    assert_eq!(edge_conds(&h, "main", &a, &arg0), always);
    assert_eq!(edge_conds(&h, "main", &arg1, &b), always);
    assert_eq!(edge_conds(&h, "main", &b, &arg1), always);
    assert_eq!(edge_conds(&h, "main", &r, &res), always);
    // Nothing rebased straight onto the actuals: the only edge between two
    // variables is main's own store.
    assert_eq!(edge_conds(&h, "main", &r, &a.field("f")), None);
    assert_eq!(var_to_var_edges(&h, "main"), set(&["a.f ⊇ x"]));

    // What the caller sees is unchanged.
    assert_eq!(pt(&h, "main", "r"), set(&["{lx}"]));
}

/// ```text
/// Y.poly(this, o) { r = o.f; return r; }     Z.poly(this, o) { }
/// h(x, a) { H1: r = x.poly(a); }
/// mY() { x = new Y; a = new A; v = new V; a.f = v; mY5: h(x, a); }
/// ```
fn critical_call_program() -> Program {
    let mut prog = Program::default();
    prog.procedure = vec![(p("Y.poly"),), (p("Z.poly"),), (p("h"),), (p("mY"),)];
    prog.entry = vec![(p("mY"),)];
    prog.lookup = vec![
        (ty("Y"), sig("poly(Obj)"), p("Y.poly")),
        (ty("Z"), sig("poly(Obj)"), p("Z.poly")),
    ];
    prog.alloc_type = vec![
        (alloc("ly"), ty("Y")),
        (alloc("la"), ty("A")),
        (alloc("lv"), ty("V")),
    ];
    prog.formal = vec![
        (p("Y.poly"), 0, var("this@Y")),
        (p("Y.poly"), 1, var("o@Y")),
        (p("Z.poly"), 0, var("this@Z")),
        (p("Z.poly"), 1, var("o@Z")),
        (p("h"), 0, var("x@h")),
        (p("h"), 1, var("a@h")),
    ];
    prog.ret = vec![(p("Y.poly"), 0, var("r@Y"))];
    prog.in_proc = vec![
        (stmt("Y1"), p("Y.poly"), 0),
        (stmt("H1"), p("h"), 0),
        (stmt("mY1"), p("mY"), 0),
        (stmt("mY2"), p("mY"), 1),
        (stmt("mY3"), p("mY"), 2),
        (stmt("mY4"), p("mY"), 3),
        (stmt("mY5"), p("mY"), 4),
    ];
    prog.push_assign(stmt("Y1"), "r@Y", fields(&[]), "o@Y", fields(&["f"])); // r = o.f
    prog.alloc = vec![
        (stmt("mY1"), var("x"), alloc("ly")),
        (stmt("mY2"), var("a"), alloc("la")),
        (stmt("mY3"), var("v"), alloc("lv")),
    ];
    prog.push_assign(stmt("mY4"), "a", fields(&["f"]), "v", fields(&[])); // a.f = v
    prog.virtual_call = vec![(stmt("H1"), var("x@h"), sig("poly(Obj)"))];
    prog.direct_call = vec![(stmt("mY5"), p("h"))];
    prog.actual_arg = vec![
        (stmt("H1"), 0, var("x@h"), fields(&[])),
        (stmt("H1"), 1, var("a@h"), fields(&[])),
        (stmt("mY5"), 0, var("x"), fields(&[])),
        (stmt("mY5"), 1, var("a"), fields(&[])),
    ];
    prog.bind_ret = vec![(stmt("H1"), 0, var("r@h"))];
    prog.apply_cha_k1();
    prog
}

// The same constraint at a critical call decided under a guard: the callee's
// summary lands between the call's own vertices, under the decision's
// condition, and `h` publishes what it always did. `h` itself, called from
// `mY` at a known call, gets the same vertices at `mY5`.
#[test]
#[ignore = "red: phase 13"]
fn a_decided_critical_call_instantiates_between_its_argument_vertices() {
    let h = run_hybrid(&critical_call_program());
    let s = stmt("H1");
    let guard = Conds::single(Cond::from_guards([Guard::dispatch_to(
        AccessPath::param(0),
        sig("poly(Obj)"),
        p("Y.poly"),
    )]));
    let (arg0, arg1, res) = (
        AccessPath::arg(s, 0),
        AccessPath::arg(s, 1),
        AccessPath::arg_ret(s),
    );
    let always = Some(Conds::always());

    assert_eq!(edge_conds(&h, "h", &res, &arg1.field("f")), Some(guard));
    assert_eq!(edge_conds(&h, "h", &arg0, &AccessPath::var("x@h")), always);
    assert_eq!(edge_conds(&h, "h", &AccessPath::var("x@h"), &arg0), always);
    assert_eq!(edge_conds(&h, "h", &arg1, &AccessPath::var("a@h")), always);
    assert_eq!(edge_conds(&h, "h", &AccessPath::var("a@h"), &arg1), always);
    assert_eq!(edge_conds(&h, "h", &AccessPath::var("r@h"), &res), always);
    assert_eq!(
        edge_conds(
            &h,
            "h",
            &AccessPath::var("r@h"),
            &AccessPath::var("a@h").field("f")
        ),
        None
    );

    // `h` has no return, so its published summary is empty, and `mY`
    // decides the call for `Y.poly` through the known call at `mY5`.
    assert_eq!(rendered(&h.summaries(), "h"), Vec::<String>::new());
    assert_eq!(decisions(&h, "mY", "H1"), set(&["Y.poly"]));
    let m = stmt("mY5");
    assert_eq!(
        edge_conds(&h, "mY", &AccessPath::arg(m, 0), &AccessPath::var("x")),
        always
    );
    assert_eq!(var_to_var_edges(&h, "mY"), set(&["a.f ⊇ v"]));
}

// Demand lifts through a known call by the same renaming as a summary: the
// demand on `par_0@rec` at the critical `R2` lands on the vertex of the
// argument it is passed as, at the recursive call `R1` and at `main`'s call
// `M3`, never on the actual variable. `main` reads the witness `new Y()`
// from `⟨M3⟩:arg0` through the wiring.
#[test]
#[ignore = "red: phase 13"]
fn demand_lifts_through_a_known_call_onto_its_argument_vertex() {
    let h = run_hybrid(&recursive_program());
    let r2 = stmt("R2");
    assert!(
        h.demand_arg()
            .contains(&(p("main"), r2, AccessPath::arg(stmt("M3"), 0))),
        "{:?}",
        h.demand_arg()
    );
    assert!(
        h.demand_arg()
            .contains(&(p("rec"), r2, AccessPath::arg(stmt("R1"), 0))),
        "{:?}",
        h.demand_arg()
    );
    assert!(
        !h.demand_arg()
            .contains(&(p("main"), r2, AccessPath::var("y"))),
        "{:?}",
        h.demand_arg()
    );
    assert!(h.witness().contains(&(r2, p("Y.poly"))));
    assert_eq!(decisions(&h, "main", "R2"), set(&["Y.poly"]));
}

#[test]
#[ignore = "red: phase 13"]
fn the_per_call_vertex_programs_hold_no_placeholder_value() {
    common::assert_no_placeholder_values([
        ("known_call", run_hybrid(&known_call_program())),
        ("critical_call", run_hybrid(&critical_call_program())),
    ]);
}

// =========================================================================
// Multiple return slots
// =========================================================================
//
// Dex, JVM, CIL and Lua give every function and call several return slots.
// In dex there are two: slot 0 is the value, slot 1 the thrown exception.
// `ret(p, i, v)` sends `v` out through slot `i`, seeding `ret{i}@p ⊇ v`, and
// `bind_ret(s, i, r)` wires `r ⊇ ⟨s⟩:res{i}`. A slot is a root of its own,
// so values never cross from one slot to another.

/// `pt(ω)` in `proc_` for the path `var.path`, rendered.
fn pt_path(h: &HybridAnalysis, proc_: &str, var: &str, path: &[&str]) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(ctadl_index_simple::names::var(var), fields(path));
    h.points_to_path(&p(proc_), &w)
        .iter()
        .map(|x| x.show(cx(p(proc_))).to_string())
        .collect()
}

/// `pt(var)` in `proc_` with each value's condition, rendered `value if cond`.
fn pt_guarded(h: &HybridAnalysis, proc_: &str, var: &str) -> BTreeSet<String> {
    h.points_to_guarded(&p(proc_), &AccessPath::var(var))
        .iter()
        .map(|(v, c)| {
            let cx = cx(p(proc_));
            format!("{} if {}", v.show(cx), c.show(cx))
        })
        .collect()
}

fn rendered_set(h: &HybridAnalysis, proc_: &str) -> BTreeSet<String> {
    rendered(&h.summaries(), proc_).into_iter().collect()
}

/// ```text
/// t() { T1: w = new W; T2: v = new V; return w; throw v; }
/// m() { M1: r, e = t(); }          // r is slot 0, e is slot 1
/// ```
fn two_slot_program() -> Program {
    let mut b = common::B::default();
    b.proc_("t", &[]);
    b.alloc("T1", "t", "w@t", "lw", "W");
    b.alloc("T2", "t", "v@t", "lv", "V");
    b.ret("t", "w@t");
    b.ret_slot("t", 1, "v@t");
    b.proc_("m", &[]);
    b.prog.entry.push((p("m"),));
    b.call_ret("M1", "m", "r", "t", &[]);
    b.bind_ret_slot("M1", 1, "e");
    b.finish()
}

// A callee that returns `w` and throws `v` publishes the two separately,
// `ret@t ⊇ {lw}` and `ret1@t ⊇ {lv}`. The caller's slot-0 result gets only
// `w`'s values and its catch variable only `v`'s, each through its own
// result vertex.
#[test]
#[ignore = "red: phase 13"]
fn exception_flows_through_its_own_slot() {
    let h = run_hybrid(&two_slot_program());
    assert_eq!(
        rendered_set(&h, "t"),
        set(&["ret@t ⊇ {lw}", "ret1@t ⊇ {lv}"])
    );
    assert_eq!(pt(&h, "m", "r"), set(&["{lw}"]));
    assert_eq!(pt(&h, "m", "e"), set(&["{lv}"]));

    let s = stmt("M1");
    let always = Some(Conds::always());
    assert_eq!(
        edge_conds(
            &h,
            "m",
            &AccessPath::var("r"),
            &AccessPath::arg_ret_slot(s, 0)
        ),
        always
    );
    assert_eq!(
        edge_conds(
            &h,
            "m",
            &AccessPath::var("e"),
            &AccessPath::arg_ret_slot(s, 1)
        ),
        always
    );
    assert_eq!(
        edge_conds(
            &h,
            "m",
            &AccessPath::var("e"),
            &AccessPath::arg_ret_slot(s, 0)
        ),
        None
    );
    assert_eq!(
        edge_conds(
            &h,
            "m",
            &AccessPath::var("r"),
            &AccessPath::arg_ret_slot(s, 1)
        ),
        None
    );
}

/// ```text
/// c(x)  { throw x; }
/// b(y)  { B1: _, e = c(y); throw e; }           // rethrow
/// a()   { A1: v = new V; A2: r, ex = b(v); }
/// ```
fn rethrow_program() -> Program {
    let mut b = common::B::default();
    b.proc_("c", &["x@c"]);
    b.ret_slot("c", 1, "x@c");
    b.proc_("b", &["y@b"]);
    b.call("B1", "b", "c", &["y@b"]);
    b.bind_ret_slot("B1", 1, "e@b");
    b.ret_slot("b", 1, "e@b");
    b.proc_("a", &[]);
    b.prog.entry.push((p("a"),));
    b.alloc("A1", "a", "v", "lv", "V");
    b.call_ret("A2", "a", "r", "b", &["v"]);
    b.bind_ret_slot("A2", 1, "ex");
    b.finish()
}

// A thrown value reaches an outer caller: `c` throws its parameter, `b`
// catches it from slot 1 and rethrows it through its own slot 1, and `a`'s
// catch variable gets `v`. Nothing reaches slot 0 anywhere.
#[test]
#[ignore = "red: phase 13"]
fn a_thrown_value_reaches_an_outer_caller() {
    let h = run_hybrid(&rethrow_program());
    assert_eq!(rendered(&h.summaries(), "c"), ["ret1@c ⊇ par_0@c"]);
    assert_eq!(rendered(&h.summaries(), "b"), ["ret1@b ⊇ par_0@b"]);
    assert_eq!(pt(&h, "a", "ex"), set(&["{lv}"]));
    assert_eq!(pt(&h, "a", "r"), set(&[]));
}

/// [`common::poly_lib`] with `Y.poly` also throwing its `q`:
/// `Y.poly(this, p, q) { p.f = q; throw q; }`, `Z.poly(this, p, q) { }`.
fn throwing_poly_lib() -> common::B {
    let mut b = common::poly_lib();
    b.ret_slot("Y.poly", 1, "q@Y");
    b
}

// Slot 1 through a virtual call decided locally: `x = new Y; _, e =
// x.poly(o, v)` catches `v`, a `Z` receiver catches nothing, and the
// slot-0 result gets nothing either way.
#[test]
#[ignore = "red: phase 13"]
fn a_thrown_value_crosses_a_locally_decided_call() {
    for (main, ty, caught) in [("mY", "Y", &["{lv@mY}"][..]), ("mZ", "Z", &[][..])] {
        let mut b = throwing_poly_lib();
        b.entry_with_fresh_o_v(main);
        b.alloc(&format!("{main}3"), main, "x", &format!("lx@{main}"), ty);
        b.vcall_ret(&format!("{main}4"), main, "r", "x", &["o", "v"]);
        b.bind_ret_slot(&format!("{main}4"), 1, "e");
        let h = run_hybrid(&b.finish());
        assert_eq!(pt(&h, main, "e"), set(caught), "{main}");
        assert_eq!(pt(&h, main, "r"), set(&[]), "{main}");
    }
}

/// ```text
/// hc(x, o, v) { C1: _, e = x.poly(o, v); throw e; }
/// mc<T>() { o, v fresh; x = new T; mc<T>4: _, e = hc(x, o, v); }
/// ```
fn caller_decided_throw_program(types: &[&str]) -> Program {
    let mut b = throwing_poly_lib();
    b.proc_("hc", &["x@hc", "o@hc", "v@hc"]);
    b.vcall("C1", "hc", "x@hc", &["o@hc", "v@hc"]);
    b.bind_ret_slot("C1", 1, "e@hc");
    b.ret_slot("hc", 1, "e@hc");
    for ty in types {
        let main = format!("mc{ty}");
        b.entry_with_fresh_o_v(&main);
        b.alloc(&format!("{main}3"), &main, "x", &format!("lx@{main}"), ty);
        b.call(&format!("{main}4"), &main, "hc", &["x", "o", "v"]);
        b.bind_ret_slot(&format!("{main}4"), 1, "e");
    }
    b.finish()
}

// Slot 1 through a virtual call decided by the caller. Inside `hc` the catch
// variable holds `par_2@hc` only under the `Y` guard, and `hc` publishes the
// rethrow under it. The `Y` caller discharges the guard and catches its
// `v`; the `Z` caller catches nothing.
#[test]
#[ignore = "red: phase 13"]
fn a_thrown_value_crosses_a_caller_decided_call_under_its_guard() {
    let h = run_hybrid(&caller_decided_throw_program(&["Y", "Z"]));
    let caught = pt_guarded(&h, "hc", "e@hc");
    assert_eq!(caught, set(&["par_2@hc if par_0@hc ⇝ Y.poly"]));
    assert!(
        rendered(&h.summaries(), "hc")
            .contains(&"ret1@hc ⊇ par_2@hc if par_0@hc ⇝ Y.poly".to_string()),
        "{:?}",
        rendered(&h.summaries(), "hc")
    );
    assert!(
        !rendered(&h.summaries(), "hc")
            .iter()
            .any(|c| c.starts_with("ret@hc")),
        "{:?}",
        rendered(&h.summaries(), "hc")
    );
    assert_eq!(pt(&h, "mcY", "e"), set(&["{lv@mcY}"]));
    assert_eq!(pt(&h, "mcZ", "e"), set(&[]));
}

/// ```text
/// t(a) { T1: ex = new E; T2: ex.f = a; throw ex; }
/// m()  { M1: v = new V; M2: _, e = t(v); }
/// ```
fn thrown_store_program() -> Program {
    let mut b = common::B::default();
    b.proc_("t", &["a@t"]);
    b.alloc("T1", "t", "ex@t", "lex", "E");
    b.assign("T2", "t", "ex@t", &["f"], "a@t", &[]);
    b.ret_slot("t", 1, "ex@t");
    b.proc_("m", &[]);
    b.prog.entry.push((p("m"),));
    b.alloc("M1", "m", "v", "lv", "V");
    b.call("M2", "m", "t", &["v"]);
    b.bind_ret_slot("M2", 1, "e");
    b.finish()
}

// A store through slot 1: the callee throws an object whose field it set
// from a parameter, publishing `ret1@t.f ⊇ par_0@t`. At the call that is
// `⟨M2⟩:res1.f ⊇ ⟨M2⟩:arg0`, and suffix congruence through `e ⊇ ⟨M2⟩:res1`
// gives the caller `v`'s value at `e.f`.
#[test]
#[ignore = "red: phase 13"]
fn a_store_on_a_thrown_object_reaches_the_catch_variable() {
    let h = run_hybrid(&thrown_store_program());
    assert_eq!(
        rendered_set(&h, "t"),
        set(&["ret1@t ⊇ {lex}", "ret1@t.f ⊇ par_0@t"])
    );
    let s = stmt("M2");
    assert_eq!(
        edge_conds(
            &h,
            "m",
            &AccessPath::arg_ret_slot(s, 1).field("f"),
            &AccessPath::arg(s, 0)
        ),
        Some(Conds::always())
    );
    assert_eq!(pt(&h, "m", "e"), set(&["{lex}"]));
    assert_eq!(pt_path(&h, "m", "e", &["f"]), set(&["{lv}"]));
}

// The store rule moves a store `y.d ⊇ src` onto what a prefix of `y.d`
// holds, but a destination rooted at the procedure's own return slot is
// already symbolic and is left alone, for every slot. No rule derives such
// an edge from these programs, so the test injects them:
//
// ```text
// t(a, b, c, d) { T0: y = new Obj; T1: y.f = b; return a; throw a; }
// injected:  ret@t.f ⊇ b,  ret1@t.f ⊇ c,  a.f ⊇ d
// ```
//
// `ret@t` and `ret1@t` both hold `par_0@t`, so without the skip the first two
// would become `par_0@t.f ⊇ b` and `par_0@t.f ⊇ c`. The third, a local
// destination, must still be moved, to `par_0@t.f ⊇ d`; the `T1` store only
// puts `.f` in the path set.
#[test]
#[ignore = "red: phase 13"]
fn the_store_rule_skips_every_return_slot_of_its_own_procedure() {
    let mut b = common::B::default();
    b.proc_("t", &["a@t", "b@t", "c@t", "d@t"]);
    b.alloc("T0", "t", "y@t", "ly", "Obj");
    b.assign("T1", "t", "y@t", &["f"], "b@t", &[]);
    b.ret("t", "a@t");
    b.ret_slot("t", 1, "a@t");

    let mut h = HybridAnalysis::for_program(&b.finish());
    for (sup, sub) in [
        (AccessPath::ret_slot(0).field("f"), "b@t"),
        (AccessPath::ret_slot(1).field("f"), "c@t"),
        (AccessPath::var("a@t").field("f"), "d@t"),
    ] {
        h.edge_mut()
            .push((p("t"), sup, AccessPath::var(sub), Conds::always()));
    }
    h.run();

    let par0f = AccessPath::param(0).field("f");
    let moved: BTreeSet<String> = h
        .edge()
        .iter()
        .filter(|(q, a, _, _)| *q == p("t") && *a == par0f)
        .map(|(_, _, b, _)| b.show(cx(p("t"))).to_string())
        .collect();
    assert_eq!(moved, set(&["d@t"]));
}

#[test]
#[ignore = "red: phase 13"]
fn the_return_slot_programs_hold_no_placeholder_value() {
    common::assert_no_placeholder_values([
        ("two_slot", run_hybrid(&two_slot_program())),
        ("rethrow", run_hybrid(&rethrow_program())),
        (
            "caller_decided_throw",
            run_hybrid(&caller_decided_throw_program(&["Y", "Z"])),
        ),
        ("thrown_store", run_hybrid(&thrown_store_program())),
    ]);
}

// =========================================================================
// An unread result slot gets no instantiated facts
// =========================================================================
//
// At a call `s` to `p`, the summary of `p` is renamed onto `s`'s vertices,
// `ret{i}@p` onto the result vertex `⟨s⟩:res{i}`. Only the wiring edge
// `r ⊇ ⟨s⟩:res{i}` of `bind_ret(s, i, r)` reads that vertex, and a result
// vertex is never a value, so without a `bind_ret(s, i, _)` every fact
// instantiated with its destination rooted there is dead. Instantiation skips
// them: no `edge` sup, `points` key or staged `raw` destination of the caller
// is rooted at an unread result vertex. Everything else is unchanged.

/// Every row of `proc_` whose destination is rooted at `base`: an `edge`
/// sup, a `points` key, or the destination of a staged `raw` fact, rendered.
fn rows_at(
    h: &HybridAnalysis,
    proc_: &str,
    base: &ctadl_index_simple::access_path::Base,
) -> BTreeSet<String> {
    use ctadl_index_simple::analysis::Fact;
    let q = p(proc_);
    let edges = h
        .edge()
        .iter()
        .filter(|(r, a, _, _)| *r == q && a.base.base() == *base)
        .map(|(_, a, b, _)| format!("edge {} ⊇ {}", a.show(cx(q)), b.show(cx(q))));
    let points = h
        .points()
        .iter()
        .filter(|(r, a, _, _)| *r == q && a.base.base() == *base)
        .map(|(_, a, v, _)| format!("points {} ∋ {}", a.show(cx(q)), v.show(cx(q))));
    let raw = h
        .raw()
        .iter()
        .filter(|(r, _, _)| *r == q)
        .filter_map(|(_, f, c)| match f {
            Fact::Edge(a, b) if a.base.base() == *base => Some(format!(
                "raw {} ⊇ {} if {}",
                a.show(cx(q)),
                b.show(cx(q)),
                c.show(cx(q))
            )),
            Fact::Points(a, v) if a.base.base() == *base => Some(format!(
                "raw {} ∋ {} if {}",
                a.show(cx(q)),
                v.show(cx(q)),
                c.show(cx(q))
            )),
            _ => None,
        });
    edges.chain(points).chain(raw).collect()
}

/// Rows rendered with `Debug`, for comparing relations whose conditions
/// are not `Ord`.
fn debug_set<T: std::fmt::Debug>(rows: impl IntoIterator<Item = T>) -> BTreeSet<String> {
    rows.into_iter().map(|r| format!("{r:?}")).collect()
}

fn res(s: &str, i: RetIdx) -> ctadl_index_simple::access_path::Base {
    ctadl_index_simple::access_path::Base::ArgRet(stmt(s), i)
}

/// ```text
/// id(a) { return a; }
/// mk()  { K1: n = new N; return n; }
/// main() { M1: x = new X; M2: [r =] id(x); M3: [n =] mk(); }
/// ```
/// With `read`, `main` binds both results; without, neither.
fn unread_result_program(read: bool) -> Program {
    let mut b = common::B::default();
    b.proc_("id", &["a@id"]);
    b.ret("id", "a@id");
    b.proc_("mk", &[]);
    b.alloc("K1", "mk", "n@mk", "ln", "N");
    b.ret("mk", "n@mk");
    b.proc_("main", &[]);
    b.prog.entry.push((p("main"),));
    b.alloc("M1", "main", "x", "lx", "X");
    if read {
        b.call_ret("M2", "main", "r", "id", &["x"]);
        b.call_ret("M3", "main", "n", "mk", &[]);
    } else {
        b.call("M2", "main", "id", &["x"]);
        b.call("M3", "main", "mk", &[]);
    }
    b.finish()
}

#[test]
#[ignore = "red: phase 13"]
fn an_unread_result_vertex_gets_no_instantiated_rows() {
    let h = run_hybrid(&unread_result_program(false));
    assert_eq!(rows_at(&h, "main", &res("M2", 0)), set(&[]));
    assert_eq!(rows_at(&h, "main", &res("M3", 0)), set(&[]));
    // The argument side is untouched.
    assert_eq!(pt(&h, "main", "x"), set(&["{lx}"]));
    assert_eq!(
        edge_conds(
            &h,
            "main",
            &AccessPath::arg(stmt("M2"), 0),
            &AccessPath::var("x")
        ),
        Some(Conds::always())
    );
}

#[test]
#[ignore = "red: phase 13"]
fn a_read_result_vertex_keeps_its_instantiated_rows() {
    let h = run_hybrid(&unread_result_program(true));
    assert_eq!(pt(&h, "main", "r"), set(&["{lx}"]));
    assert_eq!(pt(&h, "main", "n"), set(&["{ln}"]));
    assert!(
        rows_at(&h, "main", &res("M2", 0)).contains("edge ⟨M2⟩:res ⊇ ⟨M2⟩:arg0"),
        "{:?}",
        rows_at(&h, "main", &res("M2", 0))
    );
    assert!(
        rows_at(&h, "main", &res("M3", 0)).contains("points ⟨M3⟩:res ∋ {ln}"),
        "{:?}",
        rows_at(&h, "main", &res("M3", 0))
    );
}

// The summaries, decisions and every row not at an unread result vertex are
// the same whether or not the results are read.
#[test]
#[ignore = "red: phase 13"]
fn reading_a_result_changes_nothing_but_its_own_rows() {
    let (u, r) = (
        run_hybrid(&unread_result_program(false)),
        run_hybrid(&unread_result_program(true)),
    );
    assert_eq!(u.summaries(), r.summaries());
    for proc_ in ["id", "mk"] {
        let of = |h: &HybridAnalysis| {
            (
                debug_set(h.edge().iter().filter(|e| e.0 == p(proc_))),
                debug_set(h.points().iter().filter(|e| e.0 == p(proc_))),
            )
        };
        assert_eq!(of(&u), of(&r), "{proc_}");
    }
}

/// [`two_slot_program`]'s `t`, with `m` binding only the slots in `bound`:
/// `t() { T1: w = new W; T2: v = new V; return w; throw v; }`.
fn two_slot_partly_read(bound: &[RetIdx]) -> Program {
    let mut b = common::B::default();
    b.proc_("t", &[]);
    b.alloc("T1", "t", "w@t", "lw", "W");
    b.alloc("T2", "t", "v@t", "lv", "V");
    b.ret("t", "w@t");
    b.ret_slot("t", 1, "v@t");
    b.proc_("m", &[]);
    b.prog.entry.push((p("m"),));
    b.call("M1", "m", "t", &[]);
    for &i in bound {
        b.bind_ret_slot("M1", i, if i == 0 { "r" } else { "e" });
    }
    b.finish()
}

// Slots are independent: binding one result slot keeps its rows, exactly as
// when both are bound, and drops the other's.
fn check_only_slot_bound(read: RetIdx, var: &str, value: &str) {
    let unread = 1 - read;
    let both = run_hybrid(&two_slot_partly_read(&[0, 1]));
    assert_ne!(rows_at(&both, "m", &res("M1", read)), set(&[]));
    assert_ne!(rows_at(&both, "m", &res("M1", unread)), set(&[]));

    let h = run_hybrid(&two_slot_partly_read(&[read]));
    assert_eq!(pt(&h, "m", var), set(&[value]));
    assert_eq!(
        rows_at(&h, "m", &res("M1", read)),
        rows_at(&both, "m", &res("M1", read))
    );
    assert_eq!(
        rows_at(&h, "m", &res("M1", unread)),
        set(&[]),
        "slot {unread} is unread"
    );
}

#[test]
#[ignore = "red: phase 13"]
fn an_unread_slot_0_is_skipped_while_slot_1_is_read() {
    check_only_slot_bound(1, "e", "{lv}");
}

#[test]
#[ignore = "red: phase 13"]
fn an_unread_slot_1_is_skipped_while_slot_0_is_read() {
    check_only_slot_bound(0, "r", "{lw}");
}

/// ```text
/// t(a, b) { T1: r = a; T2: r.f = b; T3: n = new A; T4: r.g = n; return r; }
/// mid(a, b) { D1: [r =] t(a, b); }
/// main() { M1: x = new X; M2: y = new B; M3: mid(x, y); }
/// ```
/// `t` returns its argument after storing into it, publishing both
/// `ret@t.f ⊇ par_1@t` and `par_0@t.f ⊇ par_1@t`. With `read`, `mid` binds
/// the result of `D1`.
fn side_effect_program(read: bool) -> Program {
    let mut b = common::B::default();
    b.proc_("t", &["a@t", "b@t"]);
    b.assign("T1", "t", "r@t", &[], "a@t", &[]);
    b.assign("T2", "t", "r@t", &["f"], "b@t", &[]);
    b.alloc("T3", "t", "n@t", "la", "A");
    b.assign("T4", "t", "r@t", &["g"], "n@t", &[]);
    b.ret("t", "r@t");
    b.proc_("mid", &["a@mid", "b@mid"]);
    if read {
        b.call_ret("D1", "mid", "r@mid", "t", &["a@mid", "b@mid"]);
    } else {
        b.call("D1", "mid", "t", &["a@mid", "b@mid"]);
    }
    b.proc_("main", &[]);
    b.prog.entry.push((p("main"),));
    b.alloc("M1", "main", "x", "lx", "X");
    b.alloc("M2", "main", "y", "ly", "B");
    b.call("M3", "main", "mid", &["x", "y"]);
    b.finish()
}

// A callee's stores through its argument survive an unread result: they are
// instantiated onto the argument vertex, not the result's. `mid` publishes
// the store whether or not it reads `t`'s result, and `main`'s `x` gets both
// fields.
#[test]
#[ignore = "red: phase 13"]
fn side_effects_survive_an_unread_result() {
    let u = run_hybrid(&side_effect_program(false));
    let r = run_hybrid(&side_effect_program(true));
    assert!(
        rendered_set(&u, "mid").contains("par_0@mid.f ⊇ par_1@mid"),
        "{:?}",
        rendered_set(&u, "mid")
    );
    assert_eq!(u.summaries(), r.summaries());
    for h in [&u, &r] {
        assert_eq!(pt_path(h, "main", "x", &["f"]), set(&["{ly}"]));
        assert_eq!(pt_path(h, "main", "x", &["g"]), set(&["{la}"]));
    }
}

// The same program has no rows at the unread `⟨D1⟩:res`, though `t` stores
// through its result. The store rule would move `⟨D1⟩:res.f ⊇ ⟨D1⟩:arg1`
// onto `par_0@mid.f`, but `⟨D1⟩:arg0.f ⊇ ⟨D1⟩:arg1` already gives that, as
// the equal summaries above check.
#[test]
#[ignore = "red: phase 13"]
fn a_store_through_an_unread_result_gets_no_rows() {
    let u = run_hybrid(&side_effect_program(false));
    assert_eq!(rows_at(&u, "mid", &res("D1", 0)), set(&[]));
}

/// [`common::poly_lib`] with `Y.poly` returning its `q`:
/// `Y.poly(this, p, q) { p.f = q; return q; }`, `Z.poly(this, p, q) { }`.
/// Then `g(x, o, v) { G1: r = x.poly(o, v); return r; }` publishes
/// `ret@g ⊇ par_2@g if par_0@g ⇝ Y.poly`, and one entry per type in `types`,
/// `mc<T>() { o, v fresh; x = new T; mc<T>4: [r =] g(x, o, v); }`.
fn guarded_return_program(types: &[&str], read: bool) -> Program {
    let mut b = common::poly_lib();
    b.ret("Y.poly", "q@Y");
    b.proc_("g", &["x@g", "o@g", "v@g"]);
    b.vcall_ret("G1", "g", "r@g", "x@g", &["o@g", "v@g"]);
    b.ret("g", "r@g");
    for ty in types {
        let main = format!("mc{ty}");
        b.entry_with_fresh_o_v(&main);
        b.alloc(&format!("{main}3"), &main, "x", &format!("lx@{main}"), ty);
        let s = format!("{main}4");
        if read {
            b.call_ret(&s, &main, "r", "g", &["x", "o", "v"]);
        } else {
            b.call(&s, &main, "g", &["x", "o", "v"]);
        }
    }
    b.finish()
}

// A guarded summary instantiated onto an unread result is staged nowhere:
// no `raw` row of the caller has its destination at the result vertex.
#[test]
#[ignore = "red: phase 13"]
fn a_guarded_summary_onto_an_unread_result_is_not_staged() {
    let u = run_hybrid(&guarded_return_program(&["Y", "Z"], false));
    for main in ["mcY", "mcZ"] {
        assert_eq!(
            rows_at(&u, main, &res(&format!("{main}4"), 0)),
            set(&[]),
            "{main}"
        );
    }
}

// Whether or not the guarded result is read, the summaries and decisions are
// the same, and so are the guarded side effects through the arguments.
#[test]
#[ignore = "red: phase 13"]
fn an_unread_guarded_result_leaves_the_decisions_unchanged() {
    let types = ["Y", "Z"];
    let u = run_hybrid(&guarded_return_program(&types, false));
    let r = run_hybrid(&guarded_return_program(&types, true));

    assert!(
        rendered(&r.summaries(), "g").contains(&"ret@g ⊇ par_2@g if par_0@g ⇝ Y.poly".to_string()),
        "{:?}",
        rendered(&r.summaries(), "g")
    );
    // The read variant stages the fact and lands it for the `Y` caller.
    assert!(
        rows_at(&r, "mcY", &res("mcY4", 0))
            .iter()
            .any(|x| x.starts_with("raw ⟨mcY4⟩:res ⊇")),
        "{:?}",
        rows_at(&r, "mcY", &res("mcY4", 0))
    );
    assert_eq!(pt(&r, "mcY", "r"), set(&["{lv@mcY}"]));
    assert_eq!(pt(&r, "mcZ", "r"), set(&[]));

    assert_eq!(u.summaries(), r.summaries());
    let decided = |h: &HybridAnalysis| {
        (
            debug_set(h.resolve()),
            debug_set(h.call_site()),
            debug_set(h.index_acc()),
        )
    };
    assert_eq!(decided(&u), decided(&r));
    for main in ["mcY", "mcZ"] {
        assert_eq!(
            decisions(&u, main, "G1"),
            decisions(&r, main, "G1"),
            "{main}"
        );
    }
    assert_eq!(decisions(&u, "mcY", "G1"), set(&["Y.poly"]));
    // `Y.poly`'s `p.f = q` still reaches the `Y` caller's `o`.
    for h in [&u, &r] {
        assert_eq!(pt_path(h, "mcY", "o", &["f"]), set(&["{lv@mcY}"]));
        assert_eq!(pt_path(h, "mcZ", "o", &["f"]), set(&[]));
    }
}

#[test]
#[ignore = "red: phase 13"]
fn the_unread_result_programs_hold_no_placeholder_value() {
    common::assert_no_placeholder_values([
        ("unread_result", run_hybrid(&unread_result_program(false))),
        ("side_effect", run_hybrid(&side_effect_program(false))),
        (
            "guarded_return",
            run_hybrid(&guarded_return_program(&["Y", "Z"], false)),
        ),
    ]);
}

// =========================================================================
// A callee's value stored below an argument
// =========================================================================
//
// A callee that stores an allocation through its parameter publishes
// `par_0@t.g ⊇ {l}`, which lands at the call as `⟨s⟩:arg0.g ∋ {l}`. The
// caller must carry it to what the actual may denote, so a caller passing
// its own parameter publishes it too. But a value below an argument vertex
// is not always a callee's write: forward wiring `⟨s⟩:arg0 ⊇ a` and
// destination-side congruence also copy the caller's own `a.rest` there. A
// value that only one of `a`'s objects holds must not be stored into all of
// them.

/// `t(a) { T1: n = new A; T2: a.g = n; }`, no return.
fn store_into_param_lib() -> common::B {
    let mut b = common::B::default();
    b.proc_("t", &["a@t"]);
    b.alloc("T1", "t", "n@t", "la", "A");
    b.assign("T2", "t", "a@t", &["g"], "n@t", &[]);
    b
}

// `mid(x) { D1: t(x); }` publishes `t`'s store through its parameter.
#[test]
#[ignore = "red: phase 13"]
fn a_void_callees_store_into_its_parameter_reaches_the_callers_summary() {
    let mut b = store_into_param_lib();
    b.proc_("mid", &["x@mid"]);
    b.call("D1", "mid", "t", &["x@mid"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered_set(&h, "t"), set(&["par_0@t.g ⊇ {la}"]));
    assert!(
        rendered_set(&h, "mid").contains("par_0@mid.g ⊇ {la}"),
        "{:?}",
        rendered_set(&h, "mid")
    );
}

// Two levels: `pass(p) { P1: t(p); }`, `mid(x) { D1: pass(x); }`.
#[test]
#[ignore = "red: phase 13"]
fn a_void_callees_store_into_its_parameter_reaches_two_levels_up() {
    let mut b = store_into_param_lib();
    b.proc_("pass", &["p@pass"]);
    b.call("P1", "pass", "t", &["p@pass"]);
    b.proc_("mid", &["x@mid"]);
    b.call("D1", "mid", "pass", &["x@mid"]);
    let h = run_hybrid(&b.finish());
    assert!(
        rendered_set(&h, "pass").contains("par_0@pass.g ⊇ {la}"),
        "{:?}",
        rendered_set(&h, "pass")
    );
    assert!(
        rendered_set(&h, "mid").contains("par_0@mid.g ⊇ {la}"),
        "{:?}",
        rendered_set(&h, "mid")
    );
}

/// ```text
/// t2(p) { [T1: q = p.g;] }                      // with `reads`
/// mid(x, w) {
///   D1: y = new B;  D2: z = new C;  D3: y.g = z | y.g = w;
///   D4: a = x;  D5: a = y;                      // a = phi(x, y)
///   [D6: t2(a);]                                // with `call`
/// }
/// ```
/// `a.g` holds `y.g`'s value only because `a` may be `y`'s object; `x`'s
/// object gets nothing at `.g`. With `symbolic`, `y.g` holds `par_1@mid`
/// rather than `{lz}`.
fn merge_program(call: bool, reads: bool, symbolic: bool) -> Program {
    let mut b = common::B::default();
    b.proc_("t2", &["p@t2"]);
    if reads {
        b.assign("T1", "t2", "q@t2", &[], "p@t2", &["g"]);
    }
    b.proc_("mid", &["x@mid", "w@mid"]);
    b.alloc("D1", "mid", "y", "lb", "B");
    b.alloc("D2", "mid", "z", "lz", "C");
    b.assign(
        "D3",
        "mid",
        "y",
        &["g"],
        if symbolic { "w@mid" } else { "z" },
        &[],
    );
    b.assign("D4", "mid", "a", &[], "x@mid", &[]);
    b.assign("D5", "mid", "a", &[], "y", &[]);
    if call {
        b.call("D6", "mid", "t2", &["a"]);
    }
    b.finish()
}

/// `mid`'s published constraints at `par_0@mid.g`.
fn mid_par0_g(h: &HybridAnalysis) -> BTreeSet<String> {
    rendered_set(h, "mid")
        .into_iter()
        .filter(|c| c.starts_with("par_0@mid.g "))
        .collect()
}

/// What `mid` publishes at `par_0@mid.g`, for each variant of
/// [`merge_program`] that publishes anything there.
fn merge_leaks(symbolic: bool) -> Vec<String> {
    [(false, false), (true, false), (true, true)]
        .into_iter()
        .filter_map(|(call, reads)| {
            let got = mid_par0_g(&run_hybrid(&merge_program(call, reads, symbolic)));
            (!got.is_empty()).then(|| format!("call {call}, reads {reads}: {got:?}"))
        })
        .collect()
}

// Passing a merge `a = phi(x, y)` to a callee that writes nothing does not
// store `y.g`'s value into `x`'s object: `mid` publishes nothing at
// `par_0@mid.g`, just as without the call.
#[test]
#[ignore = "red: phase 13"]
fn a_merged_argument_does_not_alias_its_objects_fields() {
    assert_eq!(merge_leaks(false), Vec::<String>::new());
}

// The same with a symbolic value: `y.g = w` must not give
// `par_0@mid.g ⊇ par_1@mid`.
#[test]
#[ignore = "red: phase 13"]
fn a_merged_argument_does_not_alias_a_symbolic_field_value() {
    assert_eq!(merge_leaks(true), Vec::<String>::new());
}

// =========================================================================
// Dispatch keys of other languages: a key is only a name to S
// =========================================================================

/// The key ctadl's Lua front end puts on `o:poly(..)`: the method's bare
/// name, no descriptor.
const LUA_KEY: &str = "lua_call<poly>";

/// The key ctadl's CIL front end puts on a `callvirt` of
/// `void Poly(object, object)`: the simple name and the descriptor
/// `(P1,P2)->Ret`, types spelled by their full names.
const CIL_KEY: &str = "cil_call<Poly(System.Object,System.Object)->System.Void>";

/// `prog` with every `poly(Obj)` signature, the key [`common::B::vcall`]
/// and [`common::poly_lib`] use, spelled `key` instead.
fn respelled(mut prog: Program, key: &str) -> Program {
    let java = sig("poly(Obj)");
    let key = sig(key);
    for (_, s, _) in &mut prog.lookup {
        if *s == java {
            *s = key;
        }
    }
    for (_, _, s) in &mut prog.virtual_call {
        if *s == java {
            *s = key;
        }
    }
    for (_, s) in &mut prog.proc_sig {
        if *s == java {
            *s = key;
        }
    }
    prog
}

/// `m() { o, v fresh; x = new Y; m4: x.poly(o, v); }` over
/// [`common::poly_lib`], with only `Y` implementing `poly` unless `both`.
fn local_call_program(both: bool) -> Program {
    let mut b = common::poly_lib();
    if !both {
        b.prog.lookup.retain(|(t, _, _)| *t == ty("Y"));
    }
    b.entry_with_fresh_o_v("m");
    b.alloc("m3", "m", "x", "lx@m", "Y");
    b.vcall("m4", "m", "x", &["o", "v"]);
    b.finish()
}

/// Checks that spelling the dispatch key `key` changes nothing. With one
/// class implementing the method, the site is effectively direct and not
/// critical; with two, it is critical, and [`common::caller_decided_program`]'s
/// callers decide it by their witnesses, `mcY` for `Y.poly` and `mcZ` for
/// `Z.poly`, exactly as with the Java key.
fn decides_like_a_java_one(key: &str) {
    let java = run_hybrid(&local_call_program(false));
    let h = run_hybrid(&respelled(local_call_program(false), key));
    assert!(
        h.critical().is_empty(),
        "{key}: a single-target site is not critical"
    );
    assert_eq!(
        h.eff_direct().len(),
        1,
        "{key}: it is an effectively direct call"
    );
    assert_eq!(pt_path(&h, "m", "o", &["f"]), set(&["{lv@m}"]), "{key}");
    assert_eq!(
        rendered(&h.summaries(), "m"),
        rendered(&java.summaries(), "m"),
        "{key}"
    );

    let java = run_hybrid(&common::caller_decided_program(&["Y", "Z"]));
    let h = run_hybrid(&respelled(common::caller_decided_program(&["Y", "Z"]), key));
    assert_eq!(
        h.critical().len(),
        1,
        "{key}: a two-target site is critical"
    );
    assert!(
        h.eff_direct().iter().all(|(s, _)| *s != stmt("C1")),
        "{key}"
    );
    let c1 = stmt("C1");
    for (m, callee) in [("mcY", "Y.poly"), ("mcZ", "Z.poly")] {
        assert_eq!(
            h.report().callees_of(&p(m), &c1),
            [p(callee)].into(),
            "{key}: {m}"
        );
        assert_eq!(
            decisions(&h, m, "C1"),
            decisions(&java, m, "C1"),
            "{key}: {m}"
        );
    }
    assert_eq!(
        decisions(&h, "hc", "C1"),
        decisions(&java, "hc", "C1"),
        "{key}"
    );
    assert_eq!(
        rendered(&h.summaries(), "hc"),
        rendered(&java.summaries(), "hc"),
        "{key}"
    );
    assert_eq!(pt_path(&h, "mcY", "o", &["f"]), set(&["{lv@mcY}"]), "{key}");
    assert_eq!(pt_path(&h, "mcZ", "o", &["f"]), set(&[]), "{key}");
}

// A Lua `o:poly(..)` key decides exactly as `poly(Obj)` does.
#[test]
#[ignore = "red: phase 13"]
fn a_lua_method_key_decides_like_a_java_one() {
    decides_like_a_java_one(LUA_KEY);
}

// A CIL `callvirt` key decides exactly as `poly(Obj)` does.
#[test]
#[ignore = "red: phase 13"]
fn a_cil_method_key_decides_like_a_java_one() {
    decides_like_a_java_one(CIL_KEY);
}

/// The edges of `proc_` between two vertices of the call `s`: a decided
/// callee's summary, instantiated. The wiring to the actuals is not among
/// them.
fn edges_within_call(h: &HybridAnalysis, proc_: &str, s: &str) -> BTreeSet<String> {
    use ctadl_index_simple::access_path::Base;
    let s = stmt(s);
    let at_s = |b: &Base| matches!(b, Base::Arg(t, _) | Base::ArgRet(t, _) if *t == s);
    h.edge()
        .iter()
        .filter(|(q, a, b, _)| *q == p(proc_) && at_s(&a.base.base()) && at_s(&b.base.base()))
        .map(|(q, a, b, cs)| {
            let cx = cx(*q);
            format!("{} ⊇ {} if {}", a.show(cx), b.show(cx), cs.show(cx))
        })
        .collect()
}

// A Lua site under ctadl's Mixed strategy has CHA `call` rows and a
// `callee_info`. The port keeps only the latter, so the site is critical
// only: `hc`'s `x.poly(o, v)` with the Lua key, no direct call beside it.
// `mcY`'s witness decides it for `Y.poly`, whose store reaches `o.f`. `mcW`
// passes a `W`, which has no `poly`, and `mcN` passes a receiver nothing was
// stored in: neither decides the call, so it gets no callee and no edges
// there, and `o.f` stays empty. The same holds where the site is local:
// `mY`'s `x = new Y` decides it, `mW`'s `x = new W` does not.
#[test]
#[ignore = "red: phase 13"]
fn an_undecided_critical_site_has_no_edges() {
    let mut b = common::poly_lib();
    b.proc_("hc", &["x@hc", "o@hc", "v@hc"]);
    b.vcall("C1", "hc", "x@hc", &["o@hc", "v@hc"]);
    for (main, ty) in [("mcY", Some("Y")), ("mcW", Some("W")), ("mcN", None)] {
        b.entry_with_fresh_o_v(main);
        if let Some(ty) = ty {
            b.alloc(&format!("{main}3"), main, "x", &format!("lx@{main}"), ty);
        }
        b.call(&format!("{main}4"), main, "hc", &["x", "o", "v"]);
    }
    for (main, ty) in [("mY", "Y"), ("mW", "W")] {
        b.entry_with_fresh_o_v(main);
        b.alloc(&format!("{main}3"), main, "x", &format!("lx@{main}"), ty);
        b.vcall(&format!("{main}4"), main, "x", &["o", "v"]);
    }
    let h = run_hybrid(&respelled(b.finish(), LUA_KEY));
    let c1 = stmt("C1");

    let sites = [c1, stmt("mY4"), stmt("mW4")];
    let critical: BTreeSet<Stmt> = h.critical().iter().map(|(s,)| *s).collect();
    assert_eq!(
        critical,
        sites.iter().cloned().collect(),
        "the sites are critical"
    );
    assert!(
        h.eff_direct().iter().all(|(s, _)| !sites.contains(s)),
        "and only critical"
    );
    assert_eq!(h.report().callees_of(&p("mcY"), &c1), [p("Y.poly")].into());
    assert_eq!(pt_path(&h, "mcY", "o", &["f"]), set(&["{lv@mcY}"]));
    for main in ["mcW", "mcN"] {
        assert_eq!(decisions(&h, main, "C1"), set(&[]), "{main}");
        assert_eq!(pt_path(&h, main, "o", &["f"]), set(&[]), "{main}");
    }
    // Where the site itself decides: `mY`'s `Y` receiver reaches `Y.poly`,
    // whose store is the call's one edge; `mW`'s gets no callee and no edge.
    assert_eq!(
        h.report().callees_of(&p("mY"), &stmt("mY4")),
        [p("Y.poly")].into()
    );
    assert_eq!(
        edges_within_call(&h, "mY", "mY4"),
        set(&["⟨mY4⟩:arg1.f ⊇ ⟨mY4⟩:arg2 if {true}"])
    );
    assert_eq!(pt_path(&h, "mY", "o", &["f"]), set(&["{lv@mY}"]));
    assert_eq!(decisions(&h, "mW", "mW4"), set(&[]));
    assert_eq!(edges_within_call(&h, "mW", "mW4"), set(&[]));
    assert_eq!(pt_path(&h, "mW", "o", &["f"]), set(&[]));
    // In `hc` the call's only edge is `Y.poly`'s store, under its guard.
    assert_eq!(
        edges_within_call(&h, "hc", "C1"),
        set(&["⟨C1⟩:arg1.f ⊇ ⟨C1⟩:arg2 if {par_0@hc ⇝ Y.poly}"])
    );
}
