//! ctadl's address model in S's rules,
//! step 2: what the analysis must derive from offsets `.[k]`, `.deref` and
//! `.#value`. Step 1 (tests/offsets.rs) covers the path type alone.
//!
//! The design under test:
//!
//! - Destination-side congruence and the read through the global frame match
//!   with `match_prefix_split`: a source `x.[8]` matches a key `x.[12].f`
//!   with the adjustment `[4]`, and a key `x.#value` with none. An offset
//!   never matches a field.
//! - The store rule and source-side congruence keep exact prefixes. That rests
//!   on the invariant that an address is never a destination, so every value
//!   at `x.[k]` is one of `x`'s values extended by `[k]`. The "address-key
//!   risk" section probes it.
//! - No `edge` or `points` row has a void path, and `Program::validate`
//!   rejects a void `assign` path on either side, as T's verifier does
//!   (ctadl-ir/src/cir/verify.rs:80-87,286-292; tests.rs:395).
//! - A store whose rest is exactly `#value` is not shared with aliases
//!   (T's S8, docs/ir.md:155-163; index_engine/mod.rs:1813-1814).
//! - The default path set is in normal form, closed under `#value`, and has
//!   an optional `deref` closure (T's `compute_paths`/`with_value_paths`,
//!   index_engine/mod.rs:1331-1410).
//!
//! T's citations are to /Users/dbueno/proj/ctadl-work/index-simplify.

mod common;

use std::collections::BTreeSet;

use common::B;
use ctadl_index_simple::access_path::{AccessPath, PtVal, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, run_hybrid, run_hybrid_with_paths};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{cx, names, stmt};
use ctadl_index_simple::path_set::PathSet;
use ctadl_ir::cir::{Offset, PathSegment};

// =========================================================================
// Builders: syntax only
// =========================================================================

/// Parses `.f.[8].deref.#value` into accessors, exactly as written (not
/// normalized). The empty string is the empty path.
fn acc(s: &str) -> Vec<PathSegment> {
    s.split('.')
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            if let Some(k) = seg.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                PathSegment::Offset(Offset(k.parse().expect("offset")))
            } else if seg == "deref" {
                PathSegment::Deref
            } else if seg == "#value" {
                PathSegment::Value
            } else {
                PathSegment::Field(seg.into())
            }
        })
        .collect()
}

fn path(s: &str) -> Path {
    Path::from_accesses(acc(s))
}

/// `y<d> = x<s>` in `owner`, the paths in [`acc`]'s syntax.
fn asg(b: &mut B, st: &str, owner: &str, y: impl IntoRoot, d: &str, x: impl IntoRoot, s: &str) {
    b.assign_path(st, owner, y, path(d), x, path(s));
}

/// `$pcode.ram`, a pcode-style memory global.
fn ram() -> Root {
    global("pcode", "ram")
}

fn proc_(x: &str) -> Proc {
    ctadl_index_simple::names::proc_(x)
}

/// `p`'s published summary, one rendered constraint a line, sorted.
fn rendered(h: &HybridAnalysis, p: &str) -> Vec<String> {
    let mut out: Vec<String> = h
        .summaries()
        .get(&proc_(p))
        .map(|s| s.iter().map(|c| c.show(cx(proc_(p))).to_string()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// `pt(var<s>)` in `p`, rendered.
fn pt(h: &HybridAnalysis, p: &str, var: &str, s: &str) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(AccessPath::var(var).base, path(s));
    h.points_to_path(&proc_(p), &w)
        .iter()
        .map(|v| v.show(cx(proc_(p))).to_string())
        .collect()
}

/// Every value of `var<s>` in `p`'s `points`, rendered, including symbolic
/// paths [`pt`] hides because their root is not in `p`'s vocabulary.
fn pt_all(h: &HybridAnalysis, p: &str, var: &str, s: &str) -> BTreeSet<String> {
    let w = AccessPath::with_accessors(AccessPath::var(var).base, path(s));
    h.points()
        .iter()
        .filter(|(q, k, _, _)| *q == proc_(p) && *k == w)
        .map(|(_, _, v, _)| v.show(cx(proc_(p))).to_string())
        .collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Every row of `edge`, `points`, `arg_points`, `pub_edge` and
/// `pub_points` that mentions a void path, rendered.
fn void_rows(h: &HybridAnalysis) -> Vec<String> {
    let void_val = |v: &PtVal| matches!(v, PtVal::Path(w) if w.is_void());
    let mut out = Vec::new();
    for (p, a, b, _) in h.edge().iter().chain(h.pub_edge().iter()) {
        if a.is_void() || b.is_void() {
            let (n, c) = (names().function_name(*p), cx(*p));
            out.push(format!("{n}: {} ⊇ {}", a.show(c), b.show(c)));
        }
    }
    for (p, k, v, _) in h
        .points()
        .iter()
        .chain(h.arg_points().iter())
        .chain(h.pub_points().iter())
    {
        if k.is_void() || void_val(v) {
            let (n, c) = (names().function_name(*p), cx(*p));
            out.push(format!("{n}: {} ∋ {}", k.show(c), v.show(c)));
        }
    }
    out
}

/// Every published row whose key (the `⊇` side) is an address.
fn address_keyed_pub_rows(h: &HybridAnalysis) -> Vec<String> {
    let mut out = Vec::new();
    for (p, a, b, _) in h.pub_edge() {
        if a.is_address() {
            let (n, c) = (names().function_name(*p), cx(*p));
            out.push(format!("{n}: {} ⊇ {}", a.show(c), b.show(c)));
        }
    }
    for (p, a, v, _) in h.pub_points() {
        if a.is_address() {
            let (n, c) = (names().function_name(*p), cx(*p));
            out.push(format!("{n}: {} ∋ {}", a.show(c), v.show(c)));
        }
    }
    out
}

// =========================================================================
// Rebasing through a copy: destination-side congruence with an adjustment
// =========================================================================

// `pointer_arithmetic_rebases`. Source-side congruence, exact: `q` holds
// `par_0.[8]`, and the used `q.[4].deref` extends it to `par_0.[8].[4].deref`,
// whose normal form is `par_0.[12].deref`. Only the path set can stop it:
// `default_for` must admit `[12].deref`, the normal form of the
// concatenation of the program's `[8]` and `[4].deref`.
#[test]
#[ignore = "red: phase 13"]
fn pointer_arithmetic_rebases() {
    let mut b = B::default();
    b.proc_("f", &["p"]);
    asg(&mut b, "F1", "f", "q", "", "p", ".[8]"); // q = p.[8]
    asg(&mut b, "F2", "f", "r", "", "q", ".[4].deref"); // r = q.[4].deref
    b.ret("f", "r");
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), ["ret@f ⊇ par_0@f.[12].deref"]);
}

// The concrete version: nothing symbolic, so only destination-side
// congruence can carry `lv` from `x.[12].f` to `y.[4].f`, and `x.[8]` is not
// a syntactic prefix of `x.[12].f`.
//
// ```text
// x = new X; v = new V; x.[12].f = v; y = x.[8]; z = y.[4].f;   // z ∋ lv
// ```
#[test]
#[ignore = "red: phase 13"]
fn a_concrete_value_rebases_through_an_address_copy() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "x", "lx", "X");
    b.alloc("M2", "m", "v", "lv", "V");
    asg(&mut b, "M3", "m", "x", ".[12].f", "v", ""); // x.[12].f = v
    asg(&mut b, "M4", "m", "y", "", "x", ".[8]"); // y = x.[8]
    asg(&mut b, "M5", "m", "z", "", "y", ".[4].f"); // z = y.[4].f
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "y", ".[4].f"), set(&["{lv}"]));
    assert_eq!(pt(&h, "m", "z", ""), set(&["{lv}"]));
}

