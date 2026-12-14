//! Formal parameter types, T's `FormalType` and `isout`
//! (`ctadl-index/src/facts.rs:2033-2044`). A formal is `Copied`, `Shared`
//! or `SharedFields` ([`FormalType`]); a formal with no `formal_type` row is
//! `Shared`. A row of a procedure's published summary whose destination is
//! rooted at `par_i` is kept only if `isout(par_i, type, path)`: never for
//! `Copied`, always for `Shared`, and for `SharedFields` only below the
//! parameter and not at its `#value`. Returns and globals are unaffected,
//! and so is the argument wiring at a call: filtering at publication is what
//! stops the write-back.
//!
//! The analysis tests mirror ctadl's `ctadl-ascent/tests/tnt/param_passing.tnt`,
//! one per function there, plus cases that only S's rules can get wrong.
//!
//! Rebinding: in S a formal `p` is a local with the edge `p ⊇ par_i`, so
//! `p = q` writes the local only, never `par_i`: S already behaves like T's
//! SSA, which writes every parameter back at the version the caller passed
//! in. But S is flow-insensitive, so `p = q; p.f = v` would store through
//! both `par_0` and `q`. The tests write what SSA gives: the rebinding
//! defines a fresh local `p1`, and the later write goes through it
//! (`p1 = q; p1.f = v`).

use std::collections::BTreeSet;

use ctadl_index_simple::access_path::{AccessPath, Base, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, run_hybrid};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{self, cx, global_id, stmt, var};
use ctadl_ir::cir::PathSegment;

mod common;

use common::B;

use FormalType::{Copied, Shared, SharedFields};

fn p(x: &str) -> Proc {
    names::proc_(x)
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// `proc_`'s published summary, one guarded constraint a string.
fn summary(h: &HybridAnalysis, proc_: &str) -> BTreeSet<String> {
    h.summaries()
        .get(&p(proc_))
        .map(|s| s.iter().map(|g| g.show(cx(p(proc_))).to_string()).collect())
        .unwrap_or_default()
}

/// `pt(var.path)` in `proc_`, rendered.
fn pt(h: &HybridAnalysis, proc_: &str, var: &str, path: &[&str]) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(var.into_root(), fields(path));
    h.points_to_path(&p(proc_), &w)
        .iter()
        .map(|v| v.show(cx(p(proc_))).to_string())
        .collect()
}

/// The callees the call `s` in `proc_` reaches, under any condition.
fn call_sites(h: &HybridAnalysis, proc_: &str, s: &str) -> BTreeSet<Proc> {
    h.call_site()
        .iter()
        .filter(|(q, t, _, _)| *q == p(proc_) && *t == stmt(s))
        .map(|(_, _, callee, _)| *callee)
        .collect()
}

/// `name(formals…)` with each formal's type, `None` leaving it undeclared.
fn proc_typed(b: &mut B, name: &str, formals: &[(&str, Option<FormalType>)]) {
    let names: Vec<&str> = formals.iter().map(|(f, _)| *f).collect();
    b.proc_(name, &names);
    for (i, (_, ty)) in formals.iter().enumerate() {
        if let Some(ty) = ty {
            b.formal_type(name, i as ArgIdx, *ty);
        }
    }
}

// =========================================================================
// isout
// =========================================================================

