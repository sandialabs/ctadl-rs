//! Actuals with paths. An actual is an
//! access path `a.p`, `actual_arg(s, i, a, p)`, not just a variable. The
//! call wires it both ways, `Arg(s, i) ⊇ a.p` and `a.p ⊇ Arg(s, i)`, as T
//! does (`ctadl-index/src/index_engine/mod.rs:2315-2321,2409-2424`). So a
//! callee's store through its parameter reaches the caller at `a.p.rest`,
//! and a callee's load through its parameter reads the caller's `a.p.rest`.
//!
//! When `a.p` is an address `a.q.[k]` (`f(buf + k)` in C), the back edge
//! keeps it, `a.q.[k] ⊇ Arg(s, i)`: destination-side congruence carries the
//! callee's `Arg(s, i).deref` to `a.q.[k].deref`, and the callee's
//! `Arg(s, i).[m].deref` to `a.q.[k + m].deref`.
//!
//! Every path these programs expect is admitted by the default path set:
//! [`PathSet::syntactic`] holds the suffixes of every actual's path as well
//! as every `assign` path, and the default adds their concatenations
//! (`.f` · `.g` is `.f.g`, `.[8]` · `.[4].deref` is `.[12].deref`).
//!
//! [`PathSet::syntactic`]: ctadl_index_simple::path_set::PathSet::syntactic

mod common;

use std::collections::BTreeSet;

use common::{B, poly_lib};
use ctadl_index_simple::access_path::{AccessPath, Show};
use ctadl_index_simple::analysis::{HybridAnalysis, run_hybrid};
use ctadl_index_simple::ir::*;
use ctadl_index_simple::names::{cx, stmt, var};
use ctadl_ir::cir::{Offset, PathSegment};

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
fn asg(b: &mut B, st: &str, owner: &str, y: &str, d: &str, x: &str, s: &str) {
    b.assign_path(st, owner, y, path(d), x, path(s));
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

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// An entry `m` with `o` and `x` fresh, at `lo` and `lx`, on lines `m1` and
/// `m2`.
fn entry_with_fresh_o_x(b: &mut B) {
    b.proc_("m", &[]);
    b.prog.entry.push((proc_("m"),));
    b.alloc("m1", "m", "o", "lo", "Obj");
    b.alloc("m2", "m", "x", "lx", "Obj");
}

// =========================================================================
// A field path
// =========================================================================

// `foo(p, v) { p.g = v; }` called as `foo(o.f, x)`, with `o` a local of the
// entry `m`, not a parameter. The summary `par_0@foo.g ⊇ par_1@foo` lands
// between the call's vertices, `Arg(0).g ⊇ Arg(1)`; the back edge
// `o.f ⊇ Arg(0)` carries it to `o.f.g` by destination-side congruence. The
// store lands below `o.f`, not on `o` itself, so `o.g` stays empty.
#[test]
#[ignore = "red: phase 13"]
fn an_actual_with_a_path_receives_a_store() {
    let mut b = B::default();
    b.proc_("foo", &["p@foo", "v@foo"]);
    asg(&mut b, "F1", "foo", "p@foo", ".g", "v@foo", ""); // p.g = v
    entry_with_fresh_o_x(&mut b);
    b.call_paths("m3", "m", "foo", &[("o", path(".f")), ("x", path(""))]);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "foo"), ["par_0@foo.g ⊇ par_1@foo"]);
    assert_eq!(pt(&h, "m", "o", ".f.g"), set(&["{lx}"]), "o.f.g");
    assert_eq!(pt(&h, "m", "o", ".g"), set(&[]), "o.g");
}