// The adjusted key is an ordinary key afterwards: an exact copy of `y.[4]`
// reads it on.
#[test]
#[ignore = "red: phase 13"]
fn an_adjusted_key_feeds_an_exact_copy() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "v", "lv", "V");
    asg(&mut b, "M2", "m", "x", ".[12].f", "v", ""); // x.[12].f = v
    asg(&mut b, "M3", "m", "y", "", "x", ".[8]"); // y = x.[8]
    asg(&mut b, "M4", "m", "w", "", "y", ".[4]"); // w = y.[4]
    asg(&mut b, "M5", "m", "z", "", "w", ".f"); // z = w.f
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "z", ""), set(&["{lv}"]));
}

// =========================================================================
// No adjustment against a field (T's S6 deviation, index_engine/mod.rs:1527-1528)
// =========================================================================

// `x.[8]` does not match `x.f`: S6 would give `y.[-8].f`, T rebases an
// offset only against an offset or `#value`. Nothing reaches `y`.
#[test]
#[ignore = "red: phase 13"]
fn an_offset_source_does_not_match_a_field_key() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "v", "lv", "V");
    asg(&mut b, "M2", "m", "x", ".f", "v", ""); // x.f = v
    asg(&mut b, "M3", "m", "y", "", "x", ".[8]"); // y = x.[8]
    asg(&mut b, "M4", "m", "z", "", "y", ".[-8].f"); // z = y.[-8].f
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "z", ""), set(&[]));
    let at_y: Vec<_> = h
        .points()
        .iter()
        .filter(|(p, k, _, _)| *p == proc_("m") && k.base == AccessPath::var("y").base)
        .map(|(_, k, v, _)| format!("{} ∋ {}", k.show(cx(proc_("m"))), v.show(cx(proc_("m")))))
        .collect();
    assert!(at_y.is_empty(), "{at_y:?}");
}

// `[0]` vanishes, so `x.[0].f` is `x.f` and `y = x.[0]` is the copy `y = x`:
// exact matching, no adjustment involved.
#[test]
#[ignore = "red: phase 13"]
fn a_zero_offset_is_the_base_itself() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "v", "lv", "V");
    asg(&mut b, "M2", "m", "x", ".[0].f", "v", ""); // x.[0].f = v
    asg(&mut b, "M3", "m", "y", "", "x", ".[0]"); // y = x.[0]
    asg(&mut b, "M4", "m", "z", "", "y", ".f"); // z = y.f
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "z", ""), set(&["{lv}"]));
}

// =========================================================================
// Negative and adding offsets
// =========================================================================

// A negative source offset: `x.[4].deref` matches `x.[-8]` with `[12]`.
#[test]
#[ignore = "red: phase 13"]
fn a_negative_source_offset_adjusts_upward() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "v", "lv", "V");
    asg(&mut b, "M2", "m", "x", ".[4].deref", "v", ""); // x.[4].deref = v
    asg(&mut b, "M3", "m", "y", "", "x", ".[-8]"); // y = x.[-8]
    asg(&mut b, "M4", "m", "z", "", "y", ".[12].deref"); // z = y.[12].deref
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "y", ".[12].deref"), set(&["{lv}"]));
    assert_eq!(pt(&h, "m", "z", ""), set(&["{lv}"]));
}

// A negative adjustment: `x.[4].deref` matches `x.[12]` with `[-8]`.
#[test]
#[ignore = "red: phase 13"]
fn a_negative_adjustment() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "v", "lv", "V");
    asg(&mut b, "M2", "m", "x", ".[4].deref", "v", ""); // x.[4].deref = v
    asg(&mut b, "M3", "m", "y", "", "x", ".[12]"); // y = x.[12]
    asg(&mut b, "M4", "m", "z", "", "y", ".[-8].deref"); // z = y.[-8].deref
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "z", ""), set(&["{lv}"]));
}

// Offsets that cancel: `par_0.[8]` extended by `[-8].deref` is
// `par_0.deref`.
#[test]
#[ignore = "red: phase 13"]
fn offsets_that_cancel_leave_the_base() {
    let mut b = B::default();
    b.proc_("f", &["p"]);
    asg(&mut b, "F1", "f", "q", "", "p", ".[8]"); // q = p.[8]
    asg(&mut b, "F2", "f", "r", "", "q", ".[-8].deref"); // r = q.[-8].deref
    b.ret("f", "r");
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), ["ret@f ⊇ par_0@f.deref"]);
}

// The extension starts with an offset that merges with the one the value
// ends in: `s` holds the address `par_0.[4].[-12]`, i.e. `par_0.[-8]`, and
// `s.[16].f` is `par_0.[-8].[16].f`, i.e. `par_0.[8].f`. Two chained
// address copies.
fn chained_address_copies() -> Program {
    let mut b = B::default();
    b.proc_("f", &["p"]);
    asg(&mut b, "F1", "f", "q", "", "p", ".[4]"); // q = p.[4]
    asg(&mut b, "F2", "f", "s", "", "q", ".[-12]"); // s = q.[-12]
    asg(&mut b, "F3", "f", "r", "", "s", ".[16].f"); // r = s.[16].f
    b.ret("f", "r");
    b.finish()
}

// With a path set that admits the intermediate `[-8]` and the result
// `[8].f`, the junction merges and the flow is derived.
#[test]
#[ignore = "red: phase 13"]
fn an_extension_merges_with_the_value_s_trailing_offset() {
    let paths = PathSet::from_suffixes([path(".[-8]"), path(".[8].f")]);
    let h = run_hybrid_with_paths(&chained_address_copies(), paths);
    assert_eq!(rendered(&h, "f"), ["ret@f ⊇ par_0@f.[8].f"]);
}

