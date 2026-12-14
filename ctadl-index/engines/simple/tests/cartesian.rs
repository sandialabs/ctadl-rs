//! The Cartesian condition mode, end to end.
//!
//! In [`CondMode::Cartesian`] every [`Conds`] is at most one conjunction:
//! alternatives that differ in a literal's outcome merge into one set-valued
//! literal, `p ⇝ {Y, Z}`, and a key some alternative says nothing about is
//! dropped. These tests pin down what that keeps (the outcomes of every
//! decision a single receiver settles), what it loses (correlations between
//! two receivers), and that it is sound: every DNF fact is still there.
//!
//! The mode is process-wide and the tests of one binary run on parallel
//! threads, so every test here takes [`lock`] before it sets the mode, and the
//! lock puts DNF back when it is dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

use ascent::Lattice;
use ctadl_index_simple::access_path::{AccessPath, PtVal, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, render_summary, run_hybrid};
use ctadl_index_simple::cond::{self, Cond, CondMode, Conds, Guard};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{self, cx, names};
use ctadl_index_simple::{families, figure1, figure5};

mod common;

use common::{B, caller_decided_program, poly_lib};

static MODE: Mutex<()> = Mutex::new(());

/// Holds [`MODE`]; resets the mode to DNF before releasing it.
struct ModeLock(#[allow(dead_code)] MutexGuard<'static, ()>);

impl Drop for ModeLock {
    fn drop(&mut self) {
        cond::set_mode(CondMode::Dnf);
    }
}

fn lock() -> ModeLock {
    // A failed test poisons the mutex; the mode is reset either way.
    let g = MODE.lock().unwrap_or_else(|e| e.into_inner());
    ModeLock(g)
}

/// Runs `prog` in `m`. The caller holds [`lock`].
fn run_in(_: &ModeLock, m: CondMode, prog: &Program) -> HybridAnalysis {
    cond::set_mode(m);
    assert_eq!(cond::mode(), m);
    run_hybrid(prog)
}

fn p(x: &str) -> Proc {
    names::proc_(x)
}

fn rendered(h: &HybridAnalysis, proc_: &str) -> Vec<String> {
    h.summaries()
        .get(&p(proc_))
        .map(|s| render_summary(&p(proc_), s))
        .unwrap_or_default()
}

/// `pt(var.path)` in `proc_`, rendered.
fn pt(h: &HybridAnalysis, proc_: &str, var: &str, path: &[&str]) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(names::var(var), fields(path));
    h.points_to_path(&p(proc_), &w)
        .iter()
        .map(|v| v.show(cx(p(proc_))).to_string())
        .collect()
}

/// Every `points` row's `(proc, path, value)`, conditions ignored.
fn points_triples(h: &HybridAnalysis) -> BTreeSet<(Proc, AccessPath, PtVal)> {
    h.points().iter().map(|(q, w, v, _)| (*q, *w, *v)).collect()
}

/// Every `resolve` row's `(proc, stmt, callee)`, conditions ignored.
fn resolve_triples(h: &HybridAnalysis) -> BTreeSet<(Proc, Stmt, Proc)> {
    h.resolve()
        .iter()
        .map(|(q, s, c, _)| (*q, *s, *c))
        .collect()
}