// `foo(p) { r = p.g; return r; }` called as `r = foo(o.f)` after
// `o.f.g = x`. The summary `ret@foo ⊇ par_0@foo.g` lands as
// `ArgRet ⊇ Arg(0).g`. The forward edge `Arg(0) ⊇ o.f` and `lx ∈ o.f.g`
// give `lx ∈ Arg(0).g` by destination-side congruence, so `r` holds `lx`.
// Reading `o.g` instead, as a bare actual `o` would, finds nothing.
#[test]
#[ignore = "red: phase 13"]
fn an_actual_with_a_path_is_loaded_through() {
    let mut b = B::default();
    b.proc_("foo", &["p@foo"]);
    asg(&mut b, "F1", "foo", "r@foo", "", "p@foo", ".g"); // r = p.g
    b.ret("foo", "r@foo");
    entry_with_fresh_o_x(&mut b);
    asg(&mut b, "m3", "m", "o", ".f.g", "x", ""); // o.f.g = x
    b.call_paths("m4", "m", "foo", &[("o", path(".f"))]);
    b.bind_ret_slot("m4", 0, "r");
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "foo"), ["ret@foo ⊇ par_0@foo.g"]);
    assert_eq!(pt(&h, "m", "r", ""), set(&["{lx}"]));
}

// =========================================================================
// An address path: `f(buf + k)`
// =========================================================================

// `f(p, v) { p.deref = v; }` called as `f(o.[8], x)`, as C's
// `read(fd, buf + 8, n)` writes the caller's buffer. The back edge keeps
// the address, `o.[8] ⊇ Arg(0)`, so the callee's
// `Arg(0).deref ∋ lx` reaches `o.[8].deref`. The callee writes nothing at
// `o.deref`, the start of the buffer.
#[test]
#[ignore = "red: phase 13"]
fn an_address_actual_receives_a_store_through_deref() {
    let mut b = B::default();
    b.proc_("f", &["p@f", "v@f"]);
    asg(&mut b, "F1", "f", "p@f", ".deref", "v@f", ""); // p.deref = v
    entry_with_fresh_o_x(&mut b);
    b.call_paths("m3", "m", "f", &[("o", path(".[8]")), ("x", path(""))]);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), ["par_0@f.deref ⊇ par_1@f"]);
    assert_eq!(
        pt(&h, "m", "o", ".[8].deref"),
        set(&["{lx}"]),
        "o.[8].deref"
    );
    assert_eq!(pt(&h, "m", "o", ".deref"), set(&[]), "o.deref");
}

// `f(p, v) { p.[4].deref = v; }` called as `f(o.[8], x)`: the callee
// writes 4 bytes past what it was given, so 12 past the buffer's start.
// Destination-side congruence on `o.[8] ⊇ Arg(0)` with the rest
// `.[4].deref` normalizes `o.[8].[4].deref` to `o.[12].deref`. Nothing
// lands 4 past the buffer's start, as a bare actual `o` would put it.
#[test]
#[ignore = "red: phase 13"]
fn an_address_actual_receives_a_store_at_an_offset() {
    let mut b = B::default();
    b.proc_("f", &["p@f", "v@f"]);
    asg(&mut b, "F1", "f", "p@f", ".[4].deref", "v@f", ""); // p[4] = v
    entry_with_fresh_o_x(&mut b);
    b.call_paths("m3", "m", "f", &[("o", path(".[8]")), ("x", path(""))]);
    let h = run_hybrid(&b.finish());
    assert_eq!(rendered(&h, "f"), ["par_0@f.[4].deref ⊇ par_1@f"]);
    assert_eq!(
        pt(&h, "m", "o", ".[12].deref"),
        set(&["{lx}"]),
        "o.[12].deref"
    );
    assert_eq!(pt(&h, "m", "o", ".[4].deref"), set(&[]), "o.[4].deref");
}