// Under the default set the flow is dropped: `[8].f` is `[4]·[-12]·[16].f`,
// two levels of concatenation, and the default is one. T drops it the same
// way: its membership check is exact, the `admissible paths` row of its
// approximations register (ctadl-work/index-simplify/docs/limitations.md:70,
// "loses").
#[test]
#[ignore = "red: phase 13"]
fn the_default_set_drops_a_two_level_offset_merge() {
    let h = run_hybrid(&chained_address_copies());
    assert_eq!(rendered(&h, "f"), Vec::<String>::new());
}

// =========================================================================
// `#value`
// =========================================================================

// `value_is_terminal_and_absorbs_offsets`, with T's lowering of
// `y = value(x)`: the store `y.#value = x` (cir/mod.rs:200, docs/ir.md:165).
// `z = y.[4]` matches the key `y.#value` with no adjustment (`[4].#value =
// #value`), so `z.#value ∋ par_0`; `z` itself holds nothing.
#[test]
#[ignore = "red: phase 13"]
fn value_is_terminal_and_absorbs_offsets() {
    let mut b = B::default();
    b.proc_("f", &["x"]);
    asg(&mut b, "F1", "f", "y", ".#value", "x", ""); // y = value(x)
    asg(&mut b, "F2", "f", "z", "", "y", ".[4]"); // z = y.[4]
    asg(&mut b, "F3", "f", "w", "", "z", ".f"); // w = z.f
    b.ret("f", "z");
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "f", "z", ".#value"), set(&["par_0@f"]));
    assert_eq!(pt(&h, "f", "z", ""), set(&[]));
    assert_eq!(pt(&h, "f", "w", ""), set(&[]));
    assert_eq!(rendered(&h, "f"), ["ret@f.#value ⊇ par_0@f"]);
    assert_eq!(void_rows(&h), Vec::<String>::new());
}

// The brief's spelling, `y = x.#value` (a `#value` source): source-side
// congruence gives `z ∋ par_0.#value.[4]`, which is `par_0.#value`, and
// `y.#value.f` / `par_0.#value.f` are never built.
#[test]
#[ignore = "red: phase 13"]
fn a_value_source_absorbs_a_later_offset() {
    let mut b = B::default();
    b.proc_("f", &["x"]);
    asg(&mut b, "F1", "f", "y", "", "x", ".#value"); // y = x.#value
    asg(&mut b, "F2", "f", "z", "", "y", ".[4]"); // z = y.[4]
    asg(&mut b, "F3", "f", "w", "", "y", ".f"); // w = y.f
    b.ret("f", "z");
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "f", "z", ""), set(&["par_0@f.#value"]));
    assert_eq!(pt(&h, "f", "w", ""), set(&[]));
    assert_eq!(rendered(&h, "f"), ["ret@f ⊇ par_0@f.#value"]);
    assert_eq!(void_rows(&h), Vec::<String>::new());
}

// A `#value` key absorbs an offset source, concretely: `x.#value ∋ la` and
// `y = x.[8]` give `y.#value ∋ la`, and nothing at `y`.
#[test]
#[ignore = "red: phase 13"]
fn a_value_key_absorbs_an_offset_source() {
    let mut b = B::default();
    b.proc_("m", &[]);
    b.alloc("M1", "m", "a", "la", "A");
    asg(&mut b, "M2", "m", "x", ".#value", "a", ""); // x = value(a)
    asg(&mut b, "M3", "m", "y", "", "x", ".[8]"); // y = x.[8]
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "m", "y", ".#value"), set(&["{la}"]));
    assert_eq!(pt(&h, "m", "y", ""), set(&[]));
}

// Every way a rule could build a void path, in one procedure. None may land
// in a row:
// - destination side through a `#value` destination: `y.#value = x.[8]` and
//   `x.[12].f ∋ la` would give `y.#value.[4].f`;
// - destination side, exact: `t.#value = a` and `a.deref ∋ la` would give
//   `t.#value.deref`;
// - source side: `u = p.#value` and the used `u.f` would give `par_0.#value.f`;
// - the store rule: `s` holds `par_0.#value` and `s.g = a` would give
//   `par_0.#value.g`.
#[test]
#[ignore = "red: phase 13"]
fn no_row_has_a_void_path() {
    let mut b = B::default();
    b.proc_("f", &["p"]);
    b.alloc("F1", "f", "a", "la", "A");
    asg(&mut b, "F2", "f", "x", ".[12].f", "a", ""); // x.[12].f = a
    asg(&mut b, "F3", "f", "y", ".#value", "x", ".[8]"); // y = value(x.[8])
    asg(&mut b, "F4", "f", "a", ".deref", "a", ""); // a.deref = a
    asg(&mut b, "F5", "f", "t", ".#value", "a", ""); // t = value(a)
    asg(&mut b, "F6", "f", "u", "", "p", ".#value"); // u = p.#value
    asg(&mut b, "F7", "f", "w", "", "u", ".f"); // w = u.f
    asg(&mut b, "F8", "f", "s", "", "p", ".#value"); // s = p.#value
    asg(&mut b, "F9", "f", "s", ".g", "a", ""); // s.g = a
    asg(&mut b, "F10", "f", "e", "", "t", ".deref"); // e = t.deref
    b.ret("f", "y");
    let h = run_hybrid(&b.finish());
    assert_eq!(void_rows(&h), Vec::<String>::new());
    assert_eq!(pt(&h, "f", "e", ""), set(&[]));
}

// T's verifier rejects a void access path as any operand, destination or
// source (ctadl-ir/src/cir/verify.rs:80-87 `VoidPath`, :286-292; test
// tests.rs:395 `verify_rejects_void_operands`). S mirrors it in
// `Program::validate`: the error names the statement and says "void".
#[test]
fn validate_rejects_a_void_assign_path() {
    for (d, s) in [
        (".#value.f", ""),
        (".#value.deref", ""),
        ("", ".#value.f"),
        (".g", ".f.#value.deref"),
    ] {
        let mut prog = Program::default();
        prog.procedure = vec![(proc_("q"),)];
        prog.in_proc = vec![(stmt("A1"), proc_("q"), 0)];
        prog.push_assign(stmt("A1"), "p", path(d), "e", path(s));
        let err = prog.validate().expect_err(&format!("p{d} = e{s}"));
        assert!(err.contains("void"), "{err}");
        assert!(err.contains("A1"), "{err}");
    }
}

#[test]
#[should_panic(expected = "void")]
fn the_test_builder_rejects_a_void_assign_path() {
    let mut b = B::default();
    b.proc_("q", &["e"]);
    asg(&mut b, "A1", "q", "p", ".#value.f", "e", "");
}