/// Every case of T's `isout`, through S's bases: a parameter by its type, a
/// return and a global always, anything else never.
#[test]
fn isout_mirrors_ctadl() {
    let par = Base::Param(1).pack();
    let empty: Path = Path::EMPTY;
    let f = Path::from_accesses([PathSegment::Field(Field::from("f"))]);
    let value = Path::from_accesses([PathSegment::Value]);
    let f_value = Path::from_accesses([PathSegment::Field(Field::from("f")), PathSegment::Value]);
    let deref = Path::from_accesses([PathSegment::Deref]);
    let paths = [&empty, &f, &value, &f_value, &deref];

    for path in paths {
        assert!(!isout(&par, Copied, path), "Copied, {path:?}");
        assert!(isout(&par, Shared, path), "Shared, {path:?}");
    }
    assert!(!isout(&par, SharedFields, &empty), "SharedFields, empty");
    assert!(isout(&par, SharedFields, &f), "SharedFields, .f");
    assert!(!isout(&par, SharedFields, &value), "SharedFields, .#value");
    assert!(
        isout(&par, SharedFields, &f_value),
        "SharedFields, .f.#value"
    );
    assert!(isout(&par, SharedFields, &deref), "SharedFields, .deref");

    let always = [
        Base::Ret(0).pack(),
        Base::Ret(1).pack(),
        Base::Global(global_id("C", "g")).pack(),
    ];
    let never = [
        var("x"),
        Base::Arg(stmt("s"), 0).pack(),
        Base::ArgRet(stmt("s"), 0).pack(),
    ];
    for ty in [Copied, Shared, SharedFields] {
        for path in paths {
            for b in &always {
                assert!(isout(b, ty, path), "{b:?}, {ty:?}, {path:?}");
            }
            for b in &never {
                assert!(!isout(b, ty, path), "{b:?}, {ty:?}, {path:?}");
            }
        }
    }
}

// =========================================================================
// param_passing.tnt
// =========================================================================

/// `SharedFieldsRebind(p shared_fields, q) { p = q; }`: no `p.f <- q.f`.
/// `SharedRebind(p shared, q) { p = q; }`: no `p <- q`, no `p.f <- q.f`.
/// Rebinding writes the local `p` only, so nothing rooted at `par_0` is
/// published, whatever its type. A caller's `o.f` keeps only its own value.
#[test]
#[ignore = "red: phase 13"]
fn rebinding_a_parameter_never_reaches_the_caller() {
    for (name, ty) in [
        ("SharedFieldsRebind", SharedFields),
        ("SharedRebind", Shared),
    ] {
        let mut b = B::default();
        proc_typed(&mut b, name, &[("p", Some(ty)), ("q", None)]);
        b.assign("R1", name, "p", &[], "q", &[]); // p = q
        b.assign("R2", name, "x", &[], "p", &["f"]); // x = p.f, so p.f is used
        b.entry_with_fresh_o_v("main");
        b.alloc("main3", "main", "u", "lu@main", "Obj");
        b.assign("main4", "main", "u", &["f"], "v", &[]); // u.f = v
        b.call("main5", "main", name, &["o", "u"]);
        let h = run_hybrid(&b.finish());
        let s = summary(&h, name);
        assert!(
            !s.iter().any(|c| c.starts_with(&format!("par_0@{name}"))),
            "{ty:?}: {s:?}"
        );
        assert_eq!(pt(&h, "main", "o", &["f"]), set(&[]), "{ty:?}");
    }
}

/// `SharedRebindThenWrite(p shared, q, v) { p = q; p.f = v; }`: no
/// `p.f <- v`. In SSA form, `p1 = q; p1.f = v`: the write lands on `q`'s
/// object (`q` is undeclared, so `Shared`), not on `p`'s.
#[test]
#[ignore = "red: phase 13"]
fn a_write_after_rebinding_lands_on_the_new_object() {
    let mut b = B::default();
    let name = "SharedRebindThenWrite";
    proc_typed(
        &mut b,
        name,
        &[("p", Some(Shared)), ("q", None), ("v", None)],
    );
    b.assign("W1", name, "p1", &[], "q", &[]); // p1 = q (SSA for p = q)
    b.assign("W2", name, "p1", &["f"], "v", &[]); // p1.f = v
    let h = run_hybrid(&b.finish());
    let s = summary(&h, name);
    assert!(
        !s.iter().any(|c| c.starts_with(&format!("par_0@{name}"))),
        "{s:?}"
    );
    assert!(
        s.contains(&format!("par_1@{name}.f ⊇ par_2@{name}")),
        "{s:?}"
    );
}