/// Every condition anywhere in the analysis's lattices.
fn all_conds(h: &HybridAnalysis) -> Vec<Conds> {
    let mut out = Vec::new();
    out.extend(h.points().iter().map(|r| r.3.clone()));
    out.extend(h.edge().iter().map(|r| r.3.clone()));
    out.extend(h.resolve().iter().map(|r| r.3.clone()));
    out.extend(h.index_acc().iter().map(|r| r.3.clone()));
    out.extend(h.call_site().iter().map(|r| r.3.clone()));
    out.extend(h.pub_edge().iter().map(|r| r.3.clone()));
    out.extend(h.pub_points().iter().map(|r| r.3.clone()));
    out
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn ds(_p: &str, i: ArgIdx, callees: &[&str]) -> Guard {
    Guard::dispatch_any(
        AccessPath::param(i),
        names::sig("poly(Obj)"),
        callees.iter().map(|c| p(c)),
    )
}

// =========================================================================
// The mode and the lattice under it
// =========================================================================

#[test]
fn the_mode_is_set_process_wide_and_reset_by_the_lock() {
    {
        let _l = lock();
        cond::set_mode(CondMode::Cartesian);
        assert_eq!(cond::mode(), CondMode::Cartesian);
        let alts = [ds("foo", 1, &["Y"]), ds("foo", 1, &["Z"])].map(|g| Cond::from_guards([g]));
        assert_eq!(
            Conds::from_conds(alts),
            Conds::single(Cond::from_guards([ds("foo", 1, &["Y", "Z"])]))
        );
    }
    let _l = lock();
    assert_eq!(cond::mode(), CondMode::Dnf);
}

// `from_conds`, and so `join_mut`, follow the global mode: in Cartesian the
// join of two conditions is one conjunction both imply, the partial order
// agrees with it, and `join_mut` says whether the value changed.
#[test]
#[allow(clippy::cloned_ref_to_slice_refs)] // written as the simple design wrote it
fn the_cartesian_join_is_an_upper_bound_and_reports_change() {
    let _l = lock();
    cond::set_mode(CondMode::Cartesian);
    let c = |gs: &[Guard]| Cond::from_guards(gs.iter().cloned());
    let cart = |cs: &[Cond]| Conds::from_conds_in(CondMode::Cartesian, cs.iter().cloned());
    let (y1, z1, y2, z2) = (
        ds("foo", 1, &["Y"]),
        ds("foo", 1, &["Z"]),
        ds("foo", 2, &["Y"]),
        ds("foo", 2, &["Z"]),
    );
    let samples = [
        Conds::default(),
        Conds::always(),
        cart(&[c(&[y1.clone()])]),
        cart(&[c(&[z1.clone()])]),
        cart(&[c(&[y1.clone(), y2.clone()])]),
        cart(&[c(&[z1.clone(), z2.clone()])]),
        cart(&[c(&[ds("foo", 1, &["Y", "Z"])])]),
        cart(&[c(&[ds("foo", 1, &["Y", "Z"]), y2.clone()])]),
        cart(&[c(&[y2.clone()])]),
    ];
    let cx = cx(p("foo"));
    for a in &samples {
        for b in &samples {
            let mut j = a.clone();
            let changed = j.join_mut(b.clone());
            let (a_, b_, j_) = (a.show(cx), b.show(cx), j.show(cx));
            assert!(j.len() <= 1, "{a_} ⊔ {b_} = {j_}");
            assert_eq!(changed, j != *a, "{a_} ⊔ {b_} = {j_}");
            assert!(*a <= j && *b <= j, "{a_} ⊔ {b_} = {j_}");
            for x in a.iter().chain(b.iter()) {
                let x_ = x.show(cx);
                assert!(j.covers(x), "{x_} does not imply {a_} ⊔ {b_} = {j_}");
            }
            assert_eq!(*a <= *b, j == *b, "{a_} ⊔ {b_} = {j_}");
        }
    }

    // The examples: `y1 ∧ y2 ⊔ z1 ∧ y2` is `{Y, Z} ∧ y2`.
    let mut j = cart(&[c(&[y1.clone(), y2.clone()])]);
    assert!(j.join_mut(cart(&[c(&[z1.clone(), y2.clone()])])));
    assert_eq!(
        j,
        Conds::single(c(&[ds("foo", 1, &["Y", "Z"]), y2.clone()]))
    );
    assert!(!j.join_mut(cart(&[c(&[z1, y2.clone()])])));
    // `⊔ y2` drops the `par_1` key.
    assert!(j.join_mut(cart(&[c(&[y2.clone()])])));
    assert_eq!(j, Conds::single(c(&[y2])));
}

// =========================================================================
// A set literal is discharged by any one of its outcomes
// =========================================================================

/// `Y.poly` and `Z.poly` both store `p.f = q`, so `hc(x, o, v) {
/// x.poly(o, v); }` stores `o.f = v` whichever its callers witness. Entries
/// `mcY` and `mcZ` call `hc` with a `Y` and a `Z`, and `mm() { …; x = new Z;
/// mid(x, o, v); }` reaches it through `mid(x, o, v) { hc(x, o, v); }`.
fn both_store_program() -> Program {
    let mut b = poly_lib();
    b.assign("Z1", "Z.poly", "p@Z", &["f"], "q@Z", &[]); // p.f = q
    b.proc_("hc", &["x@hc", "o@hc", "v@hc"]);
    b.vcall("C1", "hc", "x@hc", &["o@hc", "v@hc"]);
    for ty in ["Y", "Z"] {
        let main = format!("mc{ty}");
        b.entry_with_fresh_o_v(&main);
        b.alloc(&format!("{main}3"), &main, "x", &format!("lx@{main}"), ty);
        b.call(&format!("{main}4"), &main, "hc", &["x", "o", "v"]);
    }
    b.proc_("mid", &["x@mid", "o@mid", "v@mid"]);
    b.call("M1", "mid", "hc", &["x@mid", "o@mid", "v@mid"]);
    b.entry_with_fresh_o_v("mm");
    b.alloc("mm3", "mm", "x", "lx@mm", "Z");
    b.call("mm4", "mm", "mid", &["x", "o", "v"]);
    b.finish()
}

// In DNF `hc` publishes the store twice, once per callee. In Cartesian the
// two merge into one literal, `par_0@hc ⇝ {Y.poly, Z.poly}`, which `mid`
// renames onto its own parameter. A `Z` allocation dispatches to `Z.poly`
// alone, one of the set's outcomes, so it discharges the literal both at
// `mcZ` and, through `mid`, at `mm`.
#[test]
#[ignore = "red: phase 13"]
fn a_set_literal_is_discharged_by_an_allocation_of_one_outcome() {
    let l = lock();
    let prog = both_store_program();

    let h = run_in(&l, CondMode::Dnf, &prog);
    assert_eq!(
        rendered(&h, "hc"),
        [
            "par_1@hc.f ⊇ par_2@hc if par_0@hc ⇝ Y.poly",
            "par_1@hc.f ⊇ par_2@hc if par_0@hc ⇝ Z.poly",
        ]
    );

    let h = run_in(&l, CondMode::Cartesian, &prog);
    assert_eq!(
        rendered(&h, "hc"),
        ["par_1@hc.f ⊇ par_2@hc if par_0@hc ⇝ {Y.poly, Z.poly}"]
    );
    assert_eq!(
        rendered(&h, "mid"),
        ["par_1@mid.f ⊇ par_2@mid if par_0@mid ⇝ {Y.poly, Z.poly}"]
    );
    assert_eq!(pt(&h, "mcZ", "o", &["f"]), set(&["{lv@mcZ}"]));
    assert_eq!(pt(&h, "mcY", "o", &["f"]), set(&["{lv@mcY}"]));
    assert_eq!(pt(&h, "mm", "o", &["f"]), set(&["{lv@mm}"]));
}

// =========================================================================
// Precision: what Cartesian keeps and what it loses
// =========================================================================

/// The entry procedures' facts, each with whether it holds unconditionally.
fn entry_facts(h: &HybridAnalysis, entries: &[&str]) -> BTreeSet<(Proc, AccessPath, PtVal, bool)> {
    h.points()
        .iter()
        .filter(|(q, ..)| entries.iter().any(|e| *q == p(e)))
        .map(|(q, w, v, cs)| (*q, *w, *v, cs.holds_always()))
        .collect()
}

// `caller_decided` (from `tests/write_back.rs`): `hc`'s call goes to
// `Y.poly`, which stores, or `Z.poly`, which does not. Each fact of `hc`
// holds under one callee, so no two alternatives differ only in the callee
// for one fact, and Cartesian has nothing to merge or lose: the decisions
// and points-to sets at `mcY` and `mcZ` match DNF's.
#[test]
#[ignore = "red: phase 13"]
fn cartesian_keeps_decisions_that_one_receiver_settles() {
    let l = lock();
    let prog = caller_decided_program(&["Y", "Z"]);
    let entries = ["mcY", "mcZ"];

    let dnf = run_in(&l, CondMode::Dnf, &prog);
    let cart = run_in(&l, CondMode::Cartesian, &prog);

    assert_eq!(rendered(&cart, "hc"), rendered(&dnf, "hc"));
    assert_eq!(entry_facts(&cart, &entries), entry_facts(&dnf, &entries));
    assert_eq!(cart.report().dispatches(), dnf.report().dispatches());
    let c1 = names::stmt("C1");
    for (m, callee) in [("mcY", "Y.poly"), ("mcZ", "Z.poly")] {
        let want: BTreeSet<Proc> = [p(callee)].into();
        assert_eq!(cart.report().callees_of(&p(m), &c1), want, "{m}");
        assert_eq!(dnf.report().callees_of(&p(m), &c1), want, "{m}");
    }
    assert_eq!(pt(&cart, "mcY", "o", &["f"]), set(&["{lv@mcY}"]));
    assert_eq!(pt(&cart, "mcZ", "o", &["f"]), set(&[]));
}

/// Two receivers whose outcomes only matter together:
///
/// ```text
/// Y.poly(this, a, b) { return a; }
/// Z.poly(this, a, b) { return b; }
///
/// h(x1, x2, u, v) {
///   t = x1.poly(u, v);   // Y: u   Z: v
///   s = x1.poly(v, u);   // Y: v   Z: u
///   r = x2.poly(t, s);   // Y: t   Z: s
///   return r;
/// }
/// ```
///
/// `r` is `u` when `x1` and `x2` dispatch alike (`YY`, `ZZ`) and `v` when
/// they differ. Entries `mYY`, `mZZ` and `mYZ` each allocate `x1`, `x2`
/// with the types their names give, and `u`, `v` fresh at `lu@m`, `lv@m`,
/// and call `r = h(x1, x2, u, v)`.
///
/// DNF keeps `ret@h ⊇ par_2@h if (x1 ⇝ Y ∧ x2 ⇝ Y) ∨ (x1 ⇝ Z ∧ x2 ⇝ Z)`.
/// Cartesian merges that to `x1 ⇝ {Y, Z} ∧ x2 ⇝ {Y, Z}`, which `mYZ`'s
/// `(Y, Z)` satisfies, so `mYZ` gets `lu` too: the correlation is lost.
fn correlated_program() -> Program {
    let mut b = B::default();
    b.prog.lookup = vec![
        (names::ty("Y"), names::sig("poly(Obj)"), p("Y.poly")),
        (names::ty("Z"), names::sig("poly(Obj)"), p("Z.poly")),
    ];
    b.proc_("Y.poly", &["this@Y", "a@Y", "b@Y"]);
    b.ret("Y.poly", "a@Y");
    b.proc_("Z.poly", &["this@Z", "a@Z", "b@Z"]);
    b.ret("Z.poly", "b@Z");
    b.proc_("h", &["x1@h", "x2@h", "u@h", "v@h"]);
    b.vcall_ret("H1", "h", "t@h", "x1@h", &["u@h", "v@h"]);
    b.vcall_ret("H2", "h", "s@h", "x1@h", &["v@h", "u@h"]);
    b.vcall_ret("H3", "h", "r@h", "x2@h", &["t@h", "s@h"]);
    b.ret("h", "r@h");
    for (t1, t2) in [("Y", "Y"), ("Z", "Z"), ("Y", "Z")] {
        let m = format!("m{t1}{t2}");
        b.proc_(&m, &[]);
        b.prog.entry.push((p(&m),));
        b.alloc(&format!("{m}1"), &m, "x1", &format!("lx1@{m}"), t1);
        b.alloc(&format!("{m}2"), &m, "x2", &format!("lx2@{m}"), t2);
        b.alloc(&format!("{m}3"), &m, "u", &format!("lu@{m}"), "Obj");
        b.alloc(&format!("{m}4"), &m, "v", &format!("lv@{m}"), "Obj");
        b.call_ret(&format!("{m}5"), &m, "r", "h", &["x1", "x2", "u", "v"]);
    }
    b.finish()
}

#[test]
#[ignore = "red: phase 13"]
fn cartesian_loses_only_the_correlation_between_receivers() {
    let l = lock();
    let prog = correlated_program();

    let dnf = run_in(&l, CondMode::Dnf, &prog);
    assert_eq!(
        rendered(&dnf, "h"),
        [
            "ret@h ⊇ par_2@h if par_0@h ⇝ Y.poly ∧ par_1@h ⇝ Y.poly",
            "ret@h ⊇ par_2@h if par_0@h ⇝ Z.poly ∧ par_1@h ⇝ Z.poly",
            "ret@h ⊇ par_3@h if par_0@h ⇝ Y.poly ∧ par_1@h ⇝ Z.poly",
            "ret@h ⊇ par_3@h if par_0@h ⇝ Z.poly ∧ par_1@h ⇝ Y.poly",
        ]
    );
    assert_eq!(pt(&dnf, "mYY", "r", &[]), set(&["{lu@mYY}"]));
    assert_eq!(pt(&dnf, "mZZ", "r", &[]), set(&["{lu@mZZ}"]));
    assert_eq!(pt(&dnf, "mYZ", "r", &[]), set(&["{lv@mYZ}"]));

    let cart = run_in(&l, CondMode::Cartesian, &prog);
    assert_eq!(
        rendered(&cart, "h"),
        [
            "ret@h ⊇ par_2@h if par_0@h ⇝ {Y.poly, Z.poly} ∧ par_1@h ⇝ {Y.poly, Z.poly}",
            "ret@h ⊇ par_3@h if par_0@h ⇝ {Y.poly, Z.poly} ∧ par_1@h ⇝ {Y.poly, Z.poly}",
        ]
    );
    for m in ["mYY", "mZZ", "mYZ"] {
        let (d, c) = (pt(&dnf, m, "r", &[]), pt(&cart, m, "r", &[]));
        assert!(c.is_superset(&d), "{m}: {c:?} ⊉ {d:?}");
    }
    // The imprecise fact: `mYZ`'s `r` may now hold `u`.
    assert_eq!(pt(&cart, "mYZ", "r", &[]), set(&["{lu@mYZ}", "{lv@mYZ}"]));
    // Each receiver alone is still decided exactly.
    let report = cart.report();
    assert_eq!(
        report.callees_of(&p("mYZ"), &names::stmt("H1")),
        [p("Y.poly")].into()
    );
    assert_eq!(
        report.callees_of(&p("mYZ"), &names::stmt("H3")),
        [p("Z.poly")].into()
    );
}

// =========================================================================
// Soundness: Cartesian over-approximates DNF
// =========================================================================

fn programs() -> BTreeMap<String, Program> {
    let mut out = BTreeMap::new();
    let mut add = |name: &str, prog: Program| {
        out.insert(name.to_string(), prog);
    };
    add("figure1", figure1::program());
    add("figure5", figure5::program());
    add("caller_decided Y Z", caller_decided_program(&["Y", "Z"]));
    add("caller_decided Y", caller_decided_program(&["Y"]));
    add("both_store", both_store_program());
    add("correlated", correlated_program());
    for n in 1..=3 {
        add(&format!("chain({n}, 2)"), families::chain(n, 2));
        add(&format!("fanin({n}, 2)"), families::fanin(n, 2));
        add(&format!("branching({n}, 2)"), families::branching(n, 2));
        add(&format!("fanout({n}, 3)"), families::fanout(n, 3));
        add(&format!("targets({})", n + 1), families::targets(n + 1));
        add(&format!("alias({n})"), families::alias(n));
        add(&format!("fields({n})"), families::fields(n));
        add(&format!("fields_chain({n})"), families::fields_chain(n));
    }
    add("dead_receiver", families::dead_receiver());
    add("recursive_field", families::recursive_field());
    out
}

// Every `(proc, path, value)` of DNF's `points`, and every `(proc, stmt,
// callee)` of its `resolve`, is in Cartesian's, conditions ignored. DNF
// builds only one-outcome literals and never merges; Cartesian never holds
// more than one conjunction per fact.
#[test]
#[ignore = "red: phase 13"]
fn cartesian_points_and_resolve_include_dnfs() {
    let l = lock();
    let mut failures = Vec::new();
    for (name, prog) in programs() {
        let dnf = run_in(&l, CondMode::Dnf, &prog);
        for cs in all_conds(&dnf) {
            for g in cs.iter().flat_map(|c| c.guards().iter()) {
                assert!(
                    g.callees().len() <= 1 && g.consts().len() <= 1,
                    "{name}: DNF built the set literal {g:?}"
                );
            }
        }

        let cart = run_in(&l, CondMode::Cartesian, &prog);
        for cs in all_conds(&cart) {
            assert!(cs.len() <= 1, "{name}: Cartesian holds {cs:?}");
        }

        let missing: Vec<_> = points_triples(&dnf)
            .difference(&points_triples(&cart))
            .map(|(q, w, v)| {
                let n = names().function_name(*q);
                format!("{n}: {} ∋ {}", w.show(cx(*q)), v.show(cx(*q)))
            })
            .collect();
        if !missing.is_empty() {
            failures.push(format!("{name}: points missing {missing:?}"));
        }
        let missing: Vec<_> = resolve_triples(&dnf)
            .difference(&resolve_triples(&cart))
            .map(|(q, s, c)| {
                let n = names();
                let (q, s, c) = (
                    n.function_name(*q),
                    n.statement_name(*s),
                    n.function_name(*c),
                );
                format!("{q}: {s} → {c}")
            })
            .collect();
        if !missing.is_empty() {
            failures.push(format!("{name}: resolve missing {missing:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