#[test]
#[ignore = "red: phase 13"]
#[should_panic(expected = "void")]
fn the_analysis_rejects_a_void_assign_path() {
    let mut prog = Program::default();
    prog.procedure = vec![(proc_("q"),)];
    prog.in_proc = vec![(stmt("A1"), proc_("q"), 0)];
    prog.push_assign(stmt("A1"), "p", path(""), "e", path(".#value.deref"));
    HybridAnalysis::for_program(&prog);
}

// A `#value` that is not followed by a field or `deref` is fine.
#[test]
fn validate_accepts_value_paths_that_are_not_void() {
    let mut prog = Program::default();
    prog.push_assign(stmt("A1"), "p", path(".f.#value"), "e", path(".#value.[4]"));
    prog.push_assign(
        stmt("A2"),
        "p",
        path(".deref.#value"),
        "e",
        path(".[8].#value"),
    );
    assert_eq!(prog.validate(), Ok(()));
}

// =========================================================================
// A store at `#value` is not shared with aliases
// =========================================================================

// T's S8 (docs/ir.md:155-163): "The empty suffix and the suffix `#value` move
// forward only: a variable's own value is not shared with its aliases". The
// implementation skips a store whose path relative to the alias is exactly
// `#value` (index_engine/mod.rs:1813-1814, `!p1.is_value()`; `Path::is_value`
// is "exactly `#value`", facts.rs:486). T publishes nothing at `p.#value`
// here by any other rule either: no locals key of `p` is ever `#value`
// (destination-side congruence moves `t = p` facts from `p` to `t` only),
// and `isout` refuses `p.#value` for a `shared_fields` formal anyway
// (facts.rs:1986).
#[test]
#[ignore = "red: phase 13"]
fn a_store_at_value_is_not_shared_with_an_alias() {
    let mut b = B::default();
    b.proc_("f", &["p", "v"]);
    asg(&mut b, "F1", "f", "t", "", "p", ""); // t = p
    asg(&mut b, "F2", "f", "t", ".#value", "v", ""); // t.#value = v
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), Vec::<String>::new());
}

// The same through a field that holds the alias: `y.f ∋ par_0`, and the
// store's rest past `y.f` is exactly `#value`.
#[test]
#[ignore = "red: phase 13"]
fn a_store_at_value_below_a_field_alias_is_not_shared() {
    let mut b = B::default();
    b.proc_("f", &["p", "v"]);
    asg(&mut b, "F1", "f", "y", ".f", "p", ""); // y.f = p
    asg(&mut b, "F2", "f", "y", ".f.#value", "v", ""); // y.f.#value = v
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), Vec::<String>::new());
}

// But "a value held in memory (`p.f.#value`, `p.deref.#value`) is [shared],
// like the cell that holds it" (docs/ir.md:161-163): the rest is `.f.#value`,
// not `#value`, so the store reaches the formal. Note this is narrower than
// "skip every destination ending in `#value`".
#[test]
#[ignore = "red: phase 13"]
fn a_store_at_a_value_held_in_memory_is_shared() {
    let mut b = B::default();
    b.proc_("f", &["p", "v"]);
    asg(&mut b, "F1", "f", "t", "", "p", ""); // t = p
    asg(&mut b, "F2", "f", "t", ".f.#value", "v", ""); // t.f.#value = v
    asg(&mut b, "F3", "f", "t", ".deref.#value", "v", ""); // t.deref.#value = v
    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h, "f"),
        [
            "par_0@f.deref.#value ⊇ par_1@f",
            "par_0@f.f.#value ⊇ par_1@f"
        ]
    );
}

// =========================================================================
// The read through the global frame, with an offset
// =========================================================================

/// `init() { a = new A; b = new B; $ram.[100].deref = a; $ram.[108].deref =
/// b; }`, pcode's memory model: one global, a global variable at
/// `$ram.[A].deref` (ctadl-pcode/src/lib.rs:13-16).
fn ram_init(b: &mut B) {
    b.proc_("init", &[]);
    b.alloc("I1", "init", "a", "la", "A");
    b.alloc("I2", "init", "b", "lb", "B");
    asg(b, "I3", "init", ram(), ".[100].deref", "a", ""); // $ram.[100].deref = a
    asg(b, "I4", "init", ram(), ".[108].deref", "b", ""); // $ram.[108].deref = b
}

// The exact read is already there: `x = $ram.[100]; y = x.deref`.
#[test]
#[ignore = "red: phase 13"]
fn a_frame_read_at_the_exact_address() {
    let mut b = B::default();
    ram_init(&mut b);
    b.proc_("use", &[]);
    asg(&mut b, "U1", "use", "x", "", ram(), ".[100]"); // x = $ram.[100]
    asg(&mut b, "U2", "use", "y", "", "x", ".deref"); // y = x.deref
    let h = run_hybrid(&b.finish());
    assert_eq!(
        pt(&h, "use", "y", ""),
        set(&["$pcode.ram.[100].deref", "{la}"])
    );
}

// `x = $ram.[100]` sees the frame's `$ram.[108].deref ∋ lb` at `x.[8].deref`;
// `z = $ram.[96]` sees `$ram.[100].deref ∋ la` at `z.[4].deref`. Neither
// sees the other cell.
#[test]
#[ignore = "red: phase 13"]
fn a_frame_read_adjusts_an_offset() {
    let mut b = B::default();
    ram_init(&mut b);
    b.proc_("use", &[]);
    asg(&mut b, "U1", "use", "x", "", ram(), ".[100]"); // x = $ram.[100]
    asg(&mut b, "U2", "use", "y1", "", "x", ".deref"); // y1 = x.deref
    asg(&mut b, "U3", "use", "y2", "", "x", ".[8].deref"); // y2 = x.[8].deref
    asg(&mut b, "U4", "use", "z", "", ram(), ".[96]"); // z = $ram.[96]
    asg(&mut b, "U5", "use", "y3", "", "z", ".[4].deref"); // y3 = z.[4].deref
    asg(&mut b, "U6", "use", "y4", "", "z", ".[12].deref"); // y4 = z.[12].deref
    let h = run_hybrid(&b.finish());
    // Each also holds the global path itself, a symbolic value (`x ∋
    // $ram.[100]` by closure, extended by source-side congruence).
    let a = "$pcode.ram.[100].deref";
    let b8 = "$pcode.ram.[108].deref";
    assert_eq!(pt(&h, "use", "y1", ""), set(&[a, "{la}"]));
    assert_eq!(pt(&h, "use", "y2", ""), set(&[b8, "{lb}"]));
    assert_eq!(pt(&h, "use", "y3", ""), set(&[a, "{la}"]));
    assert_eq!(pt(&h, "use", "y4", ""), set(&[b8, "{lb}"]));
}

