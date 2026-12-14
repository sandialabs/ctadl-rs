//! Write-back through a call's argument vertices. Every call wires its
//! operands both ways, `Arg(s, i) ⊇ a_i` and `a_i ⊇ Arg(s, i)`. A callee
//! that stores through a parameter stores at `Arg(s, i).f`, and that store
//! must reach the caller's actual `a_i.f`, whether the call is statically
//! known or decided under a guard. These tests pin down where it must reach.
//!
//! Every program here calls `poly` on a `Y` or a `Z`:
//!
//! ```text
//! Y.poly(this, p, q) { p.f = q; }
//! Z.poly(this, p, q) { }
//! ```

use std::collections::{BTreeMap, BTreeSet};

use ctadl_index_simple::access_path::{AccessPath, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, render_summary, run_hybrid};
use ctadl_index_simple::cond::HybridSummary;
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{self, cx, stmt};

mod common;

use common::{B, poly_lib};

fn p(x: &str) -> Proc {
    names::proc_(x)
}

/// `hc(x, o, v) { x.poly(o, v); }` and its entry callers, from
/// [`common::caller_decided_program`].
fn caller_decided(types: &[&str]) -> HybridAnalysis {
    run_hybrid(&common::caller_decided_program(types))
}

fn rendered(summaries: &BTreeMap<Proc, HybridSummary>, proc_: &str) -> Vec<String> {
    summaries
        .get(&p(proc_))
        .map(|s| render_summary(&p(proc_), s))
        .unwrap_or_default()
}

/// True if `proc_` has the edge `sup ⊇ sub` under no condition.
fn has_always_edge(h: &HybridAnalysis, proc_: &str, sup: &AccessPath, sub: &AccessPath) -> bool {
    h.edge()
        .iter()
        .any(|(q, a, b, cs)| *q == p(proc_) && a == sup && b == sub && cs.holds_always())
}

/// True if `proc_` has the edge `sup ⊇ sub` under any condition.
fn has_edge(h: &HybridAnalysis, proc_: &str, sup: &AccessPath, sub: &AccessPath) -> bool {
    h.edge()
        .iter()
        .any(|(q, a, b, _)| *q == p(proc_) && a == sup && b == sub)
}

/// `pt(ω)` in `proc_` for a path off a local, rendered.
fn pt(h: &HybridAnalysis, proc_: &str, var: &str, path: &[&str]) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(names::var(var), fields(path));
    h.points_to_path(&p(proc_), &w)
        .iter()
        .map(|v| v.show(cx(p(proc_))).to_string())
        .collect()
}

/// `pt(ω)` in `proc_` with each value's condition, rendered `value if cond`.
fn pt_guarded(h: &HybridAnalysis, proc_: &str, var: &str, path: &[&str]) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(names::var(var), fields(path));
    h.points_to_guarded(&p(proc_), &w)
        .iter()
        .map(|(v, c)| format!("{} if {}", v.show(cx(p(proc_))), c.show(cx(p(proc_)))))
        .collect()
}

/// Every value `ω` holds in `proc_`, raw from `points`: symbolic values of
/// any root, including locals and placeholders, rendered.
fn raw_pt(h: &HybridAnalysis, proc_: &str, w: &AccessPath) -> BTreeSet<String> {
    h.points()
        .iter()
        .filter(|(q, k, _, _)| *q == p(proc_) && k == w)
        .map(|(_, _, v, _)| v.show(cx(p(proc_))).to_string())
        .collect()
}