// `g(q, v) { f(q.[8], v); }` with `f(p, v) { p.deref = v; }`, and an entry
// `m` that calls `g(o, x)`. Inside `g`, `Arg(0) ⊇ q.[8]` and `q ∋ par_0@g`
// give `Arg(0) ∋ par_0@g.[8]`, so the store rule moves the instantiated
// `Arg(0).deref ⊇ Arg(1)` onto `par_0@g.[8].deref`, under no condition:
// `g` publishes the store, and `m` sees `lx` at `o.[8].deref`. Membership,
// not equality: `g` may publish other sound rows about its vertices'
// addresses, which this test is not about.
#[test]
#[ignore = "red: phase 13"]
fn a_store_through_an_address_actual_of_a_parameter_is_published() {
    let mut b = B::default();
    b.proc_("f", &["p@f", "v@f"]);
    asg(&mut b, "F1", "f", "p@f", ".deref", "v@f", ""); // p.deref = v
    b.proc_("g", &["q@g", "v@g"]);
    b.call_paths("G1", "g", "f", &[("q@g", path(".[8]")), ("v@g", path(""))]);
    entry_with_fresh_o_x(&mut b);
    b.call("m3", "m", "g", &["o", "x"]);
    let h = run_hybrid(&b.finish());
    let g = rendered(&h, "g");
    assert!(
        g.contains(&"par_0@g.[8].deref ⊇ par_1@g".to_string()),
        "{g:?}"
    );
    assert_eq!(
        pt(&h, "m", "o", ".[8].deref"),
        set(&["{lx}"]),
        "o.[8].deref"
    );
}

// =========================================================================
// A critical call
// =========================================================================

// `x = new Y; x.poly(o.h, v)` in an entry, decided locally to `Y.poly`,
// which stores `p.f = q`. As `a_locally_decided_call_stores_through_its_actual`
// in tests/write_back.rs, but the actual is `o.h`: the back edge
// `o.h ⊇ Arg(1)` carries the decided `Arg(1).f ∋ lv` to `o.h.f`, not `o.f`.
#[test]
#[ignore = "red: phase 13"]
fn a_locally_decided_call_stores_through_an_actual_with_a_path() {
    let mut b = poly_lib();
    b.entry_with_fresh_o_v("mF");
    b.alloc("mF3", "mF", "x", "lx@mF", "Y");
    b.vcall_paths("mF4", "mF", "x", &[("o", path(".h")), ("v", path(""))]);
    let h = run_hybrid(&b.finish());
    assert_eq!(pt(&h, "mF", "o", ".h.f"), set(&["{lv@mF}"]), "o.h.f");
    assert_eq!(pt(&h, "mF", "o", ".f"), set(&[]), "o.f");
}

// =========================================================================
// Validation
// =========================================================================

// An actual's path is checked as an `assign` path is: a void one is
// rejected, as T's verifier rejects a void operand
// (ctadl-ir/src/cir/verify.rs:80-87,286-292). The error names the
// statement and says "void".
#[test]
fn validate_rejects_a_void_actual_path() {
    for p in [".#value.f", ".#value.deref", ".f.#value.deref"] {
        let mut prog = Program::default();
        prog.procedure = vec![(proc_("q"),), (proc_("f"),)];
        prog.in_proc = vec![(stmt("C1"), proc_("q"), 0)];
        prog.direct_call = vec![(stmt("C1"), proc_("f"))];
        prog.actual_arg = vec![(stmt("C1"), 0, var("o"), path(p))];
        let err = prog.validate().expect_err(&format!("f(o{p})"));
        assert!(err.contains("void"), "{err}");
        assert!(err.contains("C1"), "{err}");
    }
}

#[test]
#[should_panic(expected = "void")]
fn the_test_builder_rejects_a_void_actual_path() {
    let mut b = B::default();
    b.proc_("f", &["p@f"]);
    b.proc_("q", &[]);
    b.call_paths("C1", "q", "f", &[("o", path(".#value.f"))]);
}

// Unlike an `assign` destination (tests/offsets.rs,
// `validate_rejects_an_address_destination`), an actual may be an address:
// `f(buf + 8)` passes `buf.[8]`.
#[test]
fn validate_accepts_an_address_actual() {
    for p in ["", ".f", ".[8]", ".f.[8]", ".deref.[-4]", ".#value"] {
        let mut prog = Program::default();
        prog.actual_arg = vec![(stmt("C1"), 0, var("o"), path(p))];
        assert_eq!(prog.validate(), Ok(()), "f(o{p})");
    }
}