// A frame key `$ram.#value` absorbs an offset read, as a local key does.
#[test]
#[ignore = "red: phase 13"]
fn a_frame_value_key_absorbs_an_offset_read() {
    let mut b = B::default();
    b.proc_("init", &[]);
    b.alloc("I1", "init", "a", "la", "A");
    asg(&mut b, "I2", "init", ram(), ".#value", "a", ""); // $ram = value(a)
    b.proc_("use", &[]);
    asg(&mut b, "U1", "use", "x", "", ram(), ".[100]"); // x = $ram.[100]
    let h = run_hybrid(&b.finish());
    // `x.#value` is then a used path, so source-side congruence also gives
    // the symbolic `$ram.[100].#value`, i.e. `$ram.#value`.
    assert_eq!(
        pt(&h, "use", "x", ".#value"),
        set(&["$pcode.ram.#value", "{la}"])
    );
    assert_eq!(pt(&h, "use", "x", ""), set(&["$pcode.ram.[100]"]));
}

// pcode's stack frame, `__stack_top.[k].deref` (pcode/lib.rs:1915-1932): a
// local read through a stack pointer computed at another offset.
#[test]
#[ignore = "red: phase 13"]
fn a_stack_slot_read_through_an_adjusted_stack_pointer() {
    let mut b = B::default();
    b.proc_("f", &[]);
    b.alloc("F1", "f", "a", "la", "A");
    asg(&mut b, "F2", "f", "__stack_top", ".[-16].deref", "a", ""); // stack[-16] = a
    asg(&mut b, "F3", "f", "sp", "", "__stack_top", ".[-32]"); // sp = __stack_top - 32
    asg(&mut b, "F4", "f", "y", "", "sp", ".[16].deref"); // y = *(sp + 16)
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "f", "y", ""), set(&["{la}"]));
}

// =========================================================================
// The store invariant: the store rule keeps exact prefixes
// =========================================================================

// `z ∋ par_0`, so `y ∋ par_0.[4]` by exact source-side congruence, and the
// store rule with the split `y · [8].deref` gives `par_0.[4].[8].deref`, i.e.
// `par_0.[12].deref`. Exact prefixes suffice because every value of `y`
// already carries its offset. Fails today only because `default_for` does
// not normalize the concatenation `[4]·[8].deref` into `[12].deref`.
#[test]
#[ignore = "red: phase 13"]
fn a_store_through_an_address_copy_lands_at_the_summed_offset() {
    let mut b = B::default();
    b.proc_("f", &["p", "v"]);
    asg(&mut b, "F1", "f", "z", "", "p", ""); // z = p
    asg(&mut b, "F2", "f", "y", "", "z", ".[4]"); // y = z.[4]
    asg(&mut b, "F3", "f", "y", ".[8].deref", "v", ""); // y.[8].deref = v
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), ["par_0@f.[12].deref ⊇ par_1@f"]);
}

// =========================================================================
// The address-key risk
//
// The exact store rule and source-side congruence are complete only while
// every value at an address key `x.[k]` is `w.[k]` for a value `w` of `x`.
// That holds for keys built by the rules, since an `assign` destination is
// never an address. It does NOT hold for two kinds of derived edge whose
// destination is an address:
//
// - a callee summary row keyed at an address, `ret@g.[8] ⊇ par_0@g.[8]`,
//   which destination-side congruence publishes from a used `r.[8]` and
//   which instantiates as the edge `⟨s⟩:ret.[8] ⊇ ⟨s⟩:arg_0.[8]`;
// - a frame edge `$g.[8] ⊇ $h.[8]`, pooled from `$g.[8] ∋ $h.[8]`.
//
// The store rule treats each as a store and moves it onto every symbolic
// value of the base, so `$h1.[8] ⊇ $h2.[8]` or `par_0.[8] ⊇ par_1.[8]`
// appears though nothing was stored. After that, `x.[8]` holds values that
// are not `x`'s values extended by `[8]`, and exact and adjusted matching
// disagree: `x.[8].deref` and `x.[4]`-then-`.[4].deref` name one cell but
// read different sets. T derives none of these rows: its summary keys come
// from `locals` keys, which are never addresses, and its alias rule moves
// only program stores (`prog_store`, index_engine/mod.rs:1815-1818).
// =========================================================================

/// `g(b) { r = b; q = r.[8]; return r; }`: `q = r.[8]` makes `r.[8]` a used
/// path, so `r.[8] ∋ par_0.[8]` and, through `ret ⊇ r`, `ret.[8] ∋
/// par_0.[8]`.
fn addr_callee(b: &mut B) {
    b.proc_("g", &["b"]);
    asg(b, "G1", "g", "r", "", "b", ""); // r = b
    asg(b, "G2", "g", "q", "", "r", ".[8]"); // q = r.[8]
    b.ret("g", "r");
}

/// `m(a, c) { t = a; t = c; res = g(t); }`: the result may be either
/// formal. Nothing is stored.
fn addr_two_aliases(b: &mut B) {
    b.proc_("m", &["a", "c"]);
    asg(b, "M1", "m", "t", "", "a", ""); // t = a
    asg(b, "M2", "m", "t", "", "c", ""); // t = c
    b.call_ret("M3", "m", "res", "g", &["t"]);
}

// T's summary of `g` is `return <- b` alone (value_flow.tnt-style
// expectations; no locals key of `r` is an address). `ret@g.[8] ⊇
// par_0@g.[8]` adds nothing a caller could not rebuild from `ret ⊇ par_0`
// by exact source-side congruence, and publishing it is what lets an
// address become an edge destination in the caller.
#[test]
#[ignore = "red: phase 13"]
fn a_callee_publishes_no_address_keyed_row() {
    let mut b = B::default();
    addr_callee(&mut b);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "g"), ["ret@g ⊇ par_0@g"]);
    assert_eq!(address_keyed_pub_rows(&h), Vec::<String>::new());
}

// The instantiated address edge must not act as a store: `m` stores
// nothing, so it publishes nothing (T: no summary, no `prog_store`).
// Today: `par_0@m.[8] ⊇ par_1@m.[8]` and `par_1@m.[8] ⊇ par_0@m.[8]`.
#[test]
#[ignore = "red: phase 13"]
fn an_instantiated_address_edge_is_not_a_store() {
    let mut b = B::default();
    addr_callee(&mut b);
    addr_two_aliases(&mut b);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "m"), Vec::<String>::new());
    assert_eq!(address_keyed_pub_rows(&h), Vec::<String>::new());
}