/// `FieldWriteSharedFields(p shared_fields, v) { p.f = v; }` and
/// `FieldWriteShared(p shared, v) { p.f = v; }`: `p.f <- v` in both, and a
/// caller sees the write. Also with the formal undeclared (`Shared`).
#[test]
#[ignore = "red: phase 13"]
fn a_field_write_reaches_the_caller_through_a_shared_parameter() {
    for ty in [Some(SharedFields), Some(Shared), None] {
        let mut b = B::default();
        proc_typed(&mut b, "fw", &[("p", ty), ("v", None)]);
        b.assign("F1", "fw", "p", &["f"], "v", &[]); // p.f = v
        b.entry_with_fresh_o_v("main");
        b.call("main3", "main", "fw", &["o", "v"]);
        let h = run_hybrid(&b.finish());
        assert_eq!(summary(&h, "fw"), set(&["par_0@fw.f ⊇ par_1@fw"]), "{ty:?}");
        assert_eq!(pt(&h, "main", "o", &["f"]), set(&["{lv@main}"]), "{ty:?}");
    }
}

/// `FieldWriteCopied(p copied, v) { p.f = v; }`: `p.f </- v`. The write
/// still reaches the callee's own `p.f`, but neither its summary nor its
/// caller.
#[test]
#[ignore = "red: phase 13"]
fn a_field_write_to_a_copied_parameter_is_not_published() {
    let mut b = B::default();
    proc_typed(&mut b, "fwc", &[("p", Some(Copied)), ("v", None)]);
    b.assign("F1", "fwc", "p", &["f"], "v", &[]); // p.f = v
    b.entry_with_fresh_o_v("main");
    b.call("main3", "main", "fwc", &["o", "v"]);
    let h = run_hybrid(&b.finish());
    assert!(pt(&h, "fwc", "p", &["f"]).contains("par_1@fwc"));
    assert_eq!(summary(&h, "fwc"), set(&[]));
    assert_eq!(pt(&h, "main", "o", &["f"]), set(&[]));
}