/// `main() { o, v fresh; x = new <ty>; x.poly(o, v); w = o; }`, with the
/// call at `<main>4`.
fn locally_decided(main: &str, ty: &str) -> HybridAnalysis {
    let mut b = poly_lib();
    b.entry_with_fresh_o_v(main);
    b.alloc(&format!("{main}3"), main, "x", &format!("lx@{main}"), ty);
    b.vcall(&format!("{main}4"), main, "x", &["o", "v"]);
    b.assign(&format!("{main}5"), main, "w", &[], "o", &[]);
    run_hybrid(&b.finish())
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

// Control: a statically known call `Y.poly(o, o, v)` maps `par_1@Y.poly`
// onto `o` itself, so the callee's `par_1.f ⊇ par_2` lands on `o.f ⊇ v`.
// This already works, and is what the critical call must match.
#[test]
#[ignore = "red: phase 13"]
fn a_known_call_stores_through_its_actual() {
    let mut b = poly_lib();
    b.entry_with_fresh_o_v("mE");
    b.call("mE3", "mE", "Y.poly", &["o", "o", "v"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h.summaries(), "Y.poly"),
        ["par_1@Y.poly.f ⊇ par_2@Y.poly"]
    );
    assert_eq!(pt(&h, "mE", "o", &["f"]), set(&["{lv@mE}"]));
}

// The main case. `x = new Y; x.poly(o, v)` is decided locally, so
// `Y.poly`'s summary lands on the vertices: `Arg(1).f ⊇ Arg(2)`, and
// `Arg(1).f` holds `lv`. Only the reverse edge `o ⊇ Arg(1)` lets
// suffix congruence carry that to `o.f`, as `Y.poly(x, o, v)` would.
#[test]
#[ignore = "red: phase 13"]
fn a_locally_decided_call_stores_through_its_actual() {
    let mut b = poly_lib();
    b.entry_with_fresh_o_v("mF");
    b.alloc("mF3", "mF", "x", "lx@mF", "Y");
    b.vcall("mF4", "mF", "x", &["o", "v"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "mF", "o", &["f"]), set(&["{lv@mF}"]));
}

// Precision: a `Z` receiver decides `Z.poly`, which stores nothing, so the
// reverse edges must not invent a value at `o.f`.
#[test]
#[ignore = "red: phase 13"]
fn a_call_decided_to_a_non_storing_callee_stores_nothing() {
    let mut b = poly_lib();
    b.entry_with_fresh_o_v("mZ");
    b.alloc("mZ3", "mZ", "x", "lx@mZ", "Z");
    b.vcall("mZ4", "mZ", "x", &["o", "v"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "mZ", "o", &["f"]), set(&[]));
}

// A call decided by the caller, seen from inside `hc`. The callers witness
// both `Y.poly` and `Z.poly`, and only `Y.poly` stores, so through the
// reverse edge `o ⊇ Arg(1)` the local `o.f` holds `par_2@hc` under
// `par_0@hc ⇝ Y.poly`, and never under the `Z` guard. It may also hold
// `par_1@hc.f` unconditionally, since `o` is `par_1@hc`; that is sound and
// not what this test is about, so the check is membership, not equality.
#[test]
#[ignore = "red: phase 13"]
fn a_caller_decided_call_stores_through_its_actual_under_the_guard() {
    let h = caller_decided(&["Y", "Z"]);
    let of = pt_guarded(&h, "hc", "o@hc", &["f"]);
    assert!(of.contains("par_2@hc if par_0@hc ⇝ Y.poly"), "{of:?}");
    assert!(!of.iter().any(|v| v.contains("Z.poly")), "{of:?}");
}

// The same call, seen from the entry callers. Instantiating `Y.poly` puts
// `Arg(1).f ⊇ Arg(2)` in `hc` under the `Y` guard. That is an instantiated
// edge, not an `assign` row; the store rule moves it onto what `Arg(1)`
// holds, `par_1@hc`, keeping the guard, so `hc` publishes
// `par_1@hc.f ⊇ par_2@hc` under it and nothing else: `hc` has no other edge
// with a destination path, and the vertex is not published. The `Y` caller
// discharges the guard and sees `lv` at `o.f`; the `Z` caller sees nothing.
#[test]
#[ignore = "red: phase 13"]
fn a_caller_decided_call_stores_through_to_the_entry_caller() {
    let h = caller_decided(&["Y", "Z"]);
    assert_eq!(
        rendered(&h.summaries(), "hc"),
        ["par_1@hc.f ⊇ par_2@hc if par_0@hc ⇝ Y.poly"]
    );
    assert_eq!(pt(&h, "mcY", "o", &["f"]), set(&["{lv@mcY}"]));
    assert_eq!(pt(&h, "mcZ", "o", &["f"]), set(&[]));
}

// A known call whose actual is the caller's own formal:
// `hd(n, o, v) { Y.poly(n, o, v); }`. Instantiation gives `o.f ⊇ v` in
// `hd`, which is not an `assign` row; the store rule moves it onto what `o`
// holds, `par_1@hd`, so `hd` publishes `par_1@hd.f ⊇ par_2@hd` (and only
// that), and a caller of `hd` sees the store.
#[test]
#[ignore = "red: phase 13"]
fn a_known_call_through_a_formal_publishes_the_store() {
    let mut b = poly_lib();
    b.proc_("hd", &["n@hd", "o@hd", "v@hd"]);
    b.call("D1", "hd", "Y.poly", &["n@hd", "o@hd", "v@hd"]);
    b.entry_with_fresh_o_v("mD");
    b.alloc("mD3", "mD", "n", "ln@mD", "Obj");
    b.call("mD4", "mD", "hd", &["n", "o", "v"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h.summaries(), "hd"), ["par_1@hd.f ⊇ par_2@hd"]);
    assert_eq!(pt(&h, "mD", "o", &["f"]), set(&["{lv@mD}"]));
}

// =========================================================================
// Write-back through a known call's argument vertices
// =========================================================================

// `foo(p, v) { p.f = v; }` called as `foo(o, x)`. The summary
// `par_0@foo.f ⊇ par_1@foo` lands between the call's own vertices,
// `⟨mK3⟩:arg0.f ⊇ ⟨mK3⟩:arg1`, not on `o.f ⊇ x`. The reverse edge
// `o ⊇ ⟨mK3⟩:arg0` carries the store back to `o.f` by suffix congruence.
#[test]
#[ignore = "red: phase 13"]
fn a_known_call_writes_back_through_its_argument_vertex() {
    let mut b = B::default();
    b.proc_("foo", &["p@foo", "v@foo"]);
    b.assign("F1", "foo", "p@foo", &["f"], "v@foo", &[]); // p.f = v
    b.proc_("mK", &[]);
    b.prog.entry.push((p("mK"),));
    b.alloc("mK1", "mK", "o", "lo", "Obj");
    b.alloc("mK2", "mK", "x", "lx", "Obj");
    b.call("mK3", "mK", "foo", &["o", "x"]);
    let h = run_hybrid(&b.finish());

    let (arg0, arg1) = (
        AccessPath::arg(stmt("mK3"), 0),
        AccessPath::arg(stmt("mK3"), 1),
    );
    let (o, x) = (AccessPath::var("o"), AccessPath::var("x"));
    assert!(has_always_edge(&h, "mK", &arg0.field("f"), &arg1));
    assert!(has_always_edge(&h, "mK", &arg0, &o));
    assert!(has_always_edge(&h, "mK", &o, &arg0));
    assert!(has_always_edge(&h, "mK", &arg1, &x));
    assert!(!has_edge(&h, "mK", &o.field("f"), &x));

    assert_eq!(rendered(&h.summaries(), "foo"), ["par_0@foo.f ⊇ par_1@foo"]);
    assert_eq!(raw_pt(&h, "mK", &arg0.field("f")), set(&["{lx}"]));
    assert_eq!(pt(&h, "mK", "o", &["f"]), set(&["{lx}"]));
}

// Case D through the argument vertices: in `hd(n, o, v) { D1: Y.poly(n, o, v); }`
// the instance is `⟨D1⟩:arg1.f ⊇ ⟨D1⟩:arg2`. The store rule moves it onto
// what `⟨D1⟩:arg1` holds, `par_1@hd`, so `hd` still publishes the store.
#[test]
#[ignore = "red: phase 13"]
fn a_known_call_through_a_formal_publishes_the_store_from_its_argument_vertices() {
    let mut b = poly_lib();
    b.proc_("hd", &["n@hd", "o@hd", "v@hd"]);
    b.call("D1", "hd", "Y.poly", &["n@hd", "o@hd", "v@hd"]);
    b.entry_with_fresh_o_v("mD");
    b.alloc("mD3", "mD", "n", "ln@mD", "Obj");
    b.call("mD4", "mD", "hd", &["n", "o", "v"]);
    let h = run_hybrid(&b.finish());

    let (arg1, arg2) = (
        AccessPath::arg(stmt("D1"), 1),
        AccessPath::arg(stmt("D1"), 2),
    );
    assert!(has_always_edge(&h, "hd", &arg1.field("f"), &arg2));
    assert!(!has_edge(
        &h,
        "hd",
        &AccessPath::var("o@hd").field("f"),
        &AccessPath::var("v@hd")
    ));
    assert_eq!(raw_pt(&h, "hd", &arg1), set(&["par_1@hd"]));

    assert_eq!(rendered(&h.summaries(), "hd"), ["par_1@hd.f ⊇ par_2@hd"]);
    // `mD`'s own call `mD4` lands `hd`'s store on its vertices too.
    assert!(has_always_edge(
        &h,
        "mD",
        &AccessPath::arg(stmt("mD4"), 1).field("f"),
        &AccessPath::arg(stmt("mD4"), 2)
    ));
    assert_eq!(pt(&h, "mD", "o", &["f"]), set(&["{lv@mD}"]));
}

// =========================================================================
// Placeholders are vertices, never values
// =========================================================================

// The write-back edge `a_i ⊇ Arg(s, i)` makes the vertex a node `a_i`
// reads from, but the vertex is not a value: no `points` row of any program
// here may hold an `Arg` or `ArgRet` path.
#[test]
#[ignore = "red: phase 13"]
fn the_write_back_programs_hold_no_placeholder_value() {
    let known = {
        let mut b = poly_lib();
        b.entry_with_fresh_o_v("mE");
        b.call("mE3", "mE", "Y.poly", &["o", "o", "v"]);
        run_hybrid(&b.finish())
    };
    let through_formal = {
        let mut b = poly_lib();
        b.proc_("hd", &["n@hd", "o@hd", "v@hd"]);
        b.call("D1", "hd", "Y.poly", &["n@hd", "o@hd", "v@hd"]);
        b.entry_with_fresh_o_v("mD");
        b.alloc("mD3", "mD", "n", "ln@mD", "Obj");
        b.call("mD4", "mD", "hd", &["n", "o", "v"]);
        run_hybrid(&b.finish())
    };
    common::assert_no_placeholder_values([
        ("known call", known),
        ("known call through a formal", through_formal),
        ("locally decided Y", locally_decided("mF", "Y")),
        ("locally decided Z", locally_decided("mZ", "Z")),
        ("caller decided Y, Z", caller_decided(&["Y", "Z"])),
        ("caller decided Y", caller_decided(&["Y"])),
    ]);
}

// `x = new Y; x.poly(o, v); w = o;` in an entry. `o` and `w` hold only the
// allocation `lo`: the actual flows into the slot, and the slot back into
// the actual, but the slot is never a value of either. The store still
// reaches `o.f` and `w.f` through the slot as a node, and the slot keeps its
// own rows as a key.
#[test]
#[ignore = "red: phase 13"]
fn a_locally_decided_actual_holds_only_allocations() {
    let h = locally_decided("mW", "Y");
    let o = AccessPath::var("o");
    let w = AccessPath::var("w");
    assert_eq!(raw_pt(&h, "mW", &o), set(&["{lo@mW}"]));
    assert_eq!(raw_pt(&h, "mW", &w), set(&["{lo@mW}"]));
    assert_eq!(
        raw_pt(
            &h,
            "mW",
            &AccessPath::with_accessors(o.base, fields(&["f"]))
        ),
        set(&["{lv@mW}"])
    );
    assert_eq!(
        raw_pt(
            &h,
            "mW",
            &AccessPath::with_accessors(w.base, fields(&["f"]))
        ),
        set(&["{lv@mW}"])
    );

    let slot = AccessPath::arg(stmt("mW4"), 1);
    assert_eq!(raw_pt(&h, "mW", &slot), set(&["{lo@mW}"]));
    assert_eq!(
        raw_pt(
            &h,
            "mW",
            &AccessPath::with_accessors(slot.base, fields(&["f"]))
        ),
        set(&["{lv@mW}"])
    );
}

// The caller-decided call, inside `hc`. `o` holds `par_1@hc`, a published
// root, and no placeholder. The write-back still works through the slot as
// a node: `o.f` holds `par_2@hc` under the `Y` guard.
#[test]
#[ignore = "red: phase 13"]
fn a_caller_decided_actual_holds_its_formal_and_no_placeholder() {
    let h = caller_decided(&["Y", "Z"]);
    let o = AccessPath::var("o@hc");
    assert_eq!(raw_pt(&h, "hc", &o), set(&["par_1@hc"]));

    let of = raw_pt(
        &h,
        "hc",
        &AccessPath::with_accessors(o.base, fields(&["f"])),
    );
    assert!(!of.iter().any(|v| v.contains('⟨')), "{of:?}");
    let of = pt_guarded(&h, "hc", "o@hc", &["f"]);
    assert!(of.contains("par_2@hc if par_0@hc ⇝ Y.poly"), "{of:?}");
}