// The consequence one caller up: two spellings of the cell `x.[8].deref`
// must read the same set, and the set T derives, `{par_0.[8].deref}`. With
// `m`'s spurious row instantiated, `x.[8]` holds `par_1@main.[8]`, which
// the exact read `x.[8].deref` sees and the read through `x.[4]` (exact
// prefix `x`) does not; an adjusted source side would see it from both.
#[test]
#[ignore = "red: phase 13"]
fn two_spellings_of_one_cell_read_the_same_set() {
    let mut b = B::default();
    addr_callee(&mut b);
    addr_two_aliases(&mut b);
    b.proc_("main", &["x", "y"]);
    b.call("N1", "main", "m", &["x", "y"]);
    asg(&mut b, "N2", "main", "z1", "", "x", ".[8].deref"); // z1 = x.[8].deref
    asg(&mut b, "N3", "main", "u", "", "x", ".[4]"); // u = x.[4]
    asg(&mut b, "N4", "main", "z2", "", "u", ".[4].deref"); // z2 = u.[4].deref
    let h = run_hybrid(&b.finish());
    let z1 = pt(&h, "main", "z1", "");
    let z2 = pt(&h, "main", "z2", "");
    assert_eq!(z1, z2, "one cell, two spellings");
    assert_eq!(z1, set(&["par_0@main.[8].deref"]));
}

// The frame form of the same risk. `p` makes `$g` hold `$h1` or `$h2`, and
// `$h2` hold `$k`, and uses `$g.[8]`, so the frame gets the edges
// `$g.[8] ⊇ $h1.[8]` and `$g.[8] ⊇ $h2.[8]`; as stores they merge `$h1.[8]`,
// `$h2.[8]` and `$k.[8]`. T: `x = $h1.[8]` reads `$h1.[8]` alone (G2: the
// global's own path, `global_mention`, index_engine/mod.rs:1516-1518; frame
// edges come only from `locals` keys, which are never addresses).
#[test]
#[ignore = "red: phase 13"]
fn a_frame_address_edge_is_not_a_store() {
    let mut b = B::default();
    let (g, h1, h2, k) = (
        global("C", "g"),
        global("C", "h1"),
        global("C", "h2"),
        global("C", "k"),
    );
    b.proc_("p", &[]);
    asg(&mut b, "P1", "p", g, "", h1, ""); // $g = $h1
    asg(&mut b, "P2", "p", g, "", h2, ""); // $g = $h2
    asg(&mut b, "P3", "p", "q", "", g, ".[8]"); // q = $g.[8]
    asg(&mut b, "P4", "p", h2, "", k, ""); // $h2 = $k
    b.proc_("r", &[]);
    asg(&mut b, "R1", "r", "x", "", h1, ".[8]"); // x = $h1.[8]
    let h = run_hybrid(&b.finish());
    assert_eq!(pt_all(&h, "r", "x", ""), set(&["$C.h1.[8]"]));
    let frame_addr_edges: Vec<_> = h
        .edge()
        .iter()
        .filter(|(p, a, _, _)| *p == GLOBAL_FRAME && a.is_address())
        .map(|(_, a, s, _)| {
            format!(
                "{} ⊇ {}",
                a.show(cx(GLOBAL_FRAME)),
                s.show(cx(GLOBAL_FRAME))
            )
        })
        .collect();
    assert!(
        frame_addr_edges
            .iter()
            .all(|e| !e.starts_with("$C.h1") && !e.starts_with("$C.h2") && !e.starts_with("$C.k")),
        "a frame address edge moved onto an alias: {frame_addr_edges:?}"
    );
}

// The caller reads the callee's result through a different offset,
// concretely: `o.[12].deref ∋ la` comes back as `res.[12].deref`, and
// `w = res.[4]` sees it at `w.[8].deref` (destination side, adjusted).
#[test]
#[ignore = "red: phase 13"]
fn a_caller_reads_a_result_through_another_offset() {
    let mut b = B::default();
    addr_callee(&mut b);
    b.proc_("c", &[]);
    b.alloc("C1", "c", "o", "lo", "O");
    b.alloc("C2", "c", "a", "la", "A");
    asg(&mut b, "C3", "c", "o", ".[12].deref", "a", ""); // o.[12].deref = a
    b.call_ret("C4", "c", "res", "g", &["o"]);
    asg(&mut b, "C5", "c", "w", "", "res", ".[4]"); // w = res.[4]
    asg(&mut b, "C6", "c", "z", "", "w", ".[8].deref"); // z = w.[8].deref
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "c", "res", ".[12].deref"), set(&["{la}"]));
    assert_eq!(pt(&h, "c", "z", ""), set(&["{la}"]));
}

// ... and stores through it. `res ∋ par_0` (through `g`'s `ret ⊇ par_0`),
// `w ∋ par_0.[4]`, and `w.[8].deref = v` lands at `par_0.[12].deref`. This
// is T's documented S8 (docs/ir.md:155-158, backward along every
// assignment); T's implementation would not derive it, since `w` is not a
// whole-variable copy of a formal (`alias_of_formal`), but the port replaces that
// rule with S's general store rule. Needs `[12].deref` in the default path
// set.
#[test]
#[ignore = "red: phase 13"]
fn a_caller_stores_through_a_result_at_another_offset() {
    let mut b = B::default();
    addr_callee(&mut b);
    b.proc_("c", &["o", "v"]);
    b.call_ret("C1", "c", "res", "g", &["o"]);
    asg(&mut b, "C2", "c", "w", "", "res", ".[4]"); // w = res.[4]
    asg(&mut b, "C3", "c", "w", ".[8].deref", "v", ""); // w.[8].deref = v
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "c"), ["par_0@c.[12].deref ⊇ par_1@c"]);
}

// =========================================================================
// T's own cases, translated. A T `source(S)` is an allocation `ls` here, and
// a sink on `t` is `pt(t)` (or `pt(t.#value)`, which T's sink also matches,
// value_flow.tnt:7).
// =========================================================================

// ctadl-ascent/tests/tnt/substitute_prefix_demo.tnt:19-31. T's
// `result.c.[10] = p_val.a.[60]` has an address destination, which S rejects;
// T's S5 rewrites it to `result.c = p_val.a.[50]`, written so here.
// `p_val.a.[100]` matches `p_val.a.[50]` with `[50]`, so the secret reaches
// `result.c.[50].b.[50].contents`.
#[test]
#[ignore = "red: phase 13"]
fn t_substitute_prefix_demo() {
    let mut b = B::default();
    b.proc_("Main", &[]);
    b.alloc("M1", "Main", "secret", "ls", "S");
    asg(
        &mut b,
        "M2",
        "Main",
        "p_val",
        ".a.[100].b.[50].contents",
        "secret",
        "",
    );
    asg(&mut b, "M3", "Main", "result", ".c", "p_val", ".a.[50]"); // S5 of result.c.[10] = p_val.a.[60]
    asg(
        &mut b,
        "M4",
        "Main",
        "expected_path",
        "",
        "result",
        ".c.[50].b.[50].contents",
    );
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "Main", "expected_path", ""), set(&["{ls}"]));
}