/// `CallWritesCopied(p copied, v) { FieldWriteSharedFields(p, v); }`:
/// `p.f </- v`, though the callee's write reaches `CallWritesCopied`'s own
/// `p.f`. Its caller sees nothing.
#[test]
#[ignore = "red: phase 13"]
fn a_callees_write_through_a_copied_parameter_is_not_published() {
    let mut b = B::default();
    proc_typed(
        &mut b,
        "FieldWriteSharedFields",
        &[("p", Some(SharedFields)), ("v", None)],
    );
    b.assign("F1", "FieldWriteSharedFields", "p", &["f"], "v", &[]); // p.f = v
    proc_typed(
        &mut b,
        "CallWritesCopied",
        &[("p@c", Some(Copied)), ("v@c", None)],
    );
    b.call(
        "C1",
        "CallWritesCopied",
        "FieldWriteSharedFields",
        &["p@c", "v@c"],
    );
    b.entry_with_fresh_o_v("main");
    b.call("main3", "main", "CallWritesCopied", &["o", "v"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(
        summary(&h, "FieldWriteSharedFields"),
        set(&["par_0@FieldWriteSharedFields.f ⊇ par_1@FieldWriteSharedFields"])
    );
    assert!(pt(&h, "CallWritesCopied", "p@c", &["f"]).contains("par_1@CallWritesCopied"));
    assert_eq!(summary(&h, "CallWritesCopied"), set(&[]));
    assert_eq!(pt(&h, "main", "o", &["f"]), set(&[]));
}

// =========================================================================
// Beyond param_passing.tnt
// =========================================================================

/// `ca(p, v) { x = new A; p.f = x; p.g = v; }`: a copied `p` publishes
/// neither the allocation nor the flow; a shared one publishes both.
#[test]
#[ignore = "red: phase 13"]
fn an_allocation_stored_below_a_copied_parameter_is_not_published() {
    for (ty, expect_summary, expect_f, expect_g) in [
        (
            Shared,
            vec!["par_0@ca.f ⊇ {la@ca}", "par_0@ca.g ⊇ par_1@ca"],
            vec!["{la@ca}"],
            vec!["{lv@main}"],
        ),
        (Copied, vec![], vec![], vec![]),
    ] {
        let mut b = B::default();
        proc_typed(&mut b, "ca", &[("p", Some(ty)), ("v", None)]);
        b.alloc("A1", "ca", "x", "la@ca", "A");
        b.assign("A2", "ca", "p", &["f"], "x", &[]); // p.f = x
        b.assign("A3", "ca", "p", &["g"], "v", &[]); // p.g = v
        b.entry_with_fresh_o_v("main");
        b.call("main3", "main", "ca", &["o", "v"]);
        let h = run_hybrid(&b.finish());
        assert_eq!(summary(&h, "ca"), set(&expect_summary), "{ty:?}");
        assert_eq!(pt(&h, "main", "o", &["f"]), set(&expect_f), "{ty:?}");
        assert_eq!(pt(&h, "main", "o", &["g"]), set(&expect_g), "{ty:?}");
    }
}

/// The filter is per formal: `two(p copied, q, v) { p.f = v; q.f = v; }`
/// publishes the write through `q` only.
#[test]
#[ignore = "red: phase 13"]
fn a_copied_parameter_does_not_filter_its_neighbours() {
    let mut b = B::default();
    proc_typed(
        &mut b,
        "two",
        &[("p", Some(Copied)), ("q", None), ("v", None)],
    );
    b.assign("T1", "two", "p", &["f"], "v", &[]); // p.f = v
    b.assign("T2", "two", "q", &["f"], "v", &[]); // q.f = v
    b.entry_with_fresh_o_v("main");
    b.alloc("main3", "main", "u", "lu@main", "Obj");
    b.call("main4", "main", "two", &["o", "u", "v"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(summary(&h, "two"), set(&["par_1@two.f ⊇ par_2@two"]));
    assert_eq!(pt(&h, "main", "o", &["f"]), set(&[]));
    assert_eq!(pt(&h, "main", "u", &["f"]), set(&["{lv@main}"]));
}

/// Reading a copied parameter is unaffected, and so are returns and globals:
/// `rd(p copied) { $G.g = p; r = p.f; return r; }` publishes both, and the
/// congruence row `$G.g.f ⊇ par_0.f` the read of `p.f` brings.
#[test]
#[ignore = "red: phase 13"]
fn a_copied_parameter_still_flows_to_the_return_and_globals() {
    let mut b = B::default();
    proc_typed(&mut b, "rd", &[("p", Some(Copied))]);
    b.assign("D1", "rd", global("G", "g"), &[], "p", &[]); // $G.g = p
    b.assign("D2", "rd", "r", &[], "p", &["f"]); // r = p.f
    b.ret("rd", "r");
    let h = run_hybrid(&b.finish());
    assert_eq!(
        summary(&h, "rd"),
        set(&[
            "$G.g ⊇ par_0@rd",
            "$G.g.f ⊇ par_0@rd.f",
            "ret@rd ⊇ par_0@rd.f"
        ])
    );
}

/// A whole-parameter write, `par_0 ⊇ …`, cannot arise in S: a formal is a
/// local `p ⊇ par_0`, an `assign` names locals and globals only, and the
/// store rule never writes a bare root or its `#value`. So `f(p) { p = new
/// X; }` publishes nothing under any type, `Shared` included. T's `Shared`
/// gets such rows from `p.[k] = e`, rewritten to `p = e.[-k]` on the
/// parameter's own version; S rejects that store in `Program::validate`
/// and a front end's rewrite writes the local. `isout_mirrors_ctadl`
/// covers the empty path instead.
#[test]
#[ignore = "red: phase 13"]
fn a_whole_parameter_write_is_never_published() {
    for ty in [Copied, Shared, SharedFields] {
        let mut b = B::default();
        proc_typed(&mut b, "wp", &[("p", Some(ty))]);
        b.alloc("P1", "wp", "p", "lx@wp", "X"); // p = new X
        b.assign("P2", "wp", "y", &[], "p", &["f"]); // y = p.f, so p.f is used
        let h = run_hybrid(&b.finish());
        assert_eq!(summary(&h, "wp"), set(&[]), "{ty:?}");
    }
}

/// `sv(p shared_fields, v) { p.#value = v; p.f.#value = v; }`: a value held
/// in the parameter's own cell is not shared with the caller (T's S8), a
/// value held in memory below it is.
#[test]
#[ignore = "red: phase 13"]
fn a_shared_fields_value_store_is_not_published() {
    let mut b = B::default();
    proc_typed(&mut b, "sv", &[("p", Some(SharedFields)), ("v", None)]);
    let value: Path = Path::from_accesses([PathSegment::Value]);
    let f_value: Path =
        Path::from_accesses([PathSegment::Field(Field::from("f")), PathSegment::Value]);
    b.assign_path("V1", "sv", "p", value, "v", fields(&[])); // p.#value = v
    b.assign_path("V2", "sv", "p", f_value, "v", fields(&[])); // p.f.#value = v
    let h = run_hybrid(&b.finish());
    let s = summary(&h, "sv");
    assert!(!s.contains("par_0@sv.#value ⊇ par_1@sv"), "{s:?}");
    assert!(s.contains("par_0@sv.f.#value ⊇ par_1@sv"), "{s:?}");
}

/// Write-back stops at the first copied frame:
/// `leaf(p shared_fields, v) { p.f = v; }`, `mid(p, v) { leaf(p, v); }`,
/// `main() { mid(o, v); }`. With `mid`'s `p` copied, the write reaches
/// `mid`'s own `p.f` but not `main`'s `o.f`; with it shared, it does.
#[test]
#[ignore = "red: phase 13"]
fn a_copied_middle_frame_stops_write_back_to_the_top() {
    for (ty, expect) in [(Shared, vec!["{lv@main}"]), (Copied, vec![])] {
        let mut b = B::default();
        proc_typed(
            &mut b,
            "leaf",
            &[("p@leaf", Some(SharedFields)), ("v@leaf", None)],
        );
        b.assign("L1", "leaf", "p@leaf", &["f"], "v@leaf", &[]); // p.f = v
        proc_typed(&mut b, "mid", &[("p@mid", Some(ty)), ("v@mid", None)]);
        b.call("M1", "mid", "leaf", &["p@mid", "v@mid"]);
        b.entry_with_fresh_o_v("main");
        b.call("main3", "main", "mid", &["o", "v"]);
        let h = run_hybrid(&b.finish());
        assert_eq!(
            summary(&h, "leaf"),
            set(&["par_0@leaf.f ⊇ par_1@leaf"]),
            "{ty:?}"
        );
        assert!(
            pt(&h, "mid", "p@mid", &["f"]).contains("par_1@mid"),
            "{ty:?}"
        );
        assert_eq!(pt(&h, "main", "o", &["f"]), set(&expect), "{ty:?}");
    }
}

/// A function value stored below a copied parameter does not reach the
/// caller, so the caller cannot call through it:
/// `setfp(p, a) { t = &g; p.fn = t; }`, `g(x) { }`,
/// `main() { o = new Obj; v = new Obj; setfp(o, v); fp = o.fn; fp(v); }`.
#[test]
#[ignore = "red: phase 13"]
fn a_function_value_stored_below_a_copied_parameter_resolves_nothing() {
    for (ty, expect) in [(Shared, vec!["g"]), (Copied, vec![])] {
        let mut b = B::default();
        b.proc_("g", &["x@g"]);
        proc_typed(&mut b, "setfp", &[("p@s", Some(ty)), ("a@s", None)]);
        b.fnaddr("S1", "setfp", "t", "g");
        b.assign("S2", "setfp", "p@s", &["fn"], "t", &[]); // p.fn = t
        b.entry_with_fresh_o_v("main");
        b.call("main3", "main", "setfp", &["o", "v"]);
        b.assign("main4", "main", "fp", &[], "o", &["fn"]); // fp = o.fn
        b.fcall("main5", "main", "fp", &["v"]);
        let h = run_hybrid(&b.finish());
        let want: BTreeSet<Proc> = expect.iter().map(|s| p(s)).collect();
        assert_eq!(call_sites(&h, "main", "main5"), want, "{ty:?}");
        assert_eq!(
            pt(&h, "main", "o", &["fn"]),
            if ty == Copied {
                set(&[])
            } else {
                set(&["{&g}"])
            },
            "{ty:?}"
        );
    }
}