// ctadl-ascent/tests/tnt/complex_summary_test.tnt:3-15, `where summaries
// [return <- input.[0].field.[1].field, output.[10].nested <-
// input.[50].field]`. `[0]` vanishes in normal form and `[20].[30]` is
// `[50]`. The paths are written as T's source has them, not normalized, so
// the default path set must hold their normal forms.
#[test]
#[ignore = "red: phase 13"]
fn t_complex_summary_test() {
    let mut b = B::default();
    b.proc_("C", &["input", "output"]);
    asg(
        &mut b,
        "C1",
        "C",
        "temp1",
        "",
        "input",
        ".[0].field.[1].field",
    );
    asg(&mut b, "C2", "C", "temp2", "", "input", ".[20].[30].field");
    asg(&mut b, "C3", "C", "output", ".[10].nested", "temp2", "");
    b.ret("C", "temp1");
    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h, "C"),
        [
            "par_1@C.[10].nested ⊇ par_0@C.[50].field",
            "ret@C ⊇ par_0@C.field.[1].field",
        ]
    );
}

// ctadl-ascent/tests/tnt/numeric_transfer.tnt:4-18. `Transfer` publishes
// `a.[1].deref <- b`. T's `Transfer(x.[1], s)` passes an address
// expression; S passes a local, `t = x.[1]`. With `x` a formal of `Main`,
// the store rule moves the callee's store onto `par_0.[1].[1].deref`, i.e.
// `par_0.[2].deref`, the cell T's `sink(x.[2].deref)` reads. Needs
// `[2].deref` (`[1]` · `[1].deref`) in the default path set.
#[test]
#[ignore = "red: phase 13"]
fn t_numeric_transfer() {
    let mut b = B::default();
    b.proc_("Transfer", &["a", "b"]);
    asg(&mut b, "T1", "Transfer", "a", ".[1].deref", "b", "");
    b.proc_("Main", &["x"]);
    b.alloc("M1", "Main", "s", "ls", "S");
    asg(&mut b, "M2", "Main", "t", "", "x", ".[1]"); // t = x.[1]
    b.call("M3", "Main", "Transfer", &["t", "s"]);
    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h, "Transfer"),
        ["par_0@Transfer.[1].deref ⊇ par_1@Transfer"]
    );
    assert_eq!(rendered(&h, "Main"), ["par_0@Main.[2].deref ⊇ {ls}"]);
}

// ctadl-ascent/tests/tnt/value_offset.tnt:4-22.
#[test]
#[ignore = "red: phase 13"]
fn t_value_offset() {
    let mut b = B::default();
    // ValueThroughOffset: `x.#value = y; t = x.[8]; s.#value = t; sink(s)`.
    b.proc_("ValueThroughOffset", &[]);
    b.alloc("A1", "ValueThroughOffset", "y", "ls", "S");
    asg(&mut b, "A2", "ValueThroughOffset", "x", ".#value", "y", "");
    asg(&mut b, "A3", "ValueThroughOffset", "t", "", "x", ".[8]");
    asg(&mut b, "A4", "ValueThroughOffset", "s", ".#value", "t", "");
    // ValueThenOffset: `x.#value = y; t = x.#value.[8]; sink(t)`.
    b.proc_("ValueThenOffset", &[]);
    b.alloc("B1", "ValueThenOffset", "y", "ls2", "S");
    asg(&mut b, "B2", "ValueThenOffset", "x", ".#value", "y", "");
    asg(&mut b, "B3", "ValueThenOffset", "t", "", "x", ".#value.[8]");
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "ValueThroughOffset", "s", ".#value"), set(&["{ls}"]));
    assert_eq!(pt(&h, "ValueThenOffset", "t", ""), set(&["{ls2}"]));
}

// ctadl-ascent/tests/tnt/value_flow.tnt:106-118, `Add`: `where summaries
// [return.#value <- a, return.#value <- b, return </- a, return.deref </-
// a.deref]`; and :141-150, `Fmt`: `where summaries [buf.deref.#value <-
// n]`.
#[test]
#[ignore = "red: phase 13"]
fn t_value_flow_summaries() {
    let mut b = B::default();
    b.proc_("Add", &["a", "b"]);
    asg(&mut b, "A1", "Add", "r", ".#value", "a", ""); // r = value(a), value(b)
    asg(&mut b, "A2", "Add", "r", ".#value", "b", "");
    asg(&mut b, "A3", "Add", "d", "", "a", ".deref"); // read a.deref, so it is a used path
    b.ret("Add", "r");
    b.proc_("Fmt", &["buf", "n"]);
    asg(&mut b, "F1", "Fmt", "t", ".#value", "n", ""); // t = value(n)
    asg(&mut b, "F2", "Fmt", "buf", ".deref", "t", ""); // buf.deref = t
    let h = run_hybrid(&b.finish());
    assert_eq!(
        rendered(&h, "Add"),
        ["ret@Add.#value ⊇ par_0@Add", "ret@Add.#value ⊇ par_1@Add"]
    );
    assert_eq!(rendered(&h, "Fmt"), ["par_0@Fmt.deref.#value ⊇ par_1@Fmt"]);
}

// ctadl-ascent/tests/tnt/value_flow.tnt:16-27 (ValueIsNotMemory) and
// :152-160 (ValueReachesMemorySink).
#[test]
#[ignore = "red: phase 13"]
fn t_value_flow_callers() {
    let mut b = B::default();
    // ValueIsNotMemory: `a.deref = source; t = value(a); x = t.deref`.
    b.proc_("ValueIsNotMemory", &[]);
    b.alloc("V1", "ValueIsNotMemory", "s", "ls", "S");
    asg(&mut b, "V2", "ValueIsNotMemory", "a", ".deref", "s", "");
    asg(&mut b, "V3", "ValueIsNotMemory", "t", ".#value", "a", "");
    asg(&mut b, "V4", "ValueIsNotMemory", "x", "", "t", ".deref");
    asg(&mut b, "V5", "ValueIsNotMemory", "y", "", "a", ".deref");
    // Fmt and ValueReachesMemorySink: `k = value(n); Fmt(buf, k); d = buf.deref`.
    b.proc_("Fmt", &["buf", "n"]);
    asg(&mut b, "F1", "Fmt", "t", ".#value", "n", "");
    asg(&mut b, "F2", "Fmt", "buf", ".deref", "t", "");
    b.proc_("Sink", &[]);
    b.alloc("S1", "Sink", "n", "ln", "N");
    asg(&mut b, "S2", "Sink", "k", ".#value", "n", "");
    b.call("S3", "Sink", "Fmt", &["buf", "k"]);
    asg(&mut b, "S4", "Sink", "d", "", "buf", ".deref");
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "ValueIsNotMemory", "x", ""), set(&[]));
    assert_eq!(pt(&h, "ValueIsNotMemory", "t", ".#value"), set(&[]));
    assert_eq!(pt(&h, "ValueIsNotMemory", "y", ""), set(&["{ls}"]));
    assert_eq!(pt(&h, "Sink", "d", ".#value"), set(&["{ln}"]));
    assert_eq!(void_rows(&h), Vec::<String>::new());
}

// ctadl-ascent/tests/tnt/offset_address.tnt:6-10, `third`: an address
// computed from a formal is returned, so `ret ⊇ par_0.[8]`. (The rest of
// the file taints an address through a label on the pointer's own value;
// S's allocations are not paths, so `p = new P; a = p.[8]` gives `a`
// nothing and that half does not translate.)
#[test]
#[ignore = "red: phase 13"]
fn t_offset_address() {
    let mut b = B::default();
    b.proc_("third", &["q"]);
    asg(&mut b, "T1", "third", "r", "", "q", ".[8]");
    b.ret("third", "r");
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "third"), ["ret@third ⊇ par_0@third.[8]"]);
}

// =========================================================================
// The default path set
// =========================================================================

fn o(k: i64) -> PathSegment {
    PathSegment::Offset(Offset(k))
}

fn fl(x: &str) -> PathSegment {
    PathSegment::Field(x.into())
}

const DEREF: PathSegment = PathSegment::Deref;
const VALUE: PathSegment = PathSegment::Value;

/// A [`Path`]'s segments, in order.
trait Segments {
    fn segments(&self) -> Vec<PathSegment>;
}

impl Segments for Path {
    fn segments(&self) -> Vec<PathSegment> {
        self.iter().cloned().collect()
    }
}

fn one_proc(assigns: &[(&str, &str)]) -> Program {
    let mut b = B::default();
    b.proc_("f", &["p"]);
    for (i, (d, s)) in assigns.iter().enumerate() {
        asg(&mut b, &format!("F{i}"), "f", "x", d, "p", s);
    }
    b.finish()
}

// Members are normal forms: an `assign` path written `[20].[30].field` is
// the member `[50].field`, and `[0].f` is `.f`.
#[test]
fn the_default_set_holds_normal_forms_of_program_paths() {
    let ps = PathSet::default_for(&one_proc(&[("", ".[20].[30].field"), ("", ".[0].f")]));
    assert!(
        ps.admits(
            &Path::from_accesses([o(50), fl("field")]),
            None,
            &Path::EMPTY
        )
        .is_some()
    );
    assert!(
        ps.admits(&Path::from_accesses([fl("f")]), None, &Path::EMPTY)
            .is_some()
    );
    assert_ne!(
        Path::from_accesses([o(20), o(30), fl("field")]).segments(),
        [o(20), o(30), fl("field")],
        "not normal"
    );
}

// A concatenation is normalized: `[4]` · `[8].deref` is `[12].deref`, and
// `[8]` · `[-8].deref` is `.deref`.
#[test]
fn the_default_set_normalizes_concatenations() {
    let ps = PathSet::default_for(&one_proc(&[
        ("", ".[4]"),
        ("", ".[8].deref"),
        ("", ".[-8]"),
    ]));
    assert!(
        ps.admits(&Path::from_accesses([o(12), DEREF]), None, &Path::EMPTY)
            .is_some()
    );
    assert!(
        ps.admits(&Path::from_accesses([o(-4)]), None, &Path::EMPTY)
            .is_some()
    );
    assert!(
        ps.admits(&Path::from_accesses([DEREF]), None, &Path::EMPTY)
            .is_some()
    );
    assert_ne!(
        Path::from_accesses([o(4), o(8), DEREF]).segments(),
        [o(4), o(8), DEREF],
        "not normal"
    );
}

// T's `with_value_paths` (index_engine/mod.rs:1357-1410) and its test
// `compute_paths_closes_under_terminal_value` (:2836-2859): once a program
// mentions `#value`, every member `p` gains `p.#value`, the empty path gains
// `#value`, and no member has a segment after `#value`.
#[test]
fn the_default_set_is_closed_under_value() {
    let ps = PathSet::default_for(&one_proc(&[(".#value", ""), ("", ".f.g"), (".deref", "")]));
    for want in [
        vec![VALUE],
        vec![fl("f"), fl("g"), VALUE],
        vec![fl("g"), VALUE],
        vec![DEREF, VALUE],
        vec![fl("f"), fl("g"), DEREF, VALUE],
    ] {
        assert!(
            ps.admits(&Path::from_accesses(want.clone()), None, &Path::EMPTY)
                .is_some(),
            "{want:?}"
        );
    }
    for void in [
        vec![VALUE, fl("f")],
        vec![VALUE, DEREF],
        vec![VALUE, fl("f"), fl("g")],
    ] {
        assert!(
            !ps.contains(&Path::from_accesses(void.clone())),
            "a void member {void:?}"
        );
    }
}

// A program that never mentions `#value` gains no `#value` path.
#[test]
fn a_program_without_value_gains_no_value_paths() {
    let ps = PathSet::default_for(&one_proc(&[("", ".f"), (".[8].deref", "")]));
    assert!(!ps.contains(&Path::from_accesses([VALUE])));
    assert!(!ps.contains(&Path::from_accesses([fl("f"), VALUE])));
}

// T's `deref_paths` (index_engine/mod.rs:1331-1353, on for C, CIL and
// pcode): `.deref` is a model path, so the set gains `.deref`, `p.deref` and
// `.deref.p` for every program path `p`, then the `#value` closure. Off by
// default, as in T.
#[test]
fn the_deref_closure_is_optional() {
    let prog = one_proc(&[("", ".[8]"), (".f", ""), (".#value", "")]);
    let plain = PathSet::default_for(&prog);
    assert!(!plain.contains(&Path::from_accesses([o(8), DEREF])));
    let ps = PathSet::default_for(&prog).with_deref_paths();
    for want in [
        vec![DEREF],
        vec![o(8), DEREF],
        vec![fl("f"), DEREF],
        vec![DEREF, o(8)],
        vec![DEREF, fl("f")],
        vec![o(8), DEREF, VALUE],
        vec![DEREF, VALUE],
    ] {
        assert!(
            ps.admits(&Path::from_accesses(want.clone()), None, &Path::EMPTY)
                .is_some(),
            "{want:?}"
        );
    }
    assert!(!ps.contains(&Path::from_accesses([VALUE, DEREF])), "void");
}
